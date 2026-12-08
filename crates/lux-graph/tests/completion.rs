//! M1d completion (graph role): the compiler's single type inference (02-12), the fold phase
//! in the compile (02-7) and shader nodes registered as graph node types (02-21).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lux_core::id::{ClipId, EdgeId, GraphId, NodeId, TrackId};
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::infer::infer_types;
use lux_graph::model::{Graph, PortKey, PortType};
use lux_graph::shader_node::shader_type_ref;
use lux_graph::{GraphOwner, NodeRegistry};
use lux_model::load::load_project;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, StageCompiler};
use serde_json::{Value, json};

fn stage() -> (Stage, Arc<CompiledStage>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux");
    let doc = load_project(&dir).unwrap().document.stage.clone();
    let compiled = StageCompiler::new().compile(&doc);
    (doc, compiled)
}

fn compile(g: &Graph, reg: &NodeRegistry) -> CompiledInstance {
    compile_on(g, reg, lux_graph::BackendKind::Cpu)
}

fn compile_on(g: &Graph, reg: &NodeRegistry, backend: lux_graph::BackendKind) -> CompiledInstance {
    let (doc, st) = stage();
    let cx = CompileCx {
        backend,
        registry: reg,
        stage: &st,
        doc_stage: &doc,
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

fn nid(n: u128) -> NodeId {
    NodeId::from_u128(n)
}

fn graph(nodes: &[(u128, &str, Value, bool)], edges: &[(u128, &str, u128, &str)]) -> Graph {
    let mut nm = serde_json::Map::new();
    for (n, ty, p, bypass) in nodes {
        let id = nid(*n).to_string();
        nm.insert(
            id.clone(),
            json!({"id": id, "ty": ty, "params": p, "bypass": bypass}),
        );
    }
    let mut em = serde_json::Map::new();
    for (k, (a, ap, b, bp)) in edges.iter().enumerate() {
        let id = EdgeId::from_u128(500 + k as u128).to_string();
        em.insert(
            id.clone(),
            json!({"id": id, "from": {"node": nid(*a), "port": {"Out": ap}}, "to": {"node": nid(*b), "port": {"In": bp}}}),
        );
    }
    serde_json::from_value(json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": GraphId::from_u128(9).to_string(),
        "nodes": nm, "edges": em,
    }))
    .unwrap()
}

fn chain(bypass_fx: bool) -> Graph {
    graph(
        &[
            (1, "lux.gen.rainbow@1", json!({}), false),
            (2, "lux.fx.brightness@1", json!({}), bypass_fx),
            (3, "lux.struct.graph_output@1", json!({}), false),
            // Not connected to the output: dead.
            (4, "lux.gen.solid@1", json!({}), false),
        ],
        &[(1, "out", 2, "in"), (2, "out", 3, "in")],
    )
}

#[test]
fn program_types_are_the_one_inference() {
    let reg = NodeRegistry::builtin();
    let g = chain(false);
    let ci = compile(&g, &reg);
    let standalone = infer_types(&g, &reg);
    assert_eq!(
        *ci.program.types, standalone,
        "compile and infer_types agree"
    );
    // Every node is typed, the dead one included (graph.types shows its ports).
    for n in [1, 2, 4] {
        assert!(
            standalone
                .get(nid(n), &PortKey::Out("out".into()))
                .is_some(),
            "node {n} typed"
        );
    }
    // Deterministic.
    assert_eq!(infer_types(&g, &reg), standalone);
    assert_eq!(*compile(&g, &reg).program.types, *ci.program.types);
}

#[test]
fn fold_runs_in_the_compile_and_is_reported() {
    let reg = NodeRegistry::builtin();
    let ci = compile(&chain(true), &reg);
    assert_eq!(ci.program.fold.bypassed, 1, "{:?}", ci.program.fold);
    assert!(ci.program.fold.dead >= 1, "{:?}", ci.program.fold);
    assert!(ci.program.fold.removed() >= 2);
    let plain = compile(&chain(false), &reg);
    assert_eq!(plain.program.fold.bypassed, 0);
}

const PIXEL: &str = "//! lux.node name=\"Red\"
//! lux.param gain : f32 = 0.5 range(0, 2)
struct Params { gain: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    return vec4<f32>(params.gain, 0.0, 0.0, 0.0);
}
";

#[test]
fn shader_nodes_are_graph_node_types() {
    let reg = NodeRegistry::builtin();
    let ty = shader_type_ref(PIXEL);
    assert!(ty.starts_with(lux_graph::model::SHADER_TYPE_PREFIX));
    assert_eq!(ty.len(), lux_graph::model::SHADER_TYPE_PREFIX.len() + 64);
    let g = graph(
        &[
            (1, &ty, json!({"source": PIXEL, "gain": 1.5}), false),
            (3, "lux.struct.graph_output@1", json!({}), false),
        ],
        &[(1, "out", 3, "in")],
    );
    let types = infer_types(&g, &reg);
    assert_eq!(
        types.get(nid(1), &PortKey::Out("out".into())),
        Some(PortType::Frame)
    );
    // CPU backend (M1c-B1 §5): no implementation, E0501, the node renders black; W0702 is
    // retired; no unknown-type error.
    let ci = compile(&g, &reg);
    let codes: Vec<&str> = ci.program.diagnostics.iter().map(|d| &*d.code).collect();
    assert!(codes.contains(&"E0501"), "{codes:?}");
    assert!(!codes.contains(&"W0702"), "{codes:?}");
    assert!(!codes.contains(&"E0101"), "{codes:?}");
    assert!(ci.program.gpu_only.is_empty());
    // GPU backend: a kernel calling the shader, flagged GPU-only.
    let ci = compile_on(&g, &reg, lux_graph::BackendKind::Gpu);
    assert!(!ci.program.has_errors(), "{:?}", ci.program.diagnostics);
    assert!(
        !ci.program.diagnostics.iter().any(|d| d.code == "W0702"),
        "{:?}",
        ci.program.diagnostics
    );
    assert_eq!(ci.program.gpu_only.len(), 1);
    let k = &ci.program.kernels[usize::from(ci.program.gpu_only[0])];
    assert_eq!(k.shader_calls.len(), 1);
    assert!(k.usage.gpu_only);
    // The registry of the caller is untouched; the type is known to the shader cache.
    assert!(
        reg.get(&lux_graph::model::NodeTypeRef(ty.as_str().into()))
            .is_none()
    );
    assert!(lux_graph::shader_node::cached(&ty).is_some());
}

#[test]
fn compute_shaders_are_e0706_and_legacy_is_e0701() {
    let reg = NodeRegistry::builtin();
    let compute = "@compute @workgroup_size(8) fn main() {}\n";
    let legacy =
        "//! @kind pixel\nfn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { return vec4<f32>(); }\n";
    let g = graph(
        &[
            (
                1,
                &shader_type_ref(compute),
                json!({"source": compute}),
                false,
            ),
            (
                2,
                &shader_type_ref(legacy),
                json!({"source": legacy}),
                false,
            ),
            (3, "lux.struct.graph_output@1", json!({}), false),
        ],
        &[(1, "out", 3, "in")],
    );
    let ci = compile_on(&g, &reg, lux_graph::BackendKind::Gpu);
    let codes: Vec<&str> = ci.program.diagnostics.iter().map(|d| &*d.code).collect();
    assert!(codes.contains(&"E0706"), "{codes:?}");
    let legacy_diag = ci
        .program
        .diagnostics
        .iter()
        .find(|d| d.code == "E0701")
        .unwrap();
    assert!(legacy_diag.message.starts_with("legacy directive '@kind'"));
    assert_eq!(legacy_diag.span.as_deref().unwrap().line, 1);
}

#[test]
fn bad_shaders_are_e0701() {
    let reg = NodeRegistry::builtin();
    let bad = "fn pixel(a: f32) -> vec4<f32> { return vec4<f32>(a); }";
    let wrong_ty = shader_type_ref("something else");
    let g = graph(
        &[
            (1, &shader_type_ref(bad), json!({"source": bad}), false),
            (2, &wrong_ty, json!({"source": PIXEL}), false),
        ],
        &[],
    );
    let ci = compile(&g, &reg);
    let e0701 = ci
        .program
        .diagnostics
        .iter()
        .filter(|d| &*d.code == "E0701")
        .count();
    assert_eq!(e0701, 2, "{:?}", ci.program.diagnostics);
}

/// `compile::check` (the analysis behind `graph.diagnostics`) checks a Library graph as the
/// content it expands into; only playing it directly is `E0501`.
#[test]
fn library_graphs_are_checked_but_not_played() {
    let reg = NodeRegistry::builtin();
    let mut g = chain(false);
    g.kind = lux_graph::model::GraphKind::Library;
    let checked = lux_graph::compile::check(&g, &reg);
    assert!(
        checked
            .iter()
            .all(|d| d.severity != lux_core::Severity::Error),
        "{checked:?}"
    );
    let played = compile(&g, &reg);
    assert!(
        played.program.diagnostics.iter().any(|d| d.code == "E0501"),
        "{:?}",
        played.program.diagnostics
    );
    // A broken library graph still reports its real errors.
    let mut bad = graph(
        &[
            (1, "lux.gen.nope@1", json!({}), false),
            (3, "lux.struct.graph_output@1", json!({}), false),
        ],
        &[(1, "out", 3, "in")],
    );
    bad.kind = lux_graph::model::GraphKind::Library;
    let codes: Vec<_> = lux_graph::compile::check(&bad, &reg)
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert!(!codes.contains(&"E0501".into()), "{codes:?}");
    assert!(!codes.is_empty(), "the unknown node type is reported");
}
