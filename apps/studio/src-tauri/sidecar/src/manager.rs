//! [`SidecarManager`]: one supervisor thread drives the [`Machine`](crate::Machine), performs
//! its actions (probe, spawn, health, terminate), waits with a `Condvar` timeout (no sleeps),
//! and publishes [`SidecarEvent`]s through the sink the shell installs (Tauri `emit`).
//!
//! Owner: desktop agent.

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use crate::machine::{Machine, MachineConfig, SidecarEvent, StatusView};
use crate::{Endpoint, SidecarError};

/// Where things live and how the engine is started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarConfig {
    /// Runtime discovery dir (default [`crate::runtime_file::runtime_dir`]).
    pub runtime_dir: PathBuf,
    /// Bundled engine binary.
    pub engine_bin: PathBuf,
    /// Project for spawned engines (`None` = the engine's default project).
    pub project: Option<PathBuf>,
    /// Engine log dir (`<app log dir>/engine`).
    pub log_dir: PathBuf,
    /// Extra `run` arguments.
    pub extra_args: Vec<std::ffi::OsString>,
    /// Extra environment for spawned engines.
    pub env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// State machine tunables.
    pub machine: MachineConfig,
}

/// Receives every event, on the supervisor thread (must not block).
pub type EventSink = Arc<dyn Fn(&SidecarEvent) + Send + Sync>;

/// Shared between the supervisor thread and the Tauri commands.
struct Shared {
    machine: Mutex<Machine>,
    wake: Condvar,
}

/// The sidecar manager (07 §2.2). Cheap to clone a handle via `Arc`.
pub struct SidecarManager {
    cfg: SidecarConfig,
    #[allow(dead_code, reason = "skeleton; owner: desktop agent")]
    shared: Arc<Shared>,
    #[allow(dead_code, reason = "skeleton; owner: desktop agent")]
    sink: EventSink,
}

impl std::fmt::Debug for SidecarManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SidecarManager")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl SidecarManager {
    /// Starts the supervisor thread (`lux-sidecar`) in `Probing`.
    ///
    /// # Errors
    /// [`SidecarError::Io`] if the thread cannot be started.
    pub fn start(cfg: SidecarConfig, sink: EventSink) -> Result<Self, SidecarError> {
        let shared = Arc::new(Shared {
            machine: Mutex::new(Machine::new(cfg.machine.clone())),
            wake: Condvar::new(),
        });
        let _ = (&shared.machine, &shared.wake, &sink);
        unimplemented!("owner: desktop agent")
    }

    /// The endpoint when attached (07 §2.2 `engine_endpoint`), else the state as an error.
    ///
    /// # Errors
    /// The current non-attached state, for the webview's status screen.
    pub fn endpoint(&self) -> Result<Endpoint, StatusView> {
        unimplemented!("owner: desktop agent")
    }

    /// Status for the engine chip.
    #[must_use]
    pub fn status(&self) -> StatusView {
        unimplemented!("owner: desktop agent")
    }

    /// User restart (`engine_restart`): terminates a spawned engine and spawns a new one
    /// (resets the crash-loop history; `safe_mode` passes `--safe-mode`).
    pub fn restart(&self, safe_mode: bool) {
        let _ = safe_mode;
        unimplemented!("owner: desktop agent")
    }

    /// Stop a spawned engine (after the Studio's `sys.shutdown` did not end it in time).
    pub fn stop(&self) {
        unimplemented!("owner: desktop agent")
    }

    /// Switch to a remote engine (`External`).
    pub fn connect_remote(&self, url: String) {
        let _ = url;
        unimplemented!("owner: desktop agent")
    }

    /// The tail of the current (or last) engine log.
    ///
    /// # Errors
    /// I/O errors.
    pub fn logs_tail(&self, lines: u32) -> Result<String, SidecarError> {
        let _ = lines;
        unimplemented!("owner: desktop agent")
    }

    /// Stops the supervisor thread without touching the engine (app exit: the engine keeps
    /// running unless the quit decision stopped it).
    pub fn shutdown(&self) {
        unimplemented!("owner: desktop agent")
    }
}
