//! Prop locks (03 §4.1, §16.4): a prop whose `locked` flag is set rejects geometry commands
//! (transform, model, parent) unless the envelope carries `force: true`.
//!
//! The check runs per command against the document as the batch has left it so far, so a
//! batch that unlocks a prop and then moves it applies, and one that locks and then moves
//! it is refused. Recorded history (undo inverses, redo forwards, txn aborts) is never
//! checked ([`ApplyCx::replay`](crate::ApplyCx::replay)): an entry recorded before the lock,
//! or applied with `force`, always reverts exactly.
//!
//! Commands that leave the prop's geometry alone (rename, tags, notes, buffer style,
//! enabled, hidden nodes, removal, duplication, patching) and edits of assemblies the prop
//! belongs to are not geometry commands *of the prop* and are not refused.

use crate::command::{Command, ListOp, StageCommand};
use crate::handler::ValidationReason;
use crate::path::{DocPath, Seg};
use crate::stage_ops::TransformTarget;
use crate::view::{self, Anchor};
use lux_core::id::PropId;
use lux_model::Document;

/// Prop fields whose edits are geometry edits.
const GEOMETRY_FIELDS: [&str; 3] = ["transform", "model", "parent"];

/// The first locked prop `cmd` would change the geometry of, as a refusal.
///
/// # Errors
/// [`ValidationReason::Locked`].
pub(crate) fn check(doc: &Document, cmd: &Command) -> Result<(), ValidationReason> {
    match touched(cmd).into_iter().find(|p| is_locked(doc, *p)) {
        Some(prop) => Err(ValidationReason::Locked { prop: prop.cast() }),
        None => Ok(()),
    }
}

fn is_locked(doc: &Document, prop: PropId) -> bool {
    doc.stage.props.get(&prop).is_some_and(|p| p.locked)
}

/// Props whose geometry `cmd` changes (possibly unlocked or nonexistent ones; the handler
/// reports those). Whole-prop `Set`s are read-only, so geometry is only reachable through
/// the stage commands and field paths.
fn touched(cmd: &Command) -> Vec<PropId> {
    match cmd {
        Command::Stage(s) => stage_targets(s),
        Command::Set(s) => geometry_path(&s.path).into_iter().collect(),
        Command::ListOp(op) => {
            let list = match op {
                ListOp::Insert { list, .. }
                | ListOp::Remove { list, .. }
                | ListOp::Move { list, .. } => list,
            };
            geometry_path(list).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

fn stage_targets(cmd: &StageCommand) -> Vec<PropId> {
    match cmd {
        StageCommand::SetModel { prop, .. }
        | StageCommand::SetPixelPositions { prop, .. }
        | StageCommand::ConvertToPointCloud { prop } => vec![*prop],
        StageCommand::SetTransform { props, .. }
        | StageCommand::NudgeTransform { props, .. }
        | StageCommand::Mirror { props, .. }
        | StageCommand::Align { props, .. } => props.clone(),
        StageCommand::SetParent {
            target: TransformTarget::Prop(prop),
            ..
        } => vec![*prop],
        _ => Vec::new(),
    }
}

/// The prop a path under `/stage/props/{id}/{transform|model|parent}…` belongs to.
fn geometry_path(path: &DocPath) -> Option<PropId> {
    let r = view::resolve(path).ok().flatten()?;
    let Anchor::Prop(id) = r.anchor else {
        return None;
    };
    match r.rest.first() {
        Some(Seg::Key(k)) if GEOMETRY_FIELDS.contains(&k.as_str()) => Some(id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::{Value, json};

    use super::*;

    fn cmd(v: Value) -> Command {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn geometry_paths_name_their_prop() {
        let id = "01JFG000000000000000PR0001";
        for (path, hit) in [
            (format!("/stage/props/{id}/transform"), true),
            (format!("/stage/props/{id}/transform/t/0"), true),
            (format!("/stage/props/{id}/model/length_m"), true),
            (format!("/stage/props/{id}/parent"), true),
            (format!("/stage/props/{id}/name"), false),
            (format!("/stage/props/{id}/locked"), false),
            (format!("/stage/props/{id}/hidden_nodes"), false),
            ("/stage/settings/knn_k".to_owned(), false),
        ] {
            let p = DocPath::parse(&path).unwrap();
            assert_eq!(geometry_path(&p).is_some(), hit, "{path}");
        }
    }

    #[test]
    fn stage_commands_report_their_geometry_targets() {
        let a = "01JFG000000000000000PR0001";
        let b = "01JFG000000000000000PR0002";
        let geometry = [
            json!({"kind": "stage", "args": {"op": "nudge_transform", "props": [a, b], "delta": [1, 0, 0]}}),
            json!({"kind": "stage", "args": {"op": "convert_to_point_cloud", "prop": a}}),
            json!({"kind": "stage", "args": {"op": "set_parent", "target": {"kind": "prop", "id": a}, "parent": null}}),
            json!({"kind": "stage", "args": {"op": "mirror", "props": [a], "plane": "yz"}}),
        ];
        for c in geometry {
            let Command::Stage(s) = cmd(c.clone()) else {
                unreachable!()
            };
            assert!(!stage_targets(&s).is_empty(), "{c}");
        }
        let other = [
            json!({"kind": "stage", "args": {"op": "remove_prop", "prop": a}}),
            json!({"kind": "stage", "args": {"op": "set_hidden_nodes", "prop": a, "hidden": []}}),
            json!({"kind": "stage", "args": {"op": "duplicate_emitters", "props": [a], "offset": [0, 0, 1]}}),
        ];
        for c in other {
            let Command::Stage(s) = cmd(c.clone()) else {
                unreachable!()
            };
            assert!(stage_targets(&s).is_empty(), "{c}");
        }
    }
}
