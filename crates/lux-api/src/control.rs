//! The API ↔ Control boundary (01 §9 channel C5, §10.7).
//!
//! * **C5** (API → Control): [`ControlRequest`] over a bounded crossbeam channel of
//!   [`C5_CAPACITY`]. The API side uses `try_send` only; `Full` becomes
//!   [`LuxError::Busy`]. Control `select!`s C5 with its other inputs (compile outcomes,
//!   persistence events, timers). Replies travel back on a per-request tokio `oneshot`
//!   (`Sender::send` is synchronous, so Control never awaits).
//! * **Outbound** (Control → API): [`Outbound`] on a bounded tokio `mpsc` via `try_send`;
//!   the API's hub task fans it out to per-connection queues (reliable / latest-wins /
//!   streams). A full hub queue marks every subscriber lagging (`doc.reset {reason: "lag"}`).
//! * **C8 view**: [`ReadbackSnapshot`] — an immutable `Arc` that Control republishes from the
//!   Render readback triple buffer at ≤ 30 Hz; the API reads it lock-free via
//!   [`EngineHandle::readback`].
//! * **Streams**: binary frames ([`StreamFrame`]) are produced by the engine's Preview thread
//!   directly into the per-connection sink passed in [`RequestBody::StreamOpen`]. Stream ids
//!   are allocated by the API per connection; a stream is identified by `(client, stream_id)`.

use std::sync::Arc;

use lux_commands::undo::{HistoryItem, UndoScope};
use lux_commands::{
    ApplyResult, ClientId, Command, CommandEnvelope, DocPatch, GestureBegin, GestureBeginResult,
    GestureEnd, LiveOp, Origin, TxnAbortReport, TxnId, UndoEntryId,
};
use lux_core::{Diagnostic, DocRev, Epoch, FrameIndex, MonoNs};
use lux_persist::{OpenOpts, SaveOpts, SaveReport};
use serde::{Deserialize, Serialize};

use crate::auth::RoleGrant;
use crate::error::LuxError;
use crate::proto::{
    EngineStatus, GesturePreemptedMsg, GraphTypesParams, PixelGeometryParams, Query, SlotInfo,
    StageLayout, TelemetryLayout,
};
use crate::stream::StreamKind;

/// C5 bound (01 §9).
pub const C5_CAPACITY: usize = 4096;

/// Sender half of C5 held by the API.
pub type ControlTx = crossbeam_channel::Sender<ControlRequest>;

/// Reply channel of one request.
pub type ReplyTx = tokio::sync::oneshot::Sender<Result<ControlResponse, LuxError>>;

/// One request to the Control thread.
#[derive(Debug)]
pub struct ControlRequest {
    /// Issuing connection.
    pub client: ClientId,
    /// Origin (kind, user, agent session) for undo / patches.
    pub origin: Origin,
    /// Effective permissions (Control re-checks command-level authorization, L1).
    pub grant: Arc<RoleGrant>,
    /// What to do.
    pub body: RequestBody,
    /// Reply channel; `None` for JSON-RPC notifications (fire-and-forget `live.set`).
    pub reply: Option<ReplyTx>,
}

impl ControlRequest {
    /// Answer the request (no-op for notifications or if the requester went away).
    pub fn respond(self, r: Result<ControlResponse, LuxError>) {
        if let Some(tx) = self.reply {
            let _ = tx.send(r);
        }
    }
}

/// Project lifecycle requests (`project.*`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProjectRequest {
    /// New empty project at `path`.
    New {
        /// Path.
        path: std::path::PathBuf,
        /// Name.
        name: String,
    },
    /// Open.
    Open {
        /// Path.
        path: std::path::PathBuf,
        /// Options.
        #[serde(default)]
        opts: OpenOpts,
    },
    /// Save in place.
    Save {
        /// Options.
        #[serde(default)]
        opts: SaveOpts,
    },
    /// Save to a new location.
    SaveAs {
        /// Path.
        path: std::path::PathBuf,
        /// Options.
        #[serde(default)]
        opts: SaveOpts,
    },
    /// Close (clean marker, release lock).
    Close,
    /// Recover from autosave.
    Recover {
        /// Choice.
        choice: lux_persist::recovery::RecoveryChoice,
    },
    /// Recently used projects (`project.list_recent`).
    ListRecent,
}

/// `clip.launch` / `clip.stop` after parsing (01 §10.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipRequest {
    /// Launch slot `slot` (0-based) of `track`.
    Launch {
        /// Track.
        track: lux_core::id::TrackId,
        /// Slot index.
        slot: u32,
    },
    /// Stop one track, or every content track (`None`).
    Stop {
        /// Track.
        track: Option<lux_core::id::TrackId>,
    },
}

/// `stream.open` params (01 §10.8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamSpec {
    /// Kind.
    pub kind: StreamKind,
    /// Rate.
    pub rate_hz: f32,
    /// Kind-specific params (tap, format, range, decimate, encoding, max_kbps …).
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Per-connection sink for binary frames (bounded: 2 frames per stream, drop oldest).
pub type StreamSink = tokio::sync::mpsc::Sender<StreamFrame>;

/// An encoded binary message (LXB1 header + payload), shared by subscribers with identical
/// params.
#[derive(Clone, Debug)]
pub struct StreamFrame {
    /// Stream.
    pub stream_id: u16,
    /// Whole message bytes.
    pub bytes: Arc<[u8]>,
}

/// Request bodies. Methods answered by the API alone (`sys.ping`, `sub.*`, `schema.get`,
/// session bookkeeping) never cross C5.
#[derive(Debug)]
#[non_exhaustive]
pub enum RequestBody {
    /// Connection registered (after a successful hello).
    Connected,
    /// Connection closed: auto-commit txns, gesture grace. The client's session settings
    /// and `seq` dedupe window are kept for a resume.
    Disconnected,
    /// The client's detached session expired (or was replaced by a failed resume): forget
    /// everything kept for it (session settings, `seq` dedupe window). Sent by the hub.
    SessionExpired,
    /// `session.set {mode, strict}`.
    SessionSet {
        /// `true` for show mode.
        show_mode: Option<bool>,
        /// Strict validation.
        strict: Option<bool>,
    },
    /// `cmd.apply`.
    Apply(CommandEnvelope),
    /// `doc.query`.
    Query(Query),
    /// `cmd.validate`.
    Validate {
        /// Commands.
        commands: Vec<Command>,
        /// Also run a compile for diagnostics.
        compile: bool,
    },
    /// `undo`.
    Undo {
        /// Scope.
        scope: UndoScope,
    },
    /// `redo`.
    Redo,
    /// `history.list`.
    HistoryList {
        /// Limit.
        limit: u32,
    },
    /// `history.jump`.
    HistoryJump {
        /// Target entry.
        entry: UndoEntryId,
    },
    /// `txn.begin`.
    TxnBegin {
        /// Label.
        label: String,
    },
    /// `txn.commit`.
    TxnCommit {
        /// Txn.
        txn: TxnId,
    },
    /// `txn.abort`.
    TxnAbort {
        /// Txn.
        txn: TxnId,
    },
    /// `gesture.begin`.
    GestureBegin(GestureBegin),
    /// `gesture.end`.
    GestureEnd(GestureEnd),
    /// `gesture.end {commit: true}` refused by the show lock (01 §14.4): end the gesture
    /// without a document change and keep its live values (show semantics).
    GestureAbandon {
        /// The gesture.
        gesture: lux_commands::GestureId,
    },
    /// `clip.launch` / `clip.stop` (01 §10.3, 05-14).
    Clip(ClipRequest),
    /// `live.*`, `transport.*`, `output.*`, `panic`.
    Live(LiveOp),
    /// Several live ops at once (`live.set {items}`), applied in order.
    LiveMany(Vec<LiveOp>),
    /// `doc.snapshot`.
    Snapshot {
        /// Optional subset of paths.
        paths: Option<Vec<lux_commands::DocPath>>,
    },
    /// `doc.get`.
    Get {
        /// Path.
        path: lux_commands::DocPath,
        /// Depth limit.
        depth: Option<u32>,
    },
    /// `params.list`.
    ParamsList {
        /// Prefix filter.
        prefix: Option<String>,
        /// Only live-capable.
        live_only: bool,
    },
    /// `sys.status`.
    Status,
    /// `graph.types` (07 R8).
    GraphTypes(GraphTypesParams),
    /// `graph.diagnostics` (02 §19): diagnostics with quick-fixes.
    GraphDiagnostics(crate::proto::GraphDiagnosticsParams),
    /// `graph.node_types` (M1c-B1 §8): descriptors of the built-in and the graph's shader types.
    GraphNodeTypes(crate::proto::GraphNodeTypesParams),
    /// `shader.reflect` (M1c-B1 §8): reflection of a WGSL source, no mutation.
    ShaderReflect(crate::proto::ShaderReflectParams),
    /// `shader.enable` (M1c-B1 §7.2): re-arm a shader suspected of losing the GPU.
    ShaderEnable(crate::proto::ShaderEnableParams),
    /// `shader.status` (M1c-B3): build state of a graph's shader nodes.
    ShaderStatus(crate::proto::ShaderStatusParams),
    /// `engine.gpu_retry` (01 §8.4, E9): operator retry of the GPU backend after a loss.
    GpuRetry,
    /// `stage.pixel_geometry` / `GET /api/v1/stage/pixel-geometry` (07 R2): an LXPG blob.
    PixelGeometry(PixelGeometryParams),
    /// `asset.upload.end` / `POST /api/v1/assets`: import a fully received, hash-verified file
    /// into the open project's asset store. The API owns `staged` and deletes it afterwards.
    AssetImport {
        /// The received bytes on disk.
        staged: std::path::PathBuf,
        /// Original file name.
        name: String,
        /// Verified sha256.
        sha256: lux_model::doc::asset::Sha256,
        /// MIME type, if given.
        mime: Option<String>,
    },
    /// `project.*`.
    Project(ProjectRequest),
    /// `output.test_pattern` (07 R10): Render overlay on the covered pixels.
    TestPattern(crate::patch::TestPatternParams),
    /// `output.identify` (07 R10): emergency identify (Output) or prop identify (Render).
    Identify(crate::patch::IdentifyParams),
    /// `patch.lookup` / `patch.find` / `patch.summary` / `patch.guardrails` (09 C.3, R18).
    Patch(crate::patch::PatchRequest),
    /// `patch.fix` (09 C.5): apply a guardrail's one-click fix as one undoable batch.
    PatchFix(crate::patch::PatchFixParams),
    /// `output.wire_byte` (M1c B7a): light one wire byte of a port's first pixel.
    WireByte(crate::patch::WireByteParams),
    /// `output.color_order.apply` (M1c B7b): write the wizard's colour order as one batch.
    ColorOrderApply(crate::patch::ColorOrderApplyParams),
    /// `stage.emitters` / `stage.selection.resolve` / `stage.canvases` / `stage.buffer_map` /
    /// `stage.export_points` (M1c B1, B3–B5).
    Stage(crate::stage::StageRequest),
    /// `stream.open` (`pixels`, `node_tap`, …; `values` streams are served by the API):
    /// the API allocates `stream_id` (unique per connection, stable across a resume) and the
    /// engine's Preview thread feeds encoded frames for it into `sink`.
    StreamOpen {
        /// Stream id chosen by the API.
        stream_id: u16,
        /// Spec.
        spec: StreamSpec,
        /// Sink.
        sink: StreamSink,
    },
    /// `stream.update`.
    StreamUpdate {
        /// Stream.
        stream_id: u16,
        /// Force a keyframe.
        force_keyframe: bool,
        /// New rate, if any.
        rate_hz: Option<f32>,
        /// New params, if any.
        params: Option<serde_json::Value>,
    },
    /// `stream.close`.
    StreamClose {
        /// Stream.
        stream_id: u16,
    },
    /// `sys.shutdown`.
    Shutdown,
}

/// Typed replies; the API serializes them as the JSON-RPC `result`.
#[derive(Debug)]
#[non_exhaustive]
pub enum ControlResponse {
    /// `{}`.
    Empty,
    /// `cmd.apply`, `undo`, `redo`, gesture commit.
    Applied(ApplyResult),
    /// `txn.begin`.
    Txn(TxnId),
    /// `txn.abort`.
    TxnAborted(TxnAbortReport),
    /// `gesture.begin`.
    Gesture(GestureBeginResult),
    /// `history.list`.
    History(Vec<HistoryItem>),
    /// `doc.snapshot` / `doc.get`.
    Doc {
        /// Rev the value was read at.
        rev: DocRev,
        /// Canonical JSON.
        value: serde_json::Value,
    },
    /// `sys.status`.
    Status(Box<EngineStatus>),
    /// `project.save*`.
    Saved(SaveReport),
    /// `stream.open`.
    StreamOpened {
        /// Allocated id.
        stream_id: u16,
    },
    /// Anything else already shaped as JSON (`params.list`, `cmd.validate`, …).
    Json(serde_json::Value),
    /// Binary result (`stage.pixel_geometry`: an LXPG blob).
    Bytes(Vec<u8>),
}

/// Control → API messages.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Outbound {
    /// A batch's patch. The hub strips `origin.seq` for every client but the originator.
    Patch(Arc<DocPatch>),
    /// Document replaced (project open / recover): clients must snapshot.
    DocReset {
        /// New rev.
        rev: DocRev,
        /// Reason (`"project_open"`, `"lag"`, …).
        reason: &'static str,
    },
    /// `history.changed`.
    HistoryChanged {
        /// Can undo.
        can_undo: bool,
        /// Can redo.
        can_redo: bool,
        /// Top label.
        top_label: Option<String>,
        /// Top origin.
        top_origin: Option<Origin>,
    },
    /// `diag` (full replace per epoch).
    Diag {
        /// Epoch.
        epoch: Epoch,
        /// Rev.
        rev: DocRev,
        /// Diagnostics.
        diagnostics: Arc<[Diagnostic]>,
    },
    /// New show installed: `ctl.slots`, `stage.layout`, `telemetry.layout` derive from it.
    ShowInstalled(Arc<ShowInfo>),
    /// `engine.status`.
    Status(Arc<EngineStatus>),
    /// `project.saved`.
    Saved(SaveReport),
    /// `devices`: output device health (04 §12.2), full list.
    Devices(Arc<crate::proto::DevicesMsg>),
    /// Asynchronous error for a fire-and-forget request (`client.error`, ≤ 1/s per path).
    ClientError {
        /// Target client.
        client: ClientId,
        /// Method.
        method: &'static str,
        /// Path the error is about.
        path: Option<String>,
        /// Error.
        error: LuxError,
    },
    /// `gesture.preempted` for the previous owner of a path (01 §14.2).
    GesturePreempted {
        /// The preempted client.
        client: ClientId,
        /// Payload.
        msg: GesturePreemptedMsg,
    },
    /// `stream.closed` for the owner of a stream the engine ended (A2 deviation 12). The hub
    /// frees the stream on that connection before it delivers the notification.
    StreamClosed {
        /// The stream's client.
        client: ClientId,
        /// Payload.
        msg: crate::proto::StreamClosedMsg,
    },
}

/// API-visible facts about the installed show (one per epoch).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShowInfo {
    /// Epoch.
    pub epoch: Epoch,
    /// Doc rev it was compiled from.
    pub rev: DocRev,
    /// Slot table for `ctl.slots` and the `values` stream, ordered by slot index.
    pub slots: Vec<SlotInfo>,
    /// `stage.layout` (07 R2): pixel count and stage versions.
    pub stage: StageLayout,
    /// `telemetry.layout` (07 R9).
    pub telemetry: TelemetryLayout,
}

impl ShowInfo {
    /// Pixel count (`stage.layout.len`).
    #[must_use]
    pub const fn pixel_count(&self) -> u32 {
        self.stage.len
    }

    /// Component count per slot index (0 for unknown slots), for the `values` encoder.
    #[must_use]
    pub fn slot_widths(&self) -> Vec<u8> {
        let n = self
            .slots
            .iter()
            .map(|s| s.slot as usize + 1)
            .max()
            .unwrap_or(0);
        let mut w = vec![0u8; n];
        for s in &self.slots {
            w[s.slot as usize] = s.len.clamp(1, 4);
        }
        w
    }
}

/// Transport fields of the readback (06 §7.2 subset used by `live.state`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TransportView {
    /// Playing.
    pub playing: bool,
    /// Tempo.
    pub bpm: f64,
    /// Song position in beats.
    pub beat: f64,
    /// Engine `MonoNs` of the snapshot frame.
    pub at_ns: u64,
}

/// Immutable copy of the latest Render readback (01 §5.6, C8) for API consumers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadbackSnapshot {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Resolved value per slot.
    pub resolved: Arc<[[f32; 4]]>,
    /// Live-override bitset per slot.
    pub live_mask: Arc<[u64]>,
    /// Arrangement-override bitset per slot.
    pub arr_mask: Arc<[u64]>,
    /// Transport.
    pub transport: TransportView,
    /// Strip and master meters of the readback frame (05-11), when the engine meters.
    pub meters: Option<Arc<crate::proto::MetersMsg>>,
    /// Session grid: clip launch state of every launchable content track (01 §10.6).
    pub session: Arc<[crate::proto::TrackSessionMsg]>,
}

/// What the server needs from the engine. Implemented by `lux-engine::service`.
pub trait EngineHandle: Send + Sync + 'static {
    /// C5 sender (`try_send` only).
    fn control(&self) -> &ControlTx;
    /// Latest readback view (lock-free).
    fn readback(&self) -> Option<Arc<ReadbackSnapshot>>;
    /// Latest installed show facts.
    fn show_info(&self) -> Arc<ShowInfo>;
    /// Current doc rev (atomic; for hello and gap detection).
    fn doc_rev(&self) -> DocRev;
    /// Take the Control → API receiver (called once by the server at start).
    fn take_outbound(&self) -> Option<tokio::sync::mpsc::Receiver<Outbound>>;
    /// Output overrides that must work even when Control is busy (blackout, 01 §16.2).
    fn blackout(&self, on: bool);
}

/// Submit a request on C5 without blocking.
///
/// # Errors
/// [`LuxError::Busy`] if C5 is full; [`LuxError::Internal`] if Control is gone.
pub fn submit(tx: &ControlTx, req: ControlRequest) -> Result<(), LuxError> {
    match tx.try_send(req) {
        Ok(()) => Ok(()),
        Err(crossbeam_channel::TrySendError::Full(_)) => Err(LuxError::busy(50)),
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => Err(LuxError::Internal {
            message: "control thread is not running".to_owned(),
            incident: lux_commands::AnyId::from_u128(0),
        }),
    }
}
