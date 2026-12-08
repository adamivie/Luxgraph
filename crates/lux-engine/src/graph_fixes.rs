//! `graph.diagnostics` (02 §19): the compiler's diagnostics of a document graph with each
//! quick-fix turned into ready-to-apply graph commands.
//!
//! The diagnostics come from [`lux_graph::quickfix::diagnose_on`] (subgraph expansion plus the
//! stage-free analysis and the backend-dependent checks), so they are available whether or not the graph is playing. Each
//! [`QuickFix`] becomes one command batch:
//!
//! * `InsertNode` — `add_node` with an id derived from the edge and the type (the same fix
//!   always names the same node), then `connect` from the edge source into the new node's first
//!   input and from its first output into the edge destination (replacing the old edge).
//! * `ReplaceNode` — `remove_node`, `add_node` with the same id, label, params and position and
//!   the new type, then `connect` of every edge that touched the node, with the same edge ids.
//! * `SetParam` — `set_param` of a graph interface node's `key` to the first key the graph's
//!   interface declares on that side (no fix if it declares none).

use std::sync::OnceLock;

use lux_api::LuxError;
use lux_api::proto::{
    GraphDiagnosticInfo, GraphDiagnosticsParams, GraphDiagnosticsResult, GraphNodeTypesParams,
    GraphNodeTypesResult, GraphQuickFix, ShaderReflectParams, ShaderReflectResult,
};
use lux_core::id::{GraphId, NodeId};
use lux_graph::NodeRegistry;
use lux_graph::caps::BackendKind;
use lux_graph::model::{Graph, NodeTypeRef, PortKey, derive_u128};
use lux_graph::quickfix::{QuickFix, diagnose_on};
use lux_model::Document;
use serde_json::{Value, json};

/// The built-in registry used for document-side diagnostics.
fn builtin() -> &'static NodeRegistry {
    static REG: OnceLock<NodeRegistry> = OnceLock::new();
    REG.get_or_init(NodeRegistry::builtin)
}

fn graph_cmd(args: Value) -> Value {
    json!({"kind": "graph", "args": args})
}

fn port_json(p: &PortKey) -> Value {
    serde_json::to_value(p).unwrap_or(Value::Null)
}

/// Stable 64-bit FNV-1a of a type ref (derived ids of inserted nodes).
fn fnv(s: &str) -> u128 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    u128::from(h)
}

/// The command batch of one fix on `graph`, if it can be expressed.
#[must_use]
pub fn fix_commands(graph: &Graph, fix: &QuickFix, registry: &NodeRegistry) -> Option<Vec<Value>> {
    let g = graph.id;
    let desc = |ty: &NodeTypeRef| registry.get(ty).map(|t| t.descriptor());
    match fix {
        QuickFix::InsertNode { from, to, ty } => {
            let edge = graph
                .edges
                .values()
                .find(|e| e.from.node == *from && e.to.node == *to)?;
            let d = desc(ty)?;
            let input = d.inputs.first()?.key;
            let output = d.outputs.first()?.key;
            let id = NodeId::from_u128(derive_u128(edge.id.to_u128(), fnv(&ty.0)));
            let pos = match (graph.nodes.get(from), graph.nodes.get(to)) {
                (Some(a), Some(b)) => [(a.pos[0] + b.pos[0]) / 2.0, (a.pos[1] + b.pos[1]) / 2.0],
                _ => [0.0, 0.0],
            };
            Some(vec![
                graph_cmd(
                    json!({"op": "add_node", "graph": g, "node": {"id": id, "ty": ty.0, "pos": pos}}),
                ),
                graph_cmd(json!({"op": "connect", "graph": g, "edge": {
                    "from": {"node": edge.from.node, "port": port_json(&edge.from.port)},
                    "to": {"node": id, "port": {"In": input}},
                }})),
                graph_cmd(json!({"op": "connect", "graph": g, "edge": {
                    "from": {"node": id, "port": {"Out": output}},
                    "to": {"node": edge.to.node, "port": port_json(&edge.to.port)},
                }})),
            ])
        }
        QuickFix::ReplaceNode { node, ty } => {
            let inst = graph.nodes.get(node)?;
            let mut replaced = serde_json::to_value(inst).ok()?;
            replaced["ty"] = Value::from(ty.0.as_str());
            let index = graph.nodes.get_index_of(node)?;
            let mut out = vec![
                graph_cmd(json!({"op": "remove_node", "graph": g, "node": node})),
                graph_cmd(json!({"op": "add_node", "graph": g, "node": replaced, "index": index})),
            ];
            for e in graph
                .edges
                .values()
                .filter(|e| e.from.node == *node || e.to.node == *node)
            {
                out.push(graph_cmd(
                    json!({"op": "connect", "graph": g, "edge": serde_json::to_value(e).ok()?}),
                ));
            }
            Some(out)
        }
        QuickFix::SetParam { node, key } => {
            let inst = graph.nodes.get(node)?;
            let ports = if inst.ty.0.ends_with("graph_input@1") {
                &graph.interface.inputs
            } else {
                &graph.interface.outputs
            };
            let first = ports.first()?;
            Some(vec![graph_cmd(json!({
                "op": "set_param", "graph": g, "node": node, "param": key.as_str(),
                "value": first.key.as_str(),
            }))])
        }
        _ => None,
    }
}

/// `graph.diagnostics` of `doc` (02 §19) for an engine compiling on `backend`: the analysis
/// diagnostics plus the backend-dependent ones (M1c-B1 §8: `E0501` at GPU-only nodes on the
/// CPU backend, node types' static checks such as a shader's notes and `W0704`).
/// `extra`: diagnostics the caller adds after the analysis ones (rejected shader file edits,
/// 02 §18 F3).
///
/// # Errors
/// `invalid_params` for an unknown graph id.
pub fn graph_diagnostics(
    doc: &Document,
    p: &GraphDiagnosticsParams,
    backend: BackendKind,
    extra: &[lux_core::Diagnostic],
) -> Result<Value, LuxError> {
    let gid: GraphId = p.graph.parse().map_err(LuxError::invalid_params)?;
    let graph = doc
        .graphs
        .get(&gid)
        .ok_or_else(|| LuxError::invalid_params(format!("unknown graph {gid}")))?;
    let resolve = |name: &str| {
        name.parse::<GraphId>()
            .ok()
            .and_then(|id| doc.graphs.get(&id))
            .map(|g| g.as_ref().clone())
    };
    let registry = builtin();
    let diagnostics = diagnose_on(graph, registry, &resolve, backend)
        .into_iter()
        .map(|fd| {
            let diagnostic = serde_json::to_value(&fd.diagnostic)
                .and_then(serde_json::from_value)
                .map_err(LuxError::internal)?;
            let fixes = fd
                .fixes
                .iter()
                .filter_map(|f| {
                    fix_commands(graph, f, registry).map(|commands| GraphQuickFix {
                        label: f.label(),
                        commands,
                    })
                })
                .collect();
            Ok(GraphDiagnosticInfo { diagnostic, fixes })
        })
        .chain(extra.iter().map(|d| {
            let diagnostic = serde_json::to_value(d)
                .and_then(serde_json::from_value)
                .map_err(LuxError::internal)?;
            Ok(GraphDiagnosticInfo {
                diagnostic,
                fixes: Vec::new(),
            })
        }))
        .collect::<Result<Vec<_>, LuxError>>()?;
    serde_json::to_value(GraphDiagnosticsResult { diagnostics }).map_err(LuxError::internal)
}

/// `graph.node_types` (M1c-B1 §8): the built-in descriptors plus those of the shader node
/// types `p.graph` uses (sources that reflect), in the shape of the descriptor export
/// ([`lux_graph::registry::descriptor_json`]), sorted by type ref.
///
/// # Errors
/// `invalid_params` for an unknown graph id.
pub fn node_types(doc: &Document, p: &GraphNodeTypesParams) -> Result<Value, LuxError> {
    let registry = builtin();
    let types = match &p.graph {
        Some(g) => {
            let gid: GraphId = g.parse().map_err(LuxError::invalid_params)?;
            let graph = doc
                .graphs
                .get(&gid)
                .ok_or_else(|| LuxError::invalid_params(format!("unknown graph {gid}")))?;
            let (with_shaders, _) = registry.with_shader_nodes(graph);
            lux_graph::registry::export_descriptors(&with_shaders)
        }
        None => lux_graph::registry::export_descriptors(registry),
    };
    let types = match types {
        Value::Array(v) => v,
        other => vec![other],
    };
    serde_json::to_value(GraphNodeTypesResult { types }).map_err(LuxError::internal)
}

/// `shader.reflect` (M1c-B1 §8): the type ref, descriptor and diagnostics (with spans) of a
/// WGSL source, without changing the document.
///
/// # Errors
/// Internal serialization errors only (a source that does not reflect is a result with error
/// diagnostics).
pub fn shader_reflect(p: &ShaderReflectParams) -> Result<Value, LuxError> {
    let report = lux_graph::shader_node::reflect_source(&p.source);
    let descriptor = report
        .node_type
        .as_ref()
        .map(|t| lux_graph::registry::descriptor_json(t.as_ref()));
    let diagnostics = report
        .diagnostics
        .iter()
        .map(|d| {
            serde_json::to_value(d)
                .and_then(serde_json::from_value)
                .map_err(LuxError::internal)
        })
        .collect::<Result<Vec<_>, LuxError>>()?;
    serde_json::to_value(ShaderReflectResult {
        ty: report.ty,
        descriptor,
        diagnostics,
    })
    .map_err(LuxError::internal)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Instant;

    use lux_commands::{
        ClientId, Command, CommandEnvelope, CommandProcessor, Origin, ProcessorConfig, UndoPolicy,
    };
    use lux_core::IdGen;

    use super::*;
    use crate::service::RegistryCatalog;

    fn doc() -> Document {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        lux_model::load_project(&root).unwrap().document
    }

    const G1: &str = "01JFG000000000000000GR0001";
    const ND1: &str = "01JFG000000000000000ND0001";

    #[test]
    fn unknown_type_fix_applies_and_clears_the_error() {
        let mut d = doc();
        let gid: GraphId = G1.parse().unwrap();
        let nid: NodeId = ND1.parse().unwrap();
        // Misspell the rainbow node's type.
        let g = std::sync::Arc::make_mut(d.graphs.get_mut(&gid).unwrap());
        g.nodes.get_mut(&nid).unwrap().ty = NodeTypeRef("lux.gen.rainbo@1".into());
        let p = GraphDiagnosticsParams { graph: G1.into() };
        let r: GraphDiagnosticsResult =
            serde_json::from_value(graph_diagnostics(&d, &p, BackendKind::Cpu, &[]).unwrap())
                .unwrap();
        let e = r
            .diagnostics
            .iter()
            .find(|x| x.diagnostic.code == "E0101")
            .expect("E0101");
        let fix = e.fixes.first().expect("fix");
        assert_eq!(fix.label, "Replace with lux.gen.rainbow@1");
        // The fix is an ordinary command batch.
        let mut p2 = CommandProcessor::new(
            d.clone(),
            ProcessorConfig::default(),
            IdGen::deterministic(1, 1_700_000_000_000),
        );
        let commands: Vec<Command> = fix
            .commands
            .iter()
            .map(|c| serde_json::from_value(c.clone()).unwrap())
            .collect();
        let catalog = RegistryCatalog(std::sync::Arc::new(NodeRegistry::builtin()));
        p2.apply(
            CommandEnvelope {
                client: ClientId(1),
                seq: 1,
                commands,
                label: None,
                undo: UndoPolicy::Record,
                group: None,
                base_rev: None,
                dry_run: false,
                force: false,
            },
            &Origin::system(),
            &catalog,
            false,
            Instant::now(),
        )
        .unwrap();
        let after: GraphDiagnosticsResult =
            serde_json::from_value(graph_diagnostics(p2.doc(), &p, BackendKind::Cpu, &[]).unwrap())
                .unwrap();
        assert!(
            after
                .diagnostics
                .iter()
                .all(|x| x.diagnostic.code != "E0101"),
            "{:?}",
            after.diagnostics
        );
        // Same edges as the original graph.
        assert_eq!(
            p2.doc().graphs[&gid].edges.len(),
            doc().graphs[&gid].edges.len()
        );
    }

    #[test]
    fn unknown_graph_is_invalid_params() {
        let p = GraphDiagnosticsParams {
            graph: GraphId::from_u128(77).to_string(),
        };
        assert!(graph_diagnostics(&doc(), &p, BackendKind::Cpu, &[]).is_err());
    }
}
