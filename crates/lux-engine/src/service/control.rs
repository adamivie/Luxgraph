//! [`ControlService`]: the Control-thread loop answering C5 requests (01 §6.3, §9 C5).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use lux_api::LuxError;
use lux_api::control::{ControlResponse, ProjectRequest, ReplyTx, RequestBody};
use lux_api::proto::{
    EngineStatus, GesturePreemptedMsg, GraphTypesParams, PixelGeometryParams, PixelsStreamParams,
    StreamClosedMsg, StreamClosedReason,
};
use lux_api::stream::StreamKind;
use lux_api::{ControlRequest, EngineHandle as _, Outbound};
use lux_commands::{
    BatchOutcome, ClientId, CmdError, CommandEnvelope, CommandProcessor, DocPath, LiveOp,
    NodeCatalog, Origin, OutputOp, TransportOp,
};
use lux_model::Document;

use crate::node_tap::{NodeTapRegistry, NodeTapRequest, ParsedTap};
use crate::preview_bus::PreviewCmd;
use crate::track_tap::{TrackTapRegistry, is_track_tap, resolve_track};
use serde_json::Value;

use super::EngineLink;

/// What the Control service needs from the rest of the engine besides the command processor:
/// compile scheduling, live control into Render (C3), persistence, and show-derived queries.
/// Every method has a default so the engine can be wired up incrementally; the defaults
/// answer "not available in this build" (`MethodNotFound`) or do nothing.
pub trait ControlHost: Send {
    /// A batch changed the document (forward `outcome.dirty` to the compile scheduler, value
    /// updates to Render).
    fn on_batch(&mut self, outcome: &BatchOutcome, doc: &Document) {
        let _ = (outcome, doc);
    }

    /// A live op (`live.*`, transport, crossfader, capture) after gesture-ownership
    /// filtering; resolve it with the installed show's `SlotResolver` and push it to Render.
    ///
    /// # Errors
    /// Resolution / validation errors (reported to the client).
    fn live(&mut self, origin: &Origin, op: &LiveOp) -> Result<(), LuxError> {
        let _ = (origin, op);
        Err(unavailable("live control"))
    }

    /// Fill in the engine-specific parts of `sys.status` / `engine.status`.
    fn status(&self, base: EngineStatus) -> EngineStatus {
        base
    }

    /// `project.*`. Implementations replace the processor's document on open / new /
    /// recover (`CommandProcessor::replace_document`) and report it in the result.
    ///
    /// # Errors
    /// Persistence errors.
    fn project(
        &mut self,
        req: ProjectRequest,
        processor: &mut CommandProcessor,
    ) -> Result<ProjectDone, LuxError> {
        let _ = (req, processor);
        Err(unavailable("project.*"))
    }

    /// Starts a `project.*` request that may finish later (saves and opens run on the
    /// persistence thread). The default runs [`ControlHost::project`] synchronously.
    /// [`ProjectStart::Pending`] parks the reply until [`ControlHost::project_poll`] reports
    /// the token.
    ///
    /// # Errors
    /// Requests that fail immediately (no project, read-only, busy).
    fn project_start(
        &mut self,
        req: ProjectRequest,
        processor: &mut CommandProcessor,
    ) -> Result<ProjectStart, LuxError> {
        self.project(req, processor)
            .map(|done| ProjectStart::Done(Box::new(done)))
    }

    /// Finished deferred `project.*` requests, by the token [`ControlHost::project_start`]
    /// returned. Called once per service iteration with the processor (an open or recover
    /// replaces its document here).
    fn project_poll(
        &mut self,
        processor: &mut CommandProcessor,
    ) -> Vec<(u64, Result<ProjectDone, LuxError>)> {
        let _ = processor;
        Vec::new()
    }

    /// `graph.types` (07 R8).
    ///
    /// # Errors
    /// Unknown graph, or not available.
    fn graph_types(&self, doc: &Document, p: &GraphTypesParams) -> Result<Value, LuxError> {
        let _ = (doc, p);
        Err(unavailable("graph.types"))
    }

    /// Diagnostics of the installed show at nodes of `graph` that only the build for the
    /// device produces, for `graph.diagnostics`: GPU rejections of shader versions (02 §10.4;
    /// whether the node's last good version keeps running or the node is black). The default
    /// has no show and reports none.
    fn show_node_diagnostics(&self, graph: lux_core::id::GraphId) -> Vec<lux_core::Diagnostic> {
        let _ = graph;
        Vec::new()
    }

    /// Checks a `node_tap` target (01-10) before it gets a slot. The default checks the
    /// graph and node against the document only; engines with a node registry also check
    /// the output port ([`ParsedTap::validate`]).
    ///
    /// # Errors
    /// `NotFound` for an unknown graph, node or port.
    fn check_node_tap(&self, doc: &Document, tap: &ParsedTap) -> Result<(), LuxError> {
        tap.validate(doc, None)
    }

    /// The open `node_tap` set changed (01-10): compile it (debounced, 02 §8.9) so the
    /// tapped outputs are materialized and bound to their preview slots.
    ///
    /// # Errors
    /// Not available (the default): `node_tap` streams are refused.
    fn set_node_taps(&mut self, taps: Arc<[NodeTapRequest]>) -> Result<(), LuxError> {
        let _ = taps;
        Err(unavailable("node_tap streams"))
    }

    /// `stage.pixel_geometry`: an LXPG blob (07 R2, [`lux_api::lxpg`]); `doc` supplies the
    /// emitters' design colours.
    ///
    /// # Errors
    /// Stale versions, unknown canvas, or not available.
    fn pixel_geometry(&self, doc: &Document, p: &PixelGeometryParams) -> Result<Vec<u8>, LuxError> {
        let _ = (doc, p);
        Err(unavailable("stage.pixel_geometry"))
    }

    /// `stage.*` queries (M1c B1, B3–B5, `stage.export_points`); `doc` supplies names.
    ///
    /// # Errors
    /// Stale versions, unknown targets, no show, or not available.
    fn stage_query(
        &mut self,
        doc: &Document,
        req: &lux_api::stage::StageRequest,
    ) -> Result<ControlResponse, LuxError> {
        let _ = (doc, req);
        Err(unavailable("stage queries"))
    }

    /// `params.list`.
    ///
    /// # Errors
    /// Not available.
    fn params_list(
        &self,
        doc: &Document,
        prefix: Option<&str>,
        live_only: bool,
    ) -> Result<Value, LuxError> {
        let _ = (doc, prefix, live_only);
        Err(unavailable("params.list"))
    }

    /// Import a received, hash-verified file into the project's asset store; returns the
    /// `AssetRef` JSON.
    ///
    /// # Errors
    /// Persistence errors.
    fn asset_import(
        &mut self,
        staged: &std::path::Path,
        name: &str,
        sha256: &lux_model::doc::asset::Sha256,
        mime: Option<&str>,
    ) -> Result<Value, LuxError> {
        let _ = (staged, name, sha256, mime);
        Err(unavailable("asset import"))
    }

    /// Directory of the open project (relative shader `file` params resolve against it,
    /// 02 §10.4). `None` when no project is open or the host has no file system.
    fn project_root(&self) -> Option<std::path::PathBuf> {
        None
    }

    /// `shader.enable` (M1c-B1 §7.2): clears the device-loss suspicion of shader type `ty` and
    /// recompiles; `Ok(true)` if it was suspect.
    ///
    /// # Errors
    /// `invalid_params` for an unknown type; "not available" without a shader guard.
    fn shader_enable(&mut self, ty: &str) -> Result<bool, LuxError> {
        let _ = ty;
        Err(unavailable("shader.enable"))
    }

    /// `engine.gpu_retry` (01 §8.4, E9): starts one background device creation when the
    /// engine renders on the CPU; `Err(detail)` inside the result when nothing was started.
    ///
    /// # Errors
    /// "not available" without an engine.
    fn gpu_retry(&mut self) -> Result<Result<(), String>, LuxError> {
        Err(unavailable("engine.gpu_retry"))
    }

    /// `output.test_pattern` (07 R10): start or stop a Render overlay.
    ///
    /// # Errors
    /// Unknown targets, Render not draining, or not available.
    fn test_pattern(&mut self, p: &lux_api::patch::TestPatternParams) -> Result<(), LuxError> {
        let _ = p;
        Err(unavailable("output.test_pattern"))
    }

    /// `output.identify` (07 R10): emergency identify on Output or prop identify on Render.
    ///
    /// # Errors
    /// Unknown targets, rings full, or not available.
    fn identify(&mut self, p: &lux_api::patch::IdentifyParams) -> Result<(), LuxError> {
        let _ = p;
        Err(unavailable("output.identify"))
    }

    /// `output.wire_byte` (M1c B7a): light one wire byte of a port's first pixel.
    ///
    /// # Errors
    /// Unknown targets, rings full, or not available.
    fn wire_byte(&mut self, p: &lux_api::patch::WireByteParams) -> Result<(), LuxError> {
        let _ = p;
        Err(unavailable("output.wire_byte"))
    }

    /// `output.color_order.apply` (M1c B7b): the undo label and the commands that write the
    /// wizard's colour order.
    ///
    /// # Errors
    /// Unknown port, answers that are not a permutation, or not available.
    fn color_order_apply(
        &mut self,
        doc: &Document,
        p: &lux_api::patch::ColorOrderApplyParams,
    ) -> Result<(String, Vec<lux_commands::Command>), LuxError> {
        let _ = (doc, p);
        Err(unavailable("output.color_order.apply"))
    }

    /// Panic or blackout cleared every overlay (Render clears its own; the host forgets its
    /// bookkeeping and stops the Output identify).
    fn overlays_cleared(&mut self) {}

    /// `patch.lookup` / `patch.find` / `patch.summary` / `patch.guardrails` (09 C.3, C.5).
    ///
    /// # Errors
    /// Unknown controllers, no show, or not available.
    fn patch_query(
        &mut self,
        doc: &Document,
        req: &lux_api::patch::PatchRequest,
    ) -> Result<Value, LuxError> {
        let _ = (doc, req);
        Err(unavailable("patch queries"))
    }

    /// `patch.fix`: the undo label and the commands of a guardrail fix of the installed plan.
    ///
    /// # Errors
    /// Unknown guardrail / fix, or not available.
    fn patch_fix(
        &mut self,
        p: &lux_api::patch::PatchFixParams,
    ) -> Result<(String, Vec<lux_commands::Command>), LuxError> {
        let _ = p;
        Err(unavailable("patch.fix"))
    }

    /// Turns frame telemetry for `telemetry_frames` streams on or off (01 §17.1; M1c-C1 X5):
    /// per-node timing on Render and frame stats kept for [`ControlHost::drain_frame_stats`].
    ///
    /// # Errors
    /// Not available (the default): `telemetry_frames` streams are refused.
    fn set_frame_telemetry(&mut self, on: bool) -> Result<(), LuxError> {
        if on {
            Err(unavailable("telemetry_frames streams"))
        } else {
            Ok(())
        }
    }

    /// Moves the frame stats kept since the last call into `out` (oldest first).
    fn drain_frame_stats(&mut self, out: &mut Vec<lux_core::rt::FrameStats>) {
        let _ = out;
    }

    /// The `telemetry_frames` header facts: how GPU times are measured and the frame budget
    /// (ns).
    fn frame_telemetry_info(&self) -> (lux_api::stream::telemetry::GpuTiming, u32) {
        (lux_api::stream::telemetry::GpuTiming::CpuBackend, 0)
    }

    /// Called once per service iteration (≈ every 10 ms when idle).
    fn tick(&mut self, now: Instant) {
        let _ = now;
    }

    /// `sys.shutdown`: begin an orderly engine shutdown.
    fn shutdown(&mut self) {}
}

/// Result of [`ControlHost::project`].
#[derive(Debug)]
pub struct ProjectDone {
    /// Reply to the client.
    pub response: ControlResponse,
    /// The processor's document was replaced: clients must re-snapshot.
    pub doc_replaced: bool,
    /// The project is now saved (clears the dirty flag).
    pub saved: Option<lux_persist::SaveReport>,
}

/// How [`ControlHost::project_start`] answered.
#[derive(Debug)]
pub enum ProjectStart {
    /// Finished now.
    Done(Box<ProjectDone>),
    /// Running elsewhere; [`ControlHost::project_poll`] reports this token when finished.
    Pending(u64),
}

/// A host without engine services (tests, headless tools).
#[derive(Debug, Default)]
pub struct NullHost;

impl ControlHost for NullHost {}

fn unavailable(what: &str) -> LuxError {
    LuxError::MethodNotFound {
        method: format!("{what} (not available in this engine build)"),
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct ClientSession {
    strict: bool,
    show_mode: bool,
}

/// The Control-thread service loop (01 §6.3, §9 C5): owns the [`CommandProcessor`], answers
/// [`ControlRequest`]s, publishes patches / history / status to the API ([`Outbound`]) and
/// forwards stream requests to the Preview thread.
pub struct ControlService {
    requests: Receiver<ControlRequest>,
    outbound: tokio::sync::mpsc::Sender<Outbound>,
    link: Arc<EngineLink>,
    processor: CommandProcessor,
    catalog: Arc<dyn NodeCatalog + Send + Sync>,
    host: Box<dyn ControlHost>,
    preview: Option<Sender<PreviewCmd>>,
    clients: HashMap<ClientId, ClientSession>,
    /// Outbound overflowed: send `doc.reset {reason: "lag"}` once there is room.
    lagged: bool,
    dirty: bool,
    last_status: Option<EngineStatus>,
    stop: bool,
    /// Replies of deferred `project.*` requests by host token.
    pending_projects: HashMap<u64, Option<ReplyTx>>,
    /// Tap-tempo estimator of `transport.tap_tempo` (05 §8.4): the estimate becomes a
    /// document tempo like `transport.set_bpm`.
    tap: lux_show::tap_tempo::TapTempo,
    /// Time base of the tap timestamps.
    tap_base: Instant,
    /// Number of the current tap-tempo run (one history entry per run, M1c-C1 §3.9).
    tap_run: u64,
    /// Shader file hot reload (02 §10.4); `None` if the watcher thread could not start.
    shaders: Option<crate::shader_watch::ShaderWatch>,
    /// Document rev the shader watch set was last synced at (`None` after a project request,
    /// which may move the project directory relative files resolve against).
    shaders_rev: Option<lux_core::DocRev>,
    /// Shader file edits the command layer rejected, per node (02 §10.4, §18 F3): the node keeps
    /// rendering its last good source, and `graph.diagnostics` reports the rejected edit's
    /// errors with their spans until the file compiles again, is reverted, or the node's
    /// source changes otherwise.
    shader_rejects: HashMap<(lux_core::id::GraphId, lux_core::id::NodeId), RejectedReload>,
    /// Open `node_tap` streams and their preview slots (01-10).
    node_taps: NodeTapRegistry,
    /// Track preview taps of `pixels` streams (E7, 07 §12.3).
    track_taps: TrackTapRegistry,
    /// Display name of each connected session (`Origin::user`, the hub's display name), for
    /// refusals that name who holds a resource (M1c-C1 X7).
    client_names: HashMap<ClientId, String>,
    /// The document as of the last check of the open taps' targets: a removed target is named
    /// from it in `stream.closed` (A2 deviation 12).
    tap_doc: Document,
    /// Open `telemetry_frames` streams (M1c-C1 X5).
    telemetry: super::telemetry_frames::TelemetryStreams,
}

/// Prepared shader types kept beyond the document's own (recent edits stay warm for undo).
const SHADER_CACHE_SLACK: usize = 64;

/// A shader file edit the command layer rejected (see `ControlService::shader_rejects`).
#[derive(Debug)]
struct RejectedReload {
    /// The node's source when the edit was rejected (the version that keeps running).
    last_good: String,
    /// The edit's errors, targeted at the node.
    diagnostics: Vec<lux_core::Diagnostic>,
}

/// The diagnostics of a rejected shader file edit: the reflection errors of `source` (with
/// their line / UTF-16 column spans), or the command error when reflection accepts it (a
/// params conflict), each marked as "last good version running" (02 §18 F3).
fn rejected_reload_diagnostics(
    graph: lux_core::id::GraphId,
    node: lux_core::id::NodeId,
    source: &str,
    command_error: &str,
) -> Vec<lux_core::Diagnostic> {
    let target = format!("/graphs/{graph}/nodes/{node}");
    let report = lux_graph::shader_node::reflect_source(source);
    let mut errors: Vec<lux_core::Diagnostic> = report
        .diagnostics
        .into_iter()
        .filter(lux_core::Diagnostic::is_error)
        .collect();
    if errors.is_empty() {
        errors.push(lux_core::Diagnostic::error(
            "E0701",
            command_error.to_owned(),
        ));
    }
    errors
        .into_iter()
        .map(|mut d| {
            d.message = format!(
                "shader file edit rejected, last good version running: {}",
                d.message
            );
            d.with_target(target.clone())
        })
        .collect()
}

impl std::fmt::Debug for ControlService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ControlService")
            .field("rev", &self.processor.doc().rev)
            .field("clients", &self.clients.len())
            .finish_non_exhaustive()
    }
}

impl ControlService {
    /// Create the service. `preview` is the Preview thread's command sender
    /// ([`crate::preview_bus::PreviewThread::sender`]), if previews are enabled.
    #[must_use]
    pub fn new(
        requests: Receiver<ControlRequest>,
        outbound: tokio::sync::mpsc::Sender<Outbound>,
        link: Arc<EngineLink>,
        processor: CommandProcessor,
        catalog: Arc<dyn NodeCatalog + Send + Sync>,
        host: Box<dyn ControlHost>,
        preview: Option<Sender<PreviewCmd>>,
    ) -> Self {
        link.publish_rev(processor.doc().rev);
        let tap_doc = processor.doc().clone();
        let mut service = Self {
            requests,
            outbound,
            link,
            processor,
            catalog,
            host,
            preview,
            clients: HashMap::new(),
            lagged: false,
            dirty: false,
            last_status: None,
            stop: false,
            pending_projects: HashMap::new(),
            tap: lux_show::tap_tempo::TapTempo::new(),
            tap_base: Instant::now(),
            tap_run: 0,
            shaders: crate::shader_watch::ShaderWatch::start()
                .map_err(|e| tracing::warn!("shader hot reload unavailable: {e}"))
                .ok(),
            shaders_rev: None,
            shader_rejects: HashMap::new(),
            node_taps: NodeTapRegistry::default(),
            track_taps: TrackTapRegistry::default(),
            client_names: HashMap::new(),
            telemetry: super::telemetry_frames::TelemetryStreams::default(),
            tap_doc,
        };
        // The hub replays the latest history state to every new subscriber; publish the boot
        // state (empty, or the recovered journal's) so a client never keeps a stale one from
        // an earlier engine across a restart.
        service.send_history();
        service
    }

    /// The processor (for the engine's own reads).
    #[must_use]
    pub const fn processor(&self) -> &CommandProcessor {
        &self.processor
    }

    /// Run until `sys.shutdown` or until every C5 sender is gone.
    pub fn run(mut self) {
        while self.poll(Duration::from_millis(10)) {}
    }

    /// Wait up to `timeout` for requests, process everything pending, then run the periodic
    /// work (txn / gesture expiry, host tick, status publication). Returns `false` once the
    /// service should stop.
    pub fn poll(&mut self, timeout: Duration) -> bool {
        match self.requests.recv_timeout(timeout) {
            Ok(req) => {
                self.handle(req);
                // Bounded drain so periodic work is not starved by a request flood.
                for _ in 0..1024 {
                    match self.requests.try_recv() {
                        Ok(req) => self.handle(req),
                        Err(_) => break,
                    }
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => self.stop = true,
        }
        let now = Instant::now();
        for o in self.processor.tick(now) {
            self.publish_outcome(&o);
        }
        self.host.tick(now);
        if self.telemetry.active() {
            let info = self.host.frame_telemetry_info();
            let host = &mut self.host;
            self.telemetry
                .pump(now, |out| host.drain_frame_stats(out), info);
            if !self.telemetry.active() {
                // Every subscriber's connection went away.
                let _ = self.host.set_frame_telemetry(false);
            }
        }
        self.reload_shaders(now);
        for (token, r) in self.host.project_poll(&mut self.processor) {
            let reply = self.pending_projects.remove(&token).flatten();
            let r = r.map(|done| self.project_done(done));
            if let Some(tx) = reply {
                // The requester may have gone away.
                let _ = tx.send(r);
            }
        }
        self.publish_status();
        if self.lagged {
            let rev = self.processor.doc().rev;
            if self
                .outbound
                .try_send(Outbound::DocReset { rev, reason: "lag" })
                .is_ok()
            {
                self.lagged = false;
            }
        }
        !self.stop
    }

    /// Applies changed shader files as `SetShaderSource` commands (02 §10.4). A source that
    /// does not validate is rejected by the command and the node keeps its last good one.
    fn reload_shaders(&mut self, now: Instant) {
        let Some(watch) = self.shaders.as_mut() else {
            return;
        };
        let rev = self.processor.doc().rev;
        if self.shaders_rev != Some(rev) {
            let root = self.host.project_root();
            watch.sync(self.processor.doc(), root.as_deref());
            self.shaders_rev = Some(rev);
        }
        for r in watch.reloads() {
            let doc = self.processor.doc();
            let current = crate::shader_watch::current_source(doc, r.graph, r.node);
            if current == Some(r.source.as_str()) {
                // Reverted to the running source: nothing to apply, nothing rejected.
                self.shader_rejects.remove(&(r.graph, r.node));
                continue;
            }
            let last_good = current.map(str::to_owned);
            let (graph, node) = (r.graph, r.node);
            let rejected_source = r.source.clone();
            let env = CommandEnvelope {
                client: ClientId::SYSTEM,
                seq: 0,
                commands: vec![lux_commands::Command::graph(
                    lux_commands::GraphCommand::SetShaderSource {
                        graph: r.graph,
                        node: r.node,
                        source: r.source,
                        // Reconcile the params with the new declarations (M1c-B1 §6).
                        params: None,
                    },
                )],
                label: Some("Reload shader".into()),
                undo: lux_commands::UndoPolicy::Record,
                group: None,
                base_rev: None,
                dry_run: false,
                force: false,
            };
            match self
                .processor
                .apply(env, &Origin::system(), self.catalog.as_ref(), false, now)
            {
                Ok(o) => {
                    self.shader_rejects.remove(&(graph, node));
                    self.publish_outcome(&o);
                }
                Err(e) => {
                    tracing::warn!("shader reload of node {node} rejected: {e}");
                    if let Some(last_good) = last_good {
                        let diagnostics = rejected_reload_diagnostics(
                            graph,
                            node,
                            &rejected_source,
                            &e.to_string(),
                        );
                        self.shader_rejects.insert(
                            (graph, node),
                            RejectedReload {
                                last_good,
                                diagnostics,
                            },
                        );
                    }
                }
            }
        }
    }

    /// The rejected shader file edits of `graph` that still apply (the node exists and still
    /// runs the source that was live when the edit was rejected).
    /// The backend of the installed epoch (CPU until a GPU epoch is installed), for the
    /// document-side graph checks (`graph.diagnostics`, `shader.status`).
    fn graph_backend(&self) -> lux_graph::caps::BackendKind {
        match self.status().backend.map(|b| b.kind) {
            Some(lux_api::proto::RenderBackendKind::Gpu) => lux_graph::caps::BackendKind::Gpu,
            _ => lux_graph::caps::BackendKind::Cpu,
        }
    }

    fn shader_reject_diagnostics(&self, graph: &str) -> Vec<lux_core::Diagnostic> {
        let Ok(gid) = graph.parse::<lux_core::id::GraphId>() else {
            return Vec::new();
        };
        let doc = self.processor.doc();
        let mut out: Vec<lux_core::Diagnostic> = Vec::new();
        let mut keys: Vec<_> = self
            .shader_rejects
            .keys()
            .filter(|(g, _)| *g == gid)
            .collect();
        keys.sort();
        for key in keys {
            let r = &self.shader_rejects[key];
            if crate::shader_watch::current_source(doc, key.0, key.1) == Some(r.last_good.as_str())
            {
                out.extend(r.diagnostics.iter().cloned());
            }
        }
        out
    }

    fn send(&mut self, msg: Outbound) {
        match self.outbound.try_send(msg) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => self.lagged = true,
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    }

    /// Bounds the prepared-shader caches (M1c-B1 audit): once they hold more than
    /// [`SHADER_CACHE_SLACK`] types beyond those the document uses, the unused ones are
    /// dropped (they are re-prepared from source if a later edit or undo brings them back).
    fn trim_shader_cache(&self) {
        use lux_graph::shader;
        if shader::cached_len() <= SHADER_CACHE_SLACK {
            return;
        }
        let used =
            shader::shader_type_refs(self.processor.doc().graphs.values().map(AsRef::as_ref));
        if shader::cached_len() > used.len() + SHADER_CACHE_SLACK {
            let dropped = shader::retain_types(|ty| used.contains(ty));
            tracing::debug!(dropped, kept = used.len(), "trimmed the shader type cache");
        }
    }

    fn publish_outcome(&mut self, o: &BatchOutcome) {
        self.trim_shader_cache();
        let doc_rev = self.processor.doc().rev;
        self.link.publish_rev(doc_rev);
        if let Some(p) = &o.patch {
            self.dirty = true;
            self.send(Outbound::Patch(Arc::new(p.clone())));
            self.close_vanished_streams(StreamClosedReason::TargetRemoved);
        }
        if o.history_changed {
            self.send_history();
        }
        self.host.on_batch(o, self.processor.doc());
        for path in &o.release {
            let _ = self.host.live(
                &Origin::system(),
                &LiveOp::ReleaseLive { path: path.clone() },
            );
        }
    }

    /// Ends the engine-side streams whose target left the document (A2 deviation 12): track
    /// taps of removed tracks and node taps of removed graphs, hosts or nodes. Each frees its
    /// preview slot, stops on the Preview thread and gets `stream.closed`, whose message names
    /// the target as it was before the change.
    fn close_vanished_streams(&mut self, reason: StreamClosedReason) {
        let doc = self.processor.doc().clone();
        let before = std::mem::replace(&mut self.tap_doc, doc.clone());
        if self.track_taps.bound() == 0 && self.node_taps.is_empty() {
            return;
        }
        let names = crate::names::Names::new(&before);
        let what = |name: String| match reason {
            StreamClosedReason::ProjectClosed => {
                format!("{} is not in the opened project", capitalized(&name))
            }
            _ => format!("{} was removed", capitalized(&name)),
        };
        let mut ended: Vec<(ClientId, StreamClosedMsg)> = Vec::new();
        for (client, stream_id, track) in self.track_taps.vanished(&doc) {
            self.track_taps.close(client, stream_id);
            ended.push((
                client,
                StreamClosedMsg {
                    stream_id,
                    kind: StreamKind::Pixels,
                    reason,
                    message: what(names.track(track)),
                },
            ));
        }
        let nodes = self.node_taps.vanished(&doc);
        for (client, stream_id, r) in &nodes {
            self.node_taps.close(*client, *stream_id);
            ended.push((
                *client,
                StreamClosedMsg {
                    stream_id: *stream_id,
                    kind: StreamKind::NodeTap,
                    reason,
                    message: what(names.node(r.graph, &r.at, r.document_node())),
                },
            ));
        }
        if !nodes.is_empty()
            && let Err(e) = self.host.set_node_taps(self.node_taps.requests())
        {
            tracing::warn!("node_tap slots not released: {e}");
        }
        for (client, msg) in ended {
            if let Err(e) = self.preview_cmd(PreviewCmd::Close {
                client,
                stream_id: msg.stream_id,
            }) {
                tracing::debug!(stream = msg.stream_id, "closing an ended stream: {e}");
            }
            self.send(Outbound::StreamClosed { client, msg });
        }
    }

    fn send_history(&mut self) {
        let h = self.processor.history();
        let top = h.top();
        let msg = Outbound::HistoryChanged {
            can_undo: h.can_undo(),
            can_redo: h.can_redo(),
            top_label: top.map(|e| e.label.clone()),
            top_origin: top.map(|e| e.origin.clone()),
        };
        self.send(msg);
    }

    fn status(&self) -> EngineStatus {
        let o = self.link.overrides.load();
        self.host.status(EngineStatus {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            project: None,
            doc_rev: self.processor.doc().rev,
            epoch: self.link.show_info().epoch,
            dirty: self.dirty,
            armed: o.armed,
            blackout: o.blackout,
            safe_mode: None,
            render_stalled: o.render_stalled_since.is_some(),
            compiling: false,
            render_hz: 0.0,
            backend: None,
            overlays: Vec::new(),
            show_lock: None,
            node_tap_stalls: Vec::new(),
            health_issues: Vec::new(),
        })
    }

    fn publish_status(&mut self) {
        let s = self.status();
        if self.last_status.as_ref() != Some(&s) {
            self.last_status = Some(s.clone());
            self.send(Outbound::Status(Arc::new(s)));
        }
    }

    fn applied(&mut self, r: Result<BatchOutcome, CmdError>) -> Result<ControlResponse, LuxError> {
        let o = r?;
        self.publish_outcome(&o);
        Ok(ControlResponse::Applied(o.result))
    }

    #[allow(clippy::too_many_lines)] // one arm per request kind
    fn handle(&mut self, req: ControlRequest) {
        let now = Instant::now();
        let client = req.client;
        if let Some(name) = &req.origin.user
            && self.client_names.get(&client).map(String::as_str) != Some(name.as_str())
        {
            self.client_names.insert(client, name.to_string());
        }
        let session = self.clients.get(&client).copied().unwrap_or_default();
        let fire_and_forget = req.reply.is_none();
        let catalog = self.catalog.clone();
        let r: Result<ControlResponse, LuxError> = match &req.body {
            RequestBody::Connected => {
                // A resumed session keeps its client id and its settings (mode, strict).
                self.clients.entry(client).or_default();
                Ok(ControlResponse::Empty)
            }
            RequestBody::SessionExpired => {
                self.clients.remove(&client);
                self.client_names.remove(&client);
                self.processor.forget_client(client);
                Ok(ControlResponse::Empty)
            }
            RequestBody::Disconnected => {
                // Session settings and the dedupe window stay until the session expires
                // (`SessionExpired`), so a resume within the keep window continues them.
                for o in self.processor.on_disconnect(client, now) {
                    self.publish_outcome(&o);
                }
                if let Some(p) = &self.preview {
                    let _ = p.try_send(PreviewCmd::CloseClient { client });
                }
                self.track_taps.close_client(client);
                if self.telemetry.active() {
                    self.telemetry.close_client(client);
                    if !self.telemetry.active() {
                        let _ = self.host.set_frame_telemetry(false);
                    }
                }
                if self.node_taps.close_client(client) > 0
                    && let Err(e) = self.host.set_node_taps(self.node_taps.requests())
                {
                    tracing::warn!("node_tap slots of a closed connection not released: {e}");
                }
                Ok(ControlResponse::Empty)
            }
            RequestBody::SessionSet { show_mode, strict } => {
                let s = self.clients.entry(client).or_default();
                if let Some(v) = show_mode {
                    s.show_mode = *v;
                }
                if let Some(v) = strict {
                    s.strict = *v;
                }
                Ok(ControlResponse::Empty)
            }
            RequestBody::Apply(env) => {
                if let Err(e) = lux_api::auth::authorize_commands(&req.grant, env.commands.iter()) {
                    req.respond(Err(e));
                    return;
                }
                let mut env = env.clone();
                env.client = client;
                // `AddShaderNode { file }`: read the file into `source` before the command is
                // applied, so the journal records a self-contained command (M1c-B1 §8).
                let root = self.host.project_root();
                if let Err(e) =
                    crate::shader_watch::resolve_shader_files(&mut env.commands, root.as_deref())
                {
                    req.respond(Err(e));
                    return;
                }
                let r =
                    self.processor
                        .apply(env, &req.origin, catalog.as_ref(), session.strict, now);
                self.applied(r)
            }
            RequestBody::Validate { commands, .. } => {
                let env = CommandEnvelope {
                    client,
                    seq: 0,
                    commands: commands.clone(),
                    label: None,
                    undo: lux_commands::UndoPolicy::default(),
                    group: None,
                    base_rev: None,
                    dry_run: true,
                    force: false,
                };
                match self
                    .processor
                    .apply(env, &req.origin, catalog.as_ref(), true, now)
                {
                    Ok(o) => Ok(ControlResponse::Json(serde_json::json!({
                        "ok": true,
                        "errors": [],
                        "diagnostics": o.result.diagnostics,
                        "dirty": dirty_names(&o.dirty),
                    }))),
                    Err(e) => {
                        let e = LuxError::from(e);
                        Ok(ControlResponse::Json(serde_json::json!({
                            "ok": false,
                            "errors": [e.to_rpc().data],
                            "diagnostics": [],
                            "dirty": [],
                        })))
                    }
                }
            }
            RequestBody::Undo { scope } => {
                let r = self
                    .processor
                    .undo(*scope, &req.origin, catalog.as_ref(), now);
                self.applied(r)
            }
            RequestBody::Redo => {
                let r = self.processor.redo(&req.origin, catalog.as_ref(), now);
                self.applied(r)
            }
            RequestBody::HistoryList { limit } => Ok(ControlResponse::History(
                self.processor.history().list(*limit as usize),
            )),
            RequestBody::HistoryJump { entry } => self.history_jump(*entry, &req.origin, now),
            RequestBody::TxnBegin { label } => Ok(ControlResponse::Txn(self.processor.txn_begin(
                client,
                label.clone(),
                now,
            ))),
            RequestBody::TxnCommit { txn } => {
                let r = self.processor.txn_commit(client, *txn);
                self.applied(r)
            }
            RequestBody::TxnAbort { txn } => self
                .processor
                .txn_abort(client, *txn, catalog.as_ref(), now)
                .map_err(LuxError::from)
                .map(|(report, o)| {
                    self.publish_outcome(&o);
                    ControlResponse::TxnAborted(report)
                }),
            RequestBody::GestureBegin(g) => self
                .processor
                .gesture_begin(client, g.clone())
                .map_err(LuxError::from)
                .map(|res| {
                    // One notice per path actually taken over, to the client that held it,
                    // with its own gesture id (01 §14.2).
                    for t in &res.taken {
                        self.send(Outbound::GesturePreempted {
                            client: t.client,
                            msg: GesturePreemptedMsg {
                                gesture: t.gesture.0,
                                path: t.path.as_str().to_owned(),
                                by: client.0,
                                // The hub fills in the holder's display name.
                                by_name: String::new(),
                            },
                        });
                    }
                    ControlResponse::Gesture(res)
                }),
            RequestBody::GestureAbandon { gesture } => self
                .processor
                .gesture_abandon(client, *gesture)
                .map_err(LuxError::from)
                .map(|o| {
                    self.publish_outcome(&o);
                    ControlResponse::Empty
                }),
            RequestBody::Clip(c) => self.clip(&req.origin, c),
            RequestBody::GestureEnd(g) => {
                match self
                    .processor
                    .gesture_end(&req.origin, g.clone(), catalog.as_ref(), now)
                {
                    Ok((outcome, release)) => {
                        for path in release {
                            let _ = self.host.live(&req.origin, &LiveOp::ReleaseLive { path });
                        }
                        Ok(match outcome {
                            Some(o) => {
                                self.publish_outcome(&o);
                                ControlResponse::Applied(o.result)
                            }
                            None => ControlResponse::Empty,
                        })
                    }
                    Err(e) => Err(e.into()),
                }
            }
            RequestBody::Live(op) => self.live(&req.origin, op, fire_and_forget),
            RequestBody::LiveMany(ops) => {
                let mut first_err = None;
                for op in ops {
                    if let Err(e) = self.live(&req.origin, op, fire_and_forget) {
                        first_err.get_or_insert(e);
                    }
                }
                first_err.map_or(Ok(ControlResponse::Empty), Err)
            }
            RequestBody::Snapshot { paths } => {
                let doc = self.processor.doc();
                let value = match paths {
                    None => lux_commands::view::snapshot(doc),
                    Some(ps) => {
                        let mut m = serde_json::Map::new();
                        for p in ps {
                            if let Ok(v) = lux_commands::view::get(doc, p, None) {
                                m.insert(p.to_string(), v);
                            }
                        }
                        Value::Object(m)
                    }
                };
                Ok(ControlResponse::Doc {
                    rev: doc.rev,
                    value,
                })
            }
            RequestBody::Get { path, depth } => {
                let doc = self.processor.doc();
                lux_commands::view::get(doc, path, *depth)
                    .map(|value| ControlResponse::Doc {
                        rev: doc.rev,
                        value,
                    })
                    .map_err(|_| LuxError::NotFound {
                        what: "path".to_owned(),
                        id: path.to_string(),
                    })
            }
            RequestBody::Query(q) => query(self.processor.doc(), q).map(ControlResponse::Json),
            RequestBody::ParamsList { prefix, live_only } => self
                .host
                .params_list(self.processor.doc(), prefix.as_deref(), *live_only)
                .map(ControlResponse::Json),
            RequestBody::Status => Ok(ControlResponse::Status(Box::new(self.status()))),
            RequestBody::GraphTypes(p) => self
                .host
                .graph_types(self.processor.doc(), p)
                .map(ControlResponse::Json),
            RequestBody::GraphDiagnostics(p) => {
                let backend = self.graph_backend();
                let mut extra = self.shader_reject_diagnostics(&p.graph);
                if let Ok(gid) = p.graph.parse::<lux_core::id::GraphId>() {
                    extra.extend(self.host.show_node_diagnostics(gid));
                }
                crate::graph_fixes::graph_diagnostics(self.processor.doc(), p, backend, &extra)
                    .map(ControlResponse::Json)
            }
            RequestBody::GraphNodeTypes(p) => {
                crate::graph_fixes::node_types(self.processor.doc(), p).map(ControlResponse::Json)
            }
            RequestBody::ShaderReflect(p) => {
                // An editor reflects as the user types: each new source is prepared (and
                // cached) without a document change, so the bound is applied here too.
                let r = crate::graph_fixes::shader_reflect(p).map(ControlResponse::Json);
                self.trim_shader_cache();
                r
            }
            RequestBody::ShaderStatus(p) => {
                let backend = self.graph_backend();
                let mut build = self.shader_reject_diagnostics(&p.graph);
                if let Ok(gid) = p.graph.parse::<lux_core::id::GraphId>() {
                    build.extend(self.host.show_node_diagnostics(gid));
                }
                let r = crate::graph_fixes::shader_status(self.processor.doc(), p, backend, &build)
                    .map(ControlResponse::Json);
                // Reflecting stored sources may prepare types the document no longer uses.
                self.trim_shader_cache();
                r
            }
            RequestBody::ShaderEnable(p) => self.host.shader_enable(&p.ty).and_then(|was| {
                serde_json::to_value(lux_api::proto::ShaderEnableResult { was_suspect: was })
                    .map(ControlResponse::Json)
                    .map_err(LuxError::internal)
            }),
            RequestBody::GpuRetry => self.host.gpu_retry().and_then(|r| {
                let result = match r {
                    Ok(()) => lux_api::proto::GpuRetryResult {
                        started: true,
                        detail: "creating a GPU device in the background".to_owned(),
                    },
                    Err(detail) => lux_api::proto::GpuRetryResult {
                        started: false,
                        detail,
                    },
                };
                serde_json::to_value(result)
                    .map(ControlResponse::Json)
                    .map_err(LuxError::internal)
            }),
            RequestBody::PixelGeometry(p) => self
                .host
                .pixel_geometry(self.processor.doc(), p)
                .map(ControlResponse::Bytes),
            RequestBody::Stage(q) => self.host.stage_query(self.processor.doc(), q),
            RequestBody::WireByte(p) => {
                let r = self.host.wire_byte(p).map(|()| ControlResponse::Empty);
                self.publish_status();
                r
            }
            RequestBody::ColorOrderApply(p) => {
                match self.host.color_order_apply(self.processor.doc(), p) {
                    Ok((label, commands)) => {
                        if let Err(e) =
                            lux_api::auth::authorize_commands(&req.grant, commands.iter())
                        {
                            req.respond(Err(e));
                            return;
                        }
                        let env = CommandEnvelope {
                            client,
                            seq: p.seq,
                            commands,
                            label: Some(label),
                            undo: lux_commands::UndoPolicy::default(),
                            group: None,
                            base_rev: None,
                            dry_run: false,
                            force: false,
                        };
                        let r = self.processor.apply(
                            env,
                            &req.origin,
                            catalog.as_ref(),
                            session.strict,
                            now,
                        );
                        self.applied(r)
                    }
                    Err(e) => Err(e),
                }
            }
            RequestBody::AssetImport {
                staged,
                name,
                sha256,
                mime,
            } => self
                .host
                .asset_import(staged, name, sha256, mime.as_deref())
                .map(ControlResponse::Json),
            RequestBody::Project(p) => {
                match self.host.project_start(p.clone(), &mut self.processor) {
                    Ok(ProjectStart::Done(done)) => Ok(self.project_done(*done)),
                    Ok(ProjectStart::Pending(token)) => {
                        self.pending_projects.insert(token, req.reply);
                        return;
                    }
                    Err(e) => Err(e),
                }
            }
            RequestBody::StreamOpen {
                stream_id,
                spec,
                sink,
            } => self.stream_open(client, *stream_id, spec, sink.clone()),
            RequestBody::StreamUpdate {
                stream_id,
                rate_hz,
                params,
                ..
            } if self.telemetry.contains(client, *stream_id) => params
                .as_ref()
                .map(super::telemetry_frames::parse_params)
                .transpose()
                .map(|p| {
                    self.telemetry.update(client, *stream_id, *rate_hz, p);
                    ControlResponse::Empty
                }),
            RequestBody::StreamUpdate {
                stream_id,
                force_keyframe,
                rate_hz,
                params,
            } => {
                let node_tap = self.node_taps.get(client, *stream_id).is_some();
                let retarget = match params {
                    Some(p) if node_tap => self.node_tap_retarget(client, *stream_id, p),
                    _ => Ok(()),
                };
                let params = if node_tap {
                    Ok(None)
                } else {
                    params
                        .clone()
                        .map(serde_json::from_value::<PixelsStreamParams>)
                        .transpose()
                        .map_err(LuxError::invalid_params)
                        .and_then(|p| {
                            p.map(|p| self.track_tap_params(client, *stream_id, p))
                                .transpose()
                        })
                };
                retarget.and(params).and_then(|params| {
                    self.preview_cmd(PreviewCmd::Update {
                        client,
                        stream_id: *stream_id,
                        force_keyframe: *force_keyframe,
                        rate_hz: *rate_hz,
                        params,
                    })
                })
            }
            RequestBody::StreamClose { stream_id }
                if self.telemetry.contains(client, *stream_id) =>
            {
                self.telemetry.close(client, *stream_id);
                if !self.telemetry.active() {
                    let _ = self.host.set_frame_telemetry(false);
                }
                Ok(ControlResponse::Empty)
            }
            RequestBody::StreamClose { stream_id } => {
                self.track_taps.close(client, *stream_id);
                if self.node_taps.close(client, *stream_id).is_some()
                    && let Err(e) = self.host.set_node_taps(self.node_taps.requests())
                {
                    tracing::warn!("node_tap slot not released: {e}");
                }
                self.preview_cmd(PreviewCmd::Close {
                    client,
                    stream_id: *stream_id,
                })
            }
            RequestBody::TestPattern(p) => {
                let r = self.host.test_pattern(p).map(|()| ControlResponse::Empty);
                self.publish_status();
                r
            }
            RequestBody::Identify(p) => {
                let r = self.host.identify(p).map(|()| ControlResponse::Empty);
                self.publish_status();
                r
            }
            RequestBody::Patch(q) => self
                .host
                .patch_query(self.processor.doc(), q)
                .map(ControlResponse::Json),
            RequestBody::PatchFix(p) => match self.host.patch_fix(p) {
                Ok((label, commands)) => {
                    if let Err(e) = lux_api::auth::authorize_commands(&req.grant, commands.iter()) {
                        req.respond(Err(e));
                        return;
                    }
                    let env = CommandEnvelope {
                        client,
                        seq: p.seq,
                        commands,
                        label: Some(label),
                        undo: lux_commands::UndoPolicy::default(),
                        group: None,
                        base_rev: None,
                        dry_run: false,
                        force: false,
                    };
                    let r = self.processor.apply(
                        env,
                        &req.origin,
                        catalog.as_ref(),
                        session.strict,
                        now,
                    );
                    self.applied(r)
                }
                Err(e) => Err(e),
            },
            RequestBody::Shutdown => {
                self.host.shutdown();
                self.stop = true;
                Ok(ControlResponse::Empty)
            }
            _ => Err(unavailable("request")),
        };
        if fire_and_forget && let Err(error) = &r {
            let (method, path) = describe(&req.body);
            self.send(Outbound::ClientError {
                client,
                method,
                path,
                error: error.clone(),
            });
        }
        req.respond(r);
    }

    fn live(
        &mut self,
        origin: &Origin,
        op: &LiveOp,
        _fire_and_forget: bool,
    ) -> Result<ControlResponse, LuxError> {
        let ov = &self.link.overrides;
        match op {
            // A preempted gesture's later values are ignored (01 §14.2).
            LiveOp::SetLive { path, .. } | LiveOp::SetLiveNormalized { path, .. }
                if self.processor.live_owned_by_other(path, origin.client) =>
            {
                return Ok(ControlResponse::Empty);
            }
            LiveOp::Output(o) => {
                match o {
                    OutputOp::Arm => ov.set_armed(true),
                    OutputOp::Disarm => ov.set_armed(false),
                    OutputOp::Blackout { on } => {
                        ov.set_blackout(*on);
                        if *on {
                            self.host.overlays_cleared();
                        }
                    }
                    OutputOp::Freeze { on } => ov.set_freeze(*on),
                    OutputOp::MasterDim { level } => ov.set_master_dim(*level),
                    _ => return Err(unavailable("output op")),
                }
                self.publish_status();
                return Ok(ControlResponse::Empty);
            }
            // The tempo is document state (`/project/settings/bpm`, undoable and saved): the
            // command's batch reaches Render through `ControlHost::on_batch`.
            LiveOp::Transport(TransportOp::SetBpm { bpm }) => {
                return self.set_doc_bpm(origin, *bpm, None);
            }
            LiveOp::Transport(TransportOp::TapTempo) => {
                let t = lux_core::MonoNs(
                    u64::try_from(self.tap_base.elapsed().as_nanos()).unwrap_or(u64::MAX),
                );
                let bpm = self.tap.tap(t);
                if self.tap.taps() == 1 {
                    // The tap started a new run (first tap, or a restart after a pause).
                    self.tap_run = self.tap_run.wrapping_add(1);
                }
                return match bpm {
                    Some(bpm) => self.set_doc_bpm(origin, bpm, Some(self.tap_run)),
                    None => Ok(ControlResponse::Empty),
                };
            }
            LiveOp::Panic => {
                // Panic: dark now, and every live override released (01 §16.2).
                ov.set_blackout(true);
                let _ = self
                    .host
                    .live(origin, &LiveOp::ReleaseAllLive { scope: None });
                // Render: release live values, reset node state, clear the overlay (01 §16.3).
                let panic = self.host.live(origin, &LiveOp::Panic);
                self.host.overlays_cleared();
                self.publish_status();
                return panic.map(|()| ControlResponse::Empty).or_else(|e| match e {
                    // Hosts without Render (tests) still black out.
                    LuxError::MethodNotFound { .. } => Ok(ControlResponse::Empty),
                    other => Err(other),
                });
            }
            _ => {}
        }
        self.host.live(origin, op).map(|()| ControlResponse::Empty)
    }

    /// `clip.launch` / `clip.stop` (01 §10.3, 05-14): validated against the document, then
    /// issued as a live set of the track's launch slot `/tracks/{t}/session/slot` (requested
    /// slot + 1, 0 = stop), so the show lock treats it like any live operation.
    fn clip(
        &mut self,
        origin: &Origin,
        req: &lux_api::control::ClipRequest,
    ) -> Result<ControlResponse, LuxError> {
        use lux_api::control::ClipRequest;
        let doc = self.processor.doc();
        let mut sets: Vec<(lux_core::id::TrackId, u32)> = Vec::new();
        let mut quantize = None;
        match req {
            ClipRequest::Launch { track, slot } => {
                let t = launchable_track(doc, *track)?;
                let s =
                    t.clip_slots
                        .get(*slot as usize)
                        .ok_or_else(|| LuxError::InvalidParams {
                            message: format!(
                                "track {:?} has {} clip slots; slot {} does not exist",
                                t.name.as_str(),
                                t.clip_slots.len(),
                                u64::from(*slot) + 1
                            ),
                            path: Some("slot".to_owned()),
                        })?;
                if s.clip.is_none() && !s.has_stop {
                    return Err(LuxError::InvalidParams {
                        message: format!(
                            "slot {} of track {:?} is empty and has no stop button",
                            u64::from(*slot) + 1,
                            t.name.as_str()
                        ),
                        path: Some("slot".to_owned()),
                    });
                }
                quantize = Some(
                    t.launch_quantize
                        .unwrap_or(doc.mixer.session.launch_quantize),
                );
                sets.push((*track, slot.saturating_add(1)));
            }
            ClipRequest::Stop { track: Some(track) } => {
                let t = launchable_track(doc, *track)?;
                quantize = Some(
                    t.launch_quantize
                        .unwrap_or(doc.mixer.session.launch_quantize),
                );
                sets.push((*track, 0));
            }
            ClipRequest::Stop { track: None } => {
                for (id, t) in &doc.mixer.tracks {
                    if matches!(t.kind, lux_model::doc::mixer::TrackKind::Content)
                        && !t.clip_slots.is_empty()
                    {
                        sets.push((*id, 0));
                    }
                }
                // Stopping several tracks: each stops on its own grid; no single prediction.
                if sets.len() == 1
                    && let Some(t) = doc.mixer.tracks.get(&sets[0].0)
                {
                    quantize = Some(
                        t.launch_quantize
                            .unwrap_or(doc.mixer.session.launch_quantize),
                    );
                }
            }
        }
        for (track, value) in sets {
            let path = lux_model::ParamPath::new(&format!("/tracks/{track}/session/slot"))
                .map_err(LuxError::internal)?;
            self.live(
                origin,
                &LiveOp::SetLive {
                    path,
                    value: Value::from(value),
                    smoothing_ms: None,
                },
                false,
            )?;
        }
        let scheduled_at_beats = quantize.and_then(|q| {
            let ts = lux_show::transport::TimeSig::COMMON;
            let grid = q.grid_beats(ts.num, ts.den)?;
            let beat = self.link.readback().map_or(0.0, |rb| rb.transport.beat);
            Some(((beat / grid) - 1.0e-9).ceil() * grid)
        });
        Ok(ControlResponse::Json(
            serde_json::to_value(lux_api::proto::ClipLaunchResult { scheduled_at_beats })
                .map_err(LuxError::internal)?,
        ))
    }

    /// Writes `bpm` to `/project/settings/bpm` as one undoable command from `origin`.
    /// Sets `/project/settings/bpm`. The tempos of one tap run (`tap_run`) merge into one
    /// history entry "Tap tempo" whose undo restores the tempo before the run (M1c-C1 §3.9):
    /// they share an undo group of the tapping client, a gesture id outside the range clients
    /// use ([`TAP_RUN_GROUP`]).
    fn set_doc_bpm(
        &mut self,
        origin: &Origin,
        bpm: f64,
        tap_run: Option<u64>,
    ) -> Result<ControlResponse, LuxError> {
        if !bpm.is_finite() {
            return Err(LuxError::invalid_params("bpm must be a finite number"));
        }
        let bpm = lux_show::transport::clamp_bpm(bpm);
        if self.processor.doc().project.settings.bpm == bpm {
            return Ok(ControlResponse::Empty);
        }
        let env = CommandEnvelope {
            client: origin.client,
            seq: 0,
            commands: vec![lux_commands::Command::Project(
                lux_commands::ProjectCommand::SetSettings {
                    patch: serde_json::json!({ "bpm": bpm }),
                },
            )],
            label: Some(
                if tap_run.is_some() {
                    "Tap tempo"
                } else {
                    "Set tempo"
                }
                .to_owned(),
            ),
            undo: lux_commands::UndoPolicy::default(),
            group: tap_run.map(|run| {
                lux_commands::GroupRef::Gesture(lux_commands::GestureId(TAP_RUN_GROUP | run))
            }),
            base_rev: None,
            dry_run: false,
            force: false,
        };
        let catalog = self.catalog.clone();
        let r = self
            .processor
            .apply(env, origin, catalog.as_ref(), false, Instant::now());
        self.applied(r).map(|_| ControlResponse::Empty)
    }

    fn history_jump(
        &mut self,
        entry: lux_commands::UndoEntryId,
        origin: &Origin,
        now: Instant,
    ) -> Result<ControlResponse, LuxError> {
        let items = self.processor.history().list(usize::MAX);
        let Some(target) = items.iter().find(|i| i.id == entry) else {
            return Err(LuxError::NotFound {
                what: "history entry".to_owned(),
                id: entry.0.to_string(),
            });
        };
        let redo = target.redo;
        let catalog = self.catalog.clone();
        let mut last = None;
        for _ in 0..items.len() {
            if self.processor.history().top().map(|e| e.id) == Some(entry) {
                break;
            }
            let r = if redo {
                self.processor.redo(origin, catalog.as_ref(), now)
            } else {
                self.processor.undo(
                    lux_commands::undo::UndoScope::Global,
                    origin,
                    catalog.as_ref(),
                    now,
                )
            };
            let o = r?;
            self.publish_outcome(&o);
            last = Some(o.result);
        }
        Ok(ControlResponse::Applied(last.unwrap_or_else(|| {
            lux_commands::ApplyResult {
                rev: self.processor.doc().rev,
                ..lux_commands::ApplyResult::default()
            }
        })))
    }

    /// Publishes the effects of a finished `project.*` request and returns its reply.
    fn project_done(&mut self, done: ProjectDone) -> ControlResponse {
        // Open / save-as may move the project directory: resolve shader files again.
        self.shaders_rev = None;
        if done.doc_replaced {
            self.shader_rejects.clear();
        }
        if done.doc_replaced {
            let rev = self.processor.doc().rev;
            self.link.publish_rev(rev);
            self.dirty = false;
            self.send(Outbound::DocReset {
                rev,
                reason: "project_open",
            });
            self.send_history();
            self.close_vanished_streams(StreamClosedReason::ProjectClosed);
        }
        if let Some(report) = done.saved {
            self.dirty = false;
            self.send(Outbound::Saved(report));
        }
        self.publish_status();
        done.response
    }

    /// Marks the document as changed since the last save (recovered from autosave).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    fn preview_cmd(&self, cmd: PreviewCmd) -> Result<ControlResponse, LuxError> {
        let p = self
            .preview
            .as_ref()
            .ok_or_else(|| unavailable("pixel preview"))?;
        p.try_send(cmd).map_err(|_| LuxError::busy(50))?;
        Ok(ControlResponse::Empty)
    }

    fn stream_open(
        &mut self,
        client: ClientId,
        stream_id: u16,
        spec: &lux_api::control::StreamSpec,
        sink: lux_api::control::StreamSink,
    ) -> Result<ControlResponse, LuxError> {
        match spec.kind {
            StreamKind::Pixels => {
                let params: PixelsStreamParams = if spec.params.is_null() {
                    PixelsStreamParams::default()
                } else {
                    serde_json::from_value(spec.params.clone()).map_err(LuxError::invalid_params)?
                };
                let params = self.track_tap_params(client, stream_id, params)?;
                let opened = self.preview_cmd(PreviewCmd::Open {
                    client,
                    stream_id,
                    params,
                    rate_hz: spec.rate_hz,
                    sink,
                });
                if opened.is_err() {
                    self.track_taps.close(client, stream_id);
                }
                opened
            }
            StreamKind::NodeTap => {
                let tap = ParsedTap::parse(&spec.params)?;
                let request = self.node_tap_bind(client, stream_id, &tap)?;
                let opened = self.preview_cmd(PreviewCmd::OpenNodeTap {
                    client,
                    stream_id,
                    slot: request.slot,
                    generation: request.generation,
                    view: tap.view,
                    rate_hz: spec.rate_hz,
                    sink,
                });
                match opened {
                    Ok(_) => Ok(ControlResponse::StreamOpened { stream_id }),
                    Err(e) => {
                        self.node_tap_unbind(client, stream_id);
                        Err(e)
                    }
                }
            }
            StreamKind::Telemetry => {
                let params = super::telemetry_frames::parse_params(&spec.params)?;
                self.host.set_frame_telemetry(true)?;
                self.telemetry.open(
                    client,
                    stream_id,
                    params,
                    spec.rate_hz,
                    sink,
                    Instant::now(),
                );
                Ok(ControlResponse::StreamOpened { stream_id })
            }
            _ => Err(unavailable(&format!("{:?} streams", spec.kind))),
        }
    }

    /// Binds a `tap: "track"` stream to a track preview slot (E7) and returns its params with
    /// `track` naming that slot; other taps release any slot the stream held. The binding
    /// reaches the Preview thread before the stream's open/update.
    fn track_tap_params(
        &mut self,
        client: ClientId,
        stream_id: u16,
        mut params: PixelsStreamParams,
    ) -> Result<PixelsStreamParams, LuxError> {
        if !is_track_tap(&params) {
            self.track_taps.close(client, stream_id);
            return Ok(params);
        }
        if self.preview.is_none() {
            return Err(unavailable("pixel preview"));
        }
        let track = resolve_track(self.processor.doc(), &params)?;
        let doc = self.processor.doc();
        let names = crate::names::Names::new(doc);
        let grant = self
            .track_taps
            .open(client, stream_id, track, &|t| names.track(t))?;
        if let Err(e) = self.preview_cmd(PreviewCmd::BindTrack {
            slot: grant.slot,
            binding: grant.binding,
        }) {
            self.track_taps.close(client, stream_id);
            return Err(e);
        }
        params.track = Some(grant.slot);
        Ok(params)
    }

    /// Validates `tap`, binds it to a preview slot for `(client, stream_id)` and hands the
    /// open set to the host (01-10). On failure nothing stays bound for the stream.
    fn node_tap_bind(
        &mut self,
        client: ClientId,
        stream_id: u16,
        tap: &ParsedTap,
    ) -> Result<NodeTapRequest, LuxError> {
        if self.preview.is_none() {
            return Err(unavailable("node_tap streams (no preview thread)"));
        }
        self.host.check_node_tap(self.processor.doc(), tap)?;
        let names = &self.client_names;
        let name_of = |c: ClientId| {
            names
                .get(&c)
                .cloned()
                .unwrap_or_else(|| format!("client {}", c.0))
        };
        let request = self.node_taps.open(client, stream_id, tap, &name_of)?;
        if let Err(e) = self.host.set_node_taps(self.node_taps.requests()) {
            self.node_tap_unbind(client, stream_id);
            return Err(e);
        }
        Ok(request)
    }

    /// Frees the slot of `(client, stream_id)` and tells the host.
    fn node_tap_unbind(&mut self, client: ClientId, stream_id: u16) {
        if self.node_taps.close(client, stream_id).is_some()
            && let Err(e) = self.host.set_node_taps(self.node_taps.requests())
        {
            tracing::warn!("node_tap slot not released: {e}");
        }
    }

    /// `stream.update {params}` of a `node_tap` stream: a new target (or view) keeps the
    /// stream and its slot with a new generation.
    fn node_tap_retarget(
        &mut self,
        client: ClientId,
        stream_id: u16,
        params: &Value,
    ) -> Result<(), LuxError> {
        let tap = ParsedTap::parse(params)?;
        let request = self.node_tap_bind(client, stream_id, &tap)?;
        self.preview_cmd(PreviewCmd::RetargetNodeTap {
            client,
            stream_id,
            slot: request.slot,
            generation: request.generation,
            view: tap.view,
        })
        .map(|_| ())
    }
}

/// Undo-group gesture ids of tap-tempo runs: the run number with the top bit set, a range the
/// Studio's gesture counters never reach, so a run does not merge into a client's gesture.
const TAP_RUN_GROUP: u64 = 1 << 63;

/// `name` with its first letter in upper case (`track "Glow"` → `Track "Glow"`).
fn capitalized(name: &str) -> String {
    let mut c = name.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The content track `id` with clip slots (`NotFound` / `InvalidParams` naming `track`).
fn launchable_track(
    doc: &Document,
    id: lux_core::id::TrackId,
) -> Result<&lux_model::doc::mixer::Track, LuxError> {
    let t = doc
        .mixer
        .tracks
        .get(&id)
        .ok_or_else(|| LuxError::NotFound {
            what: "track".to_owned(),
            id: id.to_string(),
        })?;
    if !matches!(t.kind, lux_model::doc::mixer::TrackKind::Content) {
        return Err(LuxError::InvalidParams {
            message: format!(
                "track {:?} is a group track; only content tracks launch clips",
                t.name.as_str()
            ),
            path: Some("track".to_owned()),
        });
    }
    if t.clip_slots.is_empty() {
        return Err(LuxError::InvalidParams {
            message: format!("track {:?} has no clip slots", t.name.as_str()),
            path: Some("track".to_owned()),
        });
    }
    Ok(t)
}

/// `(method, path)` of a fire-and-forget request, for `client.error`.
fn describe(body: &RequestBody) -> (&'static str, Option<String>) {
    match body {
        RequestBody::Live(op) => ("live.set", live_path(op)),
        RequestBody::LiveMany(ops) => ("live.set", ops.first().and_then(live_path)),
        RequestBody::StreamOpen { .. } => ("stream.open", None),
        RequestBody::StreamUpdate { .. } => ("stream.update", None),
        RequestBody::StreamClose { .. } => ("stream.close", None),
        _ => ("request", None),
    }
}

fn live_path(op: &LiveOp) -> Option<String> {
    match op {
        LiveOp::SetLive { path, .. }
        | LiveOp::SetLiveNormalized { path, .. }
        | LiveOp::ReleaseLive { path }
        | LiveOp::Trigger { path } => Some(path.as_str().to_owned()),
        _ => None,
    }
}

fn dirty_names(d: &lux_model::DirtySet) -> Vec<String> {
    let mut out = Vec::new();
    if d.needs_compile() {
        out.push("compile".to_owned());
    }
    if !d.value_updates.is_empty() {
        out.push("values".to_owned());
    }
    if !d.graphs.is_empty() {
        out.push("graphs".to_owned());
    }
    if !d.props.is_empty() || !d.controllers.is_empty() {
        out.push("stage".to_owned());
    }
    out
}

/// `doc.query` (01 §10.6): the items of the collection at `from` (array elements or object
/// members), optionally filtered by one predicate on a field (a `/`-separated path inside the
/// item), projected to `fields`, paged by `limit` / `cursor` (an opaque offset).
fn query(doc: &Document, q: &lux_api::proto::Query) -> Result<Value, LuxError> {
    use lux_api::proto::PredicateOp as Op;
    let from = DocPath::parse(&q.from).map_err(LuxError::invalid_params)?;
    let coll = lux_commands::view::get(doc, &from, None).map_err(|_| LuxError::NotFound {
        what: "path".to_owned(),
        id: q.from.clone(),
    })?;
    let base = q.from.trim_end_matches('/');
    let items: Vec<(String, Value)> = match coll {
        Value::Array(a) => a
            .into_iter()
            .enumerate()
            .map(|(i, v)| (format!("{base}/{i}"), v))
            .collect(),
        Value::Object(m) => m
            .into_iter()
            .map(|(k, v)| (format!("{base}/{k}"), v))
            .collect(),
        _ => {
            return Err(LuxError::invalid_params(
                "`from` must name an array or object",
            ));
        }
    };
    let field = |v: &Value, f: &str| -> Value {
        let ptr = format!("/{}", f.trim_start_matches('/'));
        v.pointer(&ptr).cloned().unwrap_or(Value::Null)
    };
    let matches = |v: &Value| -> bool {
        let Some(p) = &q.filter else { return true };
        let x = field(v, &p.field);
        let num = |a: &Value| a.as_f64();
        match p.op {
            Op::Eq => x == p.value,
            Op::Ne => x != p.value,
            Op::Lt => matches!((num(&x), num(&p.value)), (Some(a), Some(b)) if a < b),
            Op::Gt => matches!((num(&x), num(&p.value)), (Some(a), Some(b)) if a > b),
            Op::Contains => match (&x, &p.value) {
                (Value::String(s), Value::String(t)) => s.contains(t.as_str()),
                (Value::Array(a), v) => a.contains(v),
                _ => false,
            },
            Op::HasTag => field(v, "tags")
                .as_array()
                .is_some_and(|tags| tags.contains(&p.value)),
            Op::Matches => match (&x, &p.value) {
                (Value::String(s), Value::String(pat)) => glob_match(pat, s),
                _ => false,
            },
        }
    };
    let offset: usize = q
        .cursor
        .as_deref()
        .map(str::parse)
        .transpose()
        .map_err(|_| LuxError::invalid_params("bad cursor"))?
        .unwrap_or(0);
    let limit = q.limit.map_or(1000, |l| l as usize).min(10_000);
    let filtered: Vec<(String, Value)> = items.into_iter().filter(|(_, v)| matches(v)).collect();
    let total = filtered.len();
    let page: Vec<Value> = filtered
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|(path, v)| {
            let value = match &q.fields {
                None => v,
                Some(fs) => Value::Object(fs.iter().map(|f| (f.clone(), field(&v, f))).collect()),
            };
            serde_json::json!({ "path": path, "value": value })
        })
        .collect();
    let next = offset + page.len();
    let mut out = serde_json::json!({ "rev": doc.rev.0, "items": page });
    if next < total {
        out["cursor"] = Value::from(next.to_string());
    }
    Ok(out)
}

/// `*` / `?` glob.
fn glob_match(pat: &str, s: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), s.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(sp) = star {
            pi = sp + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod control_service_tests {
    #![allow(clippy::unwrap_used)]

    use lux_api::auth::{Role, RoleGrant};
    use lux_api::control::ReplyTx;
    use lux_commands::ClientId;
    use lux_core::rt::event::ClientKind;
    use serde_json::json;

    use super::*;
    use crate::service::RegistryCatalog;
    use lux_graph::NodeRegistry;

    struct Rig {
        svc: ControlService,
        link: Arc<EngineLink>,
        out: tokio::sync::mpsc::Receiver<Outbound>,
    }

    fn rig() -> Rig {
        let overrides = Arc::new(lux_core::rt::OutputOverrides::default());
        let (link, rx, out_tx) = EngineLink::new(overrides);
        let out = link.take_outbound().unwrap();
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let doc = lux_model::load_project(&root).unwrap().document;
        let processor = CommandProcessor::new(
            doc,
            lux_commands::ProcessorConfig::default(),
            lux_core::IdGen::deterministic(1, 0),
        );
        let catalog = Arc::new(RegistryCatalog(Arc::new(NodeRegistry::builtin())));
        let svc = ControlService::new(
            rx,
            out_tx,
            link.clone(),
            processor,
            catalog,
            Box::new(NullHost),
            None,
        );
        Rig { svc, link, out }
    }

    fn req(
        client: u32,
        body: RequestBody,
    ) -> (
        ControlRequest,
        tokio::sync::oneshot::Receiver<Result<ControlResponse, LuxError>>,
    ) {
        let (tx, rx): (ReplyTx, _) = tokio::sync::oneshot::channel();
        (
            ControlRequest {
                client: ClientId(client),
                origin: Origin {
                    client: ClientId(client),
                    kind: ClientKind::Studio,
                    user: None,
                    session: None,
                },
                grant: Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
                body,
                reply: Some(tx),
            },
            rx,
        )
    }

    fn call(r: &mut Rig, client: u32, body: RequestBody) -> Result<ControlResponse, LuxError> {
        let (q, mut rx) = req(client, body);
        r.link.control().try_send(q).unwrap();
        assert!(r.svc.poll(Duration::from_millis(100)));
        rx.try_recv().unwrap()
    }

    #[test]
    fn a_new_service_publishes_its_history_state() {
        let mut r = rig();
        match r.out.try_recv() {
            Ok(Outbound::HistoryChanged {
                can_undo,
                can_redo,
                top_label,
                ..
            }) => {
                assert!(!can_undo && !can_redo);
                assert_eq!(top_label, None);
            }
            other => panic!("expected the boot history state, got {other:?}"),
        }
    }

    #[test]
    fn apply_publishes_patch_history_and_status() {
        let mut r = rig();
        call(&mut r, 2, RequestBody::Connected).unwrap();
        while r.out.try_recv().is_ok() {}
        let env: CommandEnvelope = serde_json::from_value(json!({"seq": 1, "commands": [
            {"kind": "set", "args": {"path": "/project/name", "value": "Svc"}}]}))
        .unwrap();
        let ControlResponse::Applied(a) = call(&mut r, 2, RequestBody::Apply(env)).unwrap() else {
            panic!()
        };
        assert_eq!(r.link.doc_rev(), a.rev);
        let mut kinds = Vec::new();
        while let Ok(m) = r.out.try_recv() {
            kinds.push(match m {
                Outbound::Patch(p) => {
                    assert_eq!(p.origin.seq, Some(1));
                    "patch"
                }
                Outbound::HistoryChanged { can_undo, .. } => {
                    assert!(can_undo);
                    "history"
                }
                Outbound::Status(s) => {
                    assert!(s.dirty);
                    "status"
                }
                _ => "other",
            });
        }
        assert_eq!(kinds, ["patch", "history", "status"]);
        let ControlResponse::Doc { value, .. } = call(
            &mut r,
            2,
            RequestBody::Get {
                path: DocPath::parse("/project/name").unwrap(),
                depth: None,
            },
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(value, json!("Svc"));
        call(
            &mut r,
            2,
            RequestBody::Undo {
                scope: lux_commands::undo::UndoScope::Global,
            },
        )
        .unwrap();
        let ControlResponse::History(h) =
            call(&mut r, 2, RequestBody::HistoryList { limit: 10 }).unwrap()
        else {
            panic!()
        };
        assert!(h.iter().any(|i| i.redo));
    }

    #[test]
    fn output_ops_drive_overrides_and_unavailable_features_say_so() {
        let mut r = rig();
        call(
            &mut r,
            2,
            RequestBody::Live(LiveOp::Output(OutputOp::Blackout { on: true })),
        )
        .unwrap();
        assert!(r.link.overrides.load().blackout);
        r.link.blackout(false);
        assert!(!r.link.overrides.load().blackout);
        let e = call(
            &mut r,
            2,
            RequestBody::GraphTypes(GraphTypesParams {
                graph: "g".into(),
                instance: None,
            }),
        )
        .unwrap_err();
        assert_eq!(e.rpc_code(), -32601);
        // Fire-and-forget errors become client.error.
        let (mut q, _) = req(
            3,
            RequestBody::Live(LiveOp::Trigger {
                path: "/master/intensity".parse().unwrap(),
            }),
        );
        q.reply = None;
        r.link.control().try_send(q).unwrap();
        r.svc.poll(Duration::from_millis(100));
        let mut saw = false;
        while let Ok(m) = r.out.try_recv() {
            if let Outbound::ClientError { client, path, .. } = m {
                assert_eq!(client, ClientId(3));
                assert_eq!(path.as_deref(), Some("/master/intensity"));
                saw = true;
            }
        }
        assert!(saw);
    }

    #[test]
    fn query_filters_and_pages() {
        let r = rig();
        let doc = r.svc.processor().doc();
        let q: lux_api::proto::Query =
            serde_json::from_value(json!({"from": "/graphs", "limit": 1})).unwrap();
        let v = query(doc, &q).unwrap();
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        assert!(
            v["items"][0]["path"]
                .as_str()
                .unwrap()
                .starts_with("/graphs/")
        );
        let q: lux_api::proto::Query = serde_json::from_value(
            json!({"from": "/graphs", "where": {"field": "name", "op": "matches", "value": "*"}}),
        )
        .unwrap();
        assert!(
            !query(doc, &q).unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(glob_match("a*c?", "abbbcd"));
        assert!(!glob_match("a*c", "abd"));
    }

    #[test]
    fn shutdown_stops_the_loop() {
        let mut r = rig();
        let (q, _rx) = req(2, RequestBody::Shutdown);
        r.link.control().try_send(q).unwrap();
        assert!(!r.svc.poll(Duration::from_millis(100)));
    }
}
