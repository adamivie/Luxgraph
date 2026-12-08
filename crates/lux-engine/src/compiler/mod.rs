//! The Compiler thread (01 §7, channel C20), M1a owner key **compiler**.
//!
//! Control owns *scheduling* ([`CompileScheduler`]: latest-wins, 33 ms gesture debounce,
//! warn at 500 ms, cooperative cancel at 30 s), publication and retirement. The Compiler
//! thread ([`CompilerThread`]) owns the [`ShowCompiler`] and is the only place a
//! [`CompiledShow`] is assembled (ERRATA E5); it returns a [`CompileOutcome`] carrying the
//! ready-to-push [`ShowSwap`]. Value-only dirt never reaches this module: Control turns
//! `DirtySet::value_updates` into `ControlEvent::SetDocValue` directly (01 §7.3).

pub mod graph_cache;
pub mod graveyard;
pub mod shader_fallback;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use lux_core::rt::{ThreadClass, promote_current_thread};
use lux_core::{Diagnostic, DocRev, Epoch};
use lux_model::{DirtySet, Document};

use crate::compile::{CompileError, ShowCompiler};
use crate::node_tap::NodeTapRequest;
use crate::show::{CompiledShow, ShowSwap};

pub use graveyard::{GraceConfig, GraceKey, GracePool, Graveyard, GraveyardStats, Tomb};

/// C20 job bound (01 §9): one queued job; Control holds further dirt as pending (latest-wins).
pub const C20_CAPACITY: usize = 1;

/// Compile scheduling knobs (01 §7.5).
#[derive(Clone, Debug, PartialEq)]
pub struct CompileConfig {
    /// Debounce while a gesture is active (default 33 ms).
    pub gesture_debounce: Duration,
    /// Log a warning / `engine.status.compiling` badge after (default 500 ms).
    pub warn_after: Duration,
    /// Cooperative cancel after (default 30 s).
    pub cancel_after: Duration,
}

impl Default for CompileConfig {
    fn default() -> Self {
        Self {
            gesture_debounce: Duration::from_millis(33),
            warn_after: Duration::from_millis(500),
            cancel_after: Duration::from_secs(30),
        }
    }
}

/// Monotonic job id.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompileJobId(pub u64);

/// Why a compile was requested.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CompileReason {
    /// Document edit(s).
    Edit,
    /// Project open / recover (full compile, 01 §7.7).
    ProjectSwitch,
    /// Settings change requiring a full rebuild (dirt hints ignored; carries kept).
    Full,
    /// Render lost its state (restart): full rebuild with no state or slot carry.
    Reset,
}

impl CompileReason {
    /// Strength order for merging requests: `Edit < Full < ProjectSwitch < Reset`.
    const fn rank(self) -> u8 {
        match self {
            Self::Edit => 0,
            Self::Full => 1,
            Self::ProjectSwitch => 2,
            Self::Reset => 3,
        }
    }

    /// The stronger of two reasons.
    #[must_use]
    pub const fn max(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }

    /// Whether the compiler must forget the published-epoch mirror first (no carries).
    #[must_use]
    pub const fn resets(self) -> bool {
        matches!(self, Self::ProjectSwitch | Self::Reset)
    }
}

/// One compile request (C20, Control → Compiler).
#[derive(Debug)]
pub struct CompileJob {
    /// Id.
    pub id: CompileJobId,
    /// O(1) document snapshot.
    pub doc: Box<Document>,
    /// Its revision.
    pub rev: DocRev,
    /// Accumulated dirt since the last *installed* compile.
    pub dirty: DirtySet,
    /// Epoch to assign to the result.
    pub epoch: Epoch,
    /// Render rate.
    pub render_hz: f32,
    /// Reason.
    pub reason: CompileReason,
    /// Cooperative cancel flag (set by Control after `cancel_after`).
    pub cancel: Arc<AtomicBool>,
    /// Node states to rebuild fresh (02 §8.6: they panicked); see
    /// [`ShowCompiler::force_fresh`].
    pub fresh: Vec<(lux_graph::GraphInstanceId, lux_core::id::NodeId)>,
    /// The open `node_tap` previews to compile with (01-10); `None` keeps the compiler's
    /// current set ([`ShowCompiler::set_node_taps`]). Control fills it after
    /// [`CompileScheduler::poll`].
    pub taps: Option<Arc<[NodeTapRequest]>>,
    /// A GPU device re-created after a loss (01 §8.4): the compiler switches to it before
    /// compiling ([`ShowCompiler::set_gpu_device`]). Control fills it after
    /// [`CompileScheduler::poll`].
    pub gpu: Option<Arc<lux_render::gpu::GpuContext>>,
}

/// Result of a job (Compiler → Control).
#[derive(Debug)]
pub struct CompileOutcome {
    /// Job.
    pub id: CompileJobId,
    /// Rev compiled.
    pub rev: DocRev,
    /// The swap package (show + state plan + slot carry + runtimes), or the internal error.
    /// Content problems are diagnostics inside the show, never `Err`.
    pub result: Result<Box<ShowSwap>, CompileError>,
    /// Wall time.
    pub duration: Duration,
    /// `true` if the job observed its cancel flag and stopped early (`result` is then `Err`).
    pub cancelled: bool,
}

impl CompileOutcome {
    /// Diagnostics of a successful compile.
    #[must_use]
    pub fn diagnostics(&self) -> Option<&Arc<[Diagnostic]>> {
        self.result.as_ref().ok().map(|s| &s.show.diagnostics)
    }
}

/// A job the Compiler thread is working on.
#[derive(Debug)]
struct InFlight {
    id: CompileJobId,
    started: Instant,
    cancel: Arc<AtomicBool>,
    /// Dirt of the job, re-merged into `pending` if it fails.
    dirty: DirtySet,
    reason: CompileReason,
    warned: bool,
}

/// Failure handling state (01 §7.5: retry once with a full compile, then "uncompilable").
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Health {
    Ok,
    Retrying,
    Uncompilable,
}

/// Control-side latest-wins scheduler (01 §7.5).
///
/// At most one job is in flight. Dirt arriving meanwhile accumulates in `pending`; when the
/// outcome arrives the next job is built from the *newest* document snapshot, so any number
/// of intermediate edits collapse into one compile (latest-wins). A running job is never
/// cancelled because newer dirt arrived — under a continuous edit storm that would starve
/// the show of any recompile; it is cancelled only after `cancel_after` (clarifies
/// M1a-interfaces §6.2). While a gesture is active, job starts are spaced by at least
/// `gesture_debounce`.
///
/// Failures (panic or timeout) re-merge the job's dirt, retry once as [`CompileReason::Full`]
/// and then mark the document *uncompilable* until new dirt or an explicit
/// [`Self::request`] arrives; the previously installed show keeps running.
#[derive(Debug)]
pub struct CompileScheduler {
    config: CompileConfig,
    pending: DirtySet,
    /// `Some` when a compile is wanted; `ready_at` is when it was first wanted.
    pending_reason: Option<CompileReason>,
    ready_at: Option<Instant>,
    in_flight: Option<InFlight>,
    next_id: u64,
    next_epoch: Epoch,
    gesture_active_until: Option<Instant>,
    last_start: Option<Instant>,
    health: Health,
}

impl CompileScheduler {
    /// New scheduler; `first_epoch` is the epoch of the next compile.
    #[must_use]
    pub fn new(config: CompileConfig, first_epoch: Epoch) -> Self {
        Self {
            config,
            pending: DirtySet::new(),
            pending_reason: None,
            ready_at: None,
            in_flight: None,
            next_id: 1,
            next_epoch: first_epoch,
            gesture_active_until: None,
            last_start: None,
            health: Health::Ok,
        }
    }

    /// Merge dirt from an applied batch. `gesture` marks gesture-driven edits (debounced).
    /// Value-only dirt is ignored: Control applies it as `SetDocValue` slot writes without a
    /// compile (01 §7.3).
    pub fn note_dirty(&mut self, dirty: &DirtySet, gesture: bool, now: Instant) {
        if gesture {
            self.gesture_active_until = Some(now + self.config.gesture_debounce);
        }
        if !dirty.needs_compile() {
            return;
        }
        self.pending.merge(dirty);
        self.pending.value_updates.clear();
        self.want(CompileReason::Edit, now);
        if self.health == Health::Uncompilable {
            self.health = Health::Ok;
        }
    }

    /// Requests a compile for a non-edit reason (project open, settings change, Render
    /// reset). Clears an *uncompilable* mark.
    pub fn request(&mut self, reason: CompileReason, now: Instant) {
        self.want(reason, now);
        self.health = Health::Ok;
    }

    fn want(&mut self, reason: CompileReason, now: Instant) {
        self.pending_reason = Some(self.pending_reason.map_or(reason, |r| r.max(reason)));
        self.ready_at.get_or_insert(now);
    }

    /// If a job should start now, build it from `doc` (O(1) clone) and mark it in flight.
    pub fn poll(&mut self, doc: &Document, render_hz: f32, now: Instant) -> Option<CompileJob> {
        if self.in_flight.is_some() {
            return None;
        }
        let reason = self.pending_reason?;
        if let Some(at) = self.earliest_start()
            && now < at
        {
            return None;
        }
        let id = CompileJobId(self.next_id);
        self.next_id += 1;
        let epoch = self.next_epoch;
        self.next_epoch = epoch.next();
        let dirty = std::mem::take(&mut self.pending);
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending_reason = None;
        self.ready_at = None;
        self.last_start = Some(now);
        self.in_flight = Some(InFlight {
            id,
            started: now,
            cancel: Arc::clone(&cancel),
            dirty: dirty.clone(),
            reason,
            warned: false,
        });
        Some(CompileJob {
            id,
            doc: Box::new(doc.clone()),
            rev: doc.rev,
            dirty,
            epoch,
            render_hz,
            reason,
            cancel,
            fresh: Vec::new(),
            taps: None,
            gpu: None,
        })
    }

    /// Earliest start of the pending job given the gesture debounce.
    fn earliest_start(&self) -> Option<Instant> {
        let gesture = self.gesture_active_until?;
        let last = self.last_start?;
        let at = last + self.config.gesture_debounce;
        // The debounce applies only while the gesture is (recently) active.
        (last < gesture).then_some(at)
    }

    /// Record an outcome; returns `true` if it should be installed. Every successful outcome
    /// of the in-flight job must be installed (the compiler's carry mirror already moved to
    /// it). Failures re-queue the job's dirt (01 §7.5 retry policy).
    pub fn on_outcome(&mut self, outcome: &CompileOutcome) -> bool {
        let Some(job) = self.in_flight.take_if(|j| j.id == outcome.id) else {
            return false;
        };
        if outcome.result.is_ok() {
            self.health = Health::Ok;
            return true;
        }
        // Failure: keep the dirt, retry once as a full compile, then give up until new dirt.
        let mut dirt = job.dirty;
        dirt.merge(&self.pending);
        self.pending = dirt;
        match self.health {
            Health::Ok => {
                self.health = Health::Retrying;
                self.want(job.reason.max(CompileReason::Full), job.started);
            }
            Health::Retrying | Health::Uncompilable => {
                self.health = Health::Uncompilable;
                tracing::error!(
                    job = outcome.id.0,
                    "compile failed twice; the document is uncompilable until the next edit"
                );
                // Dirt that arrived during the failed job still deserves an attempt.
                if self.pending_reason.is_none() {
                    self.ready_at = None;
                }
            }
        }
        false
    }

    /// Timer housekeeping: warn / cancel long jobs. Returns `true` if the compiling badge
    /// should be shown.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(job) = self.in_flight.as_mut() else {
            return false;
        };
        let elapsed = now.saturating_duration_since(job.started);
        if elapsed >= self.config.cancel_after && !job.cancel.load(Ordering::Relaxed) {
            tracing::warn!(
                job = job.id.0,
                ?elapsed,
                "compile exceeded its budget; cancelling"
            );
            job.cancel.store(true, Ordering::Relaxed);
        }
        if elapsed >= self.config.warn_after {
            if !job.warned {
                job.warned = true;
                tracing::warn!(job = job.id.0, ?elapsed, "compile is slow");
            }
            return true;
        }
        false
    }

    /// Earliest instant `poll`/`tick` need to run again (Control's select timeout).
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        if let Some(job) = &self.in_flight {
            let warn = (!job.warned).then(|| job.started + self.config.warn_after);
            let cancel = (!job.cancel.load(Ordering::Relaxed))
                .then(|| job.started + self.config.cancel_after);
            return match (warn, cancel) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        self.pending_reason?;
        let ready = self.ready_at?;
        Some(self.earliest_start().map_or(ready, |at| at.max(ready)))
    }

    /// A job is in flight.
    #[must_use]
    pub fn is_compiling(&self) -> bool {
        self.in_flight.is_some()
    }

    /// Two consecutive failures and no new dirt since.
    #[must_use]
    pub fn is_uncompilable(&self) -> bool {
        self.health == Health::Uncompilable
    }

    /// Structural dirt waiting for the next job.
    #[must_use]
    pub fn pending(&self) -> &DirtySet {
        &self.pending
    }

    /// A compile is wanted (pending or in flight).
    #[must_use]
    pub fn has_work(&self) -> bool {
        self.pending_reason.is_some() || self.in_flight.is_some()
    }
}

/// Handle to the Compiler thread.
#[derive(Debug)]
pub struct CompilerThread {
    jobs: Sender<CompileJob>,
    outcomes: Receiver<CompileOutcome>,
    thread: Option<JoinHandle<()>>,
}

impl CompilerThread {
    /// Spawn the thread (`lux-compiler`, [`ThreadClass::Low`]). The previous show is tracked
    /// inside `compiler` ([`ShowCompiler::previous`]); its grace pool is `graveyard`.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn(mut compiler: ShowCompiler, graveyard: Graveyard) -> std::io::Result<Self> {
        let (jobs, job_rx) = crossbeam_channel::bounded::<CompileJob>(C20_CAPACITY);
        let (out_tx, outcomes) = crossbeam_channel::bounded::<CompileOutcome>(C20_CAPACITY + 1);
        compiler.set_graveyard(graveyard);
        let thread = std::thread::Builder::new()
            .name("lux-compiler".into())
            .spawn(move || {
                let _ = promote_current_thread(ThreadClass::Low, None);
                for job in &job_rx {
                    let outcome = run_job(&mut compiler, job);
                    if out_tx.send(outcome).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            outcomes,
            thread: Some(thread),
        })
    }

    /// C20 sender (`try_send`; the scheduler guarantees capacity).
    #[must_use]
    pub fn jobs(&self) -> &Sender<CompileJob> {
        &self.jobs
    }

    /// Outcome receiver (Control `select!`s it).
    #[must_use]
    pub fn outcomes(&self) -> &Receiver<CompileOutcome> {
        &self.outcomes
    }

    /// Stop and join.
    pub fn shutdown(mut self) {
        drop(self.jobs);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Runs one job on the calling (Compiler) thread.
pub fn run_job(compiler: &mut ShowCompiler, job: CompileJob) -> CompileOutcome {
    let started = Instant::now();
    if job.reason.resets() {
        compiler.reset();
    }
    if let Some(taps) = &job.taps {
        compiler.set_node_taps(taps.to_vec());
    }
    if let Some(ctx) = job.gpu {
        compiler.set_gpu_device(ctx);
    }
    for &(instance, node) in &job.fresh {
        compiler.force_fresh(instance, node);
    }
    let result = compiler
        .compile_dirty(
            &job.doc,
            job.render_hz,
            Some(job.epoch),
            (job.reason == CompileReason::Edit).then_some(&job.dirty),
            &job.cancel,
        )
        .map(Box::new);
    let cancelled = matches!(result, Err(CompileError::Cancelled));
    if let Err(e) = &result {
        tracing::warn!(job = job.id.0, rev = job.rev.0, error = %e, "compile failed");
    }
    CompileOutcome {
        id: job.id,
        rev: job.rev,
        result,
        duration: started.elapsed(),
        cancelled,
    }
}

/// The installed show as Control sees it (for `ShowInfo` and the next job's `prev`).
pub type InstalledShow = Arc<CompiledShow>;
