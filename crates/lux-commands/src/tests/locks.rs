//! Prop locks (03 §4.1, §16.4): geometry commands on a locked prop are refused unless the
//! envelope says `force`; history always reverts, whatever the lock state.

use std::time::Instant;

use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::handler::{CmdError, ValidationReason};
use crate::undo::UndoScope;

fn set(path: &str, value: Value) -> Command {
    cmd(json!({"kind": "set", "args": {"path": path, "value": value}}))
}

fn lock(prop: &str, on: bool) -> Command {
    set(&format!("/stage/props/{prop}/locked"), json!(on))
}

fn nudge(props: &[&str], dx: f32) -> Command {
    cmd(
        json!({"kind": "stage", "args": {"op": "nudge_transform", "props": props, "delta": [dx, 0, 0]}}),
    )
}

fn forced(client: u32, seq: u64, commands: Vec<Command>) -> CommandEnvelope {
    CommandEnvelope {
        force: true,
        ..envelope(client, seq, commands)
    }
}

fn apply_env(p: &mut CommandProcessor, env: CommandEnvelope) -> Result<BatchOutcome, CmdError> {
    let client = env.client.0;
    p.apply(env, &origin(client), &AnyCatalog, false, Instant::now())
}

fn locked_refusal(e: &CmdError) -> Option<(u32, String)> {
    match e {
        CmdError::ValidationFailed {
            index,
            reason: ValidationReason::Locked { prop },
        } => Some((*index, prop.to_string())),
        _ => None,
    }
}

/// Every geometry command shape the lock covers, on `prop`.
fn geometry_commands(prop: &str) -> Vec<Command> {
    let p = format!("/stage/props/{prop}");
    vec![
        nudge(&[prop], 0.5),
        cmd(
            json!({"kind": "stage", "args": {"op": "set_transform", "props": [prop],
            "transforms": [{"translation": [1, 2, 3], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]}]}}),
        ),
        cmd(json!({"kind": "stage", "args": {"op": "mirror", "props": [prop], "plane": "yz"}})),
        cmd(
            json!({"kind": "stage", "args": {"op": "align", "props": [prop, PR2], "mode": "left"}}),
        ),
        cmd(json!({"kind": "stage", "args": {"op": "convert_to_point_cloud", "prop": prop}})),
        cmd(json!({"kind": "stage", "args": {"op": "set_parent",
            "target": {"kind": "prop", "id": prop}, "parent": null, "keep_world": true}})),
        set(&format!("{p}/transform/translation"), json!([0.25, 0, 0])),
        set(&format!("{p}/model/length_m"), json!(3.0)),
    ]
}

#[test]
fn every_geometry_command_is_refused_on_a_locked_prop() {
    let mut p = processor();
    apply_at(&mut p, 1, 1, vec![lock(PR1, true)], Instant::now()).unwrap();
    for (i, c) in geometry_commands(PR1).into_iter().enumerate() {
        let before = fingerprint(p.doc());
        let seq = 10 + i as u64;
        let e = apply_at(&mut p, 1, seq, vec![c.clone()], Instant::now()).unwrap_err();
        assert_eq!(
            locked_refusal(&e),
            Some((0, PR1.to_owned())),
            "{c:?} gave {e:?}"
        );
        assert_eq!(
            fingerprint(p.doc()),
            before,
            "a refusal leaves the document"
        );
    }
}

#[test]
fn force_applies_and_undo_reverts_on_a_still_locked_prop() {
    let mut p = processor();
    apply_at(&mut p, 1, 1, vec![lock(PR1, true)], Instant::now()).unwrap();
    for (i, c) in geometry_commands(PR1).into_iter().enumerate() {
        let before = p.doc().clone();
        let seq = 100 + i as u64;
        apply_env(&mut p, forced(1, seq, vec![c.clone()]))
            .unwrap_or_else(|e| panic!("forced {c:?}: {e:?}"));
        assert!(p.doc().stage.props.values().any(|q| q.locked));
        // The inverse of a forced edit applies although the prop is still locked.
        p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
            .unwrap();
        assert_same(p.doc(), &before);
        // So does redo, and undo again.
        p.redo(&origin(1), &AnyCatalog, Instant::now()).unwrap();
        p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
            .unwrap();
        assert_same(p.doc(), &before);
    }
}

#[test]
fn the_lock_state_is_read_command_by_command() {
    let mut p = processor();
    apply_at(&mut p, 1, 1, vec![lock(PR1, true)], Instant::now()).unwrap();
    // Unlock, then move: applies.
    apply_at(
        &mut p,
        1,
        2,
        vec![lock(PR1, false), nudge(&[PR1], 1.0)],
        Instant::now(),
    )
    .unwrap();
    // Lock, then move: refused at the move, and the lock itself rolls back.
    let before = fingerprint(p.doc());
    let e = apply_at(
        &mut p,
        1,
        3,
        vec![lock(PR1, true), nudge(&[PR1], 1.0)],
        Instant::now(),
    )
    .unwrap_err();
    assert_eq!(locked_refusal(&e), Some((1, PR1.to_owned())));
    assert_eq!(fingerprint(p.doc()), before);
}

#[test]
fn non_geometry_edits_of_a_locked_prop_apply() {
    let mut p = processor();
    apply_at(&mut p, 1, 1, vec![lock(PR1, true)], Instant::now()).unwrap();
    let path = format!("/stage/props/{PR1}");
    for (i, c) in [
        set(&format!("{path}/name"), json!("Renamed")),
        set(&format!("{path}/notes"), json!("still locked")),
        set(&format!("{path}/locked"), json!(false)),
        set(&format!("{path}/locked"), json!(true)),
        cmd(json!({"kind": "stage", "args": {"op": "set_tags",
            "target": {"kind": "prop", "id": PR1}, "tags": ["roof"]}})),
        // Moving the other prop of a batch is not blocked by the lock of an unrelated prop.
        nudge(&[PR2], 1.0),
    ]
    .into_iter()
    .enumerate()
    {
        apply_at(&mut p, 1, 10 + i as u64, vec![c.clone()], Instant::now())
            .unwrap_or_else(|e| panic!("{c:?}: {e:?}"));
    }
    // A multi-prop move naming the locked prop is refused as a whole.
    let e = apply_at(&mut p, 1, 50, vec![nudge(&[PR2, PR1], 1.0)], Instant::now()).unwrap_err();
    assert_eq!(locked_refusal(&e), Some((0, PR1.to_owned())));
}

#[test]
fn dry_runs_report_the_refusal_and_the_force_flag_reaches_the_journal() {
    let mut p = processor();
    apply_at(&mut p, 1, 1, vec![lock(PR1, true)], Instant::now()).unwrap();
    let dry = CommandEnvelope {
        dry_run: true,
        ..envelope(1, 2, vec![nudge(&[PR1], 1.0)])
    };
    assert!(locked_refusal(&apply_env(&mut p, dry).unwrap_err()).is_some());
    let o = apply_env(&mut p, forced(1, 3, vec![nudge(&[PR1], 1.0)])).unwrap();
    let journal = o.journal.unwrap();
    assert!(
        journal.force,
        "recovery replays the forced batch with force"
    );
    let text = serde_json::to_value(&journal).unwrap();
    assert_eq!(text["force"], json!(true));
    // Unforced envelopes keep their serialized form (no `force` member).
    let o = apply_at(&mut p, 1, 4, vec![nudge(&[PR2], 1.0)], Instant::now()).unwrap();
    assert!(
        serde_json::to_value(o.journal.unwrap())
            .unwrap()
            .get("force")
            .is_none()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Random interleavings of lock toggles, plain and forced moves of two props: a plain move
    /// applies iff none of its props is locked at that point, every applied batch undoes, and
    /// undoing everything restores the start document exactly.
    #[test]
    fn locks_never_block_history(
        ops in proptest::collection::vec((0u8..4, 0u8..3, proptest::bool::ANY), 1..24),
    ) {
        let mut p = processor();
        let start = p.doc().clone();
        let mut locked = [false, false];
        let ids = [PR1, PR2];
        let mut applied = 0usize;
        for (seq, (kind, which, flag)) in ops.into_iter().enumerate() {
            let seq = seq as u64 + 1;
            let targets: Vec<usize> = match which { 0 => vec![0], 1 => vec![1], _ => vec![0, 1] };
            let names: Vec<&str> = targets.iter().map(|i| ids[*i]).collect();
            match kind {
                0 => {
                    let i = targets[0];
                    apply_at(&mut p, 1, seq, vec![lock(ids[i], flag)], Instant::now()).unwrap();
                    locked[i] = flag;
                    applied += 1;
                }
                1 => {
                    let r = apply_at(&mut p, 1, seq, vec![nudge(&names, 0.25)], Instant::now());
                    let blocked = targets.iter().any(|i| locked[*i]);
                    prop_assert_eq!(r.is_err(), blocked);
                    if r.is_ok() { applied += 1; }
                }
                _ => {
                    apply_env(&mut p, forced(1, seq, vec![nudge(&names, -0.5)])).unwrap();
                    applied += 1;
                }
            }
        }
        // Consecutive edits may coalesce into one entry: undo until history is empty, and
        // every undo before that must succeed.
        let mut undone = 0usize;
        loop {
            match p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now()) {
                Ok(_) => undone += 1,
                Err(CmdError::NothingTo(_)) => break,
                Err(e) => return Err(TestCaseError::fail(format!("undo failed: {e:?}"))),
            }
        }
        prop_assert!(undone <= applied);
        assert_same(p.doc(), &start);
    }
}
