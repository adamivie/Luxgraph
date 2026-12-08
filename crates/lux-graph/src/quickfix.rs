//! Diagnostics quick-fixes (02 §19): machine-applicable suggestions attached to compile
//! diagnostics, surfaced in `graph.diagnostics` and applied by Studio as ordinary commands.
//!
//! Fixes are derived from the diagnostic's code, its `target` / `related` doc paths and the
//! graph it was reported on. A fix is only offered when the node types it names exist in the
//! registry, so every suggestion is applicable as-is.

use lux_core::Diagnostic;
use lux_core::id::{EdgeId, NodeId};
use lux_model::doc::graph::{Graph, NodeTypeRef};
use smol_str::SmolStr;

use crate::feedback::FEEDBACK;
use crate::registry::NodeRegistry;

/// Reduction node suggested for render → control edges (`E0301`), when registered.
pub const READBACK: &str = "lux.node.readback@1";

/// A suggested fix.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum QuickFix {
    /// Insert a converter / adapter node on an edge.
    InsertNode {
        /// Edge source node.
        from: NodeId,
        /// Edge destination node.
        to: NodeId,
        /// Node type to insert (e.g. `node.readback`, `conv.project`).
        ty: NodeTypeRef,
    },
    /// Replace a node with a compatible type.
    ReplaceNode {
        /// Node.
        node: NodeId,
        /// New type.
        ty: NodeTypeRef,
    },
    /// Set a param to a value that fixes the error.
    SetParam {
        /// Node.
        node: NodeId,
        /// Param key.
        key: SmolStr,
    },
}

impl QuickFix {
    /// Short UI label ("Replace with lux.gen.solid@1").
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::InsertNode { ty, .. } => format!("Insert {}", ty.0),
            Self::ReplaceNode { ty, .. } => format!("Replace with {}", ty.0),
            Self::SetParam { key, .. } => format!("Set {key}"),
        }
    }
}

/// A diagnostic with its quick-fixes.
#[derive(Clone, Debug, PartialEq)]
pub struct FixedDiagnostic {
    /// The diagnostic.
    pub diagnostic: Diagnostic,
    /// Applicable fixes (may be empty).
    pub fixes: Vec<QuickFix>,
}

/// Every diagnostic of `graph` the compiler reports without a stage, with its quick-fixes
/// (02 §19, `graph.diagnostics`): subgraph expansion (`resolve` maps a linked graph id to its
/// graph) and [`crate::compile::check`] on the expanded graph. Fixes are computed against
/// `graph` itself, so fixes on nodes inside subgraphs (derived ids) are not offered.
#[must_use]
pub fn diagnose(
    graph: &Graph,
    registry: &NodeRegistry,
    resolve: &dyn Fn(&str) -> Option<Graph>,
) -> Vec<FixedDiagnostic> {
    let expansion = crate::subgraph::expand(graph, resolve);
    let mut diags = expansion.diagnostics;
    diags.extend(crate::compile::check(&expansion.graph, registry));
    with_fixes(diags, graph, registry)
}

/// [`diagnose`] plus the backend-dependent diagnostics of [`crate::compile::check_on`]
/// (`E0501` at GPU-only nodes on the CPU backend, node types' static checks), M1c-B1 §8.
#[must_use]
pub fn diagnose_on(
    graph: &Graph,
    registry: &NodeRegistry,
    resolve: &dyn Fn(&str) -> Option<Graph>,
    backend: crate::caps::BackendKind,
) -> Vec<FixedDiagnostic> {
    let expansion = crate::subgraph::expand(graph, resolve);
    let mut diags = expansion.diagnostics;
    diags.extend(crate::compile::check_on(
        &expansion.graph,
        registry,
        backend,
    ));
    with_fixes(diags, graph, registry)
}

fn with_fixes(
    diags: Vec<Diagnostic>,
    graph: &Graph,
    registry: &NodeRegistry,
) -> Vec<FixedDiagnostic> {
    diags
        .into_iter()
        .map(|d| FixedDiagnostic {
            fixes: quick_fixes(&d, graph, registry),
            diagnostic: d,
        })
        .collect()
}

/// Last `/nodes/{id}` segment of a doc path.
fn node_of(path: &str) -> Option<NodeId> {
    let (_, rest) = path.rsplit_once("/nodes/")?;
    rest.split('/').next()?.parse().ok()
}

/// Last `/edges/{id}` segment of a doc path.
fn edge_of(path: &str) -> Option<EdgeId> {
    let (_, rest) = path.rsplit_once("/edges/")?;
    rest.split('/').next()?.parse().ok()
}

/// Levenshtein distance (small strings only: node type refs).
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != *cb))
                .min(prev[j + 1] + 1)
                .min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Quick-fixes for one diagnostic reported on `graph` (empty if none apply).
#[must_use]
pub fn quick_fixes(diag: &Diagnostic, graph: &Graph, registry: &NodeRegistry) -> Vec<QuickFix> {
    let target = diag.target.as_deref().unwrap_or("");
    let has = |ty: &str| registry.get(&NodeTypeRef(ty.into())).is_some();
    let edge_nodes = || {
        edge_of(target)
            .and_then(|e| graph.edges.get(&e))
            .map(|e| (e.from.node, e.to.node))
    };
    let mut out = Vec::new();
    match &*diag.code {
        // Unknown node type: the closest registered type (same major family first).
        "E0101" => {
            if let Some(node) = node_of(target)
                && let Some(inst) = graph.nodes.get(&node)
            {
                let want = inst.ty.0.as_str();
                let best = registry
                    .descriptors()
                    .map(|d| (distance(want, d.ty), d.ty))
                    .min();
                if let Some((dist, ty)) = best
                    && dist <= want.len() / 2
                {
                    out.push(QuickFix::ReplaceNode {
                        node,
                        ty: NodeTypeRef(ty.into()),
                    });
                }
            }
        }
        // Graph interface key not found on an input/output node.
        "E0104" => {
            if let Some(node) = node_of(target)
                && graph.nodes.get(&node).is_some_and(|n| {
                    n.ty.0 == crate::nodes::structure::GRAPH_INPUT
                        || n.ty.0 == crate::nodes::structure::GRAPH_OUTPUT
                })
            {
                out.push(QuickFix::SetParam {
                    node,
                    key: "key".into(),
                });
            }
        }
        // Cycle without a feedback node: break it on its first edge.
        "E0401" => {
            let path: Vec<NodeId> = diag.related.iter().filter_map(|p| node_of(p)).collect();
            if has(FEEDBACK)
                && let [a, b, ..] = path[..]
            {
                out.push(QuickFix::InsertNode {
                    from: a,
                    to: b,
                    ty: NodeTypeRef(FEEDBACK.into()),
                });
            }
        }
        // Render → control: insert a reduction node.
        "E0301" => {
            if has(READBACK)
                && let Some((from, to)) = edge_nodes()
            {
                out.push(QuickFix::InsertNode {
                    from,
                    to,
                    ty: NodeTypeRef(READBACK.into()),
                });
            }
        }
        // Incompatible edge: a field ↔ texture/frame converter when one bridges the gap.
        "E0201" => {
            if let Some((from, to)) = edge_nodes() {
                for ty in ["lux.conv.rasterize@1", "lux.conv.project@1"] {
                    if has(ty) {
                        out.push(QuickFix::InsertNode {
                            from,
                            to,
                            ty: NodeTypeRef(ty.into()),
                        });
                    }
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn nid(n: u128) -> NodeId {
        NodeId::from_u128(n)
    }

    fn g() -> Graph {
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": lux_core::id::GraphId::from_u128(1).to_string(),
            "nodes": {
                nid(1).to_string(): {"id": nid(1).to_string(), "ty": "lux.gen.slid@1"},
                nid(2).to_string(): {"id": nid(2).to_string(), "ty": "lux.struct.graph_output@1"},
            },
        }))
        .unwrap()
    }

    #[test]
    fn unknown_type_suggests_closest() {
        let d = Diagnostic::error("E0101", "unknown")
            .with_target(format!("/graphs/x/nodes/{}", nid(1)));
        let f = quick_fixes(&d, &g(), &NodeRegistry::builtin());
        assert_eq!(
            f,
            vec![QuickFix::ReplaceNode {
                node: nid(1),
                ty: NodeTypeRef("lux.gen.solid@1".into())
            }]
        );
    }

    #[test]
    fn interface_and_cycle() {
        let reg = NodeRegistry::builtin();
        let d =
            Diagnostic::error("E0104", "no out").with_target(format!("/graphs/x/nodes/{}", nid(2)));
        assert!(matches!(
            &quick_fixes(&d, &g(), &reg)[..],
            [QuickFix::SetParam { .. }]
        ));
        let d = Diagnostic::error("E0401", "cycle")
            .with_related(format!("/graphs/x/nodes/{}", nid(1)))
            .with_related(format!("/graphs/x/nodes/{}", nid(2)));
        assert_eq!(
            quick_fixes(&d, &g(), &reg),
            vec![QuickFix::InsertNode {
                from: nid(1),
                to: nid(2),
                ty: NodeTypeRef(FEEDBACK.into())
            }]
        );
        assert!(quick_fixes(&Diagnostic::error("E9999", "x"), &g(), &reg).is_empty());
    }
}
