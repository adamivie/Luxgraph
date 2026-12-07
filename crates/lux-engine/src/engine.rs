//! Engine assembly (01 §3, M0): loads and compiles a project on Control, then wires the
//! Render thread (inside the rayon render pool), the Output thread and the Supervisor through
//! the M0 channels, and runs the Control loop (retirement, telemetry, epoch tracking).
//!
//! [`Engine`] is the library form of `lux-engine run`; tests drive it directly (with a
//! loopback receiver instead of real controllers and without signals).
//!
//! ```text
//!  Control ──C1 swap ring (Box<ShowSwap>)──▶ Render ──C7 frame bus──▶ Output ──UDP──▶
//!     ▲  ◀──C2 retired ring (old epoch)────────┘│                       │
//!     │  ──C3 ControlEvent ring────────────────▶│                       │
//!     │  ◀──C6 RtEvent / C10 FrameStats─────────┘                       │
//!     └──── epoch_ack, heartbeats, OutputCounters (atomics) ◀────────────┘
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use arc_swap::ArcSwapOption;
use lux_core::rt::{
    ControlEvent, FrameStats, Heartbeat, OutputOverrides, RtEvent, SourceTag, TransportEvent,
    TransportOpTag,
};
use lux_core::time::Epoch;
use lux_core::{Clock, Diagnostic, Severity};
use lux_graph::NodeRegistry;
use lux_ic::IcDb;
use lux_model::Document;
use lux_output::scheduler::{OutputCounters, OutputCountersSnapshot};
use lux_output::{FrameOut, OutputRtPackage, OutputScheduler, frame_bus};
use lux_render::pool::build_render_pool;

use crate::cli::SetArg;
use crate::compile::{CompileError, ShowCompiler};
use crate::output_thread::{OutputIo, output_main};
use crate::params::{SetError, resolve_set, set_event};
use crate::render::{RenderIo, RenderThreadCfg, Renderer, Retired, RtState, render_main};
use crate::show::{CompiledShow, ShowSwap};
use crate::supervisor::{OUTPUT_STALL_NS, Watched, render_stall_ns, supervisor_main};
use crate::telemetry::{SUMMARY_INTERVAL, Telemetry, Totals};

/// Capacity of the swap ring (C1).
pub const SWAP_RING: usize = 4;
/// Capacity of the retired ring (C2).
pub const RETIRED_RING: usize = 16;
/// Capacity of the control-event ring (C3).
pub const EVENT_RING: usize = 4096;
/// Capacity of the RT-event ring (C6).
pub const RT_EVENT_RING: usize = 1024;
/// Capacity of the frame-stats ring (C10): several seconds at common rates.
pub const STATS_RING: usize = 4096;
/// Capacity of the output-package rings.
pub const OUTPUT_PKG_RING: usize = 4;
/// How long [`Engine::publish`] waits for Output to take a new package before sending the
/// swap anyway.
pub const PACKAGE_HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);
/// Capacity of the `rt_log!` queue.
pub const RT_LOG_CAPACITY: usize = 4096;
/// Render frames that must pass after Output switched to a newer epoch before Control drops
/// a retired show (the frame bus may still hold its plan in up to three buffers; 01 S3).
pub const GRAVEYARD_FRAMES: u64 = 4;

/// Engine error surfaced to `main`.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Project load failed.
    #[error(transparent)]
    Load(#[from] lux_model::LoadError),
    /// IC database failed to load.
    #[error(transparent)]
    IcDb(#[from] lux_ic::IcDbError),
    /// The show compiler failed internally.
    #[error(transparent)]
    Compile(#[from] CompileError),
    /// Thread, pool, socket or file setup failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// OS error.
        #[source]
        source: std::io::Error,
    },
    /// The render pool could not be built.
    #[error(transparent)]
    Pool(#[from] lux_render::pool::PoolError),
    /// A `--set` path/value was rejected.
    #[error("invalid --set {path}: {source}")]
    BadSet {
        /// Path text.
        path: String,
        /// Reason.
        #[source]
        source: SetError,
    },
    /// A ring was full when Control tried to publish (the engine is not consuming).
    #[error("the {0} ring is full")]
    RingFull(&'static str),
    /// The project failed validation (`validate`, or `--strict`).
    #[error("the project has {errors} error(s) and {warnings} warning(s)")]
    Invalid {
        /// Error count.
        errors: usize,
        /// Warning count.
        warnings: usize,
    },
    /// The Render thread stopped after a panic outside node isolation.
    #[error("the render thread failed; the engine stopped")]
    RenderFailed,
    /// A thread panicked and could not be joined cleanly.
    #[error("the {0} thread panicked")]
    ThreadPanicked(&'static str),
}

impl EngineError {
    /// Wraps an I/O error with context.
    #[must_use]
    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }
}

/// Options shared by every way of starting the engine.
#[derive(Clone, Debug)]
pub struct EngineOptions {
    /// Project directory.
    pub project: PathBuf,
    /// Render rate override (else `project.json`; invalid rates fall back to
    /// [`DEFAULT_RENDER_HZ`](crate::compile::DEFAULT_RENDER_HZ)).
    pub hz: Option<f32>,
    /// Tempo override (else `project.json`).
    pub bpm: Option<f64>,
    /// Start the transport playing.
    pub play: bool,
    /// Arm output at start.
    pub arm: bool,
    /// Live values applied at boot (`--set`).
    pub sets: Vec<SetArg>,
    /// Render pool workers (0 = automatic).
    pub threads: usize,
    /// Telemetry summary interval.
    pub summary_interval: Duration,
}

impl EngineOptions {
    /// Defaults for `project`: rates from the project, stopped, disarmed, automatic threads,
    /// 5 s summaries.
    #[must_use]
    pub fn new(project: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            hz: None,
            bpm: None,
            play: false,
            arm: false,
            sets: Vec::new(),
            threads: 0,
            summary_interval: SUMMARY_INTERVAL,
        }
    }
}

/// A loaded and compiled project, ready to be started (Control thread, non-RT).
#[derive(Debug)]
pub struct Prepared {
    /// The document.
    pub document: Document,
    /// The compiler (holds the mirror of the published epoch).
    pub compiler: ShowCompiler,
    /// The first epoch's swap package.
    pub swap: ShowSwap,
    /// Load diagnostics.
    pub load_diagnostics: Vec<Diagnostic>,
    /// Render rate in use.
    pub render_hz: f32,
    /// Tempo in use.
    pub bpm: f64,
    /// Resolved boot events (`--set`, then `Play` if requested).
    pub boot_events: Vec<ControlEvent>,
}

impl Prepared {
    /// The compiled show.
    #[must_use]
    pub fn show(&self) -> &Arc<CompiledShow> {
        &self.swap.show
    }

    /// Load and compile diagnostics together.
    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.load_diagnostics
            .iter()
            .chain(self.swap.show.diagnostics.iter())
    }

    /// `(errors, warnings)` over load and compile diagnostics.
    #[must_use]
    pub fn counts(&self) -> (usize, usize) {
        self.diagnostics()
            .fold((0, 0), |(e, w), d| match d.severity {
                Severity::Error => (e + 1, w),
                Severity::Warning => (e, w + 1),
                _ => (e, w),
            })
    }
}

/// Loads `opts.project`, compiles it once (synchronous full compile, errata M0) and resolves
/// the boot events. Content problems are diagnostics, not errors.
///
/// # Errors
/// [`EngineError`] on load failures, IC database problems, compiler panics or bad `--set`s.
pub fn prepare(opts: &EngineOptions) -> Result<Prepared, EngineError> {
    let loaded = lux_model::load_project(&opts.project)?;
    let document = loaded.document;
    let render_hz = opts.hz.unwrap_or(document.project.settings.render_hz);
    let bpm = opts.bpm.unwrap_or(document.project.settings.bpm);
    let mut compiler = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin()?);
    let swap = compiler.compile(&document, render_hz)?;
    let render_hz = swap.show.render_hz;

    let mut boot_events = Vec::with_capacity(opts.sets.len() + 1);
    for set in &opts.sets {
        let (slot, value) = resolve_set(&swap.show, set).map_err(|source| EngineError::BadSet {
            path: set.path.clone(),
            source,
        })?;
        boot_events.push(set_event(&swap.show, slot, value));
    }
    if opts.play {
        boot_events.push(ControlEvent::Transport(TransportEvent::simple(
            TransportOpTag::Play,
            SourceTag::Script,
        )));
    }
    Ok(Prepared {
        document,
        compiler,
        swap,
        load_diagnostics: loaded.diagnostics,
        render_hz,
        bpm,
        boot_events,
    })
}

/// Logs diagnostics through `tracing` (errors as errors, warnings as warnings, the rest as
/// info).
pub fn log_diagnostics<'a>(diags: impl IntoIterator<Item = &'a Diagnostic>) {
    for d in diags {
        let target = d.target.as_deref().unwrap_or("");
        match d.severity {
            Severity::Error => tracing::error!(code = %d.code, target, "{}", d.message),
            Severity::Warning => tracing::warn!(code = %d.code, target, "{}", d.message),
            _ => tracing::info!(code = %d.code, target, "{}", d.message),
        }
    }
}

/// Writes the receiver `layout_json` of `show` to `path` (pretty JSON).
///
/// # Errors
/// [`EngineError::Io`] if serializing or writing fails.
pub fn write_layout(show: &CompiledShow, path: &Path) -> Result<(), EngineError> {
    let text = serde_json::to_string_pretty(&*show.layout)
        .map_err(|e| EngineError::io("serializing layout_json", std::io::Error::other(e)))?;
    std::fs::write(path, text)
        .map_err(|e| EngineError::io(format!("writing {}", path.display()), e))
}

/// A retired show kept alive until no frame-bus buffer can still reference its plan.
#[derive(Debug)]
struct Grave {
    /// Held only to keep the show (and its output plan) alive; dropped by the sweep.
    _show: Arc<CompiledShow>,
    /// The epoch that replaced it.
    replaced_by: Epoch,
    /// Render frame at which Output was first seen on `replaced_by` (or later).
    output_switched_at: Option<u64>,
}

/// Summary of a finished run.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RunReport {
    /// Telemetry totals.
    pub totals: Totals,
    /// Output counters at the end.
    pub output: OutputCountersSnapshot,
    /// Allocations counted inside the Render thread's RT sections.
    pub render_rt_violations: u64,
    /// Allocations counted inside the Output thread's RT sections.
    pub output_rt_violations: u64,
    /// Epoch active at the end.
    pub epoch: Epoch,
}

/// A running engine. Owns the Control side of every channel; dropping it without
/// [`Engine::shutdown`] still stops and joins the threads.
pub struct Engine {
    clock: Arc<dyn Clock>,
    compiler: ShowCompiler,
    current: Arc<ArcSwapOption<CompiledShow>>,
    swaps: rtrb::Producer<Box<ShowSwap>>,
    retired: rtrb::Consumer<Retired>,
    events: rtrb::Producer<ControlEvent>,
    rt_events: rtrb::Consumer<RtEvent>,
    stats: rtrb::Consumer<FrameStats>,
    out_packages: rtrb::Producer<Box<OutputRtPackage>>,
    out_retired: rtrb::Consumer<Box<OutputRtPackage>>,
    epoch_ack: Arc<AtomicU64>,
    overrides: Arc<OutputOverrides>,
    counters: Arc<OutputCounters>,
    render_hb: Arc<Heartbeat>,
    render_violations: Arc<AtomicU64>,
    output_violations: Arc<AtomicU64>,
    /// Stop request (signals, `--duration`, tests). Observed by [`Engine::run_until_stopped`].
    stop: Arc<AtomicBool>,
    render_stop: Arc<AtomicBool>,
    render_failed: Arc<AtomicBool>,
    output_stop: Arc<AtomicBool>,
    supervisor_stop: Arc<AtomicBool>,
    render_thread: Option<JoinHandle<(Option<Renderer>, rayon::ThreadPool)>>,
    output_thread: Option<JoinHandle<(OutputScheduler, OutputIo)>>,
    supervisor_thread: Option<JoinHandle<()>>,
    graveyard: Vec<Grave>,
    /// Blackout state last reported (SIGUSR1 toggles it from a signal handler).
    blackout_seen: bool,
    telemetry: Telemetry,
    describe: Arc<CompiledShow>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("acked_epoch", &self.acked_epoch())
            .field("graveyard", &self.graveyard.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Starts every thread for `prepared` on `clock` and publishes the first epoch.
    ///
    /// # Errors
    /// [`EngineError`] if a ring is unexpectedly full or a thread/pool cannot be created.
    pub fn start(
        prepared: Prepared,
        opts: &EngineOptions,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, EngineError> {
        lux_core::rt::log::init(RT_LOG_CAPACITY);
        let Prepared {
            compiler,
            swap,
            render_hz,
            bpm,
            boot_events,
            ..
        } = prepared;
        let show = Arc::clone(&swap.show);

        // Channels.
        let (mut swap_tx, swap_rx) = rtrb::RingBuffer::<Box<ShowSwap>>::new(SWAP_RING);
        let (retired_tx, retired_rx) = rtrb::RingBuffer::<Retired>::new(RETIRED_RING);
        let (mut ev_tx, ev_rx) = rtrb::RingBuffer::<ControlEvent>::new(EVENT_RING);
        let (rt_ev_tx, rt_ev_rx) = rtrb::RingBuffer::<RtEvent>::new(RT_EVENT_RING);
        let (stats_tx, stats_rx) = rtrb::RingBuffer::<FrameStats>::new(STATS_RING);
        let (pkg_tx, pkg_rx) = rtrb::RingBuffer::<Box<OutputRtPackage>>::new(OUTPUT_PKG_RING);
        let (pkg_ret_tx, pkg_ret_rx) =
            rtrb::RingBuffer::<Box<OutputRtPackage>>::new(OUTPUT_PKG_RING);

        // Shared handles.
        let epoch_ack = Arc::new(AtomicU64::new(Epoch::BOOT.0));
        let overrides = Arc::new(OutputOverrides::new(opts.arm));
        let counters = Arc::new(OutputCounters::default());
        let render_hb = Arc::new(Heartbeat::new());
        let output_hb = Arc::new(Heartbeat::new());
        let render_violations = Arc::new(AtomicU64::new(0));
        let output_violations = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let render_stop = Arc::new(AtomicBool::new(false));
        let render_failed = Arc::new(AtomicBool::new(false));
        let output_stop = Arc::new(AtomicBool::new(false));
        let supervisor_stop = Arc::new(AtomicBool::new(false));

        // Frame bus sized for the first plan (later growth travels in ShowSwap.encoded).
        let (arena, devices) = compiler.frame_bus_capacity().unwrap_or((0, 0));
        let (bus_w, bus_r) = frame_bus(&FrameOut::empty(arena, devices));

        // Output: the package is built here (sockets opened off the RT threads, 04 §10.7) and
        // installed before Render publishes the epoch's first frame.
        let pkg = Box::new(OutputRtPackage::build(Arc::clone(&show.output_plan)));
        log_diagnostics(pkg.diagnostics());
        let mut scheduler =
            OutputScheduler::new(bus_r, Arc::clone(&overrides), Arc::clone(&counters))
                .with_stop(Arc::clone(&output_stop));
        scheduler.install(pkg);

        // Publish the first epoch: ArcSwap for Control-side readers, then the swap ring.
        let current = Arc::new(ArcSwapOption::from(Some(Arc::clone(&show))));
        swap_tx
            .push(Box::new(swap))
            .map_err(|_| EngineError::RingFull("swap"))?;
        for ev in boot_events {
            ev_tx
                .push(ev)
                .map_err(|_| EngineError::RingFull("control event"))?;
        }

        // Render.
        let pool = build_render_pool(opts.threads)?;
        let io = RenderIo {
            swaps: swap_rx,
            retired: retired_tx,
            events: ev_rx,
            rt_events: rt_ev_tx,
            stats: stats_tx,
            frame_bus: bus_w,
            epoch_ack: Arc::clone(&epoch_ack),
            heartbeat: Arc::clone(&render_hb),
            rt_violations: Arc::clone(&render_violations),
        };
        let renderer = Renderer::new(RtState::new(bpm), io, Arc::clone(&clock), render_hz);
        let cfg = RenderThreadCfg {
            hz: render_hz,
            stop: Arc::clone(&render_stop),
            failed: Arc::clone(&render_failed),
        };
        let render_thread = std::thread::Builder::new()
            .name("lux-render-main".into())
            .spawn(move || {
                let r = render_main(renderer, &pool, &cfg);
                (r, pool)
            })
            .map_err(|e| EngineError::io("spawning the render thread", e))?;

        // Output.
        let out_io = OutputIo {
            packages: pkg_rx,
            retired: pkg_ret_tx,
            heartbeat: Arc::clone(&output_hb),
            stop: Arc::clone(&output_stop),
            rt_violations: Arc::clone(&output_violations),
        };
        let out_clock = Arc::clone(&clock);
        let output_thread = std::thread::Builder::new()
            .name("lux-output".into())
            .spawn(move || output_main(scheduler, &*out_clock, out_io))
            .map_err(|e| EngineError::io("spawning the output thread", e))?;

        // Supervisor (heartbeat logging only in M0).
        let watched = vec![
            Watched {
                name: "render",
                heartbeat: Arc::clone(&render_hb),
                stall_ns: render_stall_ns(render_hz),
            },
            Watched {
                name: "output",
                heartbeat: Arc::clone(&output_hb),
                stall_ns: OUTPUT_STALL_NS,
            },
        ];
        let sup_clock = Arc::clone(&clock);
        let sup_stop = Arc::clone(&supervisor_stop);
        let supervisor_thread = std::thread::Builder::new()
            .name("lux-supervisor".into())
            .spawn(move || supervisor_main(&watched, &*sup_clock, &sup_stop))
            .map_err(|e| EngineError::io("spawning the supervisor thread", e))?;

        Ok(Self {
            clock,
            compiler,
            current,
            swaps: swap_tx,
            retired: retired_rx,
            events: ev_tx,
            rt_events: rt_ev_rx,
            stats: stats_rx,
            out_packages: pkg_tx,
            out_retired: pkg_ret_rx,
            epoch_ack,
            overrides,
            counters,
            render_hb,
            render_violations,
            output_violations,
            stop,
            render_stop,
            render_failed,
            output_stop,
            supervisor_stop,
            render_thread: Some(render_thread),
            output_thread: Some(output_thread),
            supervisor_thread: Some(supervisor_thread),
            graveyard: Vec::new(),
            blackout_seen: false,
            telemetry: Telemetry::new(opts.summary_interval),
            describe: show,
        })
    }

    /// The stop-request flag (set it to stop [`Engine::run_until_stopped`]; signal handlers
    /// set it too).
    #[must_use]
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Output overrides (armed, blackout, freeze, dims).
    #[must_use]
    pub fn overrides(&self) -> &Arc<OutputOverrides> {
        &self.overrides
    }

    /// The current show (as published by Control).
    #[must_use]
    pub fn show(&self) -> Option<Arc<CompiledShow>> {
        self.current.load_full()
    }

    /// Epoch Render has acknowledged (is executing).
    #[must_use]
    pub fn acked_epoch(&self) -> Epoch {
        Epoch(self.epoch_ack.load(Ordering::Acquire))
    }

    /// Output counters snapshot.
    #[must_use]
    pub fn output_counters(&self) -> OutputCountersSnapshot {
        self.counters.snapshot_full()
    }

    /// Frames rendered so far (Render heartbeat).
    #[must_use]
    pub fn frames_rendered(&self) -> u64 {
        self.render_hb.sample().tick
    }

    /// Sends a control event to Render (C3).
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Render is not draining the ring.
    pub fn send(&mut self, ev: ControlEvent) -> Result<(), EngineError> {
        self.events
            .push(ev)
            .map_err(|_| EngineError::RingFull("control event"))
    }

    /// Resolves `set` against the current show and sends it as `ControlEvent::SetSlot`.
    ///
    /// # Errors
    /// [`EngineError::BadSet`] or [`EngineError::RingFull`].
    pub fn set(&mut self, set: &SetArg) -> Result<(), EngineError> {
        let show = self.show().ok_or(EngineError::BadSet {
            path: set.path.clone(),
            source: SetError::Unknown,
        })?;
        let (slot, value) = resolve_set(&show, set).map_err(|source| EngineError::BadSet {
            path: set.path.clone(),
            source,
        })?;
        self.send(set_event(&show, slot, value))
    }

    /// Recompiles `doc` (full compile) and publishes the new epoch: the output package goes
    /// to Output first, then the swap to Render (04 §10.7, errata E7). Returns the new show.
    ///
    /// # Errors
    /// [`EngineError::Compile`] (the running show is unaffected) or [`EngineError::RingFull`].
    pub fn publish(
        &mut self,
        doc: &Document,
        render_hz: f32,
    ) -> Result<Arc<CompiledShow>, EngineError> {
        if self.swaps.slots() == 0 || self.out_packages.slots() == 0 {
            return Err(EngineError::RingFull("swap"));
        }
        let swap = self.compiler.compile(doc, render_hz)?;
        let show = Arc::clone(&swap.show);
        log_diagnostics(show.diagnostics.iter());
        let pkg = Box::new(OutputRtPackage::build(Arc::clone(&show.output_plan)));
        log_diagnostics(pkg.diagnostics());
        self.out_packages
            .push(pkg)
            .map_err(|_| EngineError::RingFull("output package"))?;
        // Output must hold the package before Render can publish the epoch's first frame, or
        // the scheduler would have to build it on its own thread (04 §10.7, errata E7).
        let deadline = std::time::Instant::now() + PACKAGE_HANDOVER_TIMEOUT;
        while self.out_packages.slots() < OUTPUT_PKG_RING {
            if std::time::Instant::now() >= deadline {
                tracing::warn!(
                    epoch = show.epoch.0,
                    "output has not taken the new package; it will build it itself"
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.current.store(Some(Arc::clone(&show)));
        self.swaps
            .push(Box::new(swap))
            .map_err(|_| EngineError::RingFull("swap"))?;
        Ok(show)
    }

    /// Waits (polling Control work) until Render acknowledges `epoch` or `timeout` passes.
    /// Returns true if acknowledged.
    pub fn wait_for_epoch(&mut self, epoch: Epoch, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            self.poll();
            if self.acked_epoch() >= epoch {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// One iteration of the Control loop: drops retired parts, drains stats and RT events,
    /// sweeps the graveyard and logs the periodic summary. Non-RT; call every few ms.
    pub fn poll(&mut self) {
        while let Ok(item) = self.retired.pop() {
            match item {
                Retired::Swap { swap, old_show } => {
                    let replaced_by = swap.show.epoch;
                    // The package now holds the previous epoch's parts; dropped here (01 S3).
                    drop(swap);
                    if let Some(show) = old_show {
                        self.graveyard.push(Grave {
                            _show: show,
                            replaced_by,
                            output_switched_at: None,
                        });
                    }
                }
                Retired::Encoded(bufs) => drop(bufs),
            }
        }
        while let Ok(pkg) = self.out_retired.pop() {
            drop(pkg);
        }
        while let Ok(s) = self.stats.pop() {
            self.telemetry.on_stats(&s);
        }
        let show = self.show().unwrap_or_else(|| Arc::clone(&self.describe));
        while let Ok(ev) = self.rt_events.pop() {
            self.telemetry
                .on_rt_event(&ev, |instance, node| describe_node(&show, instance, node));
        }
        self.sweep_graveyard();
        let blackout = self.overrides.blackout();
        if blackout != self.blackout_seen {
            self.blackout_seen = blackout;
            tracing::info!(blackout, "output blackout changed");
        }
        if self.render_failed.load(Ordering::Acquire) {
            self.stop.store(true, Ordering::Release);
        }
        let counters = Arc::clone(&self.counters);
        let violations = self.render_violations.load(Ordering::Relaxed)
            + self.output_violations.load(Ordering::Relaxed);
        let _ = self.telemetry.maybe_log(
            self.clock.now(),
            counters.snapshot_full(),
            || counters.take_max_lateness_ns(),
            violations,
        );
    }

    fn sweep_graveyard(&mut self) {
        let active = Epoch(self.counters.active_epoch.load(Ordering::Acquire));
        let frame = self.render_hb.sample().tick;
        self.graveyard.retain_mut(|g| {
            if g.output_switched_at.is_none() && active >= g.replaced_by {
                g.output_switched_at = Some(frame);
            }
            !g.output_switched_at
                .is_some_and(|at| frame >= at + GRAVEYARD_FRAMES)
        });
    }

    /// Runs the Control loop until the stop flag is set (or `duration` elapses, if given),
    /// polling every 10 ms.
    pub fn run_until_stopped(&mut self, duration: Option<Duration>) {
        let started = self.clock.now();
        while !self.stop.load(Ordering::Acquire) {
            self.poll();
            if let Some(d) = duration
                && self.clock.now().saturating_since(started) >= d
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Graceful shutdown (01 §18): stops Render, then Output (which sends one black frame per
    /// device, sACN stream-terminated ×3 and sync when armed), then the Supervisor; joins all
    /// threads and drops everything on this thread.
    ///
    /// # Errors
    /// [`EngineError::RenderFailed`] if Render had died, [`EngineError::ThreadPanicked`] if a
    /// thread could not be joined.
    pub fn shutdown(mut self) -> Result<RunReport, EngineError> {
        self.stop.store(true, Ordering::Release);
        let result = self.join_all();
        self.poll();
        // Everything retired by the threads is now dropped here; the graveyard goes too.
        self.graveyard.clear();
        let report = RunReport {
            totals: self.telemetry.totals(),
            output: self.counters.snapshot_full(),
            render_rt_violations: self.render_violations.load(Ordering::Relaxed),
            output_rt_violations: self.output_violations.load(Ordering::Relaxed),
            epoch: self.acked_epoch(),
        };
        result?;
        if self.render_failed.load(Ordering::Acquire) {
            return Err(EngineError::RenderFailed);
        }
        Ok(report)
    }

    fn join_all(&mut self) -> Result<(), EngineError> {
        let mut result = Ok(());
        self.render_stop.store(true, Ordering::Release);
        if let Some(h) = self.render_thread.take() {
            match h.join() {
                // Renderer (runtimes, mixer, slots) and the pool are dropped here, on Control.
                Ok((renderer, pool)) => {
                    drop(renderer);
                    drop(pool);
                }
                Err(_) => result = Err(EngineError::ThreadPanicked("render")),
            }
        }
        self.output_stop.store(true, Ordering::Release);
        if let Some(h) = self.output_thread.take() {
            match h.join() {
                Ok((scheduler, io)) => {
                    drop(scheduler);
                    drop(io);
                }
                Err(_) => {
                    if result.is_ok() {
                        result = Err(EngineError::ThreadPanicked("output"));
                    }
                }
            }
        }
        self.supervisor_stop.store(true, Ordering::Release);
        if let Some(h) = self.supervisor_thread.take()
            && h.join().is_err()
            && result.is_ok()
        {
            result = Err(EngineError::ThreadPanicked("supervisor"));
        }
        result
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.join_all();
    }
}

/// Human-readable name of node `node` of instance `instance`.
fn describe_node(show: &CompiledShow, instance: u32, node: u32) -> String {
    show.graphs
        .get(instance as usize)
        .and_then(|g| g.nodes.get(node as usize))
        .map_or_else(
            || format!("instance {instance} node {node}"),
            |n| format!("{} ({})", n.id, n.ty.0),
        )
}
