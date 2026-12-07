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

use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::{GraphId, NodeId};
use lux_core::rt::SlotId;
use lux_model::doc::graph::{ErrorPolicy, NodeTypeRef};
use smallvec::SmallVec;

use crate::instance::GraphInstanceId;
use crate::ir::VmProgram;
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

/// The compiled program of one graph instance.
#[derive(Debug)]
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
    pub kernels: Box<[VmProgram]>,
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
    /// Diagnostics.
    pub diagnostics: Arc<[Diagnostic]>,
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
}
