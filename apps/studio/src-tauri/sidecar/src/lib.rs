//! LuxGraph Studio sidecar manager (07 §2.2, M1-plan 07-4; design: docs/dev/M1c-B3.md §4).
//!
//! The desktop shell's only links to the engine: read the runtime discovery file (01 §2.3),
//! spawn / monitor / restart the bundled `lux-engine` (detached, 01 §2.1), and probe
//! `GET /api/v1/health`. All app behaviour goes through the webview and the public protocol
//! (01 G3). This crate has no Tauri or WebKit dependency, so it builds and tests on every OS
//! without a webview, against the real engine binary (`tests/real_engine.rs`).
//!
//! * [`runtime_file`]: the `engine-<port>.json` contract (mirror of `lux_api::discovery`).
//! * [`machine`]: the pure spawn/attach/restart state machine (inputs → actions, injected
//!   time), unit-tested exhaustively.
//! * [`process`]: detached spawn, liveness, stop (SIGTERM / `TerminateProcess`).
//! * [`health`]: the `/api/v1/health` probe.
//! * [`logs`]: per-spawn engine log files and the tail shown on failure.
//! * [`manager`]: [`SidecarManager`], the thread that drives the machine.
//! * [`pair`]: remote-engine pairing over REST (the webview cannot, 07 §2.3).

pub mod health;
pub mod logs;
pub mod machine;
pub mod manager;
pub mod pair;
pub mod process;
pub mod runtime_file;

pub use machine::{Action, Input, Machine, MachineConfig, SidecarEvent, StatusView};
pub use manager::{EventSink, SidecarConfig, SidecarManager, SidecarNotice};
pub use runtime_file::{RUNTIME_SCHEMA, RuntimeFile};

use serde::Serialize;
use serde::ser::SerializeStruct as _;

/// A credential that must never reach logs, `Debug` output or serialized state (01 §15.1).
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps a token.
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(token)
    }

    /// The token, for the one place that hands it to the local webview (`engine_endpoint`).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Where a running engine answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// `ws://127.0.0.1:<port>/ws` (loopback; the bind address when it is not unspecified).
    pub url: String,
    /// Local owner token from the runtime file (role `admin`).
    pub token: Secret,
    /// Engine pid.
    pub pid: u32,
    /// Bound port.
    pub port: u16,
    /// Project the engine has open, if any.
    pub project: Option<String>,
}

/// Why the manager cannot provide an engine. Serialized for the webview as
/// `{kind, message}` (`kind` in snake case, `message` the display text).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SidecarError {
    /// The bundled engine binary is missing or not executable.
    #[error("the engine binary was not found at {0}")]
    EngineMissing(String),
    /// The OS refused to start the process.
    #[error("the engine could not be started: {0}")]
    SpawnFailed(String),
    /// No runtime file + healthy `/health` within the start timeout (10 s).
    #[error("the engine did not become ready within {0} s")]
    StartTimeout(u64),
    /// Exit code 3: the port could not be bound.
    #[error("the engine could not bind its port")]
    BindFailed,
    /// Exit code 4: another engine holds the project lock.
    #[error("the project is open in another engine")]
    ProjectLocked,
    /// Exit code 5: the project cannot be loaded.
    #[error("the project could not be loaded")]
    ProjectUnloadable,
    /// More than `max_restarts` crashes within `restart_window`.
    #[error("the engine crashed {restarts} times in {window_s} s")]
    CrashLoop {
        /// Restarts attempted in the window.
        restarts: u8,
        /// Window length in seconds.
        window_s: u64,
    },
    /// The process exited before it was ready with another code.
    #[error("the engine exited during start (code {0:?})")]
    ExitedEarly(Option<i32>),
    /// Filesystem error (runtime dir, log dir).
    #[error("I/O error: {0}")]
    Io(String),
}

impl SidecarError {
    /// The snake-case kind sent to the webview (`SidecarErrorKind` in `desktopHost.ts`).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::EngineMissing(_) => "engine_missing",
            Self::SpawnFailed(_) => "spawn_failed",
            Self::StartTimeout(_) => "start_timeout",
            Self::BindFailed => "bind_failed",
            Self::ProjectLocked => "project_locked",
            Self::ProjectUnloadable => "project_unloadable",
            Self::CrashLoop { .. } => "crash_loop",
            Self::ExitedEarly(_) => "exited_early",
            Self::Io(_) => "io",
        }
    }
}

impl Serialize for SidecarError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("SidecarError", 2)?;
        s.serialize_field("kind", self.kind())?;
        s.serialize_field("message", &self.to_string())?;
        s.end()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn errors_serialize_as_kind_and_message() {
        let v = serde_json::to_value(SidecarError::CrashLoop {
            restarts: 3,
            window_s: 120,
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({"kind": "crash_loop", "message": "the engine crashed 3 times in 120 s"})
        );
        let v = serde_json::to_value(SidecarError::StartTimeout(10)).unwrap();
        assert_eq!(v["kind"], "start_timeout");
    }

    #[test]
    fn secrets_are_redacted() {
        let s = Secret::new("abc".to_owned());
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(s.expose(), "abc");
    }
}
