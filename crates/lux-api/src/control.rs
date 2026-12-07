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
//!   directly into the per-connection sink passed in [`RequestBody::StreamOpen`].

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
use crate::proto::EngineStatus;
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
    /// Connection closed: auto-commit txns, gesture grace.
    Disconnected,
    /// `session.set {mode, strict}`.
    SessionSet {
        /// `true` for show mode.
        show_mode: Option<bool>,
        /// Strict validation.
        strict: Option<bool>,
    },
    /// `cmd.apply`.
    Apply(CommandEnvelope),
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
    /// `live.*`, `transport.*`, `output.*`, `panic`.
    Live(LiveOp),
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
    /// `project.*`.
    Project(ProjectRequest),
    /// `stream.open`: the engine allocates a stream id and feeds `sink`.
    StreamOpen {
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
    /// Asynchronous error for a fire-and-forget request (`client.error`, ≤ 1/s per path).
    ClientError {
        /// Target client.
        client: ClientId,
        /// Error.
        error: LuxError,
    },
}

/// API-visible facts about the installed show (one per epoch).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShowInfo {
    /// Epoch.
    pub epoch: Epoch,
    /// Doc rev it was compiled from.
    pub rev: DocRev,
    /// Slot table for `ctl.slots`: `(slot index, param path)`.
    pub slots: Vec<(u32, String)>,
    /// Pixel count (`stage.layout.len`).
    pub pixel_count: u32,
    /// Stage topology version.
    pub topo_version: u64,
    /// Stage geometry version.
    pub geom_version: u64,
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
        Err(crossbeam_channel::TrySendError::Full(_)) => Err(LuxError::Busy { retry_after_ms: 50 }),
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => Err(LuxError::Internal {
            message: "control thread is not running".to_owned(),
            incident: lux_commands::AnyId::from_u128(0),
        }),
    }
}
