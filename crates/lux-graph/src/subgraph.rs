//! Subgraph expansion and exposed params (02 §6.1 phases 2–3, §9). Subgraph nodes are inlined
//! with derived node ids (`hash(parent, child)`), so state keys of inner nodes survive edits of
//! the outer graph; exposed params become params of the outer node.
//!
//! **Model.** A subgraph node has type [`SUBGRAPH`] and a text param `graph` naming the inner
//! graph (resolved by the caller, usually against `Document::graphs`). Its ports are the inner
//! graph's interface: an edge into the host's input `k` feeds every consumer of the inner
//! `struct.graph_input` whose `key` is `k`; an edge out of the host's output `k` is driven by
//! whatever feeds the inner `struct.graph_output` with `key` `k`. Every other host param whose
//! key has the form `{child}__{param}` (child = inner node id in simple form) overrides that
//! inner node's param: these are the subgraph's *exposed params*, and keep their host-node
//! param path so automation and modulation bindings survive a re-expansion (deviation V11).

use std::collections::BTreeMap;

use lux_core::Diagnostic;
use lux_core::id::{EdgeId, NodeId};
use lux_model::doc::graph::{Edge, Graph, NodeInstance, ParamKey, ParamValue, PortKey, PortRef};

use crate::nodes::structure::{GRAPH_INPUT, GRAPH_OUTPUT};

/// Type ref of the subgraph node.
pub const SUBGRAPH: &str = "lux.struct.subgraph@1";
/// Maximum nesting depth (`E0205` beyond).
pub const MAX_DEPTH: usize = 8;
/// Separator between the inner node id and the inner param key in exposed-param keys.
pub const EXPOSED_SEP: &str = "__";

const fn mix64(a: u64, b: u64) -> u64 {
    let mut z = a ^ b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// 128-bit derived id of `(a, b)` (two independent 64-bit SplitMix lanes).
#[must_use]
pub(crate) fn derive_u128(a: u128, b: u128) -> u128 {
    let (a0, a1) = (a as u64, (a >> 64) as u64);
    let (b0, b1) = (b as u64, (b >> 64) as u64);
    let lo = mix64(mix64(mix64(a0, a1), b0), b1);
    let hi = mix64(mix64(mix64(b1 ^ 0x5bd1_e995, a0), b0), a1 ^ 0x2545_f491);
    (u128::from(hi) << 64) | u128::from(lo)
}

/// Derived id of `child` inside subgraph node `parent` (stable, collision-free in practice).
#[must_use]
pub fn derived_node_id(parent: NodeId, child: NodeId) -> NodeId {
    NodeId::from_u128(derive_u128(parent.to_u128(), child.to_u128()))
}

fn derived_edge_id(parent: NodeId, edge: u128) -> EdgeId {
    EdgeId::from_u128(derive_u128(parent.to_u128() ^ 0xe4e4, edge))
}

fn text_param<'a>(n: &'a NodeInstance, key: &str) -> Option<&'a str> {
    n.params
        .get(&ParamKey(key.into()))
        .and_then(|v| v.0.as_str())
}

/// Interface key of a graph input/output node (`in` / `out` by default).
fn iface_key(n: &NodeInstance, default: &str) -> String {
    text_param(n, "key").unwrap_or(default).to_owned()
}

/// Flatten all subgraph nodes of `graph` (recursively, depth ≤ [`MAX_DEPTH`], `E0205`
/// beyond; `E0206` for an unresolvable or recursive subgraph). `resolve` maps the host's
/// `graph` param to the inner graph. A graph without subgraph nodes is returned unchanged.
///
/// # Errors
/// Diagnostics for missing/recursive/too-deep subgraphs.
pub fn expand_subgraphs(
    graph: &Graph,
    resolve: &dyn Fn(&str) -> Option<Graph>,
) -> Result<Graph, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut stack = vec![graph.id.to_string()];
    let g = expand_rec(graph, resolve, &mut stack, &mut diags);
    if diags.is_empty() { Ok(g) } else { Err(diags) }
}

fn expand_rec(
    graph: &Graph,
    resolve: &dyn Fn(&str) -> Option<Graph>,
    stack: &mut Vec<String>,
    diags: &mut Vec<Diagnostic>,
) -> Graph {
    if !graph.nodes.values().any(|n| n.ty.0 == SUBGRAPH) {
        return graph.clone();
    }
    let mut out = graph.clone();
    let hosts: Vec<NodeId> = graph
        .nodes
        .values()
        .filter(|n| n.ty.0 == SUBGRAPH)
        .map(|n| n.id)
        .collect();
    for host_id in hosts {
        let Some(host) = graph.nodes.get(&host_id) else {
            continue;
        };
        let target = format!("/graphs/{}/nodes/{host_id}", graph.id);
        let Some(name) = text_param(host, "graph") else {
            diags.push(
                Diagnostic::error("E0206", "subgraph node has no `graph` param")
                    .with_target(target),
            );
            continue;
        };
        if stack.len() > MAX_DEPTH {
            diags.push(
                Diagnostic::error(
                    "E0205",
                    format!("subgraphs nest deeper than {MAX_DEPTH} levels"),
                )
                .with_target(target),
            );
            continue;
        }
        if stack.iter().any(|s| s == name) {
            diags.push(
                Diagnostic::error("E0206", format!("subgraph {name} includes itself"))
                    .with_target(target),
            );
            continue;
        }
        let Some(inner) = resolve(name) else {
            diags.push(
                Diagnostic::error("E0206", format!("subgraph {name} not found"))
                    .with_target(target),
            );
            continue;
        };
        stack.push(name.to_owned());
        let inner = expand_rec(&inner, resolve, stack, diags);
        stack.pop();
        inline_one(&mut out, host, &inner);
    }
    out
}

/// Replaces `host` in `out` by the nodes of `inner`.
fn inline_one(out: &mut Graph, host: &NodeInstance, inner: &Graph) {
    let hid = host.id;
    out.nodes.shift_remove(&hid);
    // Exposed params: `{child}__{param}` on the host.
    let mut overrides: BTreeMap<NodeId, Vec<(ParamKey, ParamValue)>> = BTreeMap::new();
    for (k, v) in &host.params {
        if let Some((child, p)) = k.0.split_once(EXPOSED_SEP)
            && let Ok(child) = child.parse::<NodeId>()
        {
            overrides
                .entry(child)
                .or_default()
                .push((ParamKey(p.into()), v.clone()));
        }
    }
    let mut inputs: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
    let mut outputs: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
    for n in inner.nodes.values() {
        if n.ty.0 == GRAPH_INPUT {
            inputs.entry(iface_key(n, "in")).or_default().push(n.id);
            continue;
        }
        if n.ty.0 == GRAPH_OUTPUT {
            outputs.entry(iface_key(n, "out")).or_default().push(n.id);
            continue;
        }
        let mut c = n.clone();
        c.id = derived_node_id(hid, n.id);
        if host.bypass {
            c.bypass = true;
        }
        for (k, v) in overrides.get(&n.id).into_iter().flatten() {
            c.params.insert(k.clone(), v.clone());
        }
        out.nodes.insert(c.id, c);
    }
    let in_node = |id: NodeId| inputs.values().any(|v| v.contains(&id));
    let out_node = |id: NodeId| outputs.values().any(|v| v.contains(&id));
    // Inner edges between ordinary nodes.
    for e in inner.edges.values() {
        if in_node(e.from.node) || out_node(e.to.node) {
            continue;
        }
        let ne = Edge {
            id: derived_edge_id(hid, e.id.to_u128()),
            from: PortRef {
                node: derived_node_id(hid, e.from.node),
                port: e.from.port.clone(),
            },
            to: PortRef {
                node: derived_node_id(hid, e.to.node),
                port: e.to.port.clone(),
            },
        };
        out.edges.insert(ne.id, ne);
    }
    // Outer edges touching the host.
    let outer: Vec<Edge> = out
        .edges
        .values()
        .filter(|e| e.from.node == hid || e.to.node == hid)
        .cloned()
        .collect();
    for e in &outer {
        out.edges.shift_remove(&e.id);
    }
    let mut k = 0u128;
    let mut add = |out: &mut Graph, from: PortRef, to: PortRef, base: EdgeId| {
        k += 1;
        let id = EdgeId::from_u128(derive_u128(base.to_u128(), k));
        out.edges.insert(id, Edge { id, from, to });
    };
    for e in &outer {
        if e.to.node == hid {
            // Into the host input `key`: fan out to the inner consumers of that input.
            let key = match &e.to.port {
                PortKey::In(k) => k.to_string(),
                _ => continue,
            };
            for ie in inner.edges.values() {
                if inputs.get(&key).is_some_and(|v| v.contains(&ie.from.node)) {
                    if out_node(ie.to.node) {
                        continue;
                    }
                    let to = PortRef {
                        node: derived_node_id(hid, ie.to.node),
                        port: ie.to.port.clone(),
                    };
                    add(out, e.from.clone(), to, e.id);
                }
            }
        }
        if e.from.node == hid {
            let key = match &e.from.port {
                PortKey::Out(k) => k.to_string(),
                _ => continue,
            };
            for ie in inner.edges.values() {
                if outputs.get(&key).is_some_and(|v| v.contains(&ie.to.node)) {
                    let from = if in_node(ie.from.node) {
                        // Pass-through: the subgraph's input drives its output directly.
                        let Some(src) = outer.iter().find(|x| {
                            x.to.node == hid
                                && inputs.iter().any(|(ik, v)| {
                                    v.contains(&ie.from.node)
                                        && matches!(&x.to.port, PortKey::In(k) if k.as_str() == ik)
                                })
                        }) else {
                            continue;
                        };
                        src.from.clone()
                    } else {
                        PortRef {
                            node: derived_node_id(hid, ie.from.node),
                            port: ie.from.port.clone(),
                        }
                    };
                    let to = if e.to.node == hid {
                        continue;
                    } else {
                        e.to.clone()
                    };
                    add(out, from, to, e.id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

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
