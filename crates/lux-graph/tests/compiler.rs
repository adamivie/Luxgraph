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
        backend: lux_graph::BackendKind::Cpu,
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

/// Every node of the 02 §15 catalogue through M1 (catalogue parity, M1d 02-23).
const CATALOGUE_M1: &[&str] = &[
    // M0.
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
    // 15.1 generators.
    "lux.gen.plasma@1",
    "lux.gen.bars@1",
    "lux.gen.strobe_gen@1",
    "lux.gen.color_wash@1",
    "lux.gen.fire@1",
    // `gen.image` needs the media/asset pipeline (not in M1d; reported as a gap).
    // 15.2 fields.
    "lux.field.sphere@1",
    "lux.field.plane_wave@1",
    "lux.field.radial@1",
    "lux.field.noise3d@1",
    "lux.field.box@1",
    "lux.field.cylinder@1",
    "lux.field.cone@1",
    "lux.field.sdf_op@1",
    "lux.field.sweep@1",
    "lux.field.distance@1",
    "lux.field.coords@1",
    "lux.field.transform@1",
    "lux.field.tex_as_field@1",
    // 15.3 topology.
    "lux.topo.strand_gradient@1",
    "lux.topo.per_prop@1",
    "lux.topo.prop_index_fx@1",
    "lux.topo.single_strand@1",
    "lux.topo.comet@1",
    "lux.topo.twinkle@1",
    "lux.topo.bars_buffer@1",
    // 15.4 filters.
    "lux.fx.hue_shift@1",
    "lux.fx.saturation@1",
    "lux.fx.contrast@1",
    "lux.fx.levels@1",
    "lux.fx.invert@1",
    "lux.fx.posterize@1",
    "lux.fx.colorize@1",
    "lux.fx.gradient_map@1",
    "lux.fx.tint@1",
    "lux.fx.threshold@1",
    "lux.fx.strobe@1",
    "lux.fx.trails@1",
    "lux.fx.blur@1",
    "lux.fx.kaleidoscope@1",
    "lux.fx.mirror@1",
    "lux.fx.rotate@1",
    "lux.fx.zoom@1",
    "lux.fx.translate@1",
    "lux.fx.pixelate@1",
    "lux.fx.vignette@1",
    "lux.fx.fade@1",
    "lux.fx.shift_strand@1",
    // 15.5 compositing and selections.
    "lux.comp.layer_stack@1",
    "lux.comp.crossfade@1",
    "lux.comp.switch@1",
    "lux.comp.mask@1",
    "lux.comp.route@1",
    "lux.comp.alpha@1",
    "lux.comp.over@1",
    "lux.sel.by_group@1",
    "lux.sel.by_region@1",
    "lux.sel.query@1",
    "lux.sel.union@1",
    "lux.sel.intersect@1",
    "lux.sel.subtract@1",
    "lux.sel.invert@1",
    // 15.6 control.
    "lux.ctl.math@1",
    "lux.ctl.map_range@1",
    "lux.ctl.clamp@1",
    "lux.ctl.mix@1",
    "lux.ctl.curve@1",
    "lux.ctl.compare@1",
    "lux.ctl.logic@1",
    "lux.ctl.select@1",
    "lux.ctl.slew@1",
    "lux.ctl.random@1",
    "lux.ctl.noise1d@1",
    "lux.ctl.quantize@1",
    "lux.ctl.edge@1",
    "lux.ctl.color_compose@1",
    "lux.ctl.color_split@1",
    "lux.ctl.palette@1",
    "lux.ctl.vec_compose@1",
    "lux.ctl.vec_split@1",
    // 15.8 conversion, structure, utility, debug.
    "lux.conv.project@1",
    "lux.conv.field_to_tex@1",
    "lux.conv.fill@1",
    "lux.conv.gray@1",
    "lux.conv.vec_to_color@1",
    "lux.conv.pulse@1",
    "lux.conv.edge@1",
    "lux.conv.selection_mask@1",
    "lux.conv.selection_field@1",
    "lux.struct.reroute@1",
    "lux.debug.probe_view@1",
    "lux.debug.index_view@1",
    "lux.debug.timer@1",
];

#[test]
fn builtin_catalogue_is_complete() {
    let reg = NodeRegistry::builtin();
    let tys: Vec<&str> = reg.descriptors().map(|d| d.ty).collect();
    let missing: Vec<&&str> = CATALOGUE_M1.iter().filter(|t| !tys.contains(t)).collect();
    assert!(
        missing.is_empty(),
        "missing M1 catalogue nodes: {missing:?}"
    );
    // Every converter of the matrix resolves to a registered node type (except the
    // compiler-native rasterize, which is registered as an explicit node too).
    for c in lux_graph::convert::AutoConverter::ALL {
        assert!(tys.contains(&c.node_type()), "converter {c:?} has no node");
    }
    for d in reg.descriptors() {
        let mut keys: Vec<&str> = d.params.iter().map(|p| p.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), d.params.len(), "duplicate param in {}", d.ty);
        assert!(!d.doc.is_empty(), "{} has no doc", d.ty);
        for p in d.params.iter() {
            assert!(!p.doc.is_empty(), "{}.{} has no doc", d.ty, p.key);
        }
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
    // The fused kernel writes the graph output itself: a materialized Field is already a
    // frame, so no copy converts it (02 §6.11, "1 kernel").
    let out = ci.program.output;
    assert!(out.is_some());
    assert!(
        ci.program
            .steps
            .iter()
            .any(|s| matches!(s, Step::FusedKernel { output, .. } if Some(*output) == out))
    );
    // Live params got slots under the clip prefix.
    assert!(ci.program.params.slot_ids.iter().any(Option::is_some));
}

/// E0103 names the node as well as its input (C1 verification §6.7): the user's label when
/// it has one, else the node type's label, plus the type id.
#[test]
fn e0103_names_the_node_and_its_input() {
    let (doc, st) = stage();
    let reg = NodeRegistry::builtin();
    let message = |g: &Graph| -> String {
        let ci = compile(g, &reg, &doc, &st);
        ci.program
            .diagnostics
            .iter()
            .find(|d| d.code == "E0103")
            .map(|d| d.message.to_string())
            .expect("E0103")
    };
    let mut g = graph(&[(1, "lux.fx.brightness@1", json!({}))], &[]);
    assert_eq!(
        message(&g),
        "required input \"in\" of \"Brightness\" (lux.fx.brightness@1) is not connected; node outputs black"
    );
    let n = g.nodes.values_mut().next().expect("node");
    n.label = Some("Dim wash".to_owned());
    assert_eq!(
        message(&g),
        "required input \"in\" of \"Dim wash\" (lux.fx.brightness@1) is not connected; node outputs black"
    );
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

#[test]
fn tapped_dead_nodes_are_compiled_for_preview() {
    let (doc, st) = stage();
    let reg = NodeRegistry::builtin();
    let make = |o: u128, gr: bool| -> Graph {
        let mut nodes = vec![
            (1, "lux.gen.solid@1", json!({})),
            (2, "lux.gen.noise@1", json!({})),
            (4, "lux.fx.blur@1", json!({})),
        ];
        if gr {
            nodes.push((o, "lux.struct.graph_output@1", json!({})));
        }
        let edges: Vec<(u128, Value, u128, Value)> = if gr {
            vec![
                (1, json!({"Out": "out"}), o, json!({"In": "in"})),
                (2, json!({"Out": "out"}), 4, json!({"In": "in"})),
            ]
        } else {
            vec![(2, json!({"Out": "out"}), 4, json!({"In": "in"}))]
        };
        graph(&nodes, &edges)
    };
    let cx = CompileCx {
        registry: &reg,
        stage: &st,
        doc_stage: &doc,
        render_hz: 60.0,
        fusion: lux_graph::fusion::FusionMode::On,
        backend: lux_graph::BackendKind::Cpu,
    };
    let owner = GraphOwner::Clip {
        track: TrackId::from_u128(1),
        clip: ClipId::from_u128(2),
        voice: 0,
    };
    let prefix = ParamPath::new("/tracks/t/clips/c/graph").unwrap();
    let blur = NodeId::from_u128(4);
    let taps = [(blur, smol_str::SmolStr::new("out"))];
    for with_output in [true, false] {
        let g = make(3, with_output);
        let plain = GraphCompiler.compile(&g, owner, &prefix, &mut ParamTableBuilder::new(), &cx);
        assert!(plain.program.tap(blur, "out").is_none());
        let tapped = GraphCompiler.compile_with_taps(
            &g,
            owner,
            &prefix,
            &mut ParamTableBuilder::new(),
            &cx,
            &taps,
        );
        // Blur (and the noise it reads) are compiled so the tap has a value, whether or not the
        // graph has an output; the output's own program is unchanged.
        assert!(
            tapped.program.tap(blur, "out").is_some(),
            "with_output={with_output}"
        );
        assert!(tapped.program.kernels.len() > plain.program.kernels.len());
        assert_eq!(
            tapped.program.output.is_some(),
            plain.program.output.is_some()
        );
        assert_eq!(codes(&tapped), codes(&plain));
    }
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
            backend: lux_graph::BackendKind::Cpu,
            registry: &reg,
            stage: &st,
            doc_stage: &doc,
            render_hz: 60.0,
            fusion: lux_graph::fusion::FusionMode::On,
        });
    }
}
