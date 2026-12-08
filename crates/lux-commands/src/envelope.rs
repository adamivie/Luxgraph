//! Envelopes, origins and result types (01 §6.3, §6.5).

use compact_str::CompactString;
use lux_core::Id;
use lux_core::rt::event::ClientKind;
use lux_core::{Diagnostic, DocRev};
use serde::{Deserialize, Serialize};

use crate::command::Command;

/// An untyped entity id (any ULID-keyed entity): created ids, touched ids, agent sessions.
/// Serializes as the canonical 26-character ULID text.
pub type AnyId = Id<()>;

/// Connection-scoped client id, assigned by `lux-api` at `session.hello` (never reused while the
/// engine runs). `ClientId(0)` is the engine itself (load-time repairs, system ops).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientId(pub u32);

impl ClientId {
    /// The engine / system pseudo-client.
    pub const SYSTEM: Self = Self(0);
}

/// Gesture id (client-chosen, unique per client).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GestureId(pub u64);

/// Transaction id (server-assigned by `txn.begin`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TxnId(pub u64);

/// Undo entry id (monotonic per engine run).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UndoEntryId(pub u64);

/// Who issued a change (01 §6.5). Recorded on undo entries and patch origins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// Client.
    pub client: ClientId,
    /// Client kind.
    pub kind: ClientKind,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<CompactString>,
    /// Agent session (undo scope `"mine"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<AnyId>,
}

impl Origin {
    /// The engine itself (load repairs, recovery replay, system ops).
    #[must_use]
    pub fn system() -> Self {
        Self {
            client: ClientId::SYSTEM,
            kind: ClientKind::Script,
            user: None,
            session: None,
        }
    }
}

/// Whether an envelope records an undo entry (01 §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoPolicy {
    /// Record (default).
    #[default]
    Record,
    /// Do not record (system ops, cosmetic writes, undo/redo application). Still journaled.
    Skip,
}

/// Coalescing group (01 §6.6).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupRef {
    /// Part of an open gesture.
    Gesture(GestureId),
    /// Part of an open transaction.
    Txn(TxnId),
}

/// One atomic batch of commands (01 §6.3). `cmd.apply` params are this minus `client`,
/// which `lux-api` fills from the connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandEnvelope {
    /// Issuing client (filled by the API, never trusted from the wire).
    #[serde(default = "system_client", skip_deserializing)]
    pub client: ClientId,
    /// Per-client monotonic sequence number; dedupe window 1024.
    pub seq: u64,
    /// Commands, applied atomically in order.
    pub commands: Vec<Command>,
    /// Undo label; default derived from the commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Undo policy.
    #[serde(default)]
    pub undo: UndoPolicy,
    /// Gesture / transaction group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupRef>,
    /// Optimistic-concurrency precondition (01 §14.2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_rev: Option<DocRev>,
    /// Validate and report only; never mutates.
    #[serde(default)]
    pub dry_run: bool,
    /// Command option (03 §16.4): apply geometry commands to locked props anyway. Without it a
    /// transform/model/parent edit of a prop whose `locked` is set fails with
    /// [`ValidationReason::Locked`](crate::ValidationReason::Locked). Recorded history (undo,
    /// redo, txn abort) is never refused by a lock, so an inverse always applies.
    #[serde(default, skip_serializing_if = "is_false")]
    pub force: bool,
}

fn system_client() -> ClientId {
    ClientId::SYSTEM
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` signature
const fn is_false(b: &bool) -> bool {
    !*b
}

/// Result of a successfully applied envelope (01 §6.3).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ApplyResult {
    /// Document revision after the batch (unchanged for `dry_run`).
    pub rev: DocRev,
    /// Server-generated ids, in creation order.
    #[serde(default)]
    pub created: Vec<AnyId>,
    /// Undo entry the batch was recorded into (new or coalesced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_entry: Option<UndoEntryId>,
    /// Warnings (clamped values) or dry-run diagnostics.
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}
