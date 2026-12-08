//! Roles, permissions, tokens and request-origin checks (01 §15).
//!
//! * [`Role`] / [`Permission`] / [`RoleGrant`]: the permission model (01 §15.2).
//!   `safety.config` is stripped from every grant of an `Agent` / `CoPilot` client.
//! * [`command_permissions`]: command-level authorization (L1), re-checked by Control.
//! * [`TokenRecord`] / [`TokenSet`] / [`TokenVerifier`]: bearer tokens, stored as
//!   `SHA-256(salt ‖ token)` and compared in constant time (01 §15.3). The local owner token
//!   (runtime discovery file, 01 §2.3) is a `TokenSet` entry with role `admin`.
//! * [`OriginPolicy`]: `Origin` and `Host` allowlists against browser attacks and DNS
//!   rebinding (01 §15.1).
//! * [`AuthLimiter`]: per-IP brute-force lockout (10 failures in 10 min → 10 min lockout).

use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use compact_str::CompactString;
use lux_commands::{Command, DocPath, Seg};
use lux_core::rt::event::ClientKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq;

/// A permission string (`doc.edit`, `live.output`, …). Custom roles are sets of these.
#[derive(
    Clone,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    specta::Type,
    JsonSchema,
)]
#[serde(transparent)]
pub struct Permission(
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub CompactString,
);

impl Permission {
    /// Read doc, status, streams.
    pub const READ: &'static str = "read";
    /// Commands, undo.
    pub const DOC_EDIT: &'static str = "doc.edit";
    /// `live.set` / `live.trigger`.
    pub const LIVE_SET: &'static str = "live.set";
    /// Transport.
    pub const LIVE_TRANSPORT: &'static str = "live.transport";
    /// Clip / scene launch.
    pub const LIVE_LAUNCH: &'static str = "live.launch";
    /// Arm/disarm/dim/freeze/panic, identify, test patterns.
    pub const LIVE_OUTPUT: &'static str = "live.output";
    /// Blackout.
    pub const OUTPUT_BLACKOUT: &'static str = "output.blackout";
    /// Output configuration sub-permission (patching).
    pub const OUTPUTS_CONFIG: &'static str = "outputs.config";
    /// Safety configuration — never grantable to `Agent` / `CoPilot` (SC-08-1, ERRATA E22).
    pub const SAFETY_CONFIG: &'static str = "safety.config";
    /// Scan mode.
    pub const SCAN_RUN: &'static str = "scan.run";
    /// Open / new project.
    pub const PROJECT_OPEN: &'static str = "project.open";
    /// Save project.
    pub const PROJECT_SAVE: &'static str = "project.save";
    /// System config, shutdown, tokens.
    pub const SYS_ADMIN: &'static str = "sys.config";
    /// Show-lock toggle.
    pub const SHOW_LOCK: &'static str = "show_lock";

    /// Construct from a static name.
    #[must_use]
    pub const fn new_static(name: &'static str) -> Self {
        Self(CompactString::const_new(name))
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Built-in roles (01 §15.2). Custom roles are named permission sets in config.
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Everything.
    Admin,
    /// Editing and live control.
    Editor,
    /// Live control only.
    Operator,
    /// Read only.
    Viewer,
    /// AI agent (MCP) default.
    Agent,
    /// In-process co-pilot (08).
    Copilot,
}

impl Role {
    /// Role name as used in grants.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Editor => "editor",
            Self::Operator => "operator",
            Self::Viewer => "viewer",
            Self::Agent => "agent",
            Self::Copilot => "copilot",
        }
    }

    /// The built-in role named `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Admin,
            Self::Editor,
            Self::Operator,
            Self::Viewer,
            Self::Agent,
            Self::Copilot,
        ]
        .into_iter()
        .find(|r| r.name() == name)
    }

    /// Default permission set of a built-in role.
    #[must_use]
    pub fn default_permissions(self) -> BTreeSet<Permission> {
        use Permission as P;
        let names: &[&'static str] = match self {
            Self::Admin => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
                P::OUTPUTS_CONFIG,
                P::SAFETY_CONFIG,
                P::SCAN_RUN,
                P::PROJECT_OPEN,
                P::PROJECT_SAVE,
                P::SYS_ADMIN,
                P::SHOW_LOCK,
            ],
            Self::Editor => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
                P::OUTPUTS_CONFIG,
                P::SAFETY_CONFIG,
                P::SCAN_RUN,
                P::PROJECT_SAVE,
            ],
            Self::Operator => &[
                P::READ,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
                P::LIVE_OUTPUT,
                P::OUTPUT_BLACKOUT,
            ],
            Self::Viewer => &[P::READ],
            Self::Agent => &[
                P::READ,
                P::DOC_EDIT,
                P::LIVE_SET,
                P::LIVE_TRANSPORT,
                P::LIVE_LAUNCH,
            ],
            Self::Copilot => &[P::READ, P::LIVE_LAUNCH, P::LIVE_SET],
        };
        names.iter().map(|n| Permission::new_static(n)).collect()
    }
}

/// The effective grant of one connection, computed at `session.hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleGrant {
    /// Role name (built-in or custom).
    pub role: CompactString,
    /// Client kind.
    pub kind: ClientKind,
    /// Effective permissions.
    pub permissions: BTreeSet<Permission>,
    /// Name of the token or pairing the grant came from (`"FOH editor"`), the default
    /// display name of the connection (presence, show lock, preemption).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<CompactString>,
}

impl RoleGrant {
    /// Build a grant; strips `safety.config` for `Agent` / `CoPilot` clients regardless of the
    /// role (01 §15.2).
    #[must_use]
    pub fn new(
        role: CompactString,
        kind: ClientKind,
        mut permissions: BTreeSet<Permission>,
    ) -> Self {
        if matches!(kind, ClientKind::Agent | ClientKind::CoPilot) {
            permissions.remove(&Permission::new_static(Permission::SAFETY_CONFIG));
        }
        Self {
            role,
            kind,
            permissions,
            label: None,
        }
    }

    /// The grant labelled with the token's or pairing's name (empty names are ignored).
    #[must_use]
    pub fn with_label(mut self, name: &str) -> Self {
        let name = name.trim();
        self.label = (!name.is_empty()).then(|| name.into());
        self
    }

    /// Grant of a built-in role.
    #[must_use]
    pub fn builtin(role: Role, kind: ClientKind) -> Self {
        Self::new(role.name().into(), kind, role.default_permissions())
    }

    /// `true` if `perm` is granted.
    #[must_use]
    pub fn allows(&self, perm: &str) -> bool {
        self.permissions.iter().any(|p| p.0 == perm)
    }

    /// `Ok` if `perm` is granted, else [`crate::LuxError::Forbidden`].
    ///
    /// # Errors
    /// [`crate::LuxError::Forbidden`].
    pub fn require(&self, perm: &str) -> Result<(), crate::LuxError> {
        if self.allows(perm) {
            Ok(())
        } else {
            Err(crate::LuxError::Forbidden {
                permission: perm.to_owned(),
            })
        }
    }

    /// `true` for the built-in `admin` role (show lock bypass, 01 §14.4).
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin.name()
    }
}

/// Keys that name safety-relevant settings: the 05 strobe limiter / `SafetySettings`, 04
/// `SafetyCaps`, power model and PSU limits, and output brightness / colour ceilings
/// (01 §15.2, SC-08-1, ERRATA E22). A command touching any of them (as a path segment or as
/// a key inside its payload) needs `safety.config` in addition to `doc.edit`.
pub const SAFETY_KEYS: &[&str] = &[
    "safety",
    "safety_settings",
    "safety_caps",
    "strobe_limiter",
    "strobe",
    "power",
    "power_model",
    "power_limit",
    "psu",
    "psus",
    "max_brightness",
    "brightness_ceiling",
    "ceiling",
    "ceilings",
    "color_ceiling",
];

/// Keys that name output patching / controller configuration (`outputs.config`).
const PATCH_KEYS: &[&str] = &["controllers", "ports", "patch", "outputs"];

fn key_is(keys: &[&str], k: &str) -> bool {
    keys.contains(&k)
}

fn path_touches(keys: &[&str], path: &str) -> bool {
    DocPath::parse(path).is_ok_and(|p| {
        p.segs()
            .iter()
            .any(|s| matches!(s, Seg::Key(k) if key_is(keys, k.as_str())))
    })
}

/// `true` if `v` names a key in `keys`, either as an object key or as a segment of a string
/// that looks like a `DocPath`.
fn value_touches(keys: &[&str], v: &Value) -> bool {
    match v {
        Value::Object(m) => m
            .iter()
            .any(|(k, v)| key_is(keys, k) || value_touches(keys, v)),
        Value::Array(a) => a.iter().any(|v| value_touches(keys, v)),
        Value::String(s) if s.starts_with('/') => path_touches(keys, s),
        _ => false,
    }
}

/// Permissions required by one command (01 §15.2 command-level authorization).
///
/// Every command needs `doc.edit`. Stage controller / port / patch-run commands and any
/// command addressing `/stage/controllers…` additionally need `outputs.config`. Any command
/// whose target path or payload names a safety-relevant key ([`SAFETY_KEYS`]) additionally
/// needs `safety.config`, so `doc.edit` alone can never weaken safety (ERRATA E22). The check
/// is deliberately conservative: an unrelated field that happens to share a safety key name
/// costs a permission, never a bypass.
#[must_use]
pub fn command_permissions(cmd: &Command) -> Vec<Permission> {
    let mut out = vec![Permission::new_static(Permission::DOC_EDIT)];
    let json = serde_json::to_value(cmd).unwrap_or(Value::Null);
    let args = json.get("args").unwrap_or(&Value::Null);
    let kind = json.get("kind").and_then(Value::as_str).unwrap_or("");
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    let patching = (kind == "stage"
        && matches!(
            op,
            "add_controller" | "remove_controller" | "set_ports" | "patch_run" | "unpatch_run"
        ))
        || value_touches(PATCH_KEYS, args) && kind != "graph" && kind != "mixer";
    if patching {
        out.push(Permission::new_static(Permission::OUTPUTS_CONFIG));
    }
    if value_touches(SAFETY_KEYS, args) {
        out.push(Permission::new_static(Permission::SAFETY_CONFIG));
    }
    out
}

/// Check every command of a batch against `grant`.
///
/// # Errors
/// [`crate::LuxError::Forbidden`] naming the first missing permission.
pub fn authorize_commands<'a>(
    grant: &RoleGrant,
    commands: impl IntoIterator<Item = &'a Command>,
) -> Result<(), crate::LuxError> {
    for c in commands {
        for p in command_permissions(c) {
            grant.require(p.as_str())?;
        }
    }
    Ok(())
}

/// Verify a bearer token against the token store (constant-time on the hash, 01 §15.3).
pub trait TokenVerifier: Send + Sync {
    /// The grant for a valid token, `None` otherwise.
    fn verify(&self, token: &str, kind: ClientKind) -> Option<RoleGrant>;

    /// Creates a token at run time (pairing, local browser sessions) and returns its secret,
    /// which is never stored. Verifiers that cannot add tokens (a fixed [`TokenSet`]) refuse.
    ///
    /// # Errors
    /// [`IssueError`].
    fn issue(&self, request: &IssueRequest) -> Result<String, IssueError> {
        let _ = request;
        Err(IssueError::Unsupported)
    }
}

/// How long an issued token lives.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TokenLifetime {
    /// Until the engine stops: kept in memory only (local browser sessions).
    Session,
    /// Stored in the token file (paired devices, 01 §15.3); `expires_s` in Unix seconds.
    Persistent {
        /// Expiry, if any.
        expires_s: Option<u64>,
    },
}

/// A token to create at run time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueRequest {
    /// Display name (`"iPad FOH"`); made unique by the store if needed.
    pub name: String,
    /// Role name.
    pub role: CompactString,
    /// Lifetime.
    pub lifetime: TokenLifetime,
}

/// A run-time token could not be created.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IssueError {
    /// This verifier has a fixed token set.
    #[error("this engine cannot create tokens at run time")]
    Unsupported,
    /// The role is unknown.
    #[error("unknown role {0:?}")]
    UnknownRole(String),
    /// The OS random source failed.
    #[error("the OS random source failed")]
    Random,
    /// The token file could not be written.
    #[error("the token could not be stored: {0}")]
    Store(String),
}

/// Persists tokens created at run time (the engine's token file).
pub trait TokenSink: Send + Sync + std::fmt::Debug {
    /// Stores `record`; returns the record as stored (the name may have been made unique).
    ///
    /// # Errors
    /// A message for the client log; the token is then not issued.
    fn persist(&self, record: TokenRecord) -> Result<TokenRecord, String>;
}

/// At most this many session tokens are kept; the oldest is forgotten for a new one.
pub const MAX_SESSION_TOKENS: usize = 64;

/// A token store that can grow at run time: the stored tokens plus the owner token
/// ([`TokenSet`]), tokens issued by pairing (persisted through a [`TokenSink`]) and session
/// tokens for local browsers (memory only, bounded by [`MAX_SESSION_TOKENS`]).
#[derive(Debug)]
pub struct TokenRegistry {
    set: std::sync::RwLock<TokenSet>,
    sessions: Mutex<std::collections::VecDeque<TokenRecord>>,
    sink: Option<Box<dyn TokenSink>>,
}

impl TokenRegistry {
    /// Registry over `set`; persistent tokens go to `sink` (without one they are refused).
    #[must_use]
    pub fn new(set: TokenSet, sink: Option<Box<dyn TokenSink>>) -> Self {
        Self {
            set: std::sync::RwLock::new(set),
            sessions: Mutex::new(std::collections::VecDeque::new()),
            sink,
        }
    }

    /// Number of session tokens currently valid.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

impl TokenVerifier for TokenRegistry {
    fn verify(&self, token: &str, kind: ClientKind) -> Option<RoleGrant> {
        let set = self
            .set
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(g) = set.verify(token, kind) {
            return Some(g);
        }
        let now = unix_now_s();
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut hit: Option<&TokenRecord> = None;
        for r in sessions.iter() {
            if r.matches(token, now) && hit.is_none() {
                hit = Some(r);
            }
        }
        let r = hit?;
        let perms = set.permissions_of(&r.role)?;
        Some(RoleGrant::new(r.role.clone(), kind, perms).with_label(&r.name))
    }

    fn issue(&self, request: &IssueRequest) -> Result<String, IssueError> {
        if self
            .set
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .permissions_of(&request.role)
            .is_none()
        {
            return Err(IssueError::UnknownRole(request.role.to_string()));
        }
        let token = generate_token().map_err(|_| IssueError::Random)?;
        let mut record = TokenRecord::new(request.name.clone(), request.role.clone(), &token)
            .map_err(|_| IssueError::Random)?;
        match request.lifetime {
            TokenLifetime::Session => {
                let mut sessions = self
                    .sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if sessions.len() >= MAX_SESSION_TOKENS {
                    sessions.pop_front();
                }
                sessions.push_back(record);
            }
            TokenLifetime::Persistent { expires_s } => {
                record.expires_s = expires_s;
                let sink = self.sink.as_ref().ok_or(IssueError::Unsupported)?;
                let stored = sink.persist(record).map_err(IssueError::Store)?;
                self.set
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .add(stored);
            }
        }
        Ok(token)
    }
}

/// Generate a fresh token: 32 random bytes, base64url without padding (01 §2.3, §15.3).
///
/// # Errors
/// The OS random source failed.
pub fn generate_token() -> Result<String, getrandom::Error> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b)?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

fn hash_token(salt: &[u8; 16], token: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(salt);
    h.update(token.as_bytes());
    h.finalize().into()
}

mod hex32 {
    //! Lowercase hex (de)serialization of fixed-size byte arrays.
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    pub(super) fn serialize<S: Serializer, const N: usize>(
        b: &[u8; N],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(N * 2);
        for x in b {
            out.push_str(&format!("{x:02x}"));
        }
        s.serialize_str(&out)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>, const N: usize>(
        d: D,
    ) -> Result<[u8; N], D::Error> {
        let s = String::deserialize(d)?;
        if s.len() != N * 2 {
            return Err(D::Error::custom("wrong hex length"));
        }
        let mut out = [0u8; N];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .map_err(|_| D::Error::custom("bad hex digit"))?;
        }
        Ok(out)
    }
}

/// A stored token (01 §15.3): only `SHA-256(salt ‖ token)` is kept.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRecord {
    /// Display name (`"iPad FOH"`).
    pub name: String,
    /// Role name (built-in, or a custom role of [`TokenSet::with_role`]).
    pub role: CompactString,
    /// `SHA-256(salt ‖ token)`.
    #[serde(with = "hex32")]
    pub hash: [u8; 32],
    /// Salt.
    #[serde(with = "hex32")]
    pub salt: [u8; 16],
    /// Unix seconds of creation.
    pub created_s: u64,
    /// Unix seconds after which the token is invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_s: Option<u64>,
}

impl std::fmt::Debug for TokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenRecord")
            .field("name", &self.name)
            .field("role", &self.role)
            .field("expires_s", &self.expires_s)
            .finish_non_exhaustive()
    }
}

fn unix_now_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl TokenRecord {
    /// Record for `token` with a fresh random salt.
    ///
    /// # Errors
    /// The OS random source failed.
    pub fn new(
        name: impl Into<String>,
        role: impl Into<CompactString>,
        token: &str,
    ) -> Result<Self, getrandom::Error> {
        let mut salt = [0u8; 16];
        getrandom::fill(&mut salt)?;
        Ok(Self {
            name: name.into(),
            role: role.into(),
            hash: hash_token(&salt, token),
            salt,
            created_s: unix_now_s(),
            expires_s: None,
        })
    }

    /// Constant-time check of `token` (and expiry).
    #[must_use]
    pub fn matches(&self, token: &str, now_s: u64) -> bool {
        let ok: bool = hash_token(&self.salt, token).ct_eq(&self.hash).into();
        ok && self.expires_s.is_none_or(|e| now_s < e)
    }
}

/// The token store: records plus custom roles.
#[derive(Clone, Debug, Default)]
pub struct TokenSet {
    records: Vec<TokenRecord>,
    custom_roles: HashMap<CompactString, BTreeSet<Permission>>,
}

impl TokenSet {
    /// Empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Store holding only the local owner token (role `admin`, 01 §2.3).
    ///
    /// # Errors
    /// The OS random source failed.
    pub fn with_owner_token(token: &str) -> Result<Self, getrandom::Error> {
        let mut s = Self::new();
        s.add(TokenRecord::new("local owner", Role::Admin.name(), token)?);
        Ok(s)
    }

    /// Add a record.
    pub fn add(&mut self, r: TokenRecord) {
        self.records.push(r);
    }

    /// Define a custom role.
    #[must_use]
    pub fn with_role(mut self, name: &str, permissions: BTreeSet<Permission>) -> Self {
        self.custom_roles.insert(name.into(), permissions);
        self
    }

    /// Records.
    #[must_use]
    pub fn records(&self) -> &[TokenRecord] {
        &self.records
    }

    fn permissions_of(&self, role: &str) -> Option<BTreeSet<Permission>> {
        if let Some(p) = self.custom_roles.get(role) {
            return Some(p.clone());
        }
        [
            Role::Admin,
            Role::Editor,
            Role::Operator,
            Role::Viewer,
            Role::Agent,
            Role::Copilot,
        ]
        .into_iter()
        .find(|r| r.name() == role)
        .map(Role::default_permissions)
    }
}

impl TokenVerifier for TokenSet {
    fn verify(&self, token: &str, kind: ClientKind) -> Option<RoleGrant> {
        let now = unix_now_s();
        // Check every record (no early exit) so timing does not reveal which one matched.
        let mut hit: Option<&TokenRecord> = None;
        for r in &self.records {
            if r.matches(token, now) && hit.is_none() {
                hit = Some(r);
            }
        }
        let r = hit?;
        let perms = self.permissions_of(&r.role)?;
        Some(RoleGrant::new(r.role.clone(), kind, perms).with_label(&r.name))
    }
}

/// `Origin` / `Host` allowlists (01 §15.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OriginPolicy {
    /// Extra allowed origins (`scheme://host[:port]`, `:*` matches any port).
    pub origins: Vec<String>,
    /// Extra allowed `Host` names (without port) besides loopback and the bind address.
    pub hosts: Vec<String>,
    /// The server's bind IP (its literal is always an allowed `Host`).
    pub bind_ip: Option<IpAddr>,
}

/// Origins every build accepts: the Tauri shell and a local dev / bundled web UI.
pub const DEFAULT_ORIGINS: &[&str] = &[
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:*",
    "http://127.0.0.1:*",
    "http://[::1]:*",
];

fn split_host_port(host: &str) -> &str {
    if let Some(rest) = host.strip_prefix('[') {
        // [v6]:port
        return rest.split(']').next().unwrap_or(rest);
    }
    match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.contains(':') => h,
        _ => host,
    }
}

/// `true` if the `Host` header value (`name[:port]`) names this machine's loopback
/// interface (`localhost`, `127.0.0.0/8`, `::1`).
#[must_use]
pub fn host_is_loopback(host: &str) -> bool {
    let name = split_host_port(host.trim());
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn origin_matches(pattern: &str, origin: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix(":*") {
        if origin == prefix {
            return true;
        }
        return origin
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix(':'))
            .is_some_and(|port| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()));
    }
    pattern.eq_ignore_ascii_case(origin)
}

impl OriginPolicy {
    /// `true` if a request with this `Origin` header may proceed. Requests without `Origin`
    /// (non-browser clients) are allowed; `"null"` origins are refused.
    #[must_use]
    pub fn origin_allowed(&self, origin: Option<&str>) -> bool {
        let Some(origin) = origin else {
            return true;
        };
        let origin = origin.trim_end_matches('/');
        DEFAULT_ORIGINS
            .iter()
            .copied()
            .chain(self.origins.iter().map(String::as_str))
            .any(|p| origin_matches(p, origin))
    }

    /// `true` if `origin` is the page origin of a request to `host` (`http://<Host>`): a page
    /// the engine served itself (the Studio web build, 07 §2.3). Only meaningful after
    /// [`OriginPolicy::host_allowed`] accepted `host`, which rules out DNS rebinding.
    #[must_use]
    pub fn same_origin(origin: &str, host: &str) -> bool {
        let origin = origin.trim_end_matches('/');
        origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
            .is_some_and(|rest| rest.eq_ignore_ascii_case(host.trim()))
    }

    /// `Host` and `Origin` checks of one request: the host must be allowed, and a browser
    /// origin must be on the allowlist or be the engine's own origin.
    #[must_use]
    pub fn request_allowed(&self, host: Option<&str>, origin: Option<&str>) -> bool {
        if !self.host_allowed(host) {
            return false;
        }
        match (origin, host) {
            (Some(o), Some(h)) if Self::same_origin(o, h) => true,
            _ => self.origin_allowed(origin),
        }
    }

    /// `true` if the `Host` header names loopback, the bind address or a configured host
    /// (rejects DNS-rebinding names). A missing `Host` is refused.
    #[must_use]
    pub fn host_allowed(&self, host: Option<&str>) -> bool {
        let Some(host) = host else {
            return false;
        };
        let name = split_host_port(host.trim());
        if name.eq_ignore_ascii_case("localhost") {
            return true;
        }
        if let Ok(ip) = name.parse::<IpAddr>() {
            // Bound to every interface (`0.0.0.0` / `::`): LAN clients name the engine by
            // one of the machine's addresses, which the bind IP cannot match. IP literals
            // are not a DNS-rebinding vector (the browser origin is then that IP), so any
            // literal is accepted; host *names* still need the allowlist.
            return ip.is_loopback()
                || Some(ip) == self.bind_ip
                || self.bind_ip.is_some_and(|b| b.is_unspecified());
        }
        self.hosts.iter().any(|h| h.eq_ignore_ascii_case(name))
    }
}

/// Per-IP failed-authentication lockout (01 §15.3).
#[derive(Debug)]
pub struct AuthLimiter {
    max_failures: u32,
    window: Duration,
    lockout: Duration,
    state: Mutex<HashMap<IpAddr, LimiterEntry>>,
}

#[derive(Debug, Clone, Copy)]
struct LimiterEntry {
    first: Instant,
    failures: u32,
    locked_until: Option<Instant>,
}

impl Default for AuthLimiter {
    fn default() -> Self {
        Self::new(10, Duration::from_secs(600), Duration::from_secs(600))
    }
}

impl AuthLimiter {
    /// `max_failures` within `window` lock the IP out for `lockout`.
    #[must_use]
    pub fn new(max_failures: u32, window: Duration, lockout: Duration) -> Self {
        Self {
            max_failures,
            window,
            lockout,
            state: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<IpAddr, LimiterEntry>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `Err(retry_after)` while `ip` is locked out.
    ///
    /// # Errors
    /// The remaining lockout.
    pub fn check(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut m = self.lock();
        if let Some(e) = m.get_mut(&ip)
            && let Some(until) = e.locked_until
        {
            if now < until {
                return Err(until - now);
            }
            m.remove(&ip);
        }
        Ok(())
    }

    /// Record a failed attempt.
    pub fn failure(&self, ip: IpAddr, now: Instant) {
        let mut m = self.lock();
        if m.len() > 65_536 {
            // Bound memory under a distributed attack: forget expired windows.
            let window = self.window;
            m.retain(|_, e| e.locked_until.is_some() || now.duration_since(e.first) < window);
        }
        let e = m.entry(ip).or_insert(LimiterEntry {
            first: now,
            failures: 0,
            locked_until: None,
        });
        if now.duration_since(e.first) >= self.window {
            *e = LimiterEntry {
                first: now,
                failures: 0,
                locked_until: None,
            };
        }
        e.failures += 1;
        if e.failures >= self.max_failures {
            e.locked_until = Some(now + self.lockout);
        }
    }

    /// Record a success (clears the IP's failures).
    pub fn success(&self, ip: IpAddr) {
        self.lock().remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn safety_config_never_reaches_agents() {
        let g = RoleGrant::new(
            "admin".into(),
            ClientKind::Agent,
            Role::Admin.default_permissions(),
        );
        assert!(!g.allows(Permission::SAFETY_CONFIG));
        assert!(g.allows(Permission::DOC_EDIT));
        let g = RoleGrant::new(
            "admin".into(),
            ClientKind::Studio,
            Role::Admin.default_permissions(),
        );
        assert!(g.allows(Permission::SAFETY_CONFIG));
        // Also for tokens: an admin token used by an agent client.
        let t = generate_token().unwrap();
        let set = TokenSet::with_owner_token(&t).unwrap();
        let g = set.verify(&t, ClientKind::CoPilot).unwrap();
        assert!(!g.allows(Permission::SAFETY_CONFIG));
    }

    fn cmd(v: Value) -> Command {
        serde_json::from_value(v).unwrap()
    }

    fn names(c: &Command) -> Vec<String> {
        command_permissions(c)
            .into_iter()
            .map(|p| p.0.to_string())
            .collect()
    }

    #[test]
    fn command_permissions_classify() {
        let set = cmd(json!({"kind": "set", "args": {"path": "/project/name", "value": "x"}}));
        assert_eq!(names(&set), ["doc.edit"]);
        let safety = cmd(json!({"kind": "set",
            "args": {"path": "/mixer/master/safety/strobe_limiter", "value": false}}));
        assert_eq!(names(&safety), ["doc.edit", "safety.config"]);
        let patch = cmd(json!({"kind": "stage", "args": {"op": "unpatch_run",
            "controller": "01JFG000000000000000CT0001", "port": 0, "index": 0}}));
        assert!(names(&patch).contains(&"outputs.config".to_owned()));
        let payload = cmd(json!({"kind": "project", "args": {"op": "set_settings",
            "patch": {"safety": {"max_brightness": 1.0}}}}));
        assert!(names(&payload).contains(&"safety.config".to_owned()));
        let graph = cmd(json!({"kind": "graph", "args": {"op": "set_param",
            "graph": "01JFG000000000000000GR0001", "node": "01JFG000000000000000ND0001",
            "param": "speed", "value": 0.25}}));
        assert_eq!(names(&graph), ["doc.edit"]);
        let editor = RoleGrant::builtin(Role::Editor, ClientKind::Studio);
        assert!(authorize_commands(&editor, [&set, &safety, &patch]).is_ok());
        let agent = RoleGrant::builtin(Role::Agent, ClientKind::Agent);
        assert!(authorize_commands(&agent, [&set]).is_ok());
        assert_eq!(
            authorize_commands(&agent, [&set, &safety]),
            Err(crate::LuxError::Forbidden {
                permission: "safety.config".into()
            })
        );
    }

    #[test]
    fn tokens_verify_in_constant_time_and_expire() {
        let t = generate_token().unwrap();
        assert_eq!(t.len(), 43);
        let mut set = TokenSet::new();
        let mut r = TokenRecord::new("op", "operator", &t).unwrap();
        assert!(set.verify(&t, ClientKind::Remote).is_none());
        set.add(r.clone());
        let g = set.verify(&t, ClientKind::Remote).unwrap();
        assert_eq!(g.role, "operator");
        assert!(!g.allows(Permission::DOC_EDIT));
        assert!(set.verify("wrong", ClientKind::Remote).is_none());
        assert!(set.verify(&t[..42], ClientKind::Remote).is_none());
        r.expires_s = Some(1);
        assert!(!r.matches(&t, 2));
        // Serde round trip keeps only the hash.
        let text = serde_json::to_string(&r).unwrap();
        assert!(!text.contains(&t));
        let back: TokenRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
        // Unknown roles grant nothing.
        let mut odd = TokenSet::new();
        odd.add(TokenRecord::new("x", "nope", &t).unwrap());
        assert!(odd.verify(&t, ClientKind::Studio).is_none());
        let custom = odd.with_role("nope", [Permission::new_static("read")].into());
        assert!(custom.verify(&t, ClientKind::Studio).is_some());
    }

    #[test]
    fn origin_and_host_policy() {
        let p = OriginPolicy {
            origins: vec!["https://foh.example:*".into()],
            hosts: vec!["lux.local".into()],
            bind_ip: Some("192.168.1.5".parse().unwrap()),
        };
        assert!(p.origin_allowed(None));
        assert!(p.origin_allowed(Some("tauri://localhost")));
        assert!(p.origin_allowed(Some("http://localhost:5173")));
        assert!(p.origin_allowed(Some("http://127.0.0.1:7340/")));
        assert!(p.origin_allowed(Some("https://foh.example:8443")));
        assert!(!p.origin_allowed(Some("http://localhost.evil.com:80")));
        assert!(!p.origin_allowed(Some("http://localhost:80x")));
        assert!(!p.origin_allowed(Some("https://evil.example")));
        assert!(!p.origin_allowed(Some("null")));
        assert!(p.host_allowed(Some("127.0.0.1:7340")));
        assert!(p.host_allowed(Some("localhost:7340")));
        assert!(p.host_allowed(Some("[::1]:7340")));
        assert!(p.host_allowed(Some("192.168.1.5:7340")));
        assert!(p.host_allowed(Some("lux.local")));
        assert!(!p.host_allowed(Some("rebind.attacker.com:7340")));
        assert!(!p.host_allowed(Some("10.0.0.1")));
        assert!(!p.host_allowed(None));

        // Bound to every interface: LAN clients use one of the machine's IP literals; host
        // names still need the allowlist (DNS rebinding).
        let any = OriginPolicy {
            origins: Vec::new(),
            hosts: Vec::new(),
            bind_ip: Some("0.0.0.0".parse().unwrap()),
        };
        assert!(any.host_allowed(Some("192.168.1.5:7700")));
        assert!(any.host_allowed(Some("[fe80::1]:7700")));
        assert!(!any.host_allowed(Some("rebind.attacker.com:7700")));
    }

    #[test]
    fn limiter_locks_out_and_recovers() {
        let l = AuthLimiter::new(3, Duration::from_secs(60), Duration::from_secs(30));
        let ip: IpAddr = "10.0.0.9".parse().unwrap();
        let t0 = Instant::now();
        for _ in 0..2 {
            l.failure(ip, t0);
        }
        assert!(l.check(ip, t0).is_ok());
        l.failure(ip, t0);
        assert!(l.check(ip, t0 + Duration::from_secs(1)).is_err());
        assert!(l.check(ip, t0 + Duration::from_secs(31)).is_ok());
        l.failure(ip, t0);
        l.success(ip);
        l.failure(ip, t0);
        l.failure(ip, t0);
        assert!(l.check(ip, t0).is_ok(), "success cleared the count");
    }
}
