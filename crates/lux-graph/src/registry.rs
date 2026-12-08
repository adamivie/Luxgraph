//! Node descriptors and the registry (02 §5.2–5.3).

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{ErrorPolicy, NodeInstance, NodeTypeRef, PortType, PortTypeSpec};
use lux_stage::doc::Stage;
use lux_stage::{CompiledStage, PixelSet};

use crate::node::{ControlNode, CpuNode, KernelNode};
use crate::params::ParamRefs;
use crate::state::StateDesc;

/// Node category (palette grouping, docs).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    /// Generators.
    Generator,
    /// Topology-driven effects.
    Topology,
    /// Filters.
    Filter,
    /// Compositing.
    Composite,
    /// Control-rate.
    Control,
    /// Selection.
    Selection,
    /// Structure (graph input/output, constants).
    Structure,
    /// Spatial fields (`field.*`, 02 §15.2).
    Field,
    /// Converters (`conv.*`, 02 §15.8; also auto-inserted on edges, 02 §3.6).
    Conversion,
    /// Debug and commissioning views (`debug.*`, 02 §15.8).
    Debug,
}

/// Unit of a param (UI, normalised mapping).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Unit {
    /// None.
    #[default]
    None,
    /// Percent.
    Percent,
    /// Seconds.
    Seconds,
    /// Beats.
    Beats,
    /// Hertz.
    Hz,
    /// Degrees.
    Degrees,
    /// Stage metres.
    StageMeters,
}

/// Param kind with range and default (02 §5.2, M0 subset).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ParamKind {
    /// Float.
    Float {
        /// Min.
        min: f32,
        /// Max.
        max: f32,
        /// Default.
        default: f32,
        /// Unit.
        unit: Unit,
    },
    /// Integer.
    Int {
        /// Min.
        min: i32,
        /// Max.
        max: i32,
        /// Default.
        default: i32,
    },
    /// Boolean.
    Bool {
        /// Default.
        default: bool,
    },
    /// Enum of `(key, label)` options.
    Enum {
        /// Options.
        options: &'static [(&'static str, &'static str)],
        /// Default index.
        default: u32,
    },
    /// Linear colour.
    Color {
        /// Default.
        default: LinColor,
    },
    /// `n`-vector.
    Vec {
        /// Components (2..=4).
        n: u8,
        /// Default.
        default: [f32; 4],
        /// Unit.
        unit: Unit,
    },
    /// Random seed (u32).
    Seed,
    /// Selection query text (structural, compile-rate).
    Selection,
    /// Free text (structural, compile-rate), e.g. a tag pattern.
    Text {
        /// Default.
        default: &'static str,
    },
}

impl ParamKind {
    /// Number of `f32` slots in the `ParamBlock` (Color = 4: RGBW; alpha is not live in M0).
    #[must_use]
    pub fn slot_len(&self) -> u32 {
        match self {
            Self::Float { .. } | Self::Int { .. } | Self::Bool { .. } | Self::Enum { .. } => 1,
            Self::Seed => 1,
            Self::Color { .. } => 4,
            Self::Vec { n, .. } => u32::from(*n),
            Self::Selection | Self::Text { .. } => 0,
        }
    }

    /// True for params that change the program structure (recompile on edit).
    #[must_use]
    pub fn is_structural(&self) -> bool {
        matches!(self, Self::Selection | Self::Text { .. })
    }

    /// Port type of the param when used as a param input port (02 §3.7); `None` for
    /// compile-rate kinds that cannot be wired.
    #[must_use]
    pub fn port_type(&self) -> Option<PortType> {
        match self {
            Self::Float { .. } | Self::Int { .. } | Self::Bool { .. } | Self::Enum { .. } => {
                Some(PortType::Scalar)
            }
            Self::Color { .. } => Some(PortType::Color),
            Self::Vec { n: 2, .. } => Some(PortType::Vec2),
            Self::Vec { n: 3, .. } => Some(PortType::Vec3),
            Self::Vec { .. } => Some(PortType::Vec4),
            Self::Seed | Self::Selection | Self::Text { .. } => None,
        }
    }
}

/// Port declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct PortDescriptor {
    /// Key.
    pub key: &'static str,
    /// Label.
    pub label: &'static str,
    /// Type.
    pub ty: PortTypeSpec,
    /// Required (inputs).
    pub required: bool,
}

/// How a param's slider maps to its value (UI only; exported as `ui.curve`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ParamCurve {
    /// Linear.
    #[default]
    Linear,
    /// Logarithmic (fine control near the low end).
    Log,
    /// Exponential (fine control near the high end).
    Exp,
}

impl ParamCurve {
    /// Lowercase name (`linear`, `log`, `exp`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Log => "log",
            Self::Exp => "exp",
        }
    }
}

/// UI hints of a param (02 §10.3 `curve(...)`); they never affect evaluation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParamUi {
    /// Slider mapping.
    pub curve: ParamCurve,
}

impl ParamUi {
    /// Linear slider (the default of every built-in param).
    pub const DEFAULT: Self = Self {
        curve: ParamCurve::Linear,
    };
}

/// Param declaration.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamDescriptor {
    /// Key.
    pub key: &'static str,
    /// Label.
    pub label: &'static str,
    /// Kind.
    pub kind: ParamKind,
    /// Modulatable / live (gets a 01 slot).
    pub modulatable: bool,
    /// Docs.
    pub doc: &'static str,
    /// UI hints.
    pub ui: ParamUi,
}

/// Static description of a node type.
#[derive(Clone, Debug)]
pub struct NodeDescriptor {
    /// Type ref, e.g. `lux.gen.solid@1`.
    pub ty: &'static str,
    /// Category.
    pub category: Category,
    /// Label.
    pub label: &'static str,
    /// Markdown docs.
    pub doc: &'static str,
    /// Inputs.
    pub inputs: Cow<'static, [PortDescriptor]>,
    /// Outputs.
    pub outputs: Cow<'static, [PortDescriptor]>,
    /// Params.
    pub params: Cow<'static, [ParamDescriptor]>,
    /// Default error policy.
    pub default_on_error: ErrorPolicy,
    /// Deterministic given inputs/params/state/time/seed.
    pub deterministic: bool,
}

impl NodeDescriptor {
    /// Input port index by key.
    #[must_use]
    pub fn input(&self, key: &str) -> Option<usize> {
        self.inputs.iter().position(|p| p.key == key)
    }

    /// Output port index by key.
    #[must_use]
    pub fn output(&self, key: &str) -> Option<usize> {
        self.outputs.iter().position(|p| p.key == key)
    }

    /// Param index by key.
    #[must_use]
    pub fn param(&self, key: &str) -> Option<usize> {
        self.params.iter().position(|p| p.key == key)
    }
}

/// What the compiler hands to [`NodeType::build`].
#[derive(Debug)]
pub struct BuildRequest<'a> {
    /// The document node.
    pub instance: &'a NodeInstance,
    /// Resolved input types (descriptor order; `None` = unconnected).
    pub inputs: &'a [Option<PortType>],
    /// Resolved output types.
    pub outputs: &'a [PortType],
    /// Resolved params (document values or defaults, decoded and clamped).
    pub params: &'a ParamRefs,
    /// Compile-time selections arriving on `Selection` inputs (descriptor order).
    pub selections: &'a [Option<&'a PixelSet>],
    /// Compiled stage (pixel counts, PixelTable).
    pub stage: &'a CompiledStage,
    /// Stage document (selection queries resolve names and tags against it).
    pub doc_stage: &'a Stage,
    /// Node seed (graph seed mixed with the node id).
    pub seed: u64,
}

/// Compiler-executed built-in operations (no node object on Render).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuiltinOp {
    /// `comp.blend`: copy input `a` into the output, then composite input `b` onto it with
    /// `lux-render::blend` using the node's `mode` and `opacity` params.
    Blend,
}

/// Built node implementation (moved to Render through `ShowSwap`).
#[non_exhaustive]
pub enum BuiltNode {
    /// Pixel-IR kernel node (lowered to VM bytecode by the compiler).
    Kernel(Box<dyn KernelNode>),
    /// Explicit CPU node.
    Cpu(Box<dyn CpuNode>),
    /// Control-rate node.
    Control(Box<dyn ControlNode>),
    /// Built-in operation executed by the runtime.
    Builtin(BuiltinOp),
    /// Compile-rate selection value (constant-folded, 02 §6.6).
    Selection(PixelSet),
    /// Handled by the compiler itself (graph input/output).
    Structural,
    /// A user shader that is not a pixel kernel (Image flavour render pass, 02 §10.1).
    Shader(crate::shader::ShaderBuilt),
}

impl std::fmt::Debug for BuiltNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Kernel(_) => f.write_str("Kernel(..)"),
            Self::Cpu(_) => f.write_str("Cpu(..)"),
            Self::Control(_) => f.write_str("Control(..)"),
            Self::Builtin(op) => write!(f, "Builtin({op:?})"),
            Self::Selection(s) => write!(f, "Selection({} px)", s.len()),
            Self::Structural => f.write_str("Structural"),
            Self::Shader(s) => write!(f, "Shader({s:?})"),
        }
    }
}

/// Backends a node type can execute on (02 §6.9 backend selection).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct BackendSet {
    /// Runs on the CPU backend (VM / CPU node).
    pub cpu: bool,
    /// Runs on the GPU backend.
    pub gpu: bool,
}

impl BackendSet {
    /// Every backend (all built-in nodes).
    pub const ALL: Self = Self {
        cpu: true,
        gpu: true,
    };
    /// GPU only (WGSL shader nodes).
    pub const GPU: Self = Self {
        cpu: false,
        gpu: true,
    };

    /// True if `backend` is in the set.
    #[must_use]
    pub const fn contains(self, backend: crate::caps::BackendKind) -> bool {
        match backend {
            crate::caps::BackendKind::Cpu => self.cpu,
            crate::caps::BackendKind::Gpu => self.gpu,
        }
    }

    /// Names (`"cpu"`, `"gpu"`) for descriptor export.
    #[must_use]
    pub fn names(self) -> Vec<&'static str> {
        let mut v = Vec::with_capacity(2);
        if self.cpu {
            v.push("cpu");
        }
        if self.gpu {
            v.push("gpu");
        }
        v
    }
}

/// Inputs of [`NodeType::check`]: diagnostics a type can report about a node without
/// compiling (`graph.diagnostics` of graphs that are not playing, 02 §19).
#[derive(Copy, Clone, Debug)]
pub struct CheckCx<'a> {
    /// The document node.
    pub instance: &'a NodeInstance,
    /// Backend the engine currently compiles for.
    pub backend: crate::caps::BackendKind,
}

/// A node type (02 §5.3).
pub trait NodeType: Send + Sync + 'static {
    /// Static descriptor.
    fn descriptor(&self) -> &NodeDescriptor;

    /// Builds an implementation for the resolved types (compile thread; may allocate).
    ///
    /// # Errors
    /// A [`Diagnostic`] that disables the node (rendered black).
    fn build(&self, req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic>;

    /// State declaration (None = stateless). Called once per built instance.
    fn state_desc(&self) -> Option<StateDesc> {
        None
    }

    /// Backends this type executes on. A node whose type lacks the compile's backend is
    /// disabled with `E0501` (black output, 02 §6.9).
    fn backends(&self) -> BackendSet {
        BackendSet::ALL
    }

    /// Static diagnostics of a node of this type (no compile, no stage): reported by
    /// `graph.diagnostics` for graphs that are not playing. Targets are filled by the caller.
    fn check(&self, cx: &CheckCx<'_>) -> Vec<Diagnostic> {
        let _ = cx;
        Vec::new()
    }
}

/// Registers a node type built by a constructor expression:
/// `register_node!(registry, SolidType)`.
#[macro_export]
macro_rules! register_node {
    ($registry:expr, $ty:expr) => {
        $registry.register(::std::sync::Arc::new($ty))
    };
}

/// Registry of node types by [`NodeTypeRef`].
#[derive(Clone, Default)]
pub struct NodeRegistry {
    types: HashMap<NodeTypeRef, Arc<dyn NodeType>>,
}

impl std::fmt::Debug for NodeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.types.keys()).finish()
    }
}

impl NodeRegistry {
    /// Empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry with all built-in M0 nodes.
    #[must_use]
    pub fn builtin() -> Self {
        let mut r = Self::new();
        crate::nodes::register_builtin(&mut r);
        r
    }

    /// Registers a type under its descriptor's `ty`; returns the previous entry if replaced.
    pub fn register(&mut self, ty: Arc<dyn NodeType>) -> Option<Arc<dyn NodeType>> {
        let key = NodeTypeRef(ty.descriptor().ty.into());
        self.types.insert(key, ty)
    }

    /// This registry plus the shader node types of `graph` (02 §10): `user.shader:` nodes
    /// whose `source` reflects to their type. Borrowed when the graph has no new shader types.
    /// The diagnostics are the `E0701`s of shader nodes that do not reflect (they stay unknown
    /// types and render black).
    #[must_use]
    pub fn with_shader_nodes(
        &self,
        graph: &lux_model::doc::graph::Graph,
    ) -> (Cow<'_, Self>, Vec<Diagnostic>) {
        let has_new = graph.nodes.values().any(|n| {
            n.ty.0
                .starts_with(lux_model::doc::graph::SHADER_TYPE_PREFIX)
                && !self.types.contains_key(&n.ty)
        });
        if !has_new {
            return (Cow::Borrowed(self), Vec::new());
        }
        let (types, diags) = crate::shader_node::shader_types_of(graph);
        let mut reg = self.clone();
        for t in types {
            reg.register(t);
        }
        (Cow::Owned(reg), diags)
    }

    /// Looks up a type.
    #[must_use]
    pub fn get(&self, ty: &NodeTypeRef) -> Option<&Arc<dyn NodeType>> {
        self.types.get(ty)
    }

    /// Number of registered types.
    #[must_use]
    pub fn len(&self) -> usize {
        self.types.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.types.is_empty()
    }

    /// Iterates descriptors (unordered).
    pub fn descriptors(&self) -> impl Iterator<Item = &NodeDescriptor> {
        self.types.values().map(|t| t.descriptor())
    }
}

/// JSON form of one param kind (descriptor export, 02-20).
fn kind_json(k: &ParamKind) -> serde_json::Value {
    use serde_json::json;
    match k {
        ParamKind::Float {
            min,
            max,
            default,
            unit,
        } => {
            json!({"kind": "float", "min": min, "max": max, "default": default, "unit": format!("{unit:?}")})
        }
        ParamKind::Int { min, max, default } => {
            json!({"kind": "int", "min": min, "max": max, "default": default})
        }
        ParamKind::Bool { default } => json!({"kind": "bool", "default": default}),
        ParamKind::Enum { options, default } => json!({
            "kind": "enum",
            "options": options.iter().map(|(k, l)| json!({"key": k, "label": l})).collect::<Vec<_>>(),
            "default": default,
        }),
        ParamKind::Color { default } => {
            json!({"kind": "color", "default": default.to_rgbw(), "alpha": default.a})
        }
        ParamKind::Vec { n, default, unit } => {
            json!({"kind": "vec", "n": n, "default": default, "unit": format!("{unit:?}")})
        }
        ParamKind::Seed => json!({"kind": "seed"}),
        ParamKind::Selection => json!({"kind": "selection"}),
        ParamKind::Text { default } => json!({"kind": "text", "default": default}),
    }
}

fn port_json(p: &PortDescriptor) -> serde_json::Value {
    serde_json::json!({
        "key": p.key,
        "label": p.label,
        "type": serde_json::to_value(p.ty).unwrap_or(serde_json::Value::Null),
        "required": p.required,
    })
}

/// JSON form of one node type's descriptor (02-20 descriptor export; also `graph.node_types`).
#[must_use]
pub fn descriptor_json(t: &dyn NodeType) -> serde_json::Value {
    let d = t.descriptor();
    serde_json::json!({
        "ty": d.ty,
        "category": format!("{:?}", d.category),
        "label": d.label,
        "doc": d.doc,
        "deterministic": d.deterministic,
        "backends": t.backends().names(),
        "inputs": d.inputs.iter().map(port_json).collect::<Vec<_>>(),
        "outputs": d.outputs.iter().map(port_json).collect::<Vec<_>>(),
        "params": d.params.iter().map(|p| serde_json::json!({
            "key": p.key,
            "label": p.label,
            "modulatable": p.modulatable,
            "doc": p.doc,
            "spec": kind_json(&p.kind),
            "ui": {"curve": p.ui.curve.name()},
        })).collect::<Vec<_>>(),
    })
}

/// Every descriptor of `registry` as JSON, sorted by type ref (02-20): the source of the
/// editor's node palette, param inspectors (ranges, units, docs) and the generated TS types.
#[must_use]
pub fn export_descriptors(registry: &NodeRegistry) -> serde_json::Value {
    let mut ts: Vec<&Arc<dyn NodeType>> = registry.types.values().collect();
    ts.sort_by_key(|t| t.descriptor().ty);
    serde_json::Value::Array(ts.into_iter().map(|t| descriptor_json(&**t)).collect())
}

/// `apps/studio/src/gen/nodes.ts` (02-20, 07): TypeScript types of the descriptor export plus
/// the descriptors of `registry` as a typed constant, sorted by type ref. Regenerated by
/// `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated` (staleness-checked there).
#[must_use]
pub fn descriptors_ts(registry: &NodeRegistry) -> String {
    use std::fmt::Write as _;
    let v = export_descriptors(registry);
    let ds = v.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut s = String::from(
        "// Generated from the node registry (`lux_graph::registry::descriptors_ts`); do not edit.\n\
         // Regenerate with `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`.\n\n\
         /** Node category (02 §5.3). */\n\
         export type NodeCategory =\n\
         \t| 'Generator'\n\t| 'Topology'\n\t| 'Filter'\n\t| 'Composite'\n\t| 'Control'\n\
         \t| 'Selection'\n\t| 'Structure'\n\t| 'Field'\n\t| 'Conversion'\n\t| 'Debug';\n\n\
         /** Port declaration; `type` is a `PortTypeSpec` (02 §3). */\n\
         export interface PortDescriptor {\n\tkey: string;\n\tlabel: string;\n\
         \ttype: unknown;\n\trequired: boolean;\n}\n\n\
         /** Param kind with its range and default (02 §5.3). */\n\
         export type ParamSpec =\n\
         \t| { kind: 'float'; min: number; max: number; default: number; unit: string }\n\
         \t| { kind: 'int'; min: number; max: number; default: number }\n\
         \t| { kind: 'bool'; default: boolean }\n\
         \t| { kind: 'enum'; options: { key: string; label: string }[]; default: number }\n\
         \t| { kind: 'color'; default: number[]; alpha: number }\n\
         \t| { kind: 'vec'; n: number; default: number[]; unit: string }\n\
         \t| { kind: 'seed' }\n\t| { kind: 'selection' }\n\
         \t| { kind: 'text'; default: string };\n\n\
         /** UI hints of a param (`curve` maps the slider). */\n\
         export interface ParamUi {\n\tcurve: 'linear' | 'log' | 'exp';\n}\n\n\
         /** Param declaration. */\n\
         export interface ParamDescriptor {\n\tkey: string;\n\tlabel: string;\n\
         \tmodulatable: boolean;\n\tdoc: string;\n\tspec: ParamSpec;\n\tui: ParamUi;\n}\n\n\
         /** Static description of a node type. */\n\
         export interface NodeDescriptor {\n\tty: string;\n\tcategory: NodeCategory;\n\
         \tlabel: string;\n\tdoc: string;\n\tdeterministic: boolean;\n\
         \tbackends: ('cpu' | 'gpu')[];\n\
         \tinputs: PortDescriptor[];\n\toutputs: PortDescriptor[];\n\
         \tparams: ParamDescriptor[];\n}\n\n",
    );
    s.push_str("/** Type refs of the built-in node types. */\nexport type BuiltinNodeType =");
    for d in ds {
        let ty = d["ty"].as_str().unwrap_or_default();
        let _ = write!(s, "\n\t| {}", serde_json::Value::from(ty));
    }
    s.push_str(";\n\n/** Descriptors of the built-in node types, sorted by type ref. */\n");
    s.push_str("export const NODE_DESCRIPTORS: readonly NodeDescriptor[] = [\n");
    for d in ds {
        let _ = writeln!(s, "\t{d},");
    }
    s.push_str("];\n");
    s
}

#[cfg(test)]
mod export_tests {
    use super::*;

    #[test]
    fn descriptor_export_is_complete_and_sorted() {
        let reg = NodeRegistry::builtin();
        let v = export_descriptors(&reg);
        let arr = v.as_array().map(Vec::as_slice).unwrap_or_default();
        assert_eq!(arr.len(), reg.len());
        let tys: Vec<&str> = arr.iter().filter_map(|d| d["ty"].as_str()).collect();
        let mut sorted = tys.clone();
        sorted.sort_unstable();
        assert_eq!(tys, sorted);
        let solid = arr.iter().find(|d| d["ty"] == "lux.gen.solid@1");
        assert!(solid.is_some_and(
            |d| d["outputs"][0]["type"].is_object() || d["outputs"][0]["type"].is_string()
        ));
        // Every float param exports a range.
        for d in arr {
            for p in d["params"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if p["spec"]["kind"] == "float" {
                    assert!(
                        p["spec"]["min"].is_number() && p["spec"]["max"].is_number(),
                        "{p}"
                    );
                }
            }
        }
    }
}
