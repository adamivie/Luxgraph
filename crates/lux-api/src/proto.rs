//! Wire types of the control protocol (01 §10.2–§10.10, 07 §25.3).
//!
//! Every params / result / notification payload the server speaks is a type here (or a
//! [`crate::wire`] mirror of an engine type). They derive `specta::Type` (TypeScript,
//! `apps/studio/src/gen/proto.ts`) and `schemars::JsonSchema` (`GET /api/v1/schema`,
//! `schema.get`). Document payloads stay canonical JSON (`unknown` in TS).
//!
//! `u64` fields (revs, epochs, nanoseconds) are emitted as TS `number`: they stay below 2^53
//! in practice (M1a-interfaces §7). Stage topology / geometry versions are content hashes cut
//! to 53 bits by construction (`lux_stage::VERSION_BITS`), so a client can send one back for a
//! stale check and it compares exactly.

use std::collections::BTreeSet;

use compact_str::CompactString;
use lux_commands::AnyId as Ulid;
use lux_core::rt::event::ClientKind;
use lux_core::{DocRev, Epoch};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta_typescript::{Number, Unknown};

use crate::auth::Permission;
use crate::stream::StreamKind;
use crate::stream::pixels::{PixelEncoding, PixelFormat, PixelTap};
use crate::wire;

/// Protocol major of this build.
pub const PROTOCOL_MAJOR: u32 = 1;
/// Protocol minor of this build. Minor 1 (M1c-C1): `GraphEdit.at`, `materialize_converter`,
/// node preset project commands, the `telemetry_frames` stream, `stream.closed`, `Busy.message`,
/// `NodeTapParams.at`, `TelemetryInstance.origins`. Every behaviour is also gated by a feature
/// in [`features`].
pub const PROTOCOL_MINOR: u32 = 1;
/// WebSocket subprotocol.
pub const SUBPROTOCOL: &str = "luxgraph.v1";
/// Majors this server speaks (`VersionMismatch.supported`).
pub const SUPPORTED_MAJORS: &[u32] = &[PROTOCOL_MAJOR];
/// Features this server can negotiate (01 §10.2; the result is the intersection).
pub const SERVER_FEATURES: &[&str] = &[
    "patches.v1",
    "binary.v1",
    "presence",
    "resume.v1",
    "meters.v1",
    "clips.v1",
    features::STREAM_CLOSED,
    features::GRAPH_AT,
    features::MATERIALIZE,
    features::NODE_PRESETS,
    features::TELEMETRY_FRAMES,
];

/// Feature names of the M1c-C1 additions (01 §10.2). The engine lists a feature in
/// [`SERVER_FEATURES`] only in the change that makes it work, and the Studio gates on the
/// negotiated set (the A2 rule).
pub mod features {
    /// Graph commands carry `at` (inline subgraph host chain, X1); `node_tap` accepts `at`;
    /// diagnostics and quick-fixes inside inline subgraphs carry nested targets.
    pub const GRAPH_AT: &str = "graph.at.v1";
    /// `materialize_converter` graph command (X2).
    pub const MATERIALIZE: &str = "graph.materialize.v1";
    /// Project node presets: `/project/node_presets`, `save_node_preset`,
    /// `delete_node_preset` (X4).
    pub const NODE_PRESETS: &str = "node_presets.v1";
    /// `stream.open {kind: "telemetry_frames"}` (X5).
    pub const TELEMETRY_FRAMES: &str = "telemetry.frames.v1";
    /// `stream.closed` notifications (A2 deviation 12).
    pub const STREAM_CLOSED: &str = "stream.closed.v1";
}

/// `{major, minor}`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ProtocolVersion {
    /// Major.
    pub major: u32,
    /// Minor.
    pub minor: u32,
}

/// Client identification in `session.hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ClientInfo {
    /// Name (`"lux-studio"`).
    pub name: String,
    /// Version.
    pub version: String,
    /// Kind.
    #[specta(type = wire::ClientKind)]
    #[schemars(with = "wire::ClientKind")]
    pub kind: ClientKind,
    /// Install instance id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub instance: Option<Ulid>,
}

/// Credentials.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(untagged)]
pub enum HelloAuth {
    /// Bearer token.
    Token {
        /// Token.
        token: String,
    },
    /// Pairing code.
    Pairing {
        /// 6 digits.
        pairing_code: String,
    },
}

impl std::fmt::Debug for HelloAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never log secrets.
        match self {
            Self::Token { .. } => f.write_str("HelloAuth::Token(<redacted>)"),
            Self::Pairing { .. } => f.write_str("HelloAuth::Pairing(<redacted>)"),
        }
    }
}

/// Reconnect request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ResumeRequest {
    /// Previous session.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub session: Ulid,
    /// Last seq the client sent.
    #[specta(type = Number)]
    pub last_seq: u64,
    /// Doc rev the client holds.
    #[specta(type = Number)]
    #[schemars(with = "u64")]
    pub doc_rev: DocRev,
}

/// `session.hello` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct HelloParams {
    /// Protocol.
    pub protocol: ProtocolVersion,
    /// Client.
    pub client: ClientInfo,
    /// Credentials (absent with `auth.mode = "none"` on loopback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<HelloAuth>,
    /// Resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeRequest>,
    /// Features.
    #[serde(default)]
    pub features: BTreeSet<String>,
}

/// Resume outcome.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResumeOutcome {
    /// Patches replayed, subscriptions re-established.
    Ok,
    /// Client must snapshot (and re-subscribe).
    ResyncRequired,
}

/// Server identification in the hello result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ServerInfo {
    /// `"lux-engine"`.
    pub name: String,
    /// Engine version.
    pub version: String,
    /// Build id (`git:abc123`) if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    /// `<os>-<arch>`.
    pub os: String,
}

impl ServerInfo {
    /// This build.
    #[must_use]
    pub fn current(version: &str) -> Self {
        Self {
            name: "lux-engine".to_owned(),
            version: version.to_owned(),
            build: option_env!("LUX_BUILD_ID").map(str::to_owned),
            os: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        }
    }
}

/// Per-client rate limits (01 §14.5).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct RateLimits {
    /// Commands per second (burst ×2); excess → `RateLimited`.
    pub cmd_per_s: u32,
    /// Live ops per second (burst ×2); excess is coalesced per path.
    pub live_per_s: u32,
}

/// Limits advertised in the hello result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Limits {
    /// Max text message bytes.
    pub max_text: u32,
    /// Max subscriptions.
    pub max_subs: u32,
    /// Max open streams.
    pub max_streams: u32,
    /// Rates.
    pub rate: RateLimits,
}

/// `session.hello` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct HelloResult {
    /// Session (keep it for `resume`).
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub session: Ulid,
    /// Assigned client id (`PatchOrigin.client` of this connection's patches).
    pub client_id: u32,
    /// Server.
    pub server: ServerInfo,
    /// Negotiated protocol (`minor = min(client, server)`).
    pub protocol: ProtocolVersion,
    /// Role name.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub role: CompactString,
    /// Permissions.
    pub permissions: BTreeSet<Permission>,
    /// Negotiated features (intersection).
    pub features: BTreeSet<String>,
    /// Current doc rev.
    #[specta(type = Number)]
    #[schemars(with = "u64")]
    pub doc_rev: DocRev,
    /// Current show epoch.
    #[specta(type = Number)]
    #[schemars(with = "u64")]
    pub show_epoch: Epoch,
    /// Resume outcome, if requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeOutcome>,
    /// Limits.
    pub limits: Limits,
}

/// Why the engine is in safe mode (01 §16.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SafeModeReason {
    /// ≥ 3 unclean boots within 120 s.
    CrashLoop {
        /// Last crash signature.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// `--safe-mode`.
    Requested,
    /// Render restarted too often (≥ 3 in 60 s) or hung twice.
    RenderUnstable,
}

/// `engine.status` / `sys.status` core payload.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct EngineStatus {
    /// Engine version.
    pub version: String,
    /// Open project name / path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Doc rev.
    #[specta(type = Number)]
    #[schemars(with = "u64")]
    pub doc_rev: DocRev,
    /// Show epoch.
    #[specta(type = Number)]
    #[schemars(with = "u64")]
    pub epoch: Epoch,
    /// Unsaved changes since last save.
    pub dirty: bool,
    /// Outputs armed.
    pub armed: bool,
    /// Blackout active.
    pub blackout: bool,
    /// Safe mode, if active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe_mode: Option<SafeModeReason>,
    /// Render stalled (stall policy active).
    pub render_stalled: bool,
    /// Compile in progress.
    pub compiling: bool,
    /// Render rate, Hz.
    pub render_hz: f32,
    /// Backend the current epoch renders on (absent from engines that do not report it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<RenderBackendInfo>,
    /// Active test-pattern / identify overlays (04 §10.8.1; absent when none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<crate::patch::ActiveOverlay>,
    /// Show lock (01 §14.4, 07 §14), set by the API from `sys.config.set`; absent when off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_lock: Option<ShowLockInfo>,
    /// `node_tap` streams that have sent nothing for a second or more, and why (01-10);
    /// absent when every node preview is flowing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_tap_stalls: Vec<NodeTapStall>,
    /// Active health issues (01 §17.3), warnings included; absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub health_issues: Vec<HealthIssue>,
}

/// A health issue (01 §17.3 `HealthIssue`) in `engine.status` and `health`, raised and cleared
/// by the engine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HealthIssue {
    /// A PSU sustained limiting (gain below 0.7 for more than 5 s; for an estimate-only PSU,
    /// the gain the limiter would apply) (04 §6.5). A warning: the designer should fix the
    /// content or add supplies. Clears once the gain has stayed at or above 0.8 for 2 s.
    PowerLimiting {
        /// PSU id (`/stage/power` `psus[].id`).
        psu: String,
        /// When the sustained limiting began, in milliseconds since the Unix epoch.
        #[specta(type = Number)]
        since_ms: u64,
    },
}

/// Why a `node_tap` stream sends nothing (01-10).
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum NodeTapStallCause {
    /// The slot holds frames of another binding (a reopened or retargeted stream whose
    /// recompile has not landed).
    Generation,
    /// Render copied no value: the instance it read has none for the tapped port.
    Empty,
    /// No thumbnail geometry with the frame's pixel count.
    NoGeometry,
    /// The value does not fit the view (a frame previewed as a scalar) or did not encode.
    Encode,
    /// Render published no new frame for the stream's slot (the tap is not bound in the
    /// running epoch, or Render is not running).
    Stale,
}

/// A `node_tap` stream that has sent nothing since `since_ms` (`engine.status`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct NodeTapStall {
    /// Client owning the stream.
    pub client: u32,
    /// Stream id on that connection.
    pub stream_id: u16,
    /// Why its frames are not sent.
    pub cause: NodeTapStallCause,
    /// Last frame sent (or the stream opened), in milliseconds since the Unix epoch.
    #[specta(type = Number)]
    pub since_ms: u64,
}

/// An engaged show lock: document edits are refused (`ShowLocked`) for clients without the
/// `show_lock` permission until an admin releases it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShowLockInfo {
    /// Client that engaged the lock.
    pub by: u32,
    /// Its display name.
    pub name: String,
    /// When, in milliseconds since the Unix epoch.
    #[specta(type = Number)]
    pub since_ms: u64,
}

/// `sys.config.set` params (admin).
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct SysConfigSetParams {
    /// Engage (`true`) or release (`false`) the show lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_lock: Option<bool>,
}

/// `presence.set` params: what this client is looking at, fanned out on `presence`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PresenceSetParams {
    /// Workspace / mode (`"stage"`, `"patch"`, …).
    pub mode: String,
    /// Selected objects (`SelRef` JSON, opaque to the engine).
    #[serde(default)]
    #[specta(type = Vec<Unknown>)]
    pub selection: Vec<Value>,
    /// Camera (opaque to the engine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub camera: Option<Value>,
}

/// One client's presence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PresenceEntry {
    /// Client.
    pub client: u32,
    /// Display name.
    pub name: String,
    /// Workspace / mode.
    pub mode: String,
    /// Selected objects.
    #[specta(type = Vec<Unknown>)]
    pub selection: Vec<Value>,
    /// Camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub camera: Option<Value>,
}

/// `presence` topic: every connected client's latest presence (a full snapshot, so
/// latest-wins delivery never loses a client).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PresenceMsg {
    /// Clients in id order.
    pub clients: Vec<PresenceEntry>,
}

/// Render backend kind (01 §8.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RenderBackendKind {
    /// Pixel work on the CPU.
    Cpu,
    /// Pixel work on the GPU (with per-instance CPU fallbacks listed in the diagnostics).
    Gpu,
}

/// The active render backend, in `engine.status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct RenderBackendInfo {
    /// Backend of the installed epoch.
    pub kind: RenderBackendKind,
    /// GPU adapter name (GPU only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// Why the epoch renders on the CPU although a GPU was requested (lost device, build
    /// failure), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `GET /api/v1/health` (01 §11).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Health {
    /// `"ok"`, `"degraded"` or `"safe_mode"`.
    pub status: HealthStatus,
    /// Seconds since the API started.
    #[specta(type = Number)]
    pub uptime_s: u64,
    /// Active health issues (warnings such as [`HealthIssue::PowerLimiting`] do not change
    /// `status`); absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<HealthIssue>,
}

/// Health summary.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// Everything running.
    Ok,
    /// Render stalled or Control unresponsive.
    Degraded,
    /// Safe mode.
    SafeMode,
}

/// Notification topics (01 §10.4) the M1 server publishes.
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[non_exhaustive]
pub enum Topic {
    /// `doc.patch` (reliable).
    #[serde(rename = "doc.patch")]
    DocPatch,
    /// `doc.reset` (reliable).
    #[serde(rename = "doc.reset")]
    DocReset,
    /// `history.changed` (reliable).
    #[serde(rename = "history.changed")]
    HistoryChanged,
    /// `diag` (reliable).
    #[serde(rename = "diag")]
    Diag,
    /// `ctl.slots` (reliable).
    #[serde(rename = "ctl.slots")]
    CtlSlots,
    /// `live.state` (latest-wins).
    #[serde(rename = "live.state")]
    LiveState,
    /// `stage.layout` (reliable).
    #[serde(rename = "stage.layout")]
    StageLayout,
    /// `telemetry.layout` (reliable).
    #[serde(rename = "telemetry.layout")]
    TelemetryLayout,
    /// `engine.status` (latest-wins).
    #[serde(rename = "engine.status")]
    EngineStatus,
    /// `health` (latest-wins).
    #[serde(rename = "health")]
    Health,
    /// `telemetry` (latest-wins).
    #[serde(rename = "telemetry")]
    Telemetry,
    /// `log` (lossy).
    #[serde(rename = "log")]
    Log,
    /// `project.saved` (reliable).
    #[serde(rename = "project.saved")]
    ProjectSaved,
    /// `devices` (reliable, 04).
    #[serde(rename = "devices")]
    Devices,
    /// `presence` (latest-wins).
    #[serde(rename = "presence")]
    Presence,
    /// `meters` (latest-wins, ≤ 30/s): strip and master meters (05-11).
    #[serde(rename = "meters")]
    Meters,
}

/// Delivery class of a topic (01 §10.7).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Bounded reliable queue; overflow → lagging → `doc.reset`.
    Reliable,
    /// One pending per topic.
    LatestWins,
    /// Lossy with a dropped count.
    Lossy,
}

impl Topic {
    /// Every topic.
    pub const ALL: [Self; 16] = [
        Self::DocPatch,
        Self::DocReset,
        Self::HistoryChanged,
        Self::Diag,
        Self::CtlSlots,
        Self::LiveState,
        Self::StageLayout,
        Self::TelemetryLayout,
        Self::EngineStatus,
        Self::Health,
        Self::Telemetry,
        Self::Log,
        Self::ProjectSaved,
        Self::Devices,
        Self::Presence,
        Self::Meters,
    ];

    /// Delivery class.
    #[must_use]
    pub const fn delivery(self) -> Delivery {
        match self {
            Self::LiveState
            | Self::EngineStatus
            | Self::Health
            | Self::Telemetry
            | Self::Presence
            | Self::Meters => Delivery::LatestWins,
            Self::Log => Delivery::Lossy,
            _ => Delivery::Reliable,
        }
    }

    /// The JSON-RPC notification method name.
    #[must_use]
    pub const fn method(self) -> &'static str {
        match self {
            Self::DocPatch => "doc.patch",
            Self::DocReset => "doc.reset",
            Self::HistoryChanged => "history.changed",
            Self::Diag => "diag",
            Self::CtlSlots => "ctl.slots",
            Self::LiveState => "live.state",
            Self::StageLayout => "stage.layout",
            Self::TelemetryLayout => "telemetry.layout",
            Self::EngineStatus => "engine.status",
            Self::Health => "health",
            Self::Telemetry => "telemetry",
            Self::Log => "log",
            Self::ProjectSaved => "project.saved",
            Self::Devices => "devices",
            Self::Presence => "presence",
            Self::Meters => "meters",
        }
    }

    /// Delivered without `sub.add` (01 §10.4: `engine.status` is always delivered; the
    /// `doc.reset` of a subscribed `doc.patch` is implied by it).
    #[must_use]
    pub const fn always_delivered(self) -> bool {
        matches!(self, Self::EngineStatus)
    }

    /// Bit in a subscription mask.
    #[must_use]
    pub const fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

// ---------------------------------------------------------------------------------------------
// Session / system

/// `session.set` mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Edit mode (gestures commit to the document).
    Edit,
    /// Show mode (live only).
    Show,
}

/// `session.set` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct SessionSetParams {
    /// Mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SessionMode>,
    /// Display name (presence, undo labels).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Strict validation (reject instead of clamp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

/// `sys.ping` params.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PingParams {
    /// Client time, echoed.
    pub t: f64,
}

/// `sys.ping` result.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PingResult {
    /// Client time, echoed.
    pub t: f64,
    /// Server monotonic ns since API start.
    #[specta(type = Number)]
    pub server_ns: u64,
}

/// `schema.get` params.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct SchemaParams {
    /// Part (all if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<SchemaPart>,
}

/// Schema part.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SchemaPart {
    /// Command types.
    Commands,
    /// Protocol types.
    Proto,
    /// Project file kinds.
    Document,
}

// ---------------------------------------------------------------------------------------------
// Subscriptions

/// `sub.add` filter.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct SubFilter {
    /// `doc.patch`: keep only ops under these `DocPath` prefixes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prefixes: Vec<String>,
}

/// `sub.add` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SubAddParams {
    /// Topic.
    pub topic: Topic,
    /// Filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<SubFilter>,
    /// Max rate for latest-wins topics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_hz: Option<f32>,
}

/// `sub.add` result / `sub.remove` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SubRef {
    /// Subscription id.
    pub sub: u32,
}

// ---------------------------------------------------------------------------------------------
// Document reads

/// `doc.snapshot` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct DocSnapshotParams {
    /// Subset of paths (whole document if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<String>>,
}

/// `doc.snapshot` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocSnapshotResult {
    /// Rev read at.
    #[specta(type = Number)]
    pub rev: u64,
    /// Canonical JSON (or `{path: value}` for a subset).
    #[specta(type = Unknown)]
    pub doc: Value,
}

/// `doc.get` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocGetParams {
    /// Path.
    pub path: String,
    /// Depth limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u32>,
}

/// `doc.get` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocGetResult {
    /// Rev read at.
    #[specta(type = Number)]
    pub rev: u64,
    /// Value.
    #[specta(type = Unknown)]
    pub value: Value,
}

/// Predicate operator (01 §10.6).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PredicateOp {
    /// `==`.
    Eq,
    /// `!=`.
    Ne,
    /// `<` (numbers, strings).
    Lt,
    /// `>` (numbers, strings).
    Gt,
    /// Substring (strings) or element (arrays).
    Contains,
    /// `tags` array contains the value.
    HasTag,
    /// Glob (`*`, `?`) on strings.
    Matches,
}

/// `where` clause.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Predicate {
    /// Field (a relative JSON Pointer without the leading `/`, or a plain key).
    pub field: String,
    /// Operator.
    pub op: PredicateOp,
    /// Operand.
    #[specta(type = Unknown)]
    pub value: Value,
}

/// `doc.query` (01 §10.6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Query {
    /// Collection to scan (`/stage/props`).
    pub from: String,
    /// Filter.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub filter: Option<Predicate>,
    /// Projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    /// Limit (default 500, max 10 000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Cursor from a previous result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

/// `doc.query` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocQueryParams {
    /// Query.
    pub select: Query,
}

/// One query hit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct QueryItem {
    /// Path of the item.
    pub path: String,
    /// Value (projected).
    #[specta(type = Unknown)]
    pub value: Value,
}

/// `doc.query` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct QueryResult {
    /// Rev read at.
    #[specta(type = Number)]
    pub rev: u64,
    /// Items.
    pub items: Vec<QueryItem>,
    /// Continue with this cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

// ---------------------------------------------------------------------------------------------
// Commands, undo, txns

/// `cmd.validate` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ValidateParams {
    /// Commands.
    pub commands: Vec<wire::Command>,
    /// Also report compile diagnostics.
    #[serde(default)]
    pub compile: bool,
}

/// `cmd.validate` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ValidateResult {
    /// No errors.
    pub ok: bool,
    /// Errors (as JSON-RPC error data).
    pub errors: Vec<LuxErrorData>,
    /// Warnings and compile diagnostics.
    pub diagnostics: Vec<wire::Diagnostic>,
    /// Dirty classes the batch would cause.
    pub dirty: Vec<String>,
}

/// A `LuxError` as data (01 §21), typed loosely for TS (`{code, …}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(transparent)]
pub struct LuxErrorData(#[specta(type = Unknown)] pub Value);

/// `undo` params.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct UndoParams {
    /// Scope (default global).
    #[serde(default)]
    pub scope: wire::UndoScope,
}

/// `undo` / `redo` / `history.jump` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UndoResult {
    /// Rev after.
    #[specta(type = Number)]
    pub rev: u64,
    /// Entry undone / redone (the new entry for selective undo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub entry: Option<u64>,
}

/// `history.list` params.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct HistoryListParams {
    /// Limit (default 100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `history.jump` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct HistoryJumpParams {
    /// Target entry (undo until it is the newest, or redo up to it).
    #[specta(type = Number)]
    pub entry: u64,
}

/// `history.changed` notification.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct HistoryChangedMsg {
    /// Can undo.
    pub can_undo: bool,
    /// Can redo.
    pub can_redo: bool,
    /// Label of the entry `undo` would revert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_label: Option<String>,
    /// Its origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_origin: Option<wire::Origin>,
}

/// `txn.begin` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TxnBeginParams {
    /// Undo label.
    pub label: String,
}

/// `txn.begin` result / `txn.commit`, `txn.abort` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TxnRef {
    /// Transaction.
    #[specta(type = Number)]
    pub txn: u64,
}

/// `txn.commit` result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TxnCommitResult {
    /// The sealed undo entry (none if the txn applied nothing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub undo_entry: Option<u64>,
}

/// `gesture.end` result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GestureEndResult {
    /// Undo entry of the commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub undo_entry: Option<u64>,
}

/// `gesture.preempted` notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GesturePreemptedMsg {
    /// The preempted gesture.
    #[specta(type = Number)]
    pub gesture: u64,
    /// Path taken over.
    pub path: String,
    /// New owner.
    pub by: u32,
    /// The new owner's display name (`session.set {name}`, else the token's user, else
    /// `client {by}`), so the preempted client can show who holds the control (07 §4.7).
    /// Filled by the hub at delivery.
    #[serde(default)]
    pub by_name: String,
}

// ---------------------------------------------------------------------------------------------
// Live

/// One `live.set` item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct LiveSetItem {
    /// Live parameter path.
    pub path: String,
    /// Value (canonical JSON of the param type).
    #[specta(type = Unknown)]
    pub value: Value,
    /// Dezipper time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_ms: Option<f32>,
}

/// `live.set` params: one item or `{items}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(untagged)]
pub enum LiveSetParams {
    /// Batch.
    Many {
        /// Items.
        items: Vec<LiveSetItem>,
    },
    /// Single.
    One(LiveSetItem),
}

/// `live.release` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct LiveReleaseParams {
    /// One path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Every override under a `DocPath` prefix (all if both are absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// `live.trigger` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct LivePathParams {
    /// Path.
    pub path: String,
}

/// `live.capture` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct LiveCaptureParams {
    /// Scope prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Undo label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// `output.blackout` / `output.freeze` params (absent `on` = on).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct OnOffParams {
    /// On (default true).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
}

/// `output.dim` params.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DimParams {
    /// Master dimmer 0..1.
    pub level: f32,
}

/// Transport position / tempo (06 §7.2 subset, 07 R5).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct TransportSnap {
    /// Playing.
    pub playing: bool,
    /// Tempo.
    pub bpm: f64,
    /// Song position in beats.
    pub beat: f64,
    /// Engine `MonoNs` of the snapshot frame.
    #[specta(type = Number)]
    pub at_ns: u64,
}

/// `live.state` notification (latest-wins, ≤ 30/s).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct LiveStateMsg {
    /// Epoch of the readback.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Transport.
    pub transport: TransportSnap,
    /// Slots with an active live override.
    pub live_slots: Vec<u32>,
    /// Session grid: clip playback per content track (01 §10.6 `live.state` session grid,
    /// 05-14 simple clip slots), in document track order. Empty when the show has no
    /// launchable tracks.
    #[serde(default)]
    pub session: Vec<TrackSessionMsg>,
}

/// One track's clip playback in [`LiveStateMsg::session`]. Slot indices are 0-based
/// positions in the track's `slots` list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TrackSessionMsg {
    /// Track id.
    pub track: String,
    /// Playing slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playing: Option<u32>,
    /// Slot waiting for its quantize grid line (pending launch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<u32>,
    /// A stop is waiting for its quantize grid line.
    #[serde(default)]
    pub stopping: bool,
    /// Transport beat of the pending launch or stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_at_beat: Option<f64>,
}

// ---------------------------------------------------------------------------------------------
// Clips (01 §10.3 `clip.launch` / `clip.stop`, 05-14)

/// `clip.launch` params: launch slot `slot` (0-based) of `track`. Launching an empty slot
/// stops the track when the slot has a stop button and is refused otherwise.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ClipLaunchParams {
    /// Track id.
    pub track: String,
    /// Slot index (0-based).
    pub slot: u32,
}

/// `clip.stop` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ClipStopParams {
    /// Track id; absent = every track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

/// `clip.launch` / `clip.stop` result.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ClipLaunchResult {
    /// Predicted transport beat of the launch (best effort from the readback transport and
    /// the quantize grid; Render's schedule is authoritative, `live.state` confirms it).
    /// Absent = the next frame (no quantize).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at_beats: Option<f64>,
}

/// One meter reading (05 §6.4): luminance of premultiplied linear colour (W included).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct MeterLevels {
    /// Mean luminance.
    pub mean: f32,
    /// Peak luminance.
    pub peak: f32,
    /// Average linear RGB.
    pub color: [f32; 3],
}

/// One strip's meter in `meters`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StripMeterMsg {
    /// Strip document path: `/tracks/{id}` or `/buses/{id}` (the master is reported as
    /// `master_pre` / `master_post` of [`MetersMsg`], not as a strip).
    pub path: String,
    /// Post-gain levels (silent or skipped strips meter zero).
    pub levels: MeterLevels,
}

/// `meters` notification (latest-wins, ≤ 30/s; 05-11). Computed on the backend that renders
/// (CPU reduction or GPU reduction + readback).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct MetersMsg {
    /// Epoch of the readback.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Per strip, in mixer evaluation order.
    pub strips: Vec<StripMeterMsg>,
    /// Master before the epilogue.
    pub master_pre: MeterLevels,
    /// Master after the epilogue (what the outputs receive; no limiter).
    pub master_post: MeterLevels,
    /// Power meters, one per PSU of the output plan in document order (04 §6.5
    /// `MeterBlock.power`); absent without PSUs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub power: Vec<PsuMeterMsg>,
}

/// One PSU's power meter (04 §6.5 `PsuMeter`) in the `meters` notification.
///
/// For an estimate-only PSU (`Psu.enabled == false`) nothing is limited: `out_a == est_a`,
/// `limiting` is false and `gain_min` is the gain the limiter would apply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PsuMeterMsg {
    /// PSU id (`/stage/power` `psus[].id`).
    pub psu: String,
    /// Estimated current before limiting (A).
    pub est_a: f32,
    /// Estimated current after limiting, as sent (A).
    pub out_a: f32,
    /// Smallest gain over the PSU's zones, classes and port fuses, in `[0, 1]`.
    pub gain_min: f32,
    /// The limiter is reducing this PSU's output.
    pub limiting: bool,
    /// Estimated power before limiting (W).
    pub est_w: f32,
}

// ---------------------------------------------------------------------------------------------
// Show-derived notifications

/// One `ctl.slots` entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SlotInfo {
    /// Slot index (the `values` stream key).
    pub slot: u32,
    /// Live parameter path.
    pub path: String,
    /// Components (1 scalar, 2..4 vectors / colours).
    pub len: u8,
}

/// `ctl.slots` notification (per epoch).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct CtlSlotsMsg {
    /// Epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Slots.
    pub slots: Vec<SlotInfo>,
}

/// `stage.layout` notification (07 R2).
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct StageLayout {
    /// Epoch (low 32 bits, matches the LXB1 header).
    pub epoch: u32,
    /// Topology version.
    #[specta(type = Number)]
    pub topo_version: u64,
    /// Geometry version.
    #[specta(type = Number)]
    pub geom_version: u64,
    /// Pixels.
    pub len: u32,
    /// Emitters.
    pub emitter_count: u32,
}

/// `telemetry.layout` kernel (07 R9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct KernelInfo {
    /// Kernel index.
    pub id: u32,
    /// Node indices fused into it.
    pub nodes: Vec<u32>,
}

/// `telemetry.layout` instance (07 R9).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TelemetryInstance {
    /// Instance index (`NodeTiming.instance`).
    pub idx: u32,
    /// Owner (`GraphOwner` JSON, 02).
    #[specta(type = Unknown)]
    pub owner: Value,
    /// Graph id.
    pub graph: String,
    /// Node ids by node index.
    pub nodes: Vec<String>,
    /// Kernels.
    pub kernels: Vec<KernelInfo>,
    /// Document location of each node index (parallel to `nodes`; M1c-C1 X1/X5). Empty when
    /// every node is a node of the document graph itself (then `nodes[i]` is its id).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub origins: Vec<TelemetryNodeOrigin>,
}

/// Where a compiled node comes from in the document (07 §8.8 overlay inside subgraphs and on
/// converter glyphs).
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct TelemetryNodeOrigin {
    /// Inline subgraph host chain inside the instance's graph (outermost first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<String>,
    /// Node id inside that (inline) graph; for a hidden converter its derived id.
    pub node: String,
    /// For a hidden auto-converter node: the edge it converts (in the same inline graph).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<String>,
}

/// `telemetry.layout` notification (07 R9).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TelemetryLayout {
    /// Epoch (low 32 bits).
    pub epoch: u32,
    /// Instances.
    pub instances: Vec<TelemetryInstance>,
}

/// `diag` notification (full replace per epoch).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DiagMsg {
    /// Epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Doc rev compiled.
    #[specta(type = Number)]
    pub rev: u64,
    /// Diagnostics.
    pub diagnostics: Vec<wire::Diagnostic>,
}

/// `doc.reset` notification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocResetMsg {
    /// Current rev.
    #[specta(type = Number)]
    pub rev: u64,
    /// `"lag"`, `"project_open"`, `"recover"`, …
    pub reason: String,
}

/// `client.error` notification (async errors of notification-style requests).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ClientErrorMsg {
    /// Method.
    pub method: String,
    /// Path, if the error is about one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The error (`LuxError` JSON).
    pub error: LuxErrorData,
}

// ---------------------------------------------------------------------------------------------
// Graph / stage queries

/// `graph.types` params (07 R8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphTypesParams {
    /// Graph id.
    pub graph: String,
    /// Instance (`GraphOwner` JSON), first running instance if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub instance: Option<Value>,
}

/// One resolved port (07 R8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PortTypeInfo {
    /// Node id.
    pub node: String,
    /// Port key.
    pub port: String,
    /// `"in"` / `"out"`.
    pub dir: String,
    /// Resolved port type (`PortType` JSON, 02 §3).
    #[specta(type = Unknown)]
    pub resolved: Value,
    /// `"compile"`, `"control"` or `"render"`.
    pub rate: String,
    /// Frames of latency.
    pub latency: u32,
}

/// `graph.types` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphTypesResult {
    /// Ports.
    pub ports: Vec<PortTypeInfo>,
    /// Epoch the types belong to.
    #[specta(type = Number)]
    pub epoch: u64,
}

/// `graph.diagnostics` params (02 §19): the analysis diagnostics of a document graph.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphDiagnosticsParams {
    /// Graph id.
    pub graph: String,
}

/// One machine-applicable quick-fix (02 §19): apply `commands` as one `doc.apply` batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphQuickFix {
    /// Short label ("Replace with lux.gen.solid@1").
    pub label: String,
    /// `Command` JSON (01 §6), ready to apply in order.
    #[specta(type = Vec<Unknown>)]
    pub commands: Vec<Value>,
}

/// A diagnostic with its quick-fixes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphDiagnosticInfo {
    /// The diagnostic.
    pub diagnostic: wire::Diagnostic,
    /// Fixes (may be empty).
    pub fixes: Vec<GraphQuickFix>,
}

/// `graph.diagnostics` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphDiagnosticsResult {
    /// Diagnostics in compiler order.
    pub diagnostics: Vec<GraphDiagnosticInfo>,
}

/// `graph.node_types` params (M1c-B1 §8, 07 §8.2 catalogue): node type descriptors for the
/// editor.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct GraphNodeTypesParams {
    /// Graph whose shader node types (`user.shader:<sha256>`, 02 §10) are included, also those
    /// inside its inline subgraphs (built-in types only if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
}

/// `graph.node_types` result: descriptor JSON (the shape of the 02-20 descriptor export,
/// `apps/studio/src/gen/nodes.ts` `NodeDescriptor`), sorted by type ref.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GraphNodeTypesResult {
    /// Built-in descriptors plus the shader node types the graph uses.
    #[specta(type = Vec<Unknown>)]
    pub types: Vec<Value>,
    /// Shader nodes of the graph whose source does not reflect (`E0701`); their type stays
    /// unknown. Empty without a graph.
    #[serde(default)]
    pub diagnostics: Vec<wire::Diagnostic>,
}

/// `shader.reflect` params (M1c-B1 §8): reflect a WGSL source without changing anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderReflectParams {
    /// WGSL source with `//! lux.*` directives.
    pub source: String,
}

/// `shader.reflect` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderReflectResult {
    /// Node type ref (`user.shader:<sha256>`), absent when the source does not reflect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ty: Option<String>,
    /// Descriptor JSON of the node type (as in `graph.node_types`), when it reflects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub descriptor: Option<Value>,
    /// Every diagnostic, with source spans.
    pub diagnostics: Vec<wire::Diagnostic>,
}

/// `shader.enable` params (M1c-B1 §7.2): re-enable a shader suspected of losing the GPU.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderEnableParams {
    /// Node type ref (`user.shader:<sha256>`).
    pub ty: String,
}

/// `shader.enable` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderEnableResult {
    /// `true` if the shader was suspect (it is armed again and rebuilds on the GPU).
    pub was_suspect: bool,
}

/// `shader.status` params (M1c-B3): the build state of a graph's WGSL shader nodes, for the
/// shader code editor (07 §8.11, 02 §10.4 F3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderStatusParams {
    /// Graph id (its shader nodes are reported, those inside its inline subgraphs included).
    pub graph: String,
}

/// How a shader node is running (M1c-B3; 02 §10.4, M1c-B1 §6 step 4 and §7.2).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShaderBuildState {
    /// The current source reflects and nothing reports a problem with its build.
    Ok,
    /// The stored source does not reflect (e.g. a project saved with a broken source): the
    /// node renders black; `diagnostics` holds the reflection errors with spans.
    Invalid,
    /// The engine runs on the CPU backend: shader nodes are GPU-only and render black
    /// (`E0501`) until a GPU backend is active (`engine.gpu_retry`).
    CpuBackend,
    /// The shader was running when the GPU was lost (`W0704`): it builds black until
    /// `shader.enable {ty}`.
    Suspect,
    /// The GPU rejected the current version; its last good version keeps running until the
    /// new one builds (02 §10.4 F3, "last good version running").
    RejectedLastGood,
    /// The GPU rejected the current version and there is no last good version (this
    /// process never built one): the node renders black until the source is fixed.
    RejectedBlack,
}

/// One shader node's build state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderNodeStatus {
    /// Node id.
    pub node: String,
    /// Host chain of the inline subgraph holding the node (M1c-C1 X1, the `at` of its
    /// graph commands); empty (omitted) for a top-level node of the graph.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<String>,
    /// The node's type ref (`user.shader:<sha256>`), the `ty` of `shader.enable`.
    pub ty: String,
    /// How it runs. Precedence when several apply: `invalid`, `cpu_backend`, `suspect`,
    /// `rejected_last_good` / `rejected_black`, `ok`.
    pub state: ShaderBuildState,
    /// The diagnostics behind `state`, plus a hot-reload file rejection (the `.wgsl` file
    /// on disk does not reflect; the document keeps the last good source).
    #[serde(default)]
    pub diagnostics: Vec<wire::Diagnostic>,
}

/// `shader.status` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ShaderStatusResult {
    /// The installed epoch's backend.
    pub backend: RenderBackendKind,
    /// Every shader node of the graph and of its inline subgraphs, in node order, depth first
    /// (an inline host's shader nodes follow the host's place in that order).
    pub nodes: Vec<ShaderNodeStatus>,
}

/// `engine.gpu_retry` result (01 §8.4, E9): the operator retry of the GPU backend after a
/// device loss (also after the automatic re-creation attempts are exhausted).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GpuRetryResult {
    /// `true` if a device creation was started in the background; the show returns to the
    /// GPU when it succeeds (`engine.status.backend`).
    pub started: bool,
    /// Why nothing was started (the GPU backend is active, or the GPU is disabled), or what
    /// was started.
    pub detail: String,
}

/// `stage.pixel_geometry` params / REST query (07 R2).
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct PixelGeometryParams {
    /// Expected topology version (`409` if different).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub topo: Option<u64>,
    /// Expected geometry version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub geom: Option<u64>,
    /// Comma-separated sections: `pos`, `emitter`, `flags`, `pos_local`, `node`,
    /// `native_xy`, `uv` (default `pos,emitter,flags`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<String>,
    /// Canvas whose uv the `uv` section carries (required with `uv`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub canvas: Option<lux_core::id::CanvasId>,
}

impl PixelGeometryParams {
    /// The requested sections.
    ///
    /// # Errors
    /// [`crate::LuxError::InvalidParams`] for an unknown section, or `uv` without `canvas`.
    pub fn sections(&self) -> Result<crate::lxpg::LxpgFields, crate::LuxError> {
        let f = crate::lxpg::LxpgFields::parse(self.fields.as_deref())
            .map_err(|f| crate::LuxError::invalid_params(format!("unknown field `{f}`")))?;
        if f.has(crate::lxpg::LxpgFields::UV) && self.canvas.is_none() {
            return Err(crate::LuxError::invalid_params(
                "the `uv` section needs a `canvas`",
            ));
        }
        Ok(f)
    }
}

/// `params.list` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ParamsListParams {
    /// Path prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Only params with a live slot.
    #[serde(default)]
    pub live_only: bool,
}

// ---------------------------------------------------------------------------------------------
// Streams

/// `stream.open` params (01 §10.8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StreamOpenParams {
    /// Kind.
    pub kind: StreamKind,
    /// Rate (frames per second, ≤ render rate).
    pub rate_hz: f32,
    /// Kind-specific params ([`PixelsStreamParams`], [`NodeTapParams`], [`ValuesStreamParams`]).
    #[serde(default)]
    #[specta(type = Unknown)]
    pub params: Value,
}

/// `pixels` stream params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(default)]
pub struct PixelsStreamParams {
    /// Tap.
    pub tap: PixelTap,
    /// Mixer track index for `tap = "track"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<u16>,
    /// Track id for `tap = "track"` (wins over `track`; resolved by the engine per epoch,
    /// so the stream follows the track across recompiles and reorders).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    /// Format.
    pub format: PixelFormat,
    /// `[first, end)` PixelTable range.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<[u32; 2]>,
    /// Decimation (every n-th pixel).
    pub decimate: u16,
    /// Encoding.
    pub encoding: PixelEncoding,
    /// Bandwidth cap (kbit/s); 0 = none.
    pub max_kbps: u32,
}

impl Default for PixelsStreamParams {
    fn default() -> Self {
        Self {
            tap: PixelTap::Master,
            track: None,
            track_id: None,
            format: PixelFormat::Rgb8,
            range: None,
            decimate: 1,
            encoding: PixelEncoding::DeltaLz4,
            max_kbps: 0,
        }
    }
}

/// `node_tap` preview spec.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(untagged)]
pub enum NodeTapPreview {
    /// Thumbnail image.
    Thumb {
        /// `[w, h]`.
        thumb: [u16; 2],
    },
    /// `"scalar"`: the port's control value.
    Scalar(String),
}

/// `node_tap` stream params (07 R14).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct NodeTapParams {
    /// Graph.
    pub graph: String,
    /// Instance (`GraphOwner` JSON); a budgeted preview instance is created if absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub instance: Option<Value>,
    /// Node.
    pub node: String,
    /// Output port.
    pub port: String,
    /// Preview kind.
    pub preview: NodeTapPreview,
    /// Inline subgraph host chain inside `graph` (outermost first; `node` is then a node of
    /// that inline graph). Empty: `node` is a node of the document graph (M1c-C1 X1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<String>,
}

/// `telemetry_frames` stream params (01 §17.1, 07 §8.8, M1c-C1 X5).
///
/// The stream carries one LXB1 kind-7 message per send (at the stream's `rate_hz`, at most
/// 30 Hz) holding every rendered frame since the previous send, up to
/// [`crate::stream::telemetry::MAX_RECORDS`] (older frames are dropped and counted). See
/// [`crate::stream::telemetry`] for the binary layout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(default)]
pub struct TelemetryFramesParams {
    /// Include per-node timings (`false`: frame and phase timings only).
    pub nodes: bool,
    /// Only node timings of these instances (`telemetry.layout` `idx`); all if absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instances: Option<Vec<u32>>,
    /// At most this many node entries per frame (1..=64; the engine's top-64 by cost).
    pub max_nodes: u16,
}

impl Default for TelemetryFramesParams {
    fn default() -> Self {
        Self {
            nodes: true,
            instances: None,
            max_nodes: 64,
        }
    }
}

/// Why the engine ended a stream on its own (`stream.closed`, A2 deviation 12).
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StreamClosedReason {
    /// The tapped track, graph or node was removed from the document.
    TargetRemoved,
    /// The project was closed or replaced (`project.open`, recover).
    ProjectClosed,
    /// The engine could not keep serving the stream (the message says why).
    Failed,
}

/// `stream.closed` notification: the engine ended a stream. It sends no more frames, the id is
/// free on the connection, and a later `stream.close` of it answers `NotFound`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StreamClosedMsg {
    /// Stream.
    pub stream_id: u16,
    /// Stream kind.
    pub kind: StreamKind,
    /// Why.
    pub reason: StreamClosedReason,
    /// Human-readable detail with names, never ids alone (e.g. "Track \"Glow\" was removed").
    pub message: String,
}

/// `values` stream params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ValuesStreamParams {
    /// Only these slots (all if absent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slots: Option<Vec<u32>>,
}

/// `stream.open` result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StreamOpenResult {
    /// Allocated id (the LXB1 `stream_id`).
    pub stream_id: u16,
}

/// `stream.update` params.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StreamUpdateParams {
    /// Stream.
    pub stream_id: u16,
    /// Force a keyframe (07 R3).
    #[serde(default)]
    pub force_keyframe: bool,
    /// New rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_hz: Option<f32>,
    /// New kind-specific params.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub params: Option<Value>,
}

/// `stream.close` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct StreamCloseParams {
    /// Stream.
    pub stream_id: u16,
}

// ---------------------------------------------------------------------------------------------
// Projects and assets

/// `project.new` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ProjectNewParams {
    /// Where to create it.
    pub path: String,
    /// Project name.
    pub name: String,
}

/// `project.open` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ProjectOpenParams {
    /// Project path (directory or zip).
    pub path: String,
    /// Options.
    #[serde(default)]
    pub opts: wire::OpenOpts,
}

/// `project.save` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ProjectSaveParams {
    /// Options.
    #[serde(default)]
    pub opts: wire::SaveOpts,
}

/// `project.save_as` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ProjectSaveAsParams {
    /// Target path.
    pub path: String,
    /// Options.
    #[serde(default)]
    pub opts: wire::SaveOpts,
}

/// `project.recover` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ProjectRecoverParams {
    /// Choice.
    pub choice: wire::RecoveryChoice,
}

/// `asset.upload.begin` params (01 §10.10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UploadBeginParams {
    /// File name (extension picks the stored blob's extension).
    pub name: String,
    /// Total bytes.
    #[specta(type = Number)]
    pub size: u64,
    /// Expected sha256 (lowercase hex).
    pub sha256: String,
    /// MIME type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
}

/// `asset.upload.begin` result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UploadBeginResult {
    /// Upload id (the LXB1 `stream_id` of kind `0x80` chunks).
    pub upload_id: u16,
    /// Bytes per chunk (every chunk but the last is exactly this long).
    pub chunk_size: u32,
}

/// `asset.upload.end` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UploadEndParams {
    /// Upload id.
    pub upload_id: u16,
}

/// `asset.upload.end` / `POST /api/v1/assets` result: register it with
/// `Command::Asset({op: "register", asset})`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UploadEndResult {
    /// Asset id.
    pub asset_id: String,
    /// sha256 (lowercase hex).
    pub hash: String,
    /// The `AssetRef` to register (06 §16.7).
    #[specta(type = Unknown)]
    pub asset: Value,
}

/// `PUT /api/v1/params/{*path}` body.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ParamPutBody {
    /// Value.
    #[specta(type = Unknown)]
    pub value: Value,
    /// `"live"` (default) or `"doc"`.
    #[serde(default)]
    pub mode: ParamWriteMode,
}

/// Where a REST param write goes.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ParamWriteMode {
    /// Live override.
    #[default]
    Live,
    /// Document default (undoable command).
    Doc,
}

/// JSON-RPC error object (01 §21).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct RpcErrorObject {
    /// JSON-RPC code.
    pub code: i32,
    /// Human-readable message.
    pub message: String,
    /// `LuxError` JSON (`{code: "Busy", …}`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<LuxErrorData>,
}

// ---------------------------------------------------------------------------------------------
// Pairing (01 §15.3, 07 §2.3)

/// `POST /api/v1/pair` body: exchange a pairing code for a device token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PairRequest {
    /// The 6-digit code.
    pub code: String,
    /// Name of the new device (`"iPad FOH"`), stored with its token.
    #[serde(default)]
    pub device_name: String,
}

impl std::fmt::Debug for PairRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairRequest")
            .field("code", &"<redacted>")
            .field("device_name", &self.device_name)
            .finish()
    }
}

/// `POST /api/v1/pair/local` body: a session token for a browser on the engine's machine.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct PairLocalRequest {
    /// Name of the browser (`"Chrome on studio-pc"`), for the token list.
    #[serde(default)]
    pub device_name: String,
}

/// Result of `POST /api/v1/pair` and `POST /api/v1/pair/local`. The token is shown once.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PairResult {
    /// Bearer token for `session.hello` / REST.
    pub token: String,
    /// Role the token grants.
    pub role: String,
    /// `true` for a session token (valid until the engine stops; pair again after a
    /// restart), `false` for a stored device token.
    pub session: bool,
}

impl std::fmt::Debug for PairResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairResult")
            .field("token", &"<redacted>")
            .field("role", &self.role)
            .field("session", &self.session)
            .finish()
    }
}

/// `auth.pairing.start` params (admin).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PairingStartParams {
    /// Role of the device token (default `operator`).
    #[serde(default = "default_pairing_role")]
    pub role: crate::auth::Role,
    /// Display name for the device (default: the name sent with `POST /api/v1/pair`).
    #[serde(default)]
    pub name: String,
    /// Code lifetime in seconds (default 120, 10 … 3600).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_s: Option<u32>,
}

const fn default_pairing_role() -> crate::auth::Role {
    crate::auth::Role::Operator
}

/// `auth.pairing.start` result.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PairingStartResult {
    /// The 6 digits to type on the new device.
    pub code: String,
    /// Role the redeemed token gets.
    pub role: String,
    /// Seconds until the code expires.
    pub expires_in_s: u32,
}

impl std::fmt::Debug for PairingStartResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingStartResult")
            .field("code", &"<redacted>")
            .field("role", &self.role)
            .field("expires_in_s", &self.expires_in_s)
            .finish()
    }
}

// ---------------------------------------------------------------------------------------------
// Devices (04 §12.2, topic `devices`)

/// Health state of an output device (04 §12.2).
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub enum DeviceHealthState {
    /// The controller is disabled.
    Disabled,
    /// Nothing known yet (outputs disarmed, nothing sent).
    Unknown,
    /// Confirmed by the device (replies).
    Online,
    /// Sending with problems (errors, drops, late frames).
    Degraded,
    /// Sends keep failing.
    Offline,
    /// Interface change or resume; re-warming.
    Stale,
    /// Sending without errors; the protocol gives no confirmation.
    SendOnly,
}

/// Why a device is not healthy (04 §12.2 `HealthReason`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub enum DeviceHealthReason {
    /// Sends fail; the text is the last OS error.
    SendErrors(String),
    /// The socket buffer was full (would-block drops) or frames went out late.
    Overrun,
}

/// One device in the `devices` topic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DeviceHealthInfo {
    /// Controller id.
    pub device: String,
    /// Controller name.
    pub name: String,
    /// Protocol (`artnet`, `sacn`, `ddp`).
    pub protocol: String,
    /// Destination `ip:port`.
    pub dest: String,
    /// State.
    pub state: DeviceHealthState,
    /// Reasons for `Degraded` / `Offline`.
    pub reasons: Vec<DeviceHealthReason>,
    /// Packets per second.
    pub pps: f32,
    /// Bytes per second.
    pub bps: f32,
    /// Device frames per second.
    pub fps: f32,
    /// Hard send errors per second.
    pub errors_per_s: f32,
    /// Would-block drops since start.
    #[specta(type = Number)]
    pub eagain_drops: u64,
    /// Late frame sends since start.
    #[specta(type = Number)]
    pub late_frames: u64,
    /// Packets sent since start.
    #[specta(type = Number)]
    pub packets: u64,
    /// Round trip time, if the protocol replies (none in M1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f32>,
    /// Milliseconds since the last successful send.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub last_send_ms_ago: Option<u64>,
}

/// `devices` topic payload: the health of every output device. Sent when a state changes
/// and at most once a second while counters move; a new subscriber gets the latest one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DevicesMsg {
    /// Epoch of the output plan the devices belong to.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Outputs armed.
    pub armed: bool,
    /// Devices, in plan order.
    pub devices: Vec<DeviceHealthInfo>,
}

// ---------------------------------------------------------------------------------------------
// Recent projects

/// One entry of `project.list_recent`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct RecentProject {
    /// Project path (directory or zip).
    pub path: String,
    /// Project name when it was last open.
    pub name: String,
    /// When it was last opened or saved (Unix ms).
    #[specta(type = Number)]
    pub opened_ms: u64,
}

/// `project.list_recent` result, newest first.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct ProjectListRecentResult {
    /// Entries.
    pub items: Vec<RecentProject>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn topic_names_match_serde() {
        for t in Topic::ALL {
            assert_eq!(serde_json::to_value(t).unwrap(), json!(t.method()));
        }
        let bits: u32 = Topic::ALL.iter().map(|t| t.bit()).sum();
        assert_eq!(bits.count_ones() as usize, Topic::ALL.len());
    }

    #[test]
    fn live_set_shapes() {
        let one: LiveSetParams =
            serde_json::from_value(json!({"path": "/mixer/master/intensity", "value": 0.5}))
                .unwrap();
        assert!(matches!(one, LiveSetParams::One(_)));
        let many: LiveSetParams =
            serde_json::from_value(json!({"items": [{"path": "/a", "value": 1}]})).unwrap();
        assert!(matches!(many, LiveSetParams::Many { items } if items.len() == 1));
    }

    #[test]
    fn hello_auth_is_redacted_in_debug() {
        let a = HelloAuth::Token {
            token: "secret".into(),
        };
        assert!(!format!("{a:?}").contains("secret"));
    }

    #[test]
    fn pixels_params_defaults() {
        let p: PixelsStreamParams = serde_json::from_value(json!({"format": "rgbw8"})).unwrap();
        assert_eq!(p.format, PixelFormat::Rgbw8);
        assert_eq!(p.encoding, PixelEncoding::DeltaLz4);
        assert_eq!(p.decimate, 1);
    }
}
