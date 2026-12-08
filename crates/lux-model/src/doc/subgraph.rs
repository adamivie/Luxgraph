//! Subgraph expansion and exposed params (02 §4.3, §6.1 phases 1–2): a pure document
//! transformation, shared by the compiler (`lux_graph::subgraph` re-exports it) and the
//! subgraph commands (`ExplodeSubgraph` inlines one level with the same ids). Subgraph nodes are
//! inlined with derived node ids ([`derived_node_id`] = `hash(host, inner)`), so state keys of
//! inner nodes survive edits of the outer graph and re-expansions.
//!
//! **Content.** A subgraph node has type [`SUBGRAPH`]. Its content is
//! [`NodeInstance::subgraph`]: [`SubgraphRef::Inline`] embeds a graph (inner params edited in
//! place), [`SubgraphRef::Linked`] names a library graph of the document (resolved by the
//! caller, usually against `Document::graphs`). A node without that field falls back to its
//! `graph` text param naming the inner graph (the M1d skeleton form; resolved like `Linked`).
//!
//! **Ports.** The host's ports are the inner graph's interface: an edge into the host's input
//! `k` feeds every consumer of the inner `struct.graph_input` whose `key` is `k`; an edge out of
//! the host's output `k` is driven by whatever feeds the inner `struct.graph_output` with `key`
//! `k`.
//!
//! **Exposed params.** The inner graph's [`Graph::exposed`] params are params of the host
//! node: the host stores the value under the exposed key (else the exposed param's `default`,
//! else the inner value stays). Each target receives the value through its [`MapCurve`]
//! (identity passes any value through; curves map a numeric knob). An edge into the host's
//! `Param(key)` port drives every identity target's param port. In a `Linked` subgraph only
//! exposed params can be overridden: any other host param is ignored with `W0208`. Legacy hosts
//! (no `subgraph` field) may still override inner params with `{child}__{param}` keys
//! (deviation V11).
//!
//! Expansion never fails as a whole ([`expand`]): a host whose content cannot be resolved stays
//! in the graph (it compiles to black with its `E0206`), its siblings are still expanded.

use std::collections::BTreeMap;

use lux_core::Diagnostic;
use lux_core::id::{EdgeId, NodeId};

use super::graph::{
    Edge, Graph, MapCurve, NodeInstance, ParamKey, ParamValue, PortKey, PortRef, SubgraphRef,
    derive_u128, derived_edge_id, derived_node_id,
};

/// Type ref of the subgraph node.
pub const SUBGRAPH: &str = super::graph::SUBGRAPH_NODE;
/// Type ref of the graph input node (`lux_graph::nodes::structure::GRAPH_INPUT`).
pub const GRAPH_INPUT: &str = "lux.struct.graph_input@1";
/// Type ref of the graph output node (`lux_graph::nodes::structure::GRAPH_OUTPUT`).
pub const GRAPH_OUTPUT: &str = "lux.struct.graph_output@1";
/// Maximum nesting depth (`E0205` beyond).
pub const MAX_DEPTH: usize = 8;
/// Separator between the inner node id and the inner param key in legacy override keys.
pub const EXPOSED_SEP: &str = "__";

/// Runtime id of node `node` of the inline graph reached through the host chain `at`
/// (outermost first), as [`expand`] derives it:
/// `derived_node_id(h1, derived_node_id(h2, … derived_node_id(hn, node)))`. With `at` empty
/// the node id itself (M1c-C1 X1: taps, slot paths and diagnostics of inner nodes).
#[must_use]
pub fn runtime_node_id(at: &[NodeId], node: NodeId) -> NodeId {
    at.iter()
        .rev()
        .fold(node, |id, host| derived_node_id(*host, id))
}

/// Runtime id of inner edge `edge` (between ordinary nodes) of the inline graph at `at`, as
/// [`expand`] derives it (see [`runtime_node_id`]).
#[must_use]
pub fn runtime_edge_id(at: &[NodeId], edge: EdgeId) -> EdgeId {
    at.iter()
        .rev()
        .fold(edge, |id, host| derived_edge_id(*host, id))
}

/// Result of [`expand`].
#[derive(Clone, Debug, PartialEq)]
pub struct Expansion {
    /// The flattened graph (hosts that could not be expanded are kept).
    pub graph: Graph,
    /// `E0205`/`E0206` errors and `W0207`/`W0208` warnings.
    pub diagnostics: Vec<Diagnostic>,
}

/// Flatten all subgraph nodes of `graph` (recursively, depth ≤ [`MAX_DEPTH`]). `resolve` maps
/// a linked graph id (or a legacy `graph` param) to the inner graph. A graph without subgraph
/// nodes is returned unchanged.
#[must_use]
pub fn expand(graph: &Graph, resolve: &dyn Fn(&str) -> Option<Graph>) -> Expansion {
    let mut diagnostics = Vec::new();
    let mut stack = vec![graph.id.to_string()];
    let graph = expand_rec(graph, resolve, &mut stack, &mut diagnostics);
    Expansion { graph, diagnostics }
}

/// [`expand`], failing if any error was reported.
///
/// # Errors
/// Every diagnostic, when at least one is an error (missing, recursive or too deep).
pub fn expand_subgraphs(
    graph: &Graph,
    resolve: &dyn Fn(&str) -> Option<Graph>,
) -> Result<Graph, Vec<Diagnostic>> {
    let e = expand(graph, resolve);
    if lux_core::diag::has_errors(&e.diagnostics) {
        Err(e.diagnostics)
    } else {
        Ok(e.graph)
    }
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

/// The content of `host`: `(graph, recursion name, linked)`.
fn content_of(
    host: &NodeInstance,
    resolve: &dyn Fn(&str) -> Option<Graph>,
) -> Result<(Graph, String, bool), String> {
    let name = match &host.subgraph {
        Some(SubgraphRef::Inline(g)) => return Ok((g.as_ref().clone(), g.id.to_string(), false)),
        Some(SubgraphRef::Linked { library }) => library.to_string(),
        None => text_param(host, "graph")
            .ok_or("subgraph node has no content (`subgraph`) and no `graph` param")?
            .to_owned(),
    };
    resolve(&name)
        .map(|g| (g, name.clone(), true))
        .ok_or_else(|| format!("subgraph {name} not found"))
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
        let (mut inner, name, linked) = match content_of(host, resolve) {
            Ok(c) => c,
            Err(msg) => {
                diags.push(Diagnostic::error("E0206", msg).with_target(target));
                continue;
            }
        };
        if stack.contains(&name) {
            diags.push(
                Diagnostic::error("E0206", format!("subgraph {name} includes itself"))
                    .with_target(target),
            );
            continue;
        }
        // Overrides are applied before the inner graph is expanded, so an exposed param may
        // target a nested subgraph node's own exposed param.
        for (node, values) in overrides(host, &inner, linked, &target, diags) {
            if let Some(n) = inner.nodes.get_mut(&node) {
                n.params.extend(values);
            }
        }
        stack.push(name);
        let inner_flat = expand_rec(&inner, resolve, stack, diags);
        stack.pop();
        inline_one(&mut out, host, &inner, &inner_flat);
    }
    out
}

/// Inner param values the host sets: exposed params through their maps, plus legacy
/// `{child}__{param}` overrides on hosts without a `subgraph` field.
fn overrides(
    host: &NodeInstance,
    inner: &Graph,
    linked: bool,
    target: &str,
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<NodeId, Vec<(ParamKey, ParamValue)>> {
    let mut out: BTreeMap<NodeId, Vec<(ParamKey, ParamValue)>> = BTreeMap::new();
    for (key, ep) in &inner.exposed {
        let Some(value) = host
            .params
            .get(&ParamKey(key.clone()))
            .or(ep.default.as_ref())
        else {
            continue;
        };
        for t in &ep.targets {
            if !inner.nodes.contains_key(&t.node) {
                diags.push(
                    Diagnostic::warning(
                        "W0207",
                        format!(
                            "exposed param {key:?} targets node {} which is not in the subgraph",
                            t.node
                        ),
                    )
                    .with_target(target.to_owned()),
                );
                continue;
            }
            let mapped = match &t.map {
                MapCurve::Identity => Some(value.clone()),
                curve => value
                    .0
                    .as_f64()
                    .and_then(|x| curve.apply(x as f32))
                    .map(|y| ParamValue(serde_json::Value::from(f64::from(y)))),
            };
            match mapped {
                Some(v) => out.entry(t.node).or_default().push((t.param.clone(), v)),
                None => diags.push(
                    Diagnostic::warning(
                        "W0207",
                        format!("exposed param {key:?}: a curve needs a numeric value"),
                    )
                    .with_target(target.to_owned()),
                ),
            }
        }
    }
    for (k, v) in &host.params {
        if k.0 == "graph" || inner.exposed.contains_key(&k.0) {
            continue;
        }
        let legacy = host.subgraph.is_none().then(|| {
            k.0.split_once(EXPOSED_SEP)
                .and_then(|(child, p)| Some((child.parse::<NodeId>().ok()?, p)))
        });
        match legacy.flatten() {
            Some((child, p)) => out
                .entry(child)
                .or_default()
                .push((ParamKey(p.into()), v.clone())),
            None if linked || host.subgraph.is_some() => diags.push(
                Diagnostic::warning(
                    "W0208",
                    format!(
                        "param {:?} is not an exposed param of the subgraph; ignored",
                        k.0
                    ),
                )
                .with_target(target.to_owned()),
            ),
            None => {}
        }
    }
    out
}

/// Identity targets of exposed param `key` (wired exposed params).
fn identity_targets<'a>(
    inner: &'a Graph,
    key: &str,
) -> impl Iterator<Item = (NodeId, &'a ParamKey)> {
    inner
        .exposed
        .get(key)
        .into_iter()
        .flat_map(|ep| ep.targets.iter())
        .filter(|t| t.map == MapCurve::Identity)
        .map(|t| (t.node, &t.param))
}

/// Replaces `host` in `out` by the nodes of `inner_flat` (`inner` = its unexpanded form, for
/// the exposed-param declarations).
fn inline_one(out: &mut Graph, host: &NodeInstance, inner: &Graph, inner_flat: &Graph) {
    let hid = host.id;
    out.nodes.shift_remove(&hid);
    let mut inputs: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
    let mut outputs: BTreeMap<String, Vec<NodeId>> = BTreeMap::new();
    for n in inner_flat.nodes.values() {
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
        out.nodes.insert(c.id, c);
    }
    let in_node = |id: NodeId| inputs.values().any(|v| v.contains(&id));
    let out_node = |id: NodeId| outputs.values().any(|v| v.contains(&id));
    // Inner edges between ordinary nodes.
    for e in inner_flat.edges.values() {
        if in_node(e.from.node) || out_node(e.to.node) {
            continue;
        }
        let ne = Edge {
            id: derived_edge_id(hid, e.id),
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
            match &e.to.port {
                // Into the host input `key`: fan out to the inner consumers of that input.
                PortKey::In(key) => {
                    for ie in inner_flat.edges.values() {
                        if inputs
                            .get(key.as_str())
                            .is_some_and(|v| v.contains(&ie.from.node))
                            && !out_node(ie.to.node)
                        {
                            let to = PortRef {
                                node: derived_node_id(hid, ie.to.node),
                                port: ie.to.port.clone(),
                            };
                            add(out, e.from.clone(), to, e.id);
                        }
                    }
                }
                // A wired exposed param drives every identity target's param port.
                PortKey::Param(key) => {
                    for (node, param) in identity_targets(inner, &key.0) {
                        let to = PortRef {
                            node: derived_node_id(hid, node),
                            port: PortKey::Param(param.clone()),
                        };
                        add(out, e.from.clone(), to, e.id);
                    }
                }
                PortKey::Out(_) => {}
            }
        }
        if e.from.node == hid {
            let PortKey::Out(key) = &e.from.port else {
                continue;
            };
            for ie in inner_flat.edges.values() {
                if !outputs
                    .get(key.as_str())
                    .is_some_and(|v| v.contains(&ie.to.node))
                {
                    continue;
                }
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
                if e.to.node == hid {
                    continue;
                }
                add(out, from, e.to.clone(), e.id);
            }
        }
    }
}

/// Inlines the single subgraph node `host` of `graph` one level deep (nested subgraph nodes
/// stay subgraph nodes): the document form of `ExplodeSubgraph`. Inner nodes and edges get the
/// same derived ids the compiler gives them, so their runtime state survives. Exposed param
/// values are written into the inner nodes.
///
/// # Errors
/// The diagnostic if `host` is not a subgraph node of `graph` or its content cannot be
/// resolved.
pub fn inline_subgraph(
    graph: &Graph,
    host: NodeId,
    resolve: &dyn Fn(&str) -> Option<Graph>,
) -> Result<(Graph, Vec<Diagnostic>), Diagnostic> {
    let target = format!("/graphs/{}/nodes/{host}", graph.id);
    let Some(h) = graph.nodes.get(&host).filter(|n| n.ty.0 == SUBGRAPH) else {
        return Err(Diagnostic::error("E0206", "not a subgraph node").with_target(target));
    };
    let (mut inner, _, linked) = content_of(h, resolve)
        .map_err(|m| Diagnostic::error("E0206", m).with_target(target.clone()))?;
    let mut diags = Vec::new();
    for (node, values) in overrides(h, &inner, linked, &target, &mut diags) {
        if let Some(n) = inner.nodes.get_mut(&node) {
            n.params.extend(values);
        }
    }
    let mut out = graph.clone();
    inline_one(&mut out, h, &inner, &inner);
    Ok((out, diags))
}

/// True if `key` is a valid exposed-param key (`[a-z0-9_]+`, like node param keys).
#[must_use]
pub fn valid_exposed_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
