//! Subgraph inline == flat (M1d §9): a graph using a subgraph node renders exactly like the
//! hand-flattened graph, and inner node ids are stable across re-expansion.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, fixture};
use lux_core::id::NodeId;
use lux_graph::subgraph::{derived_node_id, expand_subgraphs};
use proptest::prelude::*;
use serde_json::json;

fn inner(amount: f64) -> lux_graph::model::Graph {
    let mut g = G::default();
    g.node(1, "struct.graph_input", json!({"key": "in"}))
        .node(2, "fx.brightness", json!({"amount": amount}))
        .input(1, "out", 2, "in")
        .output(2, "out");
    g.build()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn subgraph_inline_equals_flat(amount in 0.0f64..2.0, exposed in prop::option::of(0.0f64..2.0)) {
        let fx = fixture();
        let mut host = json!({"graph": "inner"});
        if let Some(e) = exposed {
            host[format!("{}__amount", NodeId::from_u128(2))] = json!(e);
        }
        let mut outer = G::default();
        outer
            .node(10, "gen.rainbow", json!({}))
            .node(11, "struct.subgraph", host)
            .input(10, "out", 11, "in")
            .output(11, "out");
        let inner_g = inner(amount);
        let expanded = expand_subgraphs(&outer.build(), &|n| (n == "inner").then(|| inner_g.clone())).unwrap();
        let mut flat = G::default();
        flat.node(10, "gen.rainbow", json!({}))
            .node(20, "fx.brightness", json!({"amount": exposed.unwrap_or(amount)}))
            .input(10, "out", 20, "in")
            .output(20, "out");
        let mut a = common::run(&fx, &expanded);
        let mut b = common::run(&fx, &flat.build());
        for _ in 0..2 {
            a.advance(1.0 / 60.0);
            b.advance(1.0 / 60.0);
            prop_assert_eq!(a.frame(&fx), b.frame(&fx));
        }
        let id = derived_node_id(NodeId::from_u128(11), NodeId::from_u128(2));
        prop_assert!(expanded.nodes.contains_key(&id));
    }
}
