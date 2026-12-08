//! The runtime discovery file (01 §2.3): `<runtime_dir>/engine-<port>.json`, written by the
//! engine on bind (mode `0600`, atomic rename) and removed on clean shutdown.
//!
//! This is a deliberate mirror of `lux_api::discovery::{RuntimeFile, runtime_dir}` rather than
//! a path dependency (which would pull axum/tokio/specta into the desktop workspace). The
//! contract is pinned by `tests/real_engine.rs`, which reads the file the real engine writes.
//!
//! Owner: desktop agent.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::Secret;

/// `schema` value this shell understands (`lux_api::discovery::RUNTIME_SCHEMA`).
pub const RUNTIME_SCHEMA: &str = "luxgraph/runtime@1.0.0";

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
#[allow(
    dead_code,
    reason = "skeleton; read by `RuntimeFile::read` (owner: desktop agent)"
)]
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

impl RuntimeFile {
    /// `engine-<port>.json` below `dir`.
    #[must_use]
    pub fn path_in(dir: &Path, port: u16) -> PathBuf {
        dir.join(format!("engine-{port}.json"))
    }

    /// Reads and validates one file (schema must equal [`RUNTIME_SCHEMA`]).
    ///
    /// # Errors
    /// I/O, JSON or schema errors.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let _ = path;
        unimplemented!("owner: desktop agent")
    }

    /// Every valid runtime file in `dir` whose pid is alive, sorted by port.
    #[must_use]
    pub fn live_in(dir: &Path) -> Vec<(PathBuf, Self)> {
        let _ = dir;
        unimplemented!("owner: desktop agent")
    }

    /// The loopback WebSocket URL for this engine (`ws://127.0.0.1:<port>/ws`; an IPv6
    /// loopback bind gives `ws://[::1]:<port>/ws`).
    #[must_use]
    pub fn ws_url(&self) -> String {
        unimplemented!("owner: desktop agent")
    }
}

/// The platform runtime directory (same rules as `lux_api::discovery::runtime_dir`):
/// `$XDG_RUNTIME_DIR/luxgraph` (Linux), `~/Library/Application Support/LuxGraph/run` (macOS),
/// `%LOCALAPPDATA%\LuxGraph\run` (Windows), else `<temp>/luxgraph-<user>`.
#[must_use]
pub fn runtime_dir() -> PathBuf {
    unimplemented!("owner: desktop agent")
}
