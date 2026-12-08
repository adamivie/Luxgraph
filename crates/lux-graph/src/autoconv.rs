//! Compiler-inserted converters (02 §3.6, §6.1 phase 5): before analysis, every edge whose
//! [`crate::convert::plan_conversion`] chain needs a converter *node* is rewritten into
//! `source → conv₁ → … → convₙ → destination` with hidden converter nodes.
//!
//! Converters that are only a register binding are left to the compiler's classification
//! (`compile.rs`): `Rasterize` (`Field | PixelSignal (Color) → Frame`), control `Gray`
//! (`Scalar → Color`), control `VecToColor` (`Vec3 → Color`, the register already reads
//! `[x, y, z, 0]`) and every free promotion.
//!
//! **Identity.** A hidden node's id is derived from the edge id and the converter's
//! [`AutoConverter::tag`] (`hash(edge, tag)`), so recompiling an unchanged graph yields the same
//! ids and therefore the same param slots and state (02 §6.10). Hidden edges derive their ids the
//! same way. The rewrite never touches the document: it runs on the compiler's private copy.

use lux_core::id::{EdgeId, NodeId};
use lux_model::doc::graph::{
    Edge, Graph, NodeInstance, NodeTypeRef, ParamKey, ParamValue, PortKey, PortRef, PortType,
    PortTypeSpec,
};
use smol_str::SmolStr;

use crate::convert::{AutoConverter, plan_conversion};
use crate::infer::infer_types;
use crate::nodes::structure::GRAPH_OUTPUT;
use crate::registry::NodeRegistry;
use crate::types::is_control;

/// True if converter `c` applied to a value of type `src` needs a node.
fn needs_node(c: AutoConverter, src: PortType) -> bool {
    match c {
        AutoConverter::Rasterize => false,
        AutoConverter::Gray | AutoConverter::VecToColor => !is_control(src),
        _ => true,
    }
}

/// Interface type of the graph output node `node` (`None` if it is not a graph output).
fn output_type(graph: &Graph, node: NodeId) -> Option<PortType> {
    let inst = graph.nodes.get(&node)?;
    if inst.ty.0 != GRAPH_OUTPUT {
        return None;
    }
    let key = inst
        .params
        .get(&ParamKey(SmolStr::new_static("key")))
        .and_then(|v: &ParamValue| v.0.as_str())
        .unwrap_or("out");
    match graph.interface.outputs.iter().find(|p| p.key == key) {
        Some(p) => match p.ty {
            PortTypeSpec::Exact(t) => Some(t),
            PortTypeSpec::Var { class, .. }
            | PortTypeSpec::Lifted {
                elem_class: class, ..
            } => Some(crate::types::class_default(class)),
        },
        None if key == "out" && graph.interface.outputs.is_empty() => Some(PortType::Frame),
        None => None,
    }
}

/// splitmix64-style mix of `edge` and `salt` into a 128-bit derived id.
fn derive(edge: u128, salt: u64) -> u128 {
    let mix = |mut z: u64| {
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let lo = edge as u64;
    let hi = (edge >> 64) as u64;
    let a = mix(lo ^ mix(hi ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    let b = mix(hi ^ mix(lo ^ salt ^ 0x5851_f42d_4c95_7f2d));
    (u128::from(b) << 64) | u128::from(a)
}

/// Every id a hidden converter node inserted on edge `edge` can have (any converter at any
/// position of its chain), for the reverse lookup of a converter node's edge (the telemetry
/// layout's `origins`, M1c-C1 X5).
pub fn converter_node_ids(edge: EdgeId) -> impl Iterator<Item = NodeId> {
    let raw = edge.to_u128();
    AutoConverter::ALL.into_iter().flat_map(move |c| {
        (0..AutoConverter::ALL.len() as u64)
            .map(move |k| NodeId::from_u128(derive(raw, (u64::from(c.tag()) << 8) | k)))
    })
}

/// The converter nodes edge `e` of `graph` needs (`None`: no converter node, or a converter
/// type that is not registered, or types that do not resolve).
fn converters_of(
    graph: &Graph,
    types: &crate::infer::ResolvedTypes,
    registry: &NodeRegistry,
    e: &Edge,
) -> Option<Vec<AutoConverter>> {
    let (PortKey::Out(o), PortKey::In(i)) = (&e.from.port, &e.to.port) else {
        return None;
    };
    let mut t = types.get(e.from.node, &PortKey::Out(o.clone()))?;
    // A graph output takes its graph's interface type (default `out: Frame`); any other input
    // its inferred expected type. The plan is recomputed here rather than read from the
    // inferred edge plans, which only cover edges the compiler accepts as they stand.
    let dst =
        output_type(graph, e.to.node).or_else(|| types.get(e.to.node, &PortKey::In(i.clone())))?;
    let plan = plan_conversion(t, dst).ok()?;
    let mut nodes = Vec::new();
    for &c in &plan.chain {
        if needs_node(c, t) {
            nodes.push(c);
        }
        match c.output(t) {
            Some(next) => t = next,
            None => break,
        }
    }
    (!nodes.is_empty()
        && nodes
            .iter()
            .all(|c| registry.get(&NodeTypeRef(c.node_type().into())).is_some()))
    .then_some(nodes)
}

/// The hidden nodes and edges replacing edge `e` (chain order, source side first): the ids
/// derive from the edge id and each converter's tag, so the same edge always yields the same
/// chain.
fn chain_of(graph: &Graph, e: &Edge, chain: &[AutoConverter]) -> ConverterChain {
    let edge_raw = e.id.to_u128();
    let mut out = ConverterChain::default();
    let mut from = e.from.clone();
    let pos = graph.nodes.get(&e.to.node).map_or([0.0; 2], |n| n.pos);
    for (k, c) in chain.iter().enumerate() {
        let salt = (u64::from(c.tag()) << 8) | k as u64;
        let id = NodeId::from_u128(derive(edge_raw, salt));
        out.nodes.push(NodeInstance {
            id,
            ty: NodeTypeRef(c.node_type().into()),
            label: None,
            params: Default::default(),
            bypass: false,
            on_error: None,
            pos,
            subgraph: None,
        });
        let eid = EdgeId::from_u128(derive(edge_raw, salt ^ 0xe0e0));
        out.edges.push(Edge {
            id: eid,
            from: from.clone(),
            to: PortRef {
                node: id,
                port: PortKey::In(SmolStr::new_static("in")),
            },
        });
        from = PortRef {
            node: id,
            port: PortKey::Out(SmolStr::new_static("out")),
        };
    }
    let last = EdgeId::from_u128(derive(edge_raw, 0xffff));
    out.edges.push(Edge {
        id: last,
        from,
        to: e.to.clone(),
    });
    out
}

/// Converter nodes and edges that replace one edge (see [`chain_for_edge`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ConverterChain {
    /// Converter nodes in chain order (source side first), with their derived ids.
    pub nodes: Vec<NodeInstance>,
    /// Edges `source → conv₁ → … → convₙ → destination`, with their derived ids.
    pub edges: Vec<Edge>,
}

/// The converter chain the compiler's pass ([`insert_converters`]) inserts for `edge` of
/// `graph`: the same hidden nodes (derived ids, default params) and edges (derived ids). Used by
/// `materialize_converter` (02 §4.7, M1c-C1 X2) so the materialized nodes keep the hidden nodes'
/// state.
///
/// # Errors
/// Human-readable: the edge does not exist, or needs no converter node (a free promotion or a
/// register binding), or its types do not resolve to a registered converter.
pub fn chain_for_edge(
    graph: &Graph,
    registry: &NodeRegistry,
    edge: EdgeId,
) -> Result<ConverterChain, String> {
    let e = graph
        .edges
        .get(&edge)
        .ok_or_else(|| format!("edge {edge} is not in the graph"))?;
    let types = infer_types(graph, registry);
    let chain = converters_of(graph, &types, registry, e)
        .ok_or_else(|| "the edge needs no converter node".to_owned())?;
    Ok(chain_of(graph, e, &chain))
}

/// Rewrites every edge of `graph` that needs converter nodes. Returns `true` if the graph
/// changed. Edges whose converter type is not registered are left alone (the compiler then
/// reports the type mismatch).
pub fn insert_converters(graph: &mut Graph, registry: &NodeRegistry) -> bool {
    let types = infer_types(graph, registry);
    let rewrites: Vec<(Edge, Vec<AutoConverter>)> = graph
        .edges
        .values()
        .filter_map(|e| converters_of(graph, &types, registry, e).map(|c| (e.clone(), c)))
        .collect();
    if rewrites.is_empty() {
        return false;
    }
    for (e, chain) in rewrites {
        let c = chain_of(graph, &e, &chain);
        graph.edges.shift_remove(&e.id);
        for n in c.nodes {
            graph.nodes.insert(n.id, n);
        }
        for x in c.edges {
            graph.edges.insert(x.id, x);
        }
    }
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn derived_ids_are_stable_and_distinct() {
        assert_eq!(derive(42, 7), derive(42, 7));
        assert_ne!(derive(42, 7), derive(42, 8));
        assert_ne!(derive(42, 7), derive(43, 7));
    }

    #[test]
    fn field_into_texture_input_gets_field_to_tex() {
        let g: Graph = serde_json::from_value(serde_json::json!({
            "schema": "luxgraph/graph@1.0.0", "id": "01JFG000000000000000GR0001", "name": "t",
            "nodes": {
                "00000000000000000000000001": {"id": "00000000000000000000000001", "ty": "lux.gen.gradient@1", "params": {}, "pos": [0.0, 0.0]},
                "00000000000000000000000002": {"id": "00000000000000000000000002", "ty": "lux.conv.project@1", "params": {}, "pos": [0.0, 0.0]},
                "00000000000000000000000003": {"id": "00000000000000000000000003", "ty": "lux.struct.graph_output@1", "params": {}, "pos": [0.0, 0.0]}
            },
            "edges": {
                "000000000000000000000000E1": {"id": "000000000000000000000000E1", "from": {"node": "00000000000000000000000001", "port": {"Out": "out"}}, "to": {"node": "00000000000000000000000002", "port": {"In": "in"}}},
                "000000000000000000000000E2": {"id": "000000000000000000000000E2", "from": {"node": "00000000000000000000000002", "port": {"Out": "out"}}, "to": {"node": "00000000000000000000000003", "port": {"In": "in"}}}
            }
        })).unwrap();
        let reg = NodeRegistry::builtin();
        let mut g2 = g.clone();
        assert!(insert_converters(&mut g2, &reg));
        assert!(
            g2.nodes
                .values()
                .any(|n| n.ty.0 == AutoConverter::FieldToTex.node_type())
        );
        assert!(infer_types(&g2, &reg).diagnostics.is_empty());
    }

    #[test]
    fn chain_for_edge_equals_the_converter_pass() {
        let g: Graph = serde_json::from_value(serde_json::json!({
            "schema": "luxgraph/graph@1.0.0", "id": "01JFG000000000000000GR0001", "name": "t",
            "nodes": {
                "00000000000000000000000001": {"id": "00000000000000000000000001", "ty": "lux.gen.gradient@1", "params": {}, "pos": [0.0, 0.0]},
                "00000000000000000000000002": {"id": "00000000000000000000000002", "ty": "lux.conv.project@1", "params": {}, "pos": [0.0, 0.0]},
                "00000000000000000000000003": {"id": "00000000000000000000000003", "ty": "lux.struct.graph_output@1", "params": {}, "pos": [0.0, 0.0]}
            },
            "edges": {
                "000000000000000000000000E1": {"id": "000000000000000000000000E1", "from": {"node": "00000000000000000000000001", "port": {"Out": "out"}}, "to": {"node": "00000000000000000000000002", "port": {"In": "in"}}},
                "000000000000000000000000E2": {"id": "000000000000000000000000E2", "from": {"node": "00000000000000000000000002", "port": {"Out": "out"}}, "to": {"node": "00000000000000000000000003", "port": {"In": "in"}}}
            }
        })).unwrap();
        let reg = NodeRegistry::builtin();
        let mut pass = g.clone();
        assert!(insert_converters(&mut pass, &reg));
        let mut by_hand = g.clone();
        let mut changed = false;
        for e in g.edges.keys() {
            if let Ok(c) = chain_for_edge(&g, &reg, *e) {
                changed = true;
                let ids: Vec<NodeId> = converter_node_ids(*e).collect();
                assert!(c.nodes.iter().all(|n| ids.contains(&n.id)));
                by_hand.edges.shift_remove(e);
                for n in c.nodes {
                    by_hand.nodes.insert(n.id, n);
                }
                for x in c.edges {
                    by_hand.edges.insert(x.id, x);
                }
            }
        }
        assert!(changed);
        assert_eq!(by_hand, pass);
        let none = chain_for_edge(&g, &reg, "000000000000000000000000E2".parse().unwrap());
        assert!(none.is_err());
    }
}
