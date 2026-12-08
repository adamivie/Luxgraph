//! Hand-written command scenarios covering every handler.

use std::time::{Duration, Instant};

use lux_model::DirtyClass;
use serde_json::json;

use super::*;
use crate::envelope::GroupRef;
use crate::undo::UndoScope;
use crate::{CmdError, GestureBegin, GestureEnd, GestureId, ValidationReason};
use lux_core::rt::event::ClientKind;

/// One command per handler family / variant, each applicable to the demo doc in sequence.
pub(crate) fn tour() -> Vec<Command> {
    [
        json!({"kind": "set", "args": {"path": "/project/name", "value": "Renamed"}}),
        json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": 0.5}}),
        json!({"kind": "set", "args": {"path": format!("/mixer/tracks/{TR2}/mixer/blend"), "value": "Add"}}),
        json!({"kind": "set", "args": {"path": format!("/stage/props/{PR1}/name"), "value": "Eaves"}}),
        json!({"kind": "set", "args": {"path": format!("/stage/props/{PR1}/transform/translation"), "value": [1.0, 2.5, 0.25]}}),
        json!({"kind": "set", "args": {"path": format!("/graphs/{G1}/nodes/{ND1}/params/speed"), "value": 0.3}}),
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": ND2, "param": "width", "value": 9.5}}),
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": ND3, "param": "opacity"}}),
        json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"ty": "lux.gen.solid@1", "label": "Solid", "params": {"color": [1.0, 0.0, 0.0]}, "pos": [10.0, 20.0]}, "index": 1}}),
        json!({"kind": "graph", "args": {"op": "connect", "graph": G1, "edge": {"from": {"node": ND1, "port": {"Out": "out"}}, "to": {"node": ND4, "port": {"In": "in"}}}}}),
        json!({"kind": "graph", "args": {"op": "move_nodes", "graph": G1, "moves": [{"node": ND3, "pos": [300.0, 90.0]}]}}),
        json!({"kind": "graph", "args": {"op": "set_bypass", "graph": G1, "node": ND3, "bypass": true}}),
        json!({"kind": "graph", "args": {"op": "remove_node", "graph": G1, "node": ND2}}),
        json!({"kind": "graph", "args": {"op": "disconnect", "graph": G1, "edge": "01JFG000000000000000ED0001"}}),
        json!({"kind": "list_op", "args": {"op": "move", "list": "/mixer/track_order", "from": 0, "to": 1}}),
        json!({"kind": "mixer", "args": {"op": "move_track", "track": TR1, "to": 1}}),
        json!({"kind": "mixer", "args": {"op": "remove_track", "track": TR2}}),
        json!({"kind": "graph", "args": {"op": "remove_graph", "graph": G2}}),
        json!({"kind": "stage", "args": {"op": "remove_controller", "controller": CT3}}),
        json!({"kind": "stage", "args": {"op": "unpatch_run", "controller": CT1, "port": 0, "index": 0}}),
        json!({"kind": "stage", "args": {"op": "remove_prop", "prop": PR2}}),
        json!({"kind": "stage", "args": {"op": "add_prop", "prop": {"name": "Arch", "model": {"type": "Line", "nodes": 50, "length_m": 2.0}, "color_model": "Rgb", "tags": []}, "index": 0}}),
        json!({"kind": "project", "args": {"op": "set_settings", "patch": {"bpm": 128.0}}}),
        json!({"kind": "project", "args": {"op": "set_meta", "author": "Someone"}}),
        json!({"kind": "extension", "args": {"ns": "com.example", "cmd": {"x": 1}}}),
    ]
    .into_iter()
    .map(cmd)
    .collect()
}

#[test]
fn tour_applies_undoes_and_redoes_exactly() {
    let mut p = processor();
    let start = p.doc().clone();
    let mut mirror = view::snapshot(p.doc());
    let mut states = vec![start.clone()];
    let mut now = Instant::now();
    for (i, c) in tour().into_iter().enumerate() {
        now += Duration::from_secs(2);
        let out = apply_at(&mut p, 1, i as u64 + 1, vec![c.clone()], now)
            .unwrap_or_else(|e| panic!("command {i} {c:?} failed: {e}"));
        let patch = out.patch.expect("patch");
        assert_eq!(patch.base_rev.next(), patch.rev);
        patch
            .apply(&mut mirror)
            .unwrap_or_else(|e| panic!("patch {i}: {e}"));
        assert_eq!(
            mirror,
            view::snapshot(p.doc()),
            "P1 after command {i} {c:?}"
        );
        states.push(p.doc().clone());
    }
    let end = p.doc().clone();
    for i in (0..states.len() - 1).rev() {
        let out = p
            .undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
            .unwrap_or_else(|e| panic!("undo of {i}: {e}"));
        out.patch.unwrap().apply(&mut mirror).unwrap();
        assert_same(p.doc(), &states[i]);
        assert_eq!(mirror, view::snapshot(p.doc()));
    }
    assert!(matches!(
        p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now),
        Err(CmdError::NothingTo(_))
    ));
    for (i, state) in states.iter().enumerate().skip(1) {
        let out = p
            .redo(&origin(1), &AnyCatalog, now)
            .unwrap_or_else(|e| panic!("redo {i}: {e}"));
        out.patch.unwrap().apply(&mut mirror).unwrap();
        assert_same(p.doc(), state);
    }
    assert_same(p.doc(), &end);
    // Redone entries undo again exactly.
    for i in (0..states.len() - 1).rev() {
        p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
            .unwrap();
        assert_same(p.doc(), &states[i]);
    }
}

#[test]
fn batch_is_atomic_and_undoes_as_one_entry() {
    let mut p = processor();
    let start = p.doc().clone();
    let out = apply_at(&mut p, 1, 1, tour(), Instant::now()).unwrap();
    assert_eq!(p.history().len(), 1);
    assert!(out.result.created.len() >= 2);
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    assert_same(p.doc(), &start);

    // A failing command anywhere leaves the document untouched.
    let mut bad = tour();
    bad.push(cmd(
        json!({"kind": "set", "args": {"path": "/project/nope", "value": 1}}),
    ));
    let rev = p.doc().rev;
    let err = apply_at(&mut p, 1, 2, bad.clone(), Instant::now()).unwrap_err();
    assert!(
        matches!(err, CmdError::ValidationFailed { index, .. } if index as usize == bad.len() - 1),
        "{err:?}"
    );
    assert_same(p.doc(), &start);
    assert_eq!(p.doc().rev, rev);
}

#[test]
fn value_only_fast_path_and_clamp_warning() {
    let mut p = processor();
    let out = apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": 1.7}}),
        )],
        Instant::now(),
    )
    .unwrap();
    assert!(!out.dirty.needs_compile());
    assert!(out.dirty.classes.contains(DirtyClass::VALUE_ONLY));
    assert_eq!(out.dirty.value_updates.len(), 1);
    assert_eq!(out.dirty.value_updates[0].0.as_str(), "/master/intensity");
    assert_eq!(out.dirty.value_updates[0].1, json!(1.0));
    assert_eq!(out.result.diagnostics[0].code, "cmd.value_clamped");

    let strict = p.apply(
        envelope(
            1,
            2,
            vec![cmd(
                json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": -1}}),
            )],
        ),
        &origin(1),
        &AnyCatalog,
        true,
        Instant::now(),
    );
    assert!(matches!(
        strict,
        Err(CmdError::ValidationFailed {
            reason: ValidationReason::OutOfRange { .. },
            ..
        })
    ));
}

#[test]
fn dedupe_returns_cached_result() {
    let mut p = processor();
    let c = vec![cmd(
        json!({"kind": "set", "args": {"path": "/project/name", "value": "A"}}),
    )];
    let first = apply_at(&mut p, 1, 5, c.clone(), Instant::now()).unwrap();
    let rev = p.doc().rev;
    let again = apply_at(&mut p, 1, 5, c.clone(), Instant::now()).unwrap();
    assert!(again.deduped);
    assert_eq!(again.result, first.result);
    assert!(again.patch.is_none());
    assert_eq!(p.doc().rev, rev);
    // Same seq from another client is not a duplicate.
    assert!(!apply_at(&mut p, 2, 5, c, Instant::now()).unwrap().deduped);
}

#[test]
fn base_rev_and_dry_run() {
    let mut p = processor();
    let c = vec![cmd(
        json!({"kind": "set", "args": {"path": "/project/name", "value": "A"}}),
    )];
    let mut env = envelope(1, 1, c.clone());
    env.base_rev = Some(lux_core::DocRev(99));
    assert!(matches!(
        p.apply(env, &origin(1), &AnyCatalog, false, Instant::now()),
        Err(CmdError::RevConflict { .. })
    ));
    let mut env = envelope(1, 2, c);
    env.dry_run = true;
    let before = p.doc().clone();
    let out = p
        .apply(env, &origin(1), &AnyCatalog, false, Instant::now())
        .unwrap();
    assert!(out.patch.is_none() && out.journal.is_none());
    assert_eq!(out.result.rev, before.rev);
    assert_same(p.doc(), &before);
    assert!(!p.history().can_undo());
}

fn set_master(v: f64) -> Command {
    cmd(json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": v}}))
}

#[test]
fn implicit_coalescing_rules() {
    let mut p = processor();
    let start = p.doc().clone();
    let t0 = Instant::now();
    // Rule 3: same key within the window merges.
    for (i, v) in [0.1, 0.2, 0.3].into_iter().enumerate() {
        apply_at(
            &mut p,
            1,
            i as u64 + 1,
            vec![set_master(v)],
            t0 + Duration::from_millis(100 * i as u64),
        )
        .unwrap();
    }
    assert_eq!(p.history().len(), 1);
    let top = p.history().top().unwrap();
    assert_eq!(top.forward.len(), 1, "last forward wins");
    assert_eq!(top.inverse.len(), 1, "first inverse kept");
    // Outside the window: new entry.
    apply_at(
        &mut p,
        1,
        10,
        vec![set_master(0.4)],
        t0 + Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(p.history().len(), 2);
    // Other client: new entry.
    apply_at(
        &mut p,
        2,
        1,
        vec![set_master(0.5)],
        t0 + Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(p.history().len(), 3);
    // Different key (other path) seals: next same-key set does not merge into the old one.
    apply_at(
        &mut p,
        1,
        11,
        vec![cmd(
            json!({"kind": "set", "args": {"path": "/project/name", "value": "Z"}}),
        )],
        t0 + Duration::from_secs(5),
    )
    .unwrap();
    apply_at(
        &mut p,
        1,
        12,
        vec![set_master(0.6)],
        t0 + Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(p.history().len(), 5);
    for _ in 0..5 {
        p.undo(UndoScope::Global, &origin(1), &AnyCatalog, t0)
            .unwrap();
    }
    assert_same(p.doc(), &start);
}

#[test]
fn gesture_commit_cancel_and_disconnect() {
    let mut p = processor();
    let start = p.doc().clone();
    let path = lux_model::ParamPath::new("/master/intensity").unwrap();
    let g = GestureId(1);
    let r = p
        .gesture_begin(
            ClientId(1),
            GestureBegin {
                gesture: g,
                paths: vec![path.clone()],
            },
        )
        .unwrap();
    assert_eq!(r.owned, vec![true]);
    // A second client preempts.
    let r2 = p
        .gesture_begin(
            ClientId(2),
            GestureBegin {
                gesture: GestureId(9),
                paths: vec![path.clone()],
            },
        )
        .unwrap();
    assert_eq!(r2.preempted, vec![ClientId(1)]);
    assert!(p.live_owned_by_other(&path, ClientId(1)));
    // Client 1's commit no longer writes the preempted path.
    let (o, release) = p
        .gesture_end(
            &origin(1),
            GestureEnd {
                gesture: g,
                commit: true,
                final_values: [(path.clone(), json!(0.2))].into(),
            },
            &AnyCatalog,
            Instant::now(),
        )
        .unwrap();
    assert!(o.is_none() && release.is_empty());
    // Client 2 commits: one Set, one undo entry, released path.
    let (o, release) = p
        .gesture_end(
            &origin(2),
            GestureEnd {
                gesture: GestureId(9),
                commit: true,
                final_values: [(path.clone(), json!(0.25))].into(),
            },
            &AnyCatalog,
            Instant::now(),
        )
        .unwrap();
    let o = o.unwrap();
    assert_eq!(release, vec![path.clone()]);
    assert!(o.result.undo_entry.is_some());
    assert_eq!(p.doc().mixer.master.intensity, 0.25);
    assert_eq!(p.history().len(), 1);
    assert!(p.history().top().unwrap().coalesce.is_none(), "sealed");
    // Cancel: nothing recorded.
    p.gesture_begin(
        ClientId(1),
        GestureBegin {
            gesture: GestureId(2),
            paths: vec![path.clone()],
        },
    )
    .unwrap();
    let (o, release) = p
        .gesture_end(
            &origin(1),
            GestureEnd {
                gesture: GestureId(2),
                commit: false,
                final_values: [(path.clone(), json!(0.9))].into(),
            },
            &AnyCatalog,
            Instant::now(),
        )
        .unwrap();
    assert!(o.is_none());
    assert_eq!(release, vec![path.clone()]);
    assert_eq!(p.history().len(), 1);
    // Disconnect: released after the grace, as a cancel.
    let t = Instant::now();
    p.gesture_begin(
        ClientId(1),
        GestureBegin {
            gesture: GestureId(3),
            paths: vec![path.clone()],
        },
    )
    .unwrap();
    assert!(p.on_disconnect(ClientId(1), t).is_empty());
    assert!(
        p.tick(t + Duration::from_millis(500))
            .iter()
            .all(|o| o.release.is_empty())
    );
    let outs = p.tick(t + Duration::from_secs(3));
    assert_eq!(
        outs.iter()
            .flat_map(|o| o.release.clone())
            .collect::<Vec<_>>(),
        vec![path.clone()]
    );
    assert!(matches!(
        p.gesture_end(
            &origin(1),
            GestureEnd {
                gesture: GestureId(3),
                commit: true,
                final_values: Default::default()
            },
            &AnyCatalog,
            t
        ),
        Err(CmdError::UnknownGroup)
    ));
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, t)
        .unwrap();
    assert_same(p.doc(), &start);
    // Not live: a non-live path is rejected.
    assert!(matches!(
        p.gesture_begin(
            ClientId(1),
            GestureBegin {
                gesture: GestureId(4),
                paths: vec![lux_model::ParamPath::new("/nope/x").unwrap()]
            }
        ),
        Err(CmdError::NotLive(_))
    ));
}

#[test]
fn gesture_group_merges_overwrites() {
    let mut p = processor();
    let start = p.doc().clone();
    let t = Instant::now();
    for (i, v) in [0.1, 0.2, 0.3].into_iter().enumerate() {
        let mut env = envelope(1, i as u64 + 1, vec![set_master(v)]);
        env.group = Some(GroupRef::Gesture(GestureId(5)));
        p.apply(
            env,
            &origin(1),
            &AnyCatalog,
            false,
            t + Duration::from_secs(10 * i as u64),
        )
        .unwrap();
    }
    assert_eq!(p.history().len(), 1);
    assert_eq!(p.history().top().unwrap().inverse.len(), 1);
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, t)
        .unwrap();
    assert_same(p.doc(), &start);
}

#[test]
fn txn_commit_and_abort() {
    let mut p = processor();
    let start = p.doc().clone();
    let t = Instant::now();
    let txn = p.txn_begin(ClientId(1), "Build".into(), t);
    for (i, c) in tour().into_iter().take(10).enumerate() {
        let mut env = envelope(1, i as u64 + 1, vec![c]);
        env.group = Some(GroupRef::Txn(txn));
        p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    }
    assert_eq!(p.history().len(), 1);
    assert_eq!(p.history().top().unwrap().label, "Build");
    let (report, out) = p.txn_abort(ClientId(1), txn, &AnyCatalog, t).unwrap();
    assert_eq!(report.reverted, 10);
    assert!(report.unreverted.is_empty());
    assert!(out.patch.is_some());
    assert_same(p.doc(), &start);
    assert!(!p.history().can_undo());

    // Commit: one undo entry, undone in one step.
    let txn = p.txn_begin(ClientId(1), "Build".into(), t);
    for (i, c) in tour().into_iter().take(5).enumerate() {
        let mut env = envelope(1, 100 + i as u64, vec![c]);
        env.group = Some(GroupRef::Txn(txn));
        p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    }
    p.txn_commit(ClientId(1), txn).unwrap();
    assert!(matches!(
        p.txn_commit(ClientId(1), txn),
        Err(CmdError::UnknownGroup)
    ));
    assert_eq!(p.history().len(), 1);
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, t)
        .unwrap();
    assert_same(p.doc(), &start);
}

#[test]
fn txn_abort_with_interleaved_client() {
    let mut p = processor();
    let t = Instant::now();
    let txn = p.txn_begin(ClientId(1), "Agent work".into(), t);
    let mut env = envelope(
        1,
        1,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"ty": "lux.gen.solid@1", "pos": [0.0, 0.0]}}}),
        )],
    );
    env.group = Some(GroupRef::Txn(txn));
    let out = p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    let node = out.result.created[0];
    // Client 2 edits something unrelated: abort still reverts by inverse, keeping client 2's work.
    apply_at(&mut p, 2, 1, vec![set_master(0.3)], t).unwrap();
    let mut env = envelope(1, 2, vec![set_master(0.7)]);
    env.group = Some(GroupRef::Txn(txn));
    p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    // Client 2 deletes the node the txn created: the inverse no longer applies.
    apply_at(&mut p, 2, 2, vec![cmd(json!({"kind": "graph", "args": {"op": "remove_node", "graph": G1, "node": node.to_string()}}))], t).unwrap();
    let (report, _) = p.txn_abort(ClientId(1), txn, &AnyCatalog, t).unwrap();
    assert_eq!(report.reverted, 0);
    assert_eq!(report.unreverted.len(), 2, "committed as-is");
    assert_eq!(p.doc().mixer.master.intensity, 0.7);

    // Without interleaving the inverse restores client 2's value untouched.
    let mut p = processor();
    apply_at(&mut p, 2, 1, vec![set_master(0.3)], t).unwrap();
    let txn = p.txn_begin(ClientId(1), "x".into(), t);
    let mut env = envelope(1, 1, vec![set_master(0.9)]);
    env.group = Some(GroupRef::Txn(txn));
    p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    apply_at(
        &mut p,
        2,
        2,
        vec![cmd(
            json!({"kind": "set", "args": {"path": "/project/name", "value": "Other"}}),
        )],
        t,
    )
    .unwrap();
    let (report, _) = p.txn_abort(ClientId(1), txn, &AnyCatalog, t).unwrap();
    assert_eq!(report.reverted, 1);
    assert_eq!(p.doc().mixer.master.intensity, 0.3);
    assert_eq!(p.doc().project.name, "Other");
}

#[test]
fn txn_idle_and_disconnect_auto_commit() {
    let mut p = processor();
    let t = Instant::now();
    let txn = p.txn_begin(ClientId(1), "x".into(), t);
    let mut env = envelope(1, 1, vec![set_master(0.9)]);
    env.group = Some(GroupRef::Txn(txn));
    p.apply(env, &origin(1), &AnyCatalog, false, t).unwrap();
    assert!(p.tick(t + Duration::from_secs(10)).is_empty());
    let outs = p.tick(t + Duration::from_secs(121));
    assert_eq!(outs.len(), 1);
    assert!(p.history().top().unwrap().coalesce.is_none());
    let txn = p.txn_begin(ClientId(3), "y".into(), t);
    assert_eq!(p.on_disconnect(ClientId(3), t).len(), 1);
    assert!(matches!(
        p.txn_commit(ClientId(3), txn),
        Err(CmdError::UnknownGroup)
    ));
}

#[test]
fn scoped_undo_conflicts() {
    let mut p = processor();
    let t = Instant::now();
    let agent = Origin {
        kind: ClientKind::Agent,
        ..origin(5)
    };
    let a = cmd(
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": ND1, "param": "speed", "value": 0.9}}),
    );
    p.apply(envelope(5, 1, vec![a]), &agent, &AnyCatalog, false, t)
        .unwrap();
    // Another client touches an unrelated entity: mine-undo goes through.
    apply_at(&mut p, 1, 1, vec![cmd(json!({"kind": "set", "args": {"path": format!("/stage/props/{PR1}/name"), "value": "Q"}}))], t).unwrap();
    let before = p.doc().stage.props.clone();
    p.undo(UndoScope::Mine, &agent, &AnyCatalog, t).unwrap();
    assert_eq!(p.doc().stage.props, before, "other client's work survives");
    assert!(!p.history().can_redo(), "mine undo is not redoable");
    // Another client then touches the same node: conflict.
    let a = cmd(
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": ND1, "param": "speed", "value": 0.8}}),
    );
    p.apply(envelope(5, 2, vec![a]), &agent, &AnyCatalog, false, t)
        .unwrap();
    apply_at(&mut p, 1, 2, vec![cmd(json!({"kind": "graph", "args": {"op": "move_nodes", "graph": G1, "moves": [{"node": ND1, "pos": [5.0, 5.0]}]}}))], t).unwrap();
    let err = p.undo(UndoScope::Mine, &agent, &AnyCatalog, t).unwrap_err();
    assert!(
        matches!(err, CmdError::UndoConflict { ref blocking } if blocking.len() == 1),
        "{err:?}"
    );
}

#[test]
fn invariant_rejects_dangling_reference() {
    let mut p = processor();
    let err = apply_at(
        &mut p,
        1,
        1,
        vec![cmd(json!({"kind": "set", "args": {"path": format!("/mixer/tracks/{TR1}/fixed_clip/graph"), "value": "01JFG000000000000000GR0099"}}))],
        Instant::now(),
    )
    .unwrap_err();
    assert!(matches!(err, CmdError::ValidationFailed { .. }), "{err:?}");
    // Removing a graph a track plays is rejected.
    assert!(
        apply_at(
            &mut p,
            1,
            2,
            vec![cmd(
                json!({"kind": "graph", "args": {"op": "remove_graph", "graph": G1}})
            )],
            Instant::now()
        )
        .is_err()
    );
}

#[test]
fn history_listing_and_labels() {
    let mut p = processor();
    let t = Instant::now();
    apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "set", "args": {"path": "/project/name", "value": "A"}}),
        )],
        t,
    )
    .unwrap();
    apply_at(
        &mut p,
        1,
        2,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "remove_node", "graph": G1, "node": ND2}}),
        )],
        t + Duration::from_secs(2),
    )
    .unwrap();
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, t)
        .unwrap();
    let list = p.history().list(10);
    assert_eq!(list.len(), 2);
    assert!(list[0].redo && !list[1].redo);
    assert_eq!(p.history().list(1).len(), 1);
}

/// 09 C.2/C.5 patch commands: exact inverses through undo/redo, validation errors.
#[test]
fn patch_commands_set_start_and_move_run() {
    let mut p = processor();
    let start = p.doc().clone();
    let run0 = json!({"controller": CT1, "port": 0, "index": 0});
    // Pin, then back through undo.
    apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "stage", "args": {"op": "set_start_address", "run": run0,
            "start": {"kind": "pin", "universe": 3, "channel": 7}}}),
        )],
        Instant::now(),
    )
    .unwrap();
    let c: lux_core::id::ControllerId = CT1.parse().unwrap();
    let run = &p.doc().stage.controllers[&c].ports[0].runs[0];
    assert!(matches!(
        run,
        lux_model::doc::stage::PortRun::String {
            start: lux_model::doc::patch::StartAddress::Pin {
                universe: 3,
                channel: 7
            },
            ..
        }
    ));
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    assert_same(p.doc(), &start);
    p.redo(&origin(1), &AnyCatalog, Instant::now()).unwrap();
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    assert_same(p.doc(), &start);

    // Invalid pin channel and gap runs are rejected.
    let bad = apply_at(
        &mut p,
        1,
        2,
        vec![cmd(
            json!({"kind": "stage", "args": {"op": "set_start_address", "run": run0,
            "start": {"kind": "pin", "universe": 3, "channel": 0}}}),
        )],
        Instant::now(),
    );
    assert!(bad.is_err());

    // Move the run to a second, empty port and back through undo.
    let ports = json!([
        {"index": 0, "ic": "ws2811", "runs": [
            {"String": {"emitter": {"Prop": PR1}, "string": 0}},
            {"Gap": {"nodes": 2}}
        ]},
        {"index": 1, "ic": "ws2811", "runs": []}
    ]);
    apply_at(
        &mut p,
        1,
        3,
        vec![cmd(json!({"kind": "stage", "args": {"op": "set_ports", "controller": CT1, "ports": ports}}))],
        Instant::now(),
    )
    .unwrap();
    let before_move = p.doc().clone();
    apply_at(
        &mut p,
        1,
        4,
        vec![cmd(json!({"kind": "stage", "args": {"op": "move_run",
            "from": {"controller": CT1, "port": 0, "index": 0},
            "to": {"controller": CT1, "port": 1, "index": 0}}}))],
        Instant::now(),
    )
    .unwrap();
    let ports = &p.doc().stage.controllers[&c].ports;
    assert_eq!(ports[0].runs.len(), 1);
    assert_eq!(ports[1].runs.len(), 1);
    assert!(matches!(
        ports[1].runs[0],
        lux_model::doc::stage::PortRun::String { .. }
    ));
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    assert_same(p.doc(), &before_move);
    // Out-of-range target index.
    let bad = apply_at(
        &mut p,
        1,
        5,
        vec![cmd(json!({"kind": "stage", "args": {"op": "move_run",
            "from": {"controller": CT1, "port": 0, "index": 0},
            "to": {"controller": CT1, "port": 1, "index": 5}}}))],
        Instant::now(),
    );
    assert!(bad.is_err());
    assert_same(p.doc(), &before_move);
    // Same-port move (reorder) round-trips.
    apply_at(
        &mut p,
        1,
        6,
        vec![cmd(json!({"kind": "stage", "args": {"op": "move_run",
            "from": {"controller": CT1, "port": 0, "index": 0},
            "to": {"controller": CT1, "port": 0, "index": 1}}}))],
        Instant::now(),
    )
    .unwrap();
    assert!(matches!(
        p.doc().stage.controllers[&c].ports[0].runs[1],
        lux_model::doc::stage::PortRun::String { .. }
    ));
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, Instant::now())
        .unwrap();
    assert_same(p.doc(), &before_move);
}

#[test]
fn white_amount_of_an_inline_default_profile_is_a_live_value() {
    let mut p = processor();
    let base = format!("/stage/controllers/{CT1}/output/color_default");
    apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "set", "args": {"path": base, "value": {"Inline": {}}}}),
        )],
        Instant::now(),
    )
    .unwrap();
    let out = apply_at(
        &mut p,
        1,
        2,
        vec![cmd(
            json!({"kind": "set", "args": {"path": format!("{base}/Inline/extraction/amount"), "value": 0.25}}),
        )],
        Instant::now(),
    )
    .unwrap();
    assert!(!out.dirty.needs_compile(), "{:?}", out.dirty);
    assert_eq!(out.dirty.value_updates.len(), 1);
    assert_eq!(
        out.dirty.value_updates[0].0.as_str(),
        format!("/outputs/{CT1}/white_amount")
    );
    assert_eq!(out.dirty.value_updates[0].1, json!(0.25));
    // Other profile fields still rebuild the controller's plan.
    let out = apply_at(
        &mut p,
        1,
        3,
        vec![cmd(
            json!({"kind": "set", "args": {"path": format!("{base}/Inline/extraction/mode"), "value": "Off"}}),
        )],
        Instant::now(),
    )
    .unwrap();
    assert!(out.dirty.needs_compile());
}

#[test]
fn dedupe_survives_disconnect_until_the_client_is_forgotten() {
    let mut p = processor();
    let c = vec![cmd(
        json!({"kind": "set", "args": {"path": "/project/name", "value": "Kept"}}),
    )];
    let t = Instant::now();
    let first = apply_at(&mut p, 4, 7, c.clone(), t).unwrap();
    let rev = p.doc().rev;
    // A dropped connection keeps the window: the resumed session's retransmission (same
    // client id, same seq) is answered from the cache and applies nothing.
    assert!(p.on_disconnect(ClientId(4), t).is_empty());
    assert_eq!(p.dedupe_len(ClientId(4)), 1);
    let again = apply_at(&mut p, 4, 7, c.clone(), t).unwrap();
    assert!(again.deduped);
    assert_eq!(again.result, first.result);
    assert_eq!(p.doc().rev, rev);
    assert_eq!(p.history().len(), 1);
    // Once the session expired, the window is gone.
    p.forget_client(ClientId(4));
    assert_eq!(p.dedupe_len(ClientId(4)), 0);
    let fresh = apply_at(&mut p, 4, 7, c, t).unwrap();
    assert!(!fresh.deduped);
}

#[test]
fn preemption_reports_exactly_the_paths_taken_over() {
    let mut p = processor();
    let master = lux_model::ParamPath::new("/master/intensity").unwrap();
    let op1 = lux_model::ParamPath::new(&format!("/tracks/{TR1}/mixer/opacity")).unwrap();
    let op2 = lux_model::ParamPath::new(&format!("/tracks/{TR2}/mixer/opacity")).unwrap();
    // Client 1 holds master + op1 (gesture 11); client 2 holds op2 (gesture 22).
    p.gesture_begin(
        ClientId(1),
        GestureBegin {
            gesture: GestureId(11),
            paths: vec![master.clone(), op1.clone()],
        },
    )
    .unwrap();
    p.gesture_begin(
        ClientId(2),
        GestureBegin {
            gesture: GestureId(22),
            paths: vec![op2.clone()],
        },
    )
    .unwrap();
    // Client 3 takes op1 and op2 (not master).
    let r = p
        .gesture_begin(
            ClientId(3),
            GestureBegin {
                gesture: GestureId(33),
                paths: vec![op1.clone(), op2.clone()],
            },
        )
        .unwrap();
    assert_eq!(r.preempted, vec![ClientId(1), ClientId(2)]);
    assert_eq!(
        r.taken,
        vec![
            crate::Preempted {
                client: ClientId(1),
                gesture: GestureId(11),
                path: op1.clone(),
            },
            crate::Preempted {
                client: ClientId(2),
                gesture: GestureId(22),
                path: op2.clone(),
            },
        ]
    );
    // Client 1 still holds master; the wire shape does not carry `taken`.
    assert!(!p.live_owned_by_other(&master, ClientId(1)));
    let wire = serde_json::to_value(&r).unwrap();
    assert!(wire.get("taken").is_none(), "{wire}");
    // Re-beginning one's own gesture takes nothing over.
    let again = p
        .gesture_begin(
            ClientId(3),
            GestureBegin {
                gesture: GestureId(34),
                paths: vec![op1],
            },
        )
        .unwrap();
    assert!(again.taken.is_empty() && again.preempted.is_empty());
}

#[test]
fn abandoned_gesture_keeps_live_values_and_changes_nothing() {
    let mut p = processor();
    let path = lux_model::ParamPath::new("/master/intensity").unwrap();
    let before = p.doc().clone();
    p.gesture_begin(
        ClientId(1),
        GestureBegin {
            gesture: GestureId(5),
            paths: vec![path.clone()],
        },
    )
    .unwrap();
    assert!(p.live_owned_by_other(&path, ClientId(2)));
    let o = p.gesture_abandon(ClientId(1), GestureId(5)).unwrap();
    assert!(o.patch.is_none() && o.release.is_empty(), "{o:?}");
    assert!(
        !p.live_owned_by_other(&path, ClientId(2)),
        "ownership released"
    );
    assert_same(p.doc(), &before);
    assert_eq!(p.history().len(), 0);
    // Nothing left to expire or end.
    assert!(
        p.tick(Instant::now() + Duration::from_secs(5))
            .iter()
            .all(|o| o.release.is_empty())
    );
    assert!(matches!(
        p.gesture_abandon(ClientId(1), GestureId(5)),
        Err(CmdError::UnknownGroup)
    ));
}
