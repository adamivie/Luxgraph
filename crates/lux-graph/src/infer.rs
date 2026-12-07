//! Full type inference (02 §6.1 phase 4, §6.3–6.5): type variables, `Lifted` element
//! polymorphism, `Spatial` class, domain join and preferred bindings (02 §6.3). Replaces the M0
//! per-node resolution in `compile.rs`. Its result also answers `graph.types` (01-16) through
//! [`crate::introspect::port_types`].
//!
//! **Algorithm.** Nodes are visited in topological order (Kahn, ties by `NodeId`; nodes on
//! cycles follow in id order, their back edges read as unconnected). Per node, every type
//! variable is bound to the domain join of its connected sources (control sources of a
//! `Pointwise`/`Spatial` variable promote later and do not bind it), falling back to the class
//! default (preferred binding). `Lifted` variables bind the element type the same way and lift
//! to a field when any source is per-pixel (Scalar broadcast). Every edge then gets its
//! converter chain from [`crate::convert::plan_conversion`]. The result is deterministic: it
//! depends on the graph's content only, never on map iteration order.

use std::collections::{BTreeMap, HashMap};

use lux_core::Diagnostic;
use lux_core::id::NodeId;
use lux_model::doc::graph::{Elem, Graph, PortKey, PortType, PortTypeSpec, TypeClass};
use smol_str::SmolStr;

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
    /// `E03xx` diagnostics (unresolvable variable, incompatible edge, rate mismatch).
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
#[must_use]
pub fn infer_types(graph: &Graph, registry: &NodeRegistry) -> ResolvedTypes {
    let mut diags = Vec::new();
    let order = topo_order(graph);
    let mut out_types: HashMap<(NodeId, SmolStr), PortType> = HashMap::new();
    let mut ports: Vec<ResolvedPort> = Vec::new();
    // Incoming edges per (node, input key).
    let mut incoming: BTreeMap<(NodeId, SmolStr), (NodeId, SmolStr)> = BTreeMap::new();
    for e in graph.edges.values() {
        if let (PortKey::In(k), PortKey::Out(o)) = (&e.to.port, &e.from.port) {
            incoming.insert((e.to.node, k.clone()), (e.from.node, o.clone()));
        }
    }
    for id in order {
        let Some(inst) = graph.nodes.get(&id) else {
            continue;
        };
        let Some(ty) = registry.get(&inst.ty) else {
            diags.push(
                Diagnostic::error("E0101", format!("unknown node type {}", inst.ty.0))
                    .with_target(format!("/graphs/{}/nodes/{id}", graph.id)),
            );
            continue;
        };
        let desc = ty.descriptor();
        let src = |key: &str, out: &HashMap<(NodeId, SmolStr), PortType>| {
            incoming
                .get(&(id, SmolStr::new(key)))
                .and_then(|(n, o)| out.get(&(*n, o.clone())).copied())
        };
        let bind = resolve_vars(desc, |k| src(k, &out_types));
        let concrete = |spec: PortTypeSpec| -> PortType {
            match spec {
                PortTypeSpec::Exact(t) => t,
                PortTypeSpec::Var { id, class } => bind
                    .get(&id.0)
                    .copied()
                    .unwrap_or_else(|| class_default(class)),
                PortTypeSpec::Lifted { id, elem_class } => bind
                    .get(&id.0)
                    .copied()
                    .unwrap_or_else(|| class_default(elem_class)),
            }
        };
        for p in desc.inputs.iter() {
            ports.push(ResolvedPort {
                node: id,
                port: PortKey::In(SmolStr::new(p.key)),
                ty: concrete(p.ty),
            });
        }
        for p in desc.outputs.iter() {
            let t = concrete(p.ty);
            out_types.insert((id, SmolStr::new(p.key)), t);
            ports.push(ResolvedPort {
                node: id,
                port: PortKey::Out(SmolStr::new(p.key)),
                ty: t,
            });
        }
    }
    let in_type = |n: NodeId, k: &SmolStr| {
        ports
            .iter()
            .find(|p| p.node == n && matches!(&p.port, PortKey::In(x) if x == k))
            .map(|p| p.ty)
    };
    let mut edges = Vec::with_capacity(graph.edges.len());
    for e in graph.edges.values() {
        let s = match &e.from.port {
            PortKey::Out(o) => out_types.get(&(e.from.node, o.clone())).copied(),
            _ => None,
        };
        let d = match &e.to.port {
            PortKey::In(k) => in_type(e.to.node, k),
            // Wired params take control values; the compiler checks the param kind.
            _ => None,
        };
        match (s, d) {
            (Some(s), Some(d)) => match plan_conversion(s, d) {
                Ok(p) => edges.push(p),
                Err(err) => {
                    diags.push(
                        Diagnostic::error(err.code(), err.to_string())
                            .with_target(format!("/graphs/{}/edges/{}", graph.id, e.id)),
                    );
                    edges.push(ConversionPlan::same());
                }
            },
            _ => edges.push(ConversionPlan::same()),
        }
    }
    ResolvedTypes {
        ports: ports.into_boxed_slice(),
        edges: edges.into_boxed_slice(),
        diagnostics: diags,
    }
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

/// Kahn order, ties by node id; nodes left on cycles follow in id order.
fn topo_order(graph: &Graph) -> Vec<NodeId> {
    let mut indeg: BTreeMap<NodeId, usize> = graph.nodes.keys().map(|k| (*k, 0)).collect();
    let mut succ: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    for e in graph.edges.values() {
        if graph.nodes.contains_key(&e.from.node) && graph.nodes.contains_key(&e.to.node) {
            *indeg.entry(e.to.node).or_default() += 1;
            succ.entry(e.from.node).or_default().push(e.to.node);
        }
    }
    let mut ready: std::collections::BTreeSet<NodeId> = indeg
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(k, _)| *k)
        .collect();
    let mut order = Vec::with_capacity(indeg.len());
    while let Some(n) = ready.pop_first() {
        order.push(n);
        for s in succ.get(&n).into_iter().flatten() {
            if let Some(d) = indeg.get_mut(s) {
                *d -= 1;
                if *d == 0 {
                    ready.insert(*s);
                }
            }
        }
    }
    if order.len() < indeg.len() {
        let done: std::collections::BTreeSet<NodeId> = order.iter().copied().collect();
        order.extend(indeg.keys().filter(|k| !done.contains(k)));
    }
    order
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
