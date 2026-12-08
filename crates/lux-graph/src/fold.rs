//! Constant folding (02 §6.1 phase 6, §6.6), run by the compiler on its private copy of the
//! graph (`GraphCompiler::compile` → [`fold_constants`]; the result is
//! [`crate::GraphProgram::fold`]):
//!
//! * **Bypass** — a bypassed node is replaced by a wire from the source of its first input to
//!   every consumer of its first output when both ports have the same declared type (the
//!   usual effect pass-through); otherwise its consumers see an unconnected port (black /
//!   zero). Bypass is a document default here; the live bypass slot never recompiles.
//! * **Compile-rate values** — selection algebra (`sel.*`, every node whose outputs are all
//!   `Selection`) is evaluated to pixel index lists while the program is built; the builder
//!   records each evaluated selection in [`FoldReport::selections`].
//! * **Dead code** (phase 8) is counted in [`FoldReport::dead`]; dead nodes are still typed
//!   (02 §6.8, so the editor shows their errors) and only dropped from the schedule.
//!
//! What is deliberately **not** folded (02 §6.6): a node with a modulatable param, even one
//! that is currently unmapped, because a mapping can be added live without a recompile; and
//! every time-varying or non-deterministic node. Per-pixel arithmetic folding happens on the
//! IR inside fusion (hash-consing CSE plus folding of constant operands), not here.
//! [`FoldReport::luts`] counts baked lookup tables; no M1 catalogue node bakes one (gradients
//! and palettes evaluate their stops in the kernel), so it stays 0 until such a node exists.

use std::collections::{BTreeSet, HashMap};

use lux_core::id::NodeId;
use lux_model::doc::graph::{Edge, Graph, PortKey, PortRef, PortType, PortTypeSpec};

use crate::feedback::{FEEDBACK, FEEDBACK_WRITE};
use crate::nodes::structure::GRAPH_OUTPUT;
use crate::registry::NodeRegistry;

/// What the fold phase did to one graph (for `graph.explain`, tests and diagnostics).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoldReport {
    /// Bypassed nodes folded into wires (or removed).
    pub bypassed: u32,
    /// Compile-rate selection values evaluated to index lists.
    pub selections: u32,
    /// Lookup tables baked from non-modulatable params.
    pub luts: u32,
    /// Nodes not reachable from an output, tap or side-effect sink (typed, not scheduled).
    pub dead: u32,
}

impl FoldReport {
    /// Nodes that cost nothing at run time because of folding (bypassed + dead).
    #[must_use]
    pub const fn removed(&self) -> u32 {
        self.bypassed + self.dead
    }
}

/// Selection-algebra nodes: every output is a compile-rate `Selection`.
#[must_use]
pub fn is_compile_rate(
    registry: &NodeRegistry,
    inst: &lux_model::doc::graph::NodeInstance,
) -> bool {
    registry.get(&inst.ty).is_some_and(|t| {
        let d = t.descriptor();
        !d.outputs.is_empty()
            && d.outputs
                .iter()
                .all(|p| p.ty == PortTypeSpec::Exact(PortType::Selection))
    })
}

/// The graph-level fold phase on `graph` (in place): folds bypassed nodes. Compile-rate
/// selections and dead nodes are counted by the compiler after this phase, so the returned
/// report has only [`FoldReport::bypassed`] set.
pub fn fold_constants(graph: &mut Graph, registry: &NodeRegistry) -> FoldReport {
    FoldReport {
        bypassed: fold_bypass(graph, registry),
        ..FoldReport::default()
    }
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

/// Removes nodes that reach no graph output / feedback; returns how many. The compiler does
/// not call this (its DCE keeps dead nodes typed); it serves tools that want a minimal graph.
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
        assert_eq!(r.bypassed, 1);
        // Dead nodes survive the fold (they are still typed); DCE removes them.
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(remove_dead(&mut g), 1);
        assert_eq!(g.nodes.len(), 2);
        assert_eq!(g.edges.len(), 1);
        let e = g.edges.values().next().unwrap();
        assert_eq!(e.from.node, NodeId::from_u128(1));
        assert_eq!(e.to.node, NodeId::from_u128(3));
    }
}
