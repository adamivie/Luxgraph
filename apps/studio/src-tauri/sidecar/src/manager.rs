//! [`SidecarManager`]: one supervisor thread drives the [`Machine`](crate::Machine), performs
//! its actions (probe, spawn, readiness, health, terminate), waits with a `Condvar` timeout
//! (no sleeps), and publishes [`SidecarNotice`]s through the sink the shell installs (Tauri
//! `emit`).
//!
//! The child process handle lives on the supervisor thread only; the shared state is the
//! machine, the command inbox and the current log file. Slow work (health probes, a graceful
//! terminate) never runs with the lock held, so `status()` and `endpoint()` answer at once.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::health::{self, HealthStatus};
use crate::logs;
use crate::machine::{Action, Input, Machine, MachineConfig, SidecarEvent, StatusView};
use crate::process::{EngineChild, SpawnSpec};
use crate::runtime_file::RuntimeFile;
use crate::{Endpoint, SidecarError};

/// How often a spawned child is checked for an exit while nothing else is due.
const CHILD_POLL: Duration = Duration::from_millis(200);
/// Idle wait without a child or a deadline (any command wakes the thread at once).
const IDLE_WAIT: Duration = Duration::from_secs(3600);

/// Where things live and how the engine is started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarConfig {
    /// Runtime discovery dir (default [`crate::runtime_file::runtime_dir`]).
    pub runtime_dir: PathBuf,
    /// Bundled engine binary.
    pub engine_bin: PathBuf,
    /// Project for spawned engines (`None` = the engine's default project). Attaching
    /// prefers a running engine with this project open.
    pub project: Option<PathBuf>,
    /// Engine log dir (`<app log dir>/engine`).
    pub log_dir: PathBuf,
    /// Extra `studio` arguments.
    pub extra_args: Vec<OsString>,
    /// Extra environment for spawned engines.
    pub env: Vec<(OsString, OsString)>,
    /// State machine tunables.
    pub machine: MachineConfig,
    /// `/health` timeout (1 s).
    pub health_timeout: Duration,
    /// SIGTERM → SIGKILL grace when terminating (10 s).
    pub terminate_grace: Duration,
}

impl SidecarConfig {
    /// Defaults for `engine_bin` with logs in `log_dir`: the platform runtime dir, the
    /// engine's default project, 07 §2.2 timings.
    #[must_use]
    pub fn new(engine_bin: PathBuf, log_dir: PathBuf) -> Self {
        Self {
            runtime_dir: crate::runtime_file::runtime_dir(),
            engine_bin,
            project: None,
            log_dir,
            extra_args: Vec::new(),
            env: Vec::new(),
            machine: MachineConfig::default(),
            health_timeout: Duration::from_secs(1),
            terminate_grace: Duration::from_secs(10),
        }
    }
}

/// What the webview receives on `sidecar://event`: the event (if this change has one) and
/// the status after it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SidecarNotice {
    /// 07 §2.2 `SidecarEvent`, or `None` for a plain status change (probing, spawning).
    pub event: Option<SidecarEvent>,
    /// The status for the engine chip.
    pub status: StatusView,
}

/// Receives every notice, on the supervisor thread (must not block).
pub type EventSink = Arc<dyn Fn(&SidecarNotice) + Send + Sync>;

/// A request for the supervisor thread.
#[derive(Debug)]
enum Cmd {
    Input(Input),
    /// Quit with "Stop engine": wait for the exit `sys.shutdown` started, then terminate.
    StopEngine {
        wait_exit: Duration,
    },
}

#[derive(Debug)]
struct Inner {
    machine: Machine,
    inbox: VecDeque<Cmd>,
    stop: bool,
    /// Log file of the current (or last) spawn.
    log_file: Option<PathBuf>,
    /// Bumped each time a `StopEngine` finished.
    stops_done: u64,
}

/// Shared between the supervisor thread and the Tauri commands.
#[derive(Debug)]
struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic on the supervisor thread must not take the commands down with it.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, cmd: Cmd) {
        self.lock().inbox.push_back(cmd);
        self.wake.notify_all();
    }
}

/// The sidecar manager (07 §2.2).
pub struct SidecarManager {
    cfg: SidecarConfig,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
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
            inner: Mutex::new(Inner {
                machine: Machine::new(cfg.machine.clone()),
                inbox: VecDeque::from([Cmd::Input(Input::Start)]),
                stop: false,
                log_file: None,
                stops_done: 0,
            }),
            wake: Condvar::new(),
        });
        let sup = Supervisor {
            cfg: cfg.clone(),
            shared: Arc::clone(&shared),
            sink,
            child: None,
            deadline: None,
            last_status: None,
        };
        let thread = std::thread::Builder::new()
            .name("lux-sidecar".to_owned())
            .spawn(move || sup.run())
            .map_err(|e| SidecarError::Io(e.to_string()))?;
        Ok(Self {
            cfg,
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &SidecarConfig {
        &self.cfg
    }

    /// The endpoint and whether this shell spawned it, when attached (07 §2.2
    /// `engine_endpoint`), else the state as an error.
    ///
    /// # Errors
    /// The current non-attached state, for the webview's status screen.
    pub fn endpoint(&self) -> Result<(Endpoint, bool), StatusView> {
        let g = self.shared.lock();
        match g.machine.endpoint() {
            Some((e, ours)) => Ok((e.clone(), ours)),
            None => Err(g.machine.view(Instant::now())),
        }
    }

    /// Status for the engine chip.
    #[must_use]
    pub fn status(&self) -> StatusView {
        self.shared.lock().machine.view(Instant::now())
    }

    /// Look for an engine again (startup, "Reconnect", leaving a remote engine).
    pub fn reconnect(&self) {
        self.shared.push(Cmd::Input(Input::Start));
    }

    /// User restart (`engine_restart`): terminates a spawned engine and spawns a new one
    /// (resets the crash-loop history; `safe_mode` passes `--safe-mode`). An attached engine
    /// this shell did not start is not touched: the manager reconnects instead.
    pub fn restart(&self, safe_mode: bool) {
        self.shared
            .push(Cmd::Input(Input::UserRestart { safe_mode }));
    }

    /// Stop a spawned engine now (SIGTERM, then a hard kill after the grace period).
    pub fn stop(&self) {
        self.shared.push(Cmd::Input(Input::UserStop));
    }

    /// Quit with "Stop engine" (07 §2.2): the Studio has sent `sys.shutdown`; wait up to
    /// `wait_exit` for the spawned engine to exit by itself, then terminate it. Blocks until
    /// done (at most `wait_exit` + the terminate grace + 2 s). Returns `false` on timeout.
    pub fn stop_and_wait(&self, wait_exit: Duration) -> bool {
        let limit = wait_exit + self.cfg.terminate_grace + Duration::from_secs(2);
        let deadline = Instant::now() + limit;
        let mut g = self.shared.lock();
        let target = g.stops_done + 1;
        g.inbox.push_back(Cmd::StopEngine { wait_exit });
        self.shared.wake.notify_all();
        while g.stops_done < target {
            let now = Instant::now();
            if now >= deadline || g.stop {
                return false;
            }
            g = self
                .shared
                .wake
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// Switch to a remote engine (`External`).
    pub fn connect_remote(&self, url: String) {
        self.shared.push(Cmd::Input(Input::UserExternal { url }));
    }

    /// The tail of the current (or last) engine log.
    ///
    /// # Errors
    /// I/O errors; [`SidecarError::Io`] "no engine log yet" when nothing was spawned.
    pub fn logs_tail(&self, lines: u32) -> Result<String, SidecarError> {
        let file = self
            .shared
            .lock()
            .log_file
            .clone()
            .or_else(|| logs::latest(&self.cfg.log_dir));
        let Some(file) = file else {
            return Err(SidecarError::Io("no engine log yet".to_owned()));
        };
        logs::tail(&file, lines).map_err(|e| SidecarError::Io(format!("{}: {e}", file.display())))
    }

    /// Stops the supervisor thread without touching the engine (app exit: the engine keeps
    /// running unless the quit decision stopped it). Idempotent.
    pub fn shutdown(&self) {
        {
            let mut g = self.shared.lock();
            g.stop = true;
        }
        self.shared.wake.notify_all();
        let handle = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(h) = handle
            && h.join().is_err()
        {
            tracing::error!("the sidecar supervisor thread panicked");
        }
    }
}

impl Drop for SidecarManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// The supervisor thread's state.
struct Supervisor {
    cfg: SidecarConfig,
    shared: Arc<Shared>,
    sink: EventSink,
    child: Option<EngineChild>,
    deadline: Option<Instant>,
    /// Last status published (to publish plain status changes once).
    last_status: Option<StatusView>,
}

/// `Restarting.in_ms` changes every millisecond; status changes ignore it.
fn same_status(a: &StatusView, b: &StatusView) -> bool {
    match (a, b) {
        (
            StatusView::Restarting {
                attempt: x,
                max: mx,
                ..
            },
            StatusView::Restarting {
                attempt: y,
                max: my,
                ..
            },
        ) => x == y && mx == my,
        _ => a == b,
    }
}

impl Supervisor {
    fn run(mut self) {
        loop {
            self.poll_child();
            let cmds: Vec<Cmd> = {
                let mut g = self.shared.lock();
                if g.stop {
                    return;
                }
                let now = Instant::now();
                let due = self.deadline.is_some_and(|d| now >= d);
                if g.inbox.is_empty() && !due {
                    let mut wait = self
                        .deadline
                        .map_or(IDLE_WAIT, |d| d.saturating_duration_since(now));
                    if self.child.is_some() {
                        wait = wait.min(CHILD_POLL);
                    }
                    drop(
                        self.shared
                            .wake
                            .wait_timeout(g, wait)
                            .unwrap_or_else(PoisonError::into_inner),
                    );
                    continue;
                }
                g.inbox.drain(..).collect()
            };
            for cmd in cmds {
                match cmd {
                    Cmd::Input(i) => self.handle(i),
                    Cmd::StopEngine { wait_exit } => self.stop_engine(wait_exit),
                }
            }
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                self.deadline = None;
                self.handle(Input::Tick);
            }
        }
    }

    fn poll_child(&mut self) {
        let Some(child) = &mut self.child else {
            return;
        };
        match child.try_exit() {
            Ok(Some(code)) => {
                tracing::info!(pid = child.pid(), ?code, "engine exited");
                self.child = None;
                self.handle(Input::Exited { code });
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "cannot check the engine process"),
        }
    }

    /// Steps the machine with `input` and everything its actions answer.
    fn handle(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            let actions = self.shared.lock().machine.step(input, Instant::now());
            // Publish the new state before slow actions (a probe, a spawn) run.
            self.publish_if_changed();
            for action in actions {
                if let Some(next) = self.perform(action) {
                    queue.push_back(next);
                }
            }
        }
    }

    fn publish_if_changed(&mut self) {
        let status = self.status();
        if !self
            .last_status
            .as_ref()
            .is_some_and(|l| same_status(l, &status))
        {
            self.publish(None, status);
        }
    }

    fn status(&self) -> StatusView {
        self.shared.lock().machine.view(Instant::now())
    }

    fn publish(&mut self, event: Option<SidecarEvent>, status: StatusView) {
        self.last_status = Some(status.clone());
        (self.sink)(&SidecarNotice { event, status });
    }

    fn perform(&mut self, action: Action) -> Option<Input> {
        match action {
            Action::Probe => Some(self.probe()),
            Action::Spawn { safe_mode } => self.spawn(safe_mode).err().map(Input::SpawnFailed),
            Action::CheckReady => self.check_ready(),
            Action::CheckHealth => Some(self.check_health()),
            Action::Terminate => {
                self.terminate();
                None
            }
            Action::WakeAt(t) => {
                self.deadline = Some(t);
                None
            }
            Action::Emit(event) => {
                tracing::info!(?event, "sidecar");
                let status = self.status();
                self.publish(Some(event), status);
                None
            }
        }
    }

    fn probe(&self) -> Input {
        let mut live = RuntimeFile::live_in(&self.cfg.runtime_dir);
        // Prefer the engine that has our project open, else the lowest port (stable sort).
        if let Some(project) = &self.cfg.project {
            live.sort_by_key(|(_, f)| {
                !f.project
                    .as_deref()
                    .is_some_and(|p| same_path(Path::new(p), project))
            });
        }
        let ours = self.child.as_ref().map(EngineChild::pid);
        for (path, f) in live {
            match health::probe(&f.host(), f.port, self.cfg.health_timeout) {
                Ok(_) => {
                    tracing::info!(path = %path.display(), pid = f.pid, "attaching to a running engine");
                    return Input::FoundLive {
                        endpoint: f.endpoint(),
                        spawned_by_us: ours == Some(f.pid),
                    };
                }
                Err(e) => {
                    tracing::debug!(path = %path.display(), error = %e, "runtime file without a healthy engine");
                }
            }
        }
        Input::FoundNone
    }

    fn spawn(&mut self, safe_mode: bool) -> Result<(), SidecarError> {
        self.terminate();
        let log_file = logs::new_log_file(&self.cfg.log_dir)
            .map_err(|e| SidecarError::Io(format!("{}: {e}", self.cfg.log_dir.display())))?;
        if let Err(e) = logs::prune(&self.cfg.log_dir, logs::KEEP_LOGS) {
            tracing::warn!(error = %e, "cannot prune old engine logs");
        }
        let mut env = self.cfg.env.clone();
        // Plain text logs (the tail is shown in the Studio).
        env.push(("NO_COLOR".into(), "1".into()));
        let spec = SpawnSpec {
            engine_bin: self.cfg.engine_bin.clone(),
            project: self.cfg.project.clone(),
            safe_mode,
            log_file: log_file.clone(),
            extra_args: self.cfg.extra_args.clone(),
            env,
        };
        self.shared.lock().log_file = Some(log_file);
        let child = EngineChild::spawn(&spec)?;
        tracing::info!(pid = child.pid(), safe_mode, "engine spawned");
        self.child = Some(child);
        Ok(())
    }

    fn check_ready(&self) -> Option<Input> {
        let pid = self.child.as_ref()?.pid();
        let (_, f) = RuntimeFile::valid_in(&self.cfg.runtime_dir)
            .into_iter()
            .find(|(_, f)| f.pid == pid)?;
        let h = health::probe(&f.host(), f.port, self.cfg.health_timeout).ok()?;
        Some(Input::Ready {
            endpoint: f.endpoint(),
            safe_mode: h.status == HealthStatus::SafeMode,
        })
    }

    fn check_health(&self) -> Input {
        let target = self
            .shared
            .lock()
            .machine
            .endpoint()
            .map(|(e, _)| (e.port, e.url.clone()));
        let Some((port, url)) = target else {
            return Input::HealthFailed;
        };
        let host = host_of(&url);
        match health::probe(&host, port, self.cfg.health_timeout) {
            Ok(_) => Input::HealthOk,
            Err(e) => {
                tracing::warn!(error = %e, "engine health probe failed");
                Input::HealthFailed
            }
        }
    }

    fn terminate(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        match child.terminate(self.cfg.terminate_grace) {
            Ok(code) => tracing::info!(pid = child.pid(), ?code, "engine terminated"),
            Err(e) => tracing::error!(pid = child.pid(), error = %e, "cannot terminate the engine"),
        }
    }

    fn stop_engine(&mut self, wait_exit: Duration) {
        if let Some(child) = &mut self.child {
            match child.wait_exit(wait_exit) {
                Ok(Some(code)) => {
                    tracing::info!(pid = child.pid(), ?code, "engine exited after sys.shutdown");
                    self.child = None;
                }
                Ok(None) if wait_exit.is_zero() => {
                    tracing::info!(pid = child.pid(), "stopping the engine");
                }
                Ok(None) => tracing::warn!(
                    pid = child.pid(),
                    "engine still running after sys.shutdown; terminating it"
                ),
                Err(e) => tracing::warn!(error = %e, "cannot wait for the engine"),
            }
            self.terminate();
        }
        self.handle(Input::UserStop);
        let mut g = self.shared.lock();
        g.stops_done += 1;
        drop(g);
        self.shared.wake.notify_all();
    }
}

/// `ws://<host>:<port>/ws` → `<host>` (brackets kept for IPv6).
fn host_of(url: &str) -> String {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
        .unwrap_or(url);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rfind(':') {
        Some(i) if !authority[i..].contains(']') => authority[..i].to_owned(),
        _ => authority.to_owned(),
    }
}

/// Paths equal after canonicalisation (falls back to plain comparison).
fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn hosts_of_urls() {
        assert_eq!(host_of("ws://127.0.0.1:7700/ws"), "127.0.0.1");
        assert_eq!(host_of("ws://[::1]:7700/ws"), "[::1]");
        assert_eq!(host_of("ws://[::1]/ws"), "[::1]");
        assert_eq!(host_of("ws://foh/ws"), "foh");
    }

    #[test]
    fn restarting_countdowns_are_one_status() {
        let a = StatusView::Restarting {
            attempt: 1,
            max: 3,
            in_ms: 900,
        };
        let b = StatusView::Restarting {
            attempt: 1,
            max: 3,
            in_ms: 100,
        };
        let c = StatusView::Restarting {
            attempt: 2,
            max: 3,
            in_ms: 100,
        };
        assert!(same_status(&a, &b));
        assert!(!same_status(&a, &c));
        assert!(!same_status(&a, &StatusView::Probing));
    }

    fn collect() -> (EventSink, Arc<Mutex<Vec<SidecarNotice>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let sink: EventSink = Arc::new(move |n: &SidecarNotice| {
            s.lock().unwrap().push(n.clone());
        });
        (sink, seen)
    }

    fn wait_for(seen: &Mutex<Vec<SidecarNotice>>, pred: impl Fn(&SidecarNotice) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if seen.lock().unwrap().iter().any(&pred) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let all = seen.lock().unwrap().clone();
        unreachable!("condition not reached; notices: {all:#?}");
    }

    #[test]
    fn a_missing_engine_fails_and_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = SidecarConfig::new(dir.path().join("no-engine"), dir.path().join("logs"));
        cfg.runtime_dir = dir.path().join("run");
        let (sink, seen) = collect();
        let m = SidecarManager::start(cfg, sink).unwrap();
        wait_for(&seen, |n| {
            matches!(
                n.event,
                Some(SidecarEvent::Failed {
                    error: SidecarError::EngineMissing(_)
                })
            )
        });
        assert!(matches!(m.status(), StatusView::Failed { .. }));
        assert!(m.endpoint().is_err());
        // The plain status changes were published too: probing → spawning.
        let states: Vec<StatusView> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|n| n.status.clone())
            .collect();
        assert!(states.contains(&StatusView::Spawning {
            attempt: 0,
            safe_mode: false
        }));
        // A log file was created for the attempt, so the tail works (empty).
        assert_eq!(m.logs_tail(10).unwrap(), "");
        m.connect_remote("ws://foh:7700/ws".to_owned());
        wait_for(&seen, |n| {
            matches!(n.event, Some(SidecarEvent::External { .. }))
        });
        m.shutdown();
        m.shutdown();
    }

    /// A fake engine (shell script) that exits with a fixed code: the crash-loop path, end
    /// to end through the thread, with short timings.
    #[cfg(unix)]
    #[test]
    fn a_crashing_engine_loops_into_failed() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-engine");
        std::fs::write(&bin, "#!/bin/sh\necho boom >&2\nexit 1\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut cfg = SidecarConfig::new(bin, dir.path().join("logs"));
        cfg.runtime_dir = dir.path().join("run");
        cfg.machine.backoff = vec![Duration::from_millis(20)];
        let (sink, seen) = collect();
        let m = SidecarManager::start(cfg, sink).unwrap();
        wait_for(&seen, |n| {
            matches!(
                n.event,
                Some(SidecarEvent::Failed {
                    error: SidecarError::CrashLoop { restarts: 3, .. }
                })
            )
        });
        let restarts = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|n| matches!(n.event, Some(SidecarEvent::Restarted { .. })))
            .count();
        assert_eq!(restarts, 3);
        assert_eq!(m.logs_tail(5).unwrap(), "boom\n");
        // Four spawns, four logs.
        assert_eq!(
            std::fs::read_dir(dir.path().join("logs")).unwrap().count(),
            4
        );
    }
}
