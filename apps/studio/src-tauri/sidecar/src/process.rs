//! Engine processes: detached spawn (01 §2.1: the engine outlives the Studio when the show
//! must keep running), liveness and graceful stop.
//!
//! * Unix: `process_group(0)` (own process group, so a terminal Ctrl+C or the Studio's group
//!   never reaches it); stdin null; stdout/stderr appended to the spawn's log file (never a
//!   pipe: a pipe would break when the Studio quits and the engine keeps running).
//! * Windows: `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW`.
//! * Stop: SIGTERM (Unix) / `TerminateProcess` after the Studio's `sys.shutdown` timed out
//!   (Windows has no graceful signal for a windowless process).
//!
//! Owner: desktop agent.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::SidecarError;

/// How to start the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnSpec {
    /// The bundled `lux-engine` (next to the shell executable; `externalBin`).
    pub engine_bin: PathBuf,
    /// Project to open (`--project`); `None` = the engine's default project.
    pub project: Option<PathBuf>,
    /// `--safe-mode`.
    pub safe_mode: bool,
    /// Log file for stdout + stderr.
    pub log_file: PathBuf,
    /// Extra arguments (tests: `--gpu off`).
    pub extra_args: Vec<OsString>,
    /// Extra environment (tests: redirected runtime/data/config dirs).
    pub env: Vec<(OsString, OsString)>,
}

impl SpawnSpec {
    /// `run --sidecar --port 0 [--project P] [--safe-mode] <extra>`.
    #[must_use]
    pub fn args(&self) -> Vec<OsString> {
        unimplemented!("owner: desktop agent")
    }
}

/// A spawned engine.
#[derive(Debug)]
pub struct EngineChild {
    child: std::process::Child,
}

impl EngineChild {
    /// Spawns the engine detached.
    ///
    /// # Errors
    /// [`SidecarError::EngineMissing`] / [`SidecarError::SpawnFailed`].
    pub fn spawn(spec: &SpawnSpec) -> Result<Self, SidecarError> {
        let _ = spec;
        unimplemented!("owner: desktop agent")
    }

    /// Pid.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Non-blocking exit check: `Some(code)` once exited (`None` inside = signal).
    ///
    /// # Errors
    /// I/O errors from the OS.
    pub fn try_exit(&mut self) -> std::io::Result<Option<Option<i32>>> {
        unimplemented!("owner: desktop agent")
    }

    /// Graceful stop, then a hard kill after `grace`.
    ///
    /// # Errors
    /// I/O errors from the OS.
    pub fn terminate(&mut self, grace: Duration) -> std::io::Result<Option<i32>> {
        let _ = grace;
        unimplemented!("owner: desktop agent")
    }
}

/// `true` if a process with `pid` exists (Unix `kill(pid, 0)`, Windows `OpenProcess`).
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    let _ = pid;
    unimplemented!("owner: desktop agent")
}

/// The bundled engine next to `shell_exe` (`lux-engine` / `lux-engine.exe`, as the Tauri
/// bundler places `externalBin`), or `LUX_ENGINE_BIN` when set (dev and tests).
#[must_use]
pub fn bundled_engine(shell_exe: &Path) -> PathBuf {
    let _ = shell_exe;
    unimplemented!("owner: desktop agent")
}
