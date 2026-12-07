//! WGSL code generation (02 §7.4) from the shared [`crate::fusion::FusionPlan`].
//!
//! Pure text generation; no `wgpu` here. The GPU owner turns a [`WgslKernel`] into a pipeline
//! (`lux_render::gpu::PipelineCache`), keyed by `blake3(wgsl ‖ layout ‖ caps)` (02 §6.14).
//!
//! * [`abi`]: the binding ABI every kernel follows (group 0 uniforms, group 1 PixelTable
//!   columns, group 2 per-kernel I/O; packed rgbw storage; workgroup sizes).
//! * [`prelude`]: the WGSL twins of [`crate::ir::math`] (hash, noise, hsv). The two are pinned
//!   against each other by golden tests (`tests/wgsl_math_goldens.rs`, graph owner).
//! * [`emit_kernel`]: one fused kernel → WGSL text + source map (line ranges → node ids for
//!   `E0701`).
//! * [`CanvasEmitter`]: extension point for M1e canvas WGSL (stage canvases project a texture
//!   onto pixels; the M1e stage owner implements it, codegen calls it while emitting `Project`).
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

pub mod abi;
pub mod prelude;

use lux_core::id::NodeId;
use thiserror::Error;

use crate::caps::GpuCaps;
use crate::fusion::{FusionGroup, FusionPlan};
use crate::ir::VmProgram;

/// One generated compute kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WgslKernel {
    /// Full WGSL module text (prelude + bindings + entry point).
    pub source: String,
    /// Entry point name (always [`abi::ENTRY_POINT`]).
    pub entry: &'static str,
    /// Bind group 2 layout of this kernel (group 0/1 are fixed by [`abi`]).
    pub io: Box<[abi::IoBinding]>,
    /// Workgroup size used for dispatch.
    pub workgroup: [u32; 3],
    /// Line ranges of the source mapped to the node they were lowered from (for `E0701`).
    pub source_map: Box<[(std::ops::Range<u32>, NodeId)]>,
}

impl WgslKernel {
    /// Pipeline-cache key input: `blake3(source ‖ layout ‖ caps fingerprint)` (02 §6.14).
    /// Hashing itself is done by the GPU owner; this returns the layout bytes.
    #[must_use]
    pub fn layout_bytes(&self) -> Vec<u8> {
        unimplemented!("owner: graph agent")
    }
}

/// Codegen failures (reported as `E0701` against the kernel's first node).
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum CodegenError {
    /// The kernel needs more storage buffers than the adapter allows and cannot be split.
    #[error("kernel needs {needed} storage buffers, adapter allows {max}")]
    TooManyBuffers {
        /// Needed.
        needed: u32,
        /// Limit.
        max: u32,
    },
    /// An IR op has no WGSL lowering (bug; the IR and the prelude are out of sync).
    #[error("IR op {0} has no WGSL lowering")]
    UnsupportedOp(&'static str),
    /// The canvas emitter rejected a projection.
    #[error("canvas projection: {0}")]
    Canvas(String),
}

/// Extension point for stage canvases (M1e, 03 canvases / 09). Implemented by the M1e stage
/// owner; codegen calls it when it lowers `Project` / `TexAsField` against a canvas.
pub trait CanvasEmitter: Send + Sync {
    /// WGSL function `fn canvas_uv_<id>(p: PixelCtx) -> vec2<f32>` for canvas `canvas`.
    ///
    /// # Errors
    /// [`CodegenError::Canvas`] if the canvas cannot be emitted.
    fn emit_uv_fn(
        &self,
        canvas: lux_core::id::CanvasId,
        out: &mut String,
    ) -> Result<(), CodegenError>;
}

/// Inputs of one emission.
#[derive(Clone, Copy)]
pub struct EmitCx<'a> {
    /// Adapter limits (buffer count, f16).
    pub caps: &'a GpuCaps,
    /// Canvas hook (absent before M1e).
    pub canvas: Option<&'a dyn CanvasEmitter>,
}

impl std::fmt::Debug for EmitCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmitCx")
            .field("caps", self.caps)
            .field("canvas", &self.canvas.is_some())
            .finish()
    }
}

/// Emit WGSL for kernel `group` of `plan`. `bodies` holds the per-node VM programs (the IR the
/// VM runs is the IR codegen walks: one source of semantics).
///
/// # Errors
/// [`CodegenError`].
pub fn emit_kernel(
    plan: &FusionPlan,
    group: &FusionGroup,
    bodies: &[VmProgram],
    cx: &EmitCx<'_>,
) -> Result<WgslKernel, CodegenError> {
    let _ = (plan, group, bodies, cx);
    unimplemented!("owner: graph agent")
}
