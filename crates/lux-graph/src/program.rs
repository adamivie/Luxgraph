//! Compiled graph programs (02 §8.1). Immutable, shared via `Arc` in `CompiledShow.graphs`.
//!
//! The step encoding below is the M0 contract between the compiler (this crate) and the CPU
//! backend (`lux-render`). Values live in two register files of a `GraphRuntime`:
//! * **frame registers** — preallocated per-pixel buffers (linear-scan allocated, 02 §6.13);
//!   every Frame/Field/PixelSignal value is materialised in one (fusion off);
//! * **control registers** — `[f32; 4]` control values (Scalar in `[0]`, Color as RGBW).
//!
//! Before a node's step runs, the runtime composes that node's params into the instance's
//! param block (02 §3.7: `slots[id].smoothed` → in-graph wire → clamp).
//!
//! M1d additions: fused kernels ([`Step::FusedKernel`], one VM program for several kernel
//! nodes, 02 §6.11), Texels-domain kernels writing textures ([`Step::TexelKernel`]), texture
//! registers ([`GraphProgram::textures`]), feedback pairs ([`Step::FeedbackRead`] /
//! [`Step::FeedbackWrite`], 02 §6.7), Effect-graph inputs ([`Step::InputFrame`]), preview taps
//! ([`GraphProgram::taps`]) and the backend-neutral [`RenderPlan`] / [`ResolvedTypes`] kept
//! with the program for the GPU executor and `graph.types`.

use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::{GraphId, NodeId};
use lux_core::rt::SlotId;
use lux_model::doc::graph::{ErrorPolicy, NodeTypeRef};
use smallvec::SmallVec;

use crate::infer::ResolvedTypes;
use crate::instance::GraphInstanceId;
use crate::ir::VmProgram;
use crate::plan::RenderPlan;
use crate::registry::{BuiltinOp, ParamKind};
use crate::state::{StateDecl, StateInit, StateKey};

/// A value location in a running program.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ValueRef {
    /// Frame register.
    Frame(u16),
    /// Control register.
    Control(u16),
    /// Control register holding a Scalar, read as a grey colour (`[v, v, v, 0]`).
    ControlGray(u16),
    /// Texture register ([`GraphProgram::textures`]).
    Texture(u16),
}

/// One scheduled step (02 §6.12, M0 subset).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Step {
    /// Control-rate node evaluation.
    Control {
        /// Node slot (index into [`GraphProgram::nodes`]).
        node: u16,
        /// Inputs in descriptor order (`None` = unconnected → zero).
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        /// Output control registers in descriptor order.
        outputs: SmallVec<[u16; 4]>,
    },
    /// Kernel node: `prepare` (control part) then the VM program over all pixels.
    Kernel {
        /// Node slot.
        node: u16,
        /// Index into [`GraphProgram::kernels`].
        kernel: u16,
        /// Inputs in descriptor order (frame or control registers).
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        /// Output frame register.
        output: u16,
    },
    /// Explicit CPU node.
    Cpu {
        /// Node slot.
        node: u16,
        /// Inputs in descriptor order.
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        /// Frame output register (first Frame-typed output), if any.
        frame_out: Option<u16>,
        /// Control output registers (in control-output order).
        controls_out: SmallVec<[u16; 2]>,
        /// The node's GPU lowering ([`crate::node::CpuNode::gpu_lowering`]): on the GPU
        /// backend the step is a node-encoded GPU pass (its control part, `prepare`, runs on
        /// the CPU), not a CPU-partition step plus upload.
        gpu: Option<Arc<crate::node::GpuLowering>>,
    },
    /// Built-in operation (`comp.blend`).
    Builtin {
        /// Node slot.
        node: u16,
        /// Operation.
        op: BuiltinOp,
        /// Frame inputs (`None` = transparent black).
        inputs: SmallVec<[Option<u16>; 2]>,
        /// Output frame register.
        output: u16,
    },
    /// Auto-inserted `Rasterize` converter: materialised Field/PixelSignal → Frame over the
    /// graph domain (M0: all pixels, so a plane copy).
    Rasterize {
        /// Source frame register.
        src: u16,
        /// Destination frame register.
        dst: u16,
    },
    /// Broadcast a control colour into a frame register (Color/Scalar promoted to a field for
    /// a non-kernel consumer).
    Fill {
        /// Source control value.
        src: ValueRef,
        /// Destination frame register.
        dst: u16,
    },
    /// Clear a frame register to transparent black.
    Clear {
        /// Register.
        frame: u16,
    },
    /// Output sanitize epilogue (02 §3.8): NaN → 0, clamp to `[0, FRAME_MAX]`, α to `[0, 1]`.
    Sanitize {
        /// Register.
        frame: u16,
    },
    /// Fused kernel (02 §6.11): several kernel nodes lowered into one VM program. Every
    /// member's params are composed, the `prepare` list runs each node's control part (a node
    /// inlined into several kernels prepares exactly once, in its first kernel), then the VM
    /// runs over all pixels.
    FusedKernel {
        /// Index into [`GraphProgram::kernels`].
        kernel: u16,
        /// Member node slots in topological order (fault isolation: any faulted member
        /// blacks out the kernel's output).
        members: SmallVec<[u16; 8]>,
        /// Members whose `prepare` runs in this step.
        prepare: SmallVec<[u16; 8]>,
        /// Kernel input ports (frames, controls, textures).
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        /// Output frame register.
        output: u16,
        /// Member whose per-pixel state the kernel reads/writes (at most one per kernel).
        state_node: Option<u16>,
    },
    /// Texels-domain kernel (02 §7.1): evaluates a fused field over the texel grid of a
    /// texture register (`FieldToTex`), then refreshes its mip chain.
    TexelKernel {
        /// Index into [`GraphProgram::kernels`].
        kernel: u16,
        /// Member node slots (see [`Step::FusedKernel`]).
        members: SmallVec<[u16; 8]>,
        /// Members whose `prepare` runs in this step.
        prepare: SmallVec<[u16; 8]>,
        /// Kernel input ports (controls and textures; frames are not texel-evaluable).
        inputs: SmallVec<[Option<ValueRef>; 4]>,
        /// Destination texture register.
        texture: u16,
    },
    /// Feedback read half (02 §6.7): copy last frame's value from the pair's persistent state
    /// (5 planes) into a frame register. Runs before anything reads it.
    FeedbackRead {
        /// Program-local state index of the pair's buffer.
        state: u32,
        /// Destination frame register.
        dst: u16,
    },
    /// Feedback write half: store a frame into the pair's state for the next frame. Always at
    /// the end of the program (after every read).
    FeedbackWrite {
        /// Program-local state index of the pair's buffer.
        state: u32,
        /// Source frame register (`None` = unconnected: writes black).
        src: Option<u16>,
    },
    /// Effect-graph input (02 §4.1 `GraphKind::Effect`): copy external input `index` (e.g. the
    /// insert's dry signal) into a frame register; black when the caller passes none.
    InputFrame {
        /// External input index ([`GraphProgram::inputs`]).
        index: u16,
        /// Destination frame register.
        dst: u16,
    },
    /// Image-flavour user shader (02 §10.1): one render pass of the node's rewritten module
    /// into texture register `texture` (level 0, then its mips are regenerated). GPU only:
    /// the CPU runtime writes a transparent texture.
    ShaderImage {
        /// Node slot (its `NodeImpl` is structural; the template lives in `shader`).
        node: u16,
        /// Index into [`GraphProgram::shaders`].
        shader: u16,
        /// Texture registers bound to the template's texture inputs (`None` = unconnected:
        /// a 1×1 transparent dummy).
        inputs: SmallVec<[Option<u16>; 2]>,
        /// Destination texture register.
        texture: u16,
        /// Absolute param block range `[start, end)` of the shader's user params.
        params: (u32, u32),
    },
}

/// Runtime kind of a node slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// Kernel node (has a `KernelNode` impl for `prepare`).
    Kernel,
    /// Explicit CPU node.
    Cpu,
    /// Control node.
    Control,
    /// Built-in op or compiler-handled node (no impl object).
    Structural,
}

/// Per node slot metadata.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeSpec {
    /// Document node id (derived id for converters).
    pub id: NodeId,
    /// Type.
    pub ty: NodeTypeRef,
    /// Kind.
    pub kind: NodeKind,
    /// Error policy (M0 runtime applies Black for every policy).
    pub on_error: ErrorPolicy,
    /// Param slots `[start, end)` in [`ParamLayout::slots`].
    pub params: (u32, u32),
    /// Param block range `[start, end)`.
    pub block: (u32, u32),
    /// Derived uniform range `[start, end)`.
    pub derived: (u32, u32),
    /// Program-local index of the node's custom state object.
    pub custom_state: Option<u32>,
    /// Program-local index of the node's per-pixel state buffer.
    pub pixel_state: Option<u32>,
    /// Elements per pixel of the per-pixel state.
    pub pixel_state_elems: u32,
    /// Node seed (graph seed mixed with the node id).
    pub seed: u64,
}

/// Per param-slot info (02 §8.1 `ParamLayout`).
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSlotInfo {
    /// Node slot.
    pub node: u16,
    /// Param key.
    pub key: smol_str::SmolStr,
    /// Kind (range, rounding).
    pub kind: ParamKind,
    /// Offset in the param block.
    pub offset: u32,
    /// Length (f32 count, 1..=4).
    pub len: u32,
    /// In-graph wire driving this param (replaces the slot base value).
    pub wired_from: Option<ValueRef>,
}

/// Param layout of a program. `slot_ids[i]` is the 01 `SlotId` feeding param slot `i`
/// (errata E6); composition is `slots[id].smoothed` → wiring → (ModBlock, M2) → clamp.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamLayout {
    /// Total f32 count of the param block.
    pub block_len: u32,
    /// Per param slot.
    pub slots: Box<[ParamSlotInfo]>,
    /// Per param slot: the live 01 slot (`None` for compile-time constants).
    pub slot_ids: Box<[Option<SlotId>]>,
    /// Compile-time values of the whole block (used where no live slot exists).
    pub defaults: Box<[f32]>,
}

/// A texture register of a program (02 §6.13 `ResourceDesc::Texture`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextureDesc {
    /// Width in texels.
    pub w: u32,
    /// Height in texels.
    pub h: u32,
    /// Keeps a mip chain (sampled with LOD by `Project`).
    pub mips: bool,
}

/// A preview tap compiled into the program (`node_tap`, 01-10): the tapped output stays
/// materialized and live until the end of the program (fusion rule M1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramTap {
    /// Document node (derived id for nodes inside subgraphs).
    pub node: NodeId,
    /// Output port key.
    pub port: smol_str::SmolStr,
    /// Where the value lives after `eval`.
    pub value: ValueRef,
}

/// The compiled program of one graph instance. Cloning is cheap (VM programs, plan and types
/// are shared), which per-graph compile reuse uses to rebind param slots.
#[derive(Clone, Debug)]
pub struct GraphProgram {
    /// Source graph.
    pub graph: GraphId,
    /// Instance identity (`hash(GraphOwner)`).
    pub instance: GraphInstanceId,
    /// Compile generation.
    pub generation: u64,
    /// Pixel count the program was compiled for (masks, state buffers).
    pub pixels: u32,
    /// Steps in schedule order.
    pub steps: Box<[Step]>,
    /// Node slots.
    pub nodes: Box<[NodeSpec]>,
    /// VM programs of kernel steps.
    pub kernels: Arc<[VmProgram]>,
    /// Param layout.
    pub params: ParamLayout,
    /// Derived uniform count.
    pub derived_len: u32,
    /// Frame registers needed.
    pub frame_regs: u16,
    /// Control registers needed.
    pub control_regs: u16,
    /// State objects declared by this program (program-local index).
    pub state: Box<[StateDecl]>,
    /// Register holding the `out` Frame (`None` → black).
    pub output: Option<u16>,
    /// Texture registers.
    pub textures: Box<[TextureDesc]>,
    /// Texel-domain pixel tables, one per texture register (texel centres through the inverse
    /// canvas projection; [`Step::TexelKernel`] runs its VM program over them).
    pub texel_tables: Box<[Arc<lux_stage::PixelTable>]>,
    /// External inputs of an Effect graph, by interface key ([`Step::InputFrame`]).
    pub inputs: Box<[smol_str::SmolStr]>,
    /// Compiled preview taps.
    pub taps: Box<[ProgramTap]>,
    /// Backend-neutral schedule + resources (CPU and GPU executors, 02 §6.12–6.13).
    pub plan: Arc<RenderPlan>,
    /// Inferred port types (the compiler's one inference; retained for `graph.types`).
    pub types: Arc<ResolvedTypes>,
    /// What the fold phase did (02 §6.6, `graph.explain`).
    pub fold: crate::fold::FoldReport,
    /// Diagnostics.
    pub diagnostics: Arc<[Diagnostic]>,
    /// Kernel indices whose program calls a user shader ([`crate::ir::Op::ShaderCall`]):
    /// they only execute on the GPU; the CPU runtime writes black instead of running the VM.
    pub gpu_only: Box<[u16]>,
    /// Image-flavour shader nodes of the program ([`Step::ShaderImage`] `shader`).
    pub shaders: Box<[crate::shader::ImageShaderNode]>,
}

impl GraphProgram {
    /// The program's state keys and constructors, in program-local order, for
    /// [`plan_states`](crate::state::plan_states).
    pub fn state_entries(&self) -> impl Iterator<Item = (StateKey, StateInit)> + '_ {
        self.state.iter().map(|d| (d.key(self.instance), d.init))
    }

    /// True if any diagnostic is an error.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        lux_core::diag::has_errors(&self.diagnostics)
    }

    /// The tap of `(node, port)`, if compiled in.
    #[must_use]
    pub fn tap(&self, node: NodeId, port: &str) -> Option<&ProgramTap> {
        self.taps.iter().find(|t| t.node == node && t.port == port)
    }

    /// A copy of this program whose live params are fed by `slot_ids` (per-graph compile
    /// reuse after the show's param table was rebuilt, 02 §6.15). Cheap: kernels, plan and
    /// types are shared.
    #[must_use]
    pub fn with_slot_ids(&self, slot_ids: Box<[Option<SlotId>]>) -> Self {
        let mut p = self.clone();
        p.params.slot_ids = slot_ids;
        p
    }
}
