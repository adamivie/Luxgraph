//! Shared harness: the demo stage, a small JSON graph builder, compile + run helpers.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use lux_core::id::{ClipId, GraphId, NodeId, TrackId};
use lux_core::rt::SlotState;
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::model::Graph;
use lux_graph::state::plan_states;
use lux_graph::{FrameCtx, GraphOwner, NodeRegistry, TimeInfo};
use lux_model::load::load_project;
use lux_model::{ParamPath, ParamTable, ParamTableBuilder};
use lux_render::{GraphRuntime, StateStore};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, StageCompiler};
use serde_json::{Value, json};

/// Demo stage (352 pixels over 5 props).
pub(crate) struct Fixture {
    /// Stage document.
    pub(crate) doc: Stage,
    /// Compiled stage.
    pub(crate) stage: Arc<CompiledStage>,
}

pub(crate) fn fixture() -> Fixture {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux");
    let loaded = load_project(&dir).unwrap();
    let doc = loaded.document.stage.clone();
    let stage = StageCompiler::new().compile(&doc);
    Fixture { doc, stage }
}

/// Demo stage with the first matrix enlarged to `strings × nodes` pixels (parallel paths).
pub(crate) fn big_fixture(strings: u32, nodes: u32) -> Fixture {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux");
    let dst = std::env::temp_dir().join(format!(
        "lux-render-big-{}-{strings}x{nodes}",
        std::process::id()
    ));
    copy_dir(&src, &dst);
    let props = dst.join("stage/props.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&props).unwrap()).unwrap();
    v["props"][0]["model"]["layout"] =
        json!({"strings": strings, "nodes_per_string": nodes, "strands_per_string": 1});
    std::fs::write(&props, serde_json::to_string(&v).unwrap()).unwrap();
    let loaded = load_project(&dst).unwrap();
    let _ = std::fs::remove_dir_all(&dst);
    let doc = loaded.document.stage.clone();
    let stage = StageCompiler::new().compile(&doc);
    Fixture { doc, stage }
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

pub(crate) fn nid(n: u128) -> String {
    NodeId::from_u128(n).to_string()
}

/// JSON graph builder.
#[derive(Default)]
pub(crate) struct G {
    nodes: serde_json::Map<String, Value>,
    edges: serde_json::Map<String, Value>,
    next_edge: u128,
    pub(crate) seed: u64,
}

impl G {
    pub(crate) fn node(&mut self, n: u128, ty: &str, params: Value) -> &mut Self {
        let id = nid(n);
        self.nodes.insert(
            id.clone(),
            json!({"id": id, "ty": format!("lux.{ty}@1"), "params": params}),
        );
        self
    }

    /// Edge from output `out` of `a` to `port` of `b` (`port` = `{"In": k}` / `{"Param": k}`).
    pub(crate) fn edge(&mut self, a: u128, out: &str, b: u128, port: Value) -> &mut Self {
        self.next_edge += 1;
        let id = lux_core::id::EdgeId::from_u128(1000 + self.next_edge).to_string();
        self.edges.insert(
            id.clone(),
            json!({"id": id, "from": {"node": nid(a), "port": {"Out": out}},
                   "to": {"node": nid(b), "port": port}}),
        );
        self
    }

    pub(crate) fn input(&mut self, a: u128, out: &str, b: u128, inp: &str) -> &mut Self {
        self.edge(a, out, b, json!({"In": inp}))
    }

    pub(crate) fn param(&mut self, a: u128, out: &str, b: u128, key: &str) -> &mut Self {
        self.edge(a, out, b, json!({"Param": key}))
    }

    /// Adds a graph output node (id 999) fed by output `out` of `a`.
    pub(crate) fn output(&mut self, a: u128, out: &str) -> &mut Self {
        self.node(999, "struct.graph_output", json!({}));
        self.input(a, out, 999, "in")
    }

    pub(crate) fn build(&self) -> Graph {
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(77).to_string(),
            "nodes": self.nodes,
            "edges": self.edges,
            "settings": {"seed": self.seed},
        }))
        .unwrap()
    }
}

pub(crate) fn owner() -> GraphOwner {
    GraphOwner::Clip {
        track: TrackId::from_u128(1),
        clip: ClipId::from_u128(2),
        voice: 0,
    }
}

pub(crate) fn compile_with(
    fx: &Fixture,
    g: &Graph,
    reg: &NodeRegistry,
) -> (CompiledInstance, ParamTable) {
    let cx = CompileCx {
        backend: lux_graph::BackendKind::Cpu,
        registry: reg,
        stage: &fx.stage,
        doc_stage: &fx.doc,
        render_hz: 60.0,
        fusion: lux_graph::fusion::FusionMode::On,
    };
    let mut b = ParamTableBuilder::new();
    let prefix = ParamPath::new("/tracks/t1/clips/c1/graph").unwrap();
    let ci = GraphCompiler.compile(g, owner(), &prefix, &mut b, &cx);
    (ci, b.build())
}

/// A compiled, runnable instance.
pub(crate) struct Run {
    pub(crate) rt: GraphRuntime,
    pub(crate) store: StateStore,
    pub(crate) slots: Box<[SlotState]>,
    pub(crate) table: ParamTable,
    pub(crate) time: TimeInfo,
    pub(crate) pool: rayon::ThreadPool,
}

pub(crate) fn run_with(fx: &Fixture, g: &Graph, reg: &NodeRegistry) -> Run {
    let (ci, table) = compile_with(fx, g, reg);
    let errors: Vec<_> = ci
        .program
        .diagnostics
        .iter()
        .filter(|d| d.severity == lux_core::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
    instantiate(fx, ci, table)
}

/// Runs a compiled instance even if it carries error diagnostics (disabled nodes render black).
pub(crate) fn instantiate(fx: &Fixture, ci: CompiledInstance, table: ParamTable) -> Run {
    let entries: Vec<_> = ci.program.state_entries().collect();
    let planned = plan_states(&[], &entries);
    let mut store = StateStore::new();
    store.install(&planned.plan, planned.new_states);
    let pixels = fx.stage.table().len as usize;
    let rt = GraphRuntime::new(Arc::new(ci.program), ci.impls, pixels, 0);
    Run {
        rt,
        store,
        slots: table.initial_slots(),
        table,
        time: TimeInfo {
            dt: 1.0 / 60.0,
            raw_dt: 1.0 / 60.0,
            bpm: 120.0,
            ..TimeInfo::default()
        },
        pool: {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap();
            lux_render::pool::warm_pool(&pool);
            pool
        },
    }
}

pub(crate) fn run(fx: &Fixture, g: &Graph) -> Run {
    run_with(fx, g, &NodeRegistry::builtin())
}

impl Run {
    /// Evaluates one frame and returns the output pixels `(r, g, b, w, a)`.
    pub(crate) fn frame(&mut self, fx: &Fixture) -> Vec<[f32; 5]> {
        let ctx = FrameCtx {
            time: self.time,
            stage: &fx.stage.rt,
            slots: &self.slots,
        };
        let out = self.rt.eval(&ctx, &mut self.store, &self.pool);
        let n = fx.stage.table().len as usize;
        match out {
            Some(f) => (0..n)
                .map(|i| [f.r[i], f.g[i], f.b[i], f.w[i], f.a[i]])
                .collect(),
            None => vec![[0.0; 5]; n],
        }
        .into_iter()
        .collect()
    }

    /// Sets the live (smoothed) value of node `n`'s param `key`.
    pub(crate) fn set(&mut self, n: u128, key: &str, v: [f32; 4]) {
        let path = ParamPath::new(&format!(
            "/tracks/t1/clips/c1/graph/nodes/{}/params/{key}",
            nid(n)
        ))
        .unwrap();
        let id = self.table.slot(&path).expect("live param");
        self.slots[id.index()].smoothed = v;
    }

    pub(crate) fn advance(&mut self, dt: f32) {
        self.time.dt = dt;
        self.time.raw_dt = dt;
        self.time.frame += 1;
        self.time.clip_t += f64::from(dt);
        self.time.show_t += f64::from(dt);
    }
}

pub(crate) fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1.0e-4
}
