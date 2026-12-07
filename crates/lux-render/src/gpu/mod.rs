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
//! | [`encoder`] | [`FrameEncoder`]: the one `CommandEncoder` per tick shared by graphs and mixer |
//! | [`executor`] | [`GpuGraphRuntime`]: runs a `lux_graph::RenderPlan` on the GPU |
//! | [`stage`] | [`StageGpu`]: M1e stage buffers (bind group 1) resident on the device, full / geometry-only uploads through the belt |
//! | [`remap`] | [`StateGather`]: swap-time gather of GPU per-pixel state through the M1e `PixelRemap` |
//! | [`rt`] | [`rt::DriverScope`]: RT accounting of calls into wgpu (allocation measurement) |
//! | [`testenv`] | [`testenv::gpu_or_skip`]: adapter for tests or a LOUD skip |
//!
//! The CPU backend ([`crate::runtime`], [`crate::vm`]) is the reference and always available;
//! nothing in this module is required for the engine to run.

pub mod arena;
pub mod device;
pub mod encoder;
pub mod executor;
pub mod frame;
pub mod pipeline;
pub mod readback;
pub mod remap;
pub mod rt;
pub mod scope;
pub mod stage;
pub mod testenv;
pub mod upload;

pub use arena::{GpuResource, TransientArena};
pub use device::{DeviceLostEvent, GpuContext, GpuInitError, GpuOptions, RETIRE_WAIT};
pub use encoder::{FrameEncoder, GpuRecorder};
pub use executor::{
    CpuStaging, FrameUniform, GpuBuildError, GpuGraphDesc, GpuGraphRuntime, GpuPass, IoRef,
    KernelBinding, PixelColumns, SystemKernels,
};
pub use frame::GpuFrame;
pub use pipeline::{CompiledKernel, PipelineCache, PipelineKey};
pub use readback::ReadbackRing;
pub use remap::StateGather;
pub use scope::GpuValidationError;
pub use stage::{StageBuffers, StageGpu, StageGpuStats};
pub use upload::{UploadBelt, UploadStats};
