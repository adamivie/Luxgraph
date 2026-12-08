//! Last good versions of shader nodes (02 §10.4, M1c-B1 §6 step 4).
//!
//! "The previous pipeline stays live until the new one validates": a shader source that naga
//! accepts can still be refused by the device (an Image output above
//! `max_texture_dimension_2d`, `E0707`; a module the driver compiler or pipeline validation
//! rejects, `E0701`). The document keeps the new version (it is what the user wrote, and undo,
//! redo and save see it), while the compiler keeps running the node's **last good** version.
//!
//! [`ShaderLastGood`] remembers, per `(graph, node)`, the node as it was the last time an
//! instance containing it built on the GPU: its type ref, params (the WGSL `source`, `file`,
//! Image `width` / `height`, …), bypass and error policy, plus the edges incident to it. The
//! show compiler ([`crate::compile::ShowCompiler`]) probes an instance whose shader nodes
//! differ from their last good versions ([`crate::gpu_show::probe`]); when the device rejects
//! it, the compiler substitutes the last good versions ([`ShaderLastGood::substitute`]) of
//! the fewest changed nodes that make the instance build, and reports the rejection at each
//! of them. Nothing here touches the GPU; the probe results are memoised per instance cache key
//! ([`ProbeMemo`]).
//!
//! Lifetime: the map lives in the compiler, i.e. for the life of the engine process. A
//! project that is reopened with a rejected source has no last good version: that node is
//! black with the rejection error at the node until the source is fixed (documented in
//! RUNNING §13). Entries of graphs or nodes that left the document are dropped after every
//! compile ([`ShaderLastGood::prune`]).

use std::collections::{HashMap, HashSet};

use lux_core::id::{EdgeId, GraphId, NodeId};
use lux_model::Document;
use lux_model::doc::graph::{Edge, Graph, NodeInstance, SHADER_TYPE_PREFIX};

use super::graph_cache::GraphCacheKey;
use crate::gpu_show::Probe;

/// The last version of one shader node that built on the GPU.
#[derive(Clone, Debug, PartialEq)]
struct LastGood {
    /// The node (type ref, params, bypass, error policy; label and position are ignored).
    node: NodeInstance,
    /// The edges incident to the node at that time (its ports are the type's ports).
    edges: Vec<Edge>,
}

/// Last good shader node versions by `(graph, node)` (see the module docs).
#[derive(Debug, Default)]
pub struct ShaderLastGood {
    nodes: HashMap<(GraphId, NodeId), LastGood>,
}

/// `true` for a WGSL shader node.
fn is_shader(n: &NodeInstance) -> bool {
    n.ty.0.starts_with(SHADER_TYPE_PREFIX)
}

/// `true` when `cur` compiles differently from `good` (labels and positions do not count).
fn differs(cur: &NodeInstance, good: &NodeInstance) -> bool {
    cur.ty != good.ty
        || cur.params != good.params
        || cur.bypass != good.bypass
        || cur.on_error != good.on_error
        || cur.subgraph != good.subgraph
}

impl ShaderLastGood {
    /// Shader nodes of `graph` (an instance of `graph_id`) that differ from a recorded last
    /// good version, in the graph's node order. Nodes without one are not candidates: there is
    /// nothing to keep running.
    #[must_use]
    pub fn candidates(&self, graph_id: GraphId, graph: &Graph) -> Vec<NodeId> {
        graph
            .nodes
            .values()
            .filter(|n| is_shader(n))
            .filter(|n| {
                self.nodes
                    .get(&(graph_id, n.id))
                    .is_some_and(|good| differs(n, &good.node))
            })
            .map(|n| n.id)
            .collect()
    }

    /// `graph` with the last good versions of `nodes`: each node is replaced by its recorded
    /// version and its incident edges by the recorded ones whose other end still exists.
    #[must_use]
    pub fn substitute(&self, graph_id: GraphId, graph: &Graph, nodes: &[NodeId]) -> Graph {
        let mut g = graph.clone();
        for id in nodes {
            let Some(good) = self.nodes.get(&(graph_id, *id)) else {
                continue;
            };
            g.edges
                .retain(|_, e| e.from.node != *id && e.to.node != *id);
            if let Some(slot) = g.nodes.get_mut(id) {
                let (label, pos) = (slot.label.take(), slot.pos);
                *slot = good.node.clone();
                slot.label = label;
                slot.pos = pos;
            }
        }
        // Restored edges are added once every substitution is in place, so an edge between
        // two substituted nodes is kept.
        for id in nodes {
            let Some(good) = self.nodes.get(&(graph_id, *id)) else {
                continue;
            };
            for e in &good.edges {
                if g.nodes.contains_key(&e.from.node) && g.nodes.contains_key(&e.to.node) {
                    g.edges.insert(e.id, e.clone());
                }
            }
        }
        g
    }

    /// Records the shader nodes of `graph` (an instance of `graph_id` that built on the GPU) as
    /// last good, except `skip` (nodes whose build failed or that were left out: an error or a
    /// suspect at the node).
    pub fn record(&mut self, graph_id: GraphId, graph: &Graph, skip: &HashSet<NodeId>) {
        for n in graph.nodes.values().filter(|n| is_shader(n)) {
            if skip.contains(&n.id) {
                continue;
            }
            let edges: Vec<Edge> = graph
                .edges
                .values()
                .filter(|e| e.from.node == n.id || e.to.node == n.id)
                .cloned()
                .collect();
            let good = LastGood {
                node: n.clone(),
                edges,
            };
            self.nodes.insert((graph_id, n.id), good);
        }
    }

    /// Drops entries whose graph left `doc`, or whose node is neither in the document graph
    /// nor in `seen` (the nodes of this compile's subgraph-expanded instances).
    pub fn prune(&mut self, doc: &Document, seen: &HashSet<(GraphId, NodeId)>) {
        self.retain(|key @ (g, n)| {
            doc.graphs
                .get(g)
                .is_some_and(|graph| graph.nodes.contains_key(n) || seen.contains(key))
        });
    }

    /// Keeps the entries whose `(graph, node)` satisfies `keep`.
    pub fn retain(&mut self, mut keep: impl FnMut(&(GraphId, NodeId)) -> bool) {
        self.nodes.retain(|key, _| keep(key));
    }

    /// Number of recorded nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// `true` when nothing is recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The recorded type ref of `(graph, node)`, if any (tests, diagnostics).
    #[must_use]
    pub fn type_of(&self, graph: GraphId, node: NodeId) -> Option<&str> {
        self.nodes.get(&(graph, node)).map(|g| g.node.ty.0.as_str())
    }

    /// The recorded incident edge ids of `(graph, node)` (tests).
    #[must_use]
    pub fn edges_of(&self, graph: GraphId, node: NodeId) -> Vec<EdgeId> {
        self.nodes
            .get(&(graph, node))
            .map(|g| g.edges.iter().map(|e| e.id).collect())
            .unwrap_or_default()
    }
}

/// Probe results by instance cache key (a key fixes the program structure, the backend caps
/// and the stage topology). Entries not used by a compile are dropped after it; everything is
/// dropped when the device changes.
#[derive(Debug, Default)]
pub struct ProbeMemo {
    entries: HashMap<GraphCacheKey, (Probe, u64)>,
}

impl ProbeMemo {
    /// The memoised result of `key`, marking it used by `generation`.
    pub fn get(&mut self, key: &GraphCacheKey, generation: u64) -> Option<Probe> {
        let (probe, g) = self.entries.get_mut(key)?;
        *g = generation;
        Some(probe.clone())
    }

    /// Stores the result of `key` for `generation`.
    pub fn put(&mut self, key: GraphCacheKey, probe: Probe, generation: u64) {
        self.entries.insert(key, (probe, generation));
    }

    /// Keeps the entries used by `generation`.
    pub fn retain_generation(&mut self, generation: u64) {
        self.entries.retain(|_, (_, g)| *g == generation);
    }

    /// Forgets everything (device change).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use lux_model::doc::graph::{NodeTypeRef, ParamKey, ParamValue, PortKey, PortRef};

    fn nid(n: u128) -> NodeId {
        NodeId::from_u128(n)
    }

    fn node(id: u128, ty: &str, source: &str) -> NodeInstance {
        let mut params = std::collections::BTreeMap::new();
        if !source.is_empty() {
            params.insert(
                ParamKey("source".into()),
                ParamValue(serde_json::json!(source)),
            );
        }
        NodeInstance {
            id: nid(id),
            ty: NodeTypeRef(ty.into()),
            label: None,
            params,
            bypass: false,
            on_error: None,
            pos: [0.0, 0.0],
            subgraph: None,
        }
    }

    fn edge(id: u128, from: u128, out: &str, to: u128, inp: &str) -> Edge {
        Edge {
            id: EdgeId::from_u128(id),
            from: PortRef {
                node: nid(from),
                port: PortKey::Out(out.into()),
            },
            to: PortRef {
                node: nid(to),
                port: PortKey::In(inp.into()),
            },
        }
    }

    fn graph(nodes: Vec<NodeInstance>, edges: Vec<Edge>) -> Graph {
        let mut g: Graph = serde_json::from_value(serde_json::json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(1).to_string(),
        }))
        .unwrap();
        for n in nodes {
            g.nodes.insert(n.id, n);
        }
        for e in edges {
            g.edges.insert(e.id, e);
        }
        g
    }

    const GID: u128 = 1;

    #[test]
    fn candidates_are_changed_shader_nodes_with_a_last_good_version() {
        let mut lg = ShaderLastGood::default();
        let a = graph(
            vec![
                node(1, "user.shader:aa", "a"),
                node(2, "user.shader:bb", "b"),
                node(3, "lux.struct.graph_output@1", ""),
            ],
            vec![edge(10, 1, "out", 3, "in")],
        );
        let gid = GraphId::from_u128(GID);
        assert!(lg.candidates(gid, &a).is_empty(), "nothing recorded yet");
        lg.record(gid, &a, &HashSet::from([nid(2)]));
        assert_eq!(lg.len(), 1, "only built shader nodes are recorded");
        assert_eq!(lg.edges_of(gid, nid(1)), vec![EdgeId::from_u128(10)]);
        // Unchanged, or changed in label / position only: not a candidate.
        let mut same = a.clone();
        same.nodes[&nid(1)].label = Some("renamed".into());
        same.nodes[&nid(1)].pos = [5.0, 5.0];
        assert!(lg.candidates(gid, &same).is_empty());
        // A new source (new type ref and source param) is; node 2 has no last good version.
        let b = graph(
            vec![
                node(1, "user.shader:cc", "c"),
                node(2, "user.shader:dd", "d"),
                node(3, "lux.struct.graph_output@1", ""),
            ],
            vec![edge(10, 1, "out", 3, "in")],
        );
        assert_eq!(lg.candidates(gid, &b), vec![nid(1)]);
        // Another graph id never matches.
        assert!(lg.candidates(GraphId::from_u128(9), &b).is_empty());
    }

    #[test]
    fn substitute_restores_the_node_and_its_edges_but_keeps_label_and_position() {
        let gid = GraphId::from_u128(GID);
        let mut lg = ShaderLastGood::default();
        let good = graph(
            vec![
                node(1, "user.shader:aa", "a"),
                node(3, "lux.struct.graph_output@1", ""),
            ],
            vec![edge(10, 1, "out", 3, "in")],
        );
        lg.record(gid, &good, &HashSet::new());
        // The rejected version renamed its output port and rewired it; a label was set.
        let mut bad = graph(
            vec![
                node(1, "user.shader:bb", "b"),
                node(3, "lux.struct.graph_output@1", ""),
            ],
            vec![edge(11, 1, "colour", 3, "in")],
        );
        bad.nodes[&nid(1)].label = Some("mine".into());
        bad.nodes[&nid(1)].pos = [7.0, 8.0];
        let s = lg.substitute(gid, &bad, &[nid(1)]);
        let n = &s.nodes[&nid(1)];
        assert_eq!(n.ty.0, "user.shader:aa");
        assert_eq!(n.params, good.nodes[&nid(1)].params);
        assert_eq!(n.label.as_deref(), Some("mine"));
        assert_eq!(n.pos, [7.0, 8.0]);
        assert_eq!(
            s.edges.keys().copied().collect::<Vec<_>>(),
            vec![EdgeId::from_u128(10)]
        );
        // An edge whose other end left the graph is not restored.
        let mut gone = bad.clone();
        gone.nodes.shift_remove(&nid(3));
        gone.edges.clear();
        assert!(lg.substitute(gid, &gone, &[nid(1)]).edges.is_empty());
        // Nodes without a record are left alone.
        assert_eq!(lg.substitute(gid, &bad, &[nid(5)]), bad);
    }

    #[test]
    fn retain_drops_entries_of_removed_graphs_and_nodes() {
        let gid = GraphId::from_u128(GID);
        let mut lg = ShaderLastGood::default();
        let g = graph(
            vec![
                node(1, "user.shader:aa", "a"),
                node(2, "user.shader:bb", "b"),
            ],
            vec![],
        );
        lg.record(gid, &g, &HashSet::new());
        assert_eq!(lg.len(), 2);
        lg.retain(|(_, n)| *n == nid(1));
        assert_eq!(lg.len(), 1);
        assert_eq!(lg.type_of(gid, nid(1)), Some("user.shader:aa"));
        lg.retain(|_| false);
        assert!(lg.is_empty());
    }
}
