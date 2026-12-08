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

    /// Validate a parameter value against the param's declaration (02 §5.2; validation layers
    /// L2 type/shape and L3 range) and classify the edit (02 §4.7 `SetParam` dirt).
    ///
    /// The default implementation knows only existence (via [`NodeCatalog::has_type`] and
    /// [`NodeCatalog::param_default`]): it stores the value as given and classifies every edit
    /// as structural, which is always correct (a recompile) but never takes the value-only
    /// fast path.
    ///
    /// # Errors
    /// [`ParamCheckError`].
    fn check_param(
        &self,
        type_id: &str,
        param: &str,
        value: &serde_json::Value,
    ) -> Result<ParamCheck, ParamCheckError> {
        if !self.has_type(type_id) {
            return Err(ParamCheckError::UnknownType);
        }
        if self.param_default(type_id, param).is_none() {
            return Err(ParamCheckError::UnknownParam);
        }
        Ok(ParamCheck {
            stored: value.clone(),
            clamped: false,
            live: None,
        })
    }

    /// Validate a WGSL shader node source (02 §10: directives, naga parse and validation,
    /// entry point) and make its node type known; returns the type id
    /// (`user.shader:<sha256>`). An `Err` carries the human-readable error with its line and
    /// column.
    ///
    /// The default implementation supports no shader nodes.
    ///
    /// # Errors
    /// The shader's error text.
    fn prepare_shader(&self, source: &str) -> Result<String, String> {
        let _ = source;
        Err("shader nodes are not supported by this node catalog".to_owned())
    }

    /// The real nodes and edges that replace the auto-converter chain of `edge` in `graph`
    /// (`materialize_converter`, 02 §3.6, M1c-C1 X2): exactly the hidden nodes and edges the
    /// compiler's converter pass would insert (same derived ids, same params), so their state
    /// survives. `Err` (human-readable) if the edge needs no converter node or the types do not
    /// resolve.
    ///
    /// The default implementation knows no converters.
    ///
    /// # Errors
    /// Why the edge cannot be materialized.
    fn materialize_converter(
        &self,
        graph: &lux_model::doc::graph::Graph,
        edge: lux_core::id::EdgeId,
    ) -> Result<MaterializedChain, String> {
        let _ = (graph, edge);
        Err("converters are not supported by this node catalog".to_owned())
    }
}

/// Outcome of [`NodeCatalog::materialize_converter`]: the converter nodes in chain order
/// (source side first) and the edges `source → conv₁ → … → convₙ → destination`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MaterializedChain {
    /// Converter nodes with their derived ids.
    pub nodes: Vec<lux_model::doc::graph::NodeInstance>,
    /// Chain edges with their derived ids.
    pub edges: Vec<lux_model::doc::graph::Edge>,
}

/// Outcome of [`NodeCatalog::check_param`].
#[derive(Clone, Debug, PartialEq)]
pub struct ParamCheck {
    /// The value to store in the Document (the request, clamped to the param's range when
    /// `clamped`).
    pub stored: serde_json::Value,
    /// The request was out of range and has been clamped (L3: warning, or rejection in
    /// strict mode).
    pub clamped: bool,
    /// For live (slot-backed) params: the value in the slot encoding accepted by
    /// `ParamMetaRt::encode_json` (a number or an array of numbers), used for the value-only
    /// fast path (01 §7.3). `None` for structural / compile-rate params, whose edits
    /// recompile the graph.
    pub live: Option<serde_json::Value>,
}

/// Why [`NodeCatalog::check_param`] rejected a value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ParamCheckError {
    /// The node type is unknown.
    #[error("unknown node type")]
    UnknownType,
    /// The node type has no such parameter.
    #[error("unknown parameter")]
    UnknownParam,
    /// The value does not have the parameter's type or shape.
    #[error("{0}")]
    Invalid(String),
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
    /// The commands are recorded history being replayed (undo inverses, redo forwards, txn
    /// abort). Policy checks that could reject content the document already held (L3 clamping,
    /// string limits, name uniqueness, unknown node types or params) are skipped; structural
    /// checks (existence, duplicate ids, references) still run.
    pub replay: bool,
    /// The envelope's `force` option (03 §16.4): geometry commands apply to locked props.
    pub force: bool,
    /// Warnings collected during apply (clamped values …).
    pub warnings: Vec<lux_core::Diagnostic>,
}

impl std::fmt::Debug for ApplyCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplyCx")
            .field("origin", self.origin)
            .field("limits", self.limits)
            .field("strict", &self.strict)
            .field("replay", &self.replay)
            .field("force", &self.force)
            .field("warnings", &self.warnings.len())
            .finish_non_exhaustive()
    }
}

/// What a successful command apply produced (01 §6.2).
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// The command as applied, when it differs from the request (server-generated ids filled
    /// in, 01 §6.5 `UndoEntry.forward`). `None`: the request itself is the applied form.
    pub forward: Option<Command>,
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
    /// Existing entity or property replaced; the patch serializes the current value at `path`
    /// (RFC 6902 `replace`).
    Upsert {
        /// Path.
        path: DocPath,
    },
    /// Object member created (entity added to a map, param stored for the first time); the
    /// patch serializes the current value at `path` (RFC 6902 `add`).
    Add {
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
    /// A name that must be unique (case-insensitive) is already used.
    #[error("name at {path} is already used by {other}")]
    DuplicateName {
        /// Path of the name.
        path: DocPath,
        /// The entity already using it.
        other: AnyId,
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
    /// A geometry command (transform, model, parent) names a locked prop and the envelope
    /// does not carry `force: true` (03 §16.4).
    #[error("prop {prop} is locked (send the command with `force: true` to edit it anyway)")]
    Locked {
        /// The locked prop.
        prop: AnyId,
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
