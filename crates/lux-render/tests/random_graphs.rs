//! Property test: random well-formed DAGs over the built-in catalogue compile and evaluate
//! without panics or faults, and every output pixel is finite and within the frame range.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, fixture};
use lux_graph::NodeRegistry;
use lux_graph::model::{PortType, PortTypeSpec};
use lux_graph::params::FRAME_MAX;
use proptest::prelude::*;
use serde_json::{Value, json};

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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn random_dags_eval_cleanly(s in spec()) {
        let fx = fixture();
        let reg = NodeRegistry::builtin();
        let mut descs: Vec<_> = reg
            .descriptors()
            .filter(|d| !d.ty.starts_with("lux.struct.graph"))
            .collect();
        descs.sort_by_key(|d| d.ty);
        let mut g = G::default();
        // (node, port, is_selection, is_pixel)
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
            g.node(id, d.ty.trim_start_matches("lux.").trim_end_matches("@1"), Value::Object(p));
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
        let graph = g.build();
        // Programs with error diagnostics still run (disabled nodes render black).
        let (ci, table) = common::compile_with(&fx, &graph, &reg);
        let mut r = common::instantiate(&fx, ci, table);
        for _ in 0..3 {
            r.advance(1.0 / 60.0);
            for p in r.frame(&fx) {
                for (c, &x) in p.iter().enumerate() {
                    let max = if c == 4 { 1.0 } else { FRAME_MAX };
                    prop_assert!(x.is_finite() && (0.0..=max).contains(&x), "{p:?}");
                }
            }
        }
        prop_assert_eq!(r.rt.faulted_count(), 0);
    }
}
