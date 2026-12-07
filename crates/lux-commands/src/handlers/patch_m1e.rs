//! 09 C.2/C.5 patch commands: `StageCommand::SetStartAddress` (the "Set to Auto" / "Move later
//! run to next free universe" fixes of S0806/S0807) and `StageCommand::MoveRun` (the "Move to
//! next free port" fix of S0809). Each returns its exact inverse; the dirt is the output plan
//! of the controllers involved (the PixelTable and every graph are untouched).
//!
//! **Owner:** patch agent (M1e).

use lux_core::id::ControllerId;
use lux_model::Document;
use lux_model::doc::patch::StartAddress;
use lux_model::doc::stage::PortRun;
use smallvec::smallvec;

use super::util::{idx, out_of_range, uidx};
use crate::command::{Command, StageCommand};
use crate::handler::{Applied, Change, ValidationReason};
use crate::path::DocPath;
use crate::schema::{self, any};
use crate::stage_ops::RunRef;

fn controller_path(id: ControllerId) -> DocPath {
    DocPath::root()
        .key("stage")
        .key("controllers")
        .key(id.to_string())
}

/// Position of physical port `port` in the controller's `ports`.
fn port_pos(
    doc: &Document,
    controller: ControllerId,
    port: u16,
) -> Result<usize, ValidationReason> {
    let c = doc
        .stage
        .controllers
        .get(&controller)
        .ok_or(ValidationReason::DanglingId {
            id: controller.cast(),
        })?;
    c.ports
        .iter()
        .position(|p| p.index == port)
        .ok_or_else(|| ValidationReason::NoSuchPath {
            path: controller_path(controller)
                .key("ports")
                .key(port.to_string()),
        })
}

fn runs_path(controller: ControllerId, pos: usize) -> DocPath {
    controller_path(controller)
        .key("ports")
        .index(idx(pos))
        .key("runs")
}

/// Validates a pin (09 C.2: 1-based channel within one universe).
fn validate_start(start: &StartAddress, path: &DocPath) -> Result<(), ValidationReason> {
    match *start {
        StartAddress::Auto => Ok(()),
        StartAddress::Pin { channel, .. } if (1..=512).contains(&channel) => Ok(()),
        StartAddress::Pin { channel, .. } => Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message: format!("pinned channel {channel} is outside 1..=512"),
        }),
    }
}

/// Applies `SetStartAddress` / `MoveRun`.
pub(super) fn apply(doc: &mut Document, cmd: &StageCommand) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        StageCommand::SetStartAddress { run, start } => {
            let pos = port_pos(doc, run.controller, run.port)?;
            let runs = runs_path(run.controller, pos);
            let path = runs.clone().index(run.index).key("String").key("start");
            validate_start(start, &path)?;
            let slot = doc
                .stage
                .controllers
                .get_mut(&run.controller)
                .and_then(|c| c.ports.get_mut(pos))
                .map(|p| (p.runs.len(), p.runs.get_mut(uidx(run.index))));
            let old = match slot {
                Some((_, Some(PortRun::String { start: s, .. }))) => std::mem::replace(s, *start),
                Some((_, Some(PortRun::Gap { .. }))) => {
                    return Err(ValidationReason::TypeMismatch {
                        path: runs.index(run.index),
                        message: "a gap run has no start address".to_owned(),
                    });
                }
                Some((len, None)) => return Err(out_of_range(run.index, len)),
                None => {
                    return Err(ValidationReason::NoSuchPath { path: runs });
                }
            };
            a.inverse = smallvec![Command::Stage(StageCommand::SetStartAddress {
                run: *run,
                start: old,
            })];
            a.changes = smallvec![Change::Upsert {
                path: runs.index(run.index)
            }];
            a.dirty = schema::controller_dirt(run.controller);
            a.touched.push(any(run.controller));
        }
        StageCommand::MoveRun { from, to } => {
            let from_pos = port_pos(doc, from.controller, from.port)?;
            let to_pos = port_pos(doc, to.controller, to.port)?;
            let from_runs = runs_path(from.controller, from_pos);
            let to_runs = runs_path(to.controller, to_pos);
            let run_count = |c: ControllerId, pos: usize| {
                doc.stage
                    .controllers
                    .get(&c)
                    .and_then(|c| c.ports.get(pos))
                    .map_or(0, |p| p.runs.len())
            };
            let from_len = run_count(from.controller, from_pos);
            if uidx(from.index) >= from_len {
                return Err(out_of_range(from.index, from_len));
            }
            // The target length after the removal (same port: one shorter).
            let same_port = from.controller == to.controller && from_pos == to_pos;
            let to_len = run_count(to.controller, to_pos) - usize::from(same_port);
            if uidx(to.index) > to_len {
                return Err(out_of_range(to.index, to_len));
            }
            let moved = doc
                .stage
                .controllers
                .get_mut(&from.controller)
                .and_then(|c| c.ports.get_mut(from_pos))
                .map(|p| p.runs.remove(uidx(from.index)))
                .ok_or_else(|| ValidationReason::NoSuchPath {
                    path: from_runs.clone(),
                })?;
            if let Some(p) = doc
                .stage
                .controllers
                .get_mut(&to.controller)
                .and_then(|c| c.ports.get_mut(to_pos))
            {
                p.runs.insert(uidx(to.index), moved);
            }
            a.inverse = smallvec![Command::Stage(StageCommand::MoveRun {
                from: RunRef { ..*to },
                to: RunRef { ..*from },
            })];
            a.changes = smallvec![
                Change::ListRemove {
                    list: from_runs,
                    index: from.index,
                },
                Change::ListInsert {
                    list: to_runs,
                    index: to.index,
                },
            ];
            let mut dirty = schema::controller_dirt(from.controller);
            dirty.controllers.insert(to.controller);
            a.dirty = dirty;
            a.touched.push(any(from.controller));
            if to.controller != from.controller {
                a.touched.push(any(to.controller));
            }
        }
        _ => {
            return Err(ValidationReason::TypeMismatch {
                path: DocPath::root(),
                message: "not a patch command".to_owned(),
            });
        }
    }
    Ok(a)
}
