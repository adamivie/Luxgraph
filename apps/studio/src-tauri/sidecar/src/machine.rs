//! The sidecar state machine (07 §2.2), pure: [`Machine::step`] maps an [`Input`] at a given
//! time to the next state and the [`Action`]s the manager must perform. No I/O, no clocks,
//! no threads, so every transition is unit-tested with synthetic time.
//!
//! ```text
//! Probing ──runtime file valid & pid alive & /health ok──► Attached{spawned_by_us:false}
//! Probing ──no file / stale──► Spawning ──/health ok within 10 s──► Attached{spawned_by_us:true}
//! Spawning ──timeout / exit──► Failed (log tail + "Start in safe mode")
//! Attached ──exit (code≠0) or /health fails 3× (1 s apart)──► Restarting{n}   (spawned_by_us only)
//! Restarting ──n ≤ 3 within 120 s, after backoff──► Spawning
//! Restarting ──n > 3──► Failed(CrashLoop)
//! Attached ──exit code 0 (sys.shutdown)──► Stopped
//! any ──user "Connect to remote engine…"──► External
//! ```
//!
//! Owner: desktop agent.

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::{Endpoint, SidecarError};

/// Tunables (defaults from 07 §2.2; tests shrink them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    /// Spawn → ready deadline (10 s).
    pub start_timeout: Duration,
    /// Health probe period while attached (1 s).
    pub health_interval: Duration,
    /// Consecutive failed probes that count as a crash (3).
    pub health_failures: u8,
    /// Crash-loop window (120 s).
    pub restart_window: Duration,
    /// Restarts allowed inside the window (3).
    pub max_restarts: u8,
    /// Delay before restart attempt n (1 s, 2 s, 4 s; the last repeats).
    pub backoff: Vec<Duration>,
}

impl Default for MachineConfig {
    fn default() -> Self {
        Self {
            start_timeout: Duration::from_secs(10),
            health_interval: Duration::from_secs(1),
            health_failures: 3,
            restart_window: Duration::from_secs(120),
            max_restarts: 3,
            backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
        }
    }
}

/// The manager's state (07 §2.2 `SidecarState`, plus `Stopped` for a clean engine exit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Reading runtime files, checking pid + `/health`.
    Probing,
    /// Engine process started, waiting for its runtime file and a healthy `/health`.
    Spawning {
        /// When the process was started.
        since: Instant,
        /// Restart attempt (0 = first start).
        attempt: u8,
        /// Started with `--safe-mode`.
        safe_mode: bool,
    },
    /// Connected to a healthy engine.
    Attached {
        /// Where it answers (with the owner token).
        endpoint: Endpoint,
        /// `true` if this shell spawned it (only then is it restarted or stopped by us).
        spawned_by_us: bool,
        /// Consecutive failed health probes.
        failed_probes: u8,
    },
    /// Waiting out the backoff before re-spawning a crashed engine.
    Restarting {
        /// Attempt number (1-based).
        attempt: u8,
        /// Respawn at.
        at: Instant,
    },
    /// The engine exited cleanly (code 0, e.g. `sys.shutdown` from the Studio).
    Stopped {
        /// Exit code, when known.
        code: Option<i32>,
    },
    /// Cannot provide an engine; the UI offers "Start" / "Start in safe mode" / logs.
    Failed {
        /// Why.
        reason: SidecarError,
    },
    /// The user connected to a remote engine; no local sidecar is managed.
    External {
        /// `ws(s)://…/ws`.
        url: String,
    },
}

/// What happened (from the manager's probes, the child watcher, the timer or the user).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// Startup / user "Reconnect": look for an engine to attach to.
    Start,
    /// Result of probing the runtime dir: a live engine whose `/health` answered.
    FoundLive(Endpoint),
    /// Probing found no usable engine.
    FoundNone,
    /// The spawned engine's runtime file appeared and `/health` answered.
    Ready(Endpoint),
    /// A health probe of the attached engine answered.
    HealthOk,
    /// A health probe failed (timeout, refused, non-JSON).
    HealthFailed,
    /// The child process exited (spawned engines only; attached ones are seen via health).
    Exited {
        /// Exit code (`None` = killed by a signal).
        code: Option<i32>,
    },
    /// The spawn itself failed.
    SpawnFailed(SidecarError),
    /// Timer tick (deadlines, backoff, health period).
    Tick,
    /// User: restart the engine (07 §2.2 `engine_restart`).
    UserRestart {
        /// Start with `--safe-mode`.
        safe_mode: bool,
    },
    /// User: stop the engine (quit dialog "Stop engine and quit").
    UserStop,
    /// User: connect to a remote engine.
    UserExternal {
        /// `ws(s)://…/ws`.
        url: String,
    },
}

/// What the manager must do next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Read the runtime dir and probe candidates (answers `FoundLive` / `FoundNone`).
    Probe,
    /// Spawn the engine detached (answers `Ready` / `Exited` / `SpawnFailed`).
    Spawn {
        /// Pass `--safe-mode`.
        safe_mode: bool,
    },
    /// Probe `/health` of the attached engine (answers `HealthOk` / `HealthFailed`).
    CheckHealth,
    /// Terminate the spawned engine (graceful first; `sys.shutdown` is the Studio's job).
    Terminate,
    /// Deliver `Tick` at this time.
    WakeAt(Instant),
    /// Publish to the webview.
    Emit(SidecarEvent),
}

/// Events for the webview (`sidecar://event`), 07 §2.2 `SidecarEvent` plus a status snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SidecarEvent {
    /// Attached to an engine (the webview then calls `engine_endpoint`).
    Attached {
        /// `ws://…/ws`.
        url: String,
        /// Spawned by this shell.
        spawned_by_us: bool,
    },
    /// The engine went away.
    Lost {
        /// Exit code when known.
        code: Option<i32>,
    },
    /// A restart attempt started.
    Restarted {
        /// Attempt number.
        attempt: u8,
    },
    /// The engine was (re)started in safe mode.
    SafeMode,
    /// The engine stopped cleanly.
    Stopped {
        /// Exit code when known.
        code: Option<i32>,
    },
    /// The manager gave up.
    Failed {
        /// Why.
        error: SidecarError,
    },
    /// Connected to a remote engine.
    External {
        /// `ws(s)://…/ws`.
        url: String,
    },
}

/// Serializable status for the webview's engine chip (`engine_status`): never carries the token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StatusView {
    /// Looking for an engine.
    Probing,
    /// Starting the engine.
    Spawning {
        /// Restart attempt (0 = first start).
        attempt: u8,
        /// Safe mode.
        safe_mode: bool,
    },
    /// Connected.
    Attached {
        /// `ws://…/ws`.
        url: String,
        /// Engine pid.
        pid: u32,
        /// Spawned by this shell.
        spawned_by_us: bool,
        /// Open project.
        project: Option<String>,
    },
    /// Backing off before a restart.
    Restarting {
        /// Attempt number.
        attempt: u8,
        /// Milliseconds until the respawn.
        in_ms: u64,
    },
    /// Stopped cleanly.
    Stopped {
        /// Exit code.
        code: Option<i32>,
    },
    /// Gave up.
    Failed {
        /// Why.
        error: SidecarError,
    },
    /// Remote engine.
    External {
        /// `ws(s)://…/ws`.
        url: String,
    },
}

/// The machine: state + crash history.
#[derive(Debug)]
pub struct Machine {
    cfg: MachineConfig,
    state: State,
    /// Start times of restarts inside the current window.
    restarts: Vec<Instant>,
}

impl Machine {
    /// A machine in `Probing`.
    #[must_use]
    pub fn new(cfg: MachineConfig) -> Self {
        Self {
            cfg,
            state: State::Probing,
            restarts: Vec::new(),
        }
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The webview view of the state at `now`.
    #[must_use]
    pub fn view(&self, now: Instant) -> StatusView {
        let _ = (now, &self.cfg, &self.restarts);
        unimplemented!("owner: desktop agent")
    }

    /// Applies one input at `now`; returns the actions to perform, in order.
    pub fn step(&mut self, input: Input, now: Instant) -> Vec<Action> {
        let _ = (input, now);
        unimplemented!("owner: desktop agent")
    }
}
