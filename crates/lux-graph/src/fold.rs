//! Constant folding (02 §6.6) at the graph level, run before analysis:
//!
//! * **Bypass** — a bypassed node is replaced by a wire from the source of its first input to
//!   every consumer of its first output when both ports have the same declared type (the
//!   usual effect pass-through); otherwise its consumers see an unconnected port (black /
//!   zero).
//! * **Dead nodes** — nodes from which no graph output (or feedback node) is reachable are
//!   removed with their edges.
//! * **Report** — compile-rate selections (evaluated to index lists by the compiler) and
//!   baked LUT params are counted for `graph.explain`.
//!
//! Per-pixel arithmetic folding happens on the IR inside fusion (hash-consing CSE + fold of
//! constant operands), not here.

use std::collections::{BTreeSet, HashMap};

use lux_core::id::NodeId;
use lux_model::doc::graph::{Edge, Graph, PortKey, PortRef, PortType, PortTypeSpec};

use crate::feedback::{FEEDBACK, FEEDBACK_WRITE};
use crate::nodes::structure::GRAPH_OUTPUT;
use crate::registry::{NodeRegistry, ParamKind};

/// What was folded (for `graph.explain` and tests).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldReport {
    /// Nodes removed (bypassed or dead).
    pub folded_nodes: u32,
    /// LUTs baked.
    pub luts: u32,
    /// Selections evaluated to index lists.
    pub selections: u32,
}

/// Fold bypassed and dead nodes of `graph` in place; returns what changed.
pub fn fold_constants(graph: &mut Graph, registry: &NodeRegistry) -> FoldReport {
    let mut report = FoldReport::default();
    report.folded_nodes += fold_bypass(graph, registry);
    report.folded_nodes += remove_dead(graph);
    for n in graph.nodes.values() {
        let Some(ty) = registry.get(&n.ty) else {
            continue;
        };
        let d = ty.descriptor();
        if !d.outputs.is_empty()
            && d.outputs
                .iter()
                .all(|p| p.ty == PortTypeSpec::Exact(PortType::Selection))
        {
            report.selections += 1;
        }
        report.luts += d
            .params
            .iter()
            .filter(|p| matches!(p.kind, ParamKind::Vec { .. }) && !p.modulatable)
            .count() as u32;
    }
    report
}

/// Rewires around bypassed nodes; returns how many were removed.
pub fn fold_bypass(graph: &mut Graph, registry: &NodeRegistry) -> u32 {
    let bypassed: Vec<NodeId> = graph
        .nodes
        .values()
        .filter(|n| n.bypass && n.ty.0 != GRAPH_OUTPUT)
        .map(|n| n.id)
        .collect();
    let mut removed = 0;
    for id in bypassed {
        let Some(inst) = graph.nodes.get(&id) else {
            continue;
        };
        let desc = registry.get(&inst.ty).map(|t| t.descriptor());
        let pass = desc.and_then(|d| {
            let i = d.inputs.first()?;
            let o = d.outputs.first()?;
            (i.ty == o.ty).then_some((i.key, o.key))
        });
        let source: Option<PortRef> = pass.and_then(|(ik, _)| {
            graph
                .edges
                .values()
                .find(|e| {
                    e.to.node == id && matches!(&e.to.port, PortKey::In(k) if k.as_str() == ik)
                })
                .map(|e| e.from.clone())
        });
        let out_key = pass.map(|(_, ok)| ok);
        let edges: Vec<Edge> = graph
            .edges
            .values()
            .filter(|e| e.from.node == id || e.to.node == id)
            .cloned()
            .collect();
        for e in &edges {
            graph.edges.shift_remove(&e.id);
        }
        if let (Some(src), Some(ok)) = (source, out_key) {
            for e in edges.iter().filter(|e| {
                e.from.node == id && matches!(&e.from.port, PortKey::Out(k) if k.as_str() == ok)
            }) {
                let mut ne = e.clone();
                ne.from = src.clone();
                graph.edges.insert(ne.id, ne);
            }
        }
        graph.nodes.shift_remove(&id);
        removed += 1;
    }
    removed
}

/// Removes nodes that reach no graph output / feedback; returns how many.
pub fn remove_dead(graph: &mut Graph) -> u32 {
    let mut preds: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for e in graph.edges.values() {
        preds.entry(e.to.node).or_default().push(e.from.node);
    }
    let mut live: BTreeSet<NodeId> = BTreeSet::new();
    let mut stack: Vec<NodeId> = graph
        .nodes
        .values()
        .filter(|n| n.ty.0 == GRAPH_OUTPUT || n.ty.0 == FEEDBACK || n.ty.0 == FEEDBACK_WRITE)
        .map(|n| n.id)
        .collect();
    while let Some(n) = stack.pop() {
        if live.insert(n) {
            stack.extend(preds.get(&n).into_iter().flatten().copied());
        }
    }
    let dead: Vec<NodeId> = graph
        .nodes
        .keys()
        .filter(|k| !live.contains(k))
        .copied()
        .collect();
    for d in &dead {
        graph.nodes.shift_remove(d);
    }
    graph
        .edges
        .retain(|_, e| live.contains(&e.from.node) && live.contains(&e.to.node));
    dead.len() as u32
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn nid(n: u128) -> String {
        NodeId::from_u128(n).to_string()
    }

    #[test]
    fn bypass_and_dead() {
        let e = |k: u128, a: u128, b: u128| {
            let id = lux_core::id::EdgeId::from_u128(k).to_string();
            (
                id.clone(),
                json!({"id": id, "from": {"node": nid(a), "port": {"Out": "out"}},
                                "to": {"node": nid(b), "port": {"In": "in"}}}),
            )
        };
        let em: serde_json::Map<_, _> = [e(1, 1, 2), e(2, 2, 3)].into_iter().collect();
        let mut g: Graph = serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(1).to_string(),
            "nodes": {
                nid(1): {"id": nid(1), "ty": "lux.gen.solid@1"},
                nid(2): {"id": nid(2), "ty": "lux.fx.brightness@1", "bypass": true},
                nid(3): {"id": nid(3), "ty": "lux.struct.graph_output@1"},
                nid(4): {"id": nid(4), "ty": "lux.gen.rainbow@1"},
            },
            "edges": em,
        }))
        .unwrap();
        let r = fold_constants(&mut g, &NodeRegistry::builtin());
        assert_eq!(r.folded_nodes, 2);
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        let e = g.edges.values().next().unwrap();
        assert_eq!(e.from.node, NodeId::from_u128(1));
        assert_eq!(e.to.node, NodeId::from_u128(3));
    }
}
