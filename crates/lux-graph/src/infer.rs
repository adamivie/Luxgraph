//! Full type inference (02 §6.1 phase 4, §6.3–6.5): type variables, `Lifted` element
//! polymorphism, `Spatial` class, domain join and preferred bindings (02 §6.3). Replaces the M0
//! per-node resolution in `compile.rs`. Its result also answers `graph.types` (01-16) through
//! [`crate::introspect::port_types`].
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_core::Diagnostic;
use lux_core::id::NodeId;
use lux_model::doc::graph::{Graph, PortKey, PortType};

use crate::convert::ConversionPlan;
use crate::registry::NodeRegistry;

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
    let _ = (graph, registry);
    unimplemented!("owner: graph agent")
}
