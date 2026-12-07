//! Per-subsystem [`CommandHandler`](crate::CommandHandler) implementations and the dispatcher.
//!
//! One submodule per top-level [`Command`] variant (`set`, `list`, `project`, `stage`, `graph`,
//! `mixer`, `asset`) is added by the commands owner; later waves add theirs.

use lux_model::Document;

use crate::command::Command;
use crate::handler::{Applied, ApplyCx, CmdError};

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
    let _ = (doc, cmd, index, cx);
    unimplemented!("owner: commands agent")
}
