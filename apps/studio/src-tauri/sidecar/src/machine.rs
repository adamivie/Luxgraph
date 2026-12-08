//! The sidecar state machine (07 §2.2), pure: [`Machine::step`] maps an [`Input`] at a given
//! time to the next state and the [`Action`]s the manager must perform. No I/O, no clocks,
//! no threads, so every transition is unit-tested with synthetic time.
//!
//! ```text
//! Probing ──runtime file valid & pid alive & /health ok──► Attached{spawned_by_us:false}
//! Probing ──no file / stale──► Spawning ──runtime file of our pid & /health ok within 10 s──► Attached{spawned_by_us:true}
//! Spawning ──timeout / exit 0,2,3,4,5 / spawn error──► Failed (log tail, "Start in safe mode")
//! Spawning ──other exit (crash)──► Restarting (restart policy below)
//! Attached ──exit≠0 or /health fails 3× (1 s apart), spawned_by_us──► Restarting{n}
//! Restarting ──after backoff 1 s, 2 s, 4 s──► Spawning
//! Restarting ──more than 3 restarts within 120 s──► Failed(CrashLoop)
//! Attached ──exit code 0 (sys.shutdown)──► Stopped
//! Attached ──exit 3, 4, 5──► Failed (restarting cannot help)
//! Attached (not ours) ──/health fails 3×──► Probing (never respawn an engine we did not start;
//!                       re-probe for 10 s so a restarted install engine is re-attached
//!                       before this shell starts its own)
//! any ──user "Connect to remote engine…"──► External
//! ```

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::{Endpoint, SidecarError};

/// Engine exit codes (RUNNING §7, `lux_engine::engine::exit`).
pub mod exit {
    /// Clean shutdown (`sys.shutdown`, SIGTERM).
    pub const OK: i32 = 0;
    /// Bad arguments or an unusable default project directory (e.g. "exists but is not a
    /// LuxGraph project"): the same start fails the same way, so it is never retried.
    pub const USAGE: i32 = 2;
    /// The port could not be bound.
    pub const BIND: i32 = 3;
    /// The project is locked by another engine.
    pub const LOCKED: i32 = 4;
    /// The project cannot be loaded.
    pub const UNLOADABLE: i32 = 5;
}

/// Tunables (defaults from 07 §2.2; tests shrink them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    /// Spawn → ready deadline (10 s).
    pub start_timeout: Duration,
    /// How often a starting engine is checked for readiness (100 ms).
    pub ready_poll: Duration,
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
    /// After losing an engine this shell did not start, how long to keep probing for it
    /// (or another one) before spawning our own (10 s).
    pub reattach_window: Duration,
}

impl Default for MachineConfig {
    fn default() -> Self {
        Self {
            start_timeout: Duration::from_secs(10),
            ready_poll: Duration::from_millis(100),
            health_interval: Duration::from_secs(1),
            health_failures: 3,
            restart_window: Duration::from_secs(120),
            max_restarts: 3,
            backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            reattach_window: Duration::from_secs(10),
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
        /// The engine runs in safe mode (outputs disarmed).
        safe_mode: bool,
    },
    /// Waiting out the backoff before re-spawning a crashed engine.
    Restarting {
        /// Attempt number (1-based).
        attempt: u8,
        /// Respawn at.
        at: Instant,
    },
    /// The engine exited cleanly (code 0, e.g. `sys.shutdown` from the Studio) or was stopped
    /// by the user.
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
    FoundLive {
        /// The engine.
        endpoint: Endpoint,
        /// Its pid is the child this shell spawned earlier (still running).
        spawned_by_us: bool,
    },
    /// Probing found no usable engine.
    FoundNone,
    /// The spawned engine's runtime file appeared and `/health` answered.
    Ready {
        /// The engine.
        endpoint: Endpoint,
        /// `/health` reported safe mode (the engine's own crash-loop decision or `--safe-mode`).
        safe_mode: bool,
    },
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
    /// User: stop the engine (quit dialog "Stop engine and quit", `engine_stop`).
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
    /// Spawn the engine detached (answers `SpawnFailed` on error; readiness via `CheckReady`).
    Spawn {
        /// Pass `--safe-mode`.
        safe_mode: bool,
    },
    /// Look for the spawned engine's runtime file and probe its `/health` (answers `Ready`
    /// when both are there, nothing otherwise).
    CheckReady,
    /// Probe `/health` of the attached engine (answers `HealthOk` / `HealthFailed`).
    CheckHealth,
    /// Terminate the spawned engine (graceful first; `sys.shutdown` is the Studio's job).
    Terminate,
    /// Deliver `Tick` at this time.
    WakeAt(Instant),
    /// Publish to the webview.
    Emit(SidecarEvent),
}

/// Events for the webview (`sidecar://event`), 07 §2.2 `SidecarEvent`.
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
        /// Running in safe mode.
        safe_mode: bool,
    },
    /// Backing off before a restart.
    Restarting {
        /// Attempt number.
        attempt: u8,
        /// Restarts allowed in the window.
        max: u8,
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
    /// The state's next deadline (ready poll, health period, backoff end, re-probe).
    next_wake: Option<Instant>,
    /// While probing after a foreign engine was lost: keep re-probing until then.
    reprobe_until: Option<Instant>,
}

impl Machine {
    /// A machine in `Probing`.
    #[must_use]
    pub fn new(cfg: MachineConfig) -> Self {
        Self {
            cfg,
            state: State::Probing,
            restarts: Vec::new(),
            next_wake: None,
            reprobe_until: None,
        }
    }

    /// Current state.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &MachineConfig {
        &self.cfg
    }

    /// The endpoint when attached.
    #[must_use]
    pub fn endpoint(&self) -> Option<(&Endpoint, bool)> {
        match &self.state {
            State::Attached {
                endpoint,
                spawned_by_us,
                ..
            } => Some((endpoint, *spawned_by_us)),
            _ => None,
        }
    }

    /// The webview view of the state at `now`.
    #[must_use]
    pub fn view(&self, now: Instant) -> StatusView {
        match &self.state {
            State::Probing => StatusView::Probing,
            State::Spawning {
                attempt, safe_mode, ..
            } => StatusView::Spawning {
                attempt: *attempt,
                safe_mode: *safe_mode,
            },
            State::Attached {
                endpoint,
                spawned_by_us,
                safe_mode,
                ..
            } => StatusView::Attached {
                url: endpoint.url.clone(),
                pid: endpoint.pid,
                spawned_by_us: *spawned_by_us,
                project: endpoint.project.clone(),
                safe_mode: *safe_mode,
            },
            State::Restarting { attempt, at } => StatusView::Restarting {
                attempt: *attempt,
                max: self.cfg.max_restarts,
                in_ms: u64::try_from(at.saturating_duration_since(now).as_millis())
                    .unwrap_or(u64::MAX),
            },
            State::Stopped { code } => StatusView::Stopped { code: *code },
            State::Failed { reason } => StatusView::Failed {
                error: reason.clone(),
            },
            State::External { url } => StatusView::External { url: url.clone() },
        }
    }

    /// Applies one input at `now`; returns the actions to perform, in order.
    pub fn step(&mut self, input: Input, now: Instant) -> Vec<Action> {
        match input {
            Input::Start => self.on_start(now),
            Input::FoundLive {
                endpoint,
                spawned_by_us,
            } => {
                if self.state != State::Probing {
                    return Vec::new();
                }
                self.attach(endpoint, spawned_by_us, false, now)
            }
            Input::FoundNone => {
                if self.state != State::Probing {
                    return Vec::new();
                }
                if self.reprobe_until.is_some_and(|u| now < u) {
                    let wake = now + self.cfg.health_interval;
                    self.next_wake = Some(wake);
                    return vec![Action::WakeAt(wake)];
                }
                self.reprobe_until = None;
                self.spawn(0, false, now)
            }
            Input::Ready {
                endpoint,
                safe_mode,
            } => {
                if !matches!(self.state, State::Spawning { .. }) {
                    return Vec::new();
                }
                self.attach(endpoint, true, safe_mode, now)
            }
            Input::HealthOk => {
                if let State::Attached { failed_probes, .. } = &mut self.state {
                    *failed_probes = 0;
                }
                Vec::new()
            }
            Input::HealthFailed => self.on_health_failed(now),
            Input::Exited { code } => self.on_exit(code, now),
            Input::SpawnFailed(err) => {
                if !matches!(self.state, State::Spawning { .. }) {
                    return Vec::new();
                }
                self.fail(err, Vec::new())
            }
            Input::Tick => self.on_tick(now),
            Input::UserRestart { safe_mode } => self.on_user_restart(safe_mode, now),
            Input::UserStop => self.on_user_stop(),
            Input::UserExternal { url } => {
                self.next_wake = None;
                self.state = State::External { url: url.clone() };
                vec![Action::Emit(SidecarEvent::External { url })]
            }
        }
    }

    fn on_start(&mut self, _now: Instant) -> Vec<Action> {
        match self.state {
            State::Spawning { .. } | State::Attached { .. } | State::Restarting { .. } => {
                Vec::new()
            }
            State::Probing
            | State::Stopped { .. }
            | State::Failed { .. }
            | State::External { .. } => {
                self.restarts.clear();
                self.next_wake = None;
                self.reprobe_until = None;
                self.state = State::Probing;
                vec![Action::Probe]
            }
        }
    }

    fn attach(
        &mut self,
        endpoint: Endpoint,
        spawned_by_us: bool,
        safe_mode: bool,
        now: Instant,
    ) -> Vec<Action> {
        let url = endpoint.url.clone();
        self.reprobe_until = None;
        self.state = State::Attached {
            endpoint,
            spawned_by_us,
            failed_probes: 0,
            safe_mode,
        };
        let wake = now + self.cfg.health_interval;
        self.next_wake = Some(wake);
        let mut out = vec![Action::Emit(SidecarEvent::Attached { url, spawned_by_us })];
        if safe_mode {
            out.push(Action::Emit(SidecarEvent::SafeMode));
        }
        out.push(Action::WakeAt(wake));
        out
    }

    fn spawn(&mut self, attempt: u8, safe_mode: bool, now: Instant) -> Vec<Action> {
        self.state = State::Spawning {
            since: now,
            attempt,
            safe_mode,
        };
        let wake = now + self.cfg.ready_poll;
        self.next_wake = Some(wake);
        vec![Action::Spawn { safe_mode }, Action::WakeAt(wake)]
    }

    fn fail(&mut self, reason: SidecarError, mut out: Vec<Action>) -> Vec<Action> {
        self.next_wake = None;
        self.state = State::Failed {
            reason: reason.clone(),
        };
        out.push(Action::Emit(SidecarEvent::Failed { error: reason }));
        out
    }

    /// The restart policy after a crash of our engine: back off, or give up on a crash loop.
    fn crashed(&mut self, code: Option<i32>, mut out: Vec<Action>, now: Instant) -> Vec<Action> {
        out.push(Action::Emit(SidecarEvent::Lost { code }));
        let window = self.cfg.restart_window;
        self.restarts
            .retain(|t| now.saturating_duration_since(*t) < window);
        let done = u8::try_from(self.restarts.len()).unwrap_or(u8::MAX);
        if done >= self.cfg.max_restarts {
            return self.fail(
                SidecarError::CrashLoop {
                    restarts: done,
                    window_s: window.as_secs(),
                },
                out,
            );
        }
        self.restarts.push(now);
        let attempt = done.saturating_add(1);
        let delay = self
            .cfg
            .backoff
            .get(usize::from(done))
            .or_else(|| self.cfg.backoff.last())
            .copied()
            .unwrap_or_default();
        let at = now + delay;
        self.state = State::Restarting { attempt, at };
        self.next_wake = Some(at);
        out.push(Action::WakeAt(at));
        out
    }

    fn on_health_failed(&mut self, now: Instant) -> Vec<Action> {
        let limit = self.cfg.health_failures;
        let State::Attached {
            failed_probes,
            spawned_by_us,
            ..
        } = &mut self.state
        else {
            return Vec::new();
        };
        *failed_probes = failed_probes.saturating_add(1);
        if *failed_probes < limit {
            return Vec::new();
        }
        if *spawned_by_us {
            // Hung (or gone without us seeing the exit yet): make sure it is gone, restart.
            self.crashed(None, vec![Action::Terminate], now)
        } else {
            self.next_wake = None;
            self.reprobe_until = Some(now + self.cfg.reattach_window);
            self.state = State::Probing;
            vec![
                Action::Emit(SidecarEvent::Lost { code: None }),
                Action::Probe,
            ]
        }
    }

    fn exit_error(code: Option<i32>) -> Option<SidecarError> {
        match code {
            Some(exit::BIND) => Some(SidecarError::BindFailed),
            Some(exit::LOCKED) => Some(SidecarError::ProjectLocked),
            Some(exit::UNLOADABLE) => Some(SidecarError::ProjectUnloadable),
            _ => None,
        }
    }

    fn on_exit(&mut self, code: Option<i32>, now: Instant) -> Vec<Action> {
        match &self.state {
            State::Spawning { .. } => {
                if let Some(e) = Self::exit_error(code) {
                    return self.fail(e, Vec::new());
                }
                if code == Some(exit::OK) || code == Some(exit::USAGE) {
                    return self.fail(SidecarError::ExitedEarly(code), Vec::new());
                }
                self.crashed(code, Vec::new(), now)
            }
            State::Attached {
                spawned_by_us: true,
                ..
            } => {
                if code == Some(exit::OK) {
                    self.next_wake = None;
                    self.state = State::Stopped { code };
                    return vec![Action::Emit(SidecarEvent::Stopped { code })];
                }
                if let Some(e) = Self::exit_error(code) {
                    return self.fail(e, vec![Action::Emit(SidecarEvent::Lost { code })]);
                }
                self.crashed(code, Vec::new(), now)
            }
            _ => Vec::new(),
        }
    }

    fn on_tick(&mut self, now: Instant) -> Vec<Action> {
        let Some(wake) = self.next_wake else {
            return Vec::new();
        };
        if now < wake {
            return vec![Action::WakeAt(wake)];
        }
        match self.state.clone() {
            State::Spawning { since, .. } => {
                let deadline = since + self.cfg.start_timeout;
                if now >= deadline {
                    return self.fail(
                        SidecarError::StartTimeout(self.cfg.start_timeout.as_secs()),
                        vec![Action::Terminate],
                    );
                }
                let next = (now + self.cfg.ready_poll).min(deadline);
                self.next_wake = Some(next);
                vec![Action::CheckReady, Action::WakeAt(next)]
            }
            State::Attached { .. } => {
                let next = now + self.cfg.health_interval;
                self.next_wake = Some(next);
                vec![Action::CheckHealth, Action::WakeAt(next)]
            }
            State::Restarting { attempt, .. } => {
                let mut out = vec![Action::Emit(SidecarEvent::Restarted { attempt })];
                out.extend(self.spawn(attempt, false, now));
                out
            }
            State::Probing => {
                self.next_wake = None;
                vec![Action::Probe]
            }
            State::Stopped { .. } | State::Failed { .. } | State::External { .. } => {
                self.next_wake = None;
                Vec::new()
            }
        }
    }

    fn on_user_restart(&mut self, safe_mode: bool, now: Instant) -> Vec<Action> {
        match &self.state {
            // An engine this shell did not start is never restarted by it: reconnect instead.
            State::Attached {
                spawned_by_us: false,
                ..
            } => {
                self.next_wake = None;
                self.state = State::Probing;
                vec![Action::Probe]
            }
            State::Attached { .. } | State::Spawning { .. } => {
                self.restarts.clear();
                let mut out = vec![Action::Terminate];
                out.extend(self.spawn(0, safe_mode, now));
                out
            }
            State::Probing
            | State::Restarting { .. }
            | State::Stopped { .. }
            | State::Failed { .. }
            | State::External { .. } => {
                self.restarts.clear();
                self.spawn(0, safe_mode, now)
            }
        }
    }

    fn on_user_stop(&mut self) -> Vec<Action> {
        match &self.state {
            State::Attached {
                spawned_by_us: false,
                ..
            }
            | State::Probing
            | State::Stopped { .. }
            | State::Failed { .. }
            | State::External { .. } => Vec::new(),
            State::Attached { .. } | State::Spawning { .. } | State::Restarting { .. } => {
                self.next_wake = None;
                self.state = State::Stopped { code: None };
                vec![
                    Action::Terminate,
                    Action::Emit(SidecarEvent::Stopped { code: None }),
                ]
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]
mod tests {
    use super::*;
    use crate::Secret;

    fn ep(pid: u32) -> Endpoint {
        Endpoint {
            url: format!("ws://127.0.0.1:{}/ws", 7000 + pid),
            token: Secret::new(format!("tok{pid}")),
            pid,
            port: u16::try_from(7000 + pid).unwrap(),
            project: Some("/p".to_owned()),
        }
    }

    fn s(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn cfg() -> MachineConfig {
        MachineConfig::default()
    }

    /// A machine attached to its own spawned engine (pid 1) at `t0`.
    fn attached_ours(t0: Instant) -> Machine {
        let mut m = Machine::new(cfg());
        assert_eq!(m.step(Input::Start, t0), [Action::Probe]);
        m.step(Input::FoundNone, t0);
        m.step(
            Input::Ready {
                endpoint: ep(1),
                safe_mode: false,
            },
            t0,
        );
        assert!(matches!(
            m.state(),
            State::Attached {
                spawned_by_us: true,
                ..
            }
        ));
        m
    }

    #[test]
    fn startup_attaches_to_a_running_engine() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        assert_eq!(m.view(t0), StatusView::Probing);
        assert_eq!(m.step(Input::Start, t0), [Action::Probe]);
        let a = m.step(
            Input::FoundLive {
                endpoint: ep(9),
                spawned_by_us: false,
            },
            t0,
        );
        assert_eq!(
            a,
            [
                Action::Emit(SidecarEvent::Attached {
                    url: ep(9).url,
                    spawned_by_us: false
                }),
                Action::WakeAt(t0 + s(1000)),
            ]
        );
        assert_eq!(
            m.view(t0),
            StatusView::Attached {
                url: ep(9).url,
                pid: 9,
                spawned_by_us: false,
                project: Some("/p".to_owned()),
                safe_mode: false
            }
        );
        assert_eq!(
            m.endpoint().map(|(e, ours)| (e.pid, ours)),
            Some((9, false))
        );
    }

    #[test]
    fn startup_spawns_when_nothing_runs_and_polls_until_ready() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        assert_eq!(
            m.step(Input::FoundNone, t0),
            [
                Action::Spawn { safe_mode: false },
                Action::WakeAt(t0 + s(100))
            ]
        );
        assert_eq!(
            m.view(t0),
            StatusView::Spawning {
                attempt: 0,
                safe_mode: false
            }
        );
        // A spurious early tick only re-arms the timer.
        assert_eq!(
            m.step(Input::Tick, t0 + s(50)),
            [Action::WakeAt(t0 + s(100))]
        );
        assert_eq!(
            m.step(Input::Tick, t0 + s(100)),
            [Action::CheckReady, Action::WakeAt(t0 + s(200))]
        );
        let a = m.step(
            Input::Ready {
                endpoint: ep(1),
                safe_mode: false,
            },
            t0 + s(150),
        );
        assert_eq!(
            a,
            [
                Action::Emit(SidecarEvent::Attached {
                    url: ep(1).url,
                    spawned_by_us: true
                }),
                Action::WakeAt(t0 + s(1150)),
            ]
        );
    }

    #[test]
    fn ready_in_safe_mode_is_announced() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        m.step(Input::FoundNone, t0);
        let a = m.step(
            Input::Ready {
                endpoint: ep(1),
                safe_mode: true,
            },
            t0,
        );
        assert!(a.contains(&Action::Emit(SidecarEvent::SafeMode)));
        assert!(matches!(
            m.view(t0),
            StatusView::Attached {
                safe_mode: true,
                ..
            }
        ));
    }

    #[test]
    fn start_timeout_fails_and_terminates() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        m.step(Input::FoundNone, t0);
        // The last poll before the deadline is clamped to it.
        let mut t = t0;
        loop {
            t += s(100);
            let a = m.step(Input::Tick, t);
            if t >= t0 + s(10_000) {
                assert_eq!(
                    a,
                    [
                        Action::Terminate,
                        Action::Emit(SidecarEvent::Failed {
                            error: SidecarError::StartTimeout(10)
                        })
                    ]
                );
                break;
            }
            assert_eq!(a[0], Action::CheckReady);
        }
        assert_eq!(
            m.view(t),
            StatusView::Failed {
                error: SidecarError::StartTimeout(10)
            }
        );
        // Stale answers are ignored once failed.
        assert!(
            m.step(
                Input::Ready {
                    endpoint: ep(1),
                    safe_mode: false
                },
                t
            )
            .is_empty()
        );
        assert!(m.step(Input::Tick, t + s(5000)).is_empty());
    }

    #[test]
    fn spawn_errors_fail_at_once() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        m.step(Input::FoundNone, t0);
        let err = SidecarError::EngineMissing("/x".to_owned());
        assert_eq!(
            m.step(Input::SpawnFailed(err.clone()), t0),
            [Action::Emit(SidecarEvent::Failed { error: err.clone() })]
        );
        assert_eq!(m.state(), &State::Failed { reason: err });
    }

    #[test]
    fn special_exit_codes_during_start_fail_without_retries() {
        for (code, err) in [
            (3, SidecarError::BindFailed),
            (4, SidecarError::ProjectLocked),
            (5, SidecarError::ProjectUnloadable),
            (0, SidecarError::ExitedEarly(Some(0))),
            (2, SidecarError::ExitedEarly(Some(2))),
        ] {
            let t0 = Instant::now();
            let mut m = Machine::new(cfg());
            m.step(Input::Start, t0);
            m.step(Input::FoundNone, t0);
            assert_eq!(
                m.step(Input::Exited { code: Some(code) }, t0),
                [Action::Emit(SidecarEvent::Failed { error: err.clone() })],
                "code {code}"
            );
            assert_eq!(m.state(), &State::Failed { reason: err });
        }
    }

    #[test]
    fn crash_restarts_with_backoff_then_gives_up() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        let mut t = t0 + s(5000);
        for (attempt, delay) in [(1u8, 1000u64), (2, 2000), (3, 4000)] {
            let a = m.step(Input::Exited { code: Some(70) }, t);
            assert_eq!(
                a,
                [
                    Action::Emit(SidecarEvent::Lost { code: Some(70) }),
                    Action::WakeAt(t + s(delay))
                ],
                "attempt {attempt}"
            );
            assert_eq!(
                m.view(t + s(400)),
                StatusView::Restarting {
                    attempt,
                    max: 3,
                    in_ms: delay - 400
                }
            );
            // Not yet.
            assert_eq!(
                m.step(Input::Tick, t + s(delay - 1)),
                [Action::WakeAt(t + s(delay))]
            );
            t += s(delay);
            assert_eq!(
                m.step(Input::Tick, t),
                [
                    Action::Emit(SidecarEvent::Restarted { attempt }),
                    Action::Spawn { safe_mode: false },
                    Action::WakeAt(t + s(100))
                ]
            );
            assert_eq!(
                m.view(t),
                StatusView::Spawning {
                    attempt,
                    safe_mode: false
                }
            );
            m.step(
                Input::Ready {
                    endpoint: ep(u32::from(attempt) + 1),
                    safe_mode: false,
                },
                t,
            );
            t += s(1000);
        }
        // The fourth crash inside 120 s: crash loop.
        let a = m.step(Input::Exited { code: None }, t);
        assert_eq!(
            a,
            [
                Action::Emit(SidecarEvent::Lost { code: None }),
                Action::Emit(SidecarEvent::Failed {
                    error: SidecarError::CrashLoop {
                        restarts: 3,
                        window_s: 120
                    }
                })
            ]
        );
    }

    #[test]
    fn crashes_outside_the_window_do_not_count() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        let mut t = t0;
        for _ in 0..10 {
            t += s(121_000);
            let a = m.step(Input::Exited { code: Some(1) }, t);
            // Always the first attempt with the first delay.
            assert_eq!(a.last(), Some(&Action::WakeAt(t + s(1000))));
            t += s(1000);
            m.step(Input::Tick, t);
            m.step(
                Input::Ready {
                    endpoint: ep(2),
                    safe_mode: false,
                },
                t,
            );
        }
        assert!(matches!(m.state(), State::Attached { .. }));
    }

    #[test]
    fn a_crash_during_a_restart_start_counts_towards_the_loop() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        let mut t = t0;
        for _ in 0..3 {
            m.step(Input::Exited { code: Some(1) }, t);
            t += s(5000);
            m.step(Input::Tick, t);
            assert!(matches!(m.state(), State::Spawning { .. }));
        }
        let a = m.step(Input::Exited { code: Some(1) }, t);
        assert!(matches!(
            a.last(),
            Some(Action::Emit(SidecarEvent::Failed {
                error: SidecarError::CrashLoop { restarts: 3, .. }
            }))
        ));
    }

    #[test]
    fn backoff_repeats_its_last_delay() {
        let t0 = Instant::now();
        let mut m = Machine::new(MachineConfig {
            max_restarts: 5,
            backoff: vec![s(10), s(20)],
            ..cfg()
        });
        m.step(Input::Start, t0);
        m.step(Input::FoundNone, t0);
        let mut t = t0;
        let mut delays = Vec::new();
        for _ in 0..5 {
            let a = m.step(Input::Exited { code: Some(1) }, t);
            let Some(Action::WakeAt(at)) = a.last() else {
                panic!("{a:?}")
            };
            delays.push(*at - t);
            t = *at;
            m.step(Input::Tick, t);
        }
        assert_eq!(delays, [s(10), s(20), s(20), s(20), s(20)]);
    }

    #[test]
    fn clean_exit_stops_and_special_codes_fail() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        assert_eq!(
            m.step(Input::Exited { code: Some(0) }, t0),
            [Action::Emit(SidecarEvent::Stopped { code: Some(0) })]
        );
        assert_eq!(m.view(t0), StatusView::Stopped { code: Some(0) });
        assert!(m.step(Input::Tick, t0 + s(10_000)).is_empty());

        let mut m = attached_ours(t0);
        assert_eq!(
            m.step(Input::Exited { code: Some(4) }, t0),
            [
                Action::Emit(SidecarEvent::Lost { code: Some(4) }),
                Action::Emit(SidecarEvent::Failed {
                    error: SidecarError::ProjectLocked
                })
            ]
        );
    }

    #[test]
    fn health_failures_of_our_engine_restart_it() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        assert_eq!(
            m.step(Input::Tick, t0 + s(1000)),
            [Action::CheckHealth, Action::WakeAt(t0 + s(2000))]
        );
        assert!(m.step(Input::HealthFailed, t0 + s(1000)).is_empty());
        assert!(m.step(Input::HealthFailed, t0 + s(2000)).is_empty());
        // A success resets the count.
        assert!(m.step(Input::HealthOk, t0 + s(3000)).is_empty());
        assert!(m.step(Input::HealthFailed, t0 + s(4000)).is_empty());
        assert!(m.step(Input::HealthFailed, t0 + s(5000)).is_empty());
        let a = m.step(Input::HealthFailed, t0 + s(6000));
        assert_eq!(
            a,
            [
                Action::Terminate,
                Action::Emit(SidecarEvent::Lost { code: None }),
                Action::WakeAt(t0 + s(7000))
            ]
        );
        assert!(matches!(m.state(), State::Restarting { attempt: 1, .. }));
    }

    #[test]
    fn health_failures_of_a_foreign_engine_reprobe_never_restart() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        m.step(
            Input::FoundLive {
                endpoint: ep(9),
                spawned_by_us: false,
            },
            t0,
        );
        m.step(Input::HealthFailed, t0);
        m.step(Input::HealthFailed, t0);
        assert_eq!(
            m.step(Input::HealthFailed, t0),
            [
                Action::Emit(SidecarEvent::Lost { code: None }),
                Action::Probe
            ]
        );
        assert_eq!(m.state(), &State::Probing);
        // Nothing found: keep probing (1 s apart) for the re-attach window, never spawning.
        let mut t = t0;
        for _ in 0..9 {
            assert_eq!(m.step(Input::FoundNone, t), [Action::WakeAt(t + s(1000))]);
            t += s(1000);
            assert_eq!(m.step(Input::Tick, t), [Action::Probe]);
        }
        // The engine came back: re-attached.
        let back = m.step(
            Input::FoundLive {
                endpoint: ep(10),
                spawned_by_us: false,
            },
            t,
        );
        assert!(matches!(
            back[0],
            Action::Emit(SidecarEvent::Attached {
                spawned_by_us: false,
                ..
            })
        ));
        // Lost again and nothing comes back within 10 s: then this shell starts its own.
        m.step(Input::HealthFailed, t);
        m.step(Input::HealthFailed, t);
        m.step(Input::HealthFailed, t);
        assert_eq!(m.step(Input::FoundNone, t), [Action::WakeAt(t + s(1000))]);
        let late = t + s(10_000);
        assert_eq!(
            m.step(Input::FoundNone, late),
            [
                Action::Spawn { safe_mode: false },
                Action::WakeAt(late + s(100))
            ]
        );
        // Exits are only reported for our children; a stray one changes nothing.
        let mut m = Machine::new(cfg());
        m.step(Input::Start, t0);
        m.step(
            Input::FoundLive {
                endpoint: ep(9),
                spawned_by_us: false,
            },
            t0,
        );
        assert!(m.step(Input::Exited { code: Some(1) }, t0).is_empty());
        // The user cannot restart or stop it from here: restart reconnects, stop is a no-op.
        assert!(m.step(Input::UserStop, t0).is_empty());
        assert_eq!(
            m.step(Input::UserRestart { safe_mode: false }, t0),
            [Action::Probe]
        );
    }

    #[test]
    fn a_previously_spawned_engine_found_by_probing_is_ours() {
        let t0 = Instant::now();
        let mut m = Machine::new(cfg());
        m.step(
            Input::UserExternal {
                url: "ws://foh:7700/ws".to_owned(),
            },
            t0,
        );
        m.step(Input::Start, t0);
        m.step(
            Input::FoundLive {
                endpoint: ep(1),
                spawned_by_us: true,
            },
            t0,
        );
        assert!(matches!(
            m.state(),
            State::Attached {
                spawned_by_us: true,
                ..
            }
        ));
    }

    #[test]
    fn user_restart_terminates_and_respawns_with_a_fresh_history() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        m.step(Input::Exited { code: Some(1) }, t0);
        m.step(Input::Tick, t0 + s(1000));
        m.step(
            Input::Ready {
                endpoint: ep(2),
                safe_mode: false,
            },
            t0 + s(1000),
        );
        assert_eq!(
            m.step(Input::UserRestart { safe_mode: true }, t0 + s(2000)),
            [
                Action::Terminate,
                Action::Spawn { safe_mode: true },
                Action::WakeAt(t0 + s(2100))
            ]
        );
        assert_eq!(
            m.view(t0),
            StatusView::Spawning {
                attempt: 0,
                safe_mode: true
            }
        );
        // From Failed / Stopped / Restarting: spawn without terminating.
        for setup in [
            Input::Exited { code: Some(4) },
            Input::Exited { code: Some(0) },
            Input::Exited { code: Some(1) },
        ] {
            let mut m = attached_ours(t0);
            m.step(setup, t0);
            assert_eq!(
                m.step(Input::UserRestart { safe_mode: false }, t0),
                [
                    Action::Spawn { safe_mode: false },
                    Action::WakeAt(t0 + s(100))
                ]
            );
        }
    }

    #[test]
    fn user_stop_terminates_our_engine() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        assert_eq!(
            m.step(Input::UserStop, t0),
            [
                Action::Terminate,
                Action::Emit(SidecarEvent::Stopped { code: None })
            ]
        );
        assert_eq!(m.state(), &State::Stopped { code: None });
        // The exit that follows the terminate changes nothing.
        assert!(m.step(Input::Exited { code: None }, t0).is_empty());
        assert!(m.step(Input::UserStop, t0).is_empty());
        // Start from Stopped probes again.
        assert_eq!(m.step(Input::Start, t0), [Action::Probe]);
    }

    #[test]
    fn external_takes_over_from_any_state_and_start_returns() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        let url = "ws://192.168.1.20:7700/ws".to_owned();
        assert_eq!(
            m.step(Input::UserExternal { url: url.clone() }, t0),
            [Action::Emit(SidecarEvent::External { url: url.clone() })]
        );
        assert_eq!(m.view(t0), StatusView::External { url });
        assert!(m.step(Input::Tick, t0 + s(5000)).is_empty());
        assert!(m.step(Input::HealthFailed, t0).is_empty());
        assert!(m.step(Input::Exited { code: Some(1) }, t0).is_empty());
        assert_eq!(m.step(Input::Start, t0), [Action::Probe]);
    }

    #[test]
    fn start_while_busy_is_ignored_and_stale_probe_answers_too() {
        let t0 = Instant::now();
        let mut m = attached_ours(t0);
        assert!(m.step(Input::Start, t0).is_empty());
        assert!(m.step(Input::FoundNone, t0).is_empty());
        assert!(
            m.step(
                Input::FoundLive {
                    endpoint: ep(5),
                    spawned_by_us: false
                },
                t0
            )
            .is_empty()
        );
        assert!(
            m.step(Input::SpawnFailed(SidecarError::BindFailed), t0)
                .is_empty()
        );
        assert!(matches!(m.state(), State::Attached { .. }));
    }

    #[test]
    fn status_views_serialize_for_the_webview() {
        let t0 = Instant::now();
        let m = attached_ours(t0);
        let v = serde_json::to_value(m.view(t0)).unwrap();
        assert_eq!(v["state"], "attached");
        assert_eq!(v["spawned_by_us"], true);
        assert!(!v.to_string().contains("tok1"), "{v}");
        let v = serde_json::to_value(StatusView::Failed {
            error: SidecarError::CrashLoop {
                restarts: 3,
                window_s: 120,
            },
        })
        .unwrap();
        assert_eq!(v["state"], "failed");
        assert_eq!(v["error"]["kind"], "crash_loop");
        let v = serde_json::to_value(SidecarEvent::Restarted { attempt: 2 }).unwrap();
        assert_eq!(v, serde_json::json!({"type":"restarted","attempt":2}));
    }
}
