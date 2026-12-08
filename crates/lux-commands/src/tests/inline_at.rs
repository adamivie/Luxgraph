//! M1c-C1: graph commands addressed inside inline subgraphs (`at`, X1), `materialize_converter`
//! (X2) and the project node preset library (X4). Every command applies, undoes and redoes
//! exactly, and its patch keeps a JSON mirror in sync (P1).

use std::time::{Duration, Instant};

use lux_core::id::{EdgeId, GraphId, NodeId};
use lux_model::doc::graph::{Edge, NodeInstance, NodeTypeRef, PortKey, PortRef, SubgraphRef};
use serde_json::{Value, json};

use super::*;
use crate::handler::{MaterializedChain, NodeCatalog};
use crate::processor::CommandProcessor;
use crate::undo::UndoScope;
use crate::{CmdError, ValidationReason};

const HS1: &str = "01JFG000000000000000HS0001";
const HS2: &str = "01JFG000000000000000HS0002";
const NA1: &str = "01JFG000000000000000NA0001";
const NA2: &str = "01JFG000000000000000NA0002";
const NA3: &str = "01JFG000000000000000NA0003";
const EA1: &str = "01JFG000000000000000EA0001";
const EA2: &str = "01JFG000000000000000EA0002";
const NP1: &str = "01JFG000000000000000NP0001";
const NP2: &str = "01JFG000000000000000NP0002";

fn graph_cmd(v: Value) -> Command {
    cmd(json!({"kind": "graph", "args": v}))
}

/// Applies `commands` one by one (P1 mirror check after each), then undoes them all and
/// redoes them all, comparing with the recorded states. Returns the processor at the end.
fn tour(commands: Vec<Command>, catalog: &dyn NodeCatalog) -> CommandProcessor {
    let mut p = processor();
    let mut mirror = view::snapshot(p.doc());
    let mut states = vec![p.doc().clone()];
    let mut now = Instant::now();
    for (i, c) in commands.into_iter().enumerate() {
        now += Duration::from_secs(2);
        let out = p
            .apply(
                envelope(1, i as u64 + 1, vec![c.clone()]),
                &origin(1),
                catalog,
                false,
                now,
            )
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
            .undo(UndoScope::Global, &origin(1), catalog, now)
            .unwrap_or_else(|e| panic!("undo of {i}: {e}"));
        out.patch.unwrap().apply(&mut mirror).unwrap();
        assert_same(p.doc(), &states[i]);
        assert_eq!(mirror, view::snapshot(p.doc()), "P1 after undo of {i}");
    }
    for (i, state) in states.iter().enumerate().skip(1) {
        let out = p
            .redo(&origin(1), catalog, now)
            .unwrap_or_else(|e| panic!("redo {i}: {e}"));
        out.patch.unwrap().apply(&mut mirror).unwrap();
        assert_same(p.doc(), state);
    }
    assert_same(p.doc(), &end);
    assert_eq!(mirror, view::snapshot(p.doc()));
    p
}

fn inline_at<'d>(doc: &'d Document, at: &[&str]) -> &'d lux_model::doc::graph::Graph {
    let g1: GraphId = G1.parse().unwrap();
    let ids: Vec<NodeId> = at.iter().map(|s| s.parse().unwrap()).collect();
    view::graph_at(doc, g1, &ids).unwrap()
}

fn group() -> Command {
    graph_cmd(
        json!({"op": "group_into_subgraph", "graph": G1, "nodes": [ND1, ND2], "host": HS1, "name": "Glow FX"}),
    )
}

#[test]
fn graph_commands_inside_inline_subgraphs_are_exact() {
    let at1 = json!([HS1]);
    let at2 = json!([HS1, HS2]);
    let p = tour(
        vec![
            group(),
            graph_cmd(
                json!({"op": "add_node", "graph": G1, "at": at1, "node": {"id": NA1, "ty": "lux.gen.rainbow@1", "pos": [10.0, 20.0]}}),
            ),
            graph_cmd(
                json!({"op": "add_node", "graph": G1, "at": at1, "node": {"id": NA2, "ty": "lux.comp.blend@1", "pos": [30.0, 20.0]}, "index": 0}),
            ),
            graph_cmd(
                json!({"op": "connect", "graph": G1, "at": at1, "edge": {"id": EA1, "from": {"node": NA1, "port": {"Out": "out"}}, "to": {"node": NA2, "port": {"In": "a"}}}}),
            ),
            graph_cmd(
                json!({"op": "connect", "graph": G1, "at": at1, "edge": {"id": EA2, "from": {"node": ND1, "port": {"Out": "out"}}, "to": {"node": NA2, "port": {"In": "a"}}}}),
            ),
            graph_cmd(json!({"op": "disconnect", "graph": G1, "at": at1, "edge": EA2})),
            graph_cmd(
                json!({"op": "set_param", "graph": G1, "at": at1, "node": ND1, "param": "speed", "value": 0.5}),
            ),
            graph_cmd(
                json!({"op": "move_nodes", "graph": G1, "at": at1, "moves": [{"node": NA1, "pos": [5.0, 5.0]}]}),
            ),
            graph_cmd(
                json!({"op": "set_bypass", "graph": G1, "at": at1, "node": NA2, "bypass": true}),
            ),
            graph_cmd(
                json!({"op": "expose_param", "graph": G1, "at": at1, "param": {"key": "spd", "label": "Speed", "targets": [{"node": ND1, "param": "speed"}]}}),
            ),
            graph_cmd(
                json!({"op": "save_preset", "graph": G1, "at": at1, "preset": {"name": "Inner", "scope": "AllParams"}}),
            ),
            graph_cmd(
                json!({"op": "group_into_subgraph", "graph": G1, "at": at1, "nodes": [NA1, NA2], "host": HS2, "name": "Deep"}),
            ),
            graph_cmd(
                json!({"op": "set_param", "graph": G1, "at": at2, "node": NA1, "param": "spread", "value": 2.0}),
            ),
            graph_cmd(
                json!({"op": "add_node", "graph": G1, "at": at2, "node": {"id": NA3, "ty": "lux.gen.chase@1", "pos": [0.0, 0.0]}}),
            ),
            graph_cmd(json!({"op": "remove_nodes", "graph": G1, "at": at2, "nodes": [NA3, NA1]})),
            graph_cmd(json!({"op": "explode_subgraph", "graph": G1, "at": at1, "node": HS2})),
            graph_cmd(json!({"op": "remove_node", "graph": G1, "at": at1, "node": ND2})),
        ],
        &AnyCatalog,
    );
    let inner = inline_at(p.doc(), &[HS1]);
    assert!(inner.exposed.contains_key("spd"));
    assert_eq!(inner.presets.len(), 1);
    assert!(!inner.nodes.contains_key(&ND2.parse::<NodeId>().unwrap()));
    // The document graph itself only holds the host and the untouched nodes.
    let g1: GraphId = G1.parse().unwrap();
    assert!(
        p.doc().graphs[&g1]
            .nodes
            .contains_key(&HS1.parse::<NodeId>().unwrap())
    );
    assert!(
        !p.doc().graphs[&g1]
            .nodes
            .contains_key(&NA1.parse::<NodeId>().unwrap())
    );
}

#[test]
fn replace_graph_with_at_replaces_the_inline_graph() {
    let mut p = processor();
    let now = Instant::now();
    apply_at(&mut p, 1, 1, vec![group()], now).unwrap();
    let mut inner =
        view::to_json(inline_at(p.doc(), &[HS1]), &crate::path::DocPath::root()).unwrap();
    inner["name"] = json!("Renamed");
    let before = p.doc().clone();
    let out = apply_at(
        &mut p,
        1,
        2,
        vec![graph_cmd(
            json!({"op": "replace_graph", "at": [HS1], "graph": inner}),
        )],
        now + Duration::from_secs(2),
    )
    .unwrap();
    let mut mirror = view::snapshot(&before);
    out.patch.unwrap().apply(&mut mirror).unwrap();
    assert_eq!(mirror, view::snapshot(p.doc()));
    assert_eq!(inline_at(p.doc(), &[HS1]).name, "Renamed");
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
        .unwrap();
    assert_same(p.doc(), &before);
}

fn reason(e: CmdError) -> ValidationReason {
    match e {
        CmdError::ValidationFailed { reason, .. } => reason,
        other => panic!("expected a validation failure, got {other}"),
    }
}

#[test]
fn bad_host_chains_are_rejected_and_leave_the_document_unchanged() {
    let mut p = processor();
    let now = Instant::now();
    apply_at(&mut p, 1, 1, vec![group()], now).unwrap();
    let before = p.doc().clone();
    let mut seq = 1;
    let mut run = |p: &mut CommandProcessor, v: Value| {
        seq += 1;
        reason(apply_at(p, 1, seq, vec![graph_cmd(v)], now).unwrap_err())
    };
    // Unknown host.
    let r = run(
        &mut p,
        json!({"op": "set_bypass", "graph": G1, "at": [NA3], "node": ND1, "bypass": true}),
    );
    assert!(matches!(r, ValidationReason::DanglingId { .. }), "{r:?}");
    // A host that is not an inline subgraph names the node.
    let r = run(
        &mut p,
        json!({"op": "set_bypass", "graph": G1, "at": [ND3], "node": ND1, "bypass": true}),
    );
    match r {
        ValidationReason::TypeMismatch { message, .. } => {
            assert!(message.contains("is not an inline subgraph"), "{message}");
            assert!(!message.contains(ND3), "names, not ids: {message}");
        }
        other => panic!("{other:?}"),
    }
    // Document graphs are not created or removed through `at`.
    let r = run(
        &mut p,
        json!({"op": "remove_graph", "graph": G1, "at": [HS1]}),
    );
    assert!(matches!(r, ValidationReason::TypeMismatch { .. }), "{r:?}");
    // A new inner node must not reuse an id of the outer graph (D2).
    let r = run(
        &mut p,
        json!({"op": "add_node", "graph": G1, "at": [HS1], "node": {"id": ND3, "ty": "lux.gen.rainbow@1"}}),
    );
    assert!(matches!(r, ValidationReason::DuplicateId { .. }), "{r:?}");
    // Errors name the nested path.
    let r = run(
        &mut p,
        json!({"op": "set_param", "graph": G1, "at": [HS1], "node": ND1, "param": "Bad Key", "value": 1.0}),
    );
    match r {
        ValidationReason::NoSuchPath { path } => assert!(
            path.to_string().starts_with(&format!(
                "/graphs/{G1}/nodes/{HS1}/subgraph/Inline/nodes/{ND1}"
            )),
            "{path}"
        ),
        other => panic!("{other:?}"),
    }
    assert_same(p.doc(), &before);
}

#[test]
fn at_is_a_sibling_of_op_and_omitted_at_the_root() {
    let c = graph_cmd(
        json!({"op": "set_bypass", "graph": G1, "at": [HS1, HS2], "node": ND1, "bypass": true}),
    );
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["args"]["at"], json!([HS1, HS2]));
    assert_eq!(serde_json::from_value::<Command>(v).unwrap(), c);
    let root = graph_cmd(json!({"op": "set_bypass", "graph": G1, "node": ND1, "bypass": true}));
    assert!(
        serde_json::to_value(&root).unwrap()["args"]
            .get("at")
            .is_none()
    );
}

#[test]
fn moves_inside_a_subgraph_coalesce_by_nested_target() {
    let mut p = processor();
    let now = Instant::now();
    apply_at(&mut p, 1, 1, vec![group()], now).unwrap();
    let mv = |at: Value, node: &str, x: f32| {
        graph_cmd(
            json!({"op": "move_nodes", "graph": G1, "at": at, "moves": [{"node": node, "pos": [x, 0.0]}]}),
        )
    };
    let depth = p.history().len();
    apply_at(&mut p, 1, 2, vec![mv(json!([HS1]), ND1, 1.0)], now).unwrap();
    apply_at(&mut p, 1, 3, vec![mv(json!([HS1]), ND1, 2.0)], now).unwrap();
    assert_eq!(p.history().len(), depth + 1, "same target coalesces");
    apply_at(&mut p, 1, 4, vec![mv(json!([]), ND3, 3.0)], now).unwrap();
    assert_eq!(
        p.history().len(),
        depth + 2,
        "another target is a new entry"
    );
    let before = p.doc().clone();
    apply_at(&mut p, 1, 5, vec![mv(json!([HS1]), ND1, 4.0)], now).unwrap();
    p.undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
        .unwrap();
    assert_same(p.doc(), &before);
}

#[test]
fn shader_presets_need_the_shader_in_the_document() {
    const SRC: &str = "fn shade(p: PixelCtx) -> vec4f { return vec4f(1.0); }";
    /// Knows built-in types only; shader types once prepared.
    #[derive(Debug, Default)]
    struct Strict(std::sync::Mutex<Vec<String>>);
    impl NodeCatalog for Strict {
        fn has_type(&self, t: &str) -> bool {
            !t.starts_with("user.shader:") || self.0.lock().unwrap().iter().any(|x| x == t)
        }
        fn param_default(&self, t: &str, k: &str) -> Option<Value> {
            AnyCatalog.param_default(t, k)
        }
        fn prepare_shader(&self, source: &str) -> Result<String, String> {
            let ty = AnyCatalog.prepare_shader(source)?;
            self.0.lock().unwrap().push(ty.clone());
            Ok(ty)
        }
    }
    let ty = AnyCatalog.prepare_shader(SRC).unwrap();
    let mut p = processor();
    let now = Instant::now();
    let save =
        || project_cmd(json!({"op": "save_node_preset", "preset": {"ty": ty, "name": "Warm"}}));
    let r = reason(
        p.apply(
            envelope(1, 1, vec![save()]),
            &origin(1),
            &Strict::default(),
            false,
            now,
        )
        .unwrap_err(),
    );
    assert!(
        matches!(r, ValidationReason::UnknownNodeType { .. }),
        "{r:?}"
    );
    // With the shader node in a graph (added with a catalog that knows it), the preset saves.
    p.apply(
        envelope(1, 2, vec![graph_cmd(json!({"op": "add_node", "graph": G1, "node": {"ty": ty, "params": {"source": SRC}}}))]),
        &origin(1),
        &AnyCatalog,
        false,
        now,
    )
    .unwrap();
    p.apply(
        envelope(1, 3, vec![save()]),
        &origin(1),
        &Strict::default(),
        false,
        now,
    )
    .unwrap();
    assert_eq!(p.doc().project.node_presets.len(), 1);
}

/// A catalog whose every edge needs one converter (`lux.conv.test@1`), with ids derived from
/// the edge like the compiler's pass.
#[derive(Debug, Default)]
struct ConvCatalog;

impl NodeCatalog for ConvCatalog {
    fn has_type(&self, type_id: &str) -> bool {
        AnyCatalog.has_type(type_id)
    }
    fn param_default(&self, type_id: &str, param: &str) -> Option<Value> {
        AnyCatalog.param_default(type_id, param)
    }
    fn materialize_converter(
        &self,
        graph: &lux_model::doc::graph::Graph,
        edge: EdgeId,
    ) -> Result<MaterializedChain, String> {
        let e = graph.edges.get(&edge).ok_or("no such edge")?;
        if matches!(e.to.port, PortKey::In(ref k) if k == "b") {
            return Err("the edge needs no converter node".into());
        }
        let id = NodeId::from_u128(edge.to_u128() ^ 0xc0);
        let e1 = EdgeId::from_u128(edge.to_u128() ^ 0xe1);
        let e2 = EdgeId::from_u128(edge.to_u128() ^ 0xe2);
        Ok(MaterializedChain {
            nodes: vec![NodeInstance {
                id,
                ty: NodeTypeRef("lux.conv.test@1".into()),
                label: None,
                params: Default::default(),
                bypass: false,
                on_error: None,
                pos: [0.0, 0.0],
                subgraph: None,
            }],
            edges: vec![
                Edge {
                    id: e1,
                    from: e.from.clone(),
                    to: PortRef {
                        node: id,
                        port: PortKey::In("in".into()),
                    },
                },
                Edge {
                    id: e2,
                    from: PortRef {
                        node: id,
                        port: PortKey::Out("out".into()),
                    },
                    to: e.to.clone(),
                },
            ],
        })
    }
}

#[test]
fn materialize_converter_is_exact_and_keeps_the_derived_ids() {
    let ed1 = "01JFG000000000000000ED0001";
    let p = tour(
        vec![
            graph_cmd(json!({"op": "materialize_converter", "graph": G1, "edge": ed1})),
            group(),
            graph_cmd(
                json!({"op": "add_node", "graph": G1, "at": [HS1], "node": {"id": NA2, "ty": "lux.comp.blend@1"}}),
            ),
            graph_cmd(
                json!({"op": "connect", "graph": G1, "at": [HS1], "edge": {"id": EA1, "from": {"node": ND2, "port": {"Out": "out"}}, "to": {"node": NA2, "port": {"In": "a"}}}}),
            ),
            graph_cmd(
                json!({"op": "materialize_converter", "graph": G1, "at": [HS1], "edge": EA1}),
            ),
        ],
        &ConvCatalog,
    );
    let e: EdgeId = ed1.parse().unwrap();
    let conv = NodeId::from_u128(e.to_u128() ^ 0xc0);
    let g1: GraphId = G1.parse().unwrap();
    let g = &p.doc().graphs[&g1];
    assert!(!g.edges.contains_key(&e), "the edge is replaced");
    // ND1 was grouped together with the converter's source; the converter stays outside.
    assert!(g.nodes.contains_key(&conv));
    let inner = inline_at(p.doc(), &[HS1]);
    let ea1: EdgeId = EA1.parse().unwrap();
    assert!(
        inner
            .nodes
            .contains_key(&NodeId::from_u128(ea1.to_u128() ^ 0xc0))
    );
}

#[test]
fn materialize_rejects_plain_edges_and_repeats() {
    let mut p = processor();
    let now = Instant::now();
    let catalog = ConvCatalog;
    let apply = |p: &mut CommandProcessor, seq: u64, v: Value| {
        p.apply(
            envelope(1, seq, vec![graph_cmd(v)]),
            &origin(1),
            &catalog,
            false,
            now,
        )
    };
    // ED0002 enters a `b` input: no converter node.
    let r = reason(
        apply(&mut p, 1, json!({"op": "materialize_converter", "graph": G1, "edge": "01JFG000000000000000ED0002"}))
            .unwrap_err(),
    );
    assert!(matches!(r, ValidationReason::TypeMismatch { .. }), "{r:?}");
    let r = reason(
        apply(
            &mut p,
            2,
            json!({"op": "materialize_converter", "graph": G1, "edge": EA1}),
        )
        .unwrap_err(),
    );
    assert!(matches!(r, ValidationReason::DanglingId { .. }), "{r:?}");
    // The default catalog knows no converters.
    let r = reason(
        apply_at(
            &mut p,
            1,
            3,
            vec![graph_cmd(json!({"op": "materialize_converter", "graph": G1, "edge": "01JFG000000000000000ED0001"}))],
            now,
        )
        .unwrap_err(),
    );
    assert!(matches!(r, ValidationReason::TypeMismatch { .. }), "{r:?}");
}

fn project_cmd(v: Value) -> Command {
    cmd(json!({"kind": "project", "args": v}))
}

#[test]
fn node_presets_save_replace_delete_exactly() {
    let p = tour(
        vec![
            project_cmd(
                json!({"op": "save_node_preset", "preset": {"id": NP1, "ty": "lux.gen.rainbow@1", "name": "Slow", "values": {"speed": 0.1, "spread": null}}}),
            ),
            project_cmd(
                json!({"op": "save_node_preset", "preset": {"id": NP2, "ty": "lux.gen.chase@1", "name": "Fast", "tags": ["perc"], "values": {"speed": 90.0}}, "index": 0}),
            ),
            // Replacing keeps the position unless an index is given.
            project_cmd(
                json!({"op": "save_node_preset", "preset": {"id": NP1, "ty": "lux.gen.rainbow@1", "name": "Slower", "values": {"speed": 0.05}}}),
            ),
            project_cmd(
                json!({"op": "save_node_preset", "preset": {"id": NP1, "ty": "lux.gen.rainbow@1", "name": "Slowest", "values": {}}, "index": 0}),
            ),
            project_cmd(
                json!({"op": "save_node_preset", "preset": {"ty": "lux.gen.rainbow@1", "name": "Generated"}}),
            ),
            project_cmd(json!({"op": "delete_node_preset", "preset": NP2})),
            project_cmd(json!({"op": "delete_node_preset", "preset": NP1})),
        ],
        &AnyCatalog,
    );
    let lib = &p.doc().project.node_presets;
    assert_eq!(lib.len(), 1);
    assert_eq!(lib[0].name, "Generated");
}

#[test]
fn node_presets_are_validated() {
    let mut p = processor();
    let now = Instant::now();
    let mut seq = 0;
    let mut run = |p: &mut CommandProcessor, v: Value| {
        seq += 1;
        reason(apply_at(p, 1, seq, vec![project_cmd(v)], now).unwrap_err())
    };
    let r = run(
        &mut p,
        json!({"op": "save_node_preset", "preset": {"ty": "lux.gen.rainbow@1", "name": ""}}),
    );
    assert!(matches!(r, ValidationReason::TypeMismatch { .. }), "{r:?}");
    let long = "x".repeat(lux_model::doc::preset::NODE_PRESET_NAME_MAX + 1);
    let r = run(
        &mut p,
        json!({"op": "save_node_preset", "preset": {"ty": "lux.gen.rainbow@1", "name": long}}),
    );
    assert!(matches!(r, ValidationReason::TypeMismatch { .. }), "{r:?}");
    let r = run(&mut p, json!({"op": "delete_node_preset", "preset": NP1}));
    assert!(matches!(r, ValidationReason::DanglingId { .. }), "{r:?}");
    // A preset id must not name another entity (D2).
    let r = run(
        &mut p,
        json!({"op": "save_node_preset", "preset": {"id": ND1, "ty": "lux.gen.rainbow@1", "name": "A"}}),
    );
    assert!(matches!(r, ValidationReason::DuplicateId { .. }), "{r:?}");
    assert!(p.doc().project.node_presets.is_empty());
}

#[test]
fn live_param_edits_inside_subgraphs_target_the_expanded_slot() {
    // A catalog that classifies every value as live.
    #[derive(Debug)]
    struct Live;
    impl NodeCatalog for Live {
        fn has_type(&self, t: &str) -> bool {
            AnyCatalog.has_type(t)
        }
        fn param_default(&self, t: &str, k: &str) -> Option<Value> {
            AnyCatalog.param_default(t, k)
        }
        fn check_param(
            &self,
            _: &str,
            _: &str,
            value: &Value,
        ) -> Result<crate::handler::ParamCheck, crate::handler::ParamCheckError> {
            Ok(crate::handler::ParamCheck {
                stored: value.clone(),
                clamped: false,
                live: Some(value.clone()),
            })
        }
    }
    let mut p = processor();
    let now = Instant::now();
    let run = |p: &mut CommandProcessor, seq: u64, c: Command| {
        p.apply(envelope(1, seq, vec![c]), &origin(1), &Live, false, now)
            .unwrap()
    };
    run(&mut p, 1, group());
    let out = run(
        &mut p,
        2,
        graph_cmd(
            json!({"op": "set_param", "graph": G1, "at": [HS1], "node": ND1, "param": "speed", "value": 0.5}),
        ),
    );
    let ups = &out.dirty.value_updates;
    assert!(!ups.is_empty(), "value fast path");
    let hs1: NodeId = HS1.parse().unwrap();
    let runtime = lux_model::doc::subgraph::runtime_node_id(&[hs1], ND1.parse().unwrap());
    for (path, v) in ups {
        assert!(
            path.as_str()
                .contains(&format!("/nodes/{runtime}/params/speed")),
            "{path:?}"
        );
        assert_eq!(*v, json!(0.5));
    }
    // Once an exposed param of the inline graph drives the param, the host overrides it: the
    // edit recompiles instead of writing a slot the expansion does not read.
    run(
        &mut p,
        3,
        graph_cmd(
            json!({"op": "expose_param", "graph": G1, "at": [HS1], "param": {"key": "spd", "label": "Speed", "targets": [{"node": ND1, "param": "speed"}]}}),
        ),
    );
    let out = run(
        &mut p,
        4,
        graph_cmd(
            json!({"op": "set_param", "graph": G1, "at": [HS1], "node": ND1, "param": "speed", "value": 0.7}),
        ),
    );
    assert!(out.dirty.value_updates.is_empty());
    assert!(out.dirty.graphs.contains(&G1.parse().unwrap()));
    let _ = SubgraphRef::Linked {
        library: G2.parse().unwrap(),
    };
}
