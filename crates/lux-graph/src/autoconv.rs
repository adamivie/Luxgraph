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

/// Rewrites every edge of `graph` that needs converter nodes. Returns `true` if the graph
/// changed. Edges whose converter type is not registered are left alone (the compiler then
/// reports the type mismatch).
pub fn insert_converters(graph: &mut Graph, registry: &NodeRegistry) -> bool {
    let types = infer_types(graph, registry);
    let mut rewrites: Vec<(Edge, Vec<AutoConverter>)> = Vec::new();
    for (e, plan) in graph.edges.values().zip(types.edges.iter()) {
        let PortKey::Out(o) = &e.from.port else {
            continue;
        };
        let Some(mut t) = types.get(e.from.node, &PortKey::Out(o.clone())) else {
            continue;
        };
        // A graph output takes its graph's interface type (default `out: Frame`).
        let iface;
        let plan = match output_type(graph, e.to.node) {
            Some(dst) => match plan_conversion(t, dst) {
                Ok(p) => {
                    iface = p;
                    &iface
                }
                Err(_) => continue,
            },
            None => plan,
        };
        if plan.chain.is_empty() {
            continue;
        }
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
        if !nodes.is_empty()
            && nodes
                .iter()
                .all(|c| registry.get(&NodeTypeRef(c.node_type().into())).is_some())
        {
            rewrites.push((e.clone(), nodes));
        }
    }
    if rewrites.is_empty() {
        return false;
    }
    for (e, chain) in rewrites {
        graph.edges.shift_remove(&e.id);
        let edge_raw = e.id.to_u128();
        let mut from = e.from.clone();
        for (k, c) in chain.iter().enumerate() {
            let salt = (u64::from(c.tag()) << 8) | k as u64;
            let id = NodeId::from_u128(derive(edge_raw, salt));
            let pos = graph.nodes.get(&e.to.node).map_or([0.0; 2], |n| n.pos);
            graph.nodes.insert(
                id,
                NodeInstance {
                    id,
                    ty: NodeTypeRef(c.node_type().into()),
                    label: None,
                    params: Default::default(),
                    bypass: false,
                    on_error: None,
                    pos,
                },
            );
            let eid = EdgeId::from_u128(derive(edge_raw, salt ^ 0xe0e0));
            graph.edges.insert(
                eid,
                Edge {
                    id: eid,
                    from: from.clone(),
                    to: PortRef {
                        node: id,
                        port: PortKey::In(SmolStr::new_static("in")),
                    },
                },
            );
            from = PortRef {
                node: id,
                port: PortKey::Out(SmolStr::new_static("out")),
            };
        }
        let last = EdgeId::from_u128(derive(edge_raw, 0xffff));
        graph.edges.insert(
            last,
            Edge {
                id: last,
                from,
                to: e.to.clone(),
            },
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_ids_are_stable_and_distinct() {
        assert_eq!(derive(42, 7), derive(42, 7));
        assert_ne!(derive(42, 7), derive(42, 8));
        assert_ne!(derive(42, 7), derive(43, 7));
    }
}
