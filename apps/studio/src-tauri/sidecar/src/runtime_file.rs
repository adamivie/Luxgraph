//! The runtime discovery file (01 §2.3): `<runtime_dir>/engine-<port>.json`, written by the
//! engine on bind (mode `0600`, atomic rename) and removed on clean shutdown.
//!
//! This is a deliberate mirror of `lux_api::discovery::{RuntimeFile, runtime_dir}` rather than
//! a path dependency (which would pull axum/tokio/specta into the desktop workspace). The
//! contract is pinned by `tests/real_engine.rs`, which reads the file the real engine writes.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Endpoint, Secret};

/// `schema` value this shell understands (`lux_api::discovery::RUNTIME_SCHEMA`).
pub const RUNTIME_SCHEMA: &str = "luxgraph/runtime@1.0.0";

/// Runtime files larger than this are not engine files (the real one is ~300 bytes).
const MAX_FILE_BYTES: u64 = 64 * 1024;

/// Contents of one runtime file. The token is wrapped in [`Secret`] on read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeFile {
    /// Engine pid.
    pub pid: u32,
    /// Bound port.
    pub port: u16,
    /// Bound IP (`127.0.0.1`, `0.0.0.0`, `::1`, …).
    pub bind: String,
    /// Local owner token (role `admin`).
    pub token: Secret,
    /// Start time, RFC 3339 UTC.
    pub started: String,
    /// Open project, if any.
    pub project: Option<String>,
}

/// On-disk shape (private: the token only leaves this module as a [`Secret`]).
#[derive(Deserialize)]
struct Raw {
    schema: String,
    pid: u32,
    port: u16,
    bind: String,
    token: String,
    started: String,
    #[serde(default)]
    project: Option<String>,
}

fn invalid(msg: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.into())
}

impl RuntimeFile {
    /// `engine-<port>.json` below `dir`.
    #[must_use]
    pub fn path_in(dir: &Path, port: u16) -> PathBuf {
        dir.join(format!("engine-{port}.json"))
    }

    /// Parses and validates the JSON of one file.
    ///
    /// # Errors
    /// JSON errors, a foreign `schema`, an empty token or pid, port 0.
    pub fn parse(bytes: &[u8]) -> std::io::Result<Self> {
        let raw: Raw = serde_json::from_slice(bytes).map_err(|e| invalid(e.to_string()))?;
        if raw.schema != RUNTIME_SCHEMA {
            return Err(invalid(format!(
                "unsupported runtime file schema {:?} (expected {RUNTIME_SCHEMA})",
                raw.schema
            )));
        }
        if raw.pid == 0 || raw.port == 0 {
            return Err(invalid("runtime file without a pid or port"));
        }
        if raw.token.is_empty() {
            return Err(invalid("runtime file without a token"));
        }
        if raw.bind.parse::<IpAddr>().is_err() {
            return Err(invalid(format!(
                "runtime file bind {:?} is not an IP",
                raw.bind
            )));
        }
        Ok(Self {
            pid: raw.pid,
            port: raw.port,
            bind: raw.bind,
            token: Secret::new(raw.token),
            started: raw.started,
            project: raw.project.filter(|p| !p.is_empty()),
        })
    }

    /// Reads and validates one file (schema must equal [`RUNTIME_SCHEMA`]).
    ///
    /// # Errors
    /// I/O, JSON or schema errors.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
            return Err(invalid(format!(
                "{} is not a runtime file",
                path.display()
            )));
        }
        Self::parse(&std::fs::read(path)?)
    }

    /// Every valid runtime file in `dir` whose pid is alive, sorted by port.
    #[must_use]
    pub fn live_in(dir: &Path) -> Vec<(PathBuf, Self)> {
        Self::valid_in(dir)
            .into_iter()
            .filter(|(_, f)| crate::process::pid_alive(f.pid))
            .collect()
    }

    /// Every valid runtime file in `dir` (alive or stale), sorted by port.
    #[must_use]
    pub fn valid_in(dir: &Path) -> Vec<(PathBuf, Self)> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out: Vec<(PathBuf, Self)> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("engine-") && n.ends_with(".json"))
            })
            .filter_map(|p| match Self::read(&p) {
                Ok(f) => Some((p, f)),
                Err(e) => {
                    tracing::debug!(path = %p.display(), error = %e, "ignoring runtime file");
                    None
                }
            })
            .collect();
        out.sort_by_key(|(_, f)| f.port);
        out
    }

    /// The host to reach this engine on from this machine: loopback for an unspecified bind
    /// (`0.0.0.0` → `127.0.0.1`, `::` → `[::1]`), brackets around IPv6 addresses.
    #[must_use]
    pub fn host(&self) -> String {
        match self.bind.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) if ip.is_unspecified() => "127.0.0.1".to_owned(),
            Ok(IpAddr::V4(ip)) => ip.to_string(),
            Ok(IpAddr::V6(ip)) if ip.is_unspecified() => "[::1]".to_owned(),
            Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
            Err(_) => "127.0.0.1".to_owned(),
        }
    }

    /// The loopback WebSocket URL for this engine (`ws://127.0.0.1:<port>/ws`; an IPv6
    /// loopback bind gives `ws://[::1]:<port>/ws`).
    #[must_use]
    pub fn ws_url(&self) -> String {
        format!("ws://{}:{}/ws", self.host(), self.port)
    }

    /// The endpoint the webview connects to.
    #[must_use]
    pub fn endpoint(&self) -> Endpoint {
        Endpoint {
            url: self.ws_url(),
            token: self.token.clone(),
            pid: self.pid,
            port: self.port,
            project: self.project.clone(),
        }
    }
}

/// The platform runtime directory (same rules as `lux_api::discovery::runtime_dir`):
/// `$XDG_RUNTIME_DIR/luxgraph` (Linux), `~/Library/Application Support/LuxGraph/run` (macOS),
/// `%LOCALAPPDATA%\LuxGraph\run` (Windows), else `<temp>/luxgraph-<user>`.
#[must_use]
pub fn runtime_dir() -> PathBuf {
    runtime_dir_from(|k| std::env::var_os(k))
}

/// [`runtime_dir`] with an injected environment (tests).
fn runtime_dir_from(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    let env = |k: &str| var(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        if let Some(home) = env("HOME") {
            return home.join("Library/Application Support/LuxGraph/run");
        }
    } else if cfg!(windows) {
        if let Some(d) = env("LOCALAPPDATA") {
            return d.join("LuxGraph").join("run");
        }
    } else if let Some(d) = env("XDG_RUNTIME_DIR") {
        return d.join("luxgraph");
    }
    let user = env("USER")
        .or_else(|| env("USERNAME"))
        .map_or_else(|| "user".to_owned(), |u| u.display().to_string());
    std::env::temp_dir().join(format!("luxgraph-{user}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    fn json(schema: &str, pid: u32, port: u16, bind: &str, token: &str) -> String {
        format!(
            r#"{{"schema":"{schema}","pid":{pid},"port":{port},"bind":"{bind}","token":"{token}","started":"2026-12-08T10:00:00Z","project":"/shows/tonight"}}"#
        )
    }

    #[test]
    fn parses_the_engine_shape() {
        let f = RuntimeFile::parse(json(RUNTIME_SCHEMA, 42, 7701, "127.0.0.1", "tok").as_bytes())
            .unwrap();
        assert_eq!(f.pid, 42);
        assert_eq!(f.port, 7701);
        assert_eq!(f.token.expose(), "tok");
        assert_eq!(f.project.as_deref(), Some("/shows/tonight"));
        assert_eq!(f.ws_url(), "ws://127.0.0.1:7701/ws");
        let ep = f.endpoint();
        assert_eq!((ep.pid, ep.port), (42, 7701));
        assert_eq!(ep.url, "ws://127.0.0.1:7701/ws");
    }

    #[test]
    fn project_is_optional() {
        let s = r#"{"schema":"luxgraph/runtime@1.0.0","pid":1,"port":2,"bind":"127.0.0.1","token":"t","started":"x"}"#;
        assert_eq!(RuntimeFile::parse(s.as_bytes()).unwrap().project, None);
    }

    #[test]
    fn rejects_foreign_or_malformed_files() {
        for bad in [
            json("luxgraph/runtime@2.0.0", 1, 7700, "127.0.0.1", "t"),
            json(RUNTIME_SCHEMA, 0, 7700, "127.0.0.1", "t"),
            json(RUNTIME_SCHEMA, 1, 0, "127.0.0.1", "t"),
            json(RUNTIME_SCHEMA, 1, 7700, "127.0.0.1", ""),
            json(RUNTIME_SCHEMA, 1, 7700, "localhost", "t"),
            "{".to_owned(),
            "[]".to_owned(),
            r#"{"schema":"luxgraph/runtime@1.0.0"}"#.to_owned(),
        ] {
            assert!(RuntimeFile::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_use_loopback_for_unspecified_binds() {
        let mk = |bind: &str| {
            RuntimeFile::parse(json(RUNTIME_SCHEMA, 1, 7700, bind, "t").as_bytes()).unwrap()
        };
        assert_eq!(mk("0.0.0.0").ws_url(), "ws://127.0.0.1:7700/ws");
        assert_eq!(mk("::").ws_url(), "ws://[::1]:7700/ws");
        assert_eq!(mk("::1").ws_url(), "ws://[::1]:7700/ws");
        assert_eq!(mk("192.168.1.20").ws_url(), "ws://192.168.1.20:7700/ws");
    }

    #[test]
    fn debug_never_shows_the_token() {
        let f = RuntimeFile::parse(
            json(RUNTIME_SCHEMA, 1, 7700, "127.0.0.1", "very-secret-token").as_bytes(),
        )
        .unwrap();
        let dbg = format!("{f:?} {:?}", f.endpoint());
        assert!(!dbg.contains("very-secret-token"), "{dbg}");
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn live_in_skips_stale_foreign_and_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let me = std::process::id();
        let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
        write(
            "engine-7702.json",
            &json(RUNTIME_SCHEMA, me, 7702, "127.0.0.1", "a"),
        );
        write(
            "engine-7701.json",
            &json(RUNTIME_SCHEMA, me, 7701, "127.0.0.1", "b"),
        );
        // A pid that cannot exist (beyond every OS's pid range).
        write(
            "engine-7703.json",
            &json(RUNTIME_SCHEMA, 0x7fff_fff0, 7703, "127.0.0.1", "c"),
        );
        write(
            "engine-7704.json",
            &json("other/schema@1", me, 7704, "127.0.0.1", "d"),
        );
        write("engine-7705.json", "not json");
        write("notes.json", &json(RUNTIME_SCHEMA, me, 7706, "127.0.0.1", "e"));
        let live = RuntimeFile::live_in(dir.path());
        let ports: Vec<u16> = live.iter().map(|(_, f)| f.port).collect();
        assert_eq!(ports, [7701, 7702]);
        assert_eq!(RuntimeFile::valid_in(dir.path()).len(), 3);
        assert!(RuntimeFile::live_in(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn runtime_dir_follows_the_platform_rules() {
        use std::ffi::OsString;
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| OsString::from(v))
            }
        };
        let d = runtime_dir_from(env(&[
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("HOME", "/Users/me"),
            ("LOCALAPPDATA", "C:\\Users\\me\\AppData\\Local"),
            ("USER", "me"),
        ]));
        if cfg!(target_os = "macos") {
            assert_eq!(
                d,
                PathBuf::from("/Users/me/Library/Application Support/LuxGraph/run")
            );
        } else if cfg!(windows) {
            assert_eq!(
                d,
                PathBuf::from("C:\\Users\\me\\AppData\\Local")
                    .join("LuxGraph")
                    .join("run")
            );
        } else {
            assert_eq!(d, PathBuf::from("/run/user/1000/luxgraph"));
        }
        let fallback = runtime_dir_from(env(&[("USER", "me"), ("XDG_RUNTIME_DIR", "")]));
        if !cfg!(any(target_os = "macos", windows)) {
            assert_eq!(fallback, std::env::temp_dir().join("luxgraph-me"));
        }
    }
}
