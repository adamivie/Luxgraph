//! Subgraph, exposed-param, preset and shader commands: each applies, undoes and redoes
//! exactly (02 §4.3, §10, §16), with patch round-trips.

use std::time::{Duration, Instant};

use lux_model::doc::graph::SubgraphRef;
use serde_json::json;

use super::*;
use crate::undo::UndoScope;
use crate::{CmdError, ValidationReason};

const SG1: &str = "01JFG000000000000000SG0001";
const HS1: &str = "01JFG000000000000000HS0001";
const PS1: &str = "01JFG000000000000000PS0001";
const SH1: &str = "01JFG000000000000000SH0001";
const ND11: &str = "01JFG000000000000000ND0011";

const SHADER_A: &str = "fn shade(p: PixelCtx) -> vec4f { return vec4f(1.0); }";
const SHADER_B: &str = "fn shade(p: PixelCtx) -> vec4f { return vec4f(0.5); }";

fn shader_ty(src: &str) -> String {
    format!("user.shader:{:016x}", crate::json::fnv1a64(src.as_bytes()))
}

fn tour() -> Vec<Command> {
    [
        json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SG1, "ty": "lux.struct.subgraph@1", "pos": [0.0, 0.0]}}}),
        json!({"kind": "graph", "args": {"op": "set_subgraph", "graph": G1, "node": SG1, "subgraph": {"Linked": {"library": G2}}}}),
        json!({"kind": "graph", "args": {"op": "expose_param", "graph": G2, "param": {"key": "dens", "label": "Density", "targets": [{"node": ND11, "param": "density"}, {"node": ND11, "param": "decay", "map": {"Linear": {"lo": 0.1, "hi": 0.9}}}]}}}),
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": SG1, "param": "dens", "value": 0.7}}),
        json!({"kind": "graph", "args": {"op": "save_preset", "graph": G1, "preset": {"id": PS1, "name": "A", "scope": "AllParams"}}}),
        json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": ND1, "param": "speed", "value": 0.9}}),
        json!({"kind": "graph", "args": {"op": "recall_preset", "graph": G1, "preset": PS1}}),
        json!({"kind": "graph", "args": {"op": "apply_node_preset", "graph": G1, "node": ND2, "values": {"width": 3.0, "gap": null}}}),
        json!({"kind": "graph", "args": {"op": "group_into_subgraph", "graph": G1, "nodes": [ND1, ND2], "host": HS1, "name": "Group"}}),
        json!({"kind": "graph", "args": {"op": "explode_subgraph", "graph": G1, "node": HS1}}),
        json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SH1, "ty": shader_ty(SHADER_A), "params": {"source": SHADER_A}}}}),
        json!({"kind": "graph", "args": {"op": "set_shader_source", "graph": G1, "node": SH1, "source": SHADER_B}}),
        json!({"kind": "graph", "args": {"op": "unexpose_param", "graph": G2, "key": "dens"}}),
        json!({"kind": "graph", "args": {"op": "delete_preset", "graph": G1, "preset": PS1}}),
        json!({"kind": "graph", "args": {"op": "set_subgraph", "graph": G1, "node": SG1, "subgraph": null}}),
    ]
    .into_iter()
    .map(cmd)
    .collect()
}

#[test]
fn subgraph_tour_applies_undoes_and_redoes_exactly() {
    let mut p = processor();
    let mut mirror = view::snapshot(p.doc());
    let mut states = vec![p.doc().clone()];
    let mut now = Instant::now();
    for (i, c) in tour().into_iter().enumerate() {
        now += Duration::from_secs(2);
        let out = apply_at(&mut p, 1, i as u64 + 1, vec![c.clone()], now)
            .unwrap_or_else(|e| panic!("command {i} {c:?} failed: {e}"));
        out.patch
            .expect("patch")
            .apply(&mut mirror)
            .unwrap_or_else(|e| panic!("patch {i}: {e}"));
        assert_eq!(mirror, view::snapshot(p.doc()), "P1 after {i} {c:?}");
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
    for (i, state) in states.iter().enumerate().skip(1) {
        p.redo(&origin(1), &AnyCatalog, now)
            .unwrap_or_else(|e| panic!("redo {i}: {e}"));
        assert_same(p.doc(), state);
    }
    assert_same(p.doc(), &end);
}

#[test]
fn group_then_explode_restores_the_graph_content() {
    let mut p = processor();
    let g1: lux_core::id::GraphId = G1.parse().unwrap();
    let before = p.doc().graphs[&g1].clone();
    let now = Instant::now();
    apply_at(
        &mut p,
        1,
        1,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "group_into_subgraph", "graph": G1, "nodes": [ND1, ND2], "name": "Group"}}),
        )],
        now,
    )
    .unwrap();
    let grouped = &p.doc().graphs[&g1];
    assert_eq!(grouped.nodes.len(), 3, "two nodes became one host");
    let host = grouped
        .nodes
        .values()
        .find(|n| n.ty.0 == "lux.struct.subgraph@1")
        .expect("host");
    let inner = host
        .subgraph
        .as_ref()
        .and_then(SubgraphRef::inline)
        .unwrap();
    // Two grouped nodes and one output interface node per distinct leaving source.
    assert_eq!(inner.interface.outputs.len(), 2);
    assert!(inner.interface.inputs.is_empty());
    // Every edge from the rest of the graph is kept on the host.
    assert_eq!(grouped.edges.len(), 3);
    // The output interface nodes stand right of the grouped nodes, stacked, never on top of
    // them (the subgraph opens readable).
    let grouped_x = [ND1, ND2]
        .iter()
        .map(|id| before.nodes[&id.parse::<lux_core::id::NodeId>().unwrap()].pos[0])
        .fold(f32::NEG_INFINITY, f32::max);
    let mut outs: Vec<[f32; 2]> = inner
        .nodes
        .values()
        .filter(|n| n.ty.0 == "lux.struct.graph_output@1")
        .map(|n| n.pos)
        .collect();
    assert_eq!(outs.len(), 2);
    assert!(outs.iter().all(|p| p[0] >= grouped_x + 216.0), "{outs:?}");
    outs.sort_by(|a, b| a[1].total_cmp(&b[1]));
    assert!(outs[1][1] - outs[0][1] >= 100.0, "{outs:?}");
    let host_id = host.id;
    apply_at(
        &mut p,
        1,
        2,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "explode_subgraph", "graph": G1, "node": host_id}}),
        )],
        now,
    )
    .unwrap();
    let exploded = &p.doc().graphs[&g1];
    // Exploding uses the compiler's derived ids, so the content is equivalent: same node
    // types and params, same edge count.
    let types = |g: &lux_model::doc::graph::Graph| {
        let mut v: Vec<_> = g.nodes.values().map(|n| n.ty.0.to_string()).collect();
        v.sort();
        v
    };
    assert_eq!(types(exploded), types(&before));
    assert_eq!(exploded.edges.len(), before.edges.len());
}

#[test]
fn recursive_links_and_bad_shaders_are_rejected() {
    let mut p = processor();
    let now = Instant::now();
    // G1 hosts G2 …
    apply_at(
        &mut p,
        1,
        1,
        vec![
            cmd(
                json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SG1, "ty": "lux.struct.subgraph@1"}}}),
            ),
            cmd(
                json!({"kind": "graph", "args": {"op": "set_subgraph", "graph": G1, "node": SG1, "subgraph": {"Linked": {"library": G2}}}}),
            ),
        ],
        now,
    )
    .unwrap();
    // … so G2 may not host G1.
    let err = apply_at(
        &mut p,
        1,
        2,
        vec![
            cmd(
                json!({"kind": "graph", "args": {"op": "add_node", "graph": G2, "node": {"id": HS1, "ty": "lux.struct.subgraph@1"}}}),
            ),
            cmd(
                json!({"kind": "graph", "args": {"op": "set_subgraph", "graph": G2, "node": HS1, "subgraph": {"Linked": {"library": G1}}}}),
            ),
        ],
        now,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            CmdError::ValidationFailed {
                reason: ValidationReason::Invariant { .. },
                ..
            }
        ),
        "{err:?}"
    );
    // A shader whose type does not match its source hash is rejected; so is an invalid edit,
    // which leaves the last good source in place.
    let bad = apply_at(
        &mut p,
        1,
        3,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SH1, "ty": shader_ty(SHADER_B), "params": {"source": SHADER_A}}}}),
        )],
        now,
    );
    assert!(bad.is_err());
    apply_at(
        &mut p,
        1,
        4,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SH1, "ty": shader_ty(SHADER_A), "params": {"source": SHADER_A}}}}),
        )],
        now,
    )
    .unwrap();
    let invalid = apply_at(
        &mut p,
        1,
        5,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "set_shader_source", "graph": G1, "node": SH1, "source": "garbage"}}),
        )],
        now,
    );
    assert!(invalid.is_err());
    let node = &p.doc().graphs[&G1.parse::<lux_core::id::GraphId>().unwrap()].nodes
        [&SH1.parse::<lux_core::id::NodeId>().unwrap()];
    assert_eq!(node.ty.0, shader_ty(SHADER_A));
}

#[test]
fn exposed_values_are_validated_against_their_targets() {
    let mut p = processor();
    let now = Instant::now();
    let setup = [
        json!({"kind": "graph", "args": {"op": "add_node", "graph": G1, "node": {"id": SG1, "ty": "lux.struct.subgraph@1"}}}),
        json!({"kind": "graph", "args": {"op": "set_subgraph", "graph": G1, "node": SG1, "subgraph": {"Linked": {"library": G2}}}}),
        json!({"kind": "graph", "args": {"op": "expose_param", "graph": G2, "param": {"key": "decay", "targets": [{"node": ND11, "param": "decay", "map": {"Exp": {"lo": 0.0, "hi": 4.0, "k": 2.0}}}]}}}),
    ];
    apply_at(&mut p, 1, 1, setup.into_iter().map(cmd).collect(), now).unwrap();
    let unknown = apply_at(
        &mut p,
        1,
        2,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": SG1, "param": "nope", "value": 1.0}}),
        )],
        now,
    );
    assert!(unknown.is_err(), "unknown exposed key");
    let not_numeric = apply_at(
        &mut p,
        1,
        3,
        vec![cmd(
            json!({"kind": "graph", "args": {"op": "set_param", "graph": G1, "node": SG1, "param": "decay", "value": "x"}}),
        )],
        now,
    );
    assert!(not_numeric.is_err(), "a curve knob is numeric");
    // Bad exposed declarations: invalid key, unsorted table.
    for param in [
        json!({"key": "Bad Key", "targets": [{"node": ND11, "param": "decay"}]}),
        json!({"key": "t", "targets": [{"node": ND11, "param": "decay", "map": {"Table": [[1.0, 0.0], [0.0, 1.0]]}}]}),
        json!({"key": "t", "targets": []}),
    ] {
        let r = apply_at(
            &mut p,
            1,
            4,
            vec![cmd(
                json!({"kind": "graph", "args": {"op": "expose_param", "graph": G2, "param": param}}),
            )],
            now,
        );
        assert!(r.is_err(), "{param}");
    }
}
