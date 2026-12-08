//! Where a runtime node of an expanded graph lives in the document (M1c-C1 X1/X5).
//!
//! Subgraph expansion ([`lux_graph::subgraph::expand`]) gives every inner node a runtime id
//! derived from its host chain ([`lux_graph::subgraph::runtime_node_id`]). The compiler, the
//! analysis and the telemetry speak runtime ids; the document and the Studio speak
//! `(graph, at, node)`. [`Origins`] is the reverse table of one document graph: it maps each
//! runtime id of an inner node back to the document graph that holds the node (the graph itself
//! for inline content, the library graph for linked content), the inline host chain inside that
//! graph and the node's document id. Diagnostics use it for nested targets
//! ([`Origins::nest_path`]), quick-fixes to address their commands with `at`, and the telemetry
//! layout for `origins`.

use std::collections::HashMap;

use lux_core::Diagnostic;
use lux_core::id::{EdgeId, GraphId, NodeId};
use lux_graph::model::{Graph, SubgraphRef};
use lux_graph::subgraph::{runtime_edge_id, runtime_node_id};
use lux_model::Document;

/// Maximum nesting followed (the expansion's own limit, `E0205` beyond).
const MAX_DEPTH: usize = lux_graph::subgraph::MAX_DEPTH;

/// The document location of one runtime node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin {
    /// The document graph holding the node (a library graph for linked content).
    pub graph: GraphId,
    /// Inline host chain inside `graph`, outermost first (empty: a node of `graph` itself).
    pub at: Vec<NodeId>,
    /// The node's document id (for a hidden converter, its derived id).
    pub node: NodeId,
    /// For a hidden auto-converter node: the document edge it converts (in the same graph).
    pub edge: Option<EdgeId>,
}

/// Reverse table of the inner nodes of one document graph (see the module docs).
#[derive(Clone, Debug, Default)]
pub struct Origins {
    map: HashMap<NodeId, Origin>,
}

impl Origins {
    /// The table of `graph` of `doc` (empty for a graph without subgraph nodes).
    #[must_use]
    pub fn of(doc: &Document, graph: &Graph) -> Self {
        let mut out = Self::default();
        walk(doc, graph, graph.id, &[], &[], &mut out.map);
        out
    }

    /// [`Origins::of`] plus the hidden converter nodes the compiler may insert on any edge of
    /// the expanded graph (their ids derive from the runtime edge id).
    #[must_use]
    pub fn with_converters(doc: &Document, graph: &Graph) -> Self {
        let mut out = Self::of(doc, graph);
        converters(doc, graph, graph.id, &[], &[], &mut out.map);
        out
    }

    /// Whether no node of the graph comes from a subgraph.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Where runtime node `runtime` lives (`None`: a node of the graph itself, or unknown).
    #[must_use]
    pub fn get(&self, runtime: NodeId) -> Option<&Origin> {
        self.map.get(&runtime)
    }

    /// The origin of the node a path `/graphs/{g}/nodes/{runtime}[/rest]` names, if inner.
    #[must_use]
    pub fn origin_of_path(&self, path: &str) -> Option<&Origin> {
        self.map.get(&split_node(path)?.0)
    }

    /// `d` as seen inside the graph holding `origin` (whose id is `local`): every target or
    /// related path naming a node of that same inline graph becomes
    /// `/graphs/{local}/nodes/{node}[/rest]`, so the stand-alone analysis of the inline graph
    /// ([`lux_graph::quickfix::quick_fixes`]) finds its nodes.
    #[must_use]
    pub fn localize(&self, d: &Diagnostic, origin: &Origin, local: GraphId) -> Diagnostic {
        let map = |p: &str| {
            let (rt, tail) = split_node(p)?;
            let o = self.map.get(&rt)?;
            (o.graph == origin.graph && o.at == origin.at)
                .then(|| format!("/graphs/{local}/nodes/{}{tail}", o.node))
        };
        let mut out = d.clone();
        if let Some(t) = d.target.as_deref().and_then(map) {
            out.target = Some(t);
        }
        for r in &mut out.related {
            if let Some(n) = map(r) {
                *r = n;
            }
        }
        out
    }

    /// `path` (`/graphs/{g}/nodes/{runtime}[/rest]`) with the runtime node replaced by its
    /// nested document path (`/graphs/{g}/nodes/{h1}/subgraph/Inline/nodes/{node}[/rest]`);
    /// `None` if the path does not name an inner node.
    #[must_use]
    pub fn nest_path(&self, path: &str) -> Option<String> {
        let (id, tail) = split_node(path)?;
        let origin = self.map.get(&id)?;
        Some(format!(
            "{}{tail}",
            node_path(origin.graph, &origin.at, origin.node)
        ))
    }

    /// Rewrites the targets and related paths of `diags` that name inner nodes.
    pub fn nest(&self, diags: &mut [Diagnostic]) {
        if self.map.is_empty() {
            return;
        }
        for d in diags {
            if let Some(t) = d.target.as_deref().and_then(|t| self.nest_path(t)) {
                d.target = Some(t);
            }
            for r in &mut d.related {
                if let Some(n) = self.nest_path(r) {
                    *r = n;
                }
            }
        }
    }
}

/// The node id and the rest of a path `/graphs/{g}/nodes/{id}[/rest]`.
fn split_node(path: &str) -> Option<(NodeId, &str)> {
    let rest = path.strip_prefix("/graphs/")?;
    let (_, rest) = rest.split_once("/nodes/")?;
    let (id, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    Some((id.parse().ok()?, tail))
}

/// The inline graph reached from `graph` through the host chain `at` (`graph` itself for an
/// empty chain).
#[must_use]
pub fn inline_graph<'g>(graph: &'g Graph, at: &[NodeId]) -> Option<&'g Graph> {
    at.iter().try_fold(graph, |g, host| {
        g.nodes
            .get(host)
            .and_then(|n| n.subgraph.as_ref())
            .and_then(SubgraphRef::inline)
    })
}

/// Doc path of `node` of the inline graph at `at` in graph `graph`.
#[must_use]
pub fn node_path(graph: GraphId, at: &[NodeId], node: NodeId) -> String {
    let mut s = format!("/graphs/{graph}");
    for h in at {
        s.push_str("/nodes/");
        s.push_str(&h.to_string());
        s.push_str("/subgraph/Inline");
    }
    s.push_str("/nodes/");
    s.push_str(&node.to_string());
    s
}

/// The nested diagnostic targets of every document graph a compile reported on.
pub(crate) fn nest_compile_diagnostics(doc: &Document, diags: &mut [Diagnostic]) {
    let mut tables: HashMap<GraphId, Origins> = HashMap::new();
    for d in diags.iter_mut() {
        let Some(g) = d
            .target
            .as_deref()
            .and_then(|t| t.strip_prefix("/graphs/"))
            .and_then(|r| r.split('/').next())
            .and_then(|g| g.parse::<GraphId>().ok())
        else {
            continue;
        };
        let Some(graph) = doc.graphs.get(&g) else {
            continue;
        };
        if !graph.nodes.values().any(|n| n.subgraph.is_some()) {
            continue;
        }
        tables
            .entry(g)
            .or_insert_with(|| Origins::of(doc, graph))
            .nest(std::slice::from_mut(d));
    }
}

/// Records the inner nodes of every subgraph node of `graph`: the content at `at` inside the
/// document graph `home`, expanded under the host chain `hosts` (every host from the root,
/// linked ones included, as the expansion derives runtime ids).
fn walk(
    doc: &Document,
    graph: &Graph,
    home: GraphId,
    at: &[NodeId],
    hosts: &[NodeId],
    out: &mut HashMap<NodeId, Origin>,
) {
    if hosts.len() > MAX_DEPTH {
        return;
    }
    for n in graph.nodes.values() {
        if !hosts.is_empty() {
            out.insert(
                runtime_node_id(hosts, n.id),
                Origin {
                    graph: home,
                    at: at.to_vec(),
                    node: n.id,
                    edge: None,
                },
            );
        }
        let Some(sub) = &n.subgraph else { continue };
        let mut chain = hosts.to_vec();
        chain.push(n.id);
        match sub {
            SubgraphRef::Inline(inner) => {
                let mut inner_at = at.to_vec();
                inner_at.push(n.id);
                walk(doc, inner, home, &inner_at, &chain, out);
            }
            SubgraphRef::Linked { library } => {
                if let Some(lib) = doc.graphs.get(library) {
                    walk(doc, lib, lib.id, &[], &chain, out);
                }
            }
        }
    }
}

/// Records the possible converter nodes of every edge of `graph` and of its subgraphs (see
/// [`walk`] for the arguments).
fn converters(
    doc: &Document,
    graph: &Graph,
    home: GraphId,
    at: &[NodeId],
    hosts: &[NodeId],
    out: &mut HashMap<NodeId, Origin>,
) {
    if hosts.len() > MAX_DEPTH {
        return;
    }
    for e in graph.edges.values() {
        for id in lux_graph::autoconv::converter_node_ids(runtime_edge_id(hosts, e.id)) {
            out.insert(
                id,
                Origin {
                    graph: home,
                    at: at.to_vec(),
                    node: id,
                    edge: Some(e.id),
                },
            );
        }
    }
    for n in graph.nodes.values() {
        let Some(sub) = &n.subgraph else { continue };
        let mut chain = hosts.to_vec();
        chain.push(n.id);
        match sub {
            SubgraphRef::Inline(inner) => {
                let mut inner_at = at.to_vec();
                inner_at.push(n.id);
                converters(doc, inner, home, &inner_at, &chain, out);
            }
            SubgraphRef::Linked { library } => {
                if let Some(lib) = doc.graphs.get(library) {
                    converters(doc, lib, lib.id, &[], &chain, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    fn nid(n: u128) -> NodeId {
        NodeId::from_u128(n)
    }

    fn graph(id: u128, nodes: serde_json::Value) -> Graph {
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(id).to_string(),
            "nodes": nodes, "edges": {},
        }))
        .unwrap()
    }

    fn node(id: u128, ty: &str) -> serde_json::Value {
        json!({"id": nid(id).to_string(), "ty": ty})
    }

    /// G1 ⊃ host 10 (inline: 11, host 12 (inline: 13)), host 20 linked to G2 (21).
    fn doc() -> Document {
        let deepest = graph(
            300,
            json!({ nid(13).to_string(): node(13, "lux.gen.solid@1") }),
        );
        let mut h12 = node(12, "lux.struct.subgraph@1");
        h12["subgraph"] = json!({"Inline": deepest});
        let mid = graph(
            200,
            json!({ nid(11).to_string(): node(11, "lux.gen.solid@1"), nid(12).to_string(): h12 }),
        );
        let mut h10 = node(10, "lux.struct.subgraph@1");
        h10["subgraph"] = json!({"Inline": mid});
        let mut h20 = node(20, "lux.struct.subgraph@1");
        h20["subgraph"] = json!({"Linked": {"library": GraphId::from_u128(2).to_string()}});
        let g1 = graph(
            1,
            json!({ nid(10).to_string(): h10, nid(20).to_string(): h20,
                    nid(1).to_string(): node(1, "lux.gen.solid@1") }),
        );
        let g2 = graph(
            2,
            json!({ nid(21).to_string(): node(21, "lux.gen.solid@1") }),
        );
        let root =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let mut d = lux_model::load_project(&root).unwrap().document;
        d.graphs.insert(g1.id, Arc::new(g1));
        d.graphs.insert(g2.id, Arc::new(g2));
        d
    }

    #[test]
    fn inner_nodes_map_back_to_their_document_location() {
        let d = doc();
        let g1 = &d.graphs[&GraphId::from_u128(1)];
        let o = Origins::of(&d, g1);
        assert!(o.get(nid(1)).is_none(), "root nodes are not inner");
        let deep = o
            .get(runtime_node_id(&[nid(10), nid(12)], nid(13)))
            .unwrap();
        assert_eq!(deep.at, vec![nid(10), nid(12)]);
        assert_eq!((deep.graph, deep.node), (g1.id, nid(13)));
        let host = o.get(runtime_node_id(&[nid(10)], nid(12))).unwrap();
        assert_eq!((host.at.clone(), host.node), (vec![nid(10)], nid(12)));
        let linked = o.get(runtime_node_id(&[nid(20)], nid(21))).unwrap();
        assert_eq!(linked.graph, GraphId::from_u128(2));
        assert!(linked.at.is_empty());
    }

    #[test]
    fn diagnostic_targets_become_nested_paths() {
        let d = doc();
        let g1 = GraphId::from_u128(1);
        let rt = runtime_node_id(&[nid(10), nid(12)], nid(13));
        let mut diags = vec![
            Diagnostic::error("E0101", "x")
                .with_target(format!("/graphs/{g1}/nodes/{rt}/params/color"))
                .with_related(format!("/graphs/{g1}/nodes/{}", nid(1))),
        ];
        nest_compile_diagnostics(&d, &mut diags);
        assert_eq!(
            diags[0].target.as_deref(),
            Some(
                format!(
                    "/graphs/{g1}/nodes/{}/subgraph/Inline/nodes/{}/subgraph/Inline/nodes/{}/params/color",
                    nid(10),
                    nid(12),
                    nid(13)
                )
                .as_str()
            )
        );
        assert_eq!(
            diags[0].related[0],
            format!("/graphs/{g1}/nodes/{}", nid(1))
        );
    }
}
