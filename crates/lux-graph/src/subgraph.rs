//! Subgraph expansion and exposed params (02 §4.3, §6.1 phases 1–2). The transformation is a
//! pure document operation and lives in [`lux_model::doc::subgraph`] (the subgraph commands
//! use it too); this module re-exports it for the compiler. See that module for the model:
//! Inline / Linked content, interface ports, exposed params and their maps, derived ids.

pub(crate) use lux_model::doc::graph::derive_u128;
pub use lux_model::doc::graph::derived_node_id;
pub use lux_model::doc::subgraph::{
    EXPOSED_SEP, Expansion, MAX_DEPTH, SUBGRAPH, expand, expand_subgraphs, inline_subgraph,
    runtime_edge_id, runtime_node_id, valid_exposed_key,
};

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use proptest::prelude::*;
    use serde_json::json;

    use lux_core::id::{EdgeId, NodeId};
    use lux_model::doc::graph::{Graph, ParamKey};

    use super::*;
    use crate::nodes::structure::{GRAPH_INPUT, GRAPH_OUTPUT};

    fn nid(n: u128) -> String {
        NodeId::from_u128(n).to_string()
    }

    fn graph(
        id: u128,
        nodes: &[(u128, &str, serde_json::Value)],
        edges: &[(u128, &str, u128, &str)],
    ) -> Graph {
        let mut nm = serde_json::Map::new();
        for (n, ty, p) in nodes {
            nm.insert(nid(*n), json!({"id": nid(*n), "ty": ty, "params": p}));
        }
        let mut em = serde_json::Map::new();
        for (k, (a, ap, b, bp)) in edges.iter().enumerate() {
            let eid = EdgeId::from_u128(9000 + k as u128).to_string();
            em.insert(
                eid.clone(),
                json!({"id": eid, "from": {"node": nid(*a), "port": {"Out": ap}},
                       "to": {"node": nid(*b), "port": {"In": bp}}}),
            );
        }
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(id).to_string(),
            "nodes": nm, "edges": em,
        }))
        .unwrap()
    }

    fn inner() -> Graph {
        graph(
            50,
            &[
                (1, GRAPH_INPUT, json!({"key": "in"})),
                (2, "lux.fx.brightness@1", json!({"amount": 0.5})),
                (3, GRAPH_OUTPUT, json!({"key": "out"})),
            ],
            &[(1, "out", 2, "in"), (2, "out", 3, "in")],
        )
    }

    fn outer(amount: Option<f64>) -> Graph {
        let mut p = json!({"graph": "inner"});
        if let Some(a) = amount {
            p[format!("{}__amount", nid(2))] = json!(a);
        }
        graph(
            60,
            &[
                (10, "lux.gen.solid@1", json!({})),
                (11, SUBGRAPH, p),
                (12, GRAPH_OUTPUT, json!({})),
            ],
            &[(10, "out", 11, "in"), (11, "out", 12, "in")],
        )
    }

    fn resolve(name: &str) -> Option<Graph> {
        (name == "inner").then(inner)
    }

    #[test]
    fn inline_equals_flat() {
        let g = expand_subgraphs(&outer(Some(0.25)), &resolve).unwrap();
        let host = NodeId::from_u128(11);
        let b = derived_node_id(host, NodeId::from_u128(2));
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.nodes[&b].ty.0, "lux.fx.brightness@1");
        assert_eq!(
            g.nodes[&b].params[&ParamKey("amount".into())].0,
            json!(0.25)
        );
        // solid → brightness → output.
        let has =
            |a: NodeId, c: NodeId| g.edges.values().any(|e| e.from.node == a && e.to.node == c);
        assert!(has(NodeId::from_u128(10), b));
        assert!(has(b, NodeId::from_u128(12)));
        assert_eq!(g.edges.len(), 2);
    }

    #[test]
    fn ids_are_stable_and_distinct() {
        let a = expand_subgraphs(&outer(None), &resolve).unwrap();
        let b = expand_subgraphs(&outer(Some(0.9)), &resolve).unwrap();
        let ka: Vec<_> = a.nodes.keys().copied().collect();
        let kb: Vec<_> = b.nodes.keys().copied().collect();
        assert_eq!(ka, kb);
        let p = NodeId::from_u128(1);
        assert_ne!(
            derived_node_id(p, NodeId::from_u128(2)),
            derived_node_id(p, NodeId::from_u128(3))
        );
        assert_ne!(
            derived_node_id(p, NodeId::from_u128(2)),
            derived_node_id(NodeId::from_u128(2), p)
        );
    }

    #[test]
    fn missing_and_recursive() {
        let e = expand_subgraphs(&outer(None), &|_| None).unwrap_err();
        assert_eq!(e[0].code, "E0206");
        let rec = graph(70, &[(1, SUBGRAPH, json!({"graph": "self"}))], &[]);
        let r2 = rec.clone();
        let e = expand_subgraphs(&rec, &move |_| Some(r2.clone())).unwrap_err();
        assert!(e.iter().any(|d| d.code == "E0206" || d.code == "E0205"));
    }

    #[test]
    fn too_deep() {
        // Chain level0 → level1 → … each a distinct name.
        let lvl = |i: u32| {
            graph(
                100 + u128::from(i),
                &[(1, SUBGRAPH, json!({"graph": format!("g{}", i + 1)}))],
                &[],
            )
        };
        let e =
            expand_subgraphs(&lvl(0), &|n: &str| n[1..].parse::<u32>().ok().map(lvl)).unwrap_err();
        assert!(e.iter().any(|d| d.code == "E0205"));
    }

    #[test]
    fn structure_type_refs_match_the_model() {
        assert_eq!(GRAPH_INPUT, lux_model::doc::subgraph::GRAPH_INPUT);
        assert_eq!(GRAPH_OUTPUT, lux_model::doc::subgraph::GRAPH_OUTPUT);
    }

    /// `inner()` with an exposed `level` param driving the brightness through a curve.
    fn inner_exposed() -> Graph {
        let mut g = inner();
        g.exposed = serde_json::from_value(json!({
            "level": {"key": "level", "label": "Level",
                      "targets": [{"node": nid(2), "param": "amount",
                                   "map": {"Linear": {"lo": 0.0, "hi": 2.0}}}]},
            "raw": {"key": "raw", "targets": [{"node": nid(2), "param": "amount"}],
                    "default": 0.75}
        }))
        .unwrap();
        g
    }

    fn host_graph(sub: serde_json::Value, params: serde_json::Value) -> Graph {
        let mut g = outer(None);
        let host = NodeId::from_u128(11);
        let n = g.nodes.get_mut(&host).unwrap();
        n.params = serde_json::from_value(params).unwrap();
        n.subgraph = serde_json::from_value(sub).unwrap();
        g
    }

    #[test]
    fn inline_content_and_exposed_curves() {
        let host = NodeId::from_u128(11);
        let b = derived_node_id(host, NodeId::from_u128(2));
        let amount = |g: &Graph| g.nodes[&b].params[&ParamKey("amount".into())].0.clone();
        // Inline content needs no resolver; the `default` of `raw` applies (declared last).
        let inline = json!({"Inline": serde_json::to_value(inner_exposed()).unwrap()});
        let e = expand(&host_graph(inline.clone(), json!({})), &|_| None);
        assert!(e.diagnostics.is_empty(), "{:?}", e.diagnostics);
        assert_eq!(amount(&e.graph), json!(0.75));
        // A stored knob value maps through the curve (and `raw` keeps its default after it).
        let e = expand(
            &host_graph(inline, json!({"level": 0.25, "raw": 0.5})),
            &|_| None,
        );
        assert_eq!(amount(&e.graph), json!(0.5));
        let mut g = inner_exposed();
        g.exposed.shift_remove("raw");
        let inline = json!({"Inline": serde_json::to_value(&g).unwrap()});
        let e = expand(&host_graph(inline, json!({"level": 0.25})), &|_| None);
        assert_eq!(amount(&e.graph), json!(0.5));
    }

    #[test]
    fn runtime_ids_follow_nested_inline_hosts() {
        // `outer ⊃ host 11 ⊃ (inner ∪ host 12 ⊃ inner)`: an inner node two levels down expands
        // to `runtime_node_id([11, 12], node)`.
        let mut mid = inner();
        mid.id = lux_core::id::GraphId::from_u128(0x77);
        let deep = json!({"Inline": serde_json::to_value(inner()).unwrap()});
        let h12 = NodeId::from_u128(12);
        mid.nodes.insert(
            h12,
            serde_json::from_value(json!({
                "id": nid(12), "ty": SUBGRAPH, "subgraph": deep
            }))
            .unwrap(),
        );
        let g = host_graph(
            json!({"Inline": serde_json::to_value(&mid).unwrap()}),
            json!({}),
        );
        let e = expand(&g, &|_| None);
        assert!(
            !lux_core::diag::has_errors(&e.diagnostics),
            "{:?}",
            e.diagnostics
        );
        let h11 = NodeId::from_u128(11);
        let two = NodeId::from_u128(2);
        assert!(e.graph.nodes.contains_key(&runtime_node_id(&[h11], two)));
        assert!(
            e.graph
                .nodes
                .contains_key(&runtime_node_id(&[h11, h12], two))
        );
        assert_eq!(runtime_node_id(&[], two), two);
        // Edges between ordinary inner nodes derive the same way (interface edges are rewired).
        let e1 = EdgeId::from_u128(0xabc);
        assert_eq!(
            runtime_edge_id(&[h11, h12], e1),
            lux_model::doc::graph::derived_edge_id(
                h11,
                lux_model::doc::graph::derived_edge_id(h12, e1)
            )
        );
    }

    #[test]
    fn linked_content_freezes_unexposed_params() {
        let lib = inner_exposed();
        let lib_id = lib.id;
        let resolve = move |n: &str| (n == lib_id.to_string()).then(|| lib.clone());
        let linked = json!({"Linked": {"library": lib_id.to_string()}});
        let override_key = format!("{}__amount", nid(2));
        let g = host_graph(linked, json!({"raw": 0.1, override_key: 0.9}));
        let e = expand(&g, &resolve);
        let b = derived_node_id(NodeId::from_u128(11), NodeId::from_u128(2));
        assert_eq!(
            e.graph.nodes[&b].params[&ParamKey("amount".into())].0,
            json!(0.1)
        );
        assert!(e.diagnostics.iter().any(|d| d.code == "W0208"));
        assert!(!lux_core::diag::has_errors(&e.diagnostics));
    }

    #[test]
    fn one_level_inline_keeps_runtime_ids() {
        let inline = json!({"Inline": serde_json::to_value(inner_exposed()).unwrap()});
        let g = host_graph(inline, json!({"level": 1.0}));
        let full = expand(&g, &|_| None).graph;
        let (one, diags) = inline_subgraph(&g, NodeId::from_u128(11), &|_| None).unwrap();
        assert!(diags.is_empty());
        let mut a: Vec<_> = full.nodes.keys().collect();
        let mut b: Vec<_> = one.nodes.keys().collect();
        a.sort();
        b.sort();
        assert_eq!(a, b);
        assert_eq!(full.edges.len(), one.edges.len());
        assert!(inline_subgraph(&g, NodeId::from_u128(10), &|_| None).is_err());
    }

    #[test]
    fn a_broken_host_does_not_block_its_siblings() {
        let mut g = outer(None);
        let inline = json!({"Inline": serde_json::to_value(inner()).unwrap()});
        g.nodes.get_mut(&NodeId::from_u128(11)).unwrap().subgraph =
            serde_json::from_value(inline).unwrap();
        g.nodes.insert(
            NodeId::from_u128(13),
            serde_json::from_value(
                json!({"id": nid(13), "ty": SUBGRAPH, "params": {"graph": "nope"}}),
            )
            .unwrap(),
        );
        let e = expand(&g, &|_| None);
        assert!(e.diagnostics.iter().any(|d| d.code == "E0206"));
        assert!(e.graph.nodes.contains_key(&NodeId::from_u128(13)));
        assert!(!e.graph.nodes.contains_key(&NodeId::from_u128(11)));
    }

    proptest! {
        #[test]
        fn derived_ids_injective_on_samples(a in any::<u128>(), b in any::<u128>(), c in any::<u128>()) {
            prop_assume!(b != c);
            let p = NodeId::from_u128(a);
            prop_assert_ne!(derived_node_id(p, NodeId::from_u128(b)), derived_node_id(p, NodeId::from_u128(c)));
            prop_assert_eq!(derived_node_id(p, NodeId::from_u128(b)), derived_node_id(p, NodeId::from_u128(b)));
        }
    }
}
