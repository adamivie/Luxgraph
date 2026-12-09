//! Node SDK traits (02 §8.4), M0 subset: Pixel-IR kernel nodes, explicit CPU nodes and
//! control-rate nodes. (GPU nodes arrive with the GPU backend.)
//!
//! **RT contract C1–C7 (02 §8.4):** `process`/`eval`/`prepare` run on the Render thread (or its
//! rayon pool) and must not allocate, free, lock, block or do I/O; must write every domain pixel;
//! must be deterministic; use clamped `dt`; tolerate empty domains. Every call runs under
//! `catch_unwind`; a panic quarantines the node (Black policy) for the rest of the epoch.

use lux_core::Diagnostic;

use crate::context::{EvalCtx, FrameMut, FrameRef};
use crate::ir::IrBuilder;
use crate::params::ParamRefs;
use crate::state::NodeState;

/// Control-rate value in the uniform `[f32; 4]` encoding.
pub type ControlValue = [f32; 4];

/// Inputs/outputs of a CPU node for one evaluation.
#[derive(Debug)]
pub struct CpuIo<'a> {
    /// Frame inputs in descriptor order (`None` = unconnected optional input).
    pub frames_in: &'a [Option<FrameRef<'a>>],
    /// Control inputs in descriptor order.
    pub controls_in: &'a [ControlValue],
    /// Frame output (`None` for nodes without a Frame output).
    pub frame_out: Option<FrameMut<'a>>,
    /// Control outputs.
    pub controls_out: &'a mut [ControlValue],
    /// The node's per-pixel state buffer (`StateDesc::per_pixel_elems` floats per pixel,
    /// slot `SLOT_PIXELS`; `None` when the node declares none). Like kernel state it is carried
    /// across recompiles and follows its pixels through a `PixelRemap` (02 §8.5).
    pub pixel_state: Option<&'a mut [f32]>,
}

/// GPU lowering of an explicit CPU node (02 §15.0 `G/C`): the data a built-in GPU pass of the
/// engine needs to run the node's pixel work on the device instead of in the CPU partition of
/// a GPU instance (`I01-GPU-FALLBACK`). Produced once at build ([`CpuNode::gpu_lowering`]); the
/// per-frame control part runs on the CPU ([`CpuNode::prepare`], derived values).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum GpuLowering {
    /// `gen.fire`: per-strand heat diffusion ([`crate::nodes::fire::FireGpu`]).
    Fire(crate::nodes::fire::FireGpu),
}

/// Inputs/outputs of a control node.
#[derive(Debug)]
pub struct ControlIo<'a> {
    /// Inputs.
    pub inputs: &'a [ControlValue],
    /// Outputs.
    pub outputs: &'a mut [ControlValue],
}

/// Error from a node evaluation (static data only: no allocation on the RT thread).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeError {
    /// Bad input.
    BadInput(&'static str),
    /// Resource missing.
    ResourceUnavailable,
    /// Timed out.
    Timeout,
    /// Internal error code.
    Internal(u32),
}

/// Lifecycle events delivered to nodes (02 §8.4, errata E10).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeEvent {
    /// The owning clip launched.
    ClipLaunch,
    /// The owning clip retriggered.
    ClipRetrigger,
    /// The owning clip stopped.
    ClipStop,
    /// Time discontinuity.
    Discontinuity,
    /// PixelTable topology changed.
    PixelTableChanged,
}

/// Pointwise kernel node (02 §8.4 `KernelNode`): contributes Pixel IR that the compiler lowers
/// to CPU VM bytecode, plus an optional per-frame control part computing derived uniforms
/// (phase accumulators, frame salts).
///
/// `lower` runs on the compile thread (may allocate). The object is then moved to Render and
/// `prepare` is called once per frame before the kernel runs (RT contract applies).
pub trait KernelNode: Send + 'static {
    /// Number of derived uniform slots written by [`prepare`](Self::prepare).
    fn derived_len(&self) -> u32 {
        0
    }

    /// Builds the node's Pixel IR: reads inputs/params/attributes through `b` and must call
    /// [`IrBuilder::output`].
    ///
    /// # Errors
    /// A [`Diagnostic`] that disables the node (rendered black).
    fn lower(&self, b: &mut IrBuilder, params: &ParamRefs) -> Result<(), Diagnostic>;

    /// Per-frame control part: writes `derived` (length [`derived_len`](Self::derived_len)).
    /// RT: see module docs.
    ///
    /// # Errors
    /// [`NodeError`]; the runtime applies the node's error policy.
    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        derived: &mut [f32],
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let _ = (cx, derived, state);
        Ok(())
    }

    /// Lifecycle notification.
    fn on_event(&mut self, ev: NodeEvent, state: Option<&mut dyn NodeState>) {
        let _ = (ev, state);
    }
}

/// Explicit CPU node instance (built at compile time, moved to Render via `ShowSwap`).
pub trait CpuNode: Send + 'static {
    /// Evaluates the node for one frame. RT: see module docs.
    ///
    /// # Errors
    /// [`NodeError`]; the runtime applies the node's error policy.
    fn process(
        &mut self,
        io: &mut CpuIo<'_>,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError>;

    /// Lifecycle notification.
    fn on_event(&mut self, ev: NodeEvent, state: Option<&mut dyn NodeState>) {
        let _ = (ev, state);
    }

    /// The node's GPU lowering (compile thread; may allocate). `None` (the default): on the
    /// GPU backend the node runs in the CPU partition of its instance and is uploaded.
    fn gpu_lowering(&self) -> Option<GpuLowering> {
        None
    }

    /// Number of derived uniform slots written by [`prepare`](Self::prepare) (nodes with a
    /// [`gpu_lowering`](Self::gpu_lowering)).
    fn derived_len(&self) -> u32 {
        0
    }

    /// Per-frame control part of a GPU-lowered node: on the GPU backend it runs instead of
    /// [`process`](Self::process) and writes `derived` (length
    /// [`derived_len`](Self::derived_len)), which the node's GPU pass reads. RT: see module
    /// docs.
    ///
    /// # Errors
    /// [`NodeError`]; the runtime zeroes `derived` (the pass then renders black).
    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        derived: &mut [f32],
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let _ = (cx, derived, state);
        Ok(())
    }
}

/// Control-rate node instance (LFO, time, constants).
pub trait ControlNode: Send + 'static {
    /// Evaluates the node for one frame. RT: see module docs.
    ///
    /// # Errors
    /// [`NodeError`]; the runtime applies the node's error policy.
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError>;

    /// Lifecycle notification.
    fn on_event(&mut self, ev: NodeEvent, state: Option<&mut dyn NodeState>) {
        let _ = (ev, state);
    }
}
