//! GPU backend (01 §8.4, 02 §6.12–6.14, §7.4). **Owner:** gpu agent.
//!
//! | Module | Content |
//! |---|---|
//! | [`device`] | [`GpuContext`] (adapter/device/queue, caps, lost flag), [`GpuOptions`], [`DeviceLostEvent`] |
//! | [`scope`] | validation error scopes → `E0701` |
//! | [`pipeline`] | [`PipelineCache`], [`PipelineKey`] (`blake3(wgsl ‖ layout ‖ caps)`), naga reflection of the binding ABI |
//! | [`readback`] | [`ReadbackRing`] (N = 3, epoch-tagged, never waits) |
//! | [`upload`] | [`UploadBelt`]: preallocated per-frame upload staging (no `write_buffer` allocation per frame) |
//! | [`frame`] | [`GpuFrame`] (packed rgbw + α storage buffers), f16 packing, upload/download |
//! | [`arena`] | [`TransientArena`] (show-level pooled resources from `RenderPlan::transient`) |
//! | [`buffer_ops`] | [`buffer_ops::BufferOps`]: storage-buffer clears and copies as dispatches in the shared compute pass |
//! | [`encoder`] | [`FrameEncoder`]: the one `CommandEncoder` per tick shared by graphs and mixer |
//! | [`executor`] | [`GpuGraphRuntime`]: runs a `lux_graph::RenderPlan` on the GPU |
//! | [`texture`] | GPU texture path: [`texture::TexelSet`] (bind group 1 of Texels-domain kernels), [`texture::MipChain`] (`GenerateMips`), level clears |
//! | [`raster`] | fullscreen render passes: shared pipeline helper, [`raster::ImagePass`] (the `Image` shader seam) |
//! | [`blend_pass`] | `comp.blend` as a GPU pass ([`blend_pass::BlendPass`]) |
//! | [`fire_pass`] | `gen.fire` as a GPU pass ([`fire_pass::FirePass`]: per-strand simulation, heat in the node's per-pixel state buffer) |
//! | [`stage`] | [`StageGpu`]: M1e stage buffers (bind group 1) resident on the device, full / geometry-only uploads through the belt |
//! | [`remap`] | [`StateGather`]: swap-time gather of GPU per-pixel state through the M1e `PixelRemap` |
//! | [`timer`] | [`GpuTimer`]: timestamp queries per compute pass for the per-node perf telemetry (M1c-C1 X5) |
//! | [`warm`] | [`Warmup`]: every pipeline executed once off Render, with scratch bindings, before a plan that records it is installed |
//! | [`rt`] | [`rt::DriverScope`]: RT accounting of calls into wgpu (allocation measurement) |
//! | [`testenv`] | [`testenv::gpu_or_skip`]: adapter for tests or a LOUD skip |
//!
//! The CPU backend ([`crate::runtime`], [`crate::vm`]) is the reference and always available;
//! nothing in this module is required for the engine to run.

pub mod arena;
pub mod blend_pass;
pub mod buffer_ops;
pub mod device;
pub mod encoder;
pub mod executor;
pub mod fire_pass;
pub mod frame;
pub mod pipeline;
pub mod raster;
pub mod readback;
pub mod remap;
pub mod rt;
pub mod scope;
pub mod stage;
pub mod submit;
pub mod testenv;
pub mod texture;
pub mod timer;
pub mod upload;
pub mod warm;

pub use arena::{GpuResource, TransientArena};
pub use device::{
    DeviceLostEvent, GpuContext, GpuInitError, GpuOptions, GpuTimestamps, RETIRE_WAIT, WarmStats,
};
pub use encoder::{FrameEncoder, GpuRecorder};
pub use executor::{
    CpuStaging, FrameUniform, GpuBuildError, GpuGraphDesc, GpuGraphRuntime, GpuPass,
    GpuPassBuilder, IoRef, KernelBinding, PassBuildCx, PixelColumns, SystemKernels,
};
pub use frame::GpuFrame;
pub use pipeline::{CompiledKernel, PipelineCache, PipelineKey};
pub use readback::ReadbackRing;
pub use remap::StateGather;
pub use scope::GpuValidationError;
pub use stage::{StageBuffers, StageGpu, StageGpuStats};
pub use submit::{DoneStamp, SubmitStats, Submitter, mono_ns};
pub use timer::{GpuPassTime, GpuTimer};
pub use upload::{UploadBelt, UploadStats};
pub use warm::{WarmGroup, Warmup};
