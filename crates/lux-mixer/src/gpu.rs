//! Mixer on the GPU (05 §4.5): records the `MixerProgram` ops into the tick's
//! `lux_render::gpu::FrameEncoder` **after** all graph instances, reading their exported slots
//! from the show `TransientArena` and writing mixer-owned accumulators. `Composite` is one fused
//! kernel per strip (gain + post sends + blend + meter partial sums) built from
//! `lux_render::blend_gpu`; the master epilogue (09 D7: grand master → fade-to-black → flash →
//! sanitize, no limiter) is the last dispatch before the output download.
//!
//! **Owner:** mixer agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use std::sync::Arc;

use lux_render::gpu::FrameEncoder;
use lux_render::gpu::encoder::GpuRecorder;
use lux_render::gpu::pipeline::CompiledKernel;

use crate::program::MixerProgram;

/// GPU mixer runtime for one epoch (built on a Worker, moved in the `ShowSwap`).
#[derive(Debug)]
pub struct MixerGpu {
    /// Program.
    pub program: Arc<MixerProgram>,
    /// Composite kernel per distinct `(blend mode, has post sends)` pair.
    pub composite: Box<[Arc<CompiledKernel>]>,
    /// Master epilogue kernel.
    pub epilogue: Arc<CompiledKernel>,
}

impl GpuRecorder for MixerGpu {
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        let _ = enc;
        unimplemented!("owner: mixer agent")
    }
}
