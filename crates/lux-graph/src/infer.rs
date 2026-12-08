//! Full type inference (02 §6.1 phase 3, §6.3–6.5): type variables, `Lifted` element
//! polymorphism, `Spatial` class, domain join and preferred bindings (02 §6.3). This is the only
//! inference: the compiler types every node with [`node_types`] (there is no separate M0
//! resolution any more), stores the result in [`crate::GraphProgram::types`], and codegen,
//! conversion selection and `graph.types` (01-16, through [`crate::introspect::port_types`])
//! all read that one result.
//!
//! **Algorithm.** After edge validation and cycle breaking, nodes are visited in topological
//! order (`(level, NodeId)`). Per node, every type variable is bound to the domain join of its
//! connected sources (control sources of a `Pointwise`/`Spatial` variable promote later and do
//! not bind it), falling back to the class default (preferred binding). `Lifted` variables bind
//! the element type the same way and lift to a field when any source is per-pixel (Scalar
//! broadcast). Graph inputs take their interface port's type, and a graph output's input
//! expects it. Every edge then gets its converter chain from
//! [`crate::convert::plan_conversion`]. The result is deterministic: it depends on the graph's
//! content only, never on map iteration order (conflicting edges into one input resolve to the
//! smallest edge id).

use std::collections::BTreeMap;

use lux_core::Diagnostic;
use lux_core::id::NodeId;
use lux_model::doc::graph::{Elem, Graph, PortKey, PortType, PortTypeSpec, TypeClass};

use crate::convert::{ConversionPlan, plan_conversion};
use crate::registry::{NodeDescriptor, NodeRegistry};
use crate::types::{class_contains, class_default, domain_join, is_pointwise};

/// Resolved type of one port.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPort {
    /// Node.
    pub node: NodeId,
    /// Port.
    pub port: PortKey,
    /// Concrete type after unification and preferred bindings.
    pub ty: PortType,
}

/// Inference result for one (flattened) graph.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedTypes {
    /// Every connected or exposed port.
    pub ports: Box<[ResolvedPort]>,
    /// Converter chain per edge, in `graph.edges` order.
    pub edges: Box<[ConversionPlan]>,
    /// Diagnostics of the typing phases (unknown types, invalid edges, cycles, incompatible
    /// edges, rate mismatches).
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolvedTypes {
    /// Resolved type of `(node, port)`.
    #[must_use]
    pub fn get(&self, node: NodeId, port: &PortKey) -> Option<PortType> {
        self.ports
            .iter()
            .find(|p| p.node == node && &p.port == port)
            .map(|p| p.ty)
    }
}

/// Infer every port type of `graph` (already subgraph-expanded).
///
/// This is exactly the inference the compiler runs (`GraphCompiler::compile` stores the same
/// result in [`crate::GraphProgram::types`]): edges are validated (invariant I1: one edge per
/// input, the smallest [`lux_core::id::EdgeId`] wins on a conflict), cycles are broken (their
/// internal edges read as unconnected, `E0401`), then every node is typed by [`node_types`] in
/// topological order. The diagnostics are those of these phases.
#[must_use]
pub fn infer_types(graph: &Graph, registry: &NodeRegistry) -> ResolvedTypes {
    crate::compile::analyze_types(graph, registry)
}

/// Interface role of a node for [`node_types`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Interface {
    /// An ordinary node.
    None,
    /// A `struct.graph_input`: every output has the interface port's type.
    Input(PortType),
    /// A `struct.graph_output`: its first input expects the interface port's type.
    Output(PortType),
}

/// Resolved port types of one node.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NodeTypes {
    /// Expected type per input (descriptor order).
    pub inputs: Vec<PortType>,
    /// Type per output (descriptor order).
    pub outputs: Vec<PortType>,
}

/// Types every port of one node from the types of its connected sources (`src(i)` = type
/// arriving on input `i`, `None` = unconnected): type variables are bound by
/// [`resolve_vars`] and fall back to their class default (preferred binding, 02 §6.3).
pub(crate) fn node_types(
    desc: &NodeDescriptor,
    src: impl Fn(usize) -> Option<PortType>,
    iface: Interface,
) -> NodeTypes {
    let bind = resolve_vars(desc, |k| desc.input(k).and_then(&src));
    let concrete = |spec: PortTypeSpec| -> PortType {
        match spec {
            PortTypeSpec::Exact(t) => t,
            PortTypeSpec::Var { id, class }
            | PortTypeSpec::Lifted {
                id,
                elem_class: class,
            } => bind
                .get(&id.0)
                .copied()
                .unwrap_or_else(|| class_default(class)),
        }
    };
    let mut inputs: Vec<PortType> = desc.inputs.iter().map(|p| concrete(p.ty)).collect();
    if let (Interface::Output(t), Some(first)) = (iface, inputs.first_mut()) {
        *first = t;
    }
    let outputs = desc
        .outputs
        .iter()
        .map(|p| match iface {
            Interface::Input(t) => t,
            _ => concrete(p.ty),
        })
        .collect();
    NodeTypes { inputs, outputs }
}

/// Converter chain of an edge from `src` into a port expecting `dst` (`same` when the
/// conversion is impossible; the compiler reports that edge).
pub(crate) fn edge_plan(src: PortType, dst: PortType) -> ConversionPlan {
    plan_conversion(src, dst).unwrap_or_else(|_| ConversionPlan::same())
}

/// Binds every type variable of `desc` from the source types of its inputs.
pub(crate) fn resolve_vars(
    desc: &NodeDescriptor,
    src: impl Fn(&str) -> Option<PortType>,
) -> BTreeMap<u8, PortType> {
    let mut vars: Vec<(u8, TypeClass, bool)> = Vec::new();
    for p in desc.inputs.iter().chain(desc.outputs.iter()) {
        match p.ty {
            PortTypeSpec::Var { id, class } if !vars.iter().any(|v| v.0 == id.0) => {
                vars.push((id.0, class, false));
            }
            PortTypeSpec::Lifted { id, elem_class } if !vars.iter().any(|v| v.0 == id.0) => {
                vars.push((id.0, elem_class, true));
            }
            _ => {}
        }
    }
    let mut out = BTreeMap::new();
    for (var, class, lifted) in vars {
        let pointwise_class = matches!(class, TypeClass::Pointwise | TypeClass::Spatial);
        let mut bound: Option<PortType> = None;
        let mut elem: Option<Elem> = None;
        let mut per_pixel = false;
        for p in desc.inputs.iter() {
            let pv = match p.ty {
                PortTypeSpec::Var { id, .. } | PortTypeSpec::Lifted { id, .. } => id.0,
                PortTypeSpec::Exact(_) => continue,
            };
            if pv != var {
                continue;
            }
            let Some(t) = src(p.key) else { continue };
            if lifted {
                let (e, px) = match t {
                    PortType::Field(e) | PortType::PixelSignal(e) => (Some(e), true),
                    PortType::Frame => (Some(Elem::Color), true),
                    // A selection lifts to its 0/1 field (`conv.selection_field`).
                    PortType::Selection => (Some(Elem::Scalar), true),
                    other => (crate::convert::control_elem(other), false),
                };
                per_pixel |= px;
                elem = match (elem, e) {
                    (None, e) => e,
                    (Some(a), Some(b)) => Some(elem_join(a, b)),
                    (a, None) => a,
                };
                continue;
            }
            if pointwise_class && !is_pointwise(t) {
                continue;
            }
            bound = match bound {
                None => Some(t),
                Some(b) => Some(domain_join(b, t).unwrap_or(b)),
            };
        }
        let t = if lifted {
            let e = elem.unwrap_or(Elem::Scalar);
            if per_pixel {
                PortType::Field(e)
            } else {
                crate::convert::control_of(e)
            }
        } else {
            match bound {
                Some(t) if class_contains(class, t) => t,
                _ => class_default(class),
            }
        };
        out.insert(var, t);
    }
    out
}

/// Element join with Scalar broadcast (Scalar ⊔ X = X; otherwise the wider of the two).
fn elem_join(a: Elem, b: Elem) -> Elem {
    if a == b || b == Elem::Scalar {
        a
    } else if a == Elem::Scalar {
        b
    } else {
        let w = |e: Elem| match e {
            Elem::Scalar => 0,
            Elem::Vec2 => 1,
            Elem::Vec3 => 2,
            Elem::Color => 3,
        };
        if w(a) >= w(b) { a } else { b }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    fn nid(n: u128) -> String {
        NodeId::from_u128(n).to_string()
    }

    /// Random chain/DAG over a few catalogue types; edges listed in random order.
    fn graph(types: &[usize], links: &[(usize, usize)], perm: u64) -> Graph {
        const TYPES: &[(&str, &str, &str)] = &[
            ("lux.gen.solid@1", "", "out"),
            ("lux.fx.brightness@1", "in", "out"),
            ("lux.comp.blend@1", "a", "out"),
            ("lux.gen.rainbow@1", "", "out"),
            ("lux.struct.constant_scalar@1", "", "out"),
        ];
        let mut nm = serde_json::Map::new();
        for (i, t) in types.iter().enumerate() {
            let (ty, _, _) = TYPES[t % TYPES.len()];
            nm.insert(
                nid(i as u128 + 1),
                json!({"id": nid(i as u128 + 1), "ty": ty}),
            );
        }
        let mut edges = Vec::new();
        for (k, (a, b)) in links.iter().enumerate() {
            let (a, b) = (a % types.len(), b % types.len());
            if a >= b {
                continue;
            }
            let (_, _, out) = TYPES[types[a] % TYPES.len()];
            let (_, inp, _) = TYPES[types[b] % TYPES.len()];
            if inp.is_empty() {
                continue;
            }
            let id = lux_core::id::EdgeId::from_u128(100 + k as u128).to_string();
            edges.push((
                id.clone(),
                json!({"id": id,
                "from": {"node": nid(a as u128 + 1), "port": {"Out": out}},
                "to": {"node": nid(b as u128 + 1), "port": {"In": inp}}}),
            ));
        }
        // Deterministic shuffle of the edge map order.
        let n = edges.len();
        if n > 1 {
            for i in 0..n {
                let j = ((perm >> (i % 60)) as usize + i * 7) % n;
                edges.swap(i, j);
            }
        }
        let em: serde_json::Map<_, _> = edges.into_iter().collect();
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(1).to_string(),
            "nodes": nm, "edges": em,
        }))
        .unwrap()
    }

    fn sorted(r: &ResolvedTypes) -> Vec<(NodeId, String, PortType)> {
        let mut v: Vec<_> = r
            .ports
            .iter()
            .map(|p| (p.node, format!("{:?}", p.port), p.ty))
            .collect();
        v.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        v
    }

    #[test]
    fn blend_binds_to_frame_input() {
        let g = graph(&[0, 2], &[(0, 1)], 0);
        let r = infer_types(&g, &NodeRegistry::builtin());
        let blend = NodeId::from_u128(2);
        assert_eq!(
            r.get(blend, &PortKey::Out("out".into())),
            r.get(NodeId::from_u128(1), &PortKey::Out("out".into()))
        );
        assert!(r.diagnostics.is_empty());
    }

    proptest! {
        #[test]
        fn resolution_is_deterministic(
            types in prop::collection::vec(0..5usize, 1..8),
            links in prop::collection::vec((0..8usize, 0..8usize), 0..12),
            p1 in any::<u64>(), p2 in any::<u64>(),
        ) {
            let reg = NodeRegistry::builtin();
            let a = infer_types(&graph(&types, &links, p1), &reg);
            let b = infer_types(&graph(&types, &links, p2), &reg);
            prop_assert_eq!(sorted(&a), sorted(&b));
            prop_assert_eq!(a.diagnostics.len(), b.diagnostics.len());
            // Same graph twice: bit-identical result.
            let c = infer_types(&graph(&types, &links, p1), &reg);
            prop_assert_eq!(a, c);
        }
    }
}
