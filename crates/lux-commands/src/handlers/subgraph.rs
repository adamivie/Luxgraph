//! Subgraph, exposed-param, preset and shader commands (02 §4.3, §4.7, §10, §16): every
//! command has an exact inverse and the dirt of 02 §4.7.
//!
//! * `SetSubgraph` links, embeds or clears a subgraph node's content; links that would make a
//!   graph contain itself are rejected.
//! * `ExposeParam` / `UnexposeParam` edit a graph's exposed-param declarations; a subgraph
//!   node stores the exposed values in its own params (validated here against the inner
//!   targets, see [`set_exposed`]).
//! * `GroupIntoSubgraph` moves nodes into a new inline subgraph; `ExplodeSubgraph` inlines one
//!   level with the compiler's derived ids (`lux_model::doc::subgraph::inline_subgraph`), so
//!   the exploded nodes keep their run-time state. Both undo with `ReplaceGraph`.
//! * `SavePreset` / `DeletePreset` store graph presets; `RecallPreset` and `ApplyNodePreset`
//!   are one undoable batch of param writes (live params keep the value-only fast path).
//! * `SetShaderSource` replaces a shader node's source after the catalog validated it; the node
//!   type follows the source hash.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use lux_core::id::{EdgeId, GraphId, NodeId, PresetId};
use lux_model::doc::graph::{
    Edge, ExposedParam, Graph, GraphInterface, GraphKind, GraphPreset, InterfacePort, MapCurve,
    NodeInstance, NodeTypeRef, ParamAddr, ParamKey, ParamValue, PortKey, PortRef, PortTypeSpec,
    PresetScope, PresetValue, SHADER_SOURCE_PARAM, SHADER_TYPE_PREFIX, SUBGRAPH_NODE, SubgraphRef,
    TypeClass, VarId, derive_u128,
};
use lux_model::doc::subgraph::{EXPOSED_SEP, GRAPH_INPUT, GRAPH_OUTPUT, inline_subgraph};
use lux_model::schema::SchemaTag;
use lux_model::{DirtySet, Document};
use serde_json::Value;
use smallvec::smallvec;
use smol_str::SmolStr;

use super::graph::{
    check_graph_ids, check_param_value, dangling, decode_entity, graph_mut, graph_path, graph_ref,
    ids_of, node_path, set_param, structural, valid_param_key,
};
use super::set::same_value;
use super::util::{
    check_strings, coalesce_key, ensure_new, idx, object, out_of_range, take_id, uidx,
};
use crate::command::{Command, GraphCommand, GraphOrder};
use crate::handler::{Applied, ApplyCx, Change, ValidationReason};
use crate::path::DocPath;
use crate::schema::any;
use crate::undo::CoalesceKind;
use crate::view;

/// Maximum subgraph nesting the commands accept (the compiler's `MAX_DEPTH`).
const MAX_NESTING: usize = lux_model::doc::subgraph::MAX_DEPTH;

pub(super) fn type_mismatch(path: DocPath, message: impl Into<String>) -> ValidationReason {
    ValidationReason::TypeMismatch {
        path,
        message: message.into(),
    }
}

fn invariant(message: impl Into<String>) -> ValidationReason {
    ValidationReason::Invariant {
        message: message.into(),
    }
}

/// The subgraph node `n` of graph `g`.
fn subgraph_node(doc: &Document, g: GraphId, n: NodeId) -> Result<&NodeInstance, ValidationReason> {
    let node = graph_ref(doc, g)?
        .nodes
        .get(&n)
        .ok_or_else(|| dangling(n))?;
    if node.ty.0 != SUBGRAPH_NODE {
        return Err(type_mismatch(
            node_path(g, n),
            format!("{} is not a subgraph node", node.ty.0),
        ));
    }
    Ok(node)
}

/// The content graph of a subgraph node (inline copy, linked library graph or legacy
/// `graph` param), if it resolves.
fn content<'d>(doc: &'d Document, host: &'d NodeInstance) -> Option<Cow<'d, Graph>> {
    match &host.subgraph {
        Some(SubgraphRef::Inline(g)) => Some(Cow::Borrowed(g.as_ref())),
        Some(SubgraphRef::Linked { library }) => {
            doc.graphs.get(library).map(|g| Cow::Borrowed(g.as_ref()))
        }
        None => host
            .params
            .get(&ParamKey("graph".into()))
            .and_then(|v| v.0.as_str())
            .and_then(|s| s.parse::<GraphId>().ok())
            .and_then(|id| doc.graphs.get(&id))
            .map(|g| Cow::Borrowed(g.as_ref())),
    }
}

/// True if `graph` (or anything it embeds or links, transitively) refers to library graph
/// `target`, or nests deeper than [`MAX_NESTING`].
fn refers_to(doc: &Document, graph: &Graph, target: GraphId, depth: usize) -> bool {
    if depth > MAX_NESTING {
        return true;
    }
    graph
        .nodes
        .values()
        .filter(|n| n.ty.0 == SUBGRAPH_NODE)
        .any(|n| {
            let linked = match &n.subgraph {
                Some(SubgraphRef::Linked { library }) => Some(*library),
                Some(SubgraphRef::Inline(_)) => None,
                None => n
                    .params
                    .get(&ParamKey("graph".into()))
                    .and_then(|v| v.0.as_str())
                    .and_then(|s| s.parse().ok()),
            };
            if linked == Some(target) {
                return true;
            }
            content(doc, n).is_some_and(|c| refers_to(doc, &c, target, depth + 1))
        })
}

/// A subgraph node (anywhere in the document, inline content included) that links library
/// graph `target` (`RemoveGraph` refuses to orphan it).
pub(super) fn linked_by(doc: &Document, target: GraphId) -> Option<NodeId> {
    fn find(graph: &Graph, target: GraphId) -> Option<NodeId> {
        graph.nodes.values().find_map(|n| match &n.subgraph {
            Some(SubgraphRef::Linked { library }) if *library == target => Some(n.id),
            Some(SubgraphRef::Inline(inner)) => find(inner, target),
            Some(SubgraphRef::Linked { .. }) => None,
            None => (n.ty.0 == SUBGRAPH_NODE
                && n.params
                    .get(&ParamKey("graph".into()))
                    .and_then(|v| v.0.as_str())
                    .and_then(|s| s.parse::<GraphId>().ok())
                    == Some(target))
            .then_some(n.id),
        })
    }
    doc.graphs
        .iter()
        .filter(|(id, _)| **id != target)
        .find_map(|(_, g)| find(g, target))
}

/// Every node type of an inline graph (recursively) must be known (skipped in replay).
fn check_inline_types(graph: &Graph, cx: &ApplyCx<'_>) -> Result<(), ValidationReason> {
    if cx.replay {
        return Ok(());
    }
    for n in graph.nodes.values() {
        if !n.ty.0.starts_with(SHADER_TYPE_PREFIX) && !cx.catalog.has_type(&n.ty.0) {
            return Err(ValidationReason::UnknownNodeType {
                type_id: n.ty.0.to_string(),
            });
        }
        if let Some(SubgraphRef::Inline(inner)) = &n.subgraph {
            check_inline_types(inner, cx)?;
        }
    }
    Ok(())
}

/// Validates an AddNode payload of a shader node: the catalog checks the source and the
/// type must be the one the source hashes to.
pub(super) fn prepare_shader_node(
    node: &NodeInstance,
    path: &DocPath,
    cx: &mut ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let src_path = path.clone().key("params").key(SHADER_SOURCE_PARAM);
    let source = node
        .params
        .get(&ParamKey(SHADER_SOURCE_PARAM.into()))
        .and_then(|v| v.0.as_str())
        .ok_or_else(|| type_mismatch(src_path.clone(), "a shader node needs its WGSL `source`"))?;
    let ty = cx
        .catalog
        .prepare_shader(source)
        .map_err(|m| type_mismatch(src_path.clone(), m))?;
    if ty != node.ty.0 {
        return Err(type_mismatch(
            path.clone().key("ty"),
            format!("the source hashes to {ty}, not {}", node.ty.0),
        ));
    }
    Ok(())
}

/// Folds one sub-apply into a batch: later writes are undone first.
fn absorb(total: &mut Applied, inverses: &mut Vec<Command>, a: Applied) {
    inverses.splice(0..0, a.inverse);
    total.dirty.merge(&a.dirty);
    total.changes.extend(a.changes);
    total.touched.extend(a.touched);
}

/// Validated value for exposed param `key` of subgraph node `n` (the target of
/// `SetParam` on a subgraph node). Values are validated against the inner targets: identity
/// targets through the catalog, curve targets need a finite number. Legacy hosts (no
/// `subgraph` field) also accept `{child}__{param}` overrides.
#[allow(clippy::too_many_arguments)]
pub(super) fn set_exposed(
    doc: &mut Document,
    g: GraphId,
    n: NodeId,
    key: &str,
    value: Option<&Value>,
    expect: Option<&Value>,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let path = node_path(g, n).key("params").key(key);
    let host = subgraph_node(doc, g, n)?;
    let pkey = ParamKey(SmolStr::new(key));
    let old = host.params.get(&pkey).map(|v| v.0.clone());
    let Some(inner) = content(doc, host) else {
        return Err(invariant(format!(
            "subgraph node {n} has no resolvable content; its params cannot be set"
        )));
    };
    // (target type, target param, map) per target.
    let mut targets: Vec<(Option<String>, String, MapCurve)> = Vec::new();
    let mut default = None;
    if let Some(ep) = inner.exposed.get(key) {
        default = ep.default.as_ref().map(|v| v.0.clone());
        for t in &ep.targets {
            let ty = inner.nodes.get(&t.node).map(|x| x.ty.0.to_string());
            if default.is_none() {
                default = inner
                    .nodes
                    .get(&t.node)
                    .and_then(|x| x.params.get(&t.param))
                    .map(|v| v.0.clone());
            }
            targets.push((ty, t.param.0.to_string(), t.map.clone()));
        }
    } else if host.subgraph.is_none()
        && let Some((child, p)) = key.split_once(EXPOSED_SEP)
        && let Ok(child) = child.parse::<NodeId>()
        && let Some(c) = inner.nodes.get(&child)
    {
        targets.push((Some(c.ty.0.to_string()), p.to_owned(), MapCurve::Identity));
    } else {
        return Err(ValidationReason::NoSuchPath { path });
    }
    if let Some(expect) = expect {
        let current = old
            .clone()
            .or_else(|| default.clone())
            .or_else(|| {
                targets.first().and_then(|(ty, p, _)| {
                    ty.as_deref().and_then(|ty| cx.catalog.param_default(ty, p))
                })
            })
            .unwrap_or(Value::Null);
        if !same_value(expect, &current) {
            return Err(ValidationReason::ExpectFailed { path });
        }
    }
    let stored = match value {
        Some(v) => {
            check_strings(v, cx)?;
            let mut stored = v.clone();
            if !cx.replay {
                for (ty, p, map) in &targets {
                    match (map, ty) {
                        (MapCurve::Identity, Some(ty)) if ty != SUBGRAPH_NODE => {
                            stored = check_param_value(cx, ty, p, v, &path)?.0;
                        }
                        (MapCurve::Identity, _) => {}
                        (_, _) => {
                            if !v.as_f64().is_some_and(f64::is_finite) {
                                return Err(type_mismatch(
                                    path.clone(),
                                    "this exposed param maps a numeric knob",
                                ));
                            }
                        }
                    }
                }
            }
            Some(stored)
        }
        None if old.is_none() => {
            return Ok(Applied {
                touched: smallvec![any(n)],
                ..Applied::default()
            });
        }
        None => None,
    };
    let node = graph_mut(doc, g)?
        .nodes
        .get_mut(&n)
        .ok_or_else(|| dangling(n))?;
    let change = match &stored {
        Some(s) => {
            if node.params.insert(pkey, ParamValue(s.clone())).is_some() {
                Change::Upsert { path: path.clone() }
            } else {
                Change::Add { path: path.clone() }
            }
        }
        None => {
            node.params.remove(&pkey);
            Change::Remove { path: path.clone() }
        }
    };
    Ok(Applied {
        forward: None,
        inverse: smallvec![Command::Graph(GraphCommand::SetParam {
            graph: g,
            node: n,
            param: key.to_owned(),
            value: old,
        })],
        dirty: structural(g),
        changes: smallvec![change],
        created: smallvec![],
        coalesce_key: Some(coalesce_key(cx, CoalesceKind::SetValue, [&path])),
        touched: smallvec![any(n)],
    })
}

fn check_exposed(
    graph: &Graph,
    ep: &ExposedParam,
    path: &DocPath,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    if !valid_param_key(&ep.key) || ep.key == "graph" {
        return Err(type_mismatch(
            path.clone().key("key"),
            "an exposed key is [a-z0-9_]+ and not `graph`",
        ));
    }
    if ep.targets.is_empty() {
        return Err(type_mismatch(
            path.clone().key("targets"),
            "an exposed param drives at least one inner param",
        ));
    }
    for (i, t) in ep.targets.iter().enumerate() {
        let tpath = path.clone().key("targets").index(idx(i));
        let node = graph.nodes.get(&t.node).ok_or_else(|| dangling(t.node))?;
        let known = node.ty.0 == SUBGRAPH_NODE
            || cx.replay
            || cx.catalog.param_default(&node.ty.0, &t.param.0).is_some();
        if !known {
            return Err(ValidationReason::NoSuchPath {
                path: tpath.key("param"),
            });
        }
        let finite = |xs: &[f32]| xs.iter().all(|x| x.is_finite());
        let ok = match &t.map {
            MapCurve::Identity => true,
            MapCurve::Linear { lo, hi } => finite(&[*lo, *hi]),
            MapCurve::Exp { lo, hi, k } => finite(&[*lo, *hi, *k]),
            MapCurve::Table(points) => {
                !points.is_empty()
                    && points.iter().all(|p| finite(p))
                    && points.windows(2).all(|w| w[0][0] <= w[1][0])
            }
        };
        if !ok {
            return Err(type_mismatch(
                tpath.key("map"),
                "curve values must be finite and table points sorted by x",
            ));
        }
    }
    Ok(())
}

/// Captured values of `scope` in `graph` (`SavePreset` with no values).
fn capture(graph: &Graph, scope: &PresetScope) -> Vec<PresetValue> {
    let node_values = |n: &NodeInstance| {
        n.params
            .iter()
            .filter(|(k, _)| k.0 != SHADER_SOURCE_PARAM && k.0 != "graph")
            .map(|(k, v)| PresetValue {
                addr: ParamAddr::Node {
                    node: n.id,
                    param: k.clone(),
                },
                value: Some(v.clone()),
            })
            .collect::<Vec<_>>()
    };
    match scope {
        PresetScope::Exposed => graph
            .exposed
            .values()
            .filter_map(|ep| {
                // The knob value of an identity-mapped param is its first target's value; a
                // curve cannot be inverted, so curve-only params are not captured.
                let t = ep.targets.iter().find(|t| t.map == MapCurve::Identity)?;
                let v = graph
                    .nodes
                    .get(&t.node)
                    .and_then(|n| n.params.get(&t.param))
                    .cloned()
                    .or_else(|| ep.default.clone());
                Some(PresetValue {
                    addr: ParamAddr::Exposed(ep.key.clone()),
                    value: v,
                })
            })
            .collect(),
        PresetScope::AllParams => graph.nodes.values().flat_map(node_values).collect(),
        PresetScope::Nodes(ids) => ids
            .iter()
            .filter_map(|id| graph.nodes.get(id))
            .flat_map(node_values)
            .collect(),
    }
}

/// `(node, param, value)` writes of one preset value (exposed values through their maps).
fn writes_of(graph: &Graph, pv: &PresetValue) -> Vec<(NodeId, String, Option<Value>)> {
    match &pv.addr {
        ParamAddr::Node { node, param } => vec![(
            *node,
            param.0.to_string(),
            pv.value.as_ref().map(|v| v.0.clone()),
        )],
        ParamAddr::Exposed(key) => graph
            .exposed
            .get(key)
            .into_iter()
            .flat_map(|ep| ep.targets.iter())
            .filter_map(|t| {
                let v = match (&t.map, &pv.value) {
                    (_, None) => None,
                    (MapCurve::Identity, Some(v)) => Some(v.0.clone()),
                    (curve, Some(v)) => {
                        Some(Value::from(f64::from(curve.apply(v.0.as_f64()? as f32)?)))
                    }
                };
                Some((t.node, t.param.0.to_string(), v))
            })
            .collect(),
    }
}

/// Applies a batch of param writes as one step (`RecallPreset`, `ApplyNodePreset`). Writes to
/// nodes that no longer exist are skipped with a warning (02 §16.2).
fn write_params(
    doc: &mut Document,
    g: GraphId,
    writes: Vec<(NodeId, String, Option<Value>)>,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut total = Applied::default();
    let mut inverses = Vec::new();
    let mut skipped = 0usize;
    for (node, param, value) in writes {
        let exists = graph_ref(doc, g)?.nodes.contains_key(&node);
        if !exists {
            skipped += 1;
            continue;
        }
        match set_param(doc, g, node, &param, value.as_ref(), None, cx) {
            Ok(a) => absorb(&mut total, &mut inverses, a),
            Err(ValidationReason::NoSuchPath { .. }) if cx.replay => {}
            Err(ValidationReason::NoSuchPath { .. }) => skipped += 1,
            Err(e) => return Err(e),
        }
    }
    if skipped > 0 {
        cx.warnings.push(
            lux_core::Diagnostic::warning(
                "W0209",
                format!("{skipped} preset value(s) target params that no longer exist; skipped"),
            )
            .with_target(graph_path(g).to_string()),
        );
    }
    total.inverse = inverses.into_iter().collect();
    Ok(total)
}

/// Interface key `base` / `base{k+1}` (a single port keeps the plain key).
fn port_key(base: &str, k: usize, count: usize) -> SmolStr {
    if count == 1 {
        SmolStr::new(base)
    } else {
        SmolStr::new(format!("{base}{}", k + 1))
    }
}

/// Stable salt of an output port reference (derived interface ids).
fn port_salt(p: &PortRef) -> u128 {
    let key = match &p.port {
        PortKey::Out(k) | PortKey::In(k) => k.as_str(),
        PortKey::Param(k) => k.0.as_str(),
    };
    p.node.to_u128() ^ u128::from(crate::json::fnv1a64(key.as_bytes()))
}

/// Horizontal distance from the grouped nodes' left / right edge (node positions are the
/// cards' top-left corners; a card is about 216 px wide) to the subgraph's interface nodes.
const INTERFACE_GAP_X: f32 = 300.0;
/// Vertical step between stacked interface nodes.
const INTERFACE_STEP_Y: f32 = 120.0;

/// The document rewrite of `GroupIntoSubgraph`.
fn group(
    outer: &Graph,
    nodes: &[NodeId],
    host: NodeId,
    name: &str,
) -> Result<Graph, ValidationReason> {
    let set: BTreeSet<NodeId> = nodes.iter().copied().collect();
    if set.is_empty() {
        return Err(invariant("GroupIntoSubgraph needs at least one node"));
    }
    for id in &set {
        let n = outer.nodes.get(id).ok_or_else(|| dangling(*id))?;
        if n.ty.0 == GRAPH_INPUT || n.ty.0 == GRAPH_OUTPUT {
            return Err(invariant(
                "graph input and output nodes cannot be grouped into a subgraph",
            ));
        }
    }
    let h = host.to_u128();
    let derived_node = |salt: u128| NodeId::from_u128(derive_u128(h, salt));
    let derived_edge = |salt: u128| EdgeId::from_u128(derive_u128(h ^ 0xe0e0, salt));
    let inner_id = GraphId::from_u128(derive_u128(h, 0x6772_6170_6800));
    let mut inner = Graph {
        schema: SchemaTag::new("luxgraph/graph", 1, 0, 0),
        id: inner_id,
        kind: GraphKind::Library,
        name: name.to_owned(),
        nodes: outer
            .nodes
            .iter()
            .filter(|(k, _)| set.contains(k))
            .map(|(k, n)| (*k, n.clone()))
            .collect(),
        edges: outer
            .edges
            .iter()
            .filter(|(_, e)| set.contains(&e.from.node) && set.contains(&e.to.node))
            .map(|(k, e)| (*k, e.clone()))
            .collect(),
        interface: GraphInterface::default(),
        settings: outer.settings.clone(),
        exposed: indexmap::IndexMap::new(),
        presets: indexmap::IndexMap::new(),
        meta: Value::Null,
        ui: Value::Null,
    };
    let entering: Vec<&Edge> = outer
        .edges
        .values()
        .filter(|e| !set.contains(&e.from.node) && set.contains(&e.to.node))
        .collect();
    let leaving: Vec<&Edge> = outer
        .edges
        .values()
        .filter(|e| set.contains(&e.from.node) && !set.contains(&e.to.node))
        .collect();
    let mut sources: Vec<PortRef> = Vec::new();
    for e in &entering {
        if !sources.contains(&e.from) {
            sources.push(e.from.clone());
        }
    }
    let mut sinks: Vec<PortRef> = Vec::new();
    for e in &leaving {
        if !sinks.contains(&e.from) {
            sinks.push(e.from.clone());
        }
    }
    let centre = {
        let ps: Vec<[f32; 2]> = set
            .iter()
            .filter_map(|id| outer.nodes.get(id))
            .map(|n| n.pos)
            .collect();
        #[allow(clippy::cast_precision_loss)] // node counts are tiny
        let k = ps.len().max(1) as f32;
        [
            ps.iter().map(|p| p[0]).sum::<f32>() / k,
            ps.iter().map(|p| p[1]).sum::<f32>() / k,
        ]
    };
    // Interface nodes flank the grouped nodes (inputs left, outputs right, stacked), so the
    // subgraph opens readable instead of piling them onto the group's centre.
    let bounds = {
        let ps: Vec<[f32; 2]> = set
            .iter()
            .filter_map(|id| outer.nodes.get(id))
            .map(|n| n.pos)
            .collect();
        let min_x = ps.iter().map(|p| p[0]).fold(f32::INFINITY, f32::min);
        let max_x = ps.iter().map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
        let min_y = ps.iter().map(|p| p[1]).fold(f32::INFINITY, f32::min);
        if ps.is_empty() {
            [centre[0], centre[0], centre[1]]
        } else {
            [min_x, max_x, min_y]
        }
    };
    #[allow(clippy::cast_precision_loss)] // interface port counts are tiny
    let iface_pos = |left: bool, k: usize| -> [f32; 2] {
        let x = if left {
            bounds[0] - INTERFACE_GAP_X
        } else {
            bounds[1] + INTERFACE_GAP_X
        };
        [x, bounds[2] + k as f32 * INTERFACE_STEP_Y]
    };
    let any_type = |k: usize| PortTypeSpec::Var {
        id: VarId(u8::try_from(k).unwrap_or(u8::MAX)),
        class: TypeClass::Any,
    };
    let iface_node = |id: NodeId, ty: &str, key: &SmolStr, pos: [f32; 2]| NodeInstance {
        id,
        ty: NodeTypeRef(ty.into()),
        label: None,
        params: [(
            ParamKey("key".into()),
            ParamValue(Value::from(key.as_str())),
        )]
        .into_iter()
        .collect(),
        bypass: false,
        on_error: None,
        pos,
        subgraph: None,
    };
    let mut outer_new = outer.clone();
    let mut host_edges: Vec<Edge> = Vec::new();
    for (k, src) in sources.iter().enumerate() {
        let key = port_key("in", k, sources.len());
        let gin = derived_node(port_salt(src) ^ 0x1);
        inner
            .nodes
            .insert(gin, iface_node(gin, GRAPH_INPUT, &key, iface_pos(true, k)));
        inner.interface.inputs.push(InterfacePort {
            key: key.clone(),
            ty: any_type(k),
            label: key.to_string(),
            required: false,
        });
        for e in entering.iter().filter(|e| e.from == *src) {
            inner.edges.insert(
                e.id,
                Edge {
                    id: e.id,
                    from: PortRef {
                        node: gin,
                        port: PortKey::Out("out".into()),
                    },
                    to: e.to.clone(),
                },
            );
        }
        let id = derived_edge(port_salt(src) ^ 0x2);
        host_edges.push(Edge {
            id,
            from: src.clone(),
            to: PortRef {
                node: host,
                port: PortKey::In(key),
            },
        });
    }
    for (k, src) in sinks.iter().enumerate() {
        let key = port_key("out", k, sinks.len());
        let gout = derived_node(port_salt(src) ^ 0x3);
        inner.nodes.insert(
            gout,
            iface_node(gout, GRAPH_OUTPUT, &key, iface_pos(false, k)),
        );
        inner.interface.outputs.push(InterfacePort {
            key: key.clone(),
            ty: any_type(k),
            label: key.to_string(),
            required: false,
        });
        let id = derived_edge(port_salt(src) ^ 0x4);
        inner.edges.insert(
            id,
            Edge {
                id,
                from: src.clone(),
                to: PortRef {
                    node: gout,
                    port: PortKey::In("in".into()),
                },
            },
        );
        for e in leaving.iter().filter(|e| e.from == *src) {
            host_edges.push(Edge {
                id: e.id,
                from: PortRef {
                    node: host,
                    port: PortKey::Out(key.clone()),
                },
                to: e.to.clone(),
            });
        }
    }
    let at = outer
        .nodes
        .keys()
        .position(|k| set.contains(k))
        .unwrap_or(outer.nodes.len());
    outer_new
        .edges
        .retain(|_, e| !set.contains(&e.from.node) && !set.contains(&e.to.node));
    outer_new.nodes.retain(|k, _| !set.contains(k));
    // Canonical (id) order inside the new graph: nested graphs travel as JSON objects, which
    // keep no order, so this is the order every undo / redo / reload sees.
    inner.nodes.sort_unstable_keys();
    inner.edges.sort_unstable_keys();
    let label = (!name.is_empty()).then(|| name.to_owned());
    outer_new.nodes.shift_insert(
        at.min(outer_new.nodes.len()),
        host,
        NodeInstance {
            id: host,
            ty: NodeTypeRef(SUBGRAPH_NODE.into()),
            label,
            params: BTreeMap::new(),
            bypass: false,
            on_error: None,
            pos: centre,
            subgraph: Some(SubgraphRef::Inline(Box::new(inner))),
        },
    );
    for e in host_edges {
        outer_new.edges.insert(e.id, e);
    }
    Ok(outer_new)
}

/// Replaces graph `g` by `new` (whole-graph rewrite), with `ReplaceGraph(old)` as inverse.
fn replace_whole(
    doc: &mut Document,
    g: GraphId,
    new: Graph,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let old_graph = graph_ref(doc, g)?;
    let old = view::to_json(old_graph, &graph_path(g))?;
    let old_order = GraphOrder::of(old_graph);
    let allowed: BTreeSet<u128> = ids_of(old_graph).map(lux_core::Id::to_u128).collect();
    a.touched.extend(ids_of(old_graph));
    check_graph_ids(doc, &new, &allowed)?;
    a.touched.extend(ids_of(&new));
    *graph_mut(doc, g)? = new;
    a.inverse = smallvec![Command::Graph(GraphCommand::ReplaceGraph {
        graph: old,
        order: Some(old_order),
    })];
    a.changes = smallvec![Change::Upsert {
        path: graph_path(g)
    }];
    a.dirty = structural(g);
    Ok(())
}

fn resolver(doc: &Document) -> impl Fn(&str) -> Option<Graph> + '_ {
    |name: &str| {
        name.parse::<GraphId>()
            .ok()
            .and_then(|id| doc.graphs.get(&id))
            .map(|g| g.as_ref().clone())
    }
}

/// Patch change for one member of a graph map that is omitted from the document when empty
/// (`exposed`, `presets`): creating or emptying the map changes the map itself.
fn member_change(base: DocPath, key: &str, before: usize, after: usize) -> Change {
    match (before, after) {
        (0, _) => Change::Add { path: base },
        (_, 0) => Change::Remove { path: base },
        (b, a) if a > b => Change::Add {
            path: base.key(key),
        },
        (b, a) if a < b => Change::Remove {
            path: base.key(key),
        },
        _ => Change::Upsert {
            path: base.key(key),
        },
    }
}

/// Applies the subgraph / preset / shader [`GraphCommand`]s.
#[allow(clippy::too_many_lines)]
pub(super) fn apply(
    doc: &mut Document,
    cmd: &GraphCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        GraphCommand::SetSubgraph {
            graph: g,
            node: n,
            subgraph,
        } => {
            let path = node_path(*g, *n).key("subgraph");
            let host = subgraph_node(doc, *g, *n)?;
            let old = host
                .subgraph
                .as_ref()
                .map(|s| view::to_json(s, &path))
                .transpose()?;
            let new: Option<SubgraphRef> = match subgraph {
                Some(v) => {
                    check_strings(v, cx)?;
                    Some(decode_entity(v.clone(), &path)?)
                }
                None => None,
            };
            match &new {
                Some(SubgraphRef::Linked { library }) => {
                    let lib = doc.graphs.get(library).ok_or_else(|| dangling(*library))?;
                    if *library == *g || refers_to(doc, lib, *g, 0) {
                        return Err(invariant(format!(
                            "graph {library} contains graph {g}; linking it would recurse"
                        )));
                    }
                }
                Some(SubgraphRef::Inline(inner)) => {
                    if refers_to(doc, inner, *g, 0) {
                        return Err(invariant(format!(
                            "the inline graph contains graph {g}; it would recurse"
                        )));
                    }
                    check_inline_types(inner, cx)?;
                }
                None => {}
            }
            let change = match (&old, &new) {
                (None, Some(_)) => Change::Add { path: path.clone() },
                (Some(_), None) => Change::Remove { path: path.clone() },
                _ => Change::Upsert { path: path.clone() },
            };
            if let Some(node) = graph_mut(doc, *g)?.nodes.get_mut(n) {
                node.subgraph = new;
            }
            a.inverse = smallvec![Command::Graph(GraphCommand::SetSubgraph {
                graph: *g,
                node: *n,
                subgraph: old,
            })];
            a.changes = smallvec![change];
            a.dirty = structural(*g);
            a.touched.push(any(*n));
        }
        GraphCommand::ExposeParam {
            graph: g,
            param,
            index,
        } => {
            check_strings(param, cx)?;
            let base = graph_path(*g).key("exposed");
            let probe: ExposedParam = decode_entity(param.clone(), &base)?;
            let path = base.clone().key(probe.key.as_str());
            let gr = graph_ref(doc, *g)?;
            check_exposed(gr, &probe, &path, cx)?;
            let old = gr
                .exposed
                .get_full(&probe.key)
                .map(|(i, _, ep)| view::to_json(ep, &path).map(|j| (i, j)))
                .transpose()?;
            let len = gr.exposed.len() - usize::from(old.is_some());
            let at = match index {
                Some(i) if uidx(*i) > len => return Err(out_of_range(*i, len)),
                Some(i) => uidx(*i),
                None => old.as_ref().map_or(len, |(i, _)| *i),
            };
            let key = probe.key.clone();
            let exposed = &mut graph_mut(doc, *g)?.exposed;
            let before = exposed.len();
            exposed.shift_remove(&key);
            exposed.shift_insert(at, key.clone(), probe);
            let change = member_change(base, &key, before, exposed.len());
            a.inverse = match old {
                Some((i, j)) => smallvec![Command::Graph(GraphCommand::ExposeParam {
                    graph: *g,
                    param: j,
                    index: Some(idx(i)),
                })],
                None => smallvec![Command::Graph(GraphCommand::UnexposeParam {
                    graph: *g,
                    key: key.to_string(),
                })],
            };
            a.changes = smallvec![change];
            a.dirty = structural(*g);
            a.touched.push(any(*g));
        }
        GraphCommand::UnexposeParam { graph: g, key } => {
            let path = graph_path(*g).key("exposed").key(key.as_str());
            let gr = graph_ref(doc, *g)?;
            let (i, _, ep) = gr
                .exposed
                .get_full(key.as_str())
                .ok_or_else(|| ValidationReason::NoSuchPath { path: path.clone() })?;
            let old = view::to_json(ep, &path)?;
            let before = gr.exposed.len();
            graph_mut(doc, *g)?.exposed.shift_remove(key.as_str());
            let change = member_change(graph_path(*g).key("exposed"), key, before, before - 1);
            a.inverse = smallvec![Command::Graph(GraphCommand::ExposeParam {
                graph: *g,
                param: old,
                index: Some(idx(i)),
            })];
            a.changes = smallvec![change];
            a.dirty = structural(*g);
            a.touched.push(any(*g));
        }
        GraphCommand::GroupIntoSubgraph {
            graph: g,
            nodes,
            host,
            name,
        } => {
            if !cx.replay && name.len() > uidx(cx.limits.max_string_bytes) {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_string_bytes".into(),
                });
            }
            let (host_id, generated) = match host {
                Some(h) => (*h, false),
                None => (cx.id_gen.next(), true),
            };
            ensure_new(doc, host_id)?;
            let new = group(graph_ref(doc, *g)?, nodes, host_id, name)?;
            replace_whole(doc, *g, new, &mut a)?;
            if generated {
                a.created.push(any(host_id));
                a.forward = Some(Command::Graph(GraphCommand::GroupIntoSubgraph {
                    graph: *g,
                    nodes: nodes.clone(),
                    host: Some(host_id),
                    name: name.clone(),
                }));
            }
        }
        GraphCommand::ExplodeSubgraph { graph: g, node: n } => {
            subgraph_node(doc, *g, *n)?;
            let gr = graph_ref(doc, *g)?;
            let (new, diags) =
                inline_subgraph(gr, *n, &resolver(doc)).map_err(|d| invariant(d.message))?;
            cx.warnings.extend(diags);
            replace_whole(doc, *g, new, &mut a)?;
        }
        GraphCommand::SavePreset {
            graph: g,
            preset,
            index,
        } => {
            graph_ref(doc, *g)?;
            check_strings(preset, cx)?;
            let mut v = preset.clone();
            let base = graph_path(*g).key("presets");
            let obj = object(&mut v, &base)?;
            let (id, generated): (PresetId, bool) = take_id(obj, cx, &base)?;
            let path = base.clone().key(id.to_string());
            let mut p: GraphPreset = decode_entity(v, &path)?;
            let gr = graph_ref(doc, *g)?;
            if gr.presets.contains_key(&id) {
                return Err(ValidationReason::DuplicateId { id: any(id) });
            }
            let captured = p.values.is_empty();
            if captured {
                p.values = capture(gr, &p.scope);
            }
            let len = gr.presets.len();
            let at = match index {
                Some(i) if uidx(*i) > len => return Err(out_of_range(*i, len)),
                Some(i) => uidx(*i),
                None => len,
            };
            if generated || captured {
                a.forward = Some(Command::Graph(GraphCommand::SavePreset {
                    graph: *g,
                    preset: view::to_json(&p, &path)?,
                    index: *index,
                }));
            }
            if generated {
                a.created.push(any(id));
            }
            graph_mut(doc, *g)?.presets.shift_insert(at, id, p);
            a.inverse = smallvec![Command::Graph(GraphCommand::DeletePreset {
                graph: *g,
                preset: id,
            })];
            a.changes = smallvec![member_change(base, &id.to_string(), len, len + 1)];
            // Presets are stored data: saving one needs no compile (02 §4.7).
            a.dirty = DirtySet::default();
            a.touched.push(any(*g));
        }
        GraphCommand::DeletePreset {
            graph: g,
            preset: id,
        } => {
            let path = graph_path(*g).key("presets").key(id.to_string());
            let gr = graph_ref(doc, *g)?;
            let (i, _, p) = gr.presets.get_full(id).ok_or_else(|| dangling(*id))?;
            let old = view::to_json(p, &path)?;
            let before = gr.presets.len();
            graph_mut(doc, *g)?.presets.shift_remove(id);
            let change = member_change(
                graph_path(*g).key("presets"),
                &id.to_string(),
                before,
                before - 1,
            );
            a.inverse = smallvec![Command::Graph(GraphCommand::SavePreset {
                graph: *g,
                preset: old,
                index: Some(idx(i)),
            })];
            a.changes = smallvec![change];
            a.touched.push(any(*g));
        }
        GraphCommand::RecallPreset {
            graph: g,
            preset: id,
        } => {
            let gr = graph_ref(doc, *g)?;
            let p = gr.presets.get(id).ok_or_else(|| dangling(*id))?;
            let writes: Vec<_> = p.values.iter().flat_map(|pv| writes_of(gr, pv)).collect();
            return write_params(doc, *g, writes, cx);
        }
        GraphCommand::ApplyNodePreset {
            graph: g,
            node: n,
            values,
        } => {
            graph_ref(doc, *g)?
                .nodes
                .get(n)
                .ok_or_else(|| dangling(*n))?;
            let writes = values
                .iter()
                .map(|(k, v)| (*n, k.clone(), v.clone()))
                .collect();
            return write_params(doc, *g, writes, cx);
        }
        GraphCommand::SetShaderSource {
            graph: g,
            node: n,
            source,
            params,
        } => {
            let path = node_path(*g, *n);
            let node = graph_ref(doc, *g)?
                .nodes
                .get(n)
                .ok_or_else(|| dangling(*n))?;
            if !node.ty.0.starts_with(SHADER_TYPE_PREFIX) {
                return Err(type_mismatch(
                    path.key("ty"),
                    format!("{} is not a shader node", node.ty.0),
                ));
            }
            let source_key = ParamKey(SHADER_SOURCE_PARAM.into());
            let old = node
                .params
                .get(&source_key)
                .and_then(|v| v.0.as_str())
                .map(str::to_owned)
                .ok_or_else(|| type_mismatch(path.clone(), "the shader node has no source"))?;
            // The full previous params (other than the source): the exact inverse.
            let old_params: serde_json::Map<String, Value> = node
                .params
                .iter()
                .filter(|(k, _)| **k != source_key)
                .map(|(k, v)| (k.0.to_string(), v.0.clone()))
                .collect();
            let src_value = Value::from(source.as_str());
            check_strings(&src_value, cx)?;
            // The last good source stays in the document when the new one does not validate
            // (02 §10.4: the node keeps rendering it).
            let ty = cx.catalog.prepare_shader(source).map_err(|m| {
                type_mismatch(path.clone().key("params").key(SHADER_SOURCE_PARAM), m)
            })?;
            let params_path = path.clone().key("params");
            let new_params: Vec<(String, Value)> = match params {
                // Exact: every value must be valid for the new declarations.
                Some(map) => {
                    let mut out = Vec::with_capacity(map.len());
                    for (k, v) in map {
                        check_strings(v, cx)?;
                        let stored = cx
                            .catalog
                            .check_param(&ty, k, v)
                            .map_err(|e| {
                                type_mismatch(params_path.clone().key(k), format!("{e:?}"))
                            })?
                            .stored;
                        out.push((k.clone(), stored));
                    }
                    out
                }
                // Reconcile (M1c-B1 §6): keep what the new source still declares with a valid
                // value; everything else reads its default.
                None => old_params
                    .iter()
                    .filter_map(|(k, v)| {
                        cx.catalog
                            .check_param(&ty, k, v)
                            .ok()
                            .map(|c| (k.clone(), c.stored))
                    })
                    .collect(),
            };
            if let Some(node) = graph_mut(doc, *g)?.nodes.get_mut(n) {
                node.ty = NodeTypeRef(ty.into());
                node.params.clear();
                node.params.insert(source_key, ParamValue(src_value));
                for (k, v) in new_params {
                    node.params.insert(ParamKey(k.into()), ParamValue(v));
                }
            }
            a.inverse = smallvec![Command::Graph(GraphCommand::SetShaderSource {
                graph: *g,
                node: *n,
                source: old,
                params: Some(old_params),
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = structural(*g);
            a.touched.push(any(*n));
        }
        _ => {
            return Err(invariant("not a subgraph, preset or shader command"));
        }
    }
    Ok(a)
}
