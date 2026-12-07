//! Handlers of the M1e [`StageCommand`] variants (03 §16.1, 09 C.5). Each returns the exact
//! inverse documented on its variant, the dirt classified by `schema` (geometry-only vs
//! topology vs membership; `docs/dev/M1e-interfaces.md` §4) and the change records.
//!
//! **Owner:** stage agent (M1e); `SetStartAddress` and `MoveRun`: patch agent. The M0 variants
//! never reach this module (`stage::apply_stage` handles them first); the organisation
//! commands are implemented in `stage_org`.

use lux_model::Document;

use crate::command::StageCommand;
use crate::handler::{Applied, ApplyCx, ValidationReason};

/// Applies an M1e stage command.
pub(super) fn apply(
    doc: &mut Document,
    cmd: &StageCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    match cmd {
        StageCommand::SetStartAddress { .. } | StageCommand::MoveRun { .. } => {
            super::patch_m1e::apply(doc, cmd)
        }
        _ => super::stage_org::apply(doc, cmd, cx),
    }
}
