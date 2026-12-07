//! Supervisor policy (01 §16), M1a owner key **supervisor**.
//!
//! * [`WatchdogCore`] evaluates the heartbeats every Supervisor wake (01 §16.1): it publishes
//!   "Render stalled since t" to [`OutputOverrides`] (Output then executes the
//!   [`StallPolicy`], 04 §10.5), raises [`HealthFlags`], and emits [`SupervisorEvent`]s for
//!   Control (Render hang restart, Output hang, safe-mode requests). It never allocates after
//!   construction: the Supervisor runs it on an `RtHighest` thread.
//! * [`RestartBudget`]: ≤ 3 Render restarts per 60 s, then safe mode (01 §16.4).
//! * [`BootJournal`]: `boot.json` crash-loop detection across process boots: ≥ 3 unclean
//!   boots within 120 s → safe mode (01 §16.5).
//! * [`CrashSignature`]: the panic location recorded without allocating, stored in the boot
//!   record of an unclean exit.

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use lux_api::SafeModeReason;
use lux_core::rt::{Heartbeat, OutputOverrides, StallPolicyRt};
use lux_core::time::MonoNs;
use serde::{Deserialize, Serialize};

/// What Output does while Render is stalled (`watchdog.render_stall`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StallPolicy {
    /// Keep resending the last good frame (default).
    #[default]
    Hold,
    /// Hold, then fade the held frame to black via the stall fader.
    FadeToBlack {
        /// Hold time before the fade, ms (default 3000).
        after_ms: u32,
        /// Fade duration, ms (default 1000).
        fade_ms: u32,
    },
    /// Black immediately.
    Blackout,
}

impl StallPolicy {
    /// The spec default fade (`after_ms: 3000, fade_ms: 1000`).
    pub const DEFAULT_FADE: Self = Self::FadeToBlack {
        after_ms: 3000,
        fade_ms: 1000,
    };

    /// The compact form Output reads from [`OutputOverrides`].
    #[must_use]
    pub const fn to_rt(self) -> StallPolicyRt {
        match self {
            Self::Hold => StallPolicyRt::Hold,
            Self::FadeToBlack { after_ms, fade_ms } => {
                StallPolicyRt::FadeToBlack { after_ms, fade_ms }
            }
            Self::Blackout => StallPolicyRt::Blackout,
        }
    }

    /// Parses the CLI / `engine.toml` spelling (`hold`, `fade_to_black`, `blackout`), with the
    /// fade timings for `fade_to_black`.
    ///
    /// # Errors
    /// A message naming the accepted values.
    pub fn parse(mode: &str, after_ms: u32, fade_ms: u32) -> Result<Self, String> {
        match mode {
            "hold" => Ok(Self::Hold),
            "fade_to_black" | "fade" => Ok(Self::FadeToBlack { after_ms, fade_ms }),
            "blackout" | "black" => Ok(Self::Blackout),
            other => Err(format!(
                "unknown stall policy {other:?} (expected hold, fade_to_black or blackout)"
            )),
        }
    }
}

/// Watched thread identity.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ThreadRole {
    /// Render.
    Render,
    /// Output.
    Output,
    /// Control.
    Control,
    /// Compiler.
    Compiler,
    /// Audio analysis.
    Audio,
    /// API runtime (tokio lag probe).
    Api,
}

impl ThreadRole {
    /// Short lowercase name (logs, status).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Render => "render",
            Self::Output => "output",
            Self::Control => "control",
            Self::Compiler => "compiler",
            Self::Audio => "audio",
            Self::Api => "api",
        }
    }
}

/// One watched heartbeat.
#[derive(Clone, Debug)]
pub struct WatchedThread {
    /// Role.
    pub role: ThreadRole,
    /// Heartbeat.
    pub heartbeat: Arc<Heartbeat>,
    /// Stall threshold, ns.
    pub stall_ns: u64,
}

/// Watchdog configuration (01 §16.1 defaults; `[watchdog]` in `engine.toml`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatchdogConfig {
    /// Render stall policy.
    pub render_stall: StallPolicy,
    /// Restart Render after a stall this long, ms (default 2000).
    pub render_restart_after_ms: u32,
    /// Output stall → critical health, ms (default 100).
    pub output_stall_ms: u32,
    /// Output stall → restart Output, ms (default 5000).
    pub output_restart_after_ms: u32,
    /// Control stall → API answers `Busy`, ms (default 2000).
    pub control_stall_ms: u32,
    /// Audio stall → features stale, ms (default 500).
    pub audio_stall_ms: u32,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            render_stall: StallPolicy::Hold,
            render_restart_after_ms: 2000,
            output_stall_ms: 100,
            output_restart_after_ms: 5000,
            control_stall_ms: 2000,
            audio_stall_ms: 500,
        }
    }
}

/// Supervisor → Control notifications (health, restarts, safe mode). Carry no heap data
/// except [`SupervisorEvent::RequestSafeMode`] built by Control itself.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SupervisorEvent {
    /// A thread crossed its stall threshold.
    Stalled {
        /// Role.
        role: ThreadRole,
        /// Last heartbeat.
        since: MonoNs,
    },
    /// A stalled thread recovered.
    Recovered {
        /// Role.
        role: ThreadRole,
        /// Stall duration.
        stalled_for: Duration,
    },
    /// Render is hung past `render_restart_after`: Control must start a new Render thread
    /// (01 §16.4). `count` is the number of hangs so far in this process.
    RenderRestart {
        /// Hangs so far (1 = first).
        count: u32,
    },
    /// Output has been hung past `output_restart_after` (01 §16.1).
    OutputHung {
        /// Last heartbeat.
        since: MonoNs,
    },
    /// Restart budget exhausted / second hang → process restart into safe mode.
    RequestSafeMode(SafeModeReason),
}

/// Health flags derived from heartbeats, readable lock-free by Control and the API (the API
/// answers `Busy` while Control is stalled, 01 §16.1).
#[derive(Debug, Default)]
pub struct HealthFlags {
    render_stalled: AtomicBool,
    output_stalled: AtomicBool,
    control_stalled: AtomicBool,
    compiler_stalled: AtomicBool,
}

impl HealthFlags {
    /// Is `role` currently stalled?
    #[must_use]
    pub fn stalled(&self, role: ThreadRole) -> bool {
        self.flag(role).is_some_and(|f| f.load(Ordering::Acquire))
    }

    fn flag(&self, role: ThreadRole) -> Option<&AtomicBool> {
        match role {
            ThreadRole::Render => Some(&self.render_stalled),
            ThreadRole::Output => Some(&self.output_stalled),
            ThreadRole::Control => Some(&self.control_stalled),
            ThreadRole::Compiler => Some(&self.compiler_stalled),
            ThreadRole::Audio | ThreadRole::Api => None,
        }
    }

    fn set(&self, role: ThreadRole, on: bool) {
        if let Some(f) = self.flag(role) {
            f.store(on, Ordering::Release);
        }
    }
}

/// Stall bookkeeping of one watched thread.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Tracked {
    stalled_since: Option<MonoNs>,
    /// The long-stall action (restart / hung report) was taken for the current stall.
    escalated: bool,
    stalls: u64,
    /// Heartbeats are measured from no earlier than this (set by [`WatchdogCore::reset`]:
    /// a replacement thread shares the old heartbeat and gets a start-up grace).
    floor: MonoNs,
}

/// Start-up grace for a replacement thread after [`WatchdogCore::reset`].
pub const RESET_GRACE: Duration = Duration::from_millis(250);

/// What [`WatchdogCore::evaluate`] found for one thread this wake.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Transition {
    Stalled(MonoNs),
    Recovered(MonoNs),
    Escalate(MonoNs),
}

/// The heartbeat evaluator run by the Supervisor every 10 ms (01 §16.1). Allocation-free
/// after construction.
#[derive(Debug)]
pub struct WatchdogCore {
    cfg: WatchdogConfig,
    watched: Box<[(WatchedThread, Tracked)]>,
    overrides: Arc<OutputOverrides>,
    flags: Arc<HealthFlags>,
    render_hangs: u32,
}

impl WatchdogCore {
    /// Watches `watched` with `cfg`, publishing to `overrides` and `flags`. Installs the stall
    /// policy into `overrides`.
    #[must_use]
    pub fn new(
        cfg: WatchdogConfig,
        watched: Vec<WatchedThread>,
        overrides: Arc<OutputOverrides>,
        flags: Arc<HealthFlags>,
    ) -> Self {
        overrides.set_stall_policy(cfg.render_stall.to_rt());
        Self {
            watched: watched
                .into_iter()
                .map(|w| (w, Tracked::default()))
                .collect(),
            cfg,
            overrides,
            flags,
            render_hangs: 0,
        }
    }

    /// Configuration in use.
    #[must_use]
    pub fn config(&self) -> &WatchdogConfig {
        &self.cfg
    }

    /// Render hangs seen so far.
    #[must_use]
    pub const fn render_hangs(&self) -> u32 {
        self.render_hangs
    }

    /// Long-stall threshold of `role` (ns), if it has one.
    fn escalate_ns(&self, role: ThreadRole) -> Option<u64> {
        let ms = match role {
            ThreadRole::Render => self.cfg.render_restart_after_ms,
            ThreadRole::Output => self.cfg.output_restart_after_ms,
            _ => return None,
        };
        Some(u64::from(ms) * 1_000_000)
    }

    /// Evaluates every heartbeat at `now` and reports events through `emit`.
    pub fn evaluate(&mut self, now: MonoNs, emit: &mut impl FnMut(SupervisorEvent)) {
        for i in 0..self.watched.len() {
            let role = self.watched[i].0.role;
            let escalate_ns = self.escalate_ns(role);
            let (w, st) = &mut self.watched[i];
            let Some(t) = evaluate_one(w, st, now, escalate_ns) else {
                continue;
            };
            match t {
                Transition::Stalled(since) => {
                    self.flags.set(role, true);
                    if role == ThreadRole::Render {
                        self.overrides.set_render_stalled(Some(since));
                    }
                    emit(SupervisorEvent::Stalled { role, since });
                }
                Transition::Recovered(since) => {
                    self.flags.set(role, false);
                    if role == ThreadRole::Render {
                        self.overrides.set_render_stalled(None);
                    }
                    emit(SupervisorEvent::Recovered {
                        role,
                        stalled_for: Duration::from_nanos(now.0.saturating_sub(since.0)),
                    });
                }
                Transition::Escalate(since) => match role {
                    ThreadRole::Render => {
                        self.render_hangs += 1;
                        if self.render_hangs >= 2 {
                            emit(SupervisorEvent::RequestSafeMode(
                                SafeModeReason::RenderUnstable,
                            ));
                        } else {
                            emit(SupervisorEvent::RenderRestart {
                                count: self.render_hangs,
                            });
                        }
                    }
                    ThreadRole::Output => emit(SupervisorEvent::OutputHung { since }),
                    _ => {}
                },
            }
        }
    }

    /// Forgets the stall state of `role` because a replacement thread was started at `now`:
    /// the watch restarts from `now` + [`RESET_GRACE`] (the replacement shares the old
    /// heartbeat, whose last beat is stale). Clears the Render stall signal for Output.
    pub fn reset(&mut self, role: ThreadRole, now: MonoNs) {
        for (w, st) in &mut self.watched {
            if w.role == role {
                *st = Tracked {
                    stalls: st.stalls,
                    floor: now + RESET_GRACE,
                    ..Tracked::default()
                };
            }
        }
        self.flags.set(role, false);
        if role == ThreadRole::Render {
            self.overrides.set_render_stalled(None);
        }
    }
}

/// Evaluates one heartbeat. A thread that has never beaten is starting, not stalled.
fn evaluate_one(
    w: &WatchedThread,
    st: &mut Tracked,
    now: MonoNs,
    escalate_ns: Option<u64>,
) -> Option<Transition> {
    let sample = w.heartbeat.sample();
    if sample.at == MonoNs::ZERO && st.floor == MonoNs::ZERO {
        return None;
    }
    let at = sample.at.max(st.floor);
    let stalled = now.0.saturating_sub(at.0) > w.stall_ns;
    match (stalled, st.stalled_since) {
        (true, None) => {
            st.stalled_since = Some(at);
            st.escalated = false;
            st.stalls += 1;
            Some(Transition::Stalled(sample.at))
        }
        (true, Some(since)) => {
            let long = escalate_ns.is_some_and(|e| now.0.saturating_sub(since.0) > e);
            if long && !st.escalated {
                st.escalated = true;
                Some(Transition::Escalate(since))
            } else {
                None
            }
        }
        (false, Some(since)) => {
            st.stalled_since = None;
            st.escalated = false;
            Some(Transition::Recovered(since))
        }
        (false, None) => None,
    }
}

/// Sliding-window restart budget (01 §16.4: ≤ 3 restarts per 60 s).
#[derive(Clone, Debug)]
pub struct RestartBudget {
    window: Duration,
    max: usize,
    recent: VecDeque<MonoNs>,
}

impl RestartBudget {
    /// Budget of `max` restarts per `window`.
    #[must_use]
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            window,
            max,
            recent: VecDeque::with_capacity(max + 1),
        }
    }

    /// Spec default: 3 per 60 s.
    #[must_use]
    pub fn spec_default() -> Self {
        Self::new(3, Duration::from_secs(60))
    }

    /// Record a restart at `now`; returns `false` if the budget is exhausted (→ safe mode).
    pub fn record(&mut self, now: MonoNs) -> bool {
        let window_ns = u64::try_from(self.window.as_nanos()).unwrap_or(u64::MAX);
        while self
            .recent
            .front()
            .is_some_and(|t| now.0.saturating_sub(t.0) >= window_ns)
        {
            self.recent.pop_front();
        }
        self.recent.push_back(now);
        self.recent.len() < self.max
    }

    /// Restarts in the current window.
    #[must_use]
    pub fn count(&self) -> usize {
        self.recent.len()
    }
}

/// Schema tag of `boot.json`.
pub const BOOT_JOURNAL_SCHEMA: &str = "luxgraph/boot@1.0.0";

/// One boot record in `<state_dir>/boot.json` (last 8 kept).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootRecord {
    /// Unix ms at start.
    pub started_ms: u64,
    /// Exited cleanly.
    pub clean_exit: bool,
    /// Crash signature (panic location / GPU init marker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crash_signature: Option<String>,
    /// Process id (diagnostics only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// Crash-loop detector (01 §16.5).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootJournal {
    /// Schema tag ([`BOOT_JOURNAL_SCHEMA`]).
    #[serde(default = "boot_schema")]
    pub schema: String,
    /// Newest last.
    pub boots: Vec<BootRecord>,
}

fn boot_schema() -> String {
    BOOT_JOURNAL_SCHEMA.to_owned()
}

impl BootJournal {
    /// Boots kept.
    pub const KEEP: usize = 8;
    /// Window for crash-loop detection.
    pub const WINDOW_MS: u64 = 120_000;
    /// Unclean boots in the window that trigger safe mode.
    pub const THRESHOLD: usize = 3;

    /// Safe-mode decision at boot (before recording the current boot).
    #[must_use]
    pub fn safe_mode_reason(&self, now_ms: u64, requested: bool) -> Option<SafeModeReason> {
        let unclean: Vec<&BootRecord> = self
            .boots
            .iter()
            .filter(|b| now_ms.saturating_sub(b.started_ms) <= Self::WINDOW_MS && !b.clean_exit)
            .collect();
        if unclean.len() >= Self::THRESHOLD {
            let signature = unclean.iter().rev().find_map(|b| b.crash_signature.clone());
            return Some(SafeModeReason::CrashLoop { signature });
        }
        requested.then_some(SafeModeReason::Requested)
    }

    /// Append the current boot (unclean until [`BootJournal::mark_clean`]), keeping 8.
    pub fn push(&mut self, started_ms: u64) {
        self.boots.push(BootRecord {
            started_ms,
            clean_exit: false,
            crash_signature: None,
            pid: Some(std::process::id()),
        });
        let excess = self.boots.len().saturating_sub(Self::KEEP);
        self.boots.drain(..excess);
    }

    /// Mark the newest boot clean (orderly shutdown).
    pub fn mark_clean(&mut self) {
        if let Some(b) = self.boots.last_mut() {
            b.clean_exit = true;
        }
    }

    /// Record a crash signature on the newest boot (it stays unclean).
    pub fn mark_crashed(&mut self, signature: Option<String>) {
        if let Some(b) = self.boots.last_mut() {
            b.clean_exit = false;
            if signature.is_some() {
                b.crash_signature = signature;
            }
        }
    }

    /// Load `boot.json` (missing → empty).
    ///
    /// # Errors
    /// I/O errors other than "not found"; malformed content as
    /// [`std::io::ErrorKind::InvalidData`].
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::empty()),
            Err(e) => return Err(e),
        };
        let mut j: Self = serde_json::from_slice(&bytes)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let excess = j.boots.len().saturating_sub(Self::KEEP);
        j.boots.drain(..excess);
        Ok(j)
    }

    /// An empty journal with the current schema tag.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            schema: boot_schema(),
            boots: Vec::new(),
        }
    }

    /// Write atomically (tmp + fsync + rename), creating the directory if needed.
    ///
    /// # Errors
    /// I/O errors.
    pub fn store(&self, path: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        write_atomic(path, &bytes)
    }
}

/// Writes `bytes` to `path` atomically: a temporary sibling is written and fsynced, then
/// renamed over `path` (and the directory fsynced on Unix). The file is created user-only
/// (`0600`) on Unix.
///
/// # Errors
/// I/O errors.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        // User-only: these files hold crash signatures or token hashes.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        #[cfg(unix)]
        if let Ok(d) = std::fs::File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Default `boot.json` location under the state dir.
#[must_use]
pub fn boot_journal_path(state_dir: &Path) -> PathBuf {
    state_dir.join("boot.json")
}

/// The state dir: `<data_dir>/state` (`LUXGRAPH_DATA_DIR` overrides the data dir).
#[must_use]
pub fn state_dir() -> PathBuf {
    lux_persist::dirs::data_dir().join("state")
}

/// Unix time in ms.
#[must_use]
pub fn unix_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The boot decision: the journal with this boot recorded (unclean) and the safe-mode
/// reason, if any. Call [`BootGuard::finish`] at exit.
#[derive(Debug)]
pub struct BootGuard {
    path: PathBuf,
    journal: BootJournal,
    /// Safe mode for this boot.
    pub safe_mode: Option<SafeModeReason>,
}

impl BootGuard {
    /// Reads `path`, decides safe mode for this boot (`requested` = `--safe-mode`) and records
    /// the boot as unclean. A corrupt or unwritable journal is reported through `warn` and
    /// never prevents startup.
    pub fn begin(path: PathBuf, now_ms: u64, requested: bool, warn: impl Fn(String)) -> Self {
        let mut journal = BootJournal::load(&path).unwrap_or_else(|e| {
            warn(format!(
                "{} is unreadable ({e}); crash-loop history reset",
                path.display()
            ));
            BootJournal::empty()
        });
        let safe_mode = journal.safe_mode_reason(now_ms, requested);
        journal.push(now_ms);
        if let Err(e) = journal.store(&path) {
            warn(format!(
                "cannot write {} ({e}); crash-loop detection is degraded",
                path.display()
            ));
        }
        Self {
            path,
            journal,
            safe_mode,
        }
    }

    /// The journal (this boot last).
    #[must_use]
    pub fn journal(&self) -> &BootJournal {
        &self.journal
    }

    /// Records the end of this boot: clean, or unclean with the crash signature.
    ///
    /// # Errors
    /// I/O errors writing the journal.
    pub fn finish(mut self, clean: bool, signature: Option<String>) -> std::io::Result<()> {
        if clean {
            self.journal.mark_clean();
        } else {
            self.journal.mark_crashed(signature);
        }
        self.journal.store(&self.path)
    }
}

/// Size of the crash-signature buffer.
pub const CRASH_SIGNATURE_BYTES: usize = 256;

/// The last panic location (`file:line:col` and thread role), written by the panic hook
/// without allocating (01 §19.4) and read at exit into the boot record.
#[derive(Debug)]
pub struct CrashSignature {
    lock: AtomicBool,
    len: AtomicU8,
    buf: std::cell::UnsafeCell<[u8; CRASH_SIGNATURE_BYTES]>,
}

// SAFETY: `buf` is only accessed while `lock` is held (acquired with a compare-exchange that
// never blocks; contenders give up), so there is never concurrent access to the bytes.
unsafe impl Sync for CrashSignature {}

impl CrashSignature {
    /// Empty.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lock: AtomicBool::new(false),
            len: AtomicU8::new(0),
            buf: std::cell::UnsafeCell::new([0; CRASH_SIGNATURE_BYTES]),
        }
    }

    /// Records `args` (truncated to the buffer). Never blocks and never allocates; a concurrent
    /// writer or reader makes this call a no-op.
    pub fn record(&self, args: std::fmt::Arguments<'_>) {
        if self
            .lock
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        // SAFETY: the lock is held (see the `Sync` impl).
        let buf = unsafe { &mut *self.buf.get() };
        let mut w = FixedWriter { buf, len: 0 };
        let _ = std::fmt::write(&mut w, args);
        let len = u8::try_from(w.len.min(usize::from(u8::MAX))).unwrap_or(u8::MAX);
        self.len.store(len, Ordering::Relaxed);
        self.lock.store(false, Ordering::Release);
    }

    /// The recorded signature, if any (allocates; not for RT threads).
    #[must_use]
    pub fn get(&self) -> Option<String> {
        if self
            .lock
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return None;
        }
        let len = usize::from(self.len.load(Ordering::Relaxed));
        // SAFETY: the lock is held (see the `Sync` impl).
        let buf = unsafe { &*self.buf.get() };
        let s = (len > 0).then(|| String::from_utf8_lossy(&buf[..len]).into_owned());
        self.lock.store(false, Ordering::Release);
        s
    }
}

impl Default for CrashSignature {
    fn default() -> Self {
        Self::new()
    }
}

struct FixedWriter<'a> {
    buf: &'a mut [u8; CRASH_SIGNATURE_BYTES],
    len: usize,
}

impl std::fmt::Write for FixedWriter<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        // Keep within u8::MAX so the length fits the atomic.
        let cap = CRASH_SIGNATURE_BYTES.min(usize::from(u8::MAX));
        let room = cap.saturating_sub(self.len);
        let mut take = s.len().min(room);
        while take > 0 && !s.is_char_boundary(take) {
            take -= 1;
        }
        self.buf[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
        self.len += take;
        Ok(())
    }
}

/// The process-wide crash signature filled by [`install_panic_hook`].
pub static CRASH_SIGNATURE: CrashSignature = CrashSignature::new();

/// Installs a panic hook that records the panic location in [`CRASH_SIGNATURE`] (no
/// allocation) before delegating to the previous hook. Call once from `main`.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(loc) = info.location() {
            let thread = std::thread::current();
            CRASH_SIGNATURE.record(format_args!(
                "panic at {}:{}:{} on {}",
                loc.file(),
                loc.line(),
                loc.column(),
                thread.name().unwrap_or("?")
            ));
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_budget_three_per_minute() {
        let mut b = RestartBudget::spec_default();
        let s = 1_000_000_000;
        assert!(b.record(MonoNs(0)));
        assert!(b.record(MonoNs(10 * s)));
        assert!(
            !b.record(MonoNs(20 * s)),
            "third restart within 60 s exhausts the budget"
        );
        let mut b = RestartBudget::spec_default();
        assert!(b.record(MonoNs(0)));
        assert!(b.record(MonoNs(30 * s)));
        assert!(b.record(MonoNs(61 * s)), "first restart left the window");
        assert_eq!(b.count(), 2);
    }

    #[test]
    fn crash_loop_detection() {
        let mut j = BootJournal::default();
        for t in [0, 10_000, 20_000] {
            j.push(t);
        }
        assert!(matches!(
            j.safe_mode_reason(30_000, false),
            Some(SafeModeReason::CrashLoop { .. })
        ));
        assert_eq!(j.safe_mode_reason(200_000, false), None);
        j.mark_clean();
        assert_eq!(
            j.safe_mode_reason(30_000, true),
            Some(SafeModeReason::Requested)
        );
        for t in 0..20 {
            j.push(t);
        }
        assert_eq!(j.boots.len(), BootJournal::KEEP);
    }

    #[test]
    fn boot_journal_round_trip_and_crash_loop_across_boots() {
        let dir = tempfile::tempdir().unwrap();
        let path = boot_journal_path(&dir.path().join("state"));
        assert_eq!(BootJournal::load(&path).unwrap().boots.len(), 0);
        let warn = |m: String| panic!("unexpected warning: {m}");
        // Three boots that never finish (crash, kill -9) within 120 s …
        for (i, t) in [1_000u64, 21_000, 41_000].into_iter().enumerate() {
            let g = BootGuard::begin(path.clone(), t, false, warn);
            assert_eq!(g.safe_mode, None, "boot {i}");
            if i == 2 {
                g.finish(false, Some("panic at x.rs:1:1".into())).unwrap();
            } else {
                drop(g); // process died: the record stays unclean
            }
        }
        // … the fourth boot enters safe mode with the last signature.
        let g = BootGuard::begin(path.clone(), 61_000, false, warn);
        assert_eq!(
            g.safe_mode,
            Some(SafeModeReason::CrashLoop {
                signature: Some("panic at x.rs:1:1".into())
            })
        );
        g.finish(true, None).unwrap();
        let j = BootJournal::load(&path).unwrap();
        assert_eq!(j.schema, BOOT_JOURNAL_SCHEMA);
        assert_eq!(j.boots.len(), 4);
        assert!(j.boots.last().unwrap().clean_exit);
        // Later than the window: normal boot; `--safe-mode` asks explicitly.
        let g = BootGuard::begin(path.clone(), 500_000, true, warn);
        assert_eq!(g.safe_mode, Some(SafeModeReason::Requested));
    }

    #[test]
    fn corrupt_boot_journal_is_reported_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("boot.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(
            BootJournal::load(&path).unwrap_err().kind(),
            std::io::ErrorKind::InvalidData
        );
        let warned = std::cell::Cell::new(false);
        let g = BootGuard::begin(path.clone(), 0, false, |_| warned.set(true));
        assert!(warned.get());
        assert_eq!(g.journal().boots.len(), 1);
        assert_eq!(BootJournal::load(&path).unwrap().boots.len(), 1);
    }

    fn core(cfg: WatchdogConfig) -> (WatchdogCore, Arc<Heartbeat>, Arc<Heartbeat>) {
        let render = Arc::new(Heartbeat::new());
        let output = Arc::new(Heartbeat::new());
        let core = WatchdogCore::new(
            cfg,
            vec![
                WatchedThread {
                    role: ThreadRole::Render,
                    heartbeat: Arc::clone(&render),
                    stall_ns: 50_000_000,
                },
                WatchedThread {
                    role: ThreadRole::Output,
                    heartbeat: Arc::clone(&output),
                    stall_ns: 100_000_000,
                },
            ],
            Arc::new(OutputOverrides::new(true)),
            Arc::new(HealthFlags::default()),
        );
        (core, render, output)
    }

    fn run(core: &mut WatchdogCore, now: u64) -> Vec<SupervisorEvent> {
        let mut v = Vec::new();
        core.evaluate(MonoNs(now), &mut |e| v.push(e));
        v
    }

    #[test]
    fn render_stall_signals_output_then_restart_then_safe_mode() {
        let ms = 1_000_000;
        let (mut c, render, output) = core(WatchdogConfig {
            render_stall: StallPolicy::DEFAULT_FADE,
            ..WatchdogConfig::default()
        });
        assert_eq!(
            c.overrides.stall_policy(),
            StallPolicyRt::FadeToBlack {
                after_ms: 3000,
                fade_ms: 1000
            }
        );
        assert!(run(&mut c, 10 * ms).is_empty(), "not started yet");
        render.beat(1, MonoNs(10 * ms));
        output.beat(1, MonoNs(10 * ms));
        assert!(run(&mut c, 40 * ms).is_empty());
        output.beat(2, MonoNs(70 * ms));
        let ev = run(&mut c, 70 * ms);
        assert_eq!(
            ev,
            vec![SupervisorEvent::Stalled {
                role: ThreadRole::Render,
                since: MonoNs(10 * ms)
            }]
        );
        assert_eq!(c.overrides.render_stalled_since(), Some(MonoNs(10 * ms)));
        assert!(c.flags.stalled(ThreadRole::Render));
        // Recovery clears the signal.
        render.beat(2, MonoNs(100 * ms));
        let ev = run(&mut c, 100 * ms);
        assert!(matches!(
            ev.as_slice(),
            [SupervisorEvent::Recovered {
                role: ThreadRole::Render,
                ..
            }]
        ));
        assert_eq!(c.overrides.render_stalled_since(), None);
        // A hang past 2 s asks for one restart, once.
        let mut restarts = 0;
        for t in (110..2_300).step_by(10) {
            output.beat(t, MonoNs(t * ms));
            for e in run(&mut c, t * ms) {
                if matches!(e, SupervisorEvent::RenderRestart { count: 1 }) {
                    restarts += 1;
                }
            }
        }
        assert_eq!(restarts, 1);
        // The replacement beats; a second hang requests safe mode.
        c.reset(ThreadRole::Render, MonoNs(2_300 * ms));
        // Until the replacement beats, the stale heartbeat does not count as a second hang.
        output.beat(2_400, MonoNs(2_400 * ms));
        assert!(run(&mut c, 2_400 * ms).is_empty());
        render.beat(1, MonoNs(2_500 * ms));
        let mut safe = false;
        for t in (2_410..4_800).step_by(10) {
            output.beat(t, MonoNs(t * ms));
            for e in run(&mut c, t * ms) {
                safe |= e == SupervisorEvent::RequestSafeMode(SafeModeReason::RenderUnstable);
            }
        }
        assert!(safe);
        assert_eq!(c.render_hangs(), 2);
    }

    #[test]
    fn output_hang_is_reported_once() {
        let ms = 1_000_000;
        let (mut c, render, output) = core(WatchdogConfig::default());
        output.beat(1, MonoNs(ms));
        let mut stalled = 0;
        let mut hung = 0;
        for t in (2..6_000).step_by(10) {
            render.beat(t, MonoNs(t * ms));
            for e in run(&mut c, t * ms) {
                match e {
                    SupervisorEvent::Stalled {
                        role: ThreadRole::Output,
                        ..
                    } => stalled += 1,
                    SupervisorEvent::OutputHung { .. } => hung += 1,
                    _ => {}
                }
            }
        }
        assert_eq!((stalled, hung), (1, 1));
        assert!(c.flags.stalled(ThreadRole::Output));
        assert_eq!(c.overrides.render_stalled_since(), None);
    }

    #[test]
    fn stall_policy_parse_and_serde() {
        assert_eq!(StallPolicy::parse("hold", 0, 0), Ok(StallPolicy::Hold));
        assert_eq!(
            StallPolicy::parse("fade_to_black", 3000, 1000),
            Ok(StallPolicy::DEFAULT_FADE)
        );
        assert_eq!(
            StallPolicy::parse("blackout", 0, 0),
            Ok(StallPolicy::Blackout)
        );
        assert!(StallPolicy::parse("nope", 0, 0).is_err());
        let j = serde_json::to_value(StallPolicy::DEFAULT_FADE).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"mode": "fade_to_black", "after_ms": 3000, "fade_ms": 1000})
        );
        assert_eq!(StallPolicy::Blackout.to_rt(), StallPolicyRt::Blackout);
    }

    #[test]
    fn crash_signature_is_bounded_and_utf8_safe() {
        let s = CrashSignature::new();
        assert_eq!(s.get(), None);
        s.record(format_args!("panic at {}:{}", "a.rs", 3));
        assert_eq!(s.get().as_deref(), Some("panic at a.rs:3"));
        let long = "é".repeat(400);
        s.record(format_args!("{long}"));
        let got = s.get().unwrap();
        assert!(got.len() <= usize::from(u8::MAX));
        assert!(got.chars().all(|c| c == 'é'));
    }
}
