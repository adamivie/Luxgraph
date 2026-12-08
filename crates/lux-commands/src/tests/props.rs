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

// --- M1c-C1: commands inside inline subgraphs (X1), node presets (X4) ----------------------

const HS1: &str = "01JFG000000000000000HS0001";
const HS2: &str = "01JFG000000000000000HS0002";
const HS3: &str = "01JFG000000000000000HS0003";
const NA1: &str = "01JFG000000000000000NA0001";
const NA2: &str = "01JFG000000000000000NA0002";
const NA3: &str = "01JFG000000000000000NA0003";
const NP1: &str = "01JFG000000000000000NP0001";
const NP2: &str = "01JFG000000000000000NP0002";

/// Inline subgraphs three levels deep: `HS1 ⊃ {ND1, ND2, HS2 ⊃ {NA1, NA2, HS3 ⊃ {NA3}}}`.
fn nested_setup() -> Vec<Command> {
    let g = |v: Value| cmd(json!({"kind": "graph", "args": v}));
    vec![
        g(
            json!({"op": "group_into_subgraph", "graph": G1, "nodes": [ND1, ND2], "host": HS1, "name": "One"}),
        ),
        g(
            json!({"op": "add_node", "graph": G1, "at": [HS1], "node": {"id": NA1, "ty": "lux.gen.solid@1"}}),
        ),
        g(
            json!({"op": "add_node", "graph": G1, "at": [HS1], "node": {"id": NA2, "ty": "lux.comp.blend@1"}}),
        ),
        g(
            json!({"op": "group_into_subgraph", "graph": G1, "at": [HS1], "nodes": [NA1, NA2], "host": HS2, "name": "Two"}),
        ),
        g(
            json!({"op": "add_node", "graph": G1, "at": [HS1, HS2], "node": {"id": NA3, "ty": "lux.gen.chase@1"}}),
        ),
        g(
            json!({"op": "group_into_subgraph", "graph": G1, "at": [HS1, HS2], "nodes": [NA3], "host": HS3, "name": "Three"}),
        ),
    ]
}

/// A random command with a random host chain (valid or not) and node (present or not).
fn arb_nested_command() -> impl Strategy<Value = Command> {
    let at = prop::sample::select(vec![
        json!([]),
        json!([HS1]),
        json!([HS1, HS2]),
        json!([HS1, HS2, HS3]),
        json!([HS2]),
        json!([ND3]),
    ]);
    let nodes = prop::sample::select(vec![ND1, ND2, ND3, NA1, NA2, NA3, HS2, HS3]);
    let unit = 0.0f64..1.0;
    let g = |v: Value| cmd(json!({"kind": "graph", "args": v}));
    let p = |v: Value| cmd(json!({"kind": "project", "args": v}));
    prop_oneof![
        (at.clone(), nodes.clone(), unit.clone()).prop_map(move |(at, n, v)| g(json!({"op": "set_param", "graph": G1, "at": at, "node": n, "param": "speed", "value": v}))),
        (at.clone(), nodes.clone(), -50.0f32..50.0).prop_map(move |(at, n, x)| g(json!({"op": "move_nodes", "graph": G1, "at": at, "moves": [{"node": n, "pos": [x, -x]}]}))),
        (at.clone(), nodes.clone()).prop_map(move |(at, n)| g(json!({"op": "remove_node", "graph": G1, "at": at, "node": n}))),
        (at.clone(), nodes.clone(), any::<bool>()).prop_map(move |(at, n, b)| g(json!({"op": "set_bypass", "graph": G1, "at": at, "node": n, "bypass": b}))),
        (at.clone(), 0u32..3).prop_map(move |(at, i)| g(json!({"op": "add_node", "graph": G1, "at": at, "node": {"ty": "lux.gen.solid@1"}, "index": i}))),
        (at.clone(), nodes.clone(), nodes.clone()).prop_map(move |(at, a, b)| g(json!({"op": "connect", "graph": G1, "at": at, "edge": {"from": {"node": a, "port": {"Out": "out"}}, "to": {"node": b, "port": {"In": "in"}}}}))),
        (at.clone(), nodes.clone()).prop_map(move |(at, n)| g(json!({"op": "explode_subgraph", "graph": G1, "at": at, "node": n}))),
        (at, nodes.clone(), nodes).prop_map(move |(at, a, b)| g(json!({"op": "group_into_subgraph", "graph": G1, "at": at, "nodes": [a, b]}))),
        (prop::sample::select(vec![NP1, NP2]), unit.clone(), prop::option::of(0u32..3)).prop_map(move |(id, v, i)| p(json!({"op": "save_node_preset", "preset": {"id": id, "ty": "lux.gen.solid@1", "name": format!("P{v:.2}"), "values": {"speed": v}}, "index": i}))),
        prop::sample::select(vec![NP1, NP2]).prop_map(move |id| p(json!({"op": "delete_node_preset", "preset": id}))),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    #[test]
    fn nested_commands_undo_redo_exactly(
        batches in prop::collection::vec(
            (prop::collection::vec(arb_nested_command(), 1..3), 0u64..1500),
            1..20,
        )
    ) {
        let mut p = processor();
        let start = p.doc().clone();
        let mut now = Instant::now();
        apply_at(&mut p, 1, 1, nested_setup(), now).unwrap();
        let mut mirror = view::snapshot(p.doc());
        for (i, (cmds, dt)) in batches.into_iter().enumerate() {
            now += Duration::from_millis(dt);
            for c in &cmds {
                // The forward JSON round-trips.
                let v = serde_json::to_value(c).unwrap();
                prop_assert_eq!(&serde_json::from_value::<Command>(v).unwrap(), c);
            }
            let before = p.doc().clone();
            match apply_at(&mut p, 1, i as u64 + 2, cmds, now) {
                Ok(out) => {
                    if let Some(journal) = &out.journal {
                        for c in &journal.commands {
                            let v = serde_json::to_value(c).unwrap();
                            prop_assert_eq!(&serde_json::from_value::<Command>(v).unwrap(), c);
                        }
                    }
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
            let out = p.redo(&origin(1), &AnyCatalog, now).unwrap();
            out.patch.unwrap().apply(&mut mirror).unwrap();
        }
        assert_same(p.doc(), &end);
        prop_assert_eq!(&mirror, &view::snapshot(p.doc()));
    }
}
