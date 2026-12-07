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
    Graph, GraphKind, NodeInstance, ParamKey, PortKey, PortType, PortTypeSpec, TypeClass,
};
use lux_model::schema::kinds;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, PixelSet};
use smallvec::SmallVec;

use crate::instance::GraphOwner;
use crate::ir::{InputBinding, IrBuilder, VmProgram};
use crate::node::{ControlNode, CpuNode, KernelNode};
use crate::nodes::structure::{GRAPH_INPUT, GRAPH_OUTPUT};
use crate::params::{ParamRefs, ParamVal};
use crate::program::{
    GraphProgram, NodeKind, NodeSpec, ParamLayout, ParamSlotInfo, Step, ValueRef,
};
use crate::registry::{BuildRequest, BuiltNode, BuiltinOp, NodeDescriptor, NodeRegistry, NodeType};
use crate::state::{SLOT_CUSTOM, SLOT_PIXELS, StateDecl, StateInit};
use crate::types::{
    Conversion, Rate, class_contains, class_default, conversion, domain_join, is_control,
    is_pointwise, rate_of,
};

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
        let mut a = Analysis::run(graph, cx);
        let pixels = cx.stage.table().len;
        if a.fatal {
            return black_instance(graph, owner, pixels, a.diags);
        }
        let mut b = Builder::new(&a, owner, param_prefix, pixels, cx);
        b.build(&mut a, params);
        b.finish(a.diags)
    }

    /// Validation only (no build, no param allocation), for diagnostics.
    #[must_use]
    pub fn validate(&self, graph: &Graph, cx: &CompileCx<'_>) -> Vec<Diagnostic> {
        Analysis::run(graph, cx).diags
    }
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
            kernels: Box::new([]),
            params: ParamLayout::default(),
            derived_len: 0,
            frame_regs: 0,
            control_regs: 0,
            state: Box::new([]),
            output: None,
            diagnostics: diags.into(),
        },
        impls: Box::new([]),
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
    cx: &'c CompileCx<'c>,
    nodes: Vec<FNode<'g>>,
    order: Vec<usize>,
    output: Option<usize>,
    diags: Vec<Diagnostic>,
    fatal: bool,
}

impl<'g, 'c> Analysis<'g, 'c> {
    fn run(graph: &'g Graph, cx: &'c CompileCx<'c>) -> Self {
        let mut a = Self {
            graph,
            cx,
            nodes: Vec::with_capacity(graph.nodes.len()),
            order: Vec::new(),
            output: None,
            diags: Vec::new(),
            fatal: false,
        };
        let (kind, major) = kinds::GRAPH;
        if let Err(e) = graph.schema.check(kind, major) {
            a.diags
                .push(a.graph_diag(Diagnostic::error("E0103", e.to_string())));
            a.fatal = true;
            return a;
        }
        if graph.kind != GraphKind::Content {
            a.diags.push(a.graph_diag(Diagnostic::error(
                "E0501",
                format!(
                    "{:?} graphs are not supported in M0 (Content only)",
                    graph.kind
                ),
            )));
            a.fatal = true;
            return a;
        }
        a.resolve();
        a.validate_edges();
        a.break_cycles();
        a.schedule_order();
        a.infer();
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
            let ty = self.cx.registry.get(&inst.ty).cloned();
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
            if target.is_some() {
                let d = self.edge_diag(
                    *key,
                    Diagnostic::error(
                        "E0104",
                        "port already has an incoming edge (one edge per input); edge ignored",
                    ),
                );
                self.diags.push(d);
                continue;
            }
            *target = Some(InEdge { src: s, port });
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

    /// Phases 3–5: type inference (var binding by domain join), conversion selection (only
    /// Rasterize is inserted), rate check (E0301), required inputs (E0103).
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
            // Var bindings.
            let mut bindings: SmallVec<[(u8, PortType); 2]> = SmallVec::new();
            let mut var_ids: SmallVec<[(u8, TypeClass); 2]> = SmallVec::new();
            for p in desc.inputs.iter().chain(desc.outputs.iter()) {
                if let PortTypeSpec::Var { id, class }
                | PortTypeSpec::Lifted {
                    id,
                    elem_class: class,
                } = p.ty
                    && !var_ids.iter().any(|(i, _)| *i == id.0)
                {
                    var_ids.push((id.0, class));
                }
            }
            for &(var, class) in &var_ids {
                let pointwise_class = matches!(class, TypeClass::Pointwise | TypeClass::Spatial);
                let mut bound: Option<PortType> = None;
                for (i, p) in desc.inputs.iter().enumerate() {
                    let pv = match p.ty {
                        PortTypeSpec::Var { id, .. } | PortTypeSpec::Lifted { id, .. } => id.0,
                        PortTypeSpec::Exact(_) => continue,
                    };
                    if pv != var {
                        continue;
                    }
                    let Some(t) = src_types.get(i).copied().flatten() else {
                        continue;
                    };
                    if pointwise_class && !is_pointwise(t) {
                        continue; // control sources promote later
                    }
                    bound = match bound {
                        None => Some(t),
                        Some(b) => match domain_join(b, t) {
                            Some(j) => Some(j),
                            None => Some(b), // reported as a mismatch on that edge below
                        },
                    };
                }
                let t = match bound {
                    Some(t) if class_contains(class, t) => t,
                    _ => class_default(class),
                };
                bindings.push((var, t));
            }
            let resolve = |spec: PortTypeSpec| -> PortType {
                match spec {
                    PortTypeSpec::Exact(t) => t,
                    PortTypeSpec::Var { id, class }
                    | PortTypeSpec::Lifted {
                        id,
                        elem_class: class,
                    } => bindings
                        .iter()
                        .find(|(i, _)| *i == id.0)
                        .map_or(class_default(class), |(_, t)| *t),
                }
            };
            // Input conversions.
            for (i, p) in desc.inputs.iter().enumerate() {
                let mut expect = resolve(p.ty);
                if is_out && i == 0 {
                    expect = iface_type.unwrap_or(expect);
                }
                let Some(src) = src_types.get(i).copied().flatten() else {
                    self.nodes[v].inputs[i] = None;
                    if p.required && !self.nodes[v].disabled {
                        let d = self.node_diag(
                            node_id,
                            Diagnostic::error(
                                "E0103",
                                format!(
                                    "required input {:?} is not connected; node outputs black",
                                    p.key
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
            // Output types.
            let outs: Vec<PortType> = desc
                .outputs
                .iter()
                .map(|p| {
                    if is_in {
                        iface_type.unwrap_or_else(|| resolve(p.ty))
                    } else {
                        resolve(p.ty)
                    }
                })
                .collect();
            self.nodes[v].out_types = outs;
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
        match conversion(src, dst) {
            Conversion::Same => Ok(Conv::Direct),
            Conversion::Rasterize => Ok(Conv::Rasterize),
            Conversion::Promote => {
                let gray = src == PortType::Scalar
                    && matches!(
                        dst,
                        PortType::Color | PortType::Field(_) | PortType::PixelSignal(_)
                    );
                Ok(if gray {
                    Conv::Gray
                } else if is_control(src) && is_pointwise(dst) {
                    Conv::ControlToPixels
                } else {
                    Conv::Direct
                })
            }
            Conversion::Incompatible => Err(Diagnostic::error(
                "E0201",
                format!(
                    "type mismatch: {src} cannot connect to {dst} (no implicit conversion in M0)"
                ),
            )),
        }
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
    fn dce(&mut self) {
        let Some(root) = self.output else { return };
        let mut stack = vec![root];
        while let Some(v) = stack.pop() {
            if self.nodes[v].live {
                continue;
            }
            self.nodes[v].live = true;
            let preds: SmallVec<[usize; 8]> = self.preds(v).collect();
            stack.extend(preds);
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
}

/// Input reference over virtual frame values.
#[derive(Copy, Clone, Debug)]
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
    raster_cache: HashMap<u32, u32>,
    fill_cache: HashMap<ValueRef, u32>,
    n_frames: u32,
    n_controls: usize,
    control_steps: Vec<VStep>,
    render_steps: Vec<VStep>,
    nodes: Vec<NodeSpec>,
    impls: Vec<NodeImpl>,
    kernels: Vec<VmProgram>,
    param_slots: Vec<ParamSlotInfo>,
    slot_ids: Vec<Option<SlotId>>,
    defaults: Vec<f32>,
    derived_len: u32,
    state: Vec<StateDecl>,
    output: Option<u32>,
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
            raster_cache: HashMap::new(),
            fill_cache: HashMap::new(),
            n_frames: 0,
            n_controls: 0,
            control_steps: Vec::new(),
            render_steps: Vec::new(),
            nodes: Vec::new(),
            impls: Vec::new(),
            kernels: Vec::new(),
            param_slots: Vec::new(),
            slot_ids: Vec::new(),
            defaults: Vec::new(),
            derived_len: 0,
            state: Vec::new(),
            output: None,
            diags: Vec::new(),
        }
    }

    fn node_diag(&self, node: NodeId, d: Diagnostic) -> Diagnostic {
        d.with_target(format!("/graphs/{}/nodes/{node}", self.graph_id))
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
            Value::Control(_) | Value::Selection(_) => None,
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
                        Ok(path) => match params.insert(path, meta, doc) {
                            Ok(id) => sid = Some(id),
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
            match ty.build(&req) {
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
                self.selections.push(set);
                let idx = self.selections.len() as u32 - 1;
                for port in 0..out_types.len() {
                    self.values.insert((v, port), Value::Selection(idx));
                }
            }
            Some(BuiltNode::Structural) => {
                if desc.ty == GRAPH_INPUT {
                    // M0 content graphs have nothing feeding interface inputs: black / zero.
                    for (port, t) in out_types.iter().enumerate() {
                        if is_pointwise(*t) {
                            if let Some(f) = self.new_frame() {
                                self.render_steps.push(VStep::Clear { frame: f });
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
            Some(BuiltNode::Kernel(k)) => {
                let derived = k.derived_len();
                let d_start = self.derived_len;
                let mut inputs: SmallVec<[Option<VRef>; 4]> = SmallVec::new();
                let mut bindings: SmallVec<[InputBinding; 4]> = SmallVec::new();
                for i in 0..desc.inputs.len() {
                    let r = input_vref(self, i, false);
                    bindings.push(match r {
                        None => InputBinding::None,
                        Some(VRef::Frame(_)) => InputBinding::Frame,
                        Some(VRef::Ctl(ValueRef::ControlGray(_))) => InputBinding::ControlGray,
                        Some(VRef::Ctl(_)) => InputBinding::Control,
                    });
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
                spec.kind = NodeKind::Cpu;
                imp = NodeImpl::Cpu(c);
                self.render_steps.push(VStep::Cpu {
                    node: slot,
                    inputs,
                    frame_out,
                    controls_out,
                });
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
        self.nodes.push(spec);
        self.impls.push(imp);
    }

    fn finish(mut self, diags_extra: Vec<Diagnostic>) -> CompiledInstance {
        // Schedule: control steps (topological) then render steps (topological, converters
        // right before their consumer).
        let mut vsteps = std::mem::take(&mut self.control_steps);
        vsteps.append(&mut self.render_steps);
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
                VStep::Control { .. } => {}
                VStep::Kernel { inputs, output, .. }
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
            }
        }
        if let Some(o) = self.output
            && (o as usize) < nf
        {
            last[o as usize] = END;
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
                    VStep::Cpu {
                        node,
                        inputs,
                        frame_out,
                        controls_out,
                    } => Step::Cpu {
                        node,
                        inputs: inputs.into_iter().map(|i| i.map(vref)).collect(),
                        frame_out: frame_out.map(fr),
                        controls_out,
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
                });
            }
        }
        let output = if overflow { None } else { self.output.map(fr) };
        if let Some(o) = output {
            steps.push(Step::Sanitize { frame: o });
        }
        let program = GraphProgram {
            graph: self.graph_id,
            instance: self.owner.instance_id(),
            generation: 0,
            pixels: self.pixels,
            steps: steps.into_boxed_slice(),
            nodes: self.nodes.into_boxed_slice(),
            kernels: self.kernels.into_boxed_slice(),
            params: ParamLayout {
                block_len: self.defaults.len() as u32,
                slots: self.param_slots.into_boxed_slice(),
                slot_ids: self.slot_ids.into_boxed_slice(),
                defaults: self.defaults.into_boxed_slice(),
            },
            derived_len: self.derived_len,
            frame_regs: if overflow { 0 } else { n_regs as u16 },
            control_regs: self.n_controls as u16,
            state: self.state.into_boxed_slice(),
            output,
            diagnostics: diags.into(),
        };
        CompiledInstance {
            program,
            impls: self.impls.into_boxed_slice(),
        }
    }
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
