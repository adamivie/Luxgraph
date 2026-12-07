//! Wire types (01 §10.2–§10.4). TS generation (specta, 01 §10.2) is added by the api owner on
//! these types; document payloads stay canonical JSON.

use std::collections::BTreeSet;

use compact_str::CompactString;
use lux_commands::AnyId as Ulid;
use lux_core::rt::event::ClientKind;
use lux_core::{DocRev, Epoch};
use serde::{Deserialize, Serialize};

use crate::auth::Permission;

/// Protocol major of this build.
pub const PROTOCOL_MAJOR: u32 = 1;
/// Protocol minor of this build.
pub const PROTOCOL_MINOR: u32 = 0;
/// WebSocket subprotocol.
pub const SUBPROTOCOL: &str = "luxgraph.v1";

/// `{major, minor}`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolVersion {
    /// Major.
    pub major: u32,
    /// Minor.
    pub minor: u32,
}

/// Client identification in `session.hello`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    /// Name (`"lux-studio"`).
    pub name: String,
    /// Version.
    pub version: String,
    /// Kind.
    pub kind: ClientKind,
    /// Install instance id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<Ulid>,
}

/// Credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// Reconnect request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeRequest {
    /// Previous session.
    pub session: Ulid,
    /// Last seq the client sent.
    pub last_seq: u64,
    /// Doc rev the client holds.
    pub doc_rev: DocRev,
}

/// `session.hello` params.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResumeOutcome {
    /// Patches replayed.
    Ok,
    /// Client must snapshot.
    ResyncRequired,
}

/// `session.hello` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    /// Session.
    pub session: Ulid,
    /// Assigned client id.
    pub client_id: u32,
    /// Negotiated protocol.
    pub protocol: ProtocolVersion,
    /// Role name.
    pub role: CompactString,
    /// Permissions.
    pub permissions: BTreeSet<Permission>,
    /// Negotiated features.
    pub features: BTreeSet<String>,
    /// Current doc rev.
    pub doc_rev: DocRev,
    /// Current show epoch.
    pub show_epoch: Epoch,
    /// Resume outcome, if requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<ResumeOutcome>,
}

/// Why the engine is in safe mode (01 §16.5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineStatus {
    /// Engine version.
    pub version: String,
    /// Open project name / path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Doc rev.
    pub doc_rev: DocRev,
    /// Show epoch.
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
}

/// Notification topics (01 §10.4) the M1 server publishes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    /// Delivery class.
    #[must_use]
    pub const fn delivery(self) -> Delivery {
        match self {
            Self::LiveState | Self::EngineStatus | Self::Health | Self::Telemetry => {
                Delivery::LatestWins
            }
            Self::Log => Delivery::Lossy,
            _ => Delivery::Reliable,
        }
    }
}
