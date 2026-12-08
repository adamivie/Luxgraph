//! Property test (M1d §9): a random DAG over the built-in catalogue renders the same with
//! fusion on and off on the CPU reference backend (|Δ| ≤ 1e-6 per channel), and fusion never
//! emits more kernels than the unfused program.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{Fixture, G, fixture};
use lux_graph::NodeRegistry;
use lux_graph::compile::{CompileCx, CompiledInstance, GraphCompiler};
use lux_graph::fusion::FusionMode;
use lux_graph::model::{Graph, PortType, PortTypeSpec};
use lux_graph::program::Step;
use lux_model::{ParamPath, ParamTable, ParamTableBuilder};
use proptest::prelude::*;
use serde_json::{Value, json};

fn compile_mode(
    fx: &Fixture,
    g: &Graph,
    reg: &NodeRegistry,
    fusion: FusionMode,
) -> (CompiledInstance, ParamTable) {
    let cx = CompileCx {
        backend: lux_graph::BackendKind::Cpu,
        registry: reg,
        stage: &fx.stage,
        doc_stage: &fx.doc,
        render_hz: 60.0,
        fusion,
    };
    let mut b = ParamTableBuilder::new();
    let prefix = ParamPath::new("/tracks/t1/clips/c1/graph").unwrap();
    let ci = GraphCompiler.compile(g, common::owner(), &prefix, &mut b, &cx);
    (ci, b.build())
}

fn render(
    fx: &Fixture,
    g: &Graph,
    reg: &NodeRegistry,
    mode: FusionMode,
) -> (Vec<Vec<[f32; 5]>>, usize) {
    let (ci, table) = compile_mode(fx, g, reg, mode);
    let kernels = ci.program.kernels.len();
    let mut r = common::instantiate(fx, ci, table);
    let frames = (0..3)
        .map(|_| {
            r.advance(1.0 / 60.0);
            r.frame(fx)
        })
        .collect();
    assert_eq!(r.rt.faulted_count(), 0);
    (frames, kernels)
}

#[derive(Debug, Clone)]
struct Spec {
    nodes: Vec<(usize, Vec<(usize, f64)>, Vec<usize>)>,
    out: usize,
}

fn spec() -> impl Strategy<Value = Spec> {
    (
        prop::collection::vec(
            (
                0..64usize,
                prop::collection::vec((0..32usize, -10.0f64..100.0), 0..4),
                prop::collection::vec(0..64usize, 0..4),
            ),
            1..10,
        ),
        0..64usize,
    )
        .prop_map(|(nodes, out)| Spec { nodes, out })
}

fn build(s: &Spec, reg: &NodeRegistry) -> Graph {
    let mut descs: Vec<_> = reg
        .descriptors()
        .filter(|d| !d.ty.starts_with("lux.struct.graph"))
        .collect();
    descs.sort_by_key(|d| d.ty);
    let mut g = G::default();
    let mut outs: Vec<(u128, &str, bool, bool)> = Vec::new();
    let kind = |t: &PortTypeSpec| match t {
        PortTypeSpec::Exact(PortType::Selection) => (true, false),
        PortTypeSpec::Exact(PortType::Scalar | PortType::Color) => (false, false),
        _ => (false, true),
    };
    for (i, (t, params, ins)) in s.nodes.iter().enumerate() {
        let d = descs[t % descs.len()];
        let id = i as u128 + 1;
        let mut p = serde_json::Map::new();
        for (k, v) in params {
            if !d.params.is_empty() {
                let pd = &d.params[k % d.params.len()];
                p.insert(pd.key.to_owned(), json!(v));
            }
        }
        g.node(
            id,
            d.ty.trim_start_matches("lux.").trim_end_matches("@1"),
            Value::Object(p),
        );
        for (k, port) in d.inputs.iter().enumerate() {
            let want_sel = kind(&port.ty).0;
            let cands: Vec<_> = outs.iter().filter(|o| o.2 == want_sel).collect();
            if cands.is_empty() {
                continue;
            }
            let (src, key, _, _) = *cands[ins.get(k).copied().unwrap_or(k) % cands.len()];
            g.input(src, key, id, port.key);
        }
        for o in d.outputs.iter() {
            let (sel, pix) = kind(&o.ty);
            outs.push((id, o.key, sel, pix));
        }
    }
    let pix: Vec<_> = outs.iter().filter(|o| o.3).collect();
    if !pix.is_empty() {
        let (src, key, _, _) = *pix[s.out % pix.len()];
        g.output(src, key);
    }
    g.build()
}

#[test]
fn chain_fuses_and_matches() {
    let fx = fixture();
    let reg = NodeRegistry::builtin();
    let mut g = G::default();
    g.node(1, "gen.rainbow", json!({}))
        .node(2, "fx.brightness", json!({"amount": 0.7}))
        .input(1, "out", 2, "in")
        .output(2, "out");
    let graph = g.build();
    let (ci, _) = compile_mode(&fx, &graph, &reg, FusionMode::On);
    assert!(
        ci.program
            .steps
            .iter()
            .any(|s| matches!(s, Step::FusedKernel { .. }))
    );
    let (on, k_on) = render(&fx, &graph, &reg, FusionMode::On);
    let (off, k_off) = render(&fx, &graph, &reg, FusionMode::Off);
    assert!(k_on < k_off);
    assert_eq!(on, off);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn fused_equals_unfused(s in spec()) {
        let fx = fixture();
        let reg = NodeRegistry::builtin();
        let graph = build(&s, &reg);
        let (on, k_on) = render(&fx, &graph, &reg, FusionMode::On);
        let (off, k_off) = render(&fx, &graph, &reg, FusionMode::Off);
        prop_assert!(k_on <= k_off);
        for (fa, fb) in on.iter().zip(&off) {
            for (pa, pb) in fa.iter().zip(fb) {
                for c in 0..5 {
                    let d = (pa[c] - pb[c]).abs();
                    prop_assert!(d <= 1.0e-6 * (1.0 + pb[c].abs()), "{pa:?} vs {pb:?}");
                }
            }
        }
    }
}
