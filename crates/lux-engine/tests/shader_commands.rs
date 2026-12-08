//! Shader node commands (M1c-B1 §6, §8) through the engine's node catalog: `AddShaderNode`
//! computes the type server-side; `SetShaderSource` reconciles params (keep / prune / reset)
//! and its undo restores the exact previous source and params; an invalid source is rejected
//! with the previous one kept.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Instant;

use lux_commands::{
    ClientId, Command, CommandEnvelope, CommandProcessor, GraphCommand, Origin, ProcessorConfig,
    UndoPolicy, UndoScope,
};
use lux_core::IdGen;
use lux_core::id::{GraphId, NodeId};
use lux_engine::service::RegistryCatalog;
use lux_graph::NodeRegistry;
use lux_graph::shader_node::shader_type_ref;
use lux_model::Document;
use serde_json::{Value, json};

const G1: &str = "01JFG000000000000000GR0001";
const NODE: &str = "01JSH00000000000000ND00001";

const V1: &str = "//! lux.param gain : f32 = 0.5 range(0, 4)
//! lux.param mode : enum(a, b) = a
//! lux.param tint : color = (1, 0, 0)
struct Params { gain: f32, mode: u32, tint: vec4<f32> }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    return params.tint * params.gain + vec4<f32>(f32(params.mode));
}
";

/// `gain` kept (same kind), `mode` now an int (incompatible value → default), `tint` removed
/// (pruned), `level` new (default).
const V2: &str = "//! lux.param gain : f32 = 0.25 range(0, 8)
//! lux.param mode : i32 = 3 range(0, 10)
//! lux.param level : f32 = 0.75
struct Params { gain: f32, mode: i32, level: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(params.gain * params.level + f32(params.mode));
}
";

fn doc() -> Document {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
    lux_model::load_project(&root).unwrap().document
}

struct Fixture {
    p: CommandProcessor,
    catalog: RegistryCatalog,
    seq: u64,
}

impl Fixture {
    fn new() -> Self {
        Self {
            p: CommandProcessor::new(
                doc(),
                ProcessorConfig::default(),
                IdGen::deterministic(1, 1_700_000_000_000),
            ),
            catalog: RegistryCatalog(Arc::new(NodeRegistry::builtin())),
            seq: 0,
        }
    }

    fn apply(&mut self, cmd: GraphCommand) -> Result<(), String> {
        self.seq += 1;
        self.p
            .apply(
                CommandEnvelope {
                    client: ClientId(1),
                    seq: self.seq,
                    commands: vec![Command::graph(cmd)],
                    label: None,
                    undo: UndoPolicy::Record,
                    group: None,
                    base_rev: None,
                    dry_run: false,
                    force: false,
                },
                &Origin::system(),
                &self.catalog,
                false,
                Instant::now(),
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn undo(&mut self) {
        self.p
            .undo(
                UndoScope::Global,
                &Origin::system(),
                &self.catalog,
                Instant::now(),
            )
            .unwrap();
    }

    fn node(&self) -> Value {
        let g: GraphId = G1.parse().unwrap();
        let n: NodeId = NODE.parse().unwrap();
        serde_json::to_value(&self.p.doc().graphs[&g].nodes[&n]).unwrap()
    }
}

fn g1() -> GraphId {
    G1.parse().unwrap()
}

fn add_v1(f: &mut Fixture) {
    f.apply(GraphCommand::AddShaderNode {
        graph: g1(),
        id: Some(NODE.parse().unwrap()),
        source: Some(V1.to_owned()),
        file: None,
        pos: [10.0, 20.0],
        params: Some(
            json!({ "gain": 2.0, "mode": "b", "tint": [0.0, 1.0, 0.0] })
                .as_object()
                .unwrap()
                .clone(),
        ),
        label: Some("Twin".into()),
        index: None,
    })
    .unwrap();
}

#[test]
fn add_shader_node_computes_the_type() {
    let mut f = Fixture::new();
    add_v1(&mut f);
    let n = f.node();
    assert_eq!(n["ty"], json!(shader_type_ref(V1)));
    assert_eq!(n["params"]["source"], json!(V1));
    assert_eq!(n["params"]["gain"], json!(2.0));
    assert_eq!(n["params"]["mode"], json!("b"));
    assert_eq!(n["label"], json!("Twin"));
    // Undo removes it.
    f.undo();
    let g = &f.p.doc().graphs[&g1()];
    assert!(!g.nodes.contains_key(&NODE.parse::<NodeId>().unwrap()));
}

#[test]
fn add_shader_node_rejects_invalid_sources_and_params() {
    let mut f = Fixture::new();
    let bad = |source: &str, params: Value| GraphCommand::AddShaderNode {
        graph: g1(),
        id: None,
        source: Some(source.to_owned()),
        file: None,
        pos: [0.0, 0.0],
        params: params.as_object().cloned(),
        label: None,
        index: None,
    };
    let e = f
        .apply(bad(
            "//! @param x: f32 = 1\nfn field(ctx: LuxCtx) -> f32 { return 1.0; }",
            json!({}),
        ))
        .unwrap_err();
    assert!(e.contains("legacy directive '@param'"), "{e}");
    let e = f.apply(bad(V1, json!({ "mode": "c" }))).unwrap_err();
    assert!(e.contains("mode"), "{e}");
    // No source (a `file` is resolved by the engine's Control service, not the handler).
    let e = f
        .apply(GraphCommand::AddShaderNode {
            graph: g1(),
            id: None,
            source: None,
            file: Some("shaders/x.wgsl".into()),
            pos: [0.0, 0.0],
            params: None,
            label: None,
            index: None,
        })
        .unwrap_err();
    assert!(e.contains("source"), "{e}");
}

#[test]
fn set_shader_source_reconciles_params_and_undo_is_exact() {
    let mut f = Fixture::new();
    add_v1(&mut f);
    let before = f.node();
    f.apply(GraphCommand::SetShaderSource {
        graph: g1(),
        node: NODE.parse().unwrap(),
        source: V2.to_owned(),
        params: None,
    })
    .unwrap();
    let n = f.node();
    assert_eq!(n["ty"], json!(shader_type_ref(V2)));
    let params = n["params"].as_object().unwrap();
    assert_eq!(params["gain"], json!(2.0), "same name, same kind: kept");
    assert!(
        !params.contains_key("mode"),
        "same name, incompatible value: back to the default ({params:?})"
    );
    assert!(!params.contains_key("tint"), "removed: pruned ({params:?})");
    assert!(!params.contains_key("level"), "new: reads its default");
    // Undo restores the exact previous source and params.
    f.undo();
    assert_eq!(f.node(), before);
}

#[test]
fn set_shader_source_with_exact_params() {
    let mut f = Fixture::new();
    add_v1(&mut f);
    f.apply(GraphCommand::SetShaderSource {
        graph: g1(),
        node: NODE.parse().unwrap(),
        source: V2.to_owned(),
        params: Some(
            json!({ "level": 0.5, "mode": 7 })
                .as_object()
                .unwrap()
                .clone(),
        ),
    })
    .unwrap();
    let params = f.node()["params"].as_object().unwrap().clone();
    let mut keys: Vec<&str> = params.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["level", "mode", "source"]);
    // An invalid value for the new declaration rejects the whole edit.
    let before = f.node();
    let e = f
        .apply(GraphCommand::SetShaderSource {
            graph: g1(),
            node: NODE.parse().unwrap(),
            source: V1.to_owned(),
            params: Some(json!({ "mode": "z" }).as_object().unwrap().clone()),
        })
        .unwrap_err();
    assert!(e.contains("mode"), "{e}");
    assert_eq!(f.node(), before);
}

#[test]
fn invalid_source_keeps_the_last_good_one() {
    let mut f = Fixture::new();
    add_v1(&mut f);
    let before = f.node();
    let e = f
        .apply(GraphCommand::SetShaderSource {
            graph: g1(),
            node: NODE.parse().unwrap(),
            source: "fn field(ctx: LuxCtx) -> vec4<f32> { return vec4<f32>(1.0) }".to_owned(),
            params: None,
        })
        .unwrap_err();
    assert!(e.contains("E0701"), "{e}");
    assert_eq!(f.node(), before);
}
