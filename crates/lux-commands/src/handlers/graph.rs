//! Graph commands (02 §4.7, M1a subset): graphs, nodes, edges, params, positions and bypass,
//! with exact inverses (node and edge order included) and the dirt of 02 §4.7: live param
//! edits take the value-only fast path, structural edits recompile the graph, moves are
//! UI-only.

use std::collections::BTreeSet;

use lux_core::id::{EdgeId, GraphId, NodeId};
use lux_model::doc::graph::{
    Edge, Graph, NodeInstance, ParamKey, ParamValue, PortKey, SubgraphRef,
};
use lux_model::schema::SchemaTag;
use lux_model::{DirtyClass, DirtySet, Document};
use serde_json::Value;
use smallvec::{SmallVec, smallvec};
use smol_str::SmolStr;

use super::fail;
use super::set::same_value;
use super::subgraph::type_mismatch;
use super::util::{
    CLAMPED, check_strings, coalesce_key, ensure_new, id_occurrences, idx, object, out_of_range,
    take_id, uidx,
};
use crate::command::{Command, GraphCommand, GraphEdit, GraphOrder, NodeMove};
use crate::handler::{
    Applied, ApplyCx, Change, CmdError, CommandHandler, ParamCheckError, ValidationReason,
};
use crate::json;
use crate::path::{DocPath, Seg};
use crate::schema::{self, any};
use crate::undo::CoalesceKind;
use crate::view;

/// Handler of [`Command::Graph`].
#[derive(Copy, Clone, Debug, Default)]
pub struct GraphHandler;

impl CommandHandler for GraphHandler {
    type Cmd = GraphEdit;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &GraphEdit,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        if cmd.at.is_empty() {
            return apply_graph(doc, &cmd.cmd, cx).map_err(fail);
        }
        apply_graph_at(doc, cmd, cx).map_err(fail)
    }
}

/// The document graph a [`GraphCommand`] names (`None` for `add_graph` / `replace_graph`,
/// whose graph travels in the payload).
pub(crate) const fn command_graph(cmd: &GraphCommand) -> Option<GraphId> {
    match cmd {
        GraphCommand::AddGraph { .. } | GraphCommand::ReplaceGraph { .. } => None,
        GraphCommand::RemoveGraph { graph }
        | GraphCommand::AddNode { graph, .. }
        | GraphCommand::RemoveNode { graph, .. }
        | GraphCommand::RemoveNodes { graph, .. }
        | GraphCommand::Connect { graph, .. }
        | GraphCommand::Disconnect { graph, .. }
        | GraphCommand::SetParam { graph, .. }
        | GraphCommand::MoveNodes { graph, .. }
        | GraphCommand::SetBypass { graph, .. }
        | GraphCommand::SetSubgraph { graph, .. }
        | GraphCommand::ExposeParam { graph, .. }
        | GraphCommand::UnexposeParam { graph, .. }
        | GraphCommand::GroupIntoSubgraph { graph, .. }
        | GraphCommand::ExplodeSubgraph { graph, .. }
        | GraphCommand::SavePreset { graph, .. }
        | GraphCommand::DeletePreset { graph, .. }
        | GraphCommand::RecallPreset { graph, .. }
        | GraphCommand::ApplyNodePreset { graph, .. }
        | GraphCommand::SetShaderSource { graph, .. }
        | GraphCommand::AddShaderNode { graph, .. }
        | GraphCommand::MaterializeConverter { graph, .. } => Some(*graph),
    }
}

/// The id member of a `replace_graph` payload.
fn payload_graph_id(v: &Value) -> Result<GraphId, ValidationReason> {
    let base = DocPath::root().key("graphs").key("id");
    v.get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| type_mismatch(base.clone(), "ReplaceGraph needs the id of the graph"))?
        .parse()
        .map_err(|_| type_mismatch(base, "expected a ULID string"))
}

/// Ids (nodes and edges) of `graph` and every inline graph inside it, except the subtree at
/// `skip` (a host chain relative to `graph`, or `None` to keep everything).
fn collect_ids(graph: &Graph, skip: Option<&[NodeId]>, out: &mut BTreeSet<u128>) {
    out.extend(graph.nodes.keys().map(|k| k.to_u128()));
    out.extend(graph.edges.keys().map(|k| k.to_u128()));
    for (id, n) in &graph.nodes {
        let Some(SubgraphRef::Inline(inner)) = &n.subgraph else {
            continue;
        };
        match skip {
            Some([first]) if first == id => {}
            Some([first, rest @ ..]) if first == id => collect_ids(inner, Some(rest), out),
            _ => collect_ids(inner, None, out),
        }
    }
}

/// Re-addressing of a scoped apply (M1c-C1 X1): the inline graph at `at` inside document graph
/// `graph` was applied as if it were document graph `graph` itself.
struct Scope<'a> {
    graph: GraphId,
    at: &'a [NodeId],
    inner_id: GraphId,
}

impl Scope<'_> {
    /// `/graphs/{graph}/…` → the same member under the inline graph.
    fn path(&self, p: &DocPath) -> DocPath {
        match p.segs() {
            [Seg::Key(k), Seg::Key(g), rest @ ..]
                if k == "graphs" && *g == self.graph.to_string() =>
            {
                let mut segs = view::graph_path_at(self.graph, self.at).segs().to_vec();
                segs.extend_from_slice(rest);
                DocPath::from_segs(segs)
            }
            _ => p.clone(),
        }
    }

    fn change(&self, c: Change) -> Change {
        match c {
            Change::Upsert { path } => Change::Upsert {
                path: self.path(&path),
            },
            Change::Add { path } => Change::Add {
                path: self.path(&path),
            },
            Change::Remove { path } => Change::Remove {
                path: self.path(&path),
            },
            Change::ListInsert { list, index } => Change::ListInsert {
                list: self.path(&list),
                index,
            },
            Change::ListRemove { list, index } => Change::ListRemove {
                list: self.path(&list),
                index,
            },
            Change::ListMove { list, from, to } => Change::ListMove {
                list: self.path(&list),
                from,
                to,
            },
        }
    }

    /// A command produced by the scoped apply, addressed back to the inline graph.
    fn command(&self, c: Command) -> Command {
        match c {
            Command::Graph(GraphEdit { at, cmd }) if at.is_empty() => {
                let cmd = match cmd {
                    GraphCommand::ReplaceGraph { mut graph, order } => {
                        if let Some(obj) = graph.as_object_mut() {
                            obj.insert("id".into(), Value::String(self.inner_id.to_string()));
                        }
                        GraphCommand::ReplaceGraph { graph, order }
                    }
                    other => other,
                };
                Command::Graph(GraphEdit::at(self.at.to_vec(), cmd))
            }
            Command::Set(mut s) => {
                s.path = self.path(&s.path);
                Command::Set(s)
            }
            other => other,
        }
    }

    fn reason(&self, r: ValidationReason) -> ValidationReason {
        match r {
            ValidationReason::NoSuchPath { path } => ValidationReason::NoSuchPath {
                path: self.path(&path),
            },
            ValidationReason::DuplicateName { path, other } => ValidationReason::DuplicateName {
                path: self.path(&path),
                other,
            },
            ValidationReason::TypeMismatch { path, message } => ValidationReason::TypeMismatch {
                path: self.path(&path),
                message,
            },
            ValidationReason::OutOfRange { path } => ValidationReason::OutOfRange {
                path: self.path(&path),
            },
            ValidationReason::ExpectFailed { path } => ValidationReason::ExpectFailed {
                path: self.path(&path),
            },
            ValidationReason::ReadOnly { path } => ValidationReason::ReadOnly {
                path: self.path(&path),
            },
            other => other,
        }
    }

    /// A slot path of the scoped apply (`…/nodes/{n}/params/{key}` with `n` as if the inline
    /// graph were the document graph) → the runtime path of the expanded inner node.
    fn slot(&self, p: &lux_model::ParamPath) -> Option<lux_model::ParamPath> {
        let s = p.as_str();
        let i = s.rfind("/nodes/")? + "/nodes/".len();
        let j = i + s[i..].find('/')?;
        let node: NodeId = s[i..j].parse().ok()?;
        let id = lux_model::doc::subgraph::runtime_node_id(self.at, node);
        lux_model::ParamPath::new(&format!("{}{id}{}", &s[..i], &s[j..])).ok()
    }
}

/// A graph command inside an inline subgraph (M1c-C1 X1, [`GraphEdit::at`]).
///
/// The inline graph is applied *as if it were* the document graph (the same handlers, the same
/// validation, the same inverses), then everything the apply produced is re-addressed to the
/// inline graph: changes and error paths move under
/// `/graphs/{g}/nodes/{h1}/subgraph/Inline/…`, the forward command and every inverse carry the
/// same `at`, live slot paths name the expanded node (`runtime_node_id`) and coalescing keys
/// include the chain. The outermost graph's dirt is reported (the inline graph's instances are
/// those of the document graph; unchanged inner nodes keep their derived ids, so their state and
/// cached kernels carry over). On failure the document is unchanged.
fn apply_graph_at(
    doc: &mut Document,
    cmd: &GraphEdit,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let at = cmd.at.as_slice();
    let mut scoped = cmd.cmd.clone();
    let g = match &mut scoped {
        GraphCommand::AddGraph { .. } | GraphCommand::RemoveGraph { .. } => {
            return Err(type_mismatch(
                DocPath::root().key("graphs"),
                "add_graph and remove_graph address document graphs (`at` must be empty)",
            ));
        }
        GraphCommand::ReplaceGraph { graph, .. } => {
            // `graph` names the inline graph: find the document graph holding it at `at`.
            let inner = payload_graph_id(graph)?;
            let g = doc
                .graphs
                .keys()
                .copied()
                .find(|g| view::graph_at(doc, *g, at).is_ok_and(|x| x.id == inner))
                .ok_or(ValidationReason::DanglingId { id: inner.cast() })?;
            if let Some(obj) = graph.as_object_mut() {
                obj.insert("id".into(), Value::String(g.to_string()));
            }
            g
        }
        other => command_graph(other).ok_or_else(|| {
            type_mismatch(DocPath::root().key("graphs"), "the command names no graph")
        })?,
    };
    let inner = view::graph_at(doc, g, at)?;
    let scope = Scope {
        graph: g,
        at,
        inner_id: inner.id,
    };
    let mut scratch = inner.clone();
    scratch.id = g;
    let mut outside = BTreeSet::new();
    collect_ids(graph_ref(doc, g)?, Some(at), &mut outside);
    let mut before = BTreeSet::new();
    collect_ids(inner, None, &mut before);
    let warnings_from = cx.warnings.len();

    // Swap the inline graph in as document graph `g` (same position in the graph order), apply,
    // and swap the outer graph back whatever the outcome.
    let slot = doc
        .graphs
        .get_mut(&g)
        .ok_or(ValidationReason::DanglingId { id: g.cast() })?;
    let outer = std::mem::replace(slot, std::sync::Arc::new(scratch));
    let result = apply_graph(doc, &scoped, cx);
    let applied_graph = match doc.graphs.get_mut(&g) {
        Some(slot) => std::mem::replace(slot, outer),
        None => {
            // A scoped command never removes its graph (remove_graph is rejected above).
            doc.graphs.insert(g, outer);
            return Err(ValidationReason::Invariant {
                message: "the inline graph vanished while it was edited".into(),
            });
        }
    };
    for w in &mut cx.warnings[warnings_from..] {
        if let Some(t) = &w.target
            && let Ok(p) = t.parse::<DocPath>()
        {
            w.target = Some(scope.path(&p).to_string());
        }
    }
    let mut a = result.map_err(|r| scope.reason(r))?;

    let mut new_inner = std::sync::Arc::unwrap_or_clone(applied_graph);
    new_inner.id = scope.inner_id;
    // D2 inside the document graph: ids new to the inline graph must not name a node or edge
    // elsewhere in it (the rest of the document was checked by the scoped apply).
    let mut after = BTreeSet::new();
    collect_ids(&new_inner, None, &mut after);
    if let Some(dup) = after.difference(&before).find(|u| outside.contains(*u)) {
        return Err(ValidationReason::DuplicateId {
            id: lux_core::Id::from_u128(*dup),
        });
    }
    let exposed_targets: BTreeSet<(NodeId, String)> = new_inner
        .exposed
        .values()
        .flat_map(|ep| ep.targets.iter())
        .map(|t| (t.node, t.param.0.to_string()))
        .collect();
    *view::graph_at_mut(doc, g, at)? = new_inner;

    a.forward = a.forward.map(|f| scope.command(f));
    a.inverse = a.inverse.into_iter().map(|c| scope.command(c)).collect();
    a.changes = a.changes.into_iter().map(|c| scope.change(c)).collect();
    if let Some(k) = &mut a.coalesce_key {
        let mut h = k.target.to_le_bytes().to_vec();
        for host in at {
            h.extend_from_slice(&host.to_u128().to_le_bytes());
        }
        k.target = json::fnv1a64(&h);
    }
    // Live values: the slot of an inner node is its expanded path. A param an exposed param of
    // the inline graph writes is overridden by the host at expansion, so its stored value has no
    // slot of its own: that edit recompiles (a structural no-op) instead.
    if !a.dirty.value_updates.is_empty() {
        let overridden = match &cmd.cmd {
            GraphCommand::SetParam { node, param, .. } => {
                exposed_targets.contains(&(*node, param.clone()))
            }
            _ => false,
        };
        let mapped: Option<Vec<_>> = a
            .dirty
            .value_updates
            .iter()
            .map(|(p, v)| scope.slot(p).map(|p| (p, v.clone())))
            .collect();
        match mapped {
            Some(m) if !overridden => a.dirty.value_updates = m,
            _ => a.dirty = structural(g),
        }
    }
    Ok(a)
}

pub(super) fn graph_path(g: GraphId) -> DocPath {
    DocPath::root().key("graphs").key(g.to_string())
}
pub(super) fn node_path(g: GraphId, n: NodeId) -> DocPath {
    graph_path(g).key("nodes").key(n.to_string())
}
pub(super) fn edge_path(g: GraphId, e: EdgeId) -> DocPath {
    graph_path(g).key("edges").key(e.to_string())
}

pub(super) fn dangling<T>(id: lux_core::Id<T>) -> ValidationReason {
    ValidationReason::DanglingId { id: id.cast() }
}

pub(super) fn graph_ref(doc: &Document, g: GraphId) -> Result<&Graph, ValidationReason> {
    doc.graphs
        .get(&g)
        .map(AsRef::as_ref)
        .ok_or_else(|| dangling(g))
}

pub(super) fn graph_mut(doc: &mut Document, g: GraphId) -> Result<&mut Graph, ValidationReason> {
    view::graph_mut(doc, g).ok_or_else(|| dangling(g))
}

pub(super) fn structural(g: GraphId) -> DirtySet {
    let mut d = schema::graph_dirt(g);
    d.classes |= DirtyClass::PARAM_TABLE;
    d
}

/// Decode an entity payload with the "requested ⊆ stored" check.
pub(super) fn decode_entity<T: serde::Serialize + serde::de::DeserializeOwned>(
    v: Value,
    path: &DocPath,
) -> Result<T, ValidationReason> {
    let t: T = view::from_json(v.clone(), path)?;
    let stored = view::to_json(&t, path)?;
    if !json::subsumes(&v, &stored) {
        return Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message: "the payload has members or a shape the schema does not have".into(),
        });
    }
    Ok(t)
}

pub(super) fn valid_param_key(k: &str) -> bool {
    !k.is_empty()
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validate (and clamp, L3) the params of a new node against the catalog; returns the node
/// with stored values normalized. Skipped in replay.
fn check_node(
    node: &mut NodeInstance,
    path: &DocPath,
    cx: &mut ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    if cx.replay {
        return Ok(());
    }
    if node
        .ty
        .0
        .starts_with(lux_model::doc::graph::SHADER_TYPE_PREFIX)
    {
        super::subgraph::prepare_shader_node(node, path, cx)?;
    }
    if !cx.catalog.has_type(&node.ty.0) {
        return Err(ValidationReason::UnknownNodeType {
            type_id: node.ty.0.to_string(),
        });
    }
    let ty = node.ty.0.clone();
    for (k, v) in &mut node.params {
        let ppath = path.clone().key("params").key(k.0.as_str());
        let checked = check_param_value(cx, &ty, &k.0, &v.0, &ppath)?;
        v.0 = checked.0;
    }
    Ok(())
}

/// Catalog check with error mapping and the L3 policy. Returns `(stored, live)`.
pub(super) fn check_param_value(
    cx: &mut ApplyCx<'_>,
    ty: &str,
    key: &str,
    value: &Value,
    path: &DocPath,
) -> Result<(Value, Option<Value>), ValidationReason> {
    match cx.catalog.check_param(ty, key, value) {
        Ok(c) => {
            if c.clamped {
                if cx.strict {
                    return Err(ValidationReason::OutOfRange { path: path.clone() });
                }
                cx.warnings.push(
                    lux_core::Diagnostic::warning(
                        CLAMPED,
                        format!("value {value} is out of range for {key:?} and was clamped"),
                    )
                    .with_target(path.to_string()),
                );
            }
            Ok((c.stored, c.live))
        }
        Err(ParamCheckError::UnknownType) => Err(ValidationReason::UnknownNodeType {
            type_id: ty.to_owned(),
        }),
        Err(ParamCheckError::UnknownParam) => {
            Err(ValidationReason::NoSuchPath { path: path.clone() })
        }
        Err(ParamCheckError::Invalid(message)) => Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message,
        }),
    }
}

/// Set (`Some`) or reset to default (`None`) node param `key` (02 §4.7 `SetParam`; also the
/// target of a generic `Set` on `/graphs/{g}/nodes/{n}/params/{key}`).
pub(crate) fn set_param(
    doc: &mut Document,
    g: GraphId,
    n: NodeId,
    key: &str,
    value: Option<&Value>,
    expect: Option<&Value>,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let path = node_path(g, n).key("params").key(key);
    let node = graph_ref(doc, g)?
        .nodes
        .get(&n)
        .ok_or_else(|| ValidationReason::NoSuchPath { path: path.clone() })?;
    if !valid_param_key(key) {
        return Err(ValidationReason::NoSuchPath { path });
    }
    let ty = node.ty.0.clone();
    // A subgraph node's params (other than its `graph` link) are the exposed params of its
    // content (02 §4.3).
    if ty == lux_model::doc::graph::SUBGRAPH_NODE && key != "graph" {
        return super::subgraph::set_exposed(doc, g, n, key, value, expect, cx);
    }
    let pkey = ParamKey(SmolStr::new(key));
    let old = node.params.get(&pkey).map(|v| v.0.clone());
    if let Some(expect) = expect {
        let current = old
            .clone()
            .or_else(|| cx.catalog.param_default(&ty, key))
            .unwrap_or(Value::Null);
        if !same_value(expect, &current) {
            return Err(ValidationReason::ExpectFailed { path });
        }
    }
    // Validate and classify. In replay, values come from the document's own history and are
    // restored verbatim; the catalog only classifies them (a failure → recompile).
    let (stored, live) = match value {
        Some(v) => {
            check_strings(v, cx)?;
            if cx.replay {
                let live = cx
                    .catalog
                    .check_param(&ty, key, v)
                    .ok()
                    .and_then(|c| c.live);
                (Some(v.clone()), live)
            } else {
                let (s, l) = check_param_value(cx, &ty, key, v, &path)?;
                (Some(s), l)
            }
        }
        None => {
            if old.is_none() {
                // Already at its default: nothing to do (but still validate the key).
                if !cx.replay && cx.catalog.param_default(&ty, key).is_none() {
                    return Err(ValidationReason::NoSuchPath { path });
                }
                return Ok(Applied {
                    touched: smallvec![any(n)],
                    ..Applied::default()
                });
            }
            // Reset: the live value is the default's slot encoding.
            let live = cx
                .catalog
                .param_default(&ty, key)
                .and_then(|d| cx.catalog.check_param(&ty, key, &d).ok())
                .and_then(|c| c.live);
            (None, live)
        }
    };
    let gr = graph_mut(doc, g)?;
    let node = gr
        .nodes
        .get_mut(&n)
        .ok_or_else(|| ValidationReason::NoSuchPath { path: path.clone() })?;
    // `stored == None` only when a stored value exists (the no-op reset returned above).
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
    let dirty = match live {
        Some(v) => {
            let mut d = DirtySet {
                classes: DirtyClass::VALUE_ONLY,
                ..DirtySet::default()
            };
            for p in schema::node_param_paths(doc, g, n, key) {
                d.value_updates.push((p, v.clone()));
            }
            d
        }
        None => schema::graph_dirt(g),
    };
    Ok(Applied {
        forward: None,
        inverse: smallvec![Command::graph(GraphCommand::SetParam {
            graph: g,
            node: n,
            param: key.to_owned(),
            value: old,
        })],
        dirty,
        changes: smallvec![change],
        created: smallvec![],
        coalesce_key: Some(coalesce_key(cx, CoalesceKind::SetValue, [&path])),
        touched: smallvec![any(n)],
    })
}

/// D2 for the node and edge ids of a graph payload: new ids must not exist anywhere else.
/// `allowed` are ids the replaced graph already held.
pub(super) fn check_graph_ids(
    doc: &Document,
    g: &Graph,
    allowed: &BTreeSet<u128>,
) -> Result<(), ValidationReason> {
    let ids = g
        .nodes
        .keys()
        .map(|k| k.to_u128())
        .chain(g.edges.keys().map(|k| k.to_u128()));
    let mut seen = BTreeSet::new();
    for u in ids {
        let id = lux_core::Id::<()>::from_u128(u);
        if !seen.insert(u) || (!allowed.contains(&u) && id_occurrences(doc, id) > 0) {
            return Err(ValidationReason::DuplicateId { id });
        }
    }
    for (k, n) in &g.nodes {
        if n.id != *k {
            return Err(ValidationReason::TypeMismatch {
                path: node_path(g.id, *k).key("id"),
                message: "node id differs from its key".into(),
            });
        }
    }
    for (k, e) in &g.edges {
        if e.id != *k {
            return Err(ValidationReason::TypeMismatch {
                path: edge_path(g.id, *k).key("id"),
                message: "edge id differs from its key".into(),
            });
        }
    }
    Ok(())
}

/// Decode and validate a whole-graph payload (AddGraph / ReplaceGraph).
fn decode_graph(
    doc: &Document,
    v: &mut Value,
    cx: &mut ApplyCx<'_>,
    allowed: &BTreeSet<u128>,
    require_id: Option<GraphId>,
) -> Result<(Graph, bool), ValidationReason> {
    let base = DocPath::root().key("graphs");
    let obj = object(v, &base)?;
    let (id, generated): (GraphId, bool) = take_id(obj, cx, &base)?;
    if let Some(r) = require_id
        && r != id
    {
        return Err(ValidationReason::ReadOnly {
            path: graph_path(r).key("id"),
        });
    }
    if !obj.contains_key("schema") {
        let tag = view::to_json(&SchemaTag::new("luxgraph/graph", 1, 0, 0), &base)?;
        obj.insert("schema".into(), tag);
    }
    check_strings(v, cx)?;
    let path = graph_path(id);
    let mut g: Graph = decode_entity(v.clone(), &path)?;
    if !cx.replay && g.nodes.len() > uidx(cx.limits.max_nodes_per_graph) {
        return Err(ValidationReason::LimitExceeded {
            limit: "max_nodes_per_graph".into(),
        });
    }
    check_graph_ids(doc, &g, allowed)?;
    let gid = g.id;
    for (nid, node) in &mut g.nodes {
        check_node(node, &node_path(gid, *nid), cx)?;
    }
    for e in g.edges.values() {
        check_edge_shape(e, &edge_path(gid, e.id))?;
    }
    Ok((g, generated))
}

fn check_edge_shape(e: &Edge, path: &DocPath) -> Result<(), ValidationReason> {
    if !matches!(e.from.port, PortKey::Out(_)) {
        return Err(ValidationReason::TypeMismatch {
            path: path.clone().key("from"),
            message: "an edge starts at an output port".into(),
        });
    }
    if matches!(e.to.port, PortKey::Out(_)) {
        return Err(ValidationReason::TypeMismatch {
            path: path.clone().key("to"),
            message: "an edge ends at an input or param port".into(),
        });
    }
    Ok(())
}

pub(super) fn ids_of(g: &Graph) -> impl Iterator<Item = crate::envelope::AnyId> + '_ {
    std::iter::once(any(g.id))
        .chain(g.nodes.keys().map(|k| any(*k)))
        .chain(g.edges.keys().map(|k| any(*k)))
}

/// Remove node `n` and its incident edges; returns the inverse commands (in apply order).
fn remove_node(
    doc: &mut Document,
    g: GraphId,
    n: NodeId,
    a: &mut Applied,
) -> Result<SmallVec<[Command; 1]>, ValidationReason> {
    let gr = graph_ref(doc, g)?;
    let node_idx = gr.nodes.get_index_of(&n).ok_or_else(|| dangling(n))?;
    let node_json = view::to_json(&gr.nodes[node_idx], &node_path(g, n))?;
    let incident: Vec<(usize, EdgeId)> = gr
        .edges
        .iter()
        .enumerate()
        .filter(|(_, (_, e))| e.from.node == n || e.to.node == n)
        .map(|(i, (id, _))| (i, *id))
        .collect();
    let mut edge_json = Vec::with_capacity(incident.len());
    for (i, eid) in &incident {
        edge_json.push((*i, view::to_json(&gr.edges[*i], &edge_path(g, *eid))?));
    }
    let gr = graph_mut(doc, g)?;
    // Remove edges highest index first so the captured indices stay valid.
    for (_, eid) in incident.iter().rev() {
        gr.edges.shift_remove(eid);
        a.changes.push(Change::Remove {
            path: edge_path(g, *eid),
        });
        a.touched.push(any(*eid));
    }
    gr.nodes.shift_remove(&n);
    a.changes.push(Change::Remove {
        path: node_path(g, n),
    });
    a.touched.push(any(n));
    let mut inverse: SmallVec<[Command; 1]> = smallvec![Command::graph(GraphCommand::AddNode {
        graph: g,
        node: node_json,
        index: Some(idx(node_idx)),
    })];
    // Ascending original index restores the original edge order.
    for (i, e) in edge_json {
        inverse.push(Command::graph(GraphCommand::Connect {
            graph: g,
            edge: e,
            index: Some(idx(i)),
        }));
    }
    Ok(inverse)
}

/// Horizontal room (canvas units) one materialized converter card needs between two nodes: a
/// node card plus a gap, so the cards never overlap their neighbours.
const MATERIALIZE_SPACING: f32 = 240.0;
/// How far below the lower endpoint a cramped chain is laid out (a card with its thumbnail and
/// a few param rows).
const MATERIALIZE_DROP: f32 = 320.0;

/// Canvas positions (UI only) of `count` materialized converter nodes between the endpoint
/// node positions `from` and `to`: evenly spaced on the line between them when they are far
/// enough apart, else on a row below both, centred under the wire, so a converter between two
/// adjacent cards never lands on top of them.
fn materialized_positions(from: [f32; 2], to: [f32; 2], count: usize) -> Vec<[f32; 2]> {
    #[allow(clippy::cast_precision_loss)]
    let slots = (count + 1) as f32;
    let room = (to[0] - from[0]).abs() >= MATERIALIZE_SPACING * slots;
    (0..count)
        .map(|k| {
            #[allow(clippy::cast_precision_loss)]
            let i = (k + 1) as f32;
            let t = i / slots;
            if room {
                [
                    from[0] + (to[0] - from[0]) * t,
                    from[1] + (to[1] - from[1]) * t,
                ]
            } else {
                // A row centred under the wire's midpoint, one card spacing apart.
                let mid = f32::midpoint(from[0], to[0]);
                [
                    mid + MATERIALIZE_SPACING * (i - f32::midpoint(slots, 0.0)),
                    from[1].max(to[1]) + MATERIALIZE_DROP,
                ]
            }
        })
        .collect()
}

/// `materialize_converter` (02 §4.7, M1c-C1 X2): replace edge `edge` by the converter chain
/// the compiler would insert for it, with the hidden nodes' derived ids (their state survives).
/// The nodes and chain edges are appended, so the inverse (`remove_nodes`, then `connect` of the
/// old edge at its old index) restores the exact node and edge order.
fn materialize(
    doc: &mut Document,
    g: GraphId,
    edge: EdgeId,
    cx: &mut ApplyCx<'_>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let gr = graph_ref(doc, g)?;
    let index = gr.edges.get_index_of(&edge).ok_or_else(|| dangling(edge))?;
    let path = edge_path(g, edge);
    let chain = cx
        .catalog
        .materialize_converter(gr, edge)
        .map_err(|m| type_mismatch(path.clone(), m))?;
    if chain.nodes.is_empty() {
        return Err(type_mismatch(path, "the edge needs no converter node"));
    }
    if !cx.replay && gr.nodes.len() + chain.nodes.len() > uidx(cx.limits.max_nodes_per_graph) {
        return Err(ValidationReason::LimitExceeded {
            limit: "max_nodes_per_graph".into(),
        });
    }
    for id in chain
        .nodes
        .iter()
        .map(|n| any(n.id))
        .chain(chain.edges.iter().map(|e| any(e.id)))
    {
        // Materialized before (or a colliding id): the derived ids must be new.
        ensure_new(doc, id)?;
    }
    let old = &gr.edges[index];
    let old_json = view::to_json(old, &path)?;
    let pos_of = |n: NodeId| gr.nodes.get(&n).map_or([0.0; 2], |x| x.pos);
    let (from, to) = (pos_of(old.from.node), pos_of(old.to.node));
    let positions = materialized_positions(from, to, chain.nodes.len());
    let mut nodes = chain.nodes;
    for (n, pos) in nodes.iter_mut().zip(positions) {
        n.pos = pos;
    }
    let ids: Vec<NodeId> = nodes.iter().map(|n| n.id).collect();
    let gm = graph_mut(doc, g)?;
    gm.edges.shift_remove(&edge);
    a.changes.push(Change::Remove { path });
    a.touched.push(any(edge));
    for n in nodes {
        a.changes.push(Change::Add {
            path: node_path(g, n.id),
        });
        a.touched.push(any(n.id));
        a.created.push(any(n.id));
        gm.nodes.insert(n.id, n);
    }
    for e in chain.edges {
        a.changes.push(Change::Add {
            path: edge_path(g, e.id),
        });
        a.touched.push(any(e.id));
        gm.edges.insert(e.id, e);
    }
    a.inverse = smallvec![
        Command::graph(GraphCommand::RemoveNodes {
            graph: g,
            nodes: ids,
        }),
        Command::graph(GraphCommand::Connect {
            graph: g,
            edge: old_json,
            index: Some(idx(index)),
        }),
    ];
    a.dirty = structural(g);
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn apply_graph(
    doc: &mut Document,
    cmd: &GraphCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        GraphCommand::AddGraph { graph } => {
            let mut v = graph.clone();
            let (g, generated) = decode_graph(doc, &mut v, cx, &BTreeSet::new(), None)?;
            let id = g.id;
            ensure_new(doc, id)?;
            a.touched.extend(ids_of(&g));
            doc.graphs.insert(id, std::sync::Arc::new(g));
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::graph(GraphCommand::AddGraph { graph: v }));
            }
            a.inverse = smallvec![Command::graph(GraphCommand::RemoveGraph { graph: id })];
            a.changes = smallvec![Change::Add {
                path: graph_path(id)
            }];
            a.dirty = structural(id);
        }
        GraphCommand::RemoveGraph { graph: id } => {
            let g = graph_ref(doc, *id)?;
            if let Some(t) = doc
                .mixer
                .tracks
                .values()
                .find(|t| t.fixed_clip.as_ref().is_some_and(|fc| fc.graph == *id))
            {
                return Err(ValidationReason::Invariant {
                    message: format!("graph {id} is played by track {}", t.id),
                });
            }
            if let Some(user) = super::subgraph::linked_by(doc, *id) {
                return Err(ValidationReason::Invariant {
                    message: format!("graph {id} is linked by subgraph node {user}"),
                });
            }
            let old = view::to_json(g, &graph_path(*id))?;
            a.touched.extend(ids_of(g));
            doc.graphs.remove(id);
            a.inverse = smallvec![Command::graph(GraphCommand::AddGraph { graph: old })];
            a.changes = smallvec![Change::Remove {
                path: graph_path(*id)
            }];
            a.dirty = structural(*id);
        }
        GraphCommand::ReplaceGraph { graph, order } => {
            let base = DocPath::root().key("graphs");
            let mut v = graph.clone();
            let id: GraphId = match object(&mut v, &base)?.get("id").and_then(Value::as_str) {
                Some(s) => s.parse().map_err(|_| ValidationReason::TypeMismatch {
                    path: base.clone().key("id"),
                    message: "expected a ULID string".into(),
                })?,
                None => {
                    return Err(ValidationReason::TypeMismatch {
                        path: base.key("id"),
                        message: "ReplaceGraph needs the id of the graph to replace".into(),
                    });
                }
            };
            let old_graph = graph_ref(doc, id)?;
            let old = view::to_json(old_graph, &graph_path(id))?;
            let allowed: BTreeSet<u128> = ids_of(old_graph).map(lux_core::Id::to_u128).collect();
            a.touched.extend(ids_of(old_graph));
            let old_order = GraphOrder::of(old_graph);
            let (mut g, _) = decode_graph(doc, &mut v, cx, &allowed, Some(id))?;
            if let Some(order) = order {
                order.apply(&mut g);
            }
            a.touched.extend(ids_of(&g));
            doc.graphs.insert(id, std::sync::Arc::new(g));
            a.inverse = smallvec![Command::graph(GraphCommand::ReplaceGraph {
                graph: old,
                order: Some(old_order),
            })];
            a.changes = smallvec![Change::Upsert {
                path: graph_path(id)
            }];
            a.dirty = structural(id);
        }
        GraphCommand::AddNode {
            graph: g,
            node,
            index,
        } => {
            let len = graph_ref(doc, *g)?.nodes.len();
            if !cx.replay && len >= uidx(cx.limits.max_nodes_per_graph) {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_nodes_per_graph".into(),
                });
            }
            let mut v = node.clone();
            let base = graph_path(*g).key("nodes");
            let obj = object(&mut v, &base)?;
            let (id, generated): (NodeId, bool) = take_id(obj, cx, &base)?;
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let path = node_path(*g, id);
            let mut n: NodeInstance = decode_entity(v.clone(), &path)?;
            check_node(&mut n, &path, cx)?;
            let at = match index {
                Some(i) if uidx(*i) > len => return Err(out_of_range(*i, len)),
                Some(i) => uidx(*i),
                None => len,
            };
            graph_mut(doc, *g)?.nodes.shift_insert(at, id, n);
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::graph(GraphCommand::AddNode {
                    graph: *g,
                    node: v,
                    index: *index,
                }));
            }
            a.inverse = smallvec![Command::graph(GraphCommand::RemoveNode {
                graph: *g,
                node: id
            })];
            a.changes = smallvec![Change::Add { path }];
            a.dirty = structural(*g);
            a.touched.push(any(id));
        }
        GraphCommand::RemoveNode { graph: g, node: n } => {
            a.inverse = remove_node(doc, *g, *n, &mut a)?;
            a.dirty = structural(*g);
        }
        GraphCommand::RemoveNodes { graph: g, nodes } => {
            let mut seen = BTreeSet::new();
            let mut inverse: SmallVec<[Command; 1]> = SmallVec::new();
            for n in nodes {
                if !seen.insert(*n) {
                    continue;
                }
                // Later removals are undone first.
                let mut inv = remove_node(doc, *g, *n, &mut a)?;
                inv.extend(inverse);
                inverse = inv;
            }
            a.inverse = inverse;
            a.dirty = structural(*g);
        }
        GraphCommand::Connect {
            graph: g,
            edge,
            index,
        } => {
            graph_ref(doc, *g)?;
            let mut v = edge.clone();
            let base = graph_path(*g).key("edges");
            let obj = object(&mut v, &base)?;
            let (id, generated): (EdgeId, bool) = take_id(obj, cx, &base)?;
            ensure_new(doc, id)?;
            let path = edge_path(*g, id);
            let e: Edge = decode_entity(v.clone(), &path)?;
            check_edge_shape(&e, &path)?;
            let gr = graph_ref(doc, *g)?;
            for end in [&e.from.node, &e.to.node] {
                if !gr.nodes.contains_key(end) {
                    return Err(dangling(*end));
                }
            }
            // One edge per input (02 §4.1): an existing edge into `to` is replaced.
            let replaced = gr
                .edges
                .iter()
                .enumerate()
                .find(|(_, (_, x))| x.to == e.to)
                .map(|(i, (eid, x))| (i, *eid, view::to_json(x, &edge_path(*g, *eid))));
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::graph(GraphCommand::Disconnect {
                    graph: *g,
                    edge: id
                })];
            if let Some((i, old_id, old_json)) = replaced {
                let old_json = old_json?;
                graph_mut(doc, *g)?.edges.shift_remove(&old_id);
                a.changes.push(Change::Remove {
                    path: edge_path(*g, old_id),
                });
                a.touched.push(any(old_id));
                inverse.push(Command::graph(GraphCommand::Connect {
                    graph: *g,
                    edge: old_json,
                    index: Some(idx(i)),
                }));
            }
            let len = graph_ref(doc, *g)?.edges.len();
            let at = match index {
                Some(i) if uidx(*i) > len => return Err(out_of_range(*i, len)),
                Some(i) => uidx(*i),
                None => len,
            };
            a.touched
                .extend([any(id), any(e.from.node), any(e.to.node)]);
            graph_mut(doc, *g)?.edges.shift_insert(at, id, e);
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::graph(GraphCommand::Connect {
                    graph: *g,
                    edge: v,
                    index: *index,
                }));
            }
            a.changes.push(Change::Add { path });
            a.inverse = inverse;
            a.dirty = schema::graph_dirt(*g);
        }
        GraphCommand::Disconnect { graph: g, edge: id } => {
            let gr = graph_ref(doc, *g)?;
            let i = gr.edges.get_index_of(id).ok_or_else(|| dangling(*id))?;
            let path = edge_path(*g, *id);
            let old = view::to_json(&gr.edges[i], &path)?;
            graph_mut(doc, *g)?.edges.shift_remove(id);
            a.inverse = smallvec![Command::graph(GraphCommand::Connect {
                graph: *g,
                edge: old,
                index: Some(idx(i)),
            })];
            a.changes = smallvec![Change::Remove { path }];
            a.dirty = schema::graph_dirt(*g);
            a.touched.push(any(*id));
        }
        GraphCommand::SetParam {
            graph,
            node,
            param,
            value,
        } => {
            return set_param(doc, *graph, *node, param, value.as_ref(), None, cx);
        }
        GraphCommand::MoveNodes { graph: g, moves } => {
            let gr = graph_ref(doc, *g)?;
            let mut old = Vec::with_capacity(moves.len());
            for m in moves {
                if !m.pos.iter().all(|x| x.is_finite()) {
                    return Err(ValidationReason::TypeMismatch {
                        path: node_path(*g, m.node).key("pos"),
                        message: "positions must be finite".into(),
                    });
                }
                let n = gr.nodes.get(&m.node).ok_or_else(|| dangling(m.node))?;
                old.push(NodeMove {
                    node: m.node,
                    pos: n.pos,
                });
            }
            let gr = graph_mut(doc, *g)?;
            for m in moves {
                if let Some(n) = gr.nodes.get_mut(&m.node) {
                    n.pos = m.pos;
                }
                a.changes.push(Change::Upsert {
                    path: node_path(*g, m.node).key("pos"),
                });
                a.touched.push(any(m.node));
            }
            // Replaying the old positions in reverse restores duplicates correctly.
            old.reverse();
            a.inverse = smallvec![Command::graph(GraphCommand::MoveNodes {
                graph: *g,
                moves: old
            })];
            let mut ids: Vec<String> = moves.iter().map(|m| m.node.to_string()).collect();
            ids.sort_unstable();
            ids.dedup();
            ids.push(g.to_string());
            a.coalesce_key = Some(coalesce_key(cx, CoalesceKind::MoveNode, ids));
        }
        GraphCommand::SetSubgraph { .. }
        | GraphCommand::ExposeParam { .. }
        | GraphCommand::UnexposeParam { .. }
        | GraphCommand::GroupIntoSubgraph { .. }
        | GraphCommand::ExplodeSubgraph { .. }
        | GraphCommand::SavePreset { .. }
        | GraphCommand::DeletePreset { .. }
        | GraphCommand::RecallPreset { .. }
        | GraphCommand::ApplyNodePreset { .. }
        | GraphCommand::SetShaderSource { .. } => {
            return super::subgraph::apply(doc, cmd, cx);
        }
        GraphCommand::MaterializeConverter { graph: g, edge } => {
            materialize(doc, *g, *edge, cx, &mut a)?;
        }
        GraphCommand::AddShaderNode {
            graph: g,
            id,
            source,
            file,
            pos,
            params,
            label,
            index,
        } => {
            let base = graph_path(*g).key("nodes");
            let source = source.as_deref().ok_or_else(|| {
                type_mismatch(
                    base.clone(),
                    "add_shader_node needs `source` (a `file` is read into it by the engine)",
                )
            })?;
            // The engine computes the type from the source (clients never send it).
            let ty = cx
                .catalog
                .prepare_shader(source)
                .map_err(|m| type_mismatch(base.clone(), m))?;
            let mut p = params.clone().unwrap_or_default();
            p.insert(
                lux_model::doc::graph::SHADER_SOURCE_PARAM.to_owned(),
                Value::from(source),
            );
            if let Some(f) = file {
                p.insert("file".to_owned(), Value::from(f.as_str()));
            }
            let mut node = serde_json::json!({ "ty": ty, "pos": pos, "params": p });
            if let Some(id) = id {
                node["id"] = Value::from(id.to_string());
            }
            if let Some(l) = label {
                node["label"] = Value::from(l.as_str());
            }
            // An ordinary AddNode from here on (validation of every param through the catalog,
            // the shader source check, limits); its inverse is RemoveNode.
            // With a generated id the journal records the resolved AddNode (explicit id and
            // type); with a given id it records this command, whose replay recomputes the same
            // type from the same source.
            return apply_graph(
                doc,
                &GraphCommand::AddNode {
                    graph: *g,
                    node,
                    index: *index,
                },
                cx,
            );
        }
        GraphCommand::SetBypass {
            graph: g,
            node: n,
            bypass,
        } => {
            let old = graph_ref(doc, *g)?
                .nodes
                .get(n)
                .ok_or_else(|| dangling(*n))?
                .bypass;
            if let Some(node) = graph_mut(doc, *g)?.nodes.get_mut(n) {
                node.bypass = *bypass;
            }
            let path = node_path(*g, *n).key("bypass");
            a.inverse = smallvec![Command::graph(GraphCommand::SetBypass {
                graph: *g,
                node: *n,
                bypass: old,
            })];
            a.coalesce_key = Some(coalesce_key(cx, CoalesceKind::SetValue, [&path]));
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = schema::graph_dirt(*g);
            a.touched.push(any(*n));
        }
    }
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::{MATERIALIZE_DROP, MATERIALIZE_SPACING, materialized_positions};

    /// Converter cards never land on their neighbours: on the wire when there is room, else
    /// on a row below both ends (M1c-C1 verification: adjacent cards were overlapped).
    #[test]
    fn materialized_converters_do_not_overlap_their_ends() {
        // Far apart: evenly spaced on the line.
        let p = materialized_positions([0.0, 0.0], [900.0, 90.0], 2);
        let near =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 0.01 && (a[1] - b[1]).abs() < 0.01;
        assert!(
            near(p[0], [300.0, 30.0]) && near(p[1], [600.0, 60.0]),
            "{p:?}"
        );
        // Adjacent cards (240 apart): one row below the lower end, between them.
        let p = materialized_positions([320.0, 520.0], [560.0, 500.0], 1);
        assert_eq!(p, vec![[440.0, 520.0 + MATERIALIZE_DROP]]);
        // Two converters in a cramped gap keep a card's spacing from each other.
        let p = materialized_positions([560.0, 0.0], [320.0, 0.0], 2);
        assert_eq!(p.len(), 2);
        assert!((p[1][0] - p[0][0]).abs() >= MATERIALIZE_SPACING - 0.01);
        assert!(p.iter().all(|q| (q[1] - MATERIALIZE_DROP).abs() < 0.01));
        assert!(materialized_positions([0.0, 0.0], [1.0, 1.0], 0).is_empty());
    }
}
