//! Property tests: random command sequences undo to the identical document, redo restores,
//! patches round-trip (P1) and merged patches equal their sequence.

use std::time::{Duration, Instant};

use proptest::prelude::*;
use serde_json::json;

use super::*;
use crate::undo::UndoScope;

/// A random command against the demo doc (may be invalid in the current state: rejected
/// commands must leave the document untouched).
fn arb_command() -> impl Strategy<Value = Command> {
    let nodes = prop::sample::select(vec![ND1, ND2, ND3, ND4]);
    let props = prop::sample::select(vec![PR1, PR2]);
    let tracks = prop::sample::select(vec![TR1, TR2]);
    let unit = 0.0f64..1.0;
    prop_oneof![
        unit.clone().prop_map(|v| cmd(json!({"kind": "set", "args": {"path": "/mixer/master/intensity", "value": v}}))),
        (tracks.clone(), unit.clone()).prop_map(|(t, v)| cmd(json!({"kind": "set", "args": {"path": format!("/mixer/tracks/{t}/mixer/opacity"), "value": v}}))),
        (props.clone(), -5.0f64..5.0).prop_map(|(p, x)| cmd(json!({"kind": "set", "args": {"path": format!("/stage/props/{p}/transform/translation"), "value": [x, 1.0, 0.0]}}))),
        "[a-z]{1,8}".prop_map(|n| cmd(json!({"kind": "project", "args": {"op": "rename", "name": n}}))),
        (nodes.clone(), unit.clone()).prop_map(|(n, v)| cmd(json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": n, "param": "speed", "value": v}}))),
        (nodes.clone(), -100.0f32..100.0).prop_map(|(n, x)| cmd(json!({"kind": "graph", "args": {"op": "move_nodes", "graph": G1, "moves": [{"node": n, "pos": [x, x]}]}}))),
        nodes.clone().prop_map(|n| cmd(json!({"kind": "graph", "args": {"op": "remove_node", "graph": G1, "node": n}}))),
        (0u32..4).prop_map(|i| cmd(json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"ty": "lux.gen.solid@1", "pos": [0.0, 0.0]}, "index": i}}))),
        (nodes.clone(), nodes.clone()).prop_map(|(a, b)| cmd(json!({"kind": "graph", "args": {"op": "connect", "graph": G1, "edge": {"from": {"node": a, "port": {"Out": "out"}}, "to": {"node": b, "port": {"In": "in"}}}}}))),
        tracks.clone().prop_map(|t| cmd(json!({"kind": "mixer", "args": {"op": "remove_track", "track": t}}))),
        (tracks, 0u32..2).prop_map(|(t, to)| cmd(json!({"kind": "mixer", "args": {"op": "move_track", "track": t, "to": to}}))),
        props.clone().prop_map(|p| cmd(json!({"kind": "stage", "args": {"op": "remove_prop", "prop": p}}))),
        Just(cmd(json!({"kind": "stage", "args": {"op": "remove_controller", "controller": CT1}}))),
        (props, 0u32..3).prop_map(|(p, i)| cmd(json!({"kind": "set", "args": {"path": format!("/stage/props/{p}/name"), "value": format!("P{i}")}}))),
        (0u32..3, 0u32..3).prop_map(|(f, t)| cmd(json!({"kind": "list_op", "args": {"op": "move", "list": "/mixer/track_order", "from": f, "to": t}}))),
        unit.prop_map(|b| cmd(json!({"kind": "project", "args": {"op": "set_settings", "patch": {"bpm": 60.0 + b * 100.0}}}))),
    ]
}

/// A random step: one batch of 1..3 commands, possibly time-advanced (coalescing).
fn arb_batches() -> impl Strategy<Value = Vec<(Vec<Command>, u64)>> {
    prop::collection::vec(
        (prop::collection::vec(arb_command(), 1..3), 0u64..1500),
        1..24,
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    #[test]
    fn undo_all_restores_redo_all_replays(batches in arb_batches()) {
        let mut p = processor();
        let start = p.doc().clone();
        let mut mirror = view::snapshot(p.doc());
        let mut now = Instant::now();
        for (i, (cmds, dt)) in batches.into_iter().enumerate() {
            now += Duration::from_millis(dt);
            let before = p.doc().clone();
            match apply_at(&mut p, 1, i as u64 + 1, cmds, now) {
                Ok(out) => {
                    out.patch.unwrap().apply(&mut mirror).unwrap();
                    prop_assert_eq!(&mirror, &view::snapshot(p.doc()));
                }
                Err(_) => assert_same(p.doc(), &before),
            }
        }
        let end = p.doc().clone();
        let mut undone = 0;
        while p.history().can_undo() {
            let out = p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now).unwrap();
            out.patch.unwrap().apply(&mut mirror).unwrap();
            undone += 1;
        }
        assert_same(p.doc(), &start);
        prop_assert_eq!(&mirror, &view::snapshot(p.doc()));
        for _ in 0..undone {
            p.redo(&origin(1), &AnyCatalog, now).unwrap();
        }
        assert_same(p.doc(), &end);
    }

    #[test]
    fn merged_patches_equal_sequence(batches in arb_batches()) {
        let mut p = processor();
        let mut seq_mirror = view::snapshot(p.doc());
        let mut merged_mirror = seq_mirror.clone();
        let mut merged: Option<crate::DocPatch> = None;
        for (i, (cmds, _)) in batches.into_iter().enumerate() {
            if let Ok(out) = apply_at(&mut p, 1, i as u64 + 1, cmds, Instant::now()) {
                let patch = out.patch.unwrap();
                patch.apply(&mut seq_mirror).unwrap();
                merged = Some(match merged {
                    None => patch,
                    Some(m) => m.merge(patch),
                });
            }
        }
        if let Some(m) = merged {
            m.apply(&mut merged_mirror).unwrap();
            prop_assert_eq!(&merged_mirror, &seq_mirror);
            prop_assert_eq!(&merged_mirror, &view::snapshot(p.doc()));
        }
    }
}
