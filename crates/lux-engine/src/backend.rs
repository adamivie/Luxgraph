//! The serving engine (M1a): everything `lux-engine run --serve/--port/--sidecar` wires
//! together on the Control thread (01 §6–§9, §16, §18; 06 §18–§19).
//!
//! * **Control** owns the document, the undo log and command application
//!   ([`ControlService`] over a [`CommandProcessor`]); [`EngineHost`] is its bridge to the
//!   rest of the engine.
//! * **Compiler** thread ([`CompilerThread`]) fed by the latest-wins [`CompileScheduler`];
//!   value-only edits bypass it as `SetDocValue` slot writes (01 §7.3).
//! * **Graveyard** thread: retired epochs, output packages and released shows are dropped
//!   there, never on Render / Output.
//! * **API** thread (tokio runtime inside [`lux_api::server::ApiServer`]), reached over C5 /
//!   outbound; **Preview** thread encodes `pixels` streams from the C9 preview bus.
//! * **Persistence** worker: the project lock (taken at open; a fresh lock held by another
//!   engine fails the boot with exit code 4 unless `--force-unlock`), saves, the autosave
//!   snapshot (at open and every [`AUTOSAVE_INTERVAL`] while changed) and the journal (every
//!   applied batch). A boot finding an unclean autosave recovers it automatically (headless
//!   policy, 06 §19.4); the clean marker is written on clean shutdown only.
//! * **Supervisor** / watchdog and Render / Output as in [`crate::engine`].
//!
//! The Control-side state lives in [`Core`] behind a mutex that only the Control thread
//! takes (the [`ControlService`] owns the host by value, the [`Backend`] needs it again at
//! shutdown); it is never contended.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use lux_api::control::{ControlResponse, ProjectRequest};
use lux_api::proto::{
    EngineStatus, KernelInfo, PixelGeometryParams, SlotInfo, StageLayout, TelemetryInstance,
    TelemetryLayout,
};
use lux_api::{LuxError, Outbound, ShowInfo};
use lux_commands::{
    BatchOutcome, ClientId, CommandEnvelope, CommandProcessor, GroupRef, LiveOp, Origin,
    ProcessorConfig, TransportOp, UndoPolicy,
};
use lux_core::rt::{ControlEvent, SlotId, SourceTag, TransportEvent, TransportOpTag};
use lux_core::{Clock, Diagnostic, DocRev, IdGen, SystemClock};
use lux_graph::NodeRegistry;
use lux_model::{Document, ParamPath, ParamValueKind};
use lux_persist::journal::{JournalLine, JournalUndoTag};
use lux_persist::{
    LoadError, LoadedProject, MigrationRegistry, OpenOpts, PersistEvent, PersistJob, PersistWorker,
    ProjectDigest, ProjectLocation, ProjectStore, RecoveryCandidate, RecoveryChoice, RecoveryPlan,
    SaveError, SaveReport, StoreConfig,
};
use serde_json::{Value, json};

use crate::compiler::{
    CompileConfig, CompileOutcome, CompileReason, CompileScheduler, CompilerThread, Graveyard, Tomb,
};
use crate::devices::DeviceMonitor;
use crate::engine::{
    Engine, EngineError, EngineOptions, RunReport, log_diagnostics, prepare_document,
};
use crate::node_tap::{NodeTapRequest, ParsedTap, TAP_DEBOUNCE};
use crate::params::resolve_value;
use crate::patch_service::PatchService;
use crate::preview_bus::{PreviewTaps, PreviewThread};
use crate::readback::ReadbackPublisher;
use crate::recent::RecentProjects;
use crate::serve::{ServeOptions, Served};
use crate::service::{
    ControlHost, ControlService, EngineLink, ProjectDone, ProjectStart, RegistryCatalog,
};
use crate::show::{CompiledShow, ShowSwap};

/// Autosave snapshot period while the document changes (06 §19.2).
pub const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);
/// How long boot waits for the persistence worker to open / recover the project.
const BOOT_PERSIST_TIMEOUT: Duration = Duration::from_secs(120);
/// How long boot waits for Render to acknowledge the first epoch before warning.
const FIRST_EPOCH_TIMEOUT: Duration = Duration::from_secs(5);
/// Persistence job queue bound.
const PERSIST_QUEUE: usize = 64;
/// Control-service poll period (upper bound on C5 latency when idle).
const SERVICE_POLL: Duration = Duration::from_millis(5);
/// Correlation id of the boot open / recovery.
const BOOT_REQ: u64 = 0;

/// Options of the serving engine.
#[derive(Clone, Debug)]
pub struct BackendOptions {
    /// Engine options (`project` is the project path; `preview` is forced on).
    pub engine: EngineOptions,
    /// API server options.
    pub serve: ServeOptions,
    /// Take over a fresh project lock held by another engine (`--force-unlock`).
    pub force_unlock: bool,
    /// Persistence configuration (data / cache dirs, autosave retention, journal fsync).
    pub store: StoreConfig,
    /// Autosave snapshot period.
    pub autosave_interval: Duration,
    /// Compile scheduling.
    pub compile: CompileConfig,
    /// Recent-projects file updated on open / new / save-as (`project.list_recent`); `None`
    /// keeps the list in memory only (tests).
    pub recent: Option<PathBuf>,
    /// Shader guard file (M1c-B1 §7.2, `shader_guard.json` in the watchdog state dir); `None`
    /// keeps the guard in memory only (tests).
    pub shader_guard: Option<PathBuf>,
}

impl BackendOptions {
    /// Defaults for serving `engine.project` with `serve`.
    #[must_use]
    pub fn new(engine: EngineOptions, serve: ServeOptions) -> Self {
        Self {
            engine,
            serve,
            force_unlock: false,
            store: StoreConfig::default(),
            autosave_interval: AUTOSAVE_INTERVAL,
            compile: CompileConfig::default(),
            recent: None,
            shader_guard: None,
        }
    }
}

/// What a deferred persistence request is for.
#[derive(Debug)]
enum PendingOp {
    Save,
    SaveAs,
    Open,
    Close,
    Recover,
}

/// Control-thread state shared by [`EngineHost`] and [`Backend`].
struct Core {
    engine: Engine,
    compiler: CompilerThread,
    scheduler: CompileScheduler,
    /// Reason of the in-flight compile job.
    in_flight: Option<CompileReason>,
    /// Node states the next compile job rebuilds fresh (02 §8.6).
    pending_fresh: Vec<(lux_graph::GraphInstanceId, lux_core::id::NodeId)>,
    /// A GPU device re-created after a loss, for the compiler's next job (01 §8.4).
    pending_gpu: Option<Arc<lux_render::gpu::GpuContext>>,
    /// A compiled epoch waiting for ring room: `(swap, compiled rev, reason)`.
    pending_install: Option<(Box<ShowSwap>, DocRev, CompileReason)>,
    /// Rev the installed show was compiled from.
    installed_rev: DocRev,
    /// Value-only edits since the installed compile: re-sent to each new epoch compiled
    /// from an older rev.
    values_since_compile: Vec<(DocRev, ParamPath, Value)>,
    graveyard: Graveyard,
    persist: PersistWorker,
    store: Arc<ProjectStore>,
    link: Arc<EngineLink>,
    outbound: tokio::sync::mpsc::Sender<Outbound>,
    readback: ReadbackPublisher,
    /// The latest document (O(1) clone of the processor's).
    doc: Document,
    location: Option<ProjectLocation>,
    digest: ProjectDigest,
    autosave_dir: Option<PathBuf>,
    read_only: bool,
    recovery: Option<RecoveryCandidate>,
    journal: Vec<JournalLine>,
    last_snapshot_rev: Option<DocRev>,
    next_snapshot_at: Instant,
    autosave_interval: Duration,
    next_req: u64,
    pending: HashMap<u64, PendingOp>,
    compiling: bool,
    /// `devices` topic source.
    devices: DeviceMonitor,
    /// Recent projects (`project.list_recent`).
    recent: Recent,
    /// Device-loss suspects of shader nodes (M1c-B1 §7.2).
    shader_guard: crate::shader_guard::ShaderGuard,
    /// Open `node_tap` previews, attached to every compile job (01-10).
    node_taps: Arc<[NodeTapRequest]>,
    /// Last tap change not compiled yet (debounced by [`TAP_DEBOUNCE`]).
    taps_changed_at: Option<Instant>,
    /// Node registry (`node_tap` port validation).
    registry: Arc<NodeRegistry>,
    /// Patch mode: address maps, guardrail fixes, test-pattern / identify overlays (M1e).
    patch: PatchService,
    /// Sustained power limiting per PSU (`HealthIssue::PowerLimiting`, 04 §6.5).
    power_health: crate::power_health::PowerHealth,
}

/// Recently used projects: the file of [`BackendOptions::recent`], else this run only.
#[derive(Debug)]
enum Recent {
    File(RecentProjects),
    Memory(Vec<lux_api::proto::RecentProject>),
}

impl Recent {
    fn touch(&mut self, path: &std::path::Path, name: &str) {
        match self {
            Self::File(f) => f.touch(path, name),
            Self::Memory(items) => {
                let text = path.display().to_string();
                items.retain(|r| r.path != text);
                items.insert(
                    0,
                    lux_api::proto::RecentProject {
                        path: text,
                        name: name.to_owned(),
                        opened_ms: crate::watchdog::unix_ms_now(),
                    },
                );
                items.truncate(crate::recent::MAX_RECENT);
            }
        }
    }

    fn list(&self) -> lux_api::proto::ProjectListRecentResult {
        match self {
            Self::File(f) => f.list(),
            Self::Memory(items) => lux_api::proto::ProjectListRecentResult {
                items: items.clone(),
            },
        }
    }
}

impl Core {
    fn send(&self, msg: Outbound) {
        // Full: the API is lagging and resynchronizes from `doc.reset`; closed: shutting down.
        let _ = self.outbound.try_send(msg);
    }

    fn req(&mut self, op: PendingOp) -> u64 {
        self.next_req += 1;
        self.pending.insert(self.next_req, op);
        self.next_req
    }

    fn submit(&self, job: PersistJob) -> Result<(), LuxError> {
        // A resource refusal names the resource (A2 deviation 11).
        self.persist
            .submit(job)
            .map_err(|_| LuxError::busy_because(100, "the save queue is full"))
    }

    /// Sends queued journal lines; `false` if the worker queue is full (kept for later).
    fn flush_journal(&mut self) -> bool {
        if self.journal.is_empty() {
            return true;
        }
        let lines = std::mem::take(&mut self.journal);
        match self.persist.submit(PersistJob::Journal(lines)) {
            Ok(()) => true,
            Err(job) => {
                if let PersistJob::Journal(lines) = *job {
                    self.journal = lines;
                }
                false
            }
        }
    }

    /// Journal first (lines up to the snapshot rev belong to the previous journal), then the
    /// snapshot that starts the next one.
    fn snapshot(&mut self) {
        let Some(dir) = self.autosave_dir.clone() else {
            return;
        };
        if !self.flush_journal() {
            return;
        }
        let rev = self.doc.rev;
        if self
            .persist
            .submit(PersistJob::Snapshot {
                doc: Box::new(self.doc.clone()),
                dir,
            })
            .is_ok()
        {
            self.last_snapshot_rev = Some(rev);
        }
    }

    fn show_info(&self, show: &CompiledShow, rev: DocRev) -> Arc<ShowInfo> {
        Arc::new(show_info_for(show, rev, Some(&self.doc)))
    }

    /// One Control iteration of engine-side work.
    fn tick(&mut self, now: Instant) {
        self.engine.poll();
        if self.engine.take_reset_request() {
            self.scheduler.request(CompileReason::Reset, now);
        }
        if self.engine.take_device_lost() {
            // Shaders armed on the lost device become suspect (M1c-B1 §7.2) before the CPU
            // recompile; a later GPU build leaves them out (W0704).
            self.shader_guard.on_device_lost();
            // The compiler sees the lost device and targets the CPU (01 §8.4).
            self.scheduler.request(CompileReason::Full, now);
        }
        if let Some(ctx) = self.engine.take_gpu_recovered() {
            // A device re-created after the loss (01 §8.4, E9): the next job switches the
            // compiler to it and rebuilds the show for the GPU (suspect shaders stay out).
            self.pending_gpu = Some(ctx);
            self.scheduler.request(CompileReason::Full, now);
        }
        let gpu_live = self
            .engine
            .show()
            .is_some_and(|s| s.backend == lux_graph::caps::BackendKind::Gpu);
        self.shader_guard.tick(gpu_live, now);
        // Fresh-state panic recovery (02 §8.6): recompile with the panicked nodes' state
        // rebuilt.
        let fresh = self.engine.take_fresh_requests();
        if !fresh.is_empty() {
            self.pending_fresh.extend(fresh);
            self.scheduler.request(CompileReason::Full, now);
        }
        while let Ok(outcome) = self.compiler.outcomes().try_recv() {
            self.on_compiled(outcome);
        }
        self.install_pending();
        if let Some(at) = self.taps_changed_at
            && now.saturating_duration_since(at) >= TAP_DEBOUNCE
        {
            // Only the instances whose tap set changed miss the per-graph cache (02 §6.15).
            self.taps_changed_at = None;
            self.scheduler.request(CompileReason::Edit, now);
        }
        self.compiling = self.scheduler.tick(now);
        if let Some(mut job) = self.scheduler.poll(&self.doc, self.engine.render_hz(), now) {
            job.fresh = std::mem::take(&mut self.pending_fresh);
            job.taps = Some(Arc::clone(&self.node_taps));
            job.gpu = self.pending_gpu.take();
            let reason = job.reason;
            let id = job.id;
            let rev = job.rev;
            match self.compiler.jobs().try_send(job) {
                Ok(()) => self.in_flight = Some(reason),
                Err(e) => {
                    tracing::error!(error = %e, "compiler thread unavailable");
                    // Keep the re-created device for the next job.
                    let job = e.into_inner();
                    if job.gpu.is_some() {
                        self.pending_gpu = job.gpu;
                    }
                    let failed = CompileOutcome {
                        id,
                        rev,
                        result: Err(crate::compile::CompileError::Cancelled),
                        duration: Duration::ZERO,
                        cancelled: true,
                    };
                    self.scheduler.on_outcome(&failed);
                }
            }
        }
        self.patch.tick(&mut self.engine, now);
        if self.readback.due(now)
            && let Some(rb) = self.engine.latest_readback()
            && self.readback.offer(rb, now)
            && let Some(snap) = self.readback.latest()
        {
            let power = snap.meters.as_ref().map_or(&[][..], |m| m.power.as_slice());
            self.power_health
                .observe(power, now, crate::watchdog::unix_ms_now());
            self.link.publish_readback(snap);
        }
        let (plan, health) = self.engine.output_health().clone();
        let armed = self.engine.overrides().armed();
        if let Some(msg) = self.devices.poll(&plan, &health, armed, now) {
            self.send(Outbound::Devices(Arc::new(msg)));
        }
        self.flush_journal();
        if now >= self.next_snapshot_at {
            self.next_snapshot_at = now + self.autosave_interval;
            if self.last_snapshot_rev != Some(self.doc.rev) {
                self.snapshot();
            }
        }
    }

    fn on_compiled(&mut self, outcome: CompileOutcome) {
        let reason = self.in_flight.take().unwrap_or(CompileReason::Edit);
        let install = self.scheduler.on_outcome(&outcome);
        let rev = outcome.rev;
        match outcome.result {
            Ok(swap) if install => self.pending_install = Some((swap, rev, reason)),
            Ok(swap) => self.graveyard.bury(Tomb::Swap(swap)),
            Err(e) => {
                let diagnostics: Arc<[Diagnostic]> = Arc::from(vec![Diagnostic::error(
                    "compile.failed",
                    format!("compile failed: {e}"),
                )]);
                self.send(Outbound::Diag {
                    epoch: self.engine.acked_epoch(),
                    rev,
                    diagnostics,
                });
            }
        }
    }

    fn install_pending(&mut self) {
        let Some((swap, rev, reason)) = self.pending_install.take() else {
            return;
        };
        // Arm the epoch's GPU shaders (persisted) before it can run (M1c-B1 §7.2).
        self.shader_guard.arm(
            crate::shader_guard::gpu_shader_hashes(&swap.show),
            Instant::now(),
        );
        match self.engine.try_install(swap) {
            Ok(show) => {
                self.installed_rev = rev;
                let info = self.show_info(&show, rev);
                self.link.publish_show(Arc::clone(&info));
                self.send(Outbound::ShowInstalled(info));
                self.send(Outbound::Diag {
                    epoch: show.epoch,
                    rev,
                    diagnostics: Arc::clone(&show.diagnostics),
                });
                // Value edits newer than the compiled document go to the new epoch.
                self.values_since_compile.retain(|(r, _, _)| *r > rev);
                let values = std::mem::take(&mut self.values_since_compile);
                for (_, path, value) in &values {
                    self.send_doc_value(&show, path, value);
                }
                self.values_since_compile = values;
                if reason == CompileReason::Reset {
                    self.engine.restore_live();
                }
                self.patch.on_install(&mut self.engine, &show);
            }
            Err(swap) => self.pending_install = Some((swap, rev, reason)),
        }
    }

    fn send_doc_value(&mut self, show: &CompiledShow, path: &ParamPath, value: &Value) {
        // Unknown paths are structural parts of a pending compile; it bakes their values.
        if let Ok((slot, v)) = resolve_value(show, path, value)
            && let Err(e) = self.engine.send(ControlEvent::SetDocValue {
                slot,
                value: v,
                epoch: show.epoch,
            })
        {
            tracing::warn!(path = %path, error = %e, "document value not sent");
        }
        // `node_tap` preview instances (01-10) follow value-only edits of their graph's
        // params: `{instance prefix}/graph/nodes/{n}/params/{k}` → the preview's own path
        // (node ids are unique, so other graphs' previews do not resolve it).
        let Some(rest) = path
            .as_str()
            .find("/graph/nodes/")
            .map(|i| &path.as_str()[i + "/graph/".len()..])
        else {
            return;
        };
        for inst in show.instances.iter() {
            let Some(mirror) = crate::node_tap::preview_param_path(inst.owner, rest)
                .and_then(|p| ParamPath::new(&p).ok())
            else {
                continue;
            };
            if let Ok((slot, v)) = resolve_value(show, &mirror, value)
                && let Err(e) = self.engine.send(ControlEvent::SetDocValue {
                    slot,
                    value: v,
                    epoch: show.epoch,
                })
            {
                tracing::warn!(path = %mirror, error = %e, "preview value not sent");
            }
        }
    }

    /// The open `node_tap` set changed: compiled after [`TAP_DEBOUNCE`] of quiet.
    fn set_node_taps(&mut self, taps: Arc<[NodeTapRequest]>, now: Instant) {
        if *taps != *self.node_taps {
            self.node_taps = taps;
            self.taps_changed_at = Some(now);
        }
    }

    fn on_batch(&mut self, outcome: &BatchOutcome, doc: &Document) {
        let bpm = doc.project.settings.bpm;
        if bpm != self.doc.project.settings.bpm && bpm.is_finite() {
            // The document tempo drives the transport (set_bpm, tap tempo, undo, cmd.apply).
            let ev = ControlEvent::Transport(TransportEvent {
                op: TransportOpTag::SetBpm,
                value: bpm,
                arg: 0,
                source: SourceTag::Ui,
            });
            if self.engine.send(ev).is_err() {
                tracing::warn!(bpm, "transport tempo not sent: the control ring is full");
            }
        }
        self.doc = doc.clone();
        let now = Instant::now();
        if outcome.deduped {
            return;
        }
        let gesture = outcome
            .journal
            .as_ref()
            .is_some_and(|j| matches!(j.group, Some(GroupRef::Gesture(_))));
        self.scheduler.note_dirty(&outcome.dirty, gesture, now);
        if !outcome.dirty.value_updates.is_empty() {
            let rev = outcome.result.rev;
            if let Some(show) = self.engine.show() {
                for (path, value) in &outcome.dirty.value_updates {
                    self.send_doc_value(&show, path, value);
                }
            }
            for (path, value) in &outcome.dirty.value_updates {
                self.values_since_compile
                    .push((rev, path.clone(), value.clone()));
            }
        }
        if let (Some(env), Some(patch)) = (&outcome.journal, &outcome.patch)
            && self.autosave_dir.is_some()
        {
            self.journal
                .push(journal_line(env, patch, outcome.result.rev));
        }
    }

    fn live(&mut self, origin: &Origin, op: &LiveOp) -> Result<(), LuxError> {
        let show = self
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        let source = origin.kind.default_source();
        let epoch = show.epoch;
        let slot_of = |path: &ParamPath| -> Result<SlotId, LuxError> {
            show.params.slot(path).ok_or_else(|| LuxError::NotFound {
                what: "live parameter".to_owned(),
                id: path.as_str().to_owned(),
            })
        };
        let events: Vec<ControlEvent> = match op {
            LiveOp::SetLive {
                path,
                value,
                smoothing_ms,
            } => {
                let (slot, v) = resolve_value(&show, path, value).map_err(|e| match e {
                    crate::params::SetError::Unknown => LuxError::NotFound {
                        what: "live parameter".to_owned(),
                        id: path.as_str().to_owned(),
                    },
                    other => LuxError::invalid_params(other),
                })?;
                self.engine.record_live(path.as_str(), value);
                vec![ControlEvent::SetSlot {
                    slot,
                    value: v,
                    smoothing_ms: smoothing_ms.unwrap_or(0.0).max(0.0),
                    source,
                    epoch,
                }]
            }
            LiveOp::SetLiveNormalized { path, norm } => vec![ControlEvent::SetSlotNorm {
                slot: slot_of(path)?,
                norm: norm.clamp(0.0, 1.0),
                source,
                epoch,
            }],
            LiveOp::ReleaseLive { path } => {
                let slot = slot_of(path)?;
                self.engine.forget_live(|p| p == path.as_str());
                vec![ControlEvent::ReleaseSlot { slot, epoch }]
            }
            LiveOp::ReleaseAllLive { scope: None } => {
                self.engine.forget_live(|_| true);
                vec![ControlEvent::ReleaseAll]
            }
            LiveOp::ReleaseAllLive { scope: Some(scope) } => {
                let prefix = scope.to_string();
                self.engine.forget_live(|p| p.starts_with(&prefix));
                (0..show.params.len())
                    .filter_map(|i| {
                        let slot = SlotId(u32::try_from(i).ok()?);
                        let path = show.params.path(slot)?;
                        path.as_str()
                            .starts_with(&prefix)
                            .then_some(ControlEvent::ReleaseSlot { slot, epoch })
                    })
                    .collect()
            }
            LiveOp::Trigger { path } => vec![ControlEvent::Trigger {
                slot: slot_of(path)?,
                epoch,
            }],
            LiveOp::Transport(t) => vec![ControlEvent::Transport(transport_event(t, source)?)],
            LiveOp::Panic => vec![ControlEvent::Panic],
            _ => {
                return Err(LuxError::MethodNotFound {
                    method: "live op (not available in this engine build)".to_owned(),
                });
            }
        };
        for ev in events {
            self.engine.send(ev).map_err(|_| LuxError::busy(20))?;
        }
        Ok(())
    }

    fn status(&self, mut base: EngineStatus) -> EngineStatus {
        base.project = self
            .location
            .as_ref()
            .map(|l| l.user_path().display().to_string());
        base.safe_mode = self.engine.safe_mode().cloned();
        base.compiling = self.compiling;
        base.render_hz = self.engine.render_hz();
        base.epoch = self.engine.acked_epoch();
        base.backend = Some(render_backend_info(
            self.engine.backend(),
            self.engine.show().as_deref(),
        ));
        base.overlays = self.patch.active();
        // A frozen node preview is never silent (01-10).
        base.node_tap_stalls = self.engine.preview_health().stalls().cloned().collect();
        base.health_issues = self.power_health.issues();
        base
    }

    fn project_start(
        &mut self,
        req: ProjectRequest,
        processor: &mut CommandProcessor,
    ) -> Result<ProjectStart, LuxError> {
        let doc = Box::new(processor.doc().clone());
        match req {
            ProjectRequest::Save { opts } => {
                let target = self.location.clone().ok_or_else(|| {
                    LuxError::invalid_params("no project location; use project.save_as")
                })?;
                if self.read_only {
                    return Err(save_error(SaveError::ReadOnly));
                }
                let req = self.req(PendingOp::Save);
                self.submit(PersistJob::Save {
                    doc,
                    target,
                    last: self.digest.clone(),
                    opts,
                    req,
                })?;
                Ok(ProjectStart::Pending(req))
            }
            ProjectRequest::SaveAs { path, opts } => {
                let req = self.req(PendingOp::SaveAs);
                self.submit(PersistJob::SaveAs {
                    doc,
                    from: self.location.clone(),
                    path,
                    opts,
                    req,
                })?;
                Ok(ProjectStart::Pending(req))
            }
            ProjectRequest::Open { path, opts } => {
                self.flush_journal();
                let req = self.req(PendingOp::Open);
                self.submit(PersistJob::Open { path, opts, req })?;
                Ok(ProjectStart::Pending(req))
            }
            ProjectRequest::New { path, name } => {
                self.flush_journal();
                let req = self.req(PendingOp::Open);
                self.submit(PersistJob::Create { path, name, req })?;
                Ok(ProjectStart::Pending(req))
            }
            ProjectRequest::Close => {
                self.flush_journal();
                let req = self.req(PendingOp::Close);
                self.submit(PersistJob::Close { req })?;
                Ok(ProjectStart::Pending(req))
            }
            ProjectRequest::Recover { choice } => {
                let candidate = self.recovery.clone().ok_or_else(|| LuxError::NotFound {
                    what: "recovery candidate".to_owned(),
                    id: "autosave".to_owned(),
                })?;
                match choice {
                    RecoveryChoice::OpenSaved => {
                        self.recovery = None;
                        Ok(ProjectStart::Done(Box::new(ProjectDone {
                            response: ControlResponse::Empty,
                            doc_replaced: false,
                            saved: None,
                        })))
                    }
                    _ => {
                        let req = self.req(PendingOp::Recover);
                        self.submit(PersistJob::LoadRecovery {
                            candidate: Box::new(candidate),
                            req,
                        })?;
                        Ok(ProjectStart::Pending(req))
                    }
                }
            }
            ProjectRequest::ListRecent => Ok(ProjectStart::Done(Box::new(ProjectDone {
                response: ControlResponse::Json(
                    serde_json::to_value(self.recent.list()).unwrap_or_default(),
                ),
                doc_replaced: false,
                saved: None,
            }))),
            _ => Err(LuxError::MethodNotFound {
                method: "project op (not available in this engine build)".to_owned(),
            }),
        }
    }

    fn project_poll(
        &mut self,
        processor: &mut CommandProcessor,
    ) -> Vec<(u64, Result<ProjectDone, LuxError>)> {
        let mut done = Vec::new();
        while let Ok(ev) = self.persist.events().try_recv() {
            match ev {
                PersistEvent::Saved { req, result } => {
                    let r = result.map_err(save_error).map(|report| {
                        self.digest = report.digest.clone();
                        saved(report)
                    });
                    self.finish(req, r, &mut done);
                }
                PersistEvent::SavedAs { req, result } => {
                    let r = result.map_err(save_error).map(|(report, loc)| {
                        self.digest = report.digest.clone();
                        self.autosave_dir = Some(loc.autosave_dir());
                        self.recent.touch(loc.user_path(), &self.doc.project.name);
                        self.location = Some(loc);
                        self.read_only = false;
                        self.snapshot();
                        saved(report)
                    });
                    self.finish(req, r, &mut done);
                }
                PersistEvent::Opened { req, result } => {
                    let r = result.map_err(load_error).map(|loaded| {
                        let response = self.adopt(*loaded, processor);
                        ProjectDone {
                            response,
                            doc_replaced: true,
                            saved: None,
                        }
                    });
                    self.finish(req, r, &mut done);
                }
                PersistEvent::RecoveryLoaded { req, result } => {
                    let r = result.map_err(load_error).map(|plan| {
                        let report = replay(&plan, processor);
                        self.recovery = None;
                        self.switch_document(processor.doc().clone());
                        ProjectDone {
                            response: ControlResponse::Json(json!({
                                "applied": report.0,
                                "diagnostics": report.1,
                            })),
                            doc_replaced: true,
                            saved: None,
                        }
                    });
                    self.finish(req, r, &mut done);
                }
                PersistEvent::Closed { req } => {
                    self.location = None;
                    self.autosave_dir = None;
                    self.journal.clear();
                    self.finish(
                        req,
                        Ok(ProjectDone {
                            response: ControlResponse::Empty,
                            doc_replaced: false,
                            saved: None,
                        }),
                        &mut done,
                    );
                }
                PersistEvent::Snapshotted { rev, dir } => {
                    tracing::debug!(rev = rev.0, dir = %dir.display(), "autosave snapshot written");
                }
                PersistEvent::Warning(d) => log_diagnostics([&d]),
                other => tracing::debug!(event = ?other, "persistence event"),
            }
        }
        done
    }

    fn finish(
        &mut self,
        req: u64,
        r: Result<ProjectDone, LuxError>,
        done: &mut Vec<(u64, Result<ProjectDone, LuxError>)>,
    ) {
        if self.pending.remove(&req).is_some() {
            done.push((req, r));
        }
    }

    /// Takes over a freshly opened / created project: replaces the document, recompiles,
    /// restarts autosave. Returns the `project.open` reply.
    fn adopt(
        &mut self,
        loaded: LoadedProject,
        processor: &mut CommandProcessor,
    ) -> ControlResponse {
        let response = ControlResponse::Json(json!({
            "path": loaded.location.user_path().display().to_string(),
            "name": loaded.doc.project.name,
            "read_only": loaded.read_only,
            "recovery_available": loaded.recovery.is_some(),
            "diagnostics": loaded.report.diagnostics,
        }));
        log_diagnostics(loaded.report.diagnostics.iter());
        self.recent
            .touch(loaded.location.user_path(), &loaded.doc.project.name);
        processor.replace_document(loaded.doc.clone());
        self.location = Some(loaded.location);
        self.digest = loaded.digest;
        self.autosave_dir = Some(loaded.autosave_dir);
        self.read_only = loaded.read_only;
        self.recovery = loaded.recovery;
        self.switch_document(loaded.doc);
        response
    }

    fn switch_document(&mut self, doc: Document) {
        self.doc = doc;
        self.journal.clear();
        self.values_since_compile.clear();
        self.engine.forget_live(|_| true);
        self.scheduler
            .request(CompileReason::ProjectSwitch, Instant::now());
        self.snapshot();
    }
}

/// `project.saved` reply for a finished save.
fn saved(report: SaveReport) -> ProjectDone {
    ProjectDone {
        response: ControlResponse::Saved(report.clone()),
        doc_replaced: false,
        saved: Some(report),
    }
}

fn save_error(e: SaveError) -> LuxError {
    match e {
        SaveError::Superseded => {
            LuxError::busy_because(0, "a newer save of the project replaced this one")
        }
        SaveError::ReadOnly => LuxError::Forbidden {
            permission: "project.save (the project is read-only or locked by another engine)"
                .to_owned(),
        },
        other => LuxError::internal(format!("save failed: {other}")),
    }
}

fn load_error(e: LoadError) -> LuxError {
    LuxError::LoadFailed {
        message: e.to_string(),
        diagnostics: Vec::new(),
    }
}

/// The journal line of an applied batch (06 §19.2).
fn journal_line(env: &CommandEnvelope, patch: &lux_commands::DocPatch, rev: DocRev) -> JournalLine {
    JournalLine {
        rev,
        at: lux_api::discovery::rfc3339_utc(SystemTime::now()),
        origin: Origin {
            client: patch.origin.client,
            kind: patch.origin.kind,
            user: None,
            session: None,
        },
        undo: match env.undo {
            UndoPolicy::Skip => JournalUndoTag::Skip,
            _ => JournalUndoTag::Record,
        },
        label: env.label.clone(),
        commands: env.commands.clone(),
        crc: String::new(),
    }
}

/// Replays a recovery plan into `processor` (snapshot, then each journal line as one
/// system batch with the line's undo policy). Returns `(lines applied, diagnostics)`.
fn replay(plan: &RecoveryPlan, processor: &mut CommandProcessor) -> (u32, Vec<Diagnostic>) {
    processor.replace_document(plan.snapshot.clone());
    let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
    let origin = Origin::system();
    let report = plan.replay(|line| {
        let env = CommandEnvelope {
            client: ClientId::SYSTEM,
            seq: 0,
            commands: line.commands.clone(),
            label: line.label.clone(),
            undo: match line.undo {
                JournalUndoTag::Skip | JournalUndoTag::Undo | JournalUndoTag::Redo => {
                    UndoPolicy::Skip
                }
                JournalUndoTag::Record => UndoPolicy::Record,
            },
            group: None,
            base_rev: None,
            dry_run: false,
            force: false,
        };
        processor
            .apply(env, &origin, &catalog, false, Instant::now())
            .map(|_| ())
            .map_err(|e| e.to_string())
    });
    log_diagnostics(report.diagnostics.iter());
    tracing::info!(
        lines = report.applied,
        rev = processor.doc().rev.0,
        "recovered unsaved edits from the autosave journal"
    );
    (report.applied, report.diagnostics)
}

fn transport_event(t: &TransportOp, source: SourceTag) -> Result<TransportEvent, LuxError> {
    let ev = |op, value: f64, arg: u32| TransportEvent {
        op,
        value,
        arg,
        source,
    };
    Ok(match t {
        TransportOp::Play { from_secs } => match from_secs {
            Some(s) => ev(TransportOpTag::Play, *s, 1),
            None => ev(TransportOpTag::Play, 0.0, 0),
        },
        TransportOp::Stop => ev(TransportOpTag::Stop, 0.0, 0),
        TransportOp::Continue => ev(TransportOpTag::Continue, 0.0, 0),
        TransportOp::Locate { secs } => ev(TransportOpTag::Locate, *secs, 0),
        TransportOp::SetBpm { bpm } => ev(TransportOpTag::SetBpm, *bpm, 0),
        TransportOp::TapTempo => ev(TransportOpTag::TapTempo, 0.0, 0),
        TransportOp::Nudge { amount } => ev(TransportOpTag::Nudge, *amount, 0),
        TransportOp::SetLoop { on } => ev(TransportOpTag::SetLoop, 0.0, u32::from(*on)),
        _ => {
            return Err(LuxError::MethodNotFound {
                method: "transport op (not available in this engine build)".to_owned(),
            });
        }
    })
}

/// Components of a slot of `kind` (the `values` stream width).
const fn slot_len(kind: ParamValueKind) -> u8 {
    match kind {
        ParamValueKind::Color | ParamValueKind::Vec4 => 4,
        ParamValueKind::Vec3 => 3,
        ParamValueKind::Vec2 => 2,
        _ => 1,
    }
}

/// The `engine.status` backend report: the installed epoch's backend, the adapter when it is
/// the GPU, or why it is the CPU (no or lost adapter, or this epoch's GPU build warning).
#[must_use]
pub fn render_backend_info(
    state: &crate::gpu_backend::BackendState,
    show: Option<&CompiledShow>,
) -> lux_api::proto::RenderBackendInfo {
    use crate::gpu_backend::BackendState;
    use lux_api::proto::{RenderBackendInfo, RenderBackendKind};
    match (state, show.map(|s| s.backend)) {
        (BackendState::Gpu(ctx), Some(lux_graph::caps::BackendKind::Gpu)) => RenderBackendInfo {
            kind: RenderBackendKind::Gpu,
            adapter: Some(ctx.describe()),
            reason: None,
        },
        (BackendState::Cpu { reason }, _) => RenderBackendInfo {
            kind: RenderBackendKind::Cpu,
            adapter: None,
            reason: Some(reason.clone()),
        },
        (BackendState::Gpu(ctx), _) => RenderBackendInfo {
            kind: RenderBackendKind::Cpu,
            adapter: Some(ctx.describe()),
            reason: show.and_then(|s| {
                s.diagnostics
                    .iter()
                    .find(|d| d.code == crate::gpu_show::codes::GPU_BUILD)
                    .map(|d| d.message.to_string())
            }),
        },
    }
}

/// API facts of an installed show (`ctl.slots`, `stage.layout`, `telemetry.layout`), without
/// the telemetry `origins` (see [`show_info_for`]).
#[must_use]
pub fn show_info(show: &CompiledShow, rev: DocRev) -> ShowInfo {
    show_info_for(show, rev, None)
}

/// [`show_info`] with each telemetry instance's `origins` resolved against `doc` (the document
/// the show was compiled from): the inline host chain of every node of a subgraph and the edge
/// of every hidden converter node (M1c-C1 X1/X5). Instances whose nodes are all document
/// nodes of their graph keep `origins` empty.
#[must_use]
pub fn show_info_for(show: &CompiledShow, rev: DocRev, doc: Option<&Document>) -> ShowInfo {
    let mut tables: HashMap<lux_core::id::GraphId, crate::origins::Origins> = HashMap::new();
    let slots = (0..show.params.len())
        .filter_map(|i| {
            let slot = SlotId(u32::try_from(i).ok()?);
            let path = show.params.path(slot)?;
            let meta = show.params.meta(slot)?;
            Some(SlotInfo {
                slot: slot.0,
                path: path.as_str().to_owned(),
                len: slot_len(meta.kind),
            })
        })
        .collect();
    let table = show.stage.table();
    // LXB1 / layout epochs carry the low 32 bits.
    #[allow(clippy::cast_possible_truncation)]
    let epoch32 = show.epoch.0 as u32;
    let instances =
        show.instances
            .iter()
            .enumerate()
            .filter_map(|(idx, inst)| {
                let program = show.graphs.get(inst.program as usize)?;
                Some(TelemetryInstance {
                    idx: u32::try_from(idx).ok()?,
                    owner: serde_json::to_value(inst.owner).unwrap_or(Value::Null),
                    graph: program.graph.to_string(),
                    nodes: program.nodes.iter().map(|n| n.id.to_string()).collect(),
                    kernels: kernel_infos(program),
                    origins: doc
                        .and_then(|d| {
                            let graph = d.graphs.get(&program.graph)?;
                            let o = tables.entry(program.graph).or_insert_with(|| {
                                // Converter lookups cost a few hashes per edge: only when the
                                // program has nodes that are neither document nor inner nodes.
                                let o = crate::origins::Origins::of(d, graph);
                                let hidden = program.nodes.iter().any(|n| {
                                    !graph.nodes.contains_key(&n.id) && o.get(n.id).is_none()
                                });
                                if hidden {
                                    crate::origins::Origins::with_converters(d, graph)
                                } else {
                                    o
                                }
                            });
                            telemetry_origins(o, program.graph, &program.nodes)
                        })
                        .unwrap_or_default(),
                })
            })
            .collect();
    ShowInfo {
        epoch: show.epoch,
        rev,
        slots,
        stage: StageLayout {
            epoch: epoch32,
            topo_version: table.topo_version,
            geom_version: table.geom_version,
            len: table.len,
            emitter_count: u32::try_from(table.emitters.len()).unwrap_or(u32::MAX),
        },
        telemetry: TelemetryLayout {
            epoch: epoch32,
            instances,
        },
    }
}

/// The `telemetry.layout` kernels of `program` with the node indices each runs (M1c-C1 X5):
/// the members of a fused or texel kernel, the node of a one-node kernel.
fn kernel_infos(program: &lux_graph::GraphProgram) -> Vec<KernelInfo> {
    use lux_graph::program::Step;
    let mut out: Vec<KernelInfo> = (0..program.kernels.len())
        .filter_map(|k| {
            Some(KernelInfo {
                id: u32::try_from(k).ok()?,
                nodes: Vec::new(),
            })
        })
        .collect();
    for step in &program.steps {
        let (kernel, nodes): (u16, &[u16]) = match step {
            Step::Kernel { node, kernel, .. } => (*kernel, std::slice::from_ref(node)),
            Step::FusedKernel {
                kernel, members, ..
            }
            | Step::TexelKernel {
                kernel, members, ..
            } => (*kernel, members.as_slice()),
            _ => continue,
        };
        if let Some(k) = out.get_mut(usize::from(kernel)) {
            for n in nodes {
                let n = u32::from(*n);
                if !k.nodes.contains(&n) {
                    k.nodes.push(n);
                }
            }
        }
    }
    out
}

/// The `origins` of a program's nodes (`None` when every node is a node of `graph` itself).
fn telemetry_origins(
    origins: &crate::origins::Origins,
    graph: lux_core::id::GraphId,
    nodes: &[lux_graph::program::NodeSpec],
) -> Option<Vec<lux_api::proto::TelemetryNodeOrigin>> {
    let mut any = false;
    let out = nodes
        .iter()
        .map(|n| match origins.get(n.id) {
            Some(o) if o.graph == graph => {
                any = true;
                lux_api::proto::TelemetryNodeOrigin {
                    at: o.at.iter().map(ToString::to_string).collect(),
                    node: o.node.to_string(),
                    edge: o.edge.map(|e| e.to_string()),
                }
            }
            _ => lux_api::proto::TelemetryNodeOrigin {
                at: Vec::new(),
                node: n.id.to_string(),
                edge: None,
            },
        })
        .collect();
    any.then_some(out)
}

/// The GPU rejections of shader versions (02 §10.4) in `show`'s diagnostics at nodes of
/// `graph`, once per `(code, node, message)` (several instances of a graph report the same).
#[must_use]
pub fn gpu_rejections_at(show: &CompiledShow, graph: lux_core::id::GraphId) -> Vec<Diagnostic> {
    let prefix = format!("/graphs/{graph}/nodes/");
    let mut out: Vec<Diagnostic> = Vec::new();
    for d in show.diagnostics.iter() {
        let at_node = d.target.as_deref().is_some_and(|t| t.starts_with(&prefix));
        if !at_node
            || !d
                .message
                .starts_with(crate::gpu_show::codes::SHADER_GPU_REJECTED_MSG)
        {
            continue;
        }
        if !out
            .iter()
            .any(|o| o.code == d.code && o.target == d.target && o.message == d.message)
        {
            out.push(d.clone());
        }
    }
    out
}

/// `graph.types` (07 R8, 01-16) from a compiled show: the resolved port types of the first
/// instance of `p.graph` (or of the instance whose owner equals `p.instance`).
///
/// # Errors
/// `invalid_params` for an unknown graph / instance.
pub fn graph_types(
    show: &CompiledShow,
    p: &lux_api::proto::GraphTypesParams,
) -> Result<Value, LuxError> {
    let owner: Option<lux_graph::GraphOwner> = p
        .instance
        .clone()
        .map(serde_json::from_value)
        .transpose()
        .map_err(LuxError::invalid_params)?;
    let program = show
        .instances
        .iter()
        .filter(|i| owner.is_none_or(|o| o == i.owner))
        .filter_map(|i| show.graphs.get(i.program as usize))
        .find(|g| g.graph.to_string() == p.graph)
        .ok_or_else(|| {
            LuxError::invalid_params(format!("graph {} has no running instance", p.graph))
        })?;
    let ports: Vec<lux_api::proto::PortTypeInfo> =
        lux_graph::introspect::port_types(program, &program.types)
            .into_iter()
            .map(|r| lux_api::proto::PortTypeInfo {
                node: r.node.to_string(),
                port: match &r.port {
                    lux_graph::model::PortKey::In(k) | lux_graph::model::PortKey::Out(k) => {
                        k.to_string()
                    }
                    lux_graph::model::PortKey::Param(k) => k.0.to_string(),
                },
                dir: match r.dir {
                    lux_graph::introspect::PortDir::In => "in".into(),
                    lux_graph::introspect::PortDir::Out => "out".into(),
                },
                resolved: serde_json::to_value(r.resolved).unwrap_or(Value::Null),
                rate: match r.rate {
                    lux_graph::types::Rate::Compile => "compile".into(),
                    lux_graph::types::Rate::Control => "control".into(),
                    lux_graph::types::Rate::Render => "render".into(),
                },
                latency: u32::from(r.latency),
            })
            .collect();
    serde_json::to_value(lux_api::proto::GraphTypesResult {
        ports,
        epoch: show.epoch.0,
    })
    .map_err(LuxError::internal)
}

/// `params.list` of `show`: every live parameter with its slot, kind, range and document
/// value, in slot order, optionally filtered by path prefix.
#[must_use]
pub fn params_list(show: &CompiledShow, prefix: Option<&str>) -> Value {
    let items: Vec<Value> = (0..show.params.len())
        .filter_map(|i| {
            let slot = SlotId(u32::try_from(i).ok()?);
            let path = show.params.path(slot)?;
            if prefix.is_some_and(|p| !path.as_str().starts_with(p)) {
                return None;
            }
            let meta = show.params.meta(slot)?;
            let len = usize::from(slot_len(meta.kind));
            let value: Vec<f64> = show
                .params
                .doc_value(slot)
                .unwrap_or_default()
                .iter()
                .take(len)
                .map(|v| f64::from(*v))
                .collect();
            Some(json!({
                "path": path.as_str(),
                "slot": slot.0,
                "kind": format!("{:?}", meta.kind),
                "min": meta.min,
                "max": meta.max,
                "value": value,
            }))
        })
        .collect();
    json!({ "epoch": show.epoch.0, "params": items })
}

/// The [`ControlHost`] of the serving engine.
#[derive(Clone)]
pub struct EngineHost(Arc<Mutex<Core>>);

impl std::fmt::Debug for EngineHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineHost").finish_non_exhaustive()
    }
}

impl EngineHost {
    fn core(&self) -> MutexGuard<'_, Core> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ControlHost for EngineHost {
    fn on_batch(&mut self, outcome: &BatchOutcome, doc: &Document) {
        self.core().on_batch(outcome, doc);
    }

    fn live(&mut self, origin: &Origin, op: &LiveOp) -> Result<(), LuxError> {
        self.core().live(origin, op)
    }

    fn status(&self, base: EngineStatus) -> EngineStatus {
        self.core().status(base)
    }

    fn project_start(
        &mut self,
        req: ProjectRequest,
        processor: &mut CommandProcessor,
    ) -> Result<ProjectStart, LuxError> {
        self.core().project_start(req, processor)
    }

    fn project_poll(
        &mut self,
        processor: &mut CommandProcessor,
    ) -> Vec<(u64, Result<ProjectDone, LuxError>)> {
        self.core().project_poll(processor)
    }

    fn pixel_geometry(&self, doc: &Document, p: &PixelGeometryParams) -> Result<Vec<u8>, LuxError> {
        let fields = p.sections()?;
        let show = self
            .core()
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        crate::stage_service::check_versions(show.stage.table(), p.topo, p.geom)?;
        Ok(crate::stage_service::pixel_geometry(&show, doc, fields, p.canvas)?.encode(fields))
    }

    fn stage_query(
        &mut self,
        doc: &Document,
        req: &lux_api::stage::StageRequest,
    ) -> Result<ControlResponse, LuxError> {
        use lux_api::stage::StageRequest as R;
        let core = &mut *self.core();
        let show = core
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        let json = |v: Result<Value, serde_json::Error>| {
            v.map(ControlResponse::Json).map_err(LuxError::internal)
        };
        match req {
            R::Emitters(p) => json(serde_json::to_value(crate::stage_service::emitters(
                &show, p,
            )?)),
            R::SelectionResolve(p) => json(serde_json::to_value(
                crate::stage_service::selection_resolve(&show, doc, p)?,
            )),
            R::Canvases => json(serde_json::to_value(crate::stage_service::canvases(
                &show, doc,
            ))),
            R::BufferMap(p) => {
                crate::stage_service::buffer_map(&show, doc, p).map(ControlResponse::Bytes)
            }
            R::ExportPoints => {
                let map = core.patch.address_map(&show);
                json(serde_json::to_value(crate::stage_service::export_points(
                    &show, doc, &map,
                )))
            }
            _ => Err(LuxError::MethodNotFound {
                method: "stage request (not available in this engine build)".to_owned(),
            }),
        }
    }

    fn wire_byte(&mut self, p: &lux_api::patch::WireByteParams) -> Result<(), LuxError> {
        let core = &mut *self.core();
        core.patch.wire_byte(&mut core.engine, p)
    }

    fn color_order_apply(
        &mut self,
        doc: &Document,
        p: &lux_api::patch::ColorOrderApplyParams,
    ) -> Result<(String, Vec<lux_commands::Command>), LuxError> {
        let show = self
            .core()
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        crate::patch_service::color_order_commands(&show, doc, p)
    }

    fn graph_types(
        &self,
        _doc: &Document,
        p: &lux_api::proto::GraphTypesParams,
    ) -> Result<Value, LuxError> {
        let show = self
            .core()
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        graph_types(&show, p)
    }

    fn show_node_diagnostics(&self, graph: lux_core::id::GraphId) -> Vec<Diagnostic> {
        self.core()
            .engine
            .show()
            .map(|show| gpu_rejections_at(&show, graph))
            .unwrap_or_default()
    }

    fn params_list(
        &self,
        _doc: &Document,
        prefix: Option<&str>,
        _live_only: bool,
    ) -> Result<Value, LuxError> {
        let show = self
            .core()
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        Ok(params_list(&show, prefix))
    }

    fn asset_import(
        &mut self,
        staged: &std::path::Path,
        name: &str,
        _sha256: &lux_model::doc::asset::Sha256,
        mime: Option<&str>,
    ) -> Result<Value, LuxError> {
        let core = self.core();
        let loc = core
            .location
            .as_ref()
            .ok_or_else(|| LuxError::invalid_params("no project is open"))?;
        let store = core.store.asset_store(loc);
        let mut file = std::fs::File::open(staged).map_err(LuxError::internal)?;
        let asset = store
            .import(&mut file, name, asset_kind(name, mime))
            .map_err(LuxError::internal)?;
        serde_json::to_value(asset).map_err(LuxError::internal)
    }

    fn shader_enable(&mut self, ty: &str) -> Result<bool, LuxError> {
        let t = lux_graph::shader_node::cached(ty).ok_or_else(|| {
            LuxError::invalid_params(format!("unknown shader type {ty} (not used by any graph)"))
        })?;
        let mut core = self.core();
        let was = core.shader_guard.enable(&t.semantic_hash);
        if was {
            // The suspect generation changed: the shader's graphs recompile with it enabled.
            core.scheduler.request(CompileReason::Full, Instant::now());
        }
        Ok(was)
    }

    fn gpu_retry(&mut self) -> Result<Result<(), String>, LuxError> {
        Ok(self.core().engine.retry_gpu())
    }

    fn project_root(&self) -> Option<PathBuf> {
        self.core()
            .location
            .as_ref()
            .map(|l| l.root().to_path_buf())
    }

    fn check_node_tap(&self, doc: &Document, tap: &ParsedTap) -> Result<(), LuxError> {
        let registry = Arc::clone(&self.core().registry);
        tap.validate(doc, Some(&registry))
    }

    fn set_node_taps(&mut self, taps: Arc<[NodeTapRequest]>) -> Result<(), LuxError> {
        self.core().set_node_taps(taps, Instant::now());
        Ok(())
    }

    fn test_pattern(&mut self, p: &lux_api::patch::TestPatternParams) -> Result<(), LuxError> {
        let core = &mut *self.core();
        core.patch.test_pattern(&mut core.engine, p)
    }

    fn identify(&mut self, p: &lux_api::patch::IdentifyParams) -> Result<(), LuxError> {
        let core = &mut *self.core();
        core.patch.identify(&mut core.engine, p, Instant::now())
    }

    fn overlays_cleared(&mut self) {
        let core = &mut *self.core();
        core.patch.clear(&mut core.engine);
    }

    fn patch_query(
        &mut self,
        doc: &Document,
        req: &lux_api::patch::PatchRequest,
    ) -> Result<Value, LuxError> {
        let core = &mut *self.core();
        let show = core
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        core.patch.query(&show, doc, req)
    }

    fn patch_fix(
        &mut self,
        p: &lux_api::patch::PatchFixParams,
    ) -> Result<(String, Vec<lux_commands::Command>), LuxError> {
        let show = self
            .core()
            .engine
            .show()
            .ok_or_else(|| LuxError::internal("no show installed"))?;
        crate::patch_service::fix_commands(&show, p)
    }

    fn tick(&mut self, now: Instant) {
        self.core().tick(now);
    }

    fn set_frame_telemetry(&mut self, on: bool) -> Result<(), LuxError> {
        self.core().engine.set_frame_telemetry(on);
        Ok(())
    }

    fn drain_frame_stats(&mut self, out: &mut Vec<lux_core::rt::FrameStats>) {
        self.core().engine.drain_frame_stats(out);
    }

    fn frame_telemetry_info(&self) -> (lux_api::stream::telemetry::GpuTiming, u32) {
        self.core().engine.frame_telemetry_info()
    }

    fn shutdown(&mut self) {
        self.core()
            .engine
            .stop_flag()
            .store(true, Ordering::Release);
    }
}

/// Asset kind from the MIME type, else the file extension.
fn asset_kind(name: &str, mime: Option<&str>) -> lux_model::doc::asset::AssetKind {
    use lux_model::doc::asset::AssetKind as K;
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match (mime.unwrap_or(""), ext.as_str()) {
        (m, _) if m.starts_with("image/") => K::Image,
        (m, _) if m.starts_with("video/") => K::Video,
        (m, _) if m.starts_with("audio/") => K::Audio,
        (_, "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "exr" | "hdr") => K::Image,
        (_, "mp4" | "mov" | "webm" | "mkv") => K::Video,
        (_, "wav" | "mp3" | "flac" | "ogg" | "aiff") => K::Audio,
        (_, "wgsl") => K::Shader,
        (_, "wasm") => K::Wasm,
        (_, "fs" | "isf") => K::Isf,
        (_, "fseq") => K::Fseq,
        (_, "gdtf") => K::Gdtf,
        (_, "cube") => K::Lut,
        (_, "ttf" | "otf" | "woff" | "woff2") => K::Font,
        _ => K::Other,
    }
}

/// The serving engine: owns every thread; [`Backend::run`] is the Control loop.
pub struct Backend {
    core: Arc<Mutex<Core>>,
    service: Option<ControlService>,
    served: Option<Served>,
    preview: Option<PreviewThread>,
    /// Which preview taps have subscribers (written by the Preview thread).
    preview_taps: Option<Arc<PreviewTaps>>,
    graveyard: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backend")
            .field("addr", &self.served.as_ref().map(Served::addr))
            .finish_non_exhaustive()
    }
}

/// Opens (and if needed recovers) the project on the persistence worker during boot.
fn boot_open(
    persist: &PersistWorker,
    path: PathBuf,
    force: bool,
) -> Result<(LoadedProject, Option<RecoveryPlan>), EngineError> {
    let wait = |want: u64| -> Result<PersistEvent, EngineError> {
        let deadline = Instant::now() + BOOT_PERSIST_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match persist.events().recv_timeout(left) {
                Ok(PersistEvent::Warning(d)) => log_diagnostics([&d]),
                Ok(
                    ev @ (PersistEvent::Opened { req, .. }
                    | PersistEvent::RecoveryLoaded { req, .. }),
                ) if req == want => return Ok(ev),
                Ok(other) => tracing::debug!(event = ?other, "persistence event during boot"),
                Err(_) => {
                    return Err(EngineError::io(
                        "opening the project",
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "the persistence worker did not answer",
                        ),
                    ));
                }
            }
        }
    };
    let opts = OpenOpts {
        force,
        ..OpenOpts::default()
    };
    persist
        .submit(PersistJob::Open {
            path,
            opts,
            req: BOOT_REQ,
        })
        .map_err(|_| EngineError::io("opening the project", std::io::Error::other("queue full")))?;
    let PersistEvent::Opened { result, .. } = wait(BOOT_REQ)? else {
        return Err(EngineError::io(
            "opening the project",
            std::io::Error::other("unexpected persistence event"),
        ));
    };
    let loaded = *result?;
    if loaded.read_only
        && let Some(d) = loaded
            .report
            .diagnostics
            .iter()
            .find(|d| d.code == "W0831" && d.message.contains("another engine"))
    {
        return Err(EngineError::ProjectLocked {
            holder: d.message.clone(),
        });
    }
    let Some(candidate) = loaded.recovery.clone() else {
        return Ok((loaded, None));
    };
    tracing::warn!(
        snapshot_rev = candidate.snapshot_rev.0,
        journal_lines = candidate.journal_lines,
        "the previous session ended uncleanly; recovering its unsaved edits"
    );
    persist
        .submit(PersistJob::LoadRecovery {
            candidate: Box::new(candidate),
            req: BOOT_REQ + 1,
        })
        .map_err(|_| {
            EngineError::io(
                "recovering the project",
                std::io::Error::other("queue full"),
            )
        })?;
    match wait(BOOT_REQ + 1)? {
        PersistEvent::RecoveryLoaded {
            result: Ok(plan), ..
        } => Ok((loaded, Some(*plan))),
        PersistEvent::RecoveryLoaded { result: Err(e), .. } => {
            tracing::error!(error = %e, "autosave unreadable; opening the saved project");
            Ok((loaded, None))
        }
        _ => Ok((loaded, None)),
    }
}

impl Backend {
    /// Boots the serving engine: opens (locks, recovers) the project, compiles it, starts
    /// every thread and the API, and writes the first autosave snapshot.
    ///
    /// # Errors
    /// [`EngineError::Persist`] (exit 5) when the project cannot be opened,
    /// [`EngineError::ProjectLocked`] (exit 4) when another engine holds it, bind failures
    /// (exit 3) and the startup errors of [`Engine::start`].
    pub fn start(opts: &BackendOptions) -> Result<Self, EngineError> {
        let store = Arc::new(ProjectStore::with_config(
            MigrationRegistry::builtin(),
            opts.store.clone(),
        ));
        let persist = PersistWorker::spawn(Arc::clone(&store), PERSIST_QUEUE)
            .map_err(|e| EngineError::io("spawning the persistence thread", e))?;
        let (loaded, plan) = boot_open(&persist, opts.engine.project.clone(), opts.force_unlock)?;
        log_diagnostics(loaded.report.diagnostics.iter());

        let catalog = Arc::new(RegistryCatalog(Arc::new(NodeRegistry::builtin())));
        let mut processor =
            CommandProcessor::new(loaded.doc.clone(), ProcessorConfig::default(), IdGen::new());
        let recovered = match &plan {
            Some(plan) => {
                replay(plan, &mut processor);
                true
            }
            None => false,
        };

        let mut eopts = opts.engine.clone();
        eopts.preview = true;
        let prepared = prepare_document(
            &eopts,
            processor.doc().clone(),
            loaded.report.diagnostics.clone(),
        )?;
        let first = Arc::clone(prepared.show());
        log_diagnostics(first.diagnostics.iter());
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let mut engine = Engine::start(prepared, &eopts, clock)?;
        let (graveyard, graveyard_join) =
            Graveyard::spawn().map_err(|e| EngineError::io("spawning the graveyard thread", e))?;
        let compiler = engine
            .take_compiler()
            .ok_or(EngineError::CompilerDetached)?;
        let compiler = CompilerThread::spawn(compiler, graveyard.clone())
            .map_err(|e| EngineError::io("spawning the compiler thread", e))?;
        engine.set_graveyard(graveyard.clone());
        let mut preview_taps = None;
        let preview = match engine.take_preview() {
            Some((outputs, taps)) => {
                preview_taps = Some(Arc::clone(&taps));
                Some(
                    PreviewThread::spawn(outputs, taps)
                        .map_err(|e| EngineError::io("spawning the preview thread", e))?,
                )
            }
            None => None,
        };
        if let Some(p) = &preview {
            engine.set_preview_sender(p.sender());
        }
        if !engine.wait_for_epoch(first.epoch, FIRST_EPOCH_TIMEOUT) {
            tracing::warn!("render has not acknowledged the first show yet");
        }

        let mut serve = opts.serve.clone();
        serve.project = Some(loaded.location.user_path().to_owned());
        serve.safe_mode = engine.safe_mode().is_some();
        let mut served = Served::start(&serve, Arc::clone(engine.overrides()))?;
        let (requests, outbound) = served
            .take_control()
            .ok_or_else(|| EngineError::io("serving", std::io::Error::other("link taken")))?;
        let link = Arc::clone(served.link());
        let rev = processor.doc().rev;
        link.publish_show(Arc::new(show_info(&first, rev)));

        let scheduler = CompileScheduler::new(opts.compile.clone(), first.epoch.next());
        let LoadedProject {
            location,
            digest,
            recovery,
            read_only,
            autosave_dir,
            ..
        } = loaded;
        let mut core = Core {
            engine,
            compiler,
            scheduler,
            in_flight: None,
            pending_fresh: Vec::new(),
            pending_gpu: None,
            pending_install: None,
            installed_rev: rev,
            values_since_compile: Vec::new(),
            graveyard,
            persist,
            store,
            link: Arc::clone(&link),
            outbound: outbound.clone(),
            readback: ReadbackPublisher::default(),
            doc: processor.doc().clone(),
            location: Some(location),
            digest,
            autosave_dir: Some(autosave_dir),
            read_only,
            recovery: if recovered { None } else { recovery },
            journal: Vec::new(),
            last_snapshot_rev: None,
            next_snapshot_at: Instant::now() + opts.autosave_interval,
            autosave_interval: opts.autosave_interval,
            next_req: BOOT_REQ + 1,
            pending: HashMap::new(),
            compiling: false,
            devices: DeviceMonitor::new(),
            recent: match &opts.recent {
                Some(p) => Recent::File(RecentProjects::new(p.clone())),
                None => Recent::Memory(Vec::new()),
            },
            shader_guard: crate::shader_guard::ShaderGuard::open(opts.shader_guard.as_deref()),
            node_taps: Arc::from([]),
            taps_changed_at: None,
            registry: Arc::clone(&catalog.0),
            patch: PatchService::new(),
            power_health: crate::power_health::PowerHealth::default(),
        };
        if let Some(loc) = &core.location {
            let name = core.doc.project.name.clone();
            core.recent.touch(loc.user_path(), &name);
        }
        core.snapshot();
        let core = Arc::new(Mutex::new(core));
        let mut service = ControlService::new(
            requests,
            outbound,
            link,
            processor,
            catalog,
            Box::new(EngineHost(Arc::clone(&core))),
            preview.as_ref().map(PreviewThread::sender),
        );
        if recovered {
            service.mark_dirty();
        }
        tracing::info!(addr = %served.addr(), "engine serving");
        Ok(Self {
            core,
            service: Some(service),
            served: Some(served),
            preview,
            preview_taps,
            graveyard: Some(graveyard_join),
        })
    }

    fn core(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// API address.
    #[must_use]
    pub fn addr(&self) -> Option<std::net::SocketAddr> {
        self.served.as_ref().map(Served::addr)
    }

    /// Creates a pairing code on the API server (01 §15.3).
    ///
    /// # Errors
    /// [`lux_api::pairing::PairingError`].
    pub fn start_pairing(
        &self,
        role: lux_api::Role,
        name: &str,
        ttl: Duration,
    ) -> Result<lux_api::pairing::IssuedCode, lux_api::pairing::PairingError> {
        self.served
            .as_ref()
            .ok_or(lux_api::pairing::PairingError::Rejected)?
            .start_pairing(role, name, ttl)
    }

    /// The local owner token (role `admin`).
    #[must_use]
    pub fn token(&self) -> Option<String> {
        self.served.as_ref().map(|s| s.token().to_owned())
    }

    /// The installed show.
    #[must_use]
    pub fn show(&self) -> Option<Arc<CompiledShow>> {
        self.core().engine.show()
    }

    /// The engine's stop flag (signals, `sys.shutdown`).
    #[must_use]
    pub fn stop_flag(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.core().engine.stop_flag()
    }

    /// The active GPU device (`None` on the CPU backend). Tests simulate a device loss with
    /// it ([`lux_render::gpu::GpuContext::simulate_loss`]).
    #[must_use]
    pub fn gpu_context(&self) -> Option<Arc<lux_render::gpu::GpuContext>> {
        self.core().engine.backend().gpu().cloned()
    }

    /// Replaces the device factory of GPU re-creation after a loss
    /// ([`crate::engine::Engine::set_gpu_factory`];
    /// tests inject failures or gate the attempts).
    pub fn set_gpu_factory(&self, factory: crate::gpu_recovery::DeviceFactory) {
        self.core().engine.set_gpu_factory(factory);
    }

    /// The engine's output overrides (SIGUSR1 blackout).
    #[must_use]
    pub fn overrides(&self) -> Arc<lux_core::rt::OutputOverrides> {
        Arc::clone(self.core().engine.overrides())
    }

    /// The preview taps with subscribers (written by the Preview thread): `wants(Master)`
    /// while a client streams the master `pixels` tap, as the Studio's 3D preview does.
    #[must_use]
    pub fn preview_taps(&self) -> Option<Arc<PreviewTaps>> {
        self.preview_taps.clone()
    }

    /// Runs `f` on the engine (Control's lock held), e.g. to read its frame stats.
    pub fn with_engine<R>(&self, f: impl FnOnce(&mut Engine) -> R) -> R {
        f(&mut self.core().engine)
    }

    /// Runs the Control loop until the stop flag is set, `sys.shutdown`, `duration`
    /// elapses, or the engine asks for a restart.
    pub fn run(&mut self, duration: Option<Duration>) {
        self.run_with(duration, |_| {});
    }

    /// [`run`](Self::run), calling `each` on the engine after every Control poll (`lux-engine
    /// bench --serve` drains the frame stats there).
    pub fn run_with(&mut self, duration: Option<Duration>, mut each: impl FnMut(&mut Engine)) {
        let stop = self.stop_flag();
        let started = Instant::now();
        let Some(service) = self.service.as_mut() else {
            return;
        };
        while !stop.load(Ordering::Acquire) {
            if !service.poll(SERVICE_POLL) {
                break;
            }
            if self
                .core
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .engine
                .restart_request()
                .is_some()
            {
                break;
            }
            each(
                &mut self
                    .core
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .engine,
            );
            if duration.is_some_and(|d| started.elapsed() >= d) {
                break;
            }
        }
    }

    /// Orderly shutdown (01 §18): API first, then the engine threads, the Compiler, Preview
    /// and Graveyard; the project is closed cleanly (clean marker, lock released) unless the
    /// engine asked for a restart, in which case the journal is flushed and the lock released
    /// without a clean marker so the restarted engine recovers the unsaved edits.
    ///
    /// # Errors
    /// As [`Engine::shutdown`].
    pub fn shutdown(mut self) -> Result<RunReport, EngineError> {
        if let Some(served) = self.served.take() {
            served.stop();
        }
        let Self {
            core,
            service,
            preview,
            graveyard: graveyard_join,
            ..
        } = self;
        // The service holds the host's handle on the core.
        drop(service);
        let core = match Arc::try_unwrap(core) {
            Ok(m) => m.into_inner().unwrap_or_else(PoisonError::into_inner),
            Err(_) => {
                return Err(EngineError::io(
                    "shutting down",
                    std::io::Error::other("control state still shared"),
                ));
            }
        };
        let Core {
            engine,
            compiler,
            graveyard,
            persist,
            mut journal,
            pending_install,
            ..
        } = core;
        if !journal.is_empty() {
            let _ = persist.submit(PersistJob::Journal(std::mem::take(&mut journal)));
        }
        compiler.shutdown();
        if let Some((swap, _, _)) = pending_install {
            graveyard.bury(Tomb::Swap(swap));
        }
        let report = engine.shutdown();
        if let Some(p) = preview {
            p.shutdown();
        }
        match &report {
            Err(EngineError::RestartRequested(_)) => persist.suspend(),
            _ => persist.shutdown(),
        }
        drop(graveyard);
        if let Some(h) = graveyard_join {
            let _ = h.join();
        }
        report
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_commands::Command;
    use lux_commands::undo::UndoScope;
    use lux_core::rt::event::ClientKind;
    use proptest::prelude::*;

    use super::*;

    fn example() -> Document {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        lux_model::load_project(&root).unwrap().document
    }

    fn processor(doc: Document) -> CommandProcessor {
        CommandProcessor::new(doc, ProcessorConfig::default(), IdGen::deterministic(1, 0))
    }

    fn set(path: &str, value: Value) -> Command {
        serde_json::from_value(json!({"kind": "set", "args": {"path": path, "value": value}}))
            .unwrap()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        /// Journal lines built from applied batches (records, undos, redos) replay onto the
        /// snapshot into the same document and rev (06 §19.4).
        #[test]
        fn journal_replay_reproduces_the_document(
            edits in proptest::collection::vec(("[a-z]{1,8}", 60.0f64..180.0, 0u8..4), 1..10),
        ) {
            let snapshot = example();
            let mut live = processor(snapshot.clone());
            let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
            let origin = Origin {
                client: ClientId(7),
                kind: ClientKind::Studio,
                user: None,
                session: None,
            };
            let now = Instant::now();
            let mut lines = Vec::new();
            for (seq, (name, bpm, history)) in edits.iter().enumerate() {
                let env = CommandEnvelope {
                    client: ClientId(7),
                    seq: seq as u64 + 1,
                    commands: vec![
                        set("/project/name", json!(name)),
                        set("/project/settings/bpm", json!(bpm)),
                    ],
                    label: None,
                    undo: UndoPolicy::Record,
                    group: None,
                    base_rev: None,
                    dry_run: false,
                    force: false,
                };
                let o = live.apply(env, &origin, &catalog, false, now).unwrap();
                lines.push(journal_line(
                    o.journal.as_ref().unwrap(),
                    o.patch.as_ref().unwrap(),
                    o.result.rev,
                ));
                // Interleave history operations.
                let extra = match history {
                    1 => Some(live.undo(UndoScope::Global, &origin, &catalog, now)),
                    2 => {
                        let _ = live.undo(UndoScope::Global, &origin, &catalog, now).map(|o| {
                            lines.push(journal_line(
                                o.journal.as_ref().unwrap(),
                                o.patch.as_ref().unwrap(),
                                o.result.rev,
                            ));
                        });
                        Some(live.redo(&origin, &catalog, now))
                    }
                    _ => None,
                };
                if let Some(Ok(o)) = extra {
                    lines.push(journal_line(
                        o.journal.as_ref().unwrap(),
                        o.patch.as_ref().unwrap(),
                        o.result.rev,
                    ));
                }
            }
            let plan = RecoveryPlan { snapshot, lines, stopped: None };
            let mut recovered = processor(example());
            let (applied, diagnostics) = replay(&plan, &mut recovered);
            prop_assert!(diagnostics.is_empty(), "{diagnostics:?}");
            prop_assert_eq!(applied as usize, plan.lines.len());
            prop_assert_eq!(recovered.doc().rev, live.doc().rev);
            prop_assert_eq!(
                lux_commands::view::snapshot(recovered.doc()),
                lux_commands::view::snapshot(live.doc())
            );
        }
    }

    #[test]
    fn show_facts_describe_the_compiled_show() {
        let doc = example();
        let prepared =
            prepare_document(&EngineOptions::new("examples/first-light"), doc, Vec::new()).unwrap();
        let show = prepared.show();
        let info = show_info(show, DocRev(3));
        assert_eq!(info.rev, DocRev(3));
        assert_eq!(info.slots.len(), show.params.len());
        assert_eq!(info.pixel_count() as usize, show.pixel_count());
        assert_eq!(info.telemetry.instances.len(), show.instances.len());
        let geo = crate::stage_service::pixel_geometry(
            show,
            &prepared.document,
            lux_api::lxpg::LxpgFields::parse(None).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(geo.len(), show.pixel_count());
        assert!(
            geo.emitter
                .iter()
                .all(|e| (*e as usize) < geo.emitters.len())
        );
        let list = params_list(show, Some("/master"));
        let params = list["params"].as_array().unwrap();
        assert!(!params.is_empty());
        assert!(
            params
                .iter()
                .all(|p| p["path"].as_str().unwrap().starts_with("/master"))
        );
    }

    /// M1c-C1 X1/X5: `telemetry.layout` maps a node of an inline subgraph back to its host
    /// chain and document id.
    #[test]
    fn telemetry_origins_name_inner_nodes() {
        let g1: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
        let nd1: lux_core::id::NodeId = "01JFG000000000000000ND0001".parse().unwrap();
        let host = lux_core::id::NodeId::from_u128(0x4057);
        let mut p = processor(example());
        let group: Command = serde_json::from_value(json!({"kind": "graph", "args": {
            "op": "group_into_subgraph", "graph": g1, "nodes": [nd1], "host": host,
            "name": "Rainbow FX"
        }}))
        .unwrap();
        let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
        p.apply(
            CommandEnvelope {
                client: ClientId(7),
                seq: 1,
                commands: vec![group],
                label: None,
                undo: UndoPolicy::Record,
                group: None,
                base_rev: None,
                dry_run: false,
                force: false,
            },
            &Origin::system(),
            &catalog,
            false,
            Instant::now(),
        )
        .unwrap();
        let doc = p.doc().clone();
        let prepared = prepare_document(
            &EngineOptions::new("examples/first-light"),
            doc.clone(),
            Vec::new(),
        )
        .unwrap();
        let show = prepared.show();
        let info = show_info_for(show, DocRev(1), Some(&doc));
        let inst = info
            .telemetry
            .instances
            .iter()
            .find(|i| i.graph == g1.to_string())
            .expect("instance of the grouped graph");
        assert_eq!(inst.origins.len(), inst.nodes.len());
        let inner = lux_graph::subgraph::runtime_node_id(&[host], nd1).to_string();
        let i = inst
            .nodes
            .iter()
            .position(|n| *n == inner)
            .expect("inner node");
        assert_eq!(inst.origins[i].at, vec![host.to_string()]);
        assert_eq!(inst.origins[i].node, nd1.to_string());
        // Without the document (or for a flat graph) there are no origins.
        assert!(
            show_info(show, DocRev(1))
                .telemetry
                .instances
                .iter()
                .all(|i| i.origins.is_empty())
        );
    }

    /// M1c-C1 §6.8: the hidden converter node the compiler inserts on a wire is a node of the
    /// telemetry layout (so `telemetry_frames` times it) whose origin names that wire.
    #[test]
    fn telemetry_origins_name_converter_edges() {
        let g1: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
        let gradient = lux_core::id::NodeId::from_u128(0x6701);
        let project = lux_core::id::NodeId::from_u128(0x6702);
        let wire = lux_core::id::EdgeId::from_u128(0x6703);
        let out = "01JFG000000000000000ND0004";
        let graph = |args: Value| -> Command {
            let mut a = args;
            a["graph"] = json!(g1);
            serde_json::from_value(json!({"kind": "graph", "args": a})).unwrap()
        };
        // Gradient (a colour field) → Project (a texture input) → Out: a Field-to-texture node
        // goes on the first wire.
        let commands = vec![
            graph(json!({"op": "add_node", "node": {"id": gradient, "ty": "lux.gen.gradient@1"}})),
            graph(json!({"op": "add_node", "node": {"id": project, "ty": "lux.conv.project@1"}})),
            graph(json!({"op": "disconnect", "edge": "01JFG000000000000000ED0003"})),
            graph(json!({"op": "connect", "edge": {"id": wire,
                "from": {"node": gradient, "port": {"Out": "out"}},
                "to": {"node": project, "port": {"In": "in"}}}})),
            graph(
                json!({"op": "connect", "edge": {"id": lux_core::id::EdgeId::from_u128(0x6704),
                "from": {"node": project, "port": {"Out": "out"}},
                "to": {"node": out, "port": {"In": "in"}}}}),
            ),
        ];
        let mut p = processor(example());
        let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
        p.apply(
            CommandEnvelope {
                client: ClientId(7),
                seq: 1,
                commands,
                label: None,
                undo: UndoPolicy::Record,
                group: None,
                base_rev: None,
                dry_run: false,
                force: false,
            },
            &Origin::system(),
            &catalog,
            false,
            Instant::now(),
        )
        .unwrap();
        let doc = p.doc().clone();
        let prepared = prepare_document(
            &EngineOptions::new("examples/first-light"),
            doc.clone(),
            Vec::new(),
        )
        .unwrap();
        let info = show_info_for(prepared.show(), DocRev(1), Some(&doc));
        let inst = info
            .telemetry
            .instances
            .iter()
            .find(|i| i.graph == g1.to_string())
            .expect("instance of graph 1");
        assert_eq!(inst.origins.len(), inst.nodes.len());
        let converters: Vec<_> = inst
            .origins
            .iter()
            .zip(&inst.nodes)
            .filter(|(o, _)| o.edge.is_some())
            .collect();
        assert_eq!(converters.len(), 1, "{:?}", inst.origins);
        let (o, runtime) = converters[0];
        assert_eq!(o.edge.as_deref(), Some(wire.to_string().as_str()));
        assert!(o.at.is_empty());
        // A compiler node, not a document one.
        assert!(
            !doc.graphs[&g1]
                .nodes
                .keys()
                .any(|n| n.to_string() == **runtime)
        );
    }

    #[test]
    fn transport_ops_map_to_rt_events() {
        let ev = transport_event(
            &TransportOp::Play {
                from_secs: Some(2.5),
            },
            SourceTag::Ui,
        )
        .unwrap();
        assert_eq!((ev.op, ev.value, ev.arg), (TransportOpTag::Play, 2.5, 1));
        let ev = transport_event(&TransportOp::SetLoop { on: true }, SourceTag::Api).unwrap();
        assert_eq!(
            (ev.op, ev.arg, ev.source),
            (TransportOpTag::SetLoop, 1, SourceTag::Api)
        );
        assert_eq!(
            asset_kind("clip.MOV", None),
            lux_model::doc::asset::AssetKind::Video
        );
        assert_eq!(
            asset_kind("x.bin", Some("image/png")),
            lux_model::doc::asset::AssetKind::Image
        );
    }
}
