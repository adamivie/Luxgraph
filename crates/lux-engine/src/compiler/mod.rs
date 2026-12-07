//! The Compiler thread (01 §7, channel C20), M1a owner key **compiler**.
//!
//! Control owns *scheduling* ([`CompileScheduler`]: latest-wins, 33 ms gesture debounce,
//! warn at 500 ms, cooperative cancel at 30 s), publication and retirement. The Compiler
//! thread ([`CompilerThread`]) owns the [`ShowCompiler`] and is the only place a
//! [`CompiledShow`] is assembled (ERRATA E5); it returns a [`CompileOutcome`] carrying the
//! ready-to-push [`ShowSwap`]. Value-only dirt never reaches this module: Control turns
//! `DirtySet::value_updates` into `ControlEvent::SetDocValue` directly (01 §7.3).
#![allow(clippy::unimplemented)] // M1a skeleton: owner bodies are `unimplemented!("owner: …")`.

pub mod graveyard;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use lux_core::{Diagnostic, DocRev, Epoch};
use lux_model::{DirtySet, Document};

use crate::compile::{CompileError, ShowCompiler};
use crate::show::{CompiledShow, ShowSwap};

pub use graveyard::{GracePool, Graveyard, Tomb};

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
    /// Render restart / settings change requiring a full rebuild.
    Full,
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
    /// Cooperative cancel flag (set by Control after `cancel_after`, or when superseded).
    pub cancel: Arc<AtomicBool>,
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

/// Control-side latest-wins scheduler.
#[derive(Debug)]
pub struct CompileScheduler {
    config: CompileConfig,
    pending: DirtySet,
    in_flight: Option<(CompileJobId, Instant, Arc<AtomicBool>)>,
    next_id: u64,
    next_epoch: Epoch,
    gesture_active_until: Option<Instant>,
}

impl CompileScheduler {
    /// New scheduler; `first_epoch` is the epoch of the next compile.
    #[must_use]
    pub fn new(config: CompileConfig, first_epoch: Epoch) -> Self {
        Self {
            config,
            pending: DirtySet::new(),
            in_flight: None,
            next_id: 1,
            next_epoch: first_epoch,
            gesture_active_until: None,
        }
    }

    /// Merge dirt from an applied batch. `gesture` marks gesture-driven edits (debounced).
    pub fn note_dirty(&mut self, dirty: &DirtySet, gesture: bool, now: Instant) {
        let _ = (
            dirty,
            gesture,
            now,
            &mut self.pending,
            &mut self.gesture_active_until,
        );
        unimplemented!("owner: compiler agent")
    }

    /// If a job should start now, build it from `doc` (O(1) clone) and mark it in flight.
    pub fn poll(&mut self, doc: &Document, render_hz: f32, now: Instant) -> Option<CompileJob> {
        let _ = (doc, render_hz, now, self.next_id, self.next_epoch);
        unimplemented!("owner: compiler agent")
    }

    /// Record an outcome; returns `true` if it should be installed (not superseded/cancelled).
    pub fn on_outcome(&mut self, outcome: &CompileOutcome) -> bool {
        let _ = outcome;
        unimplemented!("owner: compiler agent")
    }

    /// Timer housekeeping: warn / cancel long jobs. Returns `true` if the compiling badge
    /// should be shown.
    pub fn tick(&mut self, now: Instant) -> bool {
        let _ = (now, &self.config, &self.in_flight);
        unimplemented!("owner: compiler agent")
    }

    /// Earliest instant `poll`/`tick` need to run again (Control's select timeout).
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        unimplemented!("owner: compiler agent")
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
    /// Spawn the thread (`lux-compiler`, `ThreadClass::Worker` priority). The previous show is
    /// tracked inside `compiler` ([`ShowCompiler::previous`]); retired shows go to `graveyard`.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn(compiler: ShowCompiler, graveyard: Graveyard) -> std::io::Result<Self> {
        let _ = (compiler, graveyard);
        unimplemented!("owner: compiler agent")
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

/// The installed show as Control sees it (for `ShowInfo` and the next job's `prev`).
pub type InstalledShow = Arc<CompiledShow>;
