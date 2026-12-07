//! The API token store (01 §15.3) and `lux-engine token {list|create|revoke}`.
//!
//! Tokens live in `<config_dir>/tokens.json`, never in a project, written atomically with
//! user-only permissions. Only `SHA-256(salt ‖ token)` is stored; a created token is shown
//! exactly once. `LUXGRAPH_CONFIG_DIR` overrides the directory (tests, portable installs).
//!
//! Deviation: the spec names `tokens.toml`; the workspace carries no TOML codec, and the
//! records are the serde type [`TokenRecord`] already used by the API, so the file is JSON
//! with an explicit `schema`.

use std::path::{Path, PathBuf};

use lux_api::Role;
use lux_api::auth::{TokenRecord, TokenSet, TokenSink, generate_token};
use serde::{Deserialize, Serialize};

use crate::watchdog::write_atomic;

/// `schema` of the token file.
pub const TOKENS_SCHEMA: &str = "luxgraph/tokens@1.0.0";

/// Token store errors.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TokenError {
    /// The file could not be read or written.
    #[error("{context} {path}: {source}")]
    Io {
        /// What was being done.
        context: &'static str,
        /// File.
        path: PathBuf,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// The file is not a token store.
    #[error("{path} is not a valid token file: {message}")]
    Corrupt {
        /// File.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// The role is not a built-in role.
    #[error("unknown role {0:?} (expected admin, editor, operator, viewer, agent or copilot)")]
    UnknownRole(String),
    /// A token with this name exists already.
    #[error("a token named {0:?} exists already")]
    Duplicate(String),
    /// The name is empty.
    #[error("the token name must not be empty")]
    EmptyName,
    /// The OS random source failed.
    #[error("the OS random source failed: {0}")]
    Random(String),
}

/// `<config_dir>`: per-user configuration.
///
/// * `LUXGRAPH_CONFIG_DIR` if set (absolute)
/// * Linux and other Unix: `$XDG_CONFIG_HOME/luxgraph` or `~/.config/luxgraph`
/// * macOS: `~/Library/Application Support/LuxGraph`
/// * Windows: `%APPDATA%\LuxGraph`
#[must_use]
pub fn config_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(d) = env("LUXGRAPH_CONFIG_DIR") {
        return d;
    }
    let home = || env("HOME").or_else(|| env("USERPROFILE"));
    let platform = if cfg!(windows) {
        env("APPDATA").map(|d| d.join("LuxGraph"))
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support/LuxGraph"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| home().map(|h| h.join(".config")))
            .map(|d| d.join("luxgraph"))
    };
    platform.unwrap_or_else(|| std::env::temp_dir().join("luxgraph").join("config"))
}

/// Default path of the token file.
#[must_use]
pub fn default_tokens_path() -> PathBuf {
    config_dir().join("tokens.json")
}

/// The persisted token store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenStore {
    /// Always [`TOKENS_SCHEMA`].
    pub schema: String,
    /// Records, in creation order.
    pub tokens: Vec<TokenRecord>,
}

impl Default for TokenStore {
    fn default() -> Self {
        Self {
            schema: TOKENS_SCHEMA.to_owned(),
            tokens: Vec::new(),
        }
    }
}

/// A listing row (no secret material).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenInfo {
    /// Name.
    pub name: String,
    /// Role.
    pub role: String,
    /// Unix seconds of creation.
    pub created_s: u64,
    /// Unix seconds of expiry.
    pub expires_s: Option<u64>,
}

const ROLES: [Role; 6] = [
    Role::Admin,
    Role::Editor,
    Role::Operator,
    Role::Viewer,
    Role::Agent,
    Role::Copilot,
];

impl TokenStore {
    /// Loads `path`; a missing file is an empty store.
    ///
    /// # Errors
    /// [`TokenError::Io`] or [`TokenError::Corrupt`].
    pub fn load(path: &Path) -> Result<Self, TokenError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => {
                return Err(TokenError::Io {
                    context: "reading",
                    path: path.to_owned(),
                    source,
                });
            }
        };
        let store: Self = serde_json::from_slice(&bytes).map_err(|e| TokenError::Corrupt {
            path: path.to_owned(),
            message: e.to_string(),
        })?;
        if store.schema != TOKENS_SCHEMA {
            return Err(TokenError::Corrupt {
                path: path.to_owned(),
                message: format!("unsupported schema {:?}", store.schema),
            });
        }
        Ok(store)
    }

    /// Writes the store to `path` atomically (mode `0600` on Unix).
    ///
    /// # Errors
    /// [`TokenError::Io`].
    pub fn store(&self, path: &Path) -> Result<(), TokenError> {
        let mut bytes = serde_json::to_vec_pretty(self).map_err(|e| TokenError::Io {
            context: "encoding",
            path: path.to_owned(),
            source: std::io::Error::other(e),
        })?;
        bytes.push(b'\n');
        write_atomic(path, &bytes).map_err(|source| TokenError::Io {
            context: "writing",
            path: path.to_owned(),
            source,
        })
    }

    /// Creates a token named `name` with `role`, valid for `expires_days` (if given). Returns
    /// the secret token, which is not stored and cannot be shown again.
    ///
    /// # Errors
    /// [`TokenError::EmptyName`], [`TokenError::Duplicate`], [`TokenError::UnknownRole`] or
    /// [`TokenError::Random`].
    pub fn create(
        &mut self,
        name: &str,
        role: &str,
        expires_days: Option<u32>,
    ) -> Result<String, TokenError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(TokenError::EmptyName);
        }
        if self.tokens.iter().any(|t| t.name == name) {
            return Err(TokenError::Duplicate(name.to_owned()));
        }
        if !ROLES.iter().any(|r| r.name() == role) {
            return Err(TokenError::UnknownRole(role.to_owned()));
        }
        let token = generate_token().map_err(|e| TokenError::Random(e.to_string()))?;
        let mut rec =
            TokenRecord::new(name, role, &token).map_err(|e| TokenError::Random(e.to_string()))?;
        rec.expires_s = expires_days.map(|d| rec.created_s.saturating_add(u64::from(d) * 86_400));
        self.tokens.push(rec);
        Ok(token)
    }

    /// Removes the token named `name`. Returns whether one was removed.
    pub fn revoke(&mut self, name: &str) -> bool {
        let before = self.tokens.len();
        self.tokens.retain(|t| t.name != name);
        self.tokens.len() != before
    }

    /// Listing rows.
    #[must_use]
    pub fn list(&self) -> Vec<TokenInfo> {
        self.tokens
            .iter()
            .map(|t| TokenInfo {
                name: t.name.clone(),
                role: t.role.to_string(),
                created_s: t.created_s,
                expires_s: t.expires_s,
            })
            .collect()
    }

    /// A verifier holding these records plus the local owner token (role `admin`).
    ///
    /// # Errors
    /// [`TokenError::Random`] if the owner record cannot be salted.
    pub fn verifier(&self, owner_token: &str) -> Result<TokenSet, TokenError> {
        let mut set = TokenSet::with_owner_token(owner_token)
            .map_err(|e| TokenError::Random(e.to_string()))?;
        for r in &self.tokens {
            set.add(r.clone());
        }
        Ok(set)
    }
}

impl TokenStore {
    /// Adds `record` under a unique name (`"iPad"`, `"iPad (2)"`, …) and returns it as
    /// stored.
    pub fn add_unique(&mut self, mut record: TokenRecord) -> TokenRecord {
        let base = record.name.trim().to_owned();
        let base = if base.is_empty() {
            "device".to_owned()
        } else {
            base
        };
        let mut name = base.clone();
        let mut n = 2;
        while self.tokens.iter().any(|t| t.name == name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        record.name = name;
        self.tokens.push(record.clone());
        record
    }
}

/// Persists paired-device tokens (01 §15.3) to the token file: read, add, write atomically,
/// so tokens created meanwhile by `lux-engine token create` are kept.
#[derive(Debug)]
pub struct TokenFileSink {
    path: PathBuf,
}

impl TokenFileSink {
    /// Sink writing `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl TokenSink for TokenFileSink {
    fn persist(&self, record: TokenRecord) -> Result<TokenRecord, String> {
        let mut store = TokenStore::load(&self.path).map_err(|e| e.to_string())?;
        let stored = store.add_unique(record);
        store.store(&self.path).map_err(|e| e.to_string())?;
        Ok(stored)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_api::auth::{IssueRequest, TokenLifetime, TokenRegistry, TokenVerifier};
    use lux_core::rt::ClientKind;

    use super::*;

    #[test]
    fn create_list_revoke_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cfg/tokens.json");
        let mut s = TokenStore::load(&path).unwrap();
        assert!(s.tokens.is_empty());
        let t1 = s.create("iPad FOH", "operator", None).unwrap();
        let t2 = s.create("agent", "agent", Some(30)).unwrap();
        assert_ne!(t1, t2);
        assert!(matches!(
            s.create("iPad FOH", "viewer", None),
            Err(TokenError::Duplicate(_))
        ));
        assert!(matches!(
            s.create("x", "root", None),
            Err(TokenError::UnknownRole(_))
        ));
        assert!(matches!(
            s.create("  ", "viewer", None),
            Err(TokenError::EmptyName)
        ));
        s.store(&path).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(&t1), "secret tokens are never stored");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "token file must be user-only");
        }

        let mut back = TokenStore::load(&path).unwrap();
        assert_eq!(back, s);
        let rows = back.list();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].role, "agent");
        assert_eq!(rows[1].expires_s, Some(rows[1].created_s + 30 * 86_400));

        let v = back.verifier("owner-secret").unwrap();
        assert!(v.verify(&t1, ClientKind::Remote).is_some());
        assert!(
            v.verify("owner-secret", ClientKind::Script)
                .unwrap()
                .is_admin()
        );
        assert!(v.verify("nope", ClientKind::Script).is_none());

        assert!(back.revoke("iPad FOH"));
        assert!(!back.revoke("iPad FOH"));
        let v = back.verifier("owner-secret").unwrap();
        assert!(v.verify(&t1, ClientKind::Remote).is_none());
    }

    #[test]
    fn corrupt_or_foreign_files_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert!(matches!(
            TokenStore::load(&path),
            Err(TokenError::Corrupt { .. })
        ));
        std::fs::write(&path, br#"{"schema":"other@1","tokens":[]}"#).unwrap();
        assert!(matches!(
            TokenStore::load(&path),
            Err(TokenError::Corrupt { .. })
        ));
    }

    #[test]
    fn paired_tokens_are_persisted_with_unique_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let mut store = TokenStore::default();
        store.create("iPad", "viewer", None).unwrap();
        store.store(&path).unwrap();
        let reg = TokenRegistry::new(
            store.verifier("owner").unwrap(),
            Some(Box::new(TokenFileSink::new(path.clone()))),
        );
        let req = |lifetime| IssueRequest {
            name: "iPad".to_owned(),
            role: "operator".into(),
            lifetime,
        };
        let t = reg
            .issue(&req(TokenLifetime::Persistent { expires_s: None }))
            .unwrap();
        let g = reg.verify(&t, ClientKind::StudioWeb).unwrap();
        assert_eq!(g.role, "operator");
        let back = TokenStore::load(&path).unwrap();
        assert_eq!(back.tokens.len(), 2);
        assert_eq!(back.tokens[1].name, "iPad (2)");
        assert!(!std::fs::read_to_string(&path).unwrap().contains(&t));

        // Session tokens never reach the file and are bounded.
        let s = reg.issue(&req(TokenLifetime::Session)).unwrap();
        assert!(reg.verify(&s, ClientKind::StudioWeb).is_some());
        assert_eq!(TokenStore::load(&path).unwrap().tokens.len(), 2);
        for _ in 0..lux_api::auth::MAX_SESSION_TOKENS {
            reg.issue(&req(TokenLifetime::Session)).unwrap();
        }
        assert_eq!(reg.session_count(), lux_api::auth::MAX_SESSION_TOKENS);
        assert!(
            reg.verify(&s, ClientKind::StudioWeb).is_none(),
            "oldest evicted"
        );
        assert!(matches!(
            reg.issue(&IssueRequest {
                name: "x".into(),
                role: "root".into(),
                lifetime: TokenLifetime::Session
            }),
            Err(lux_api::auth::IssueError::UnknownRole(_))
        ));
        // Without a sink, persistent tokens are refused.
        let bare = TokenRegistry::new(TokenSet::new(), None);
        assert!(
            bare.issue(&req(TokenLifetime::Persistent { expires_s: None }))
                .is_err()
        );
    }
}
