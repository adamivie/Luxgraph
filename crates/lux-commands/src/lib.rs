//! # lux-commands
//!
//! The document command layer of 01 §6 / §10.5 (M1a, owner key **commands**).
//!
//! The spec sketches these types under `lux-model::command`; they live in their own crate so
//! that `lux-model` stays a data-only crate and the command processor can grow (dedupe,
//! undo, transactions, gestures, patch generation) without touching every subsystem's build.
//! `lux-model` remains the single home of the data they edit.
//!
//! | Module | Contents |
//! |---|---|
//! | [`path`] | [`DocPath`]: RFC 6901 JSON Pointer into the canonical document view |
//! | [`command`] | [`Command`] (01 §6.1), [`SetProperty`], [`ListOp`], subsystem command enums |
//! | [`envelope`] | [`CommandEnvelope`], [`Origin`], [`ClientId`], [`ApplyResult`] (01 §6.3) |
//! | [`handler`] | [`CommandHandler`], [`ApplyCx`], [`Applied`], [`Change`], [`CmdError`] (01 §6.2/§6.4) |
//! | [`patch`] | [`PatchOp`] (RFC 6902), [`DocPatch`], [`PatchOrigin`] (01 §10.5) |
//! | [`view`] | canonical JSON view of a `Document` (`doc.snapshot`, `doc.get`, patch values) |
//! | [`undo`] | [`UndoLog`], [`UndoEntry`], [`CoalesceKey`] (01 §6.5/§6.6) |
//! | [`txn`] | [`TxnTable`]: multi-request transactions (01 §6.3) |
//! | [`gesture`] | [`GestureTable`]: edit-mode gestures (01 §5.5/§6.6) |
//! | [`live`] | [`LiveOp`] framework variants (01 §5.4) |
//! | [`processor`] | [`CommandProcessor`]: the Control-thread batch algorithm (01 §6.3) |
//! | [`handlers`] | per-subsystem [`CommandHandler`] impls and the dispatcher |
//!
//! Nothing here runs on a real-time thread: everything executes on Control (spine §5).

pub mod command;
pub mod envelope;
pub mod gesture;
pub mod handler;
pub mod handlers;
mod json;
pub mod live;
pub mod patch;
pub mod path;
pub mod processor;
mod schema;
pub mod stage_ops;
pub mod txn;
pub mod undo;
pub mod view;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod testutil;

pub use command::{
    AssetCommand, Command, GraphCommand, GraphEdit, ListOp, MixerCommand, NodeMove, ProjectCommand,
    SetProperty, StageCommand, SubgraphPath,
};
pub use envelope::{
    AnyId, ApplyResult, ClientId, CommandEnvelope, GestureId, GroupRef, Origin, TxnId, UndoEntryId,
    UndoPolicy,
};
pub use gesture::{
    GestureBegin, GestureBeginResult, GestureEnd, GestureFinish, GestureTable, Preempted,
};
pub use handler::{
    Applied, ApplyCx, Change, CmdError, CommandHandler, DocLimits, MaterializedChain, NodeCatalog,
    ParamCheck, ParamCheckError, ValidationReason,
};
pub use live::{LiveOp, OutputOp, SlotResolver, TransportOp};
pub use patch::{DocPatch, PatchError, PatchOp, PatchOrigin};
pub use path::{DocPath, DocPathError, Seg};
pub use processor::{BatchOutcome, CommandProcessor, ProcessorConfig};
pub use txn::{OpenTxn, TxnAbortReport, TxnTable};
pub use undo::{
    CoalesceKey, CoalesceKind, CoalesceState, HistoryItem, RecordBatch, UndoConfig, UndoEntry,
    UndoLog, UndoScope,
};
