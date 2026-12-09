//! Graph compiler (02 §6), M0 phases: resolve → validate → infer → rate check → cycle error →
//! DCE → schedule → linear-scan allocation → keep/fresh state plan. Never panics on any input
//! (proptest owner obligation); broken graphs compile to programs that output black plus
//! diagnostics (spine principle 3).
//!
//! M0 specifics (02 §21): no subgraphs, feedback, constant folding (except compile-rate
//! selections), incremental caches or fusion. `Rasterize` is the only auto-converter; kernels
//! are lowered one node at a time to CPU VM bytecode.

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::NodeId;
use lux_core::rt::SlotId;
use lux_model::doc::graph::{
    Elem, Graph, GraphKind, NodeInstance, ParamKey, PortKey, PortType, PortTypeSpec,
};
use lux_model::schema::kinds;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, PixelSet};
use smallvec::SmallVec;

use crate::fold::FoldReport;
use crate::fusion::{FusionConfig, FusionMode, FusionVertex, MaterializeReason, plan_fusion};
use crate::instance::GraphOwner;
use crate::ir::{InputBinding, IrBuilder, Op, VmProgram};
use crate::node::{ControlNode, CpuNode, KernelNode};
use crate::nodes::structure::{GRAPH_INPUT, GRAPH_OUTPUT};
use crate::params::{ParamRefs, ParamVal};
use crate::program::{
    GraphProgram, NodeKind, NodeSpec, ParamLayout, ParamSlotInfo, Step, ValueRef,
};
use crate::registry::{BuildRequest, BuiltNode, BuiltinOp, NodeDescriptor, NodeRegistry, NodeType};
use crate::state::{SLOT_CUSTOM, SLOT_PIXELS, StateDecl, StateInit};
use crate::types::{Rate, class_default, is_control, is_pointwise, rate_of};

/// Maximum frame or control registers of one program.
const MAX_REGS: usize = u16::MAX as usize;

/// Inputs shared by all graph compiles of one show compile.
#[derive(Debug)]
pub struct CompileCx<'a> {
    /// Node registry.
    pub registry: &'a NodeRegistry,
    /// Compiled stage.
    pub stage: &'a CompiledStage,
    /// Stage document (selection queries are resolved against it).
    pub doc_stage: &'a Stage,
    /// Render rate.
    pub render_hz: f32,
    /// Kernel fusion (02 §6.11); `FusionMode::Off` emits one kernel per node.
    pub fusion: FusionMode,
    /// Backend the program will execute on (02 §6.9): a node whose type lacks it is disabled
    /// with `E0501` (black). GPU-only kernels compiled for the GPU still output black if the
    /// show ends up on the CPU (`GraphProgram::gpu_only`).
    pub backend: crate::caps::BackendKind,
}

/// Node implementations built for one instance, index = node slot (moved to Render in the
/// `ShowSwap`).
#[non_exhaustive]
pub enum NodeImpl {
    /// Kernel node control part.
    Kernel(Box<dyn KernelNode>),
    /// CPU node.
    Cpu(Box<dyn CpuNode>),
    /// Control node.
    Control(Box<dyn ControlNode>),
    /// Compiler-handled (no runtime object).
    Structural,
}

impl std::fmt::Debug for NodeImpl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Kernel(_) => "Kernel(..)",
            Self::Cpu(_) => "Cpu(..)",
            Self::Control(_) => "Control(..)",
            Self::Structural => "Structural",
        })
    }
}

/// Result of compiling one graph instance.
#[derive(Debug)]
pub struct CompiledInstance {
    /// The program.
    pub program: GraphProgram,
    /// Built node implementations (index = node slot).
    pub impls: Box<[NodeImpl]>,
    /// Live params in registration order (replayed by [`relink_params`] on a cache hit).
    pub live: Box<[LiveParam]>,
    /// How to rebuild `impls` without recompiling (per node slot; `None` = structural).
    pub recipes: Arc<[Option<ImplRecipe>]>,
}

/// One live param registration of a compiled program (per-graph compile reuse, 02 §6.15).
#[derive(Clone, Debug, PartialEq)]
pub struct LiveParam {
    /// Index into `program.params.slot_ids`.
    pub index: u32,
    /// Document node (derived id inside subgraphs).
    pub node: NodeId,
    /// Param key.
    pub key: smol_str::SmolStr,
    /// Full param path.
    pub path: ParamPath,
    /// Slot metadata.
    pub meta: lux_model::ParamMetaRt,
    /// Kind (decodes the document value).
    pub kind: crate::registry::ParamKind,
}

/// Owned inputs of one `NodeType::build` call, kept so a cached program can get fresh node
/// implementations (Render owns and mutates the previous ones).
#[derive(Clone)]
pub struct ImplRecipe {
    ty: Arc<dyn NodeType>,
    instance: NodeInstance,
    inputs: Vec<Option<PortType>>,
    outputs: Vec<PortType>,
    params: ParamRefs,
    selections: Vec<Option<PixelSet>>,
    seed: u64,
}

impl std::fmt::Debug for ImplRecipe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImplRecipe")
            .field("ty", &self.instance.ty)
            .field("node", &self.instance.id)
            .finish_non_exhaustive()
    }
}

impl CompiledInstance {
    /// Fresh node implementations for this program (cache hit). Nodes whose build fails now
    /// (it succeeded at compile time, so only a non-deterministic type can fail) become
    /// structural and output black.
    #[must_use]
    pub fn rebuild_impls(&self, stage: &CompiledStage, doc_stage: &Stage) -> Box<[NodeImpl]> {
        rebuild_impls(&self.recipes, stage, doc_stage)
    }
}

/// Fresh node implementations from impl recipes (see [`CompiledInstance::rebuild_impls`]).
#[must_use]
pub fn rebuild_impls(
    recipes: &[Option<ImplRecipe>],
    stage: &CompiledStage,
    doc_stage: &Stage,
) -> Box<[NodeImpl]> {
    {
        recipes
            .iter()
            .map(|r| {
                let Some(r) = r else {
                    return NodeImpl::Structural;
                };
                let sels: Vec<Option<&PixelSet>> =
                    r.selections.iter().map(Option::as_ref).collect();
                let req = BuildRequest {
                    instance: &r.instance,
                    inputs: &r.inputs,
                    outputs: &r.outputs,
                    params: &r.params,
                    selections: &sels,
                    stage,
                    doc_stage,
                    seed: r.seed,
                };
                match r.ty.build(&req) {
                    Ok(BuiltNode::Kernel(k)) => NodeImpl::Kernel(k),
                    Ok(BuiltNode::Cpu(c)) => NodeImpl::Cpu(c),
                    Ok(BuiltNode::Control(c)) => NodeImpl::Control(c),
                    _ => NodeImpl::Structural,
                }
            })
            .collect()
    }
}

/// Re-registers the live params of a (cached) program in `params`, in compile order, with the
/// current document values of `graph`, and returns the program rebound to the new slot ids.
/// Registration failures leave the param non-live and are reported as `W0106`.
pub fn relink_params(
    program: &GraphProgram,
    live: &[LiveParam],
    graph: &Graph,
    params: &mut ParamTableBuilder,
) -> (GraphProgram, Vec<Diagnostic>) {
    let mut ids: Vec<Option<SlotId>> = vec![None; program.params.slot_ids.len()];
    let mut diags = Vec::new();
    for lp in live {
        let doc = graph
            .nodes
            .get(&lp.node)
            .and_then(|n| n.params.get(&ParamKey(lp.key.clone())))
            .and_then(|v| lp.kind.decode(&v.0).ok())
            .unwrap_or_else(|| lp.kind.default_value());
        let doc = match doc {
            ParamVal::Num(n) => lp.kind.clamp(n),
            ParamVal::Text(_) => [0.0; 4],
        };
        match params.insert(lp.path.clone(), lp.meta, doc) {
            Ok(id) => {
                if let Some(slot) = ids.get_mut(lp.index as usize) {
                    *slot = Some(id);
                }
            }
            Err(e) => diags.push(
                Diagnostic::warning("W0106", format!("param {:?} is not live: {e}", lp.key))
                    .with_target(format!("/graphs/{}/nodes/{}", graph.id, lp.node)),
            ),
        }
    }
    (program.with_slot_ids(ids.into_boxed_slice()), diags)
}

/// The graph compiler (stateless in M0; incremental caches arrive in M1).
#[derive(Debug, Default)]
pub struct GraphCompiler;

impl GraphCompiler {
    /// Compiles `graph` for `owner`. Live params are allocated in `params` under
    /// `param_prefix` (e.g. `/tracks/{t}/clips/{c}/graph`) as
    /// `{prefix}/nodes/{nodeId}/params/{key}`.
    #[must_use]
    pub fn compile(
        &self,
        graph: &Graph,
        owner: GraphOwner,
        param_prefix: &ParamPath,
        params: &mut ParamTableBuilder,
        cx: &CompileCx<'_>,
    ) -> CompiledInstance {
        self.compile_with_taps(graph, owner, param_prefix, params, cx, &[])
    }

    /// [`GraphCompiler::compile`] with `node_tap` preview taps (01-10): every tapped output is
    /// materialized (fusion rule M1) and stays readable after `eval`; the program lists them
    /// in [`GraphProgram::taps`]. A tapped node that does not reach the output is compiled too
    /// (with its inputs) so it can be previewed; the output is unaffected. Taps on unknown
    /// nodes/ports or non-value ports are ignored.
    #[must_use]
    pub fn compile_with_taps(
        &self,
        graph: &Graph,
        owner: GraphOwner,
        param_prefix: &ParamPath,
        params: &mut ParamTableBuilder,
        cx: &CompileCx<'_>,
        taps: &[(NodeId, smol_str::SmolStr)],
    ) -> CompiledInstance {
        // Shader nodes are typed by their source (02 §10): register this graph's shader types.
        let (registry, shader_diags) = cx.registry.with_shader_nodes(graph);
        let local;
        let cx = if let std::borrow::Cow::Owned(r) = &registry {
            local = CompileCx { registry: r, ..*cx };
            &local
        } else {
            cx
        };
        let (prepared, mut fold) = prepare_graph(graph, cx.registry);
        let graph = prepared.as_ref().unwrap_or(graph);
        let mut a = Analysis::run(graph, cx.registry);
        a.diags.extend(shader_diags);
        if !a.fatal {
            a.keep_tapped(taps);
        }
        let pixels = cx.stage.table().len;
        if a.fatal {
            // Still typed for `graph.types` (a schema or kind error does not hide the ports).
            let types = Arc::new(analyze_types(graph, cx.registry));
            let mut ci = black_instance(graph, owner, pixels, a.diags);
            ci.program.types = types;
            ci.program.fold = fold;
            return ci;
        }
        let types = Arc::new(a.resolved_types());
        let mut b = Builder::new(&a, owner, param_prefix, pixels, cx);
        b.build(&mut a, params);
        for (node, port) in taps {
            let Some(v) = a.nodes.iter().position(|n| n.id == *node) else {
                continue;
            };
            let Some(idx) = a.nodes[v].desc().and_then(|d| d.output(port)) else {
                continue;
            };
            let r = match b.values.get(&(v, idx)) {
                Some(Value::Frame(f)) => VRef::Frame(*f),
                Some(Value::Control(c)) => VRef::Ctl(ValueRef::Control(*c)),
                _ => continue,
            };
            b.taps.push((*node, port.clone(), r));
        }
        fold.selections = b.folded_selections;
        fold.dead = a.dead_count();
        let mut ci = b.finish(a.diags);
        ci.program.types = types;
        ci.program.fold = fold;
        ci
    }

    /// Validation only (no build, no param allocation), for diagnostics.
    #[must_use]
    pub fn validate(&self, graph: &Graph, cx: &CompileCx<'_>) -> Vec<Diagnostic> {
        let (registry, mut diags) = cx.registry.with_shader_nodes(graph);
        let (prepared, _) = prepare_graph(graph, &registry);
        diags.extend(Analysis::run(prepared.as_ref().unwrap_or(graph), &registry).diags);
        diags
    }
}

/// The compiler's analysis diagnostics of `graph` without a stage (02 §19 `graph.diagnostics`):
/// shader reflection, schema and kind checks, node resolution, edge validation, cycles and
/// typing. Build-time diagnostics (selections, params needing the stage) are not included.
///
/// A `Library` graph is checked as the content it becomes once a subgraph node expands it
/// (02 §4.3): it is never played on its own, so the "not playable" kind error (`E0501`) of
/// [`GraphCompiler::compile`] does not apply to it here.
#[must_use]
pub fn check(graph: &Graph, registry: &NodeRegistry) -> Vec<Diagnostic> {
    let (registry, mut diags) = registry.with_shader_nodes(graph);
    let (prepared, _) = prepare_graph(graph, &registry);
    let g = prepared.as_ref().unwrap_or(graph);
    diags.extend(Analysis::run_kinds(g, &registry, Playable::OrLibrary).diags);
    diags
}

/// [`check`] plus the diagnostics that depend on the engine's backend (M1c-B1 §8): `E0501` at
/// every node whose type has no implementation on `backend` (the build gate of
/// [`GraphCompiler::compile`], reported here for graphs that are not playing) and every node
/// type's static [`NodeType::check`](crate::registry::NodeType::check) output (a shader's
/// `I0705` / `W0703` notes, `E0706`, `W0704`), targeted at the node.
#[must_use]
pub fn check_on(
    graph: &Graph,
    registry: &NodeRegistry,
    backend: crate::caps::BackendKind,
) -> Vec<Diagnostic> {
    let mut diags = check(graph, registry);
    let (registry, _) = registry.with_shader_nodes(graph);
    for (id, inst) in &graph.nodes {
        let Some(ty) = registry.get(&inst.ty) else {
            continue;
        };
        let target = format!("/graphs/{}/nodes/{id}", graph.id);
        if !ty.backends().contains(backend) {
            diags.push(backend_gate(&inst.ty.0, backend).with_target(target.clone()));
        }
        let cx = crate::registry::CheckCx {
            instance: inst,
            backend,
        };
        diags.extend(ty.check(&cx).into_iter().map(|d| {
            if d.target.is_some() {
                d
            } else {
                d.with_target(target.clone())
            }
        }));
    }
    diags
}

/// The `E0501` of a node whose type has no implementation on `backend` (it renders black).
fn backend_gate(ty: &str, backend: crate::caps::BackendKind) -> Diagnostic {
    Diagnostic::error(
        "E0501",
        format!(
            "node type {ty} has no implementation on the {} backend; it renders black",
            match backend {
                crate::caps::BackendKind::Cpu => "CPU",
                crate::caps::BackendKind::Gpu => "GPU",
            }
        ),
    )
}

/// Graph kinds an analysis accepts.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Playable {
    /// Graphs the compiler plays (Content, Effect).
    Only,
    /// Those plus `Library` graphs (checked as the content they expand into).
    OrLibrary,
}

impl Playable {
    fn accepts(self, kind: GraphKind) -> bool {
        match kind {
            GraphKind::Content | GraphKind::Effect => true,
            GraphKind::Library => self == Self::OrLibrary,
            GraphKind::Control => false,
        }
    }
}

/// The compiler's typing phases on `graph` (no schema or graph-kind check, no build): the
/// implementation of [`crate::infer::infer_types`].
pub(crate) fn analyze_types(graph: &Graph, registry: &NodeRegistry) -> crate::infer::ResolvedTypes {
    let (registry, _) = registry.with_shader_nodes(graph);
    Analysis::typed(graph, &registry).resolved_types()
}

/// The compiler's private rewrite of `graph` (the fold phase [`crate::fold::fold_constants`],
/// feedback splitting, inserted converters `crate::autoconv`), or `None` when the graph needs
/// none, plus the fold phase's report.
fn prepare_graph(graph: &Graph, registry: &NodeRegistry) -> (Option<Graph>, FoldReport) {
    let has_fb = graph
        .nodes
        .values()
        .any(|n| n.ty.0 == crate::feedback::FEEDBACK);
    let mut g = graph.clone();
    let fold = crate::fold::fold_constants(&mut g, registry);
    if has_fb {
        crate::feedback::split_feedback(&mut g);
    }
    let converted = crate::autoconv::insert_converters(&mut g, registry);
    let changed = has_fb || converted || fold != FoldReport::default();
    (changed.then_some(g), fold)
}

fn black_instance(
    graph: &Graph,
    owner: GraphOwner,
    pixels: u32,
    diags: Vec<Diagnostic>,
) -> CompiledInstance {
    CompiledInstance {
        program: GraphProgram {
            graph: graph.id,
            instance: owner.instance_id(),
            generation: 0,
            pixels,
            steps: Box::new([]),
            nodes: Box::new([]),
            kernels: Arc::from(Vec::new()),
            textures: Box::new([]),
            texel_tables: Box::new([]),
            inputs: Box::new([]),
            taps: Box::new([]),
            plan: Arc::default(),
            types: Arc::default(),
            fold: FoldReport::default(),
            params: ParamLayout::default(),
            derived_len: 0,
            frame_regs: 0,
            control_regs: 0,
            state: Box::new([]),
            output: None,
            diagnostics: diags.into(),
            gpu_only: Box::new([]),
            shaders: Box::new([]),
        },
        impls: Box::new([]),
        live: Box::new([]),
        recipes: Arc::from(Vec::new()),
    }
}

// ---------------------------------------------------------------------------------------------
// Analysis: resolve, validate, cycles, infer, rate check, DCE.
// ---------------------------------------------------------------------------------------------

/// A validated edge into a node input or param.
#[derive(Copy, Clone, Debug)]
struct InEdge {
    src: usize,
    port: usize,
    /// Document edge (conflicts on one input resolve to the smallest id).
    id: lux_core::id::EdgeId,
}

/// How a connected input receives its value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Conv {
    /// Same representation (frame → frame, control → control, selection → selection).
    Direct,
    /// Field/PixelSignal → Frame through an auto-inserted Rasterize.
    Rasterize,
    /// Control value read by a pointwise input (broadcast).
    ControlToPixels,
    /// Scalar control value read as a grey colour (control or pointwise input).
    Gray,
}

struct FNode<'g> {
    id: NodeId,
    inst: &'g NodeInstance,
    ty: Option<Arc<dyn NodeType>>,
    vals: Vec<ParamVal>,
    disabled: bool,
    inputs: Vec<Option<InEdge>>,
    params: Vec<Option<InEdge>>,
    in_types: Vec<Option<PortType>>,
    /// Inferred type of every input, connected or not (`graph.types`).
    in_expect: Vec<PortType>,
    in_conv: Vec<Conv>,
    param_conv: Vec<Conv>,
    out_types: Vec<PortType>,
    level: u32,
    live: bool,
}

impl FNode<'_> {
    fn desc(&self) -> Option<&NodeDescriptor> {
        self.ty.as_ref().map(|t| t.descriptor())
    }
}

struct Analysis<'g, 'c> {
    graph: &'g Graph,
    registry: &'c NodeRegistry,
    nodes: Vec<FNode<'g>>,
    order: Vec<usize>,
    output: Option<usize>,
    diags: Vec<Diagnostic>,
    fatal: bool,
}

impl<'g, 'c> Analysis<'g, 'c> {
    /// The typed analysis only (resolve, validate, cycles, schedule, infer): what
    /// [`crate::infer::infer_types`] reports, for any graph kind.
    fn typed(graph: &'g Graph, registry: &'c NodeRegistry) -> Self {
        let mut a = Self::empty(graph, registry);
        a.resolve();
        a.validate_edges();
        a.break_cycles();
        a.schedule_order();
        a.infer();
        a
    }

    fn empty(graph: &'g Graph, registry: &'c NodeRegistry) -> Self {
        Self {
            graph,
            registry,
            nodes: Vec::with_capacity(graph.nodes.len()),
            order: Vec::new(),
            output: None,
            diags: Vec::new(),
            fatal: false,
        }
    }

    fn run(graph: &'g Graph, registry: &'c NodeRegistry) -> Self {
        Self::run_kinds(graph, registry, Playable::Only)
    }

    fn run_kinds(graph: &'g Graph, registry: &'c NodeRegistry, kinds: Playable) -> Self {
        let mut a = Self::empty(graph, registry);
        let (kind, major) = kinds::GRAPH;
        if let Err(e) = graph.schema.check(kind, major) {
            a.diags
                .push(a.graph_diag(Diagnostic::error("E0103", e.to_string())));
            a.fatal = true;
            return a;
        }
        if !kinds.accepts(graph.kind) {
            a.diags.push(a.graph_diag(Diagnostic::error(
                "E0501",
                format!(
                    "{:?} graphs are not supported in M1 (Content and Effect only)",
                    graph.kind
                ),
            )));
            a.fatal = true;
            return a;
        }
        let mut a = Self::typed(graph, registry);
        a.find_output();
        a.dce();
        a
    }

    fn graph_target(&self) -> String {
        format!("/graphs/{}", self.graph.id)
    }

    fn graph_diag(&self, d: Diagnostic) -> Diagnostic {
        d.with_target(self.graph_target())
    }

    fn node_diag(&self, node: NodeId, d: Diagnostic) -> Diagnostic {
        d.with_target(format!("/graphs/{}/nodes/{node}", self.graph.id))
    }

    fn edge_diag(&self, edge: lux_core::id::EdgeId, d: Diagnostic) -> Diagnostic {
        d.with_target(format!("/graphs/{}/edges/{edge}", self.graph.id))
    }

    /// Phase 1: node types and params.
    fn resolve(&mut self) {
        for (key, inst) in &self.graph.nodes {
            let id = *key;
            if inst.id != id {
                let d = self.node_diag(
                    id,
                    Diagnostic::warning(
                        "E0105",
                        format!(
                            "node id {} does not match its key; the key is used",
                            inst.id
                        ),
                    ),
                );
                self.diags.push(d);
            }
            let ty = self.registry.get(&inst.ty).cloned();
            let mut vals = Vec::new();
            if let Some(t) = &ty {
                let desc = t.descriptor();
                for k in inst.params.keys() {
                    if desc.param(&k.0).is_none() {
                        let d = self.node_diag(
                            id,
                            Diagnostic::warning(
                                "W0101",
                                format!("unknown param {:?} of {} is ignored", k.0, desc.ty),
                            ),
                        );
                        self.diags.push(d);
                    }
                }
                for p in desc.params.iter() {
                    let stored = inst.params.get(&ParamKey(p.key.into()));
                    let v = match stored {
                        None => p.kind.default_value(),
                        Some(v) => match p.kind.decode(&v.0) {
                            Ok(v) => v,
                            Err(msg) => {
                                let d = self.node_diag(
                                    id,
                                    Diagnostic::warning(
                                        "W0102",
                                        format!("param {:?}: {msg}; default used", p.key),
                                    ),
                                );
                                self.diags.push(d);
                                p.kind.default_value()
                            }
                        },
                    };
                    vals.push(v);
                }
                if inst.bypass {
                    let d = self.node_diag(
                        id,
                        Diagnostic::warning("W0103", "node bypass is not supported in M0; ignored"),
                    );
                    self.diags.push(d);
                }
            } else {
                let d = self.node_diag(
                    id,
                    Diagnostic::error(
                        "E0101",
                        format!("unknown node type {:?}; the node outputs black", inst.ty.0),
                    ),
                );
                self.diags.push(d);
            }
            let (n_in, n_p, outs) = ty.as_ref().map_or((0, 0, Vec::new()), |t| {
                let d = t.descriptor();
                (
                    d.inputs.len(),
                    d.params.len(),
                    d.outputs
                        .iter()
                        .map(|p| match p.ty {
                            PortTypeSpec::Exact(t) => t,
                            PortTypeSpec::Var { class, .. } => class_default(class),
                            PortTypeSpec::Lifted { elem_class, .. } => class_default(elem_class),
                        })
                        .collect(),
                )
            });
            self.nodes.push(FNode {
                id,
                inst,
                ty,
                vals,
                disabled: false,
                inputs: vec![None; n_in],
                params: vec![None; n_p],
                in_types: vec![None; n_in],
                in_expect: Vec::new(),
                in_conv: vec![Conv::Direct; n_in],
                param_conv: vec![Conv::Direct; n_p],
                out_types: outs,
                level: 0,
                live: false,
            });
        }
    }

    /// Phase 2: edge references, ports, invariant I1.
    fn validate_edges(&mut self) {
        let index: HashMap<NodeId, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        for (key, e) in &self.graph.edges {
            if e.id != *key {
                let d = self.edge_diag(
                    *key,
                    Diagnostic::warning("E0105", "edge id does not match its key; the key is used"),
                );
                self.diags.push(d);
            }
            let (Some(&s), Some(&t)) = (index.get(&e.from.node), index.get(&e.to.node)) else {
                let d = self.edge_diag(
                    *key,
                    Diagnostic::error("E0104", "edge references a node that does not exist"),
                );
                self.diags.push(d);
                continue;
            };
            // Edges touching a missing node type are covered by its E0101.
            let (Some(sd), Some(td)) = (self.nodes[s].desc(), self.nodes[t].desc()) else {
                continue;
            };
            let PortKey::Out(out_key) = &e.from.port else {
                let d = self.edge_diag(
                    *key,
                    Diagnostic::error("E0104", "edge source must be an output port"),
                );
                self.diags.push(d);
                continue;
            };
            let Some(port) = sd.output(out_key) else {
                let d = self.edge_diag(
                    *key,
                    Diagnostic::error(
                        "E0104",
                        format!("{} has no output {:?}", sd.ty, out_key.as_str()),
                    ),
                );
                self.diags.push(d);
                continue;
            };
            let dst = match &e.to.port {
                PortKey::In(k) => td
                    .input(k)
                    .map(|i| (false, i))
                    .ok_or_else(|| format!("{} has no input {:?}", td.ty, k.as_str())),
                PortKey::Param(k) => match td.param(&k.0) {
                    Some(i) => {
                        let p = &td.params[i];
                        if p.modulatable && p.kind.port_type().is_some() {
                            Ok((true, i))
                        } else {
                            Err(format!("param {:?} of {} cannot be wired", p.key, td.ty))
                        }
                    }
                    None => Err(format!("{} has no param {:?}", td.ty, k.0.as_str())),
                },
                PortKey::Out(_) => Err("edge destination must be an input or param port".into()),
            };
            let (is_param, slot) = match dst {
                Ok(d) => d,
                Err(msg) => {
                    let d = self.edge_diag(*key, Diagnostic::error("E0104", msg));
                    self.diags.push(d);
                    continue;
                }
            };
            let target = if is_param {
                &mut self.nodes[t].params[slot]
            } else {
                &mut self.nodes[t].inputs[slot]
            };
            // Invariant I1 (one edge per input): the smallest edge id wins, so the result
            // never depends on the document's edge order.
            let ignored = match *target {
                Some(prev) if prev.id < *key => *key,
                Some(prev) => {
                    *target = Some(InEdge {
                        src: s,
                        port,
                        id: *key,
                    });
                    prev.id
                }
                None => {
                    *target = Some(InEdge {
                        src: s,
                        port,
                        id: *key,
                    });
                    continue;
                }
            };
            let d = self.edge_diag(
                ignored,
                Diagnostic::error(
                    "E0104",
                    "port already has an incoming edge (one edge per input); edge ignored",
                ),
            );
            self.diags.push(d);
        }
    }

    fn preds(&self, n: usize) -> impl Iterator<Item = usize> + '_ {
        self.nodes[n]
            .inputs
            .iter()
            .chain(self.nodes[n].params.iter())
            .flatten()
            .map(|e| e.src)
    }

    /// Phase 7 (cycles, done before inference so inference can run in topological order):
    /// Tarjan SCC; every cycle is reported (E0401) and its internal edges are dropped.
    fn break_cycles(&mut self) {
        let n = self.nodes.len();
        let sccs = tarjan(n, |v| self.preds(v).collect::<SmallVec<[usize; 8]>>());
        for scc in sccs {
            let self_loop = scc.len() == 1 && self.preds(scc[0]).any(|p| p == scc[0]);
            if scc.len() < 2 && !self_loop {
                continue;
            }
            let mut members = vec![false; n];
            for &v in &scc {
                members[v] = true;
            }
            // One concrete cycle path for the UI (DFS within the SCC).
            let path = cycle_path(&scc, &members, |v| {
                self.preds(v).collect::<SmallVec<[usize; 8]>>()
            });
            let path_ids: Vec<String> =
                path.iter().map(|&v| self.nodes[v].id.to_string()).collect();
            let mut d = Diagnostic::error(
                "E0401",
                format!(
                    "cycle without Feedback node: {}; the nodes on it output black",
                    path_ids.join(" → ")
                ),
            );
            for &v in &path {
                d = d.with_related(format!(
                    "/graphs/{}/nodes/{}",
                    self.graph.id, self.nodes[v].id
                ));
            }
            let first = self.nodes[scc[0]].id;
            self.diags.push(self.node_diag(first, d));
            for &v in &scc {
                self.nodes[v].disabled = true;
                let node = &mut self.nodes[v];
                for e in node.inputs.iter_mut().chain(node.params.iter_mut()) {
                    if e.is_some_and(|e| members[e.src]) {
                        *e = None;
                    }
                }
            }
        }
    }

    /// Deterministic topological order: by `(level, NodeId)` (02 §6.12).
    fn schedule_order(&mut self) {
        let n = self.nodes.len();
        // Kahn over the (now acyclic) graph to compute levels = longest path from sources.
        let mut indeg = vec![0usize; n];
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (v, deg) in indeg.iter_mut().enumerate() {
            for p in self.preds(v).collect::<SmallVec<[usize; 8]>>() {
                *deg += 1;
                succ[p].push(v);
            }
        }
        let mut queue: Vec<usize> = (0..n).filter(|&v| indeg[v] == 0).collect();
        let mut head = 0;
        while head < queue.len() {
            let v = queue[head];
            head += 1;
            let lv = self.nodes[v].level;
            for &s in &succ[v] {
                self.nodes[s].level = self.nodes[s].level.max(lv + 1);
                indeg[s] -= 1;
                if indeg[s] == 0 {
                    queue.push(s);
                }
            }
        }
        // Defensive: anything left (cannot happen after break_cycles) is disabled.
        if queue.len() < n {
            let mut seen = vec![false; n];
            for &v in &queue {
                seen[v] = true;
            }
            for (v, s) in seen.iter().enumerate() {
                if !s {
                    self.nodes[v].disabled = true;
                }
            }
        }
        queue.sort_by_key(|&v| (self.nodes[v].level, self.nodes[v].id));
        self.order = queue;
    }

    fn interface_type(&self, outputs: bool, key: &str) -> Option<PortType> {
        let ports = if outputs {
            &self.graph.interface.outputs
        } else {
            &self.graph.interface.inputs
        };
        match ports.iter().find(|p| p.key == key) {
            Some(p) => Some(match p.ty {
                PortTypeSpec::Exact(t) => t,
                PortTypeSpec::Var { class, .. } => class_default(class),
                PortTypeSpec::Lifted { elem_class, .. } => class_default(elem_class),
            }),
            None if outputs && key == "out" && ports.is_empty() => Some(PortType::Frame),
            // Effect graphs default to `in: Frame → out: Frame` (02 §4.1).
            None if !outputs
                && key == "in"
                && ports.is_empty()
                && self.graph.kind == GraphKind::Effect =>
            {
                Some(PortType::Frame)
            }
            None => None,
        }
    }

    fn key_param(node: &FNode<'_>) -> String {
        node.desc()
            .and_then(|d| d.param("key"))
            .and_then(|i| match node.vals.get(i) {
                Some(ParamVal::Text(t)) => Some(t.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "out".to_owned())
    }

    /// Phases 3–5: type inference ([`crate::infer::node_types`]), conversion selection
    /// (converter nodes were inserted by `crate::autoconv`; the rest are register bindings),
    /// rate check (E0301), required inputs (E0103).
    fn infer(&mut self) {
        for oi in 0..self.order.len() {
            let v = self.order[oi];
            let Some(ty) = self.nodes[v].ty.clone() else {
                continue;
            };
            let desc = ty.descriptor();
            let node_id = self.nodes[v].id;
            let is_out = desc.ty == GRAPH_OUTPUT;
            let is_in = desc.ty == GRAPH_INPUT;
            let mut iface_type = None;
            if is_out || is_in {
                let key = Self::key_param(&self.nodes[v]);
                iface_type = self.interface_type(is_out, &key);
                if iface_type.is_none() {
                    let d = self.node_diag(
                        node_id,
                        Diagnostic::error(
                            "E0104",
                            format!(
                                "graph interface has no {} {key:?}",
                                if is_out { "output" } else { "input" }
                            ),
                        ),
                    );
                    self.diags.push(d);
                    self.nodes[v].disabled = true;
                }
            }
            // Source types of connected inputs.
            let src_types: Vec<Option<PortType>> = self.nodes[v]
                .inputs
                .iter()
                .map(|e| e.and_then(|e| self.nodes[e.src].out_types.get(e.port).copied()))
                .collect();
            // Full inference (02 §6.3): the one typing of this node.
            let iface = match iface_type {
                Some(t) if is_in => crate::infer::Interface::Input(t),
                Some(t) if is_out => crate::infer::Interface::Output(t),
                _ => crate::infer::Interface::None,
            };
            let typed =
                crate::infer::node_types(desc, |i| src_types.get(i).copied().flatten(), iface);
            self.nodes[v].in_expect.clone_from(&typed.inputs);
            // Input conversions.
            for (i, p) in desc.inputs.iter().enumerate() {
                let expect = typed.inputs[i];
                let Some(src) = src_types.get(i).copied().flatten() else {
                    self.nodes[v].inputs[i] = None;
                    if p.required && !self.nodes[v].disabled {
                        // Name the node too: the gutter lists diagnostics of the whole graph.
                        let name = self
                            .graph
                            .nodes
                            .get(&node_id)
                            .and_then(|n| n.label.as_deref())
                            .filter(|l| !l.trim().is_empty())
                            .unwrap_or(desc.label);
                        let d = self.node_diag(
                            node_id,
                            Diagnostic::error(
                                "E0103",
                                format!(
                                    "required input {:?} of {name:?} ({}) is not connected; node outputs black",
                                    p.key, desc.ty
                                ),
                            ),
                        );
                        self.diags.push(d);
                        self.nodes[v].disabled = true;
                    }
                    continue;
                };
                match self.classify(src, expect) {
                    Ok(c) => {
                        self.nodes[v].in_types[i] = Some(expect);
                        self.nodes[v].in_conv[i] = c;
                    }
                    Err(d) => {
                        let d = self.node_diag(node_id, d);
                        self.diags.push(d);
                        self.nodes[v].inputs[i] = None;
                        if p.required {
                            self.nodes[v].disabled = true;
                        }
                    }
                }
            }
            // Param edges (control rate only in M0: no pixel-varying params).
            for (i, p) in desc.params.iter().enumerate() {
                let Some(e) = self.nodes[v].params[i] else {
                    continue;
                };
                let src = self.nodes[e.src].out_types.get(e.port).copied();
                let Some(expect) = p.kind.port_type() else {
                    self.nodes[v].params[i] = None;
                    continue;
                };
                let res = match src {
                    Some(s) if rate_of(s) == Rate::Render => Err(Diagnostic::error(
                        "E0301",
                        format!(
                            "per-pixel value {s} cannot drive param {:?} (Render → Control needs a reduction node)",
                            p.key
                        ),
                    )),
                    Some(s) => self.classify(s, expect),
                    None => Err(Diagnostic::error("E0104", "param source has no type")),
                };
                match res {
                    Ok(c) => self.nodes[v].param_conv[i] = c,
                    Err(d) => {
                        let d = self.node_diag(node_id, d);
                        self.diags.push(d);
                        self.nodes[v].params[i] = None;
                    }
                }
            }
            self.nodes[v].out_types = typed.outputs;
        }
    }

    /// Conversion of a connected value of type `src` into a port expecting `dst`.
    fn classify(&self, src: PortType, dst: PortType) -> Result<Conv, Diagnostic> {
        if rate_of(src) == Rate::Render && rate_of(dst) == Rate::Control {
            return Err(Diagnostic::error(
                "E0301",
                format!(
                    "per-pixel value {src} cannot feed control-rate input {dst} without a reduction node"
                ),
            ));
        }
        // Driven by the full conversion matrix (02 §3.6): converters that need a node were
        // inserted by `crate::autoconv` before analysis; the rest are binding details.
        use crate::convert::{AutoConverter as A, plan_conversion};
        let plan =
            plan_conversion(src, dst).map_err(|e| Diagnostic::error(e.code(), e.to_string()))?;
        let broadcast_gray = src == PortType::Scalar
            && matches!(
                dst,
                PortType::Color
                    | PortType::Vec2
                    | PortType::Vec3
                    | PortType::Vec4
                    | PortType::Field(Elem::Color | Elem::Vec2 | Elem::Vec3)
                    | PortType::PixelSignal(Elem::Color | Elem::Vec2 | Elem::Vec3)
            );
        match plan.chain.as_slice() {
            [] | [A::Gray | A::VecToColor] if is_control(src) => Ok(if broadcast_gray {
                Conv::Gray
            } else if is_pointwise(dst) {
                Conv::ControlToPixels
            } else {
                Conv::Direct
            }),
            [] => Ok(Conv::Direct),
            [A::Rasterize] => Ok(Conv::Rasterize),
            chain => Err(Diagnostic::error(
                "E0201",
                format!("{src} cannot connect to {dst} without converters {chain:?}"),
            )),
        }
    }

    /// The inference result in its published form ([`crate::infer::ResolvedTypes`]): every
    /// input and output port of every typed node (in schedule order), the converter chain of
    /// every edge (in document order) and the typing diagnostics.
    fn resolved_types(&self) -> crate::infer::ResolvedTypes {
        use crate::infer::{ResolvedPort, edge_plan};
        let mut ports = Vec::new();
        for &v in &self.order {
            let n = &self.nodes[v];
            let Some(desc) = n.desc() else { continue };
            for (p, t) in desc.inputs.iter().zip(&n.in_expect) {
                ports.push(ResolvedPort {
                    node: n.id,
                    port: PortKey::In(p.key.into()),
                    ty: *t,
                });
            }
            for (p, t) in desc.outputs.iter().zip(&n.out_types) {
                ports.push(ResolvedPort {
                    node: n.id,
                    port: PortKey::Out(p.key.into()),
                    ty: *t,
                });
            }
        }
        let index: HashMap<NodeId, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        let edges = self
            .graph
            .edges
            .iter()
            .map(|(id, e)| {
                let accepted = index.get(&e.to.node).and_then(|&t| {
                    let n = &self.nodes[t];
                    let PortKey::In(k) = &e.to.port else {
                        return None;
                    };
                    let i = n.desc()?.input(k)?;
                    let edge = n.inputs.get(i).copied().flatten()?;
                    (edge.id == *id).then(|| {
                        let src = self.nodes[edge.src].out_types.get(edge.port).copied()?;
                        Some(edge_plan(src, *n.in_expect.get(i)?))
                    })?
                });
                accepted.unwrap_or_else(crate::convert::ConversionPlan::same)
            })
            .collect();
        crate::infer::ResolvedTypes {
            ports: ports.into_boxed_slice(),
            edges,
            diagnostics: self.diags.clone(),
        }
    }

    /// Typed nodes that DCE dropped from the schedule.
    fn dead_count(&self) -> u32 {
        let n = self
            .nodes
            .iter()
            .filter(|n| n.ty.is_some() && !n.live)
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    fn find_output(&mut self) {
        let mut found: Option<usize> = None;
        for &v in &self.order.clone() {
            let Some(d) = self.nodes[v].desc() else {
                continue;
            };
            if d.ty != GRAPH_OUTPUT {
                continue;
            }
            let key = Self::key_param(&self.nodes[v]);
            if key != "out" {
                let d = self.node_diag(
                    self.nodes[v].id,
                    Diagnostic::warning(
                        "W0104",
                        format!("graph output {key:?} is ignored in M0 (only \"out\" is rendered)"),
                    ),
                );
                self.diags.push(d);
                continue;
            }
            if found.is_some() {
                let d = self.node_diag(
                    self.nodes[v].id,
                    Diagnostic::error(
                        "E0104",
                        "duplicate graph output \"out\"; this one is ignored",
                    ),
                );
                self.diags.push(d);
                continue;
            }
            found = Some(v);
        }
        if found.is_none() {
            let d = self.graph_diag(Diagnostic::warning(
                "W0105",
                "graph has no \"out\" graph output node; it renders black",
            ));
            self.diags.push(d);
        }
        self.output = found;
    }

    /// Phase 8: keep nodes reachable (backwards) from the output.
    /// Feedback writes whose read half is live are roots too (fixpoint).
    fn dce(&mut self) {
        let Some(root) = self.output else { return };
        self.keep_live(vec![root]);
    }

    /// `node_tap` roots (01-10, 07 §8.6): a tapped node is previewable even when it does not
    /// reach the graph output (a node just added from the palette, a graph without an output
    /// node yet), so it and its inputs are kept like the output's. The output's own reachable
    /// set — and so the rendered result — is unchanged.
    fn keep_tapped(&mut self, taps: &[(NodeId, smol_str::SmolStr)]) {
        let roots: Vec<usize> = taps
            .iter()
            .filter_map(|(node, _)| self.nodes.iter().position(|n| n.id == *node))
            .filter(|&v| !self.nodes[v].live && self.nodes[v].ty.is_some())
            .collect();
        if !roots.is_empty() {
            self.keep_live(roots);
        }
    }

    /// Marks `stack` and everything it reads (backwards) live, to a fixpoint over feedback pairs.
    fn keep_live(&mut self, mut stack: Vec<usize>) {
        loop {
            while let Some(v) = stack.pop() {
                if self.nodes[v].live {
                    continue;
                }
                self.nodes[v].live = true;
                let preds: SmallVec<[usize; 8]> = self.preds(v).collect();
                stack.extend(preds);
            }
            let live_reads: Vec<NodeId> = self
                .nodes
                .iter()
                .filter(|n| n.live && n.inst.ty.0 == crate::feedback::FEEDBACK_READ)
                .filter_map(|n| crate::feedback::feedback_of(n.inst))
                .collect();
            stack.extend(self.nodes.iter().enumerate().filter_map(|(i, n)| {
                (!n.live
                    && n.inst.ty.0 == crate::feedback::FEEDBACK_WRITE
                    && crate::feedback::feedback_of(n.inst)
                        .is_some_and(|f| live_reads.contains(&f)))
                .then_some(i)
            }));
            if stack.is_empty() {
                break;
            }
        }
    }
}

/// Iterative Tarjan SCC over `n` vertices with `edges(v)` = predecessors (direction does not
/// matter for SCCs).
fn tarjan<F>(n: usize, edges: F) -> Vec<Vec<usize>>
where
    F: Fn(usize) -> SmallVec<[usize; 8]>,
{
    const UNSEEN: usize = usize::MAX;
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut out = Vec::new();
    let mut next = 0usize;
    for root in 0..n {
        if index[root] != UNSEEN {
            continue;
        }
        // (vertex, successor list, position)
        let mut call: Vec<(usize, SmallVec<[usize; 8]>, usize)> = vec![(root, edges(root), 0)];
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        while let Some(top) = call.last_mut() {
            let v = top.0;
            if top.2 < top.1.len() {
                let w = top.1[top.2];
                top.2 += 1;
                if index[w] == UNSEEN {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    call.push((w, edges(w), 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if let Some(parent) = call.last() {
                    let p = parent.0;
                    low[p] = low[p].min(low[v]);
                }
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        on_stack[w] = false;
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    out.push(comp);
                }
            }
        }
    }
    out
}

/// A concrete cycle inside a strongly connected component (in data-flow order).
fn cycle_path<F>(scc: &[usize], members: &[bool], preds: F) -> Vec<usize>
where
    F: Fn(usize) -> SmallVec<[usize; 8]>,
{
    let Some(&start) = scc.first() else {
        return Vec::new();
    };
    // Walk predecessors inside the SCC until a vertex repeats.
    let mut seen_at: HashMap<usize, usize> = HashMap::new();
    let mut path = vec![start];
    seen_at.insert(start, 0);
    let mut v = start;
    loop {
        let Some(p) = preds(v)
            .into_iter()
            .find(|&p| members.get(p).copied().unwrap_or(false))
        else {
            return path;
        };
        if let Some(&at) = seen_at.get(&p) {
            let mut cyc: Vec<usize> = path[at..].to_vec();
            cyc.reverse(); // predecessors walked backwards → data-flow order
            if let Some(&first) = cyc.first() {
                cyc.push(first);
            }
            return cyc;
        }
        seen_at.insert(p, path.len());
        path.push(p);
        v = p;
        if path.len() > scc.len() + 1 {
            return path;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Build: params, node impls, kernels, schedule, register allocation, state.
// ---------------------------------------------------------------------------------------------

/// A compile-time value produced by a node output.
#[derive(Copy, Clone, Debug)]
enum Value {
    /// Virtual frame value.
    Frame(u32),
    /// Control register (Scalar or Color).
    Control(u16),
    /// Compile-time selection (index into `Builder::selections`).
    Selection(u32),
    /// Texture register.
    Texture(u16),
}

/// A step over virtual frame values (rewritten to registers after allocation).
#[derive(Clone, Debug)]
enum VStep {
    Control {
        node: u16,
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        outputs: SmallVec<[u16; 4]>,
    },
    Kernel {
        node: u16,
        kernel: u16,
        inputs: SmallVec<[Option<VRef>; 4]>,
        output: u32,
    },
    Cpu {
        node: u16,
        inputs: SmallVec<[Option<VRef>; 4]>,
        frame_out: Option<u32>,
        controls_out: SmallVec<[u16; 2]>,
        gpu: Option<Arc<crate::node::GpuLowering>>,
    },
    Builtin {
        node: u16,
        op: BuiltinOp,
        inputs: SmallVec<[Option<u32>; 2]>,
        output: u32,
    },
    Rasterize {
        src: u32,
        dst: u32,
    },
    Fill {
        src: ValueRef,
        dst: u32,
    },
    Clear {
        frame: u32,
    },
    FbRead {
        state: u32,
        dst: u32,
    },
    /// Effect-graph input `index` (`Step::InputFrame`).
    Input {
        index: u16,
        frame: u32,
    },
    FbWrite {
        state: u32,
        src: Option<u32>,
    },
    Fused {
        kernel: u16,
        members: SmallVec<[u16; 8]>,
        prepare: SmallVec<[u16; 8]>,
        inputs: SmallVec<[Option<VRef>; 4]>,
        output: u32,
        state_node: Option<u16>,
    },
    /// Image-flavour shader pass (`Step::ShaderImage`).
    ShaderImage {
        node: u16,
        shader: u16,
        inputs: SmallVec<[Option<u16>; 2]>,
        texture: u16,
        params: (u32, u32),
    },
    /// Texels-domain kernel writing texture register `texture` (`Step::TexelKernel`).
    Texel {
        kernel: u16,
        members: SmallVec<[u16; 8]>,
        prepare: SmallVec<[u16; 8]>,
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        texture: u16,
    },
}

/// Single-node binding of an input reference at kernel port `port`.
fn binding_of(r: Option<VRef>, port: u16) -> InputBinding {
    match r {
        None => InputBinding::None,
        Some(VRef::Frame(_)) => InputBinding::Frame(port),
        Some(VRef::Ctl(ValueRef::ControlGray(_))) => InputBinding::ControlGray(port),
        Some(VRef::Ctl(ValueRef::Texture(_))) => InputBinding::Texture(port),
        Some(VRef::Ctl(_)) => InputBinding::Control(port),
    }
}

/// What the fusion pass needs to re-lower a kernel node inside a fused kernel.
#[derive(Clone, Debug)]
struct KernelRecipe {
    inputs: SmallVec<[Option<VRef>; 4]>,
    params: (u32, u32),
    derived: (u32, u32),
    refs: ParamRefs,
    cost: u32,
    neighbour: u32,
    stateful: bool,
}

/// Input reference over virtual frame values.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum VRef {
    Frame(u32),
    Ctl(ValueRef),
}

struct Builder<'a> {
    graph_id: lux_core::id::GraphId,
    owner: GraphOwner,
    prefix: &'a ParamPath,
    pixels: u32,
    cx: &'a CompileCx<'a>,
    seed: u64,
    values: HashMap<(usize, usize), Value>,
    selections: Vec<PixelSet>,
    /// Selection values evaluated at compile rate (fold report).
    folded_selections: u32,
    raster_cache: HashMap<u32, u32>,
    fill_cache: HashMap<ValueRef, u32>,
    n_frames: u32,
    n_controls: usize,
    control_steps: Vec<VStep>,
    render_steps: Vec<VStep>,
    nodes: Vec<NodeSpec>,
    impls: Vec<NodeImpl>,
    kernels: Vec<VmProgram>,
    recipes: HashMap<u16, KernelRecipe>,
    fusion: FusionMode,
    feedback: HashMap<NodeId, u32>,
    feedback_writes: Vec<VStep>,
    taps: Vec<(NodeId, smol_str::SmolStr, VRef)>,
    live: Vec<LiveParam>,
    impl_recipes: Vec<Option<ImplRecipe>>,
    pending_recipe: Option<ImplRecipe>,
    param_slots: Vec<ParamSlotInfo>,
    slot_ids: Vec<Option<SlotId>>,
    defaults: Vec<f32>,
    derived_len: u32,
    state: Vec<StateDecl>,
    output: Option<u32>,
    /// Interface keys of the Effect-graph frame inputs, by `Step::InputFrame` index.
    inputs: Vec<smol_str::SmolStr>,
    /// Texture registers and their texel-domain tables (`Step::TexelKernel`).
    textures: Vec<crate::program::TextureDesc>,
    texel_tables: Vec<Arc<lux_stage::PixelTable>>,
    /// Image-flavour shader nodes (`Step::ShaderImage`).
    shaders: Vec<crate::shader::ImageShaderNode>,
    diags: Vec<Diagnostic>,
}

impl<'a> Builder<'a> {
    fn new(
        a: &Analysis<'_, '_>,
        owner: GraphOwner,
        prefix: &'a ParamPath,
        pixels: u32,
        cx: &'a CompileCx<'a>,
    ) -> Self {
        Self {
            graph_id: a.graph.id,
            owner,
            prefix,
            pixels,
            cx,
            seed: a.graph.settings.seed,
            values: HashMap::new(),
            selections: Vec::new(),
            folded_selections: 0,
            raster_cache: HashMap::new(),
            fill_cache: HashMap::new(),
            n_frames: 0,
            n_controls: 0,
            control_steps: Vec::new(),
            render_steps: Vec::new(),
            nodes: Vec::new(),
            impls: Vec::new(),
            kernels: Vec::new(),
            recipes: HashMap::new(),
            fusion: cx.fusion,
            feedback: HashMap::new(),
            feedback_writes: Vec::new(),
            taps: Vec::new(),
            live: Vec::new(),
            impl_recipes: Vec::new(),
            pending_recipe: None,
            param_slots: Vec::new(),
            slot_ids: Vec::new(),
            defaults: Vec::new(),
            derived_len: 0,
            state: Vec::new(),
            output: None,
            inputs: Vec::new(),
            textures: Vec::new(),
            texel_tables: Vec::new(),
            shaders: Vec::new(),
            diags: Vec::new(),
        }
    }

    fn node_diag(&self, node: NodeId, d: Diagnostic) -> Diagnostic {
        d.with_target(format!("/graphs/{}/nodes/{node}", self.graph_id))
    }

    /// Program-local state index of feedback node `of`'s buffer (declared once per pair).
    fn feedback_state(&mut self, of: NodeId) -> Option<u32> {
        if let Some(&i) = self.feedback.get(&of) {
            return Some(i);
        }
        let len =
            u32::try_from(u64::from(self.pixels) * u64::from(crate::feedback::FEEDBACK_PLANES))
                .ok()?;
        let i = self.state.len() as u32;
        self.state.push(StateDecl {
            node: of,
            slot: crate::feedback::SLOT_FEEDBACK,
            signature: crate::feedback::feedback_signature(self.pixels),
            init: StateInit::PixelBuf { len },
        });
        self.feedback.insert(of, i);
        Some(i)
    }

    /// `Step::InputFrame` index of the Effect-graph interface input `key` (allocated on
    /// first use; at most `u16::MAX` inputs).
    fn effect_input(&mut self, key: &str) -> Option<u16> {
        let i = match self.inputs.iter().position(|k| k == key) {
            Some(i) => i,
            None => {
                self.inputs.push(key.into());
                self.inputs.len() - 1
            }
        };
        u16::try_from(i).ok()
    }

    fn new_frame(&mut self) -> Option<u32> {
        if (self.n_frames as usize) >= MAX_REGS {
            return None;
        }
        self.n_frames += 1;
        Some(self.n_frames - 1)
    }

    fn new_control(&mut self) -> Option<u16> {
        if self.n_controls >= MAX_REGS {
            return None;
        }
        self.n_controls += 1;
        u16::try_from(self.n_controls - 1).ok()
    }

    fn build(&mut self, a: &mut Analysis<'_, '_>, params: &mut ParamTableBuilder) {
        let order = a.order.clone();
        for v in order {
            if !a.nodes[v].live {
                continue;
            }
            self.build_node(a, v, params);
        }
        // Program output.
        if let Some(o) = a.output
            && let Some(e) = a.nodes[o].inputs.first().copied().flatten()
            && !a.nodes[o].disabled
        {
            let conv = a.nodes[o].in_conv.first().copied().unwrap_or(Conv::Direct);
            self.output = self.frame_input(e, conv, true);
        }
        self.diags.append(&mut std::mem::take(&mut a.diags));
    }

    /// Resolves a pointwise input edge to a virtual frame value (inserting Rasterize / Fill
    /// steps as needed). `materialize` forces a frame for control sources (non-kernel
    /// consumers).
    fn frame_input(&mut self, e: InEdge, conv: Conv, materialize: bool) -> Option<u32> {
        match self.values.get(&(e.src, e.port)).copied()? {
            Value::Frame(f) => {
                if conv == Conv::Rasterize {
                    if let Some(&r) = self.raster_cache.get(&f) {
                        return Some(r);
                    }
                    let dst = self.new_frame()?;
                    self.render_steps.push(VStep::Rasterize { src: f, dst });
                    self.raster_cache.insert(f, dst);
                    Some(dst)
                } else {
                    Some(f)
                }
            }
            Value::Control(c) if materialize => {
                let src = if conv == Conv::Gray {
                    ValueRef::ControlGray(c)
                } else {
                    ValueRef::Control(c)
                };
                if let Some(&f) = self.fill_cache.get(&src) {
                    return Some(f);
                }
                let dst = self.new_frame()?;
                self.render_steps.push(VStep::Fill { src, dst });
                self.fill_cache.insert(src, dst);
                Some(dst)
            }
            Value::Control(_) | Value::Selection(_) | Value::Texture(_) => None,
        }
    }

    fn control_ref(&self, e: InEdge, conv: Conv) -> Option<ValueRef> {
        match self.values.get(&(e.src, e.port)).copied()? {
            Value::Control(c) => Some(if conv == Conv::Gray {
                ValueRef::ControlGray(c)
            } else {
                ValueRef::Control(c)
            }),
            _ => None,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn build_node(&mut self, a: &mut Analysis<'_, '_>, v: usize, params: &mut ParamTableBuilder) {
        let Some(ty) = a.nodes[v].ty.clone() else {
            return; // missing type: outputs stay unconnected (black / zero)
        };
        let desc = ty.descriptor();
        let node_id = a.nodes[v].id;
        let Ok(slot) = u16::try_from(self.nodes.len()) else {
            return;
        };
        let node_seed = mix_seed(self.seed, node_id);
        let out_types = a.nodes[v].out_types.clone();

        // Outputs first get values so a disabled node still feeds black/zero downstream.
        let mut disabled = a.nodes[v].disabled;
        let wired: Vec<bool> = a.nodes[v].params.iter().map(Option::is_some).collect();
        let refs = ParamRefs::new(&desc.params, a.nodes[v].vals.clone(), &wired);

        // Selection inputs (compile-time).
        let mut sel_inputs: SmallVec<[Option<usize>; 4]> = SmallVec::new();
        for e in &a.nodes[v].inputs {
            sel_inputs.push(e.and_then(|e| match self.values.get(&(e.src, e.port)) {
                Some(Value::Selection(i)) => Some(*i as usize),
                _ => None,
            }));
        }

        // Params: block layout + live slots.
        let p_start = self.param_slots.len() as u32;
        let block_start = self.defaults.len() as u32;
        if !disabled {
            for (i, (pd, r)) in desc.params.iter().zip(refs.entries()).enumerate() {
                if r.len == 0 {
                    continue;
                }
                let doc = match &r.value {
                    ParamVal::Num(n) => *n,
                    ParamVal::Text(_) => [0.0; 4],
                };
                let mut sid = None;
                if r.live
                    && let Some(meta) = pd.kind.slot_meta()
                {
                    let path = self
                        .prefix
                        .join("nodes")
                        .and_then(|p| p.join(&node_id.to_string()))
                        .and_then(|p| p.join("params"))
                        .and_then(|p| p.join(pd.key));
                    match path {
                        Ok(path) => match params.insert(path.clone(), meta, doc) {
                            Ok(id) => {
                                sid = Some(id);
                                self.live.push(LiveParam {
                                    index: self.slot_ids.len() as u32,
                                    node: node_id,
                                    key: pd.key.into(),
                                    path,
                                    meta,
                                    kind: pd.kind.clone(),
                                });
                            }
                            Err(msg) => {
                                let d = self.node_diag(
                                    node_id,
                                    Diagnostic::warning(
                                        "W0106",
                                        format!("param {:?} is not live: {msg}", pd.key),
                                    ),
                                );
                                self.diags.push(d);
                            }
                        },
                        Err(e) => {
                            let d = self.node_diag(
                                node_id,
                                Diagnostic::warning("W0106", format!("param {:?}: {e}", pd.key)),
                            );
                            self.diags.push(d);
                        }
                    }
                }
                let wired_from = a.nodes[v].params[i].and_then(|e| {
                    let conv = a.nodes[v].param_conv[i];
                    self.control_ref(e, conv)
                });
                self.param_slots.push(ParamSlotInfo {
                    node: slot,
                    key: pd.key.into(),
                    kind: pd.kind.clone(),
                    offset: block_start + r.offset,
                    len: r.len,
                    wired_from,
                });
                self.slot_ids.push(sid);
            }
            for r in refs.entries() {
                if let ParamVal::Num(n) = &r.value {
                    self.defaults.extend(n.iter().take(r.len as usize).copied());
                }
            }
        }
        let p_end = self.param_slots.len() as u32;
        let block_end = self.defaults.len() as u32;

        // Build the implementation.
        let built = if disabled {
            None
        } else {
            let in_types: Vec<Option<PortType>> = a.nodes[v].in_types.clone();
            let sels: SmallVec<[Option<&PixelSet>; 4]> = sel_inputs
                .iter()
                .map(|s| s.and_then(|i| self.selections.get(i)))
                .collect();
            let req = BuildRequest {
                instance: a.nodes[v].inst,
                inputs: &in_types,
                outputs: &out_types,
                params: &refs,
                selections: &sels,
                stage: self.cx.stage,
                doc_stage: self.cx.doc_stage,
                seed: node_seed,
            };
            let recipe = ImplRecipe {
                ty: ty.clone(),
                instance: a.nodes[v].inst.clone(),
                inputs: in_types.clone(),
                outputs: out_types.clone(),
                params: refs.clone(),
                selections: sels.iter().map(|s| s.cloned()).collect(),
                seed: node_seed,
            };
            self.pending_recipe = Some(recipe);
            let built = if ty.backends().contains(self.cx.backend) {
                ty.build(&req)
            } else {
                Err(backend_gate(desc.ty, self.cx.backend))
            };
            match built {
                Ok(b) => Some(b),
                Err(d) => {
                    let d = self.node_diag(node_id, d);
                    self.diags.push(d);
                    disabled = true;
                    None
                }
            }
        };

        let mut spec = NodeSpec {
            id: node_id,
            ty: lux_model::doc::graph::NodeTypeRef(desc.ty.into()),
            kind: NodeKind::Structural,
            on_error: a.nodes[v].inst.on_error.unwrap_or(desc.default_on_error),
            params: (p_start, p_end),
            block: (block_start, block_end),
            derived: (self.derived_len, self.derived_len),
            custom_state: None,
            pixel_state: None,
            pixel_state_elems: 0,
            seed: node_seed,
        };
        let mut imp = NodeImpl::Structural;

        // Frame and control inputs.
        let input_vref = |this: &mut Self, i: usize, materialize: bool| -> Option<VRef> {
            let e = a.nodes[v].inputs.get(i).copied().flatten()?;
            let conv = a.nodes[v].in_conv[i];
            match this.values.get(&(e.src, e.port)).copied()? {
                Value::Frame(_) => this.frame_input(e, conv, true).map(VRef::Frame),
                Value::Control(_) if materialize => {
                    this.frame_input(e, conv, true).map(VRef::Frame)
                }
                Value::Control(_) => this.control_ref(e, conv).map(VRef::Ctl),
                Value::Selection(_) => None,
                Value::Texture(t) => Some(VRef::Ctl(ValueRef::Texture(t))),
            }
        };

        match built {
            None => {
                // Disabled: outputs are black (frame) / zero (control).
                for (port, t) in out_types.iter().enumerate() {
                    if is_pointwise(*t) {
                        if let Some(f) = self.new_frame() {
                            self.render_steps.push(VStep::Clear { frame: f });
                            self.values.insert((v, port), Value::Frame(f));
                        }
                    } else if is_control(*t)
                        && let Some(c) = self.new_control()
                    {
                        self.values.insert((v, port), Value::Control(c));
                    } else if *t == PortType::Selection {
                        self.selections.push(PixelSet::Empty);
                        self.values.insert(
                            (v, port),
                            Value::Selection(self.selections.len() as u32 - 1),
                        );
                    }
                }
            }
            Some(BuiltNode::Selection(set)) => {
                self.folded_selections += 1;
                self.selections.push(set);
                let idx = self.selections.len() as u32 - 1;
                for port in 0..out_types.len() {
                    self.values.insert((v, port), Value::Selection(idx));
                }
            }
            Some(BuiltNode::Structural)
                if desc.ty == crate::feedback::FEEDBACK_READ
                    || desc.ty == crate::feedback::FEEDBACK_WRITE =>
            {
                let of = crate::feedback::feedback_of(a.nodes[v].inst).unwrap_or(node_id);
                let state = self.feedback_state(of);
                if desc.ty == crate::feedback::FEEDBACK_READ {
                    if let Some(f) = self.new_frame() {
                        match state {
                            Some(state) => {
                                self.render_steps.push(VStep::FbRead { state, dst: f });
                            }
                            None => self.render_steps.push(VStep::Clear { frame: f }),
                        }
                        self.values.insert((v, 0), Value::Frame(f));
                    }
                } else if let Some(state) = state {
                    let src = match input_vref(self, 0, true) {
                        Some(VRef::Frame(f)) => Some(f),
                        _ => None,
                    };
                    self.feedback_writes.push(VStep::FbWrite { state, src });
                }
            }
            Some(BuiltNode::Structural) => {
                if desc.ty == GRAPH_INPUT {
                    // Effect graphs (insert FX, 05 §6.2) read their interface frame inputs
                    // from the caller (`Step::InputFrame`); content graphs have nothing
                    // feeding interface inputs: black / zero.
                    let effect_input = (a.graph.kind == GraphKind::Effect)
                        .then(|| self.effect_input(&Analysis::key_param(&a.nodes[v])))
                        .flatten();
                    for (port, t) in out_types.iter().enumerate() {
                        if is_pointwise(*t) {
                            if let Some(f) = self.new_frame() {
                                match effect_input {
                                    Some(index) if port == 0 => {
                                        self.render_steps.push(VStep::Input { index, frame: f });
                                    }
                                    _ => self.render_steps.push(VStep::Clear { frame: f }),
                                }
                                self.values.insert((v, port), Value::Frame(f));
                            }
                        } else if let Some(c) = self.new_control() {
                            self.values.insert((v, port), Value::Control(c));
                        }
                    }
                }
            }
            Some(BuiltNode::Control(c)) => {
                let inputs: SmallVec<[Option<ValueRef>; 4]> = (0..desc.inputs.len())
                    .map(|i| {
                        a.nodes[v].inputs[i]
                            .and_then(|e| self.control_ref(e, a.nodes[v].in_conv[i]))
                    })
                    .collect();
                let mut outputs = SmallVec::new();
                for port in 0..out_types.len() {
                    if let Some(r) = self.new_control() {
                        outputs.push(r);
                        self.values.insert((v, port), Value::Control(r));
                    }
                }
                spec.kind = NodeKind::Control;
                imp = NodeImpl::Control(c);
                self.control_steps.push(VStep::Control {
                    node: slot,
                    inputs,
                    outputs,
                });
            }
            Some(BuiltNode::Kernel(k)) if out_types.first() == Some(&PortType::Texture) => {
                // Texels-domain kernel (`conv.field_to_tex`, 02 §7.1): the node and its
                // upstream field kernels are re-lowered over the texel grid of a texture
                // register.
                let derived = k.derived_len();
                let d_start = self.derived_len;
                let inputs: SmallVec<[Option<VRef>; 4]> = (0..desc.inputs.len())
                    .map(|i| input_vref(self, i, false))
                    .collect();
                self.recipes.insert(
                    slot,
                    KernelRecipe {
                        inputs,
                        params: (block_start, block_end - block_start),
                        derived: (d_start, derived),
                        refs: refs.clone(),
                        cost: 0,
                        neighbour: 0,
                        stateful: false,
                    },
                );
                self.derived_len += derived;
                spec.derived = (d_start, d_start + derived);
                spec.kind = NodeKind::Kernel;
                let w = refs.index("width").clamp(1, 4096);
                let h = refs.index("height").clamp(1, 4096);
                match self.lower_texel(slot, &*k) {
                    Ok((prog, ext)) => match (
                        u16::try_from(self.kernels.len()),
                        u16::try_from(self.textures.len()),
                    ) {
                        (Ok(kernel), Ok(texture)) => {
                            self.kernels.push(prog);
                            self.textures
                                .push(crate::program::TextureDesc { w, h, mips: true });
                            self.texel_tables.push(Arc::new(texel_table(
                                self.cx.stage.table(),
                                w,
                                h,
                            )));
                            self.render_steps.push(VStep::Texel {
                                kernel,
                                members: smallvec::smallvec![slot],
                                prepare: smallvec::smallvec![slot],
                                inputs: ext,
                                texture,
                            });
                            self.values.insert((v, 0), Value::Texture(texture));
                        }
                        _ => disabled = true,
                    },
                    Err(d) => {
                        let d = self.node_diag(node_id, d);
                        self.diags.push(d);
                        disabled = true;
                    }
                }
                imp = NodeImpl::Kernel(k);
            }
            Some(BuiltNode::Kernel(k)) => {
                let derived = k.derived_len();
                let d_start = self.derived_len;
                let mut inputs: SmallVec<[Option<VRef>; 4]> = SmallVec::new();
                let mut bindings: SmallVec<[InputBinding; 4]> = SmallVec::new();
                for i in 0..desc.inputs.len() {
                    let r = input_vref(self, i, false);
                    bindings.push(binding_of(r, i as u16));
                    inputs.push(r);
                }
                let mut b = IrBuilder::new(
                    &bindings,
                    (block_start, block_end - block_start),
                    (d_start, derived),
                );
                let lowered = k.lower(&mut b, &refs).and_then(|()| b.finish());
                match (lowered, u16::try_from(self.kernels.len()), self.new_frame()) {
                    (Ok(prog), Ok(kernel), Some(out)) => {
                        self.recipes.insert(
                            slot,
                            KernelRecipe {
                                inputs: inputs.clone(),
                                params: (block_start, block_end - block_start),
                                derived: (d_start, derived),
                                refs: refs.clone(),
                                cost: u32::try_from(prog.varying.len()).unwrap_or(u32::MAX),
                                neighbour: prog.usage.neighbour_ports,
                                stateful: prog.usage.state_elems > 0,
                            },
                        );
                        self.derived_len += derived;
                        spec.derived = (d_start, d_start + derived);
                        spec.kind = NodeKind::Kernel;
                        self.kernels.push(prog);
                        imp = NodeImpl::Kernel(k);
                        self.render_steps.push(VStep::Kernel {
                            node: slot,
                            kernel,
                            inputs,
                            output: out,
                        });
                        self.values.insert((v, 0), Value::Frame(out));
                    }
                    (res, _, out) => {
                        if let Err(d) = res {
                            let d = self.node_diag(node_id, d);
                            self.diags.push(d);
                        }
                        disabled = true;
                        if let Some(out) = out {
                            self.render_steps.push(VStep::Clear { frame: out });
                            self.values.insert((v, 0), Value::Frame(out));
                        }
                    }
                }
            }
            Some(BuiltNode::Cpu(c)) => {
                let inputs: SmallVec<[Option<VRef>; 4]> = (0..desc.inputs.len())
                    .map(|i| {
                        let pointwise = a.nodes[v].in_types[i].is_some_and(is_pointwise);
                        input_vref(self, i, pointwise)
                    })
                    .collect();
                let mut frame_out = None;
                let mut controls_out = SmallVec::new();
                for (port, t) in out_types.iter().enumerate() {
                    if is_pointwise(*t) && frame_out.is_none() {
                        if let Some(f) = self.new_frame() {
                            frame_out = Some(f);
                            self.values.insert((v, port), Value::Frame(f));
                        }
                    } else if is_control(*t)
                        && let Some(r) = self.new_control()
                    {
                        controls_out.push(r);
                        self.values.insert((v, port), Value::Control(r));
                    }
                }
                // A GPU-lowered CPU node (02 §15.0 `G/C`) keeps its CPU arm for the CPU
                // backend; its per-frame control part writes derived values for the GPU pass.
                let gpu = c.gpu_lowering().map(Arc::new);
                let derived = if gpu.is_some() { c.derived_len() } else { 0 };
                if derived > 0 {
                    let d_start = self.derived_len;
                    self.derived_len += derived;
                    spec.derived = (d_start, d_start + derived);
                }
                spec.kind = NodeKind::Cpu;
                imp = NodeImpl::Cpu(c);
                self.render_steps.push(VStep::Cpu {
                    node: slot,
                    inputs,
                    frame_out,
                    controls_out,
                    gpu,
                });
            }
            Some(BuiltNode::Shader(crate::shader::ShaderBuilt::Image(mut img))) => {
                // Image-flavour shader (02 §10.1): a render pass into a texture register. Its
                // clock (`time`, `beat`, `dt`) is a kernel-node `prepare` into derived values.
                let derived = crate::shader::lower::CLOCK_SLOTS;
                let d_start = self.derived_len;
                self.derived_len += derived;
                spec.derived = (d_start, d_start + derived);
                spec.kind = NodeKind::Kernel;
                imp = NodeImpl::Kernel(Box::new(crate::shader::lower::ShaderClock));
                img.derived = d_start;
                let inputs: SmallVec<[Option<u16>; 2]> = (0..desc.inputs.len())
                    .map(|i| match input_vref(self, i, false) {
                        Some(VRef::Ctl(ValueRef::Texture(t))) => Some(t),
                        _ => None,
                    })
                    .collect();
                let params = (
                    block_start + img.param_local,
                    block_start + img.param_local + img.template.param_len,
                );
                match (
                    u16::try_from(self.textures.len()),
                    u16::try_from(self.shaders.len()),
                ) {
                    (Ok(texture), Ok(shader)) => {
                        self.textures.push(crate::program::TextureDesc {
                            w: img.width,
                            h: img.height,
                            mips: true,
                        });
                        // Image textures are not texel-evaluated: no texel table.
                        self.texel_tables
                            .push(Arc::new(lux_stage::PixelTable::empty()));
                        self.shaders.push(img);
                        self.render_steps.push(VStep::ShaderImage {
                            node: slot,
                            shader,
                            inputs,
                            texture,
                            params,
                        });
                        for port in 0..out_types.len() {
                            self.values.insert((v, port), Value::Texture(texture));
                        }
                    }
                    _ => disabled = true,
                }
            }
            Some(BuiltNode::Builtin(op)) => {
                let inputs: SmallVec<[Option<u32>; 2]> = (0..desc.inputs.len())
                    .map(|i| match input_vref(self, i, true) {
                        Some(VRef::Frame(f)) => Some(f),
                        _ => None,
                    })
                    .collect();
                if let Some(out) = self.new_frame() {
                    self.render_steps.push(VStep::Builtin {
                        node: slot,
                        op,
                        inputs,
                        output: out,
                    });
                    self.values.insert((v, 0), Value::Frame(out));
                }
            }
        }

        // State (keep/fresh plan entries).
        if !disabled && let Some(sd) = ty.state_desc() {
            if let Some(ctor) = sd.cpu {
                spec.custom_state = Some(self.state.len() as u32);
                self.state.push(StateDecl {
                    node: node_id,
                    slot: SLOT_CUSTOM,
                    signature: sd.fingerprint,
                    init: StateInit::Custom(ctor),
                });
            }
            if sd.per_pixel_elems > 0 {
                let len = u64::from(sd.per_pixel_elems) * u64::from(self.pixels);
                if let Ok(len) = u32::try_from(len) {
                    spec.pixel_state = Some(self.state.len() as u32);
                    spec.pixel_state_elems = sd.per_pixel_elems;
                    self.state.push(StateDecl {
                        node: node_id,
                        slot: SLOT_PIXELS,
                        signature: mix64(
                            mix64(sd.fingerprint, u64::from(sd.per_pixel_elems)),
                            u64::from(self.pixels),
                        ),
                        init: StateInit::PixelBuf { len },
                    });
                }
            }
        }
        if disabled {
            spec.kind = NodeKind::Structural;
        }
        let recipe = self.pending_recipe.take();
        self.impl_recipes
            .push(recipe.filter(|_| !matches!(imp, NodeImpl::Structural)));
        self.nodes.push(spec);
        self.impls.push(imp);
    }

    /// Fusion post-pass (02 §6.11): plans fusion over the kernel steps, re-lowers every group
    /// with inlined members into one fused kernel, and forces members of groups whose fused
    /// lowering fails to materialize (rule M4) before replanning.
    #[allow(clippy::too_many_lines)]
    fn fuse(&mut self, vsteps: Vec<VStep>) -> Vec<VStep> {
        // Kernel steps in schedule (topological) order.
        let kernel_steps: Vec<usize> = vsteps
            .iter()
            .enumerate()
            .filter(
                |(_, s)| matches!(s, VStep::Kernel { node, .. } if self.recipes.contains_key(node)),
            )
            .map(|(i, _)| i)
            .collect();
        if kernel_steps.len() < 2 {
            return vsteps;
        }
        let mut producer_of: HashMap<u32, usize> = HashMap::new();
        for (v, &si) in kernel_steps.iter().enumerate() {
            if let VStep::Kernel { output, .. } = &vsteps[si] {
                producer_of.insert(*output, v);
            }
        }
        // Frames read by non-kernel steps (rule M2) and the program output (rule M1).
        let mut external: HashMap<u32, MaterializeReason> = HashMap::new();
        if let Some(o) = self.output {
            external.insert(o, MaterializeReason::Output);
        }
        for (_, _, r) in &self.taps {
            if let VRef::Frame(f) = r {
                external.insert(*f, MaterializeReason::Output);
            }
        }
        for s in &vsteps {
            let mut ext = |f: u32| {
                external
                    .entry(f)
                    .or_insert(MaterializeReason::NonKernelConsumer);
            };
            match s {
                VStep::Cpu { inputs, .. } => {
                    for i in inputs.iter().flatten() {
                        if let VRef::Frame(f) = i {
                            ext(*f);
                        }
                    }
                }
                VStep::Builtin { inputs, .. } => inputs.iter().flatten().for_each(|f| ext(*f)),
                VStep::Rasterize { src, .. } => ext(*src),
                VStep::FbWrite { src: Some(f), .. } => {
                    external.insert(*f, MaterializeReason::Output);
                }
                _ => {}
            }
        }
        let mut vertices: Vec<FusionVertex> = kernel_steps
            .iter()
            .map(|&si| {
                let VStep::Kernel {
                    node,
                    inputs,
                    output,
                    ..
                } = &vsteps[si]
                else {
                    return FusionVertex::default();
                };
                let r = &self.recipes[node];
                FusionVertex {
                    node: u32::from(*node),
                    inputs: inputs
                        .iter()
                        .map(|i| match i {
                            Some(VRef::Frame(f)) => producer_of.get(f).map(|&p| p as u32),
                            _ => None,
                        })
                        .collect(),
                    neighbour_inputs: r.neighbour,
                    cost: r.cost,
                    stateful: r.stateful,
                    domain: Some(crate::fusion::Domain::Pixels),
                    sink: external.get(output).copied(),
                    forced: None,
                }
            })
            .collect();
        let cfg = FusionConfig::with_mode(self.fusion);
        let vertex_of = |node: u32, vs: &[FusionVertex]| vs.iter().position(|v| v.node == node);
        // Plan, re-lower, replan on failure (at most once per vertex).
        let mut fused: HashMap<u32, VStep> = HashMap::new();
        let mut removed: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut mat_nodes: std::collections::HashSet<u32> = std::collections::HashSet::new();
        for _attempt in 0..=vertices.len() {
            let plan = plan_fusion(&vertices, &cfg);
            fused.clear();
            removed.clear();
            let mut new_kernels: Vec<VmProgram> = Vec::new();
            let mut prepared: std::collections::HashSet<u32> = std::collections::HashSet::new();
            let mut failed: Option<Box<[u32]>> = None;
            // Execution order (prepare runs in the first executed group containing a node).
            let mut groups: Vec<&crate::fusion::FusionGroup> = plan.groups.iter().collect();
            groups.sort_by_key(|g| g.nodes.last().and_then(|r| vertex_of(*r, &vertices)));
            for g in groups {
                let Some(&root) = g.nodes.last() else {
                    continue;
                };
                if g.nodes.len() < 2 {
                    prepared.insert(root);
                    continue;
                }
                match self.lower_group(&g.nodes, &vertices, &vertex_of) {
                    Ok((prog, ext_inputs)) => {
                        let Some(rv) = vertex_of(root, &vertices) else {
                            continue;
                        };
                        let VStep::Kernel { output, .. } = &vsteps[kernel_steps[rv]] else {
                            continue;
                        };
                        let kernel = self.kernels.len() + new_kernels.len();
                        let Ok(kernel) = u16::try_from(kernel) else {
                            failed = Some(g.nodes.clone());
                            break;
                        };
                        new_kernels.push(prog);
                        let prepare: SmallVec<[u16; 8]> = g
                            .nodes
                            .iter()
                            .filter(|n| prepared.insert(**n))
                            .map(|n| *n as u16)
                            .collect();
                        for n in &g.nodes {
                            if *n != root {
                                removed.insert(*n);
                            }
                        }
                        fused.insert(
                            root,
                            VStep::Fused {
                                kernel,
                                members: g.nodes.iter().map(|n| *n as u16).collect(),
                                prepare,
                                inputs: ext_inputs,
                                output: *output,
                                state_node: vertices[rv].stateful.then_some(root as u16),
                            },
                        );
                    }
                    Err(_) => {
                        failed = Some(g.nodes.clone());
                        break;
                    }
                }
            }
            match failed {
                Some(nodes) => {
                    for n in &nodes {
                        if let Some(v) = vertex_of(*n, &vertices) {
                            vertices[v].forced = Some(MaterializeReason::WarpDuplication);
                        }
                    }
                }
                None => {
                    self.kernels.extend(new_kernels);
                    mat_nodes = plan.materialized.iter().map(|m| m.node).collect();
                    break;
                }
            }
        }
        if fused.is_empty() {
            return vsteps;
        }
        // Nodes inlined everywhere keep no step; materialized nodes are roots of their own
        // group and keep theirs.
        let mut out = Vec::with_capacity(vsteps.len());
        for s in vsteps {
            if let VStep::Kernel { node, .. } = &s {
                let n = u32::from(*node);
                if let Some(f) = fused.remove(&n) {
                    out.push(f);
                    continue;
                }
                if removed.contains(&n) && !mat_nodes.contains(&n) {
                    continue;
                }
            }
            out.push(s);
        }
        out
    }

    /// Lowers the members of one fusion group (topological, root last) into one program.
    /// Returns the program and the kernel input ports (external values).
    /// Lowers the texel kernel rooted at kernel node `root` (a `Texture`-output kernel): the
    /// root and, recursively, every upstream kernel feeding it through frames are re-lowered
    /// into one program evaluated over a texel table. Upstream values must be pure fields:
    /// no materialized non-kernel frames, masks, per-pixel state or neighbour reads.
    fn lower_texel(
        &self,
        root: u16,
        root_impl: &dyn KernelNode,
    ) -> Result<(VmProgram, SmallVec<[Option<ValueRef>; 4]>), Diagnostic> {
        let not_texel = |why: &str| {
            Diagnostic::error(
                "E0202",
                format!("field is not texel-evaluable ({why}); it cannot become a texture"),
            )
        };
        let producer: HashMap<u32, u16> = self
            .render_steps
            .iter()
            .filter_map(|s| match s {
                VStep::Kernel { node, output, .. } => Some((*output, *node)),
                _ => None,
            })
            .collect();
        // Post-order DFS: members in dependency order.
        let mut order: Vec<u16> = Vec::new();
        let mut stack: Vec<(u16, bool)> = vec![(root, false)];
        while let Some((n, done)) = stack.pop() {
            if done {
                if !order.contains(&n) {
                    order.push(n);
                }
                continue;
            }
            if order.contains(&n) {
                continue;
            }
            let recipe = self
                .recipes
                .get(&n)
                .ok_or_else(|| not_texel("an upstream node is not a kernel"))?;
            stack.push((n, true));
            for r in recipe.inputs.iter().flatten() {
                if let VRef::Frame(f) = r {
                    let p = producer
                        .get(f)
                        .copied()
                        .ok_or_else(|| not_texel("a materialized frame feeds it"))?;
                    stack.push((p, false));
                }
            }
            if order.len() + stack.len() > 256 {
                return Err(not_texel("the upstream field is too large"));
            }
        }
        let mut b = IrBuilder::fused();
        let mut ext: SmallVec<[Option<ValueRef>; 4]> = SmallVec::new();
        let mut vals: HashMap<u16, [crate::ir::Val; 5]> = HashMap::new();
        let mut last = None;
        for &n in &order {
            let recipe = self
                .recipes
                .get(&n)
                .ok_or_else(|| not_texel("an upstream node is not a kernel"))?;
            let k: &dyn KernelNode = if n == root {
                root_impl
            } else {
                match self.impls.get(usize::from(n)) {
                    Some(NodeImpl::Kernel(k)) => &**k,
                    _ => return Err(not_texel("an upstream node is not a kernel")),
                }
            };
            let mut bindings: SmallVec<[InputBinding; 4]> = SmallVec::new();
            for r in &recipe.inputs {
                bindings.push(match r {
                    None => InputBinding::None,
                    Some(VRef::Frame(f)) => {
                        let p = producer.get(f).copied().unwrap_or(u16::MAX);
                        let x = vals
                            .get(&p)
                            .copied()
                            .ok_or_else(|| not_texel("a materialized frame feeds it"))?;
                        InputBinding::Inline(x)
                    }
                    Some(VRef::Ctl(c)) => {
                        let port = match ext.iter().position(|e| *e == Some(*c)) {
                            Some(p) => p,
                            None => {
                                ext.push(Some(*c));
                                ext.len() - 1
                            }
                        };
                        let port = u16::try_from(port)
                            .map_err(|_| Diagnostic::error("E0403", "too many kernel inputs"))?;
                        binding_of(Some(VRef::Ctl(*c)), port)
                    }
                });
            }
            b.begin_node(&bindings, recipe.params, recipe.derived);
            k.lower(&mut b, &recipe.refs)?;
            let out = b
                .take_output()
                .ok_or_else(|| Diagnostic::error("E0403", "texel member set no output"))?;
            vals.insert(n, out);
            last = Some(out);
        }
        let out = last.ok_or_else(|| Diagnostic::error("E0403", "empty texel kernel"))?;
        b.output(out);
        let prog = b.finish()?;
        let pixel_bound = prog.varying.iter().any(|i| {
            matches!(
                i.op,
                Op::Mask | Op::StLoad | Op::StStore | Op::FrameIn | Op::FrameLoadAt
            )
        });
        if pixel_bound {
            return Err(not_texel(
                "it reads per-pixel tables, state or materialized frames",
            ));
        }
        Ok((prog, ext))
    }

    fn lower_group(
        &self,
        nodes: &[u32],
        vertices: &[FusionVertex],
        vertex_of: &dyn Fn(u32, &[FusionVertex]) -> Option<usize>,
    ) -> Result<(VmProgram, SmallVec<[Option<VRef>; 4]>), Diagnostic> {
        let mut b = IrBuilder::fused();
        let mut ext: SmallVec<[Option<VRef>; 4]> = SmallVec::new();
        let mut vals: HashMap<u32, [crate::ir::Val; 5]> = HashMap::new();
        let mut last = None;
        for &n in nodes {
            let slot = n as u16;
            let recipe = self
                .recipes
                .get(&slot)
                .ok_or_else(|| Diagnostic::error("E0403", "fused member without kernel recipe"))?;
            let Some(NodeImpl::Kernel(k)) = self.impls.get(usize::from(slot)) else {
                return Err(Diagnostic::error(
                    "E0403",
                    "fused member is not a kernel node",
                ));
            };
            let v = vertex_of(n, vertices)
                .ok_or_else(|| Diagnostic::error("E0403", "fused member has no vertex"))?;
            let mut bindings: SmallVec<[InputBinding; 4]> = SmallVec::new();
            for (i, r) in recipe.inputs.iter().enumerate() {
                let inline = vertices[v]
                    .inputs
                    .get(i)
                    .copied()
                    .flatten()
                    .map(|p| vertices[p as usize].node)
                    .filter(|p| nodes.contains(p))
                    .and_then(|p| vals.get(&p).copied());
                bindings.push(match (inline, r) {
                    (Some(x), _) => InputBinding::Inline(x),
                    (None, None) => InputBinding::None,
                    (None, Some(r)) => {
                        let port = match ext.iter().position(|e| *e == Some(*r)) {
                            Some(p) => p,
                            None => {
                                ext.push(Some(*r));
                                ext.len() - 1
                            }
                        };
                        let port = u16::try_from(port)
                            .map_err(|_| Diagnostic::error("E0403", "too many kernel inputs"))?;
                        binding_of(Some(*r), port)
                    }
                });
            }
            b.begin_node(&bindings, recipe.params, recipe.derived);
            k.lower(&mut b, &recipe.refs)?;
            let out = b
                .take_output()
                .ok_or_else(|| Diagnostic::error("E0403", "fused member set no output"))?;
            vals.insert(n, out);
            last = Some(out);
        }
        let out = last.ok_or_else(|| Diagnostic::error("E0403", "empty fusion group"))?;
        b.output(out);
        Ok((b.finish()?, ext))
    }

    fn finish(mut self, diags_extra: Vec<Diagnostic>) -> CompiledInstance {
        // Schedule: control steps (topological) then render steps (topological, converters
        // right before their consumer).
        let mut vsteps = std::mem::take(&mut self.control_steps);
        vsteps.append(&mut self.render_steps);
        vsteps.append(&mut self.feedback_writes);
        let vsteps = self.fuse(vsteps);
        let n = vsteps.len();
        const END: usize = usize::MAX;
        // Live intervals of virtual frames: [def, last use].
        let nf = self.n_frames as usize;
        let mut def = vec![usize::MAX; nf];
        let mut last = vec![0usize; nf];
        let touch =
            |f: u32, at: usize, is_def: bool, def: &mut Vec<usize>, last: &mut Vec<usize>| {
                let f = f as usize;
                if f >= nf {
                    return;
                }
                if is_def {
                    def[f] = def[f].min(at);
                }
                last[f] = last[f].max(at);
            };
        for (s, st) in vsteps.iter().enumerate() {
            match st {
                VStep::Control { .. } | VStep::Texel { .. } | VStep::ShaderImage { .. } => {}
                VStep::Kernel { inputs, output, .. }
                | VStep::Fused { inputs, output, .. }
                | VStep::Cpu {
                    inputs,
                    frame_out: Some(output),
                    ..
                } => {
                    for i in inputs.iter().flatten() {
                        if let VRef::Frame(f) = i {
                            touch(*f, s, false, &mut def, &mut last);
                        }
                    }
                    touch(*output, s, true, &mut def, &mut last);
                }
                VStep::Cpu {
                    inputs,
                    frame_out: None,
                    ..
                } => {
                    for i in inputs.iter().flatten() {
                        if let VRef::Frame(f) = i {
                            touch(*f, s, false, &mut def, &mut last);
                        }
                    }
                }
                VStep::Builtin { inputs, output, .. } => {
                    for f in inputs.iter().flatten() {
                        touch(*f, s, false, &mut def, &mut last);
                    }
                    touch(*output, s, true, &mut def, &mut last);
                }
                VStep::Rasterize { src, dst } => {
                    touch(*src, s, false, &mut def, &mut last);
                    touch(*dst, s, true, &mut def, &mut last);
                }
                VStep::Fill { dst, .. } => touch(*dst, s, true, &mut def, &mut last),
                VStep::Clear { frame } => touch(*frame, s, true, &mut def, &mut last),
                VStep::FbRead { dst, .. } => touch(*dst, s, true, &mut def, &mut last),
                VStep::Input { frame, .. } => touch(*frame, s, true, &mut def, &mut last),
                VStep::FbWrite { src, .. } => {
                    if let Some(f) = src {
                        touch(*f, s, false, &mut def, &mut last);
                    }
                }
            }
        }
        if let Some(o) = self.output
            && (o as usize) < nf
        {
            last[o as usize] = END;
        }
        for (_, _, r) in &self.taps {
            if let VRef::Frame(f) = r
                && (*f as usize) < nf
            {
                last[*f as usize] = END;
            }
        }
        // Linear scan (02 §6.13): values sorted by definition; a register is reused only when
        // the previous value's last use is strictly before the new definition (no in-place
        // aliasing of a step's input and output).
        let mut order: Vec<usize> = (0..nf).filter(|&f| def[f] != usize::MAX).collect();
        order.sort_by_key(|&f| (def[f], f));
        let mut phys = vec![u16::MAX; nf];
        let mut active: Vec<(usize, u16)> = Vec::new(); // (last, reg)
        let mut free: Vec<u16> = Vec::new();
        let mut n_regs: usize = 0;
        let mut overflow = false;
        for f in order {
            active.retain(|&(l, r)| {
                if l < def[f] {
                    free.push(r);
                    false
                } else {
                    true
                }
            });
            free.sort_unstable_by(|a, b| b.cmp(a)); // pop lowest first: deterministic
            let reg = if let Some(r) = free.pop() {
                r
            } else if n_regs < MAX_REGS {
                n_regs += 1;
                (n_regs - 1) as u16
            } else {
                overflow = true;
                break;
            };
            phys[f] = reg;
            active.push((last[f], reg));
        }
        let mut diags = self.diags;
        diags.extend(diags_extra);
        if overflow {
            diags.push(
                Diagnostic::error(
                    "E0601",
                    "graph needs too many frame registers; it renders black",
                )
                .with_target(format!("/graphs/{}", self.graph_id)),
            );
        }
        let fr = |f: u32| phys.get(f as usize).copied().unwrap_or(u16::MAX);
        let vref = |r: VRef| match r {
            VRef::Frame(f) => ValueRef::Frame(fr(f)),
            VRef::Ctl(c) => c,
        };
        let mut steps: Vec<Step> = Vec::with_capacity(n + 1);
        if !overflow {
            for st in vsteps {
                steps.push(match st {
                    VStep::Control {
                        node,
                        inputs,
                        outputs,
                    } => Step::Control {
                        node,
                        inputs,
                        outputs,
                    },
                    VStep::Kernel {
                        node,
                        kernel,
                        inputs,
                        output,
                    } => Step::Kernel {
                        node,
                        kernel,
                        inputs: inputs.into_iter().map(|i| i.map(vref)).collect(),
                        output: fr(output),
                    },
                    VStep::Fused {
                        kernel,
                        members,
                        prepare,
                        inputs,
                        output,
                        state_node,
                    } => Step::FusedKernel {
                        kernel,
                        members,
                        prepare,
                        inputs: inputs.into_iter().map(|i| i.map(vref)).collect(),
                        output: fr(output),
                        state_node,
                    },
                    VStep::Cpu {
                        node,
                        inputs,
                        frame_out,
                        controls_out,
                        gpu,
                    } => Step::Cpu {
                        node,
                        inputs: inputs.into_iter().map(|i| i.map(vref)).collect(),
                        frame_out: frame_out.map(fr),
                        controls_out,
                        gpu,
                    },
                    VStep::Builtin {
                        node,
                        op,
                        inputs,
                        output,
                    } => Step::Builtin {
                        node,
                        op,
                        inputs: inputs.into_iter().map(|i| i.map(fr)).collect(),
                        output: fr(output),
                    },
                    VStep::Rasterize { src, dst } => Step::Rasterize {
                        src: fr(src),
                        dst: fr(dst),
                    },
                    VStep::Fill { src, dst } => Step::Fill { src, dst: fr(dst) },
                    VStep::Clear { frame } => Step::Clear { frame: fr(frame) },
                    VStep::FbRead { state, dst } => Step::FeedbackRead {
                        state,
                        dst: fr(dst),
                    },
                    VStep::FbWrite { state, src } => Step::FeedbackWrite {
                        state,
                        src: src.map(fr),
                    },
                    VStep::Input { index, frame } => Step::InputFrame {
                        index,
                        dst: fr(frame),
                    },
                    VStep::Texel {
                        kernel,
                        members,
                        prepare,
                        inputs,
                        texture,
                    } => Step::TexelKernel {
                        kernel,
                        members,
                        prepare,
                        inputs,
                        texture,
                    },
                    VStep::ShaderImage {
                        node,
                        shader,
                        inputs,
                        texture,
                        params,
                    } => Step::ShaderImage {
                        node,
                        shader,
                        inputs,
                        texture,
                        params,
                    },
                });
            }
        }
        let output = if overflow { None } else { self.output.map(fr) };
        if let Some(o) = output {
            steps.push(Step::Sanitize { frame: o });
        }
        let taps: Box<[crate::program::ProgramTap]> = if overflow {
            Box::new([])
        } else {
            self.taps
                .iter()
                .map(|(node, port, r)| crate::program::ProgramTap {
                    node: *node,
                    port: port.clone(),
                    value: vref(*r),
                })
                .collect()
        };
        let pinned: Vec<u16> = taps
            .iter()
            .filter_map(|t| match t.value {
                ValueRef::Frame(f) => Some(f),
                _ => None,
            })
            .collect();
        let kernels = compact_kernels(&mut steps, self.kernels);
        let gpu_only: Box<[u16]> = kernels
            .iter()
            .enumerate()
            .filter(|(_, k)| k.usage.gpu_only)
            .filter_map(|(i, _)| u16::try_from(i).ok())
            .collect();
        let frame_regs = if overflow { 0 } else { n_regs as u16 };
        let state_keys: Vec<crate::state::StateKey> = self
            .state
            .iter()
            .map(|d| d.key(self.owner.instance_id()))
            .collect();
        let plan = crate::plan::RenderPlan::build(
            &crate::plan::PlanInput {
                steps: &steps,
                frame_regs,
                textures: &self.textures,
                output,
                pinned: &pinned,
                state_keys: &state_keys,
            },
            crate::fusion::FusionPlan::default(),
            crate::caps::BackendKind::Cpu,
        );
        let program = GraphProgram {
            graph: self.graph_id,
            instance: self.owner.instance_id(),
            generation: 0,
            pixels: self.pixels,
            steps: steps.into_boxed_slice(),
            nodes: self.nodes.into_boxed_slice(),
            kernels: kernels.into(),
            textures: std::mem::take(&mut self.textures).into_boxed_slice(),
            texel_tables: std::mem::take(&mut self.texel_tables).into_boxed_slice(),
            inputs: std::mem::take(&mut self.inputs).into_boxed_slice(),
            taps,
            plan: Arc::new(plan),
            types: Arc::new(crate::infer::ResolvedTypes::default()),
            fold: FoldReport::default(),
            params: ParamLayout {
                block_len: self.defaults.len() as u32,
                slots: self.param_slots.into_boxed_slice(),
                slot_ids: self.slot_ids.into_boxed_slice(),
                defaults: self.defaults.into_boxed_slice(),
            },
            derived_len: self.derived_len,
            frame_regs,
            control_regs: self.n_controls as u16,
            state: self.state.into_boxed_slice(),
            output,
            diagnostics: diags.into(),
            gpu_only,
            shaders: std::mem::take(&mut self.shaders).into_boxed_slice(),
        };
        CompiledInstance {
            program,
            impls: self.impls.into_boxed_slice(),
            live: self.live.into_boxed_slice(),
            recipes: self.impl_recipes.into(),
        }
    }
}

/// Drops kernels no step references (single-node programs replaced by fused ones) and
/// renumbers the steps' kernel indices.
/// Texel-domain pixel table of a `w × h` texture: texel centres mapped through the inverse of
/// the default planar canvas projection (texture u → stage X, v → stage Y over the stage
/// bounds; z at the bounds' centre). Topology attributes are zero.
fn texel_table(stage: &lux_stage::PixelTable, w: u32, h: u32) -> lux_stage::PixelTable {
    let mut t = lux_stage::PixelTable::empty();
    let n = (w as usize) * (h as usize);
    let b = stage.bounds;
    let mut pos = lux_core::AlignedBuf::filled(n, [0.0f32; 4]);
    let zc = 0.5 * (b.min[2] + b.max[2]);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let u = (x as f32 + 0.5) / w as f32;
            let v = (y as f32 + 0.5) / h as f32;
            let i = y * w as usize + x;
            let r = crate::ir::math::unit(crate::ir::math::pcg(i as u32 ^ 0x7e57_7e57));
            pos[i] = [
                b.min[0] + u * (b.max[0] - b.min[0]),
                b.min[1] + v * (b.max[1] - b.min[1]),
                zc,
                r,
            ];
        }
    }
    t.len = n as u32;
    t.padded_len = n as u32;
    t.pos = pos;
    t.topo = lux_core::AlignedBuf::filled(n, [0u32; 4]);
    t.flags = lux_core::AlignedBuf::filled(n, 0u8);
    t.bounds = b;
    t
}

fn compact_kernels(steps: &mut [Step], kernels: Vec<VmProgram>) -> Vec<VmProgram> {
    let mut map = vec![u16::MAX; kernels.len()];
    let mut used = vec![false; kernels.len()];
    for s in steps.iter() {
        if let Step::Kernel { kernel, .. }
        | Step::FusedKernel { kernel, .. }
        | Step::TexelKernel { kernel, .. } = s
            && let Some(u) = used.get_mut(usize::from(*kernel))
        {
            *u = true;
        }
    }
    let mut out = Vec::with_capacity(kernels.len());
    for (i, k) in kernels.into_iter().enumerate() {
        if used[i] {
            map[i] = out.len() as u16;
            out.push(k);
        }
    }
    for s in steps.iter_mut() {
        if let Step::Kernel { kernel, .. }
        | Step::FusedKernel { kernel, .. }
        | Step::TexelKernel { kernel, .. } = s
        {
            *kernel = map.get(usize::from(*kernel)).copied().unwrap_or(u16::MAX);
        }
    }
    out
}

/// SplitMix64-style mixer.
const fn mix64(a: u64, b: u64) -> u64 {
    let mut z = a ^ b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Node seed: graph seed mixed with the node id (02 §8.3).
fn mix_seed(graph_seed: u64, node: NodeId) -> u64 {
    let v = node.to_u128();
    mix64(mix64(graph_seed, v as u64), (v >> 64) as u64)
}
