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
//!
//! Owner: desktop agent.

#![expect(
    clippy::unimplemented,
    reason = "skeleton bodies; owner: desktop agent"
)]

pub mod health;
pub mod logs;
pub mod machine;
pub mod manager;
pub mod process;
pub mod runtime_file;

pub use machine::{Action, Input, Machine, MachineConfig};
pub use manager::{SidecarConfig, SidecarManager};
pub use runtime_file::{RUNTIME_SCHEMA, RuntimeFile};

use serde::Serialize;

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

/// Why the manager cannot provide an engine. Serialized for the webview (`kind` + `message`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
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
