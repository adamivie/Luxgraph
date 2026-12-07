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
        }
    }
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
