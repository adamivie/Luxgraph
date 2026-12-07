//! Graph compiler: diagnostics for invalid graphs and a never-panics property test over random
//! graphs built from the registry.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lux_core::Severity;
use lux_core::id::{ClipId, EdgeId, GraphId, NodeId, TrackId};
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::model::Graph;
use lux_graph::program::{Step, ValueRef};
use lux_graph::{GraphOwner, NodeRegistry};
use lux_model::load::load_project;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, StageCompiler};
use proptest::prelude::*;
use serde_json::{Value, json};

fn stage() -> (Stage, Arc<CompiledStage>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux");
    let doc = load_project(&dir).unwrap().document.stage.clone();
    let compiled = StageCompiler::new().compile(&doc);
    (doc, compiled)
}

fn compile(g: &Graph, reg: &NodeRegistry, doc: &Stage, st: &CompiledStage) -> CompiledInstance {
    let cx = CompileCx {
        registry: reg,
        stage: st,
        doc_stage: doc,
        render_hz: 60.0,
        fusion: lux_graph::fusion::FusionMode::On,
    };
    let mut b = ParamTableBuilder::new();
    let owner = GraphOwner::Clip {
        track: TrackId::from_u128(1),
        clip: ClipId::from_u128(2),
        voice: 0,
    };
    let prefix = ParamPath::new("/tracks/t/clips/c/graph").unwrap();
    GraphCompiler.compile(g, owner, &prefix, &mut b, &cx)
}

fn nid(n: u128) -> String {
    NodeId::from_u128(n).to_string()
}

fn graph(nodes: &[(u128, &str, Value)], edges: &[(u128, Value, u128, Value)]) -> Graph {
    let mut nm = serde_json::Map::new();
    for (n, ty, p) in nodes {
        nm.insert(nid(*n), json!({"id": nid(*n), "ty": ty, "params": p}));
    }
    let mut em = serde_json::Map::new();
    for (k, (a, ap, b, bp)) in edges.iter().enumerate() {
        let id = EdgeId::from_u128(500 + k as u128).to_string();
        em.insert(
            id.clone(),
            json!({"id": id, "from": {"node": nid(*a), "port": ap}, "to": {"node": nid(*b), "port": bp}}),
        );
    }
    serde_json::from_value(json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": GraphId::from_u128(9).to_string(),
        "nodes": nm, "edges": em,
    }))
    .unwrap()
}

fn codes(ci: &CompiledInstance) -> Vec<String> {
    ci.program
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn errors(ci: &CompiledInstance) -> usize {
    ci.program
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count()
}

#[test]
fn builtin_catalogue_is_complete() {
    let reg = NodeRegistry::builtin();
    let mut tys: Vec<&str> = reg.descriptors().map(|d| d.ty).collect();
    tys.sort_unstable();
    assert_eq!(
        tys,
        [
            "lux.comp.blend@1",
            "lux.comp.selection_mask@1",
            "lux.ctl.lfo@1",
            "lux.ctl.time@1",
            "lux.fx.brightness@1",
            "lux.gen.chase@1",
            "lux.gen.gradient@1",
            "lux.gen.noise@1",
            "lux.gen.rainbow@1",
            "lux.gen.solid@1",
            "lux.gen.sparkle@1",
            "lux.gen.test_pattern@1",
            "lux.sel.by_tag@1",
            "lux.struct.constant_color@1",
            "lux.struct.constant_scalar@1",
            "lux.struct.feedback@1",
            "lux.struct.feedback_read@1",
            "lux.struct.feedback_write@1",
            "lux.struct.graph_input@1",
            "lux.struct.graph_output@1",
            "lux.struct.subgraph@1",
            "lux.topo.chase_strand@1",
        ]
    );
    for d in reg.descriptors() {
        let mut keys: Vec<&str> = d.params.iter().map(|p| p.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), d.params.len(), "duplicate param in {}", d.ty);
    }
}

#[test]
fn valid_graph_compiles_cleanly() {
    let (doc, st) = stage();
    let reg = NodeRegistry::builtin();
    let g = graph(
        &[
            (1, "lux.gen.solid@1", json!({})),
            (2, "lux.fx.brightness@1", json!({"amount": 0.5})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, json!({"Out": "out"}), 2, json!({"In": "in"})),
            (2, json!({"Out": "out"}), 3, json!({"In": "in"})),
        ],
    );
    let ci = compile(&g, &reg, &doc, &st);
    assert_eq!(errors(&ci), 0, "{:?}", ci.program.diagnostics);
    assert!(ci.program.output.is_some());
    // solid → brightness fuse into one kernel (02 §6.11).
    assert_eq!(ci.program.kernels.len(), 1);
    assert!(
        ci.program
            .steps
            .iter()
            .any(|s| matches!(s, Step::FusedKernel { members, .. } if members.len() == 2))
    );
    // Field → Frame at the graph output is the only auto-converter.
    assert!(
        ci.program
            .steps
            .iter()
            .any(|s| matches!(s, Step::Rasterize { .. }))
    );
    // Live params got slots under the clip prefix.
    assert!(ci.program.params.slot_ids.iter().any(Option::is_some));
}

#[test]
fn diagnostics_for_invalid_graphs() {
    let (doc, st) = stage();
    let reg = NodeRegistry::builtin();
    // Unknown type.
    let g = graph(&[(1, "lux.gen.nope@1", json!({}))], &[]);
    assert!(codes(&compile(&g, &reg, &doc, &st)).contains(&"E0101".to_owned()));
    // Cycle.
    let g = graph(
        &[
            (1, "lux.fx.brightness@1", json!({})),
            (2, "lux.fx.brightness@1", json!({})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, json!({"Out": "out"}), 2, json!({"In": "in"})),
            (2, json!({"Out": "out"}), 1, json!({"In": "in"})),
            (2, json!({"Out": "out"}), 3, json!({"In": "in"})),
        ],
    );
    let ci = compile(&g, &reg, &doc, &st);
    assert!(codes(&ci).contains(&"E0401".to_owned()), "{:?}", codes(&ci));
    // Type mismatch: a Trigger into a pointwise input (a Selection converts since M1).
    let g = graph(
        &[
            (1, "lux.ctl.edge@1", json!({})),
            (2, "lux.fx.brightness@1", json!({})),
        ],
        &[(1, json!({"Out": "out"}), 2, json!({"In": "in"}))],
    );
    assert!(codes(&compile(&g, &reg, &doc, &st)).contains(&"E0201".to_owned()));
    // Render-rate value into a control param.
    let g = graph(
        &[
            (1, "lux.gen.solid@1", json!({})),
            (2, "lux.gen.solid@1", json!({})),
        ],
        &[(1, json!({"Out": "out"}), 2, json!({"Param": "intensity"}))],
    );
    let c = codes(&compile(&g, &reg, &doc, &st));
    assert!(
        c.contains(&"E0301".to_owned()) || c.contains(&"E0201".to_owned()),
        "{c:?}"
    );
    // Missing required input.
    let g = graph(&[(1, "lux.fx.brightness@1", json!({}))], &[]);
    assert!(codes(&compile(&g, &reg, &doc, &st)).contains(&"E0103".to_owned()));
    // Dangling edge.
    let g = graph(
        &[(1, "lux.gen.solid@1", json!({}))],
        &[(1, json!({"Out": "out"}), 42, json!({"In": "in"}))],
    );
    assert!(codes(&compile(&g, &reg, &doc, &st)).contains(&"E0104".to_owned()));
    // Unknown and bad params are warnings.
    let g = graph(
        &[(
            1,
            "lux.gen.solid@1",
            json!({"bogus": 1, "intensity": "loud"}),
        )],
        &[],
    );
    let ci = compile(&g, &reg, &doc, &st);
    assert_eq!(errors(&ci), 0);
    let c = codes(&ci);
    assert!(
        c.contains(&"W0101".to_owned()) && c.contains(&"W0102".to_owned()),
        "{c:?}"
    );
}

#[test]
fn dead_nodes_are_eliminated() {
    let (doc, st) = stage();
    let reg = NodeRegistry::builtin();
    let g = graph(
        &[
            (1, "lux.gen.solid@1", json!({})),
            (2, "lux.gen.noise@1", json!({})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, json!({"Out": "out"}), 3, json!({"In": "in"}))],
    );
    let ci = compile(&g, &reg, &doc, &st);
    assert_eq!(ci.program.kernels.len(), 1, "noise is dead");
}

// ---------------------------------------------------------------------------------------------
// Property test.

fn value_strategy() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<f64>().prop_map(|f| json!(f)),
        (-5i64..300).prop_map(|i| json!(i)),
        "[a-z_]{0,8}".prop_map(Value::String),
        prop::collection::vec(-2.0f64..70.0, 0..5).prop_map(|v| json!(v)),
        Just(json!({"r": 1, "g": 0.5, "b": 0})),
    ]
}

const KEYS: &[&str] = &[
    "out",
    "in",
    "a",
    "b",
    "selection",
    "t",
    "beat",
    "beat_phase",
    "bar_phase",
    "color",
    "intensity",
    "amount",
    "mode",
    "speed",
    "width",
    "octaves",
    "tag",
    "key",
    "pattern",
    "value",
    "zzz",
];

#[derive(Debug, Clone)]
struct RandGraph {
    nodes: Vec<(usize, Vec<(usize, Value)>)>,
    edges: Vec<(usize, usize, usize, usize, usize)>,
}

fn graph_strategy(n_types: usize) -> impl Strategy<Value = RandGraph> {
    let node = (
        0..n_types + 1,
        prop::collection::vec((0..KEYS.len(), value_strategy()), 0..4),
    );
    (
        prop::collection::vec(node, 0..10),
        prop::collection::vec(
            (
                0..12usize,
                0..KEYS.len(),
                0..12usize,
                0..3usize,
                0..KEYS.len(),
            ),
            0..16,
        ),
    )
        .prop_map(|(nodes, edges)| RandGraph { nodes, edges })
}

fn build_random(r: &RandGraph, types: &[&str]) -> Graph {
    let nodes: Vec<(u128, &str, Value)> = r
        .nodes
        .iter()
        .enumerate()
        .map(|(i, (t, params))| {
            let ty = types.get(*t).copied().unwrap_or("lux.missing.type@1");
            let mut p = serde_json::Map::new();
            for (k, v) in params {
                p.insert(KEYS[*k].to_owned(), v.clone());
            }
            (i as u128 + 1, ty, Value::Object(p))
        })
        .collect();
    let edges: Vec<(u128, Value, u128, Value)> = r
        .edges
        .iter()
        .map(|&(a, ak, b, kind, bk)| {
            let to = match kind {
                0 => json!({"In": KEYS[bk]}),
                1 => json!({"Param": KEYS[bk]}),
                _ => json!({"Out": KEYS[bk]}),
            };
            (a as u128 + 1, json!({"Out": KEYS[ak]}), b as u128 + 1, to)
        })
        .collect();
    graph(&nodes, &edges)
}

fn check_program(ci: &CompiledInstance) {
    let p = &ci.program;
    assert_eq!(ci.impls.len(), p.nodes.len());
    let fr = |f: u16| assert!(f < p.frame_regs, "frame reg {f} >= {}", p.frame_regs);
    let vr = |v: &ValueRef| match *v {
        ValueRef::Frame(f) => fr(f),
        ValueRef::Control(c) | ValueRef::ControlGray(c) => assert!(c < p.control_regs),
        ValueRef::Texture(t) => assert!(usize::from(t) < p.textures.len()),
    };
    for s in &p.steps {
        match s {
            Step::Control {
                node,
                inputs,
                outputs,
            } => {
                assert!(usize::from(*node) < p.nodes.len());
                inputs.iter().flatten().for_each(vr);
                outputs.iter().for_each(|c| assert!(*c < p.control_regs));
            }
            Step::Kernel {
                node,
                kernel,
                inputs,
                output,
            } => {
                assert!(usize::from(*node) < p.nodes.len());
                assert!(usize::from(*kernel) < p.kernels.len());
                inputs.iter().flatten().for_each(vr);
                fr(*output);
            }
            Step::Builtin { inputs, output, .. } => {
                inputs.iter().flatten().for_each(|f| fr(*f));
                fr(*output);
            }
            Step::Rasterize { src, dst } => {
                fr(*src);
                fr(*dst);
            }
            Step::Fill { src, dst } => {
                vr(src);
                fr(*dst);
            }
            Step::Clear { frame } | Step::Sanitize { frame } => fr(*frame),
            _ => {}
        }
    }
    if let Some(o) = p.output {
        fr(o);
    }
    for n in &p.nodes {
        assert!(n.block.0 <= n.block.1 && n.block.1 <= p.params.block_len);
        assert!(n.derived.1 <= p.derived_len);
    }
    assert_eq!(p.params.slots.len(), p.params.slot_ids.len());
    assert_eq!(p.params.defaults.len() as u32, p.params.block_len);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn compiler_never_panics(r in graph_strategy(18)) {
        let (doc, st) = stage();
        let reg = NodeRegistry::builtin();
        let mut types: Vec<&str> = reg.descriptors().map(|d| d.ty).collect();
        types.sort_unstable();
        let g = build_random(&r, &types);
        let ci = compile(&g, &reg, &doc, &st);
        check_program(&ci);
        let _ = GraphCompiler.validate(&g, &CompileCx {
            registry: &reg,
            stage: &st,
            doc_stage: &doc,
            render_hz: 60.0,
            fusion: lux_graph::fusion::FusionMode::On,
        });
    }
}
