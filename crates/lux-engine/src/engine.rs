//! Engine assembly (01 §3, M0): loads and compiles a project on Control, then wires the
//! Render thread (inside the rayon render pool), the Output thread and the Supervisor through
//! the M0 channels, and runs the Control loop (retirement, telemetry, epoch tracking).
//!
//! [`Engine`] is the library form of `lux-engine run`; tests drive it directly (with a
//! loopback receiver instead of real controllers and without signals).
//!
//! **Supervision (01 §16, M1).** The Supervisor thread watches the Render, Output and Control
//! heartbeats ([`crate::watchdog::WatchdogCore`]). A Render stall makes Output execute the
//! stall policy on its own. Restarts are executed here, on Control (which owns the channels
//! and may allocate):
//!
//! * **Render panic** outside node isolation: the Render thread returns its renderer; Control
//!   drops the broken state, starts a fresh renderer on the same channels and pool, recompiles
//!   the current document from scratch (fresh node state, new epoch) and replays the live
//!   values. At most 3 restarts per 60 s ([`RestartBudget`]); then a process restart into safe
//!   mode is requested ([`Engine::restart_request`]).
//! * **Render hang** (> `render_restart_after`, 2 s): the hung thread is abandoned (it may keep
//!   its show alive; that leak is accepted, 01 §16.4); Control creates new rings, a new render
//!   pool and a new frame bus, hands the bus reader to Output (`OutputCmd::ReplaceBus`), and
//!   republishes as above. A second hang requests safe mode.
//!
//! Output, its sockets and the API stay up throughout; Output holds (or fades / blacks, per
//! policy) the last frame until the new Render publishes.
//!
//! ```text
//!  Control ──C1 swap ring (Box<ShowSwap>)──▶ Render ──C7 frame bus──▶ Output ──UDP──▶
//!     ▲  ◀──C2 retired ring (old epoch)────────┘│                       │
//!     │  ──C3 ControlEvent ring────────────────▶│                       │
//!     │  ◀──C6 RtEvent / C10 FrameStats─────────┘                       │
//!     └──── epoch_ack, heartbeats, OutputCounters (atomics) ◀────────────┘
//! ```

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use arc_swap::ArcSwapOption;
use lux_api::SafeModeReason;
use lux_core::rt::{
    ControlEvent, FrameStats, Heartbeat, OutputOverrides, RtEvent, SourceTag, TransportEvent,
    TransportOpTag,
};
use lux_core::time::Epoch;
use lux_core::{Clock, Diagnostic, Severity};
use lux_graph::NodeRegistry;
use lux_ic::IcDb;
use lux_model::Document;
use lux_output::render_overlay::{
    OverlayCoverage, OverlayInstall, OverlayTarget, RenderOverlay, RenderOverlayCmd, coverage,
};
use lux_output::scheduler::{OutputCounters, OutputCountersSnapshot, PackageMirror};
use lux_output::test_pattern::TestPattern;
use lux_output::{
    AdaptiveOffset, FrameOut, OffsetEstimator, OutputCmd, OutputCmdReturn, OutputRtPackage,
    OutputScheduler, frame_bus,
};
use lux_render::gpu::GpuOptions;
use lux_render::pool::build_render_pool;

use crate::cli::SetArg;
use crate::compile::{CompileError, ShowCompiler};
use crate::compiler::{Graveyard, Tomb};
use crate::gpu_backend::BackendState;
use crate::gpu_recovery::{DeviceFactory, GpuRecovery, RecoveryPolicy};
use crate::gpu_show::Latency;
use crate::node_tap::ThumbGeometry;
use crate::output_thread::{OutputIo, output_main};
use crate::params::{SetError, resolve_set, set_event};
use crate::preview_bus::{
    PreviewCmd, PreviewInput, PreviewOutputs, PreviewTaps, preview_bus, preview_bus_with_taps,
};
use crate::readback::{Readback, ReadbackInput, ReadbackOutput, StripLayout, readback_buffer_for};
use crate::render::{RenderIo, RenderThreadCfg, Renderer, Retired, RtState, render_main};
use crate::show::{CompiledShow, ShowSwap};
use crate::supervisor::{OUTPUT_STALL_NS, SupervisorHandle, render_stall_ns};
use crate::telemetry::{SUMMARY_INTERVAL, Telemetry, Totals};
use crate::watchdog::{
    HealthFlags, RestartBudget, SupervisorEvent, ThreadRole, WatchdogConfig, WatchdogCore,
    WatchedThread,
};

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
/// Capacity of the other Control → Output command ring (and its return ring).
pub const OUTPUT_CMD_RING: usize = 64;
/// Capacity of the Control → Render overlay ring (test patterns, identify; M1e).
pub const OVERLAY_RING: usize = 8;
/// How long [`Engine::publish`] waits for Output to take a new package before sending the
/// swap anyway.
pub const PACKAGE_HANDOVER_TIMEOUT: Duration = Duration::from_secs(2);
/// Capacity of the `rt_log!` queue.
pub const RT_LOG_CAPACITY: usize = 4096;
/// Smallest preview-bus capacity (pixels); the bus grows in powers of two beyond it.
pub const MIN_PREVIEW_CAPACITY: usize = 256;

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
    /// `--gpu require` and no GPU adapter initialised.
    #[error("a GPU is required (--gpu require) but none is usable: {reason}")]
    GpuRequired {
        /// Why the GPU could not be used.
        reason: String,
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
    /// The engine stopped itself and asks to be restarted (into safe mode when given).
    #[error("the engine requests a restart: {0}")]
    RestartRequested(RestartRequest),
    /// The API server could not be started (bind failures exit with code 3, 01 §2.4).
    #[error(transparent)]
    Serve(#[from] lux_api::server::ServerError),
    /// The project is live in another engine (exit code 4; `--force-unlock` overrides).
    #[error("the project is locked by {holder}; use --force-unlock to take it over")]
    ProjectLocked {
        /// The holder, as `id (pid N) on host`.
        holder: String,
    },
    /// A project tool (`check`, `project check|fmt`) failed.
    #[error(transparent)]
    Tool(#[from] lux_persist::tools::ToolError),
    /// Invalid command-line usage not caught by the parser (exit code 2).
    #[error("{0}")]
    Usage(String),
    /// The show compiler was moved to the Compiler thread ([`Engine::take_compiler`]);
    /// compiles go through the scheduler, not [`Engine::publish`].
    #[error("the show compiler runs on the compiler thread; publish through the scheduler")]
    CompilerDetached,
    /// Persistence failed at startup (project open, autosave setup).
    #[error(transparent)]
    Persist(#[from] lux_persist::LoadError),
    /// `lux-engine bench`: a budget was missed (or the adapter was not of a required class).
    #[error("benchmark failed: {failed} of {total} scenario(s) missed a budget (see the report)")]
    BenchBudget {
        /// Scenarios that failed.
        failed: usize,
        /// Scenarios run.
        total: usize,
    },
}

/// Process exit codes (01 §18.3).
pub mod exit {
    /// Success.
    pub const OK: u8 = 0;
    /// Generic error.
    pub const ERROR: u8 = 1;
    /// Usage error.
    pub const USAGE: u8 = 2;
    /// The API port could not be bound.
    pub const BIND_FAILED: u8 = 3;
    /// The project is locked by another engine.
    pub const PROJECT_LOCKED: u8 = 4;
    /// The project could not be loaded.
    pub const LOAD_FAILED: u8 = 5;
    /// Internal error / unclean stop (a thread died, a restart was requested).
    pub const INTERNAL: u8 = 70;
}

/// Why the engine asks for a process restart (01 §16.4/§16.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartRequest {
    /// Restart into safe mode with this reason (`None` = normal restart).
    pub safe_mode: Option<SafeModeReason>,
    /// Human-readable cause.
    pub reason: String,
}

impl std::fmt::Display for RestartRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.safe_mode {
            Some(r) => write!(f, "{} (safe mode: {r:?})", self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

impl EngineError {
    /// The process exit code for this error (01 §18.3).
    #[must_use]
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Load(_)
            | Self::IcDb(_)
            | Self::Persist(_)
            | Self::Tool(lux_persist::tools::ToolError::Load(_)) => exit::LOAD_FAILED,
            Self::Serve(lux_api::server::ServerError::Bind { .. }) => exit::BIND_FAILED,
            Self::ProjectLocked { .. } => exit::PROJECT_LOCKED,
            Self::Usage(_) => exit::USAGE,
            Self::RenderFailed | Self::ThreadPanicked(_) | Self::RestartRequested(_) => {
                exit::INTERNAL
            }
            _ => exit::ERROR,
        }
    }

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
    /// Watchdog thresholds and the Render stall policy (`[watchdog]`).
    pub watchdog: WatchdogConfig,
    /// Safe mode for this boot (01 §16.5): outputs start disarmed unless
    /// [`Self::safe_mode_arm_outputs`].
    pub safe_mode: Option<SafeModeReason>,
    /// `safe_mode.arm_outputs` (installs keep the show visible in safe mode).
    pub safe_mode_arm_outputs: bool,
    /// Create the preview bus (C9) so `pixels` streams can be served
    /// ([`Engine::take_preview`]).
    pub preview: bool,
    /// Render backend selection (01 §8.4; `--gpu`, `LUX_GPU`, `LUX_GPU_BACKENDS`).
    pub gpu: GpuMode,
    /// GPU device re-creation after a loss (01 §8.4, E9): delays of the automatic attempts
    /// and the flap guard ([`crate::gpu_recovery`]).
    pub gpu_recovery: RecoveryPolicy,
}

/// How the engine picks its render backend (01 §8.4).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum GpuMode {
    /// CPU backend only (the reference; the library default, so tests are deterministic).
    #[default]
    Off,
    /// Use the best adapter if one initialises, else the CPU (the CLI default). Software
    /// adapters (lavapipe, llvmpipe, WARP) are used only when nothing else is available.
    Auto,
    /// Require a GPU: startup fails if no adapter initialises.
    Require,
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
            watchdog: WatchdogConfig::default(),
            safe_mode: None,
            safe_mode_arm_outputs: false,
            preview: false,
            gpu: GpuMode::Off,
            gpu_recovery: RecoveryPolicy::default(),
        }
    }

    /// Whether outputs are armed at boot: `arm`, unless safe mode disarms them.
    #[must_use]
    pub fn arm_at_boot(&self) -> bool {
        self.arm && (self.safe_mode.is_none() || self.safe_mode_arm_outputs)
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
    /// Backend state (GPU device or why the CPU is used).
    pub backend: BackendState,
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
    prepare_document(opts, loaded.document, loaded.diagnostics)
}

/// Compiles an already loaded `document` (the project service opened it, possibly recovered
/// from autosave) and resolves the boot events. `load_diagnostics` are kept for reporting.
///
/// # Errors
/// [`EngineError`] on IC database problems, compiler panics or bad `--set`s.
pub fn prepare_document(
    opts: &EngineOptions,
    document: Document,
    load_diagnostics: Vec<Diagnostic>,
) -> Result<Prepared, EngineError> {
    let render_hz = opts.hz.unwrap_or(document.project.settings.render_hz);
    let bpm = opts.bpm.unwrap_or(document.project.settings.bpm);
    let mut compiler = ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin()?);
    let backend = select_backend(opts.gpu, opts.threads)?;
    compiler.set_gpu(backend.gpu().cloned(), Latency::Pipelined);
    compiler.set_color_gpu_threshold(crate::gpu_color::threshold_from_env());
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
        load_diagnostics,
        render_hz,
        bpm,
        boot_events,
        backend,
    })
}

/// The CPU reason without the recovery suffixes this module appends.
fn base_reason(reason: &str) -> &str {
    reason
        .split_once("; re-creating the GPU device")
        .or_else(|| reason.split_once("; GPU re-creation failed"))
        .or_else(|| reason.split_once("; GPU retry in progress"))
        .map_or(reason, |(base, _)| base)
}

/// Device options of `mode` (`None` for [`GpuMode::Off`]: the GPU is never used, at startup or
/// after a loss).
#[must_use]
pub fn gpu_options(mode: GpuMode) -> Option<GpuOptions> {
    match mode {
        GpuMode::Off => None,
        GpuMode::Auto | GpuMode::Require => Some(GpuOptions::default().with_env()),
    }
}

/// Initialises the backend for `mode` (blocking; Control at startup).
///
/// # Errors
/// [`EngineError::GpuRequired`] when `mode` is [`GpuMode::Require`] and no adapter
/// initialises.
pub fn select_backend(mode: GpuMode, threads: usize) -> Result<BackendState, EngineError> {
    let threads = u16::try_from(threads).unwrap_or(u16::MAX);
    let opts = gpu_options(mode).unwrap_or(GpuOptions {
        disabled: true,
        ..GpuOptions::default()
    });
    let (state, _) = BackendState::init(&opts, threads);
    match (&state, mode) {
        (BackendState::Cpu { reason }, GpuMode::Require) => Err(EngineError::GpuRequired {
            reason: reason.clone(),
        }),
        (BackendState::Gpu(ctx), _) => {
            tracing::info!(adapter = %ctx.describe(), "render backend: GPU");
            Ok(state)
        }
        (BackendState::Cpu { reason }, _) => {
            if mode != GpuMode::Off {
                tracing::info!(%reason, "render backend: CPU");
            }
            Ok(state)
        }
    }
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
    show: Arc<CompiledShow>,
    /// The epoch that replaced it.
    replaced_by: Epoch,
    /// Render frame at which Output was first seen on `replaced_by` (or later).
    output_switched_at: Option<u64>,
}

/// Summary of a finished run.
#[derive(Clone, Debug, PartialEq, Eq)]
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
    /// `node_tap` streams: what they sent and every frame lost, by cause (empty without a
    /// preview bus).
    pub preview: crate::preview_bus::PreviewHealth,
}

/// One incarnation of the Render thread (a restart creates a new one, 01 §16.4).
struct RenderThread {
    /// Stop flag of this incarnation (render_main also sets it after a panic).
    stop: Arc<AtomicBool>,
    /// Set by render_main when the loop died from a panic outside node isolation.
    failed: Arc<AtomicBool>,
    handle: Option<JoinHandle<(Option<Renderer>, rayon::ThreadPool)>>,
}

impl RenderThread {
    /// Spawns the Render thread running `renderer` inside `pool` at `hz`.
    fn spawn(renderer: Renderer, pool: rayon::ThreadPool, hz: f32) -> Result<Self, EngineError> {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let cfg = RenderThreadCfg {
            hz,
            stop: Arc::clone(&stop),
            failed: Arc::clone(&failed),
        };
        let handle = std::thread::Builder::new()
            .name("lux-render-main".into())
            .spawn(move || {
                let r = render_main(renderer, &pool, &cfg);
                (r, pool)
            })
            .map_err(|e| EngineError::io("spawning the render thread", e))?;
        Ok(Self {
            stop,
            failed,
            handle: Some(handle),
        })
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

/// Why Render is being restarted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartCause {
    /// The loop died from a panic outside node isolation; its channels came back intact.
    Panic,
    /// The heartbeat stopped for longer than the restart threshold; the thread is abandoned.
    Hang,
}

/// Live state replayed into a restarted Render (01 §16.4 "live values … restored"): the
/// latest value per `--set`/[`Engine::set`] path and whether the transport was playing.
#[derive(Clone, Debug, Default)]
struct LiveRestore {
    sets: Vec<SetArg>,
    playing: bool,
    /// Live values sent since Render last acknowledged a new epoch, with the epoch each was
    /// resolved for (A2 deviation 14): Render discards an event of another epoch, so a value
    /// sent around a swap can be lost; these are re-resolved and re-sent once Render runs the
    /// new epoch.
    /// `None`: a re-send that did not fit the event ring (retried every Control poll).
    /// An entry leaves only once Render is known to have applied it (see
    /// [`Engine::resend_raced_live`]); a re-sent value stays here, since another swap may
    /// overtake it too.
    unconfirmed: Vec<(String, Option<Epoch>)>,
    /// The acknowledged epoch `unconfirmed` is relative to.
    acked: Epoch,
}

impl LiveRestore {
    fn note_sent(&mut self, path: &str, epoch: Option<Epoch>) {
        if let Some(e) = self.unconfirmed.iter_mut().find(|(p, _)| p == path) {
            e.1 = epoch;
        } else {
            self.unconfirmed.push((path.to_owned(), epoch));
        }
    }

    fn record_set(&mut self, set: &SetArg) {
        if let Some(s) = self.sets.iter_mut().find(|s| s.path == set.path) {
            s.value = set.value.clone();
        } else {
            self.sets.push(set.clone());
        }
    }

    fn record_event(&mut self, ev: &ControlEvent) {
        if let ControlEvent::Transport(t) = ev {
            match t.op {
                TransportOpTag::Play | TransportOpTag::Continue => self.playing = true,
                TransportOpTag::Stop => self.playing = false,
                _ => {}
            }
        }
    }
}

/// The preview bus as Control manages it (01 §9 C9).
#[derive(Debug)]
struct PreviewState {
    taps: Arc<PreviewTaps>,
    /// Pixel capacity of the bus Render currently writes (or will after the next swap).
    capacity: usize,
    /// Outputs not yet handed to a Preview thread ([`Engine::take_preview`]).
    outputs: Option<PreviewOutputs>,
    /// The Preview thread, once running ([`Engine::set_preview_sender`]).
    cmds: Option<crossbeam_channel::Sender<PreviewCmd>>,
    /// `(geometry hash, pixels)` of the stage whose thumbnail geometry was last produced.
    stage_key: Option<(u64, u32)>,
    /// Thumbnail geometry waiting for the Preview thread to connect.
    pending_geometry: Option<Arc<ThumbGeometry>>,
}

impl PreviewState {
    /// A new bus of `capacity` pixels sharing the subscriber mask; the outputs go to the
    /// Preview thread (or wait for [`Engine::take_preview`]). Returns Render's input.
    fn replace(&mut self, capacity: usize) -> PreviewInput {
        let (input, outputs) = preview_bus_with_taps(capacity, &self.taps);
        self.capacity = capacity;
        match &self.cmds {
            Some(tx) => {
                if tx.send(PreviewCmd::ReplaceOutputs(outputs)).is_err() {
                    tracing::debug!("preview thread gone; replacement bus dropped");
                }
            }
            None => self.outputs = Some(outputs),
        }
        input
    }
}

impl PreviewState {
    /// Sends the front-view geometry of `show`'s stage to the Preview thread when the stage
    /// geometry changed (`node_tap` thumbnails, 01-10). Control thread; allocates.
    fn note_stage(&mut self, show: &CompiledShow) {
        let table = show.stage.table();
        let key = (table.geom_version, table.len);
        if self.stage_key == Some(key) {
            return;
        }
        self.stage_key = Some(key);
        let geometry = Arc::new(ThumbGeometry::new(show.epoch, table));
        match &self.cmds {
            Some(tx) => {
                if tx.send(PreviewCmd::Geometry(geometry)).is_err() {
                    tracing::debug!("preview thread gone; thumbnail geometry dropped");
                }
            }
            None => self.pending_geometry = Some(geometry),
        }
    }
}

/// Preview-bus capacity for `pixels` pixels.
fn preview_capacity(pixels: usize) -> usize {
    pixels.max(MIN_PREVIEW_CAPACITY).next_power_of_two()
}

/// A running engine. Owns the Control side of every channel; dropping it without
/// [`Engine::shutdown`] still stops and joins the threads.
pub struct Engine {
    clock: Arc<dyn Clock>,
    /// `None` once moved to the Compiler thread ([`Engine::take_compiler`]).
    compiler: Option<ShowCompiler>,
    current: Arc<ArcSwapOption<CompiledShow>>,
    swaps: rtrb::Producer<Box<ShowSwap>>,
    retired: rtrb::Consumer<Retired>,
    events: rtrb::Producer<ControlEvent>,
    rt_events: rtrb::Consumer<RtEvent>,
    stats: rtrb::Consumer<FrameStats>,
    out_packages: rtrb::Producer<Box<OutputRtPackage>>,
    out_retired: rtrb::Consumer<Box<OutputRtPackage>>,
    out_cmds: rtrb::Producer<OutputCmd>,
    /// Test-pattern / identify overlays to Render (M1e).
    overlays: rtrb::Producer<RenderOverlayCmd>,
    out_returns: rtrb::Consumer<OutputCmdReturn>,
    epoch_ack: Arc<AtomicU64>,
    overrides: Arc<OutputOverrides>,
    counters: Arc<OutputCounters>,
    render_hb: Arc<Heartbeat>,
    control_hb: Arc<Heartbeat>,
    control_loops: u64,
    render_violations: Arc<AtomicU64>,
    output_violations: Arc<AtomicU64>,
    /// Stop request (signals, `--duration`, tests). Observed by [`Engine::run_until_stopped`].
    stop: Arc<AtomicBool>,
    render: RenderThread,
    /// Hung Render threads given up on (never joined; they exit if they ever wake).
    abandoned: Vec<RenderThread>,
    output_stop: Arc<AtomicBool>,
    output_thread: Option<JoinHandle<(OutputScheduler, OutputIo)>>,
    supervisor: SupervisorHandle,
    health: Arc<HealthFlags>,
    restart_budget: RestartBudget,
    render_restarts: u32,
    restart_request: Option<RestartRequest>,
    safe_mode: Option<SafeModeReason>,
    /// The published document (recompiled from scratch after a Render restart).
    document: Document,
    render_hz: f32,
    bpm: f64,
    threads: usize,
    live: LiveRestore,
    graves: Vec<Grave>,
    /// Retired parts are dropped here when set (else on Control).
    graveyard: Option<Graveyard>,
    /// Mirror of the last output package (socket sharing, sequence carry; 04 §10.7).
    pkg_mirror: Option<PackageMirror>,
    /// Plan and shared health counters of the newest output package (`devices` topic).
    output_health: (Arc<lux_output::OutputPlan>, Arc<[lux_output::DeviceHealth]>),
    /// Frame-bus capacity `(arena bytes, devices)` Render's buffers currently have.
    bus_capacity: (usize, usize),
    preview: Option<PreviewState>,
    readback_out: ReadbackOutput,
    readback_slots: usize,
    /// Meter strip paths the readback buffer was sized for (05-11).
    readback_strips: StripLayout,
    /// External-compiler mode: a Render restart needs a [`CompileReason::Reset`] compile
    /// (taken with [`Engine::take_reset_request`]).
    ///
    /// [`CompileReason::Reset`]: crate::compiler::CompileReason::Reset
    reset_pending: bool,
    /// Blackout state last reported (SIGUSR1 toggles it from a signal handler).
    blackout_seen: bool,
    /// Render-time estimator feeding the Output scheduler's adaptive FrameLocked offset
    /// (04 §10.4, `OffsetSel::Adaptive`).
    offset_est: OffsetEstimator,
    /// Shared adaptive offset read by the Output scheduler.
    adaptive_offset: Arc<AdaptiveOffset>,
    telemetry: Telemetry,
    describe: Arc<CompiledShow>,
    /// Render backend (Control-owned, 01 §8.4); a loss switches it to the CPU until
    /// [`Engine::recovery`] re-creates the device.
    backend: BackendState,
    /// A device loss was observed: the owner of the compiler must recompile for the CPU
    /// ([`Engine::take_device_lost`]).
    device_lost: bool,
    /// GPU device re-creation after a loss (01 §8.4, E9; automatic with backoff, or an
    /// operator retry).
    recovery: GpuRecovery,
    /// A re-created device the owner of the compiler must switch to
    /// ([`Engine::take_gpu_recovered`]).
    gpu_recovered: Option<Arc<lux_render::gpu::GpuContext>>,
    /// Node states to rebuild fresh after a panic (02 §8.6), for the owner of the compiler
    /// ([`Engine::take_fresh_requests`]).
    fresh_requests: Vec<(lux_graph::GraphInstanceId, lux_core::id::NodeId)>,
    /// Per-node timing wanted on Render (shared with [`RenderIo::node_timing`]; M1c-C1 X5).
    node_timing: Arc<AtomicBool>,
    /// Frame stats kept for `telemetry_frames` streams while any is open (bounded to
    /// [`FRAME_LOG`]; the oldest are dropped first).
    frame_log: Option<VecDeque<FrameStats>>,
    /// Frame stats dropped from a full [`Self::frame_log`] (not drained in time).
    frame_log_dropped: u64,
}

/// Frame stats [`Engine::drain_frame_stats`] keeps between drains (≈ 2 s at 120 Hz).
pub const FRAME_LOG: usize = 256;

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("acked_epoch", &self.acked_epoch())
            .field("graves", &self.graves.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Turns per-frame telemetry for `telemetry_frames` streams on or off (01 §17.1; M1c-C1
    /// X5): Render times every graph step (and GPU kernels with timestamp queries) and Control
    /// keeps the frame stats until [`drain_frame_stats`](Self::drain_frame_stats).
    pub fn set_frame_telemetry(&mut self, on: bool) {
        self.set_frame_log(on, on);
    }

    /// Keeps frame stats for [`drain_frame_stats`](Self::drain_frame_stats) while `on`, with
    /// per-node CPU timing and GPU timestamp queries only when `node_timing` (`lux-engine
    /// bench --no-node-timing` measures the tick without them).
    pub fn set_frame_log(&mut self, on: bool, node_timing: bool) {
        self.node_timing.store(on && node_timing, Ordering::Relaxed);
        match (on, self.frame_log.is_some()) {
            (true, false) => self.frame_log = Some(VecDeque::with_capacity(FRAME_LOG)),
            (false, true) => self.frame_log = None,
            _ => {}
        }
    }

    /// Frame stats dropped from the frame log because it was not drained in time (a gap in
    /// [`drain_frame_stats`](Self::drain_frame_stats)'s frame indices is then not a skipped
    /// deadline).
    #[must_use]
    pub fn frame_log_dropped(&self) -> u64 {
        self.frame_log_dropped
    }

    /// Moves the frame stats kept since the last call into `out` (oldest first). Nothing
    /// while frame telemetry is off.
    pub fn drain_frame_stats(&mut self, out: &mut Vec<FrameStats>) {
        if let Some(log) = self.frame_log.as_mut() {
            out.extend(log.drain(..));
        }
    }

    /// How GPU times of the running show are measured, and the frame budget (ns), for the
    /// `telemetry_frames` header.
    #[must_use]
    pub fn frame_telemetry_info(&self) -> (lux_api::stream::telemetry::GpuTiming, u32) {
        use lux_api::stream::telemetry::GpuTiming;
        let gpu_show = self
            .show()
            .is_some_and(|s| s.backend == lux_graph::caps::BackendKind::Gpu);
        let timing = match self.backend.gpu() {
            Some(ctx) if gpu_show => match ctx.timestamps() {
                lux_render::gpu::GpuTimestamps::Measured => GpuTiming::Measured,
                lux_render::gpu::GpuTimestamps::Unsupported => GpuTiming::Unsupported,
                lux_render::gpu::GpuTimestamps::Disabled => GpuTiming::Disabled,
            },
            _ => GpuTiming::CpuBackend,
        };
        let budget = if self.render_hz.is_finite() && self.render_hz > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let ns = (1.0e9 / f64::from(self.render_hz)).min(f64::from(u32::MAX)) as u32;
            ns
        } else {
            0
        };
        (timing, budget)
    }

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
            document,
            compiler,
            swap,
            render_hz,
            bpm,
            boot_events,
            backend,
            ..
        } = prepared;
        let show = Arc::clone(&swap.show);
        let mut live = LiveRestore::default();
        for set in &opts.sets {
            live.record_set(set);
        }
        for ev in &boot_events {
            live.record_event(ev);
        }
        if let Some(reason) = &opts.safe_mode {
            tracing::warn!(
                ?reason,
                arm_outputs = opts.safe_mode_arm_outputs,
                "SAFE MODE: outputs start disarmed unless safe_mode.arm_outputs; exit with a \
                 normal restart"
            );
        }

        // Channels.
        let (mut swap_tx, swap_rx) = rtrb::RingBuffer::<Box<ShowSwap>>::new(SWAP_RING);
        let (retired_tx, retired_rx) = rtrb::RingBuffer::<Retired>::new(RETIRED_RING);
        let (mut ev_tx, ev_rx) = rtrb::RingBuffer::<ControlEvent>::new(EVENT_RING);
        let (rt_ev_tx, rt_ev_rx) = rtrb::RingBuffer::<RtEvent>::new(RT_EVENT_RING);
        let (stats_tx, stats_rx) = rtrb::RingBuffer::<FrameStats>::new(STATS_RING);
        let (pkg_tx, pkg_rx) = rtrb::RingBuffer::<Box<OutputRtPackage>>::new(OUTPUT_PKG_RING);
        let (pkg_ret_tx, pkg_ret_rx) =
            rtrb::RingBuffer::<Box<OutputRtPackage>>::new(OUTPUT_PKG_RING);
        let (cmd_tx, cmd_rx) = rtrb::RingBuffer::<OutputCmd>::new(OUTPUT_CMD_RING);
        let (cmd_ret_tx, cmd_ret_rx) = rtrb::RingBuffer::<OutputCmdReturn>::new(OUTPUT_CMD_RING);

        // Shared handles.
        let epoch_ack = Arc::new(AtomicU64::new(Epoch::BOOT.0));
        let overrides = Arc::new(OutputOverrides::new(opts.arm_at_boot()));
        let counters = Arc::new(OutputCounters::default());
        let render_hb = Arc::new(Heartbeat::new());
        let output_hb = Arc::new(Heartbeat::new());
        let control_hb = Arc::new(Heartbeat::new());
        let render_violations = Arc::new(AtomicU64::new(0));
        let node_timing = Arc::new(AtomicBool::new(false));
        let output_violations = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let output_stop = Arc::new(AtomicBool::new(false));
        let health = Arc::new(HealthFlags::default());

        // Supervisor first (01 §3.4): it installs the stall policy Output executes.
        let watched = vec![
            WatchedThread {
                role: ThreadRole::Render,
                heartbeat: Arc::clone(&render_hb),
                stall_ns: render_stall_ns(render_hz),
            },
            WatchedThread {
                role: ThreadRole::Output,
                heartbeat: Arc::clone(&output_hb),
                stall_ns: OUTPUT_STALL_NS.max(u64::from(opts.watchdog.output_stall_ms) * 1_000_000),
            },
            WatchedThread {
                role: ThreadRole::Control,
                heartbeat: Arc::clone(&control_hb),
                stall_ns: u64::from(opts.watchdog.control_stall_ms) * 1_000_000,
            },
        ];
        let core = WatchdogCore::new(
            opts.watchdog.clone(),
            watched,
            Arc::clone(&overrides),
            Arc::clone(&health),
        );
        let supervisor = crate::supervisor::spawn(core, Arc::clone(&clock))
            .map_err(|e| EngineError::io("spawning the supervisor thread", e))?;

        // Frame bus sized for the first plan (later growth travels in ShowSwap.encoded).
        let (arena, devices) = compiler.frame_bus_capacity().unwrap_or((0, 0));
        let (bus_w, bus_r) = frame_bus(&FrameOut::empty(arena, devices));

        // Observation buffers: readback always (cheap), the preview bus on request.
        let readback_slots = show.params.len();
        let readback_strips = StripLayout::of(&show.mixer);
        let (rb_in, readback_out) = readback_buffer_for(readback_slots, &readback_strips);
        let (preview_in, preview) = if opts.preview {
            let capacity = preview_capacity(show.pixel_count());
            let (input, outputs, taps) = preview_bus(capacity);
            (
                Some(input),
                Some({
                    let mut state = PreviewState {
                        taps,
                        capacity,
                        outputs: Some(outputs),
                        cmds: None,
                        stage_key: None,
                        pending_geometry: None,
                    };
                    state.note_stage(&show);
                    state
                }),
            )
        } else {
            (None, None)
        };

        // Output: the package is built here (sockets opened off the RT threads, 04 §10.7) and
        // installed before Render publishes the epoch's first frame.
        let adaptive_offset = Arc::new(AdaptiveOffset::new(OffsetEstimator::MIN_NS));
        let pkg = Box::new(OutputRtPackage::build(Arc::clone(&show.output_plan)));
        log_diagnostics(pkg.diagnostics());
        let pkg_mirror = Some(pkg.mirror());
        let output_health = (Arc::clone(&show.output_plan), pkg.health());
        let mut scheduler =
            OutputScheduler::new(bus_r, Arc::clone(&overrides), Arc::clone(&counters))
                .with_stop(Arc::clone(&output_stop))
                .with_adaptive_offset(Arc::clone(&adaptive_offset));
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
        let (overlay_tx, overlay_rx) = rtrb::RingBuffer::new(OVERLAY_RING);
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
            preview: preview_in,
            readback: Some(rb_in),
            overlays: Some(overlay_rx),
            overrides: Some(Arc::clone(&overrides)),
            node_timing: Arc::clone(&node_timing),
        };
        let renderer = Renderer::new(RtState::new(bpm), io, Arc::clone(&clock), render_hz);
        let render = RenderThread::spawn(renderer, pool, render_hz)?;

        // Output.
        let out_io = OutputIo {
            packages: pkg_rx,
            retired: pkg_ret_tx,
            heartbeat: Arc::clone(&output_hb),
            stop: Arc::clone(&output_stop),
            rt_violations: Arc::clone(&output_violations),
            cmds: cmd_rx,
            cmd_returns: cmd_ret_tx,
        };
        let out_clock = Arc::clone(&clock);
        let output_thread = std::thread::Builder::new()
            .name("lux-output".into())
            .spawn(move || output_main(scheduler, &*out_clock, out_io))
            .map_err(|e| EngineError::io("spawning the output thread", e))?;

        Ok(Self {
            clock,
            compiler: Some(compiler),
            current,
            swaps: swap_tx,
            retired: retired_rx,
            events: ev_tx,
            rt_events: rt_ev_rx,
            stats: stats_rx,
            out_packages: pkg_tx,
            out_retired: pkg_ret_rx,
            out_cmds: cmd_tx,
            overlays: overlay_tx,
            out_returns: cmd_ret_rx,
            epoch_ack,
            overrides,
            counters,
            render_hb,
            control_hb,
            control_loops: 0,
            render_violations,
            output_violations,
            stop,
            render,
            abandoned: Vec::new(),
            output_stop,
            output_thread: Some(output_thread),
            supervisor,
            health,
            restart_budget: RestartBudget::spec_default(),
            render_restarts: 0,
            restart_request: None,
            safe_mode: opts.safe_mode.clone(),
            document,
            render_hz,
            bpm,
            threads: opts.threads,
            live,
            graves: Vec::new(),
            graveyard: None,
            pkg_mirror,
            output_health,
            bus_capacity: (arena, devices),
            preview,
            readback_out,
            readback_slots,
            readback_strips,
            reset_pending: false,
            blackout_seen: false,
            offset_est: OffsetEstimator::new(),
            adaptive_offset,
            telemetry: Telemetry::new(opts.summary_interval),
            describe: show,
            backend,
            device_lost: false,
            recovery: GpuRecovery::new(opts.gpu_recovery.clone(), gpu_options(opts.gpu)),
            gpu_recovered: None,
            fresh_requests: Vec::new(),
            node_timing,
            frame_log: None,
            frame_log_dropped: 0,
        })
    }

    /// The stop-request flag (set it to stop [`Engine::run_until_stopped`]; signal handlers
    /// set it too).
    #[must_use]
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Starts a test pattern / identify overlay on `target` (04 §10.8.1, 09 C.5): Render
    /// overrides the covered pixels of the master frame from the next tick until
    /// [`Engine::stop_test_pattern`], a panic or a blackout. `level` is the user-set
    /// brightness in `[0, 1]` (no cap is applied). The coverage is taken from the current
    /// show's patch; after a recompile that grows the PixelTable call this again.
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Render has not drained earlier overlay commands.
    pub fn start_test_pattern(
        &mut self,
        target: OverlayTarget,
        pattern: TestPattern,
        level: f32,
    ) -> Result<(), EngineError> {
        let Some(show) = self.show() else {
            return Ok(());
        };
        self.start_overlay(coverage(&show.stage.patch, target), pattern, level)
    }

    /// Starts a Render overlay of `pattern` on exactly the pixels of `covered` (prop
    /// identify and other targets the [`OverlayTarget`]s do not express). Same lifetime rules
    /// as [`Engine::start_test_pattern`].
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Render has not drained earlier overlay commands.
    pub fn start_overlay(
        &mut self,
        covered: OverlayCoverage,
        pattern: TestPattern,
        level: f32,
    ) -> Result<(), EngineError> {
        let Some(show) = self.show() else {
            return Ok(());
        };
        let overlay = RenderOverlay {
            pattern,
            coverage: covered,
            level: if level.is_finite() {
                level.clamp(0.0, 1.0)
            } else {
                0.0
            },
            since: self.clock.now(),
        };
        let install = OverlayInstall::new(overlay, show.pixel_count());
        self.overlays
            .push(RenderOverlayCmd::Install(Box::new(install)))
            .map_err(|_| EngineError::RingFull("render overlay"))
    }

    /// Stops the test pattern / identify overlay started by [`Engine::start_test_pattern`].
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Render has not drained earlier overlay commands.
    pub fn stop_test_pattern(&mut self) -> Result<(), EngineError> {
        self.overlays
            .push(RenderOverlayCmd::Clear)
            .map_err(|_| EngineError::RingFull("render overlay"))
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

    /// Health flags maintained by the Supervisor (stalled threads).
    #[must_use]
    pub fn health(&self) -> &Arc<HealthFlags> {
        &self.health
    }

    /// Safe mode of this boot, if any.
    #[must_use]
    pub fn safe_mode(&self) -> Option<&SafeModeReason> {
        self.safe_mode.as_ref()
    }

    /// Set when the engine stopped itself and wants a process restart (into safe mode when
    /// [`RestartRequest::safe_mode`] is set). [`Engine::run_until_stopped`] returns then.
    #[must_use]
    pub fn restart_request(&self) -> Option<&RestartRequest> {
        self.restart_request.as_ref()
    }

    /// Render restarts performed so far (panics and hangs).
    #[must_use]
    pub fn render_restarts(&self) -> u32 {
        self.render_restarts
    }

    /// Supervisor events dropped because Control fell behind.
    #[must_use]
    pub fn dropped_supervisor_events(&self) -> u64 {
        self.supervisor.dropped_events()
    }

    /// Sends a command to Output (identify, …; 01 §9 C14).
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Output is not draining its command ring.
    pub fn output_cmd(&mut self, cmd: OutputCmd) -> Result<(), EngineError> {
        self.out_cmds
            .push(cmd)
            .map_err(|_| EngineError::RingFull("output command"))
    }

    /// Sends a control event to Render (C3).
    ///
    /// # Errors
    /// [`EngineError::RingFull`] if Render is not draining the ring.
    pub fn send(&mut self, ev: ControlEvent) -> Result<(), EngineError> {
        self.live.record_event(&ev);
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
        self.send(set_event(&show, slot, value))?;
        self.live.record_set(set);
        Ok(())
    }

    /// Records a live value (set through the API, already sent to Render) so a Render restart
    /// restores it (01 §16.4).
    pub fn record_live(&mut self, path: &str, value: &serde_json::Value) {
        self.live.record_set(&SetArg {
            path: path.to_owned(),
            value: value.clone(),
        });
        if let Some(show) = self.current.load().as_ref() {
            self.live.note_sent(path, Some(show.epoch));
        }
    }

    /// Forgets recorded live values whose path satisfies `released` (after `live.release*`).
    pub fn forget_live(&mut self, released: impl Fn(&str) -> bool) {
        self.live.sets.retain(|s| !released(&s.path));
        self.live.unconfirmed.retain(|(p, _)| !released(p));
    }

    /// A2 deviation 14: once Render acknowledges a new epoch, the live values sent since the
    /// previous acknowledgement (they may have been resolved for, or reached Render under,
    /// another epoch and been discarded) are resolved against the running show and sent again
    /// with its epoch. A value that arrived in time is applied twice, which is idempotent. A
    /// path the new show no longer has is dropped with a log line naming it. While a newer
    /// show is still on its way to Render the values wait for its acknowledgement.
    ///
    /// A re-sent value can itself be overtaken by a further swap (two epochs in quick
    /// succession), so it stays unconfirmed under the epoch it was re-sent for. A value leaves
    /// the list only once Render is known to have applied it: sent with the epoch Render had
    /// already acknowledged, the event ring then seen drained, and the acknowledgement read
    /// unchanged after that. Render applies a tick's swaps before its events and epochs only
    /// grow, so the event was popped under that epoch and applied.
    fn resend_raced_live(&mut self) {
        let acked = self.acked_epoch();
        if acked == self.live.acked {
            self.confirm_live(acked);
            return;
        }
        let Some(show) = self.show() else { return };
        if show.epoch != acked {
            return;
        }
        self.live.acked = acked;
        self.push_unconfirmed(&show, |_| true);
    }

    /// Pushes the unconfirmed values `which` selects, resolved against `show` (its epoch
    /// acknowledged), and keeps them unconfirmed under that epoch (`None` when the ring is
    /// full: retried next poll).
    fn push_unconfirmed(
        &mut self,
        show: &Arc<CompiledShow>,
        which: impl Fn(Option<Epoch>) -> bool,
    ) {
        let mut entries = std::mem::take(&mut self.live.unconfirmed);
        entries.retain_mut(|(path, sent)| {
            if !which(*sent) {
                return true;
            }
            let Some(set) = self.live.sets.iter().find(|s| s.path == *path) else {
                return false;
            };
            match resolve_set(show, set) {
                Ok((slot, value)) => {
                    if self.events.push(set_event(show, slot, value)).is_ok() {
                        *sent = Some(show.epoch);
                    } else {
                        tracing::warn!(path = %path, "live value not re-sent yet: the event ring is full");
                        *sent = None;
                    }
                    true
                }
                Err(e) => {
                    tracing::info!(path = %path, error = %e, "live value dropped: the recompiled show has no such parameter");
                    false
                }
            }
        });
        // Values noted meanwhile cannot exist (Control thread), but keep any defensively.
        entries.append(&mut self.live.unconfirmed);
        self.live.unconfirmed = entries;
    }

    /// No new epoch since the last poll: retries re-sends that did not fit the ring, and
    /// confirms values sent for `acked` once the event ring has drained under it.
    fn confirm_live(&mut self, acked: Epoch) {
        if self.live.unconfirmed.is_empty() {
            return;
        }
        if self.live.unconfirmed.iter().any(|(_, e)| e.is_none())
            && let Some(show) = self.show()
            && show.epoch == acked
        {
            self.push_unconfirmed(&show, |e| e.is_none());
        }
        let drained = self.events.slots() == self.events.buffer().capacity();
        if drained && self.acked_epoch() == acked {
            self.live.unconfirmed.retain(|(_, e)| *e != Some(acked));
        }
    }

    /// Recompiles `doc` (full compile) and publishes the new epoch: the output package goes
    /// to Output first, then the swap to Render (04 §10.7, errata E7). Returns the new show.
    ///
    /// # Errors
    /// [`EngineError::Compile`] (the running show is unaffected), [`EngineError::RingFull`],
    /// or [`EngineError::CompilerDetached`] once the compiler runs on its own thread.
    pub fn publish(
        &mut self,
        doc: &Document,
        render_hz: f32,
    ) -> Result<Arc<CompiledShow>, EngineError> {
        if self.swaps.slots() == 0 || self.out_packages.slots() == 0 {
            return Err(EngineError::RingFull("swap"));
        }
        let compiler = self
            .compiler
            .as_mut()
            .ok_or(EngineError::CompilerDetached)?;
        let swap = compiler.compile(doc, render_hz)?;
        self.document = doc.clone();
        self.render_hz = swap.show.render_hz;
        self.install(Box::new(swap))
    }

    /// Moves the show compiler out (to the Compiler thread, 01 §7). From then on epochs are
    /// published with [`Engine::try_install`], and a Render restart asks for a reset compile
    /// through [`Engine::take_reset_request`] instead of compiling on Control.
    pub fn take_compiler(&mut self) -> Option<ShowCompiler> {
        self.compiler.take()
    }

    /// Hands retired epoch parts to the Graveyard thread instead of dropping them on Control,
    /// and parks the state objects of removed nodes in its grace pool (01 §7.6).
    pub fn set_graveyard(&mut self, graveyard: Graveyard) {
        self.graveyard = Some(graveyard);
    }

    /// The preview bus outputs and subscriber mask, for the Preview thread (once; `None`
    /// unless [`EngineOptions::preview`]).
    pub fn take_preview(&mut self) -> Option<(PreviewOutputs, Arc<PreviewTaps>)> {
        let p = self.preview.as_mut()?;
        let outputs = p.outputs.take()?;
        Some((outputs, Arc::clone(&p.taps)))
    }

    /// The `node_tap` streams as the Preview thread served them, and Render's empty copies
    /// (default without a preview bus).
    #[must_use]
    pub fn preview_health(&self) -> crate::preview_bus::PreviewHealth {
        self.preview
            .as_ref()
            .map(|p| p.taps.health())
            .unwrap_or_default()
    }

    /// Connects the running Preview thread: replacement buses (show growth, Render
    /// replacement) are sent to it.
    pub fn set_preview_sender(&mut self, tx: crossbeam_channel::Sender<PreviewCmd>) {
        if let Some(p) = self.preview.as_mut() {
            if let Some(outputs) = p.outputs.take()
                && tx.send(PreviewCmd::ReplaceOutputs(outputs)).is_err()
            {
                tracing::debug!("preview thread gone");
            }
            if let Some(g) = p.pending_geometry.take()
                && tx.send(PreviewCmd::Geometry(g)).is_err()
            {
                tracing::debug!("preview thread gone");
            }
            p.cmds = Some(tx);
        }
    }

    /// The newest readback Render published (C8), `None` before the first frame of the
    /// current buffer.
    pub fn latest_readback(&mut self) -> Option<&Readback> {
        self.readback_out.update();
        let rb = self.readback_out.output_buffer();
        rb.transport.is_some().then_some(rb)
    }

    /// The shared cell holding the published show (lock-free reads for other Control-side
    /// components, e.g. live-value resolution).
    #[must_use]
    pub fn show_cell(&self) -> Arc<ArcSwapOption<CompiledShow>> {
        Arc::clone(&self.current)
    }

    /// Render tick rate in use.
    #[must_use]
    pub const fn render_hz(&self) -> f32 {
        self.render_hz
    }

    /// `true` once after a Render restart in external-compiler mode: the caller must request
    /// a [`CompileReason::Reset`](crate::compiler::CompileReason::Reset) compile, install it
    /// and then call [`Engine::restore_live`].
    pub fn take_reset_request(&mut self) -> bool {
        std::mem::take(&mut self.reset_pending)
    }

    /// Publishes a compiled epoch (Compiler-thread outcome): the output package first (built
    /// here against the previous package's mirror so sockets and sequence numbers carry over,
    /// 04 §10.7), then the `ArcSwap`, then the swap ring (01 §7.1). Replacement preview /
    /// readback buffers are attached when the epoch outgrew the current ones.
    ///
    /// # Errors
    /// Gives `swap` back untouched if the swap or package ring has no room (Render or Output
    /// not draining); retry on a later poll.
    pub fn try_install(
        &mut self,
        mut swap: Box<ShowSwap>,
    ) -> Result<Arc<CompiledShow>, Box<ShowSwap>> {
        if self.swaps.slots() == 0 || self.out_packages.slots() == 0 {
            return Err(swap);
        }
        let show = Arc::clone(&swap.show);
        if let Some(p) = self.preview.as_mut()
            && show.pixel_count() > p.capacity
            && swap.taps.preview.is_none()
        {
            swap.taps.preview = Some(p.replace(preview_capacity(show.pixel_count())));
        }
        let slots = show.params.len();
        let strips = StripLayout::of(&show.mixer);
        if (slots != self.readback_slots || strips != self.readback_strips)
            && swap.taps.readback.is_none()
        {
            let (input, output): (ReadbackInput, ReadbackOutput) =
                readback_buffer_for(slots, &strips);
            swap.taps.readback = Some(input);
            self.readback_out = output;
            self.readback_slots = slots;
            self.readback_strips = strips;
        }
        if let Some(enc) = swap.encoded.as_ref()
            && let Some(first) = enc.first()
        {
            self.bus_capacity = (first.capacity(), first.written.len());
        }
        self.render_hz = show.render_hz;
        match self.install(swap) {
            Ok(show) => Ok(show),
            Err(e) => {
                // Unreachable: room was checked above and Control is the only producer.
                tracing::error!(error = %e, "install failed after the capacity check");
                Ok(show)
            }
        }
    }

    /// Ships `swap`: the output package to Output first, then the swap to Render.
    fn install(&mut self, swap: Box<ShowSwap>) -> Result<Arc<CompiledShow>, EngineError> {
        let show = Arc::clone(&swap.show);
        if let Some(p) = self.preview.as_mut() {
            p.note_stage(&show);
        }
        log_diagnostics(show.diagnostics.iter());
        if swap.geometry_only && Arc::ptr_eq(&show.output_plan, &self.output_health.0) {
            // Geometry fast path: same epoch and output plan, Output keeps its package.
            self.current.store(Some(Arc::clone(&show)));
            self.swaps
                .push(swap)
                .map_err(|_| EngineError::RingFull("swap"))?;
            return Ok(show);
        }
        let pkg = Box::new(OutputRtPackage::build_with(
            Arc::clone(&show.output_plan),
            self.pkg_mirror.as_ref(),
        ));
        log_diagnostics(pkg.diagnostics());
        let mirror = pkg.mirror();
        let health = pkg.health();
        self.out_packages
            .push(pkg)
            .map_err(|_| EngineError::RingFull("output package"))?;
        self.pkg_mirror = Some(mirror);
        self.output_health = (Arc::clone(&show.output_plan), health);
        // Output must hold the package before Render can publish the epoch's first frame
        // (04 §10.7, errata E7): Output never builds packages itself.
        let deadline = std::time::Instant::now() + PACKAGE_HANDOVER_TIMEOUT;
        while self.out_packages.slots() < OUTPUT_PKG_RING {
            if std::time::Instant::now() >= deadline {
                tracing::warn!(
                    epoch = show.epoch.0,
                    "output has not taken the new package yet; it activates late"
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.current.store(Some(Arc::clone(&show)));
        self.swaps
            .push(swap)
            .map_err(|_| EngineError::RingFull("swap"))?;
        Ok(show)
    }

    /// The output plan and per-device health counters of the newest output package (the
    /// active one, or the one about to activate; Output carries the counters over at
    /// activation). Control-side only.
    #[must_use]
    pub fn output_health(&self) -> &(Arc<lux_output::OutputPlan>, Arc<[lux_output::DeviceHealth]>) {
        &self.output_health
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

    /// One iteration of the Control loop: handles Supervisor events and Render restarts,
    /// drops retired parts, drains stats and RT events, sweeps the graveyard and logs the
    /// periodic summary. Non-RT; call every few ms.
    pub fn poll(&mut self) {
        self.control_loops += 1;
        self.control_hb.beat(self.control_loops, self.clock.now());
        self.supervise();
        self.poll_device_lost();
        self.poll_gpu_recovery();
        while let Ok(ret) = self.out_returns.pop() {
            // Replaced frame-bus readers are dropped here, off the Output thread.
            drop(ret);
        }
        while let Ok(item) = self.retired.pop() {
            match item {
                Retired::Swap { swap, old_show } => {
                    let replaced_by = swap.show.epoch;
                    // The package now holds the previous epoch's parts (01 S3): the Graveyard
                    // drops them and parks removed nodes' state in its grace pool.
                    self.bury(Tomb::Swap(swap));
                    if let Some(show) = old_show {
                        self.graves.push(Grave {
                            show,
                            replaced_by,
                            output_switched_at: None,
                        });
                    }
                }
                Retired::Encoded(bufs) => self.bury(Tomb::Encoded(bufs)),
                item @ Retired::Overlay(_) => self.bury(Tomb::Render(item)),
            }
        }
        while let Ok(pkg) = self.out_retired.pop() {
            self.bury(Tomb::OutputPackage(pkg));
        }
        while let Ok(s) = self.stats.pop() {
            self.telemetry.on_stats(&s);
            self.offset_est.record(s.cpu_render_ns);
            if let Some(log) = self.frame_log.as_mut() {
                if log.len() >= FRAME_LOG {
                    log.pop_front();
                    self.frame_log_dropped += 1;
                }
                log.push_back(s);
            }
        }
        let period_ns = if self.render_hz.is_finite() && self.render_hz > 0.0 {
            (1.0e9 / f64::from(self.render_hz)) as u64
        } else {
            0
        };
        if let Some(ns) = self.offset_est.maybe_update(self.clock.now(), period_ns) {
            self.adaptive_offset.set(ns);
        }
        let show = self.show().unwrap_or_else(|| Arc::clone(&self.describe));
        let mut fresh = Vec::new();
        while let Ok(ev) = self.rt_events.pop() {
            self.telemetry
                .on_rt_event(&ev, |instance, node| describe_node(&show, instance, node));
            if let RtEvent::NodeFault { instance, node } = ev
                && let Some(key) = fault_state_key(&show, instance, node)
            {
                fresh.push(key);
            }
        }
        if !fresh.is_empty() {
            self.recover_fresh(fresh);
        }
        self.resend_raced_live();
        self.sweep_graveyard();
        let blackout = self.overrides.blackout();
        if blackout != self.blackout_seen {
            self.blackout_seen = blackout;
            tracing::info!(blackout, "output blackout changed");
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

    /// Render backend state (adapter, or why the CPU is used).
    #[must_use]
    pub fn backend(&self) -> &BackendState {
        &self.backend
    }

    /// Takes the "device lost" request (external-compiler mode): the owner of the Compiler
    /// thread schedules a full compile, which targets the CPU because the compiler observes
    /// the lost device itself (01 §8.4). Render holds the last good frame meanwhile.
    pub fn take_device_lost(&mut self) -> bool {
        std::mem::take(&mut self.device_lost)
    }

    /// Takes a GPU device re-created after a loss (external-compiler mode): the owner of the
    /// Compiler thread hands it to the compiler with the next job ([`CompileJob::gpu`]) and
    /// schedules a full compile; the backend already reports the GPU.
    ///
    /// [`CompileJob::gpu`]: crate::compiler::CompileJob::gpu
    pub fn take_gpu_recovered(&mut self) -> Option<Arc<lux_render::gpu::GpuContext>> {
        self.gpu_recovered.take()
    }

    /// GPU device re-creation state (automatic attempts, exhausted, flapping).
    #[must_use]
    pub fn recovery(&self) -> &GpuRecovery {
        &self.recovery
    }

    /// Replaces the device factory of GPU re-creation (tests inject failures).
    pub fn set_gpu_factory(&mut self, factory: DeviceFactory) {
        self.recovery.set_factory(factory);
    }

    /// Operator retry of the GPU (01 §8.4): one immediate device creation in the background
    /// (also after the automatic attempts are exhausted or stopped by flapping); the show
    /// returns to the GPU when it succeeds. Non-blocking.
    ///
    /// # Errors
    /// A message when the GPU backend is already active or the GPU is disabled (`--gpu off`).
    pub fn retry_gpu(&mut self) -> Result<(), String> {
        if self.backend.gpu().is_some() {
            return Err("the GPU backend is already active".to_owned());
        }
        if !self.recovery.retry_now() {
            return Err("the GPU is disabled for this engine (--gpu off)".to_owned());
        }
        if let BackendState::Cpu { reason } = &mut self.backend {
            *reason = format!("{}; GPU retry in progress", base_reason(reason));
        }
        Ok(())
    }

    /// Takes the node states to rebuild fresh (external-compiler mode, 02 §8.6): the owner of
    /// the Compiler thread schedules a compile with them in [`CompileJob::fresh`]
    /// (`crate::compiler::CompileJob`).
    pub fn take_fresh_requests(
        &mut self,
    ) -> Vec<(lux_graph::GraphInstanceId, lux_core::id::NodeId)> {
        std::mem::take(&mut self.fresh_requests)
    }

    /// Fresh-state panic recovery (02 §8.6): a panicked node's state may be corrupt, so the
    /// next compile rebuilds it fresh (directly when this engine owns the compiler, else
    /// through [`Engine::take_fresh_requests`]). The new epoch also clears the quarantine.
    fn recover_fresh(&mut self, keys: Vec<(lux_graph::GraphInstanceId, lux_core::id::NodeId)>) {
        let Some(compiler) = self.compiler.as_mut() else {
            self.fresh_requests.extend(keys);
            return;
        };
        for (instance, node) in keys {
            compiler.force_fresh(instance, node);
        }
        match compiler.compile(&self.document, self.render_hz) {
            Ok(swap) => {
                if let Err(e) = self.install(Box::new(swap)) {
                    tracing::error!(error = %e, "fresh-state recompile not installed");
                }
            }
            Err(e) => tracing::error!(error = %e, "fresh-state recompile failed"),
        }
    }

    /// Observes a GPU device loss (01 §8.4): switches the backend to the CPU and recompiles
    /// (directly when this engine owns the compiler, else through
    /// [`Engine::take_device_lost`]).
    fn poll_device_lost(&mut self) {
        let threads = u16::try_from(self.threads).unwrap_or(u16::MAX);
        let Some((ev, _caps)) = self.backend.poll_lost(threads) else {
            return;
        };
        tracing::error!(
            epoch = ev.epoch.0,
            reason = %ev.reason,
            "GPU device lost: holding the last frame and recompiling for the CPU"
        );
        self.recovery.on_lost(std::time::Instant::now());
        if self.recovery.is_retrying()
            && let BackendState::Cpu { reason } = &mut self.backend
        {
            reason.push_str("; re-creating the GPU device");
        }
        let Some(compiler) = self.compiler.as_mut() else {
            self.device_lost = true;
            return;
        };
        compiler.set_gpu(None, Latency::Pipelined);
        match compiler.compile(&self.document, self.render_hz) {
            Ok(swap) => {
                if let Err(e) = self.install(Box::new(swap)) {
                    tracing::error!(error = %e, "CPU recompile after device loss not installed");
                }
            }
            Err(e) => tracing::error!(error = %e, "CPU recompile after device loss failed"),
        }
    }

    /// Takes the result of GPU re-creation (01 §8.4, E9): a new device becomes the backend and
    /// the show is rebuilt for it (directly when this engine owns the compiler, else through
    /// [`Engine::take_gpu_recovered`]); Render keeps playing the CPU epoch until the GPU epoch
    /// swaps in. Shaders marked suspect on the lost device stay left out of that build.
    fn poll_gpu_recovery(&mut self) {
        let Some(result) = self.recovery.poll(std::time::Instant::now()) else {
            return;
        };
        let ctx = match result {
            Ok(ctx) => ctx,
            Err(e) => {
                if let BackendState::Cpu { reason } = &mut self.backend {
                    *reason = format!(
                        "{}; GPU re-creation failed ({e}); retry with engine.gpu_retry",
                        base_reason(reason)
                    );
                }
                return;
            }
        };
        if self.backend.gpu().is_some() {
            // Another device became active meanwhile; the new one is dropped here.
            return;
        }
        self.backend = BackendState::Gpu(Arc::clone(&ctx));
        let Some(compiler) = self.compiler.as_mut() else {
            self.gpu_recovered = Some(ctx);
            return;
        };
        compiler.set_gpu_device(ctx);
        match compiler.compile(&self.document, self.render_hz) {
            Ok(swap) => {
                if let Err(e) = self.install(Box::new(swap)) {
                    tracing::error!(error = %e, "GPU recompile after re-creation not installed");
                }
            }
            Err(e) => tracing::error!(error = %e, "GPU recompile after re-creation failed"),
        }
    }

    /// Drops `tomb` on the Graveyard thread if one is connected, else here (Control).
    fn bury(&self, tomb: Tomb) {
        match &self.graveyard {
            Some(g) => g.bury(tomb),
            None => crate::compiler::graveyard::drop_tomb(tomb),
        }
    }

    fn sweep_graveyard(&mut self) {
        let active = Epoch(self.counters.active_epoch.load(Ordering::Acquire));
        let frame = self.render_hb.sample().tick;
        let mut released = Vec::new();
        self.graves.retain_mut(|g| {
            if g.output_switched_at.is_none() && active >= g.replaced_by {
                g.output_switched_at = Some(frame);
            }
            let done = g
                .output_switched_at
                .is_some_and(|at| frame >= at + GRAVEYARD_FRAMES);
            if done {
                released.push(Arc::clone(&g.show));
            }
            !done
        });
        for show in released {
            self.bury(Tomb::Show(show));
        }
    }

    /// Handles Supervisor events and a Render thread that died from a panic.
    fn supervise(&mut self) {
        while let Some(ev) = self.supervisor.pop() {
            match ev {
                SupervisorEvent::Stalled { role, since } => {
                    let ms = self.clock.now().saturating_since(since).as_millis();
                    match role {
                        ThreadRole::Render => tracing::warn!(
                            stalled_ms = ms,
                            policy = ?self.overrides.stall_policy(),
                            "render stalled; output applies the stall policy"
                        ),
                        ThreadRole::Output => tracing::error!(
                            stalled_ms = ms,
                            "output stalled; nothing else can send packets (health critical)"
                        ),
                        other => {
                            tracing::warn!(
                                thread = other.name(),
                                stalled_ms = ms,
                                "thread stalled"
                            );
                        }
                    }
                }
                SupervisorEvent::Recovered { role, stalled_for } => tracing::info!(
                    thread = role.name(),
                    stalled_ms = stalled_for.as_millis(),
                    "thread recovered"
                ),
                // While stopping, stalls are expected (threads are being joined): no restarts.
                SupervisorEvent::RenderRestart { .. }
                | SupervisorEvent::OutputHung { .. }
                | SupervisorEvent::RequestSafeMode(_)
                    if self.stop.load(Ordering::Acquire) => {}
                SupervisorEvent::RenderRestart { count } => {
                    tracing::error!(hangs = count, "render hung; starting a new render thread");
                    self.restart_render(RestartCause::Hang);
                }
                SupervisorEvent::OutputHung { .. } => {
                    // The hung Output thread owns the sockets and the frame-bus reader; a clean
                    // replacement needs the whole process (the service manager / sidecar
                    // monitor restarts it; crash-loop accounting applies).
                    self.request_restart(None, "the output thread is hung".to_owned());
                }
                SupervisorEvent::RequestSafeMode(reason) => {
                    self.request_restart(Some(reason), "render hung twice".to_owned());
                }
            }
        }
        if self.render.failed()
            && self.restart_request.is_none()
            && !self.stop.load(Ordering::Acquire)
        {
            self.restart_render(RestartCause::Panic);
        }
    }

    fn request_restart(&mut self, safe_mode: Option<SafeModeReason>, reason: String) {
        if self.restart_request.is_some() {
            return;
        }
        tracing::error!(%reason, ?safe_mode, "requesting a process restart");
        self.restart_request = Some(RestartRequest { safe_mode, reason });
        self.stop.store(true, Ordering::Release);
    }

    /// Restarts Render after a panic (same channels and pool) or a hang (new channels, pool
    /// and frame bus), then republishes the current document from scratch (01 §16.4).
    fn restart_render(&mut self, cause: RestartCause) {
        let now = self.clock.now();
        if !self.restart_budget.record(now) {
            self.request_restart(
                Some(SafeModeReason::RenderUnstable),
                format!(
                    "render restarted {} times within 60 s",
                    self.restart_budget.count()
                ),
            );
            // A dead (panicked) thread is still joined and disposed of here.
            if cause == RestartCause::Panic {
                let _ = self.join_render();
            }
            return;
        }
        let result = match cause {
            RestartCause::Panic => self.respawn_after_panic(),
            RestartCause::Hang => self.respawn_after_hang(),
        }
        .and_then(|()| self.republish_fresh());
        match result {
            Ok(epoch) => {
                self.render_restarts += 1;
                let _ = self.supervisor.reset(ThreadRole::Render);
                tracing::warn!(
                    cause = ?cause,
                    restarts = self.render_restarts,
                    epoch = epoch.0,
                    "render restarted; node state was reset, live values restored"
                );
            }
            Err(e) => self.request_restart(
                Some(SafeModeReason::RenderUnstable),
                format!("render restart failed: {e}"),
            ),
        }
    }

    /// Joins the current (finished) Render thread and returns its renderer and pool.
    fn join_render(&mut self) -> Option<(Option<Renderer>, rayon::ThreadPool)> {
        let h = self.render.handle.take()?;
        h.join().ok()
    }

    fn respawn_after_panic(&mut self) -> Result<(), EngineError> {
        match self.join_render() {
            Some((Some(renderer), pool)) => {
                let (state, mut io) = renderer.into_parts();
                // The broken state (runtimes, mixer, node state) is dropped here, on Control.
                drop(state);
                // Swaps queued for the dead renderer were compiled against its state.
                while let Ok(stale) = io.swaps.pop() {
                    drop(stale);
                }
                let renderer = Renderer::new(
                    RtState::new(self.bpm),
                    io,
                    Arc::clone(&self.clock),
                    self.render_hz,
                );
                self.render = RenderThread::spawn(renderer, pool, self.render_hz)?;
                Ok(())
            }
            // The thread died outside render_main's guard: its channels are gone with it.
            _ => self.respawn_after_hang(),
        }
    }

    fn respawn_after_hang(&mut self) -> Result<(), EngineError> {
        // Abandon the hung incarnation: if it ever wakes it sees its stop flag and exits.
        self.render.stop.store(true, Ordering::Release);
        let old = std::mem::replace(
            &mut self.render,
            RenderThread {
                stop: Arc::new(AtomicBool::new(true)),
                failed: Arc::new(AtomicBool::new(false)),
                handle: None,
            },
        );
        if old.handle.is_some() {
            self.abandoned.push(old);
        }

        // Fresh channels; the old Control ends are dropped (their buffers stay alive while
        // the abandoned thread holds the other ends).
        let (swap_tx, swap_rx) = rtrb::RingBuffer::<Box<ShowSwap>>::new(SWAP_RING);
        let (retired_tx, retired_rx) = rtrb::RingBuffer::<Retired>::new(RETIRED_RING);
        let (ev_tx, ev_rx) = rtrb::RingBuffer::<ControlEvent>::new(EVENT_RING);
        let (rt_ev_tx, rt_ev_rx) = rtrb::RingBuffer::<RtEvent>::new(RT_EVENT_RING);
        let (stats_tx, stats_rx) = rtrb::RingBuffer::<FrameStats>::new(STATS_RING);
        self.swaps = swap_tx;
        self.retired = retired_rx;
        self.events = ev_tx;
        self.rt_events = rt_ev_rx;
        self.stats = stats_rx;

        // A new frame bus; Output switches to it before the new Render publishes.
        let (arena, devices) = self
            .compiler
            .as_ref()
            .and_then(ShowCompiler::frame_bus_capacity)
            .unwrap_or(self.bus_capacity);
        let (bus_w, bus_r) = frame_bus(&FrameOut::empty(arena, devices));
        self.bus_capacity = (arena, devices);
        // New observation buffers too: the abandoned thread keeps writing the old ones.
        let preview = self.preview.as_mut().map(|p| p.replace(p.capacity));
        let (rb_in, rb_out) = readback_buffer_for(self.readback_slots, &self.readback_strips);
        self.readback_out = rb_out;
        self.out_cmds
            .push(OutputCmd::ReplaceBus(Box::new(bus_r)))
            .map_err(|_| EngineError::RingFull("output command"))?;

        // A fresh overlay ring: an overlay installed in the abandoned Render is gone with it.
        let (overlay_tx, overlay_rx) = rtrb::RingBuffer::new(OVERLAY_RING);
        self.overlays = overlay_tx;
        let pool = build_render_pool(self.threads)?;
        let io = RenderIo {
            swaps: swap_rx,
            retired: retired_tx,
            events: ev_rx,
            rt_events: rt_ev_tx,
            stats: stats_tx,
            frame_bus: bus_w,
            epoch_ack: Arc::clone(&self.epoch_ack),
            heartbeat: Arc::clone(&self.render_hb),
            rt_violations: Arc::clone(&self.render_violations),
            preview,
            readback: Some(rb_in),
            overlays: Some(overlay_rx),
            overrides: Some(Arc::clone(&self.overrides)),
            node_timing: Arc::clone(&self.node_timing),
        };
        let renderer = Renderer::new(
            RtState::new(self.bpm),
            io,
            Arc::clone(&self.clock),
            self.render_hz,
        );
        self.render = RenderThread::spawn(renderer, pool, self.render_hz)?;
        Ok(())
    }

    /// Compiles the current document from scratch for a fresh Render (new epoch, fresh node
    /// state), ships it and replays the live values. Returns the new epoch.
    fn republish_fresh(&mut self) -> Result<Epoch, EngineError> {
        let Some(compiler) = self.compiler.as_mut() else {
            // External compiler: the owner of the Compiler thread compiles from scratch and
            // calls `restore_live` after installing (01 §16.4).
            self.reset_pending = true;
            return Ok(self.acked_epoch());
        };
        compiler.reset();
        let swap = compiler.compile(&self.document, self.render_hz)?;
        let show = self.install(Box::new(swap))?;
        self.replay_live(&show);
        Ok(show.epoch)
    }

    /// Replays the recorded live values and play state into Render against the current show
    /// (after a reset compile was installed, 01 §16.4 "live values … restored").
    pub fn restore_live(&mut self) {
        if let Some(show) = self.show() {
            self.replay_live(&show);
        }
    }

    fn replay_live(&mut self, show: &Arc<CompiledShow>) {
        let restore = self.live.clone();
        for set in &restore.sets {
            match resolve_set(show, set) {
                Ok((slot, value)) => {
                    let ev = set_event(show, slot, value);
                    let _ = self.events.push(ev);
                }
                Err(e) => tracing::warn!(path = %set.path, error = %e, "live value not restored"),
            }
        }
        if restore.playing {
            let _ = self
                .events
                .push(ControlEvent::Transport(TransportEvent::simple(
                    TransportOpTag::Play,
                    SourceTag::Script,
                )));
        }
    }

    /// Runs the Control loop until the stop flag is set (or `duration` elapses, if given),
    /// polling every 10 ms. Returns early when the engine requests a restart.
    pub fn run_until_stopped(&mut self, duration: Option<Duration>) {
        self.run_until_stopped_with(duration, |_| {});
    }

    /// [`Engine::run_until_stopped`] with `tick` called after every poll (other Control-thread
    /// duties: API requests, lock heartbeats).
    pub fn run_until_stopped_with(
        &mut self,
        duration: Option<Duration>,
        mut tick: impl FnMut(&mut Self),
    ) {
        let started = self.clock.now();
        while !self.stop.load(Ordering::Acquire) {
            self.poll();
            tick(self);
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
    /// [`EngineError::RestartRequested`] if the engine asked for a process restart (safe mode
    /// or an unrecoverable thread), [`EngineError::RenderFailed`] if Render died and was not
    /// restarted, [`EngineError::ThreadPanicked`] if a thread could not be joined.
    pub fn shutdown(mut self) -> Result<RunReport, EngineError> {
        self.stop.store(true, Ordering::Release);
        let result = self.join_all();
        self.poll();
        // Everything retired by the threads is now dropped here; the graves go too.
        for g in std::mem::take(&mut self.graves) {
            self.bury(Tomb::Show(g.show));
        }
        let report = RunReport {
            totals: self.telemetry.totals(),
            output: self.counters.snapshot_full(),
            render_rt_violations: self.render_violations.load(Ordering::Relaxed),
            output_rt_violations: self.output_violations.load(Ordering::Relaxed),
            epoch: self.acked_epoch(),
            preview: self.preview_health(),
        };
        if let Some(req) = self.restart_request.take() {
            return Err(EngineError::RestartRequested(req));
        }
        result?;
        if self.render.failed() {
            return Err(EngineError::RenderFailed);
        }
        Ok(report)
    }

    fn join_all(&mut self) -> Result<(), EngineError> {
        let mut result = Ok(());
        self.render.stop.store(true, Ordering::Release);
        for old in &self.abandoned {
            old.stop.store(true, Ordering::Release);
        }
        if let Some(h) = self.render.handle.take() {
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
        if !self.supervisor.stop() && result.is_ok() {
            result = Err(EngineError::ThreadPanicked("supervisor"));
        }
        // Abandoned (hung) Render incarnations are not joined: their handles are dropped,
        // detaching them; they exit at their next stop-flag check, if ever.
        result
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.join_all();
    }
}

/// Human-readable name of node `node` of instance `instance`.
/// The state identity of node slot `node` of runtime `instance` (the `RtEvent::NodeFault`
/// indices: runtime index = instance index).
fn fault_state_key(
    show: &CompiledShow,
    instance: u32,
    node: u32,
) -> Option<(lux_graph::GraphInstanceId, lux_core::id::NodeId)> {
    let inst = show.instances.get(instance as usize)?;
    let program = show.graphs.get(inst.program as usize)?;
    Some((inst.id, program.nodes.get(node as usize)?.id))
}

fn describe_node(show: &CompiledShow, instance: u32, node: u32) -> String {
    show.graphs
        .get(instance as usize)
        .and_then(|g| g.nodes.get(node as usize))
        .map_or_else(
            || format!("instance {instance} node {node}"),
            |n| format!("{} ({})", n.id, n.ty.0),
        )
}
