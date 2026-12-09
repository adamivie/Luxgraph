//! `graph.diagnostics` (02 §19): the compiler's diagnostics of a document graph with each
//! quick-fix turned into ready-to-apply graph commands. Also `graph.node_types` (07 §8.2): the
//! built-in descriptors plus those of a graph's registered user node types
//! (`user.shader:<sha256>`), which the Studio cannot know from its generated built-in
//! catalogue, `shader.reflect` and `shader.status` (M1c-B3: how each shader node runs).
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
    GraphNodeTypesResult, GraphQuickFix, ShaderBuildState, ShaderNodeStatus, ShaderReflectParams,
    ShaderReflectResult, ShaderStatusParams, ShaderStatusResult,
};
use lux_core::id::{GraphId, NodeId};
use lux_graph::NodeRegistry;
use lux_graph::caps::BackendKind;
use lux_graph::model::{Graph, NodeTypeRef, PortKey, derive_u128};
use lux_graph::quickfix::{QuickFix, diagnose_on};
use lux_model::Document;
use serde_json::{Value, json};

use crate::origins::Origins;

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

/// The command batch of one fix on the inline graph `inner` reached through the host chain
/// `at` of document graph `graph` (M1c-C1 X1): the commands of [`fix_commands`] on `inner`,
/// addressed with `graph` and `at`, so a fix inside a subgraph is a plain `cmd.apply` batch.
#[must_use]
pub fn fix_commands_at(
    graph: GraphId,
    at: &[NodeId],
    inner: &Graph,
    fix: &QuickFix,
    registry: &NodeRegistry,
) -> Option<Vec<Value>> {
    let mut commands = fix_commands(inner, fix, registry)?;
    if !at.is_empty() {
        for c in &mut commands {
            let args = c.get_mut("args")?.as_object_mut()?;
            args.insert("graph".into(), json!(graph));
            args.insert("at".into(), json!(at));
        }
    }
    Some(commands)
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
    // Inner nodes of subgraphs: nested targets, fixes addressed with `at` (M1c-C1 X1).
    let origins = Origins::of(doc, graph);
    // A diagnostic of a node inside a subgraph gets the fixes of that node in its own inline
    // graph, addressed with `at`.
    let fixes_of = |d: &lux_core::Diagnostic, root: &[QuickFix]| -> Vec<GraphQuickFix> {
        let quick = |f: &QuickFix, commands| GraphQuickFix {
            label: f.label(),
            commands,
        };
        let Some(o) = d.target.as_deref().and_then(|t| origins.origin_of_path(t)) else {
            return root
                .iter()
                .filter_map(|f| fix_commands(graph, f, registry).map(|c| quick(f, c)))
                .collect();
        };
        let Some(inner) = doc
            .graphs
            .get(&o.graph)
            .and_then(|home| crate::origins::inline_graph(home, &o.at))
        else {
            return Vec::new();
        };
        let local = origins.localize(d, o, inner.id);
        lux_graph::quickfix::quick_fixes(&local, inner, registry)
            .iter()
            .filter_map(|f| {
                fix_commands_at(o.graph, &o.at, inner, f, registry).map(|c| quick(f, c))
            })
            .collect()
    };
    let diagnostics = diagnose_on(graph, registry, &resolve, backend)
        .into_iter()
        .map(|mut fd| {
            let fixes = fixes_of(&fd.diagnostic, &fd.fixes);
            origins.nest(std::slice::from_mut(&mut fd.diagnostic));
            crate::names::humanize_all(doc, std::slice::from_mut(&mut fd.diagnostic));
            let diagnostic = serde_json::to_value(&fd.diagnostic)
                .and_then(serde_json::from_value)
                .map_err(LuxError::internal)?;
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

/// The shader node types of `graph` and of every inline subgraph inside it (depth first), as
/// descriptor JSON keyed by type ref, plus the `E0701`s of sources that do not reflect.
fn collect_user_types(
    graph: &Graph,
    out: &mut std::collections::BTreeMap<String, Value>,
    diags: &mut Vec<lux_core::Diagnostic>,
) {
    let (registry, d) = builtin().with_shader_nodes(graph);
    diags.extend(d);
    for n in graph.nodes.values() {
        if n.ty.0.starts_with(lux_graph::model::SHADER_TYPE_PREFIX)
            && !out.contains_key(n.ty.0.as_str())
            && let Some(t) = registry.get(&n.ty)
        {
            out.insert(
                n.ty.0.to_string(),
                lux_graph::registry::descriptor_json(t.as_ref()),
            );
        }
        if let Some(inner) = n.subgraph.as_ref().and_then(|s| s.inline()) {
            collect_user_types(inner, out, diags);
        }
    }
}

/// `graph.node_types` (M1c-B1 §8, 07 §8.2): the built-in descriptors plus those of the shader
/// node types `p.graph` uses, also inside its inline subgraphs (sources that reflect), in the
/// shape of the descriptor export ([`lux_graph::registry::descriptor_json`]), sorted by type
/// ref; and the `E0701`s of the graph's sources that do not reflect.
///
/// # Errors
/// `invalid_params` for an unknown graph id.
pub fn node_types(doc: &Document, p: &GraphNodeTypesParams) -> Result<Value, LuxError> {
    let mut types = std::collections::BTreeMap::new();
    if let Value::Array(v) = lux_graph::registry::export_descriptors(builtin()) {
        for d in v {
            let ty = d
                .get("ty")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            types.insert(ty, d);
        }
    }
    let mut raw = Vec::new();
    if let Some(g) = &p.graph {
        let gid: GraphId = g.parse().map_err(LuxError::invalid_params)?;
        let graph = doc
            .graphs
            .get(&gid)
            .ok_or_else(|| LuxError::invalid_params(format!("unknown graph {gid}")))?;
        collect_user_types(graph, &mut types, &mut raw);
    }
    let diagnostics = wire_diagnostics(&raw)?;
    serde_json::to_value(GraphNodeTypesResult {
        types: types.into_values().collect(),
        diagnostics,
    })
    .map_err(LuxError::internal)
}

/// Core diagnostics as API wire diagnostics.
fn wire_diagnostics<T: serde::Serialize, U: serde::de::DeserializeOwned>(
    raw: &[T],
) -> Result<Vec<U>, LuxError> {
    raw.iter()
        .map(|d| {
            serde_json::to_value(d)
                .and_then(serde_json::from_value)
                .map_err(LuxError::internal)
        })
        .collect()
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
    let diagnostics = wire_diagnostics(&report.diagnostics)?;
    serde_json::to_value(ShaderReflectResult {
        ty: report.ty,
        descriptor,
        diagnostics,
    })
    .map_err(LuxError::internal)
}

/// The shader nodes of `graph` and of the inline graphs inside it, depth first in node order,
/// each with the host chain (`at`) that reaches it.
fn collect_shader_nodes<'g>(
    graph: &'g Graph,
    at: &mut Vec<NodeId>,
    out: &mut Vec<(Vec<NodeId>, &'g lux_graph::model::NodeInstance)>,
) {
    for n in graph.nodes.values() {
        if n.ty.0.starts_with(lux_graph::model::SHADER_TYPE_PREFIX) {
            out.push((at.clone(), n));
        }
        if let Some(inner) = n.subgraph.as_ref().and_then(|s| s.inline()) {
            at.push(n.id);
            collect_shader_nodes(inner, at, out);
            at.pop();
        }
    }
}

/// `shader.status` (M1c-B3): how each shader node of `p.graph` runs, those inside its inline
/// subgraphs included (with their `at`, M1c-C1 §6.6), from its stored source (does it
/// reflect), the engine's `backend`, the shader guard's suspect set
/// (`W0704`) and `build`: the diagnostics the installed show and the hot-reload watcher hold
/// for the graph's nodes (GPU rejections, whose message ends in
/// [`crate::gpu_show::codes::SHADER_LAST_GOOD_SUFFIX`] when the last good version runs,
/// else [`crate::gpu_show::codes::SHADER_BLACK_SUFFIX`]; file rejections).
///
/// # Errors
/// `invalid_params` for an unknown graph id.
pub fn shader_status(
    doc: &Document,
    p: &ShaderStatusParams,
    backend: BackendKind,
    build: &[lux_core::Diagnostic],
) -> Result<Value, LuxError> {
    use crate::gpu_show::codes;
    let gid: GraphId = p.graph.parse().map_err(LuxError::invalid_params)?;
    let graph = doc
        .graphs
        .get(&gid)
        .ok_or_else(|| LuxError::invalid_params(format!("unknown graph {gid}")))?;
    // Shader nodes of the graph and of its inline subgraphs (M1c-C1 §6.6: the palette creates
    // them there with `at`), depth first; build diagnostics target their nested doc paths
    // (the compile nests them, `crate::origins::nest_compile_diagnostics`).
    let mut found: Vec<(Vec<NodeId>, &lux_graph::model::NodeInstance)> = Vec::new();
    collect_shader_nodes(graph, &mut Vec::new(), &mut found);
    let mut nodes = Vec::new();
    for (at, n) in found {
        let target = crate::origins::node_path(gid, &at, n.id);
        let mut diags: Vec<lux_core::Diagnostic> = build
            .iter()
            .filter(|d| d.target.as_deref() == Some(target.as_str()))
            .cloned()
            .collect();
        let source = n
            .params
            .get(&lux_model::doc::graph::ParamKey(
                lux_model::doc::graph::SHADER_SOURCE_PARAM.into(),
            ))
            .and_then(|v| v.0.as_str())
            .unwrap_or_default();
        let report = lux_graph::shader_node::reflect_source(source);
        let rejected = diags
            .iter()
            .find(|d| d.message.starts_with(codes::SHADER_GPU_REJECTED_MSG))
            .map(|d| d.message.ends_with(codes::SHADER_LAST_GOOD_SUFFIX));
        let state = match &report.node_type {
            None => {
                diags.extend(
                    report
                        .diagnostics
                        .iter()
                        .cloned()
                        .map(|d| d.with_target(target.clone())),
                );
                ShaderBuildState::Invalid
            }
            Some(_) if report.ty.as_deref() != Some(n.ty.0.as_str()) => {
                diags.push(
                    lux_core::Diagnostic::error(
                        "E0701",
                        "the node type does not match its source (the document was edited \
                         outside the engine); set the source again to repair it",
                    )
                    .with_target(target.clone()),
                );
                ShaderBuildState::Invalid
            }
            Some(_) if backend == BackendKind::Cpu => ShaderBuildState::CpuBackend,
            Some(t) if lux_graph::shader::is_suspect(&t.semantic_hash) => ShaderBuildState::Suspect,
            Some(_) => match rejected {
                Some(true) => ShaderBuildState::RejectedLastGood,
                Some(false) => ShaderBuildState::RejectedBlack,
                None => ShaderBuildState::Ok,
            },
        };
        nodes.push(ShaderNodeStatus {
            node: n.id.to_string(),
            at: at.iter().map(ToString::to_string).collect(),
            ty: n.ty.0.to_string(),
            state,
            diagnostics: wire_diagnostics(&diags)?,
        });
    }
    let backend = if backend == BackendKind::Gpu {
        lux_api::proto::RenderBackendKind::Gpu
    } else {
        lux_api::proto::RenderBackendKind::Cpu
    };
    serde_json::to_value(ShaderStatusResult { backend, nodes }).map_err(LuxError::internal)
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

    fn apply(p: &mut CommandProcessor, seq: u64, commands: Vec<Command>) {
        let catalog = RegistryCatalog(std::sync::Arc::new(NodeRegistry::builtin()));
        p.apply(
            CommandEnvelope {
                client: ClientId(1),
                seq,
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
    }

    /// M1c-C1 X1: a diagnostic of a node inside an inline subgraph targets its nested path,
    /// and its quick-fix is a batch addressed with `at` that clears it.
    #[test]
    fn quick_fixes_inside_subgraphs_are_addressed_with_at() {
        let gid: GraphId = G1.parse().unwrap();
        let nid: NodeId = ND1.parse().unwrap();
        let host = NodeId::from_u128(0x4057);
        let mut p = CommandProcessor::new(
            doc(),
            ProcessorConfig::default(),
            IdGen::deterministic(1, 1_700_000_000_000),
        );
        let group: Command = serde_json::from_value(json!({"kind": "graph", "args": {
            "op": "group_into_subgraph", "graph": gid, "nodes": [nid], "host": host,
            "name": "Rainbow FX"
        }}))
        .unwrap();
        apply(&mut p, 1, vec![group]);
        let mut d = p.doc().clone();
        let g = std::sync::Arc::make_mut(d.graphs.get_mut(&gid).unwrap());
        let Some(lux_graph::model::SubgraphRef::Inline(inner)) =
            g.nodes.get_mut(&host).unwrap().subgraph.as_mut()
        else {
            panic!("inline host")
        };
        inner.nodes.get_mut(&nid).unwrap().ty = NodeTypeRef("lux.gen.rainbo@1".into());

        let params = GraphDiagnosticsParams { graph: G1.into() };
        let r: GraphDiagnosticsResult =
            serde_json::from_value(graph_diagnostics(&d, &params, BackendKind::Cpu, &[]).unwrap())
                .unwrap();
        let e = r
            .diagnostics
            .iter()
            .find(|x| x.diagnostic.code == "E0101")
            .expect("E0101");
        assert_eq!(
            e.diagnostic.target.as_deref(),
            Some(format!("/graphs/{gid}/nodes/{host}/subgraph/Inline/nodes/{nid}").as_str())
        );
        let fix = e.fixes.first().expect("fix");
        assert!(
            fix.commands
                .iter()
                .all(|c| c["args"]["at"] == json!([host]) && c["args"]["graph"] == json!(gid)),
            "{:?}",
            fix.commands
        );
        let commands: Vec<Command> = fix
            .commands
            .iter()
            .map(|c| serde_json::from_value(c.clone()).unwrap())
            .collect();
        let mut p2 = CommandProcessor::new(
            d,
            ProcessorConfig::default(),
            IdGen::deterministic(2, 1_700_000_000_000),
        );
        apply(&mut p2, 1, commands);
        let after: GraphDiagnosticsResult = serde_json::from_value(
            graph_diagnostics(p2.doc(), &params, BackendKind::Cpu, &[]).unwrap(),
        )
        .unwrap();
        assert!(
            after
                .diagnostics
                .iter()
                .all(|x| x.diagnostic.code != "E0101"),
            "{:?}",
            after.diagnostics
        );
    }

    const PIXEL: &str = "//! lux.param gain : f32 = 0.5 range(0, 2)
struct Params { gain: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(params.gain, 0.0, 0.0, 1.0);
}
";

    fn shader_node(id: u128, src: &str) -> lux_graph::model::NodeInstance {
        serde_json::from_value(json!({
            "id": NodeId::from_u128(id).to_string(),
            "ty": lux_graph::shader_node::shader_type_ref(src),
            "params": {"source": src},
        }))
        .unwrap()
    }

    #[test]
    fn node_types_lists_shader_descriptors_including_inline_subgraphs() {
        let mut d = doc();
        let gid: GraphId = G1.parse().unwrap();
        let g = std::sync::Arc::make_mut(d.graphs.get_mut(&gid).unwrap());
        let top = shader_node(900, PIXEL);
        g.nodes.insert(top.id, top);
        // A different source inside an inline subgraph.
        let inner_src = PIXEL.replace("0.5 range(0, 2)", "0.25 range(0, 4)");
        let mut inner: Graph = serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(901).to_string(),
            "kind": "Library",
        }))
        .unwrap();
        let n = shader_node(902, &inner_src);
        inner.nodes.insert(n.id, n);
        let host: lux_graph::model::NodeInstance = serde_json::from_value(json!({
            "id": NodeId::from_u128(903).to_string(),
            "ty": "lux.struct.subgraph@1",
        }))
        .unwrap();
        let host_id = host.id;
        g.nodes.insert(host_id, host);
        g.nodes.get_mut(&host_id).unwrap().subgraph =
            Some(lux_graph::model::SubgraphRef::Inline(Box::new(inner)));
        // And a broken one (source does not match the type).
        let mut bad = shader_node(904, PIXEL);
        bad.ty = NodeTypeRef(lux_graph::shader_node::shader_type_ref("other").into());
        g.nodes.insert(bad.id, bad);

        let r: GraphNodeTypesResult = serde_json::from_value(
            node_types(
                &d,
                &GraphNodeTypesParams {
                    graph: Some(G1.into()),
                },
            )
            .unwrap(),
        )
        .unwrap();
        let tys: Vec<&str> = r
            .types
            .iter()
            .filter_map(|x| x["ty"].as_str())
            .filter(|t| t.starts_with(lux_graph::model::SHADER_TYPE_PREFIX))
            .collect();
        let mut want = vec![
            lux_graph::shader_node::shader_type_ref(PIXEL),
            lux_graph::shader_node::shader_type_ref(&inner_src),
        ];
        want.sort();
        assert_eq!(tys, want);
        // Same JSON shape as the generated built-in catalogue, with the reflected param.
        let top_ty = lux_graph::shader_node::shader_type_ref(PIXEL);
        let top_desc = r.types.iter().find(|x| x["ty"] == top_ty.as_str()).unwrap();
        let gain = top_desc["params"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["key"] == "gain")
            .expect("gain param");
        assert_eq!(gain["spec"]["kind"], "float");
        assert!(
            top_desc["outputs"]
                .as_array()
                .is_some_and(|o| !o.is_empty())
        );
        assert!(
            r.diagnostics.iter().any(|x| x.code == "E0701"),
            "{:?}",
            r.diagnostics
        );
    }

    #[test]
    fn node_types_of_a_graph_without_user_nodes_is_the_builtin_catalogue() {
        let r: GraphNodeTypesResult = serde_json::from_value(
            node_types(
                &doc(),
                &GraphNodeTypesParams {
                    graph: Some(G1.into()),
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert!(r.diagnostics.is_empty());
        assert!(!r.types.is_empty(), "the built-in catalogue");
        assert!(r.types.iter().all(|x| {
            !x["ty"]
                .as_str()
                .unwrap_or_default()
                .starts_with(lux_graph::model::SHADER_TYPE_PREFIX)
        }));
        let unknown = GraphNodeTypesParams {
            graph: Some(GraphId::from_u128(77).to_string()),
        };
        assert!(node_types(&doc(), &unknown).is_err());
    }

    /// `shader.status` of graph G1 with `nodes` added, on `backend`, with `build` diagnostics.
    fn status_of(
        nodes: Vec<lux_graph::model::NodeInstance>,
        backend: BackendKind,
        build: &[lux_core::Diagnostic],
    ) -> ShaderStatusResult {
        let mut d = doc();
        let gid: GraphId = G1.parse().unwrap();
        let g = std::sync::Arc::make_mut(d.graphs.get_mut(&gid).unwrap());
        for n in nodes {
            g.nodes.insert(n.id, n);
        }
        let p = ShaderStatusParams { graph: G1.into() };
        serde_json::from_value(shader_status(&d, &p, backend, build).unwrap()).unwrap()
    }

    fn rejection(node: u128, suffix: &str) -> lux_core::Diagnostic {
        lux_core::Diagnostic::error(
            "E0701",
            format!(
                "{}: driver said no; {suffix}",
                crate::gpu_show::codes::SHADER_GPU_REJECTED_MSG
            ),
        )
        .with_target(format!("/graphs/{G1}/nodes/{}", NodeId::from_u128(node)))
    }

    #[test]
    fn shader_status_reports_each_build_state() {
        use crate::gpu_show::codes;
        let ok = shader_node(910, PIXEL);
        let last_good_src = PIXEL.replace("0.5 range", "0.75 range");
        let last_good = shader_node(911, &last_good_src);
        let black_src = PIXEL.replace("0.5 range", "0.625 range");
        let black = shader_node(912, &black_src);
        // A broken stored source (as a project saved elsewhere could hold).
        let broken_src = "fn field(ctx: LuxCtx) -> vec4<f32> {\n    return nope;\n}\n";
        let broken = shader_node(913, broken_src);
        let build = [
            rejection(911, codes::SHADER_LAST_GOOD_SUFFIX),
            rejection(912, codes::SHADER_BLACK_SUFFIX),
        ];
        let r = status_of(vec![ok, last_good, black, broken], BackendKind::Gpu, &build);
        assert_eq!(r.backend, lux_api::proto::RenderBackendKind::Gpu);
        let state = |id: u128| {
            r.nodes
                .iter()
                .find(|n| n.node == NodeId::from_u128(id).to_string())
                .unwrap()
        };
        assert_eq!(state(910).state, ShaderBuildState::Ok);
        assert!(state(910).diagnostics.is_empty());
        assert_eq!(
            state(910).ty,
            lux_graph::shader_node::shader_type_ref(PIXEL)
        );
        assert_eq!(state(911).state, ShaderBuildState::RejectedLastGood);
        assert_eq!(state(911).diagnostics.len(), 1);
        assert_eq!(state(912).state, ShaderBuildState::RejectedBlack);
        let inv = state(913);
        assert_eq!(inv.state, ShaderBuildState::Invalid);
        assert!(
            inv.diagnostics
                .iter()
                .any(|d| d.code == "E0701" && d.span.is_some_and(|s| s.line == 2)),
            "{:?}",
            inv.diagnostics
        );
        // Only shader nodes are listed, in node order.
        assert_eq!(r.nodes.len(), 4);
    }

    /// M1c-C1 §6.6: shader nodes inside inline subgraphs are reported with their host chain,
    /// and a GPU rejection at their nested path (as the compile nests it) is theirs.
    #[test]
    fn shader_status_reports_shader_nodes_inside_inline_subgraphs() {
        use crate::gpu_show::codes;
        let gid: GraphId = G1.parse().unwrap();
        let inner_src = PIXEL.replace("0.5 range", "0.375 range");
        let deep_src = PIXEL.replace("0.5 range", "0.4375 range");
        let host = |id: u128, inner_id: u128, nodes: Vec<lux_graph::model::NodeInstance>| {
            let mut g: Graph = serde_json::from_value(json!({
                "schema": "luxgraph/graph@1.0.0",
                "id": GraphId::from_u128(inner_id).to_string(),
                "kind": "Library",
            }))
            .unwrap();
            for n in nodes {
                g.nodes.insert(n.id, n);
            }
            let mut h: lux_graph::model::NodeInstance = serde_json::from_value(json!({
                "id": NodeId::from_u128(id).to_string(),
                "ty": "lux.struct.subgraph@1",
            }))
            .unwrap();
            h.subgraph = Some(lux_graph::model::SubgraphRef::Inline(Box::new(g)));
            h
        };
        let deep = host(942, 943, vec![shader_node(944, &deep_src)]);
        let outer = host(940, 941, vec![shader_node(945, &inner_src), deep]);
        let (h1, h2) = (NodeId::from_u128(940), NodeId::from_u128(942));
        let build = [lux_core::Diagnostic::error(
            "E0701",
            format!(
                "{}: driver said no; {}",
                codes::SHADER_GPU_REJECTED_MSG,
                codes::SHADER_BLACK_SUFFIX
            ),
        )
        .with_target(crate::origins::node_path(
            gid,
            &[h1, h2],
            NodeId::from_u128(944),
        ))];
        let r = status_of(
            vec![shader_node(946, PIXEL), outer],
            BackendKind::Gpu,
            &build,
        );
        let of = |id: u128| {
            r.nodes
                .iter()
                .find(|n| n.node == NodeId::from_u128(id).to_string())
                .unwrap_or_else(|| panic!("node {id} in {:?}", r.nodes))
        };
        assert!(of(946).at.is_empty());
        assert_eq!(of(946).state, ShaderBuildState::Ok);
        assert_eq!(of(945).at, vec![h1.to_string()]);
        assert_eq!(of(945).state, ShaderBuildState::Ok);
        assert_eq!(
            of(945).ty,
            lux_graph::shader_node::shader_type_ref(&inner_src)
        );
        assert_eq!(of(944).at, vec![h1.to_string(), h2.to_string()]);
        assert_eq!(of(944).state, ShaderBuildState::RejectedBlack);
        assert_eq!(r.nodes.len(), 3);
        // The wire form omits an empty chain.
        let wire = serde_json::to_value(of(946)).unwrap();
        assert!(wire.get("at").is_none(), "{wire}");
    }

    #[test]
    fn shader_status_on_cpu_and_for_suspects() {
        // The suspect set is process-global and keyed by the semantic hash, which ignores
        // `//!` directive lines: the WGSL body must differ from every other test's source,
        // or a test running in parallel sees its own shader as suspect.
        let src = PIXEL.replace("params.gain, 0.0, 0.0", "params.gain, 0.3125, 0.0");
        let node = shader_node(920, &src);
        let cpu = status_of(vec![node.clone()], BackendKind::Cpu, &[]);
        assert_eq!(cpu.backend, lux_api::proto::RenderBackendKind::Cpu);
        assert_eq!(cpu.nodes[0].state, ShaderBuildState::CpuBackend);
        let hash = lux_graph::shader_node::prepare(&src).unwrap().semantic_hash;
        lux_graph::shader::set_suspect(hash, true);
        let gpu = status_of(vec![node.clone()], BackendKind::Gpu, &[]);
        lux_graph::shader::set_suspect(hash, false);
        assert_eq!(gpu.nodes[0].state, ShaderBuildState::Suspect);
        let after = status_of(vec![node], BackendKind::Gpu, &[]);
        assert_eq!(after.nodes[0].state, ShaderBuildState::Ok);
    }

    #[test]
    fn shader_status_flags_a_type_that_does_not_match_its_source() {
        let mut n = shader_node(930, PIXEL);
        n.ty = NodeTypeRef(lux_graph::shader_node::shader_type_ref("something else").into());
        let r = status_of(vec![n], BackendKind::Gpu, &[]);
        assert_eq!(r.nodes[0].state, ShaderBuildState::Invalid);
        assert!(r.nodes[0].diagnostics.iter().any(|d| d.code == "E0701"));
        let unknown = ShaderStatusParams {
            graph: GraphId::from_u128(77).to_string(),
        };
        assert!(shader_status(&doc(), &unknown, BackendKind::Gpu, &[]).is_err());
    }

    #[test]
    fn unknown_graph_is_invalid_params() {
        let p = GraphDiagnosticsParams {
            graph: GraphId::from_u128(77).to_string(),
        };
        assert!(graph_diagnostics(&doc(), &p, BackendKind::Cpu, &[]).is_err());
    }
}
