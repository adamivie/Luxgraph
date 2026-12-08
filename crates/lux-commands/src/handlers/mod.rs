//! Per-subsystem [`CommandHandler`](crate::CommandHandler) implementations and the dispatcher.
//!
//! One submodule per top-level [`Command`] variant (`set`, `list`, `project`, `stage`, `graph`,
//! `mixer`, `asset`); later waves add theirs. Handlers validate (L2–L4, 01 §6.4), apply, and
//! return the exact inverse, the dirt for the compiler and the change records for patches.

pub mod asset;
pub mod graph;
pub(crate) mod invariants;
pub mod list;
mod locks;
pub mod mixer;
mod patch_m1e;
pub mod project;
pub mod set;
pub mod stage;
mod stage_m1e;
mod stage_org;
pub mod subgraph;
pub(crate) mod util;

use lux_model::Document;

use crate::command::Command;
use crate::handler::{Applied, ApplyCx, CmdError, CommandHandler};

/// Dispatch one command to its handler. `index` is the command's position in the envelope
/// (for [`CmdError::ValidationFailed`]).
///
/// # Errors
/// The handler's [`CmdError`].
pub fn dispatch(
    doc: &mut Document,
    cmd: &Command,
    index: u32,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, CmdError> {
    if !cx.replay && !cx.force {
        locks::check(doc, cmd).map_err(|reason| CmdError::at(index, reason))?;
    }
    let r = match cmd {
        Command::Set(c) => set::SetHandler.apply(doc, c, cx),
        Command::ListOp(c) => list::ListHandler.apply(doc, c, cx),
        Command::Project(c) => project::ProjectHandler.apply(doc, c, cx),
        Command::Stage(c) => stage::StageHandler.apply(doc, c, cx),
        Command::Graph(c) => graph::GraphHandler.apply(doc, c, cx),
        Command::Mixer(c) => mixer::MixerHandler.apply(doc, c, cx),
        Command::Asset(c) => asset::AssetHandler.apply(doc, c, cx),
        // Opaque, journaled and round-tripped, no document or engine effect (01 §6.1).
        Command::Extension { .. } => Ok(Applied::default()),
    };
    r.map_err(|e| match e {
        CmdError::ValidationFailed { reason, .. } => CmdError::ValidationFailed { index, reason },
        other => other,
    })
}

/// Wrap a validation reason (the dispatcher fills in the real command index).
pub(crate) fn fail(reason: crate::handler::ValidationReason) -> CmdError {
    CmdError::at(0, reason)
}
