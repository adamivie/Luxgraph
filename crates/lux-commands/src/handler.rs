//! Handler framework and validation errors (01 §6.2, §6.4).

use crate::envelope::AnyId;
use lux_core::IdGen;
use lux_model::{DirtySet, Document, ParamPath};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::command::Command;
use crate::envelope::Origin;
use crate::path::DocPath;
use crate::undo::CoalesceKey;

/// Node-type metadata the handlers need, without depending on `lux-graph` (which would create
/// a dependency cycle once `lux-graph` consumes commands). `lux-engine` implements it over the
/// graph crate's node registry.
pub trait NodeCatalog: Send + Sync {
    /// `true` if `type_id` (e.g. `"lux.noise@1"`) is a known node type.
    fn has_type(&self, type_id: &str) -> bool;
    /// Canonical JSON default of parameter `param` of node type `type_id`, if it exists.
    fn param_default(&self, type_id: &str, param: &str) -> Option<serde_json::Value>;
}

/// Document size limits checked by handlers (validation layer L4, 01 §6.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocLimits {
    /// Max nodes per graph (default 10 000).
    pub max_nodes_per_graph: u32,
    /// Max props (default 100 000).
    pub max_props: u32,
    /// Max JSON payload of a single command, bytes (default 16 MiB).
    pub max_payload_bytes: u32,
    /// Max string length of names/labels, bytes (default 4096).
    pub max_string_bytes: u32,
}

impl Default for DocLimits {
    fn default() -> Self {
        Self {
            max_nodes_per_graph: 10_000,
            max_props: 100_000,
            max_payload_bytes: 16 << 20,
            max_string_bytes: 4096,
        }
    }
}

/// Context passed to every handler.
pub struct ApplyCx<'a> {
    /// Node-type metadata (02).
    pub catalog: &'a dyn NodeCatalog,
    /// Id generator for server-generated ids.
    pub id_gen: &'a mut IdGen,
    /// Issuer.
    pub origin: &'a Origin,
    /// Limits.
    pub limits: &'a DocLimits,
    /// Reject (instead of clamp + warn) out-of-range values (validation L3; `session.set {strict}`).
    pub strict: bool,
    /// Warnings collected during apply (clamped values …).
    pub warnings: Vec<lux_core::Diagnostic>,
}

impl std::fmt::Debug for ApplyCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplyCx")
            .field("origin", self.origin)
            .field("limits", self.limits)
            .field("strict", &self.strict)
            .field("warnings", &self.warnings.len())
            .finish_non_exhaustive()
    }
}

/// What a successful command apply produced (01 §6.2).
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// Applying these (in order) restores the pre-state exactly.
    pub inverse: SmallVec<[Command; 1]>,
    /// Dirty classes / ids for the compiler (01 §7.2).
    pub dirty: DirtySet,
    /// Change records for patch generation (01 §10.5).
    pub changes: SmallVec<[Change; 4]>,
    /// Server-generated ids.
    pub created: SmallVec<[AnyId; 2]>,
    /// Implicit-coalescing key (01 §6.6 rule 3).
    pub coalesce_key: Option<CoalesceKey>,
    /// Entity ids touched (scoped-undo conflict checks).
    pub touched: SmallVec<[AnyId; 8]>,
}

/// A change record (01 §6.2) → one RFC 6902 op.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Entity or property replaced/created; the patch serializes the current value at `path`.
    Upsert {
        /// Path.
        path: DocPath,
    },
    /// Removed.
    Remove {
        /// Path.
        path: DocPath,
    },
    /// Array insert.
    ListInsert {
        /// List.
        list: DocPath,
        /// Index.
        index: u32,
    },
    /// Array remove.
    ListRemove {
        /// List.
        list: DocPath,
        /// Index.
        index: u32,
    },
    /// Array move.
    ListMove {
        /// List.
        list: DocPath,
        /// From.
        from: u32,
        /// To.
        to: u32,
    },
}

/// Applies one family of commands.
pub trait CommandHandler {
    /// The command family.
    type Cmd;
    /// Validate and apply to `doc`. Atomic per command: on `Err`, `doc` is untouched
    /// (handlers may rely on the batch-level imbl snapshot restore for multi-step internals).
    ///
    /// # Errors
    /// [`CmdError`] (validation layers L2–L4).
    fn apply(
        &self,
        doc: &mut Document,
        cmd: &Self::Cmd,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError>;
}

/// Structural / policy / limit validation failure reasons (01 §6.4 L2–L4).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "reason", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ValidationReason {
    /// Path does not resolve.
    #[error("no such path {path}")]
    NoSuchPath {
        /// Path.
        path: DocPath,
    },
    /// Referenced id does not exist.
    #[error("dangling id {id}")]
    DanglingId {
        /// Id.
        id: AnyId,
    },
    /// Client-supplied id already exists.
    #[error("duplicate id {id}")]
    DuplicateId {
        /// Id.
        id: AnyId,
    },
    /// List index out of range.
    #[error("index {index} out of range (len {len})")]
    IndexOutOfRange {
        /// Index.
        index: u32,
        /// Length.
        len: u32,
    },
    /// Value of the wrong type / shape.
    #[error("type mismatch at {path}: {message}")]
    TypeMismatch {
        /// Path.
        path: DocPath,
        /// Detail.
        message: String,
    },
    /// Out-of-range value in strict mode.
    #[error("value out of range at {path}")]
    OutOfRange {
        /// Path.
        path: DocPath,
    },
    /// `expect` / `expect_id` precondition failed.
    #[error("precondition failed at {path}")]
    ExpectFailed {
        /// Path.
        path: DocPath,
    },
    /// Read-only or derived property.
    #[error("property {path} is read-only")]
    ReadOnly {
        /// Path.
        path: DocPath,
    },
    /// Unknown node type.
    #[error("unknown node type {type_id}")]
    UnknownNodeType {
        /// Type id.
        type_id: String,
    },
    /// A limit was exceeded (L4).
    #[error("limit exceeded: {limit}")]
    LimitExceeded {
        /// Which limit (`"max_nodes_per_graph"` …).
        limit: String,
    },
    /// Document invariant (D1/D2) violated after the batch.
    #[error("invariant violated: {message}")]
    Invariant {
        /// Detail.
        message: String,
    },
}

/// Command / batch failure.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum CmdError {
    /// Validation failure of command `index` in the batch; the document is unchanged.
    #[error("command {index} failed validation: {reason}")]
    ValidationFailed {
        /// Command index in the envelope.
        index: u32,
        /// Reason.
        reason: ValidationReason,
    },
    /// Authorization failure (L1).
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// `base_rev` precondition failed (01 §14.2).
    #[error("conflict: document is at rev {}, envelope based on {}", current.0, base.0)]
    RevConflict {
        /// Envelope's base.
        base: lux_core::DocRev,
        /// Current rev.
        current: lux_core::DocRev,
    },
    /// Scoped undo / txn abort blocked by newer entries of other origins.
    #[error("conflict with undo entries {blocking:?}")]
    UndoConflict {
        /// Blocking entries.
        blocking: Vec<crate::envelope::UndoEntryId>,
    },
    /// Nothing to undo / redo.
    #[error("nothing to {0}")]
    NothingTo(&'static str),
    /// Unknown gesture / transaction id.
    #[error("unknown group")]
    UnknownGroup,
    /// Live path does not exist or is not live-capable.
    #[error("not a live parameter: {0}")]
    NotLive(ParamPath),
}

impl CmdError {
    /// Wrap a reason for command `index`.
    #[must_use]
    pub fn at(index: u32, reason: ValidationReason) -> Self {
        Self::ValidationFailed { index, reason }
    }
}
