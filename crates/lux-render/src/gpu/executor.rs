//! GPU graph executor: runs one instance's `lux_graph::RenderPlan` (all 02 §6.12 step kinds).
//! CPU steps delegate to the CPU runtime (`crate::runtime` / `crate::vm`) and upload; kernels
//! dispatch the pipelines created from the same `FusionPlan` the VM uses.
//!
//! # Build (Worker / Compiler) vs record (Render)
//!
//! [`GpuGraphRuntime::build`] resolves every kernel's I/O against the show's
//! [`TransientArena`], the instance's owned resources (`Pinned` / `Persistent` lifetimes, kernel
//! state buffers, feedback stores) and the shared [`PixelColumns`], and creates **all** bind
//! groups up front (both feedback parities). [`GpuRecorder::record`] then only indexes: it writes
//! the staged uniforms, uploads staged CPU data, records dispatches / clears / copies / readback
//! copies into the tick's [`FrameEncoder`] and flips the feedback parity. No allocation happens
//! in our code; wgpu calls run in driver scopes ([`super::rt`]).
//!
//! # Step handling
//!
//! | Step | GPU executor |
//! |---|---|
//! | `ReadbackConsume` | [`ReadbackRing::try_consume`] into control register `dst` (first `f32`); keeps the previous value when not ready |
//! | `Control`, `Cpu`, `CpuKernel` | run by the CPU runtime before `record`; nothing to encode |
//! | `ComposeParams` | upload of the staged uniform block ([`uniforms_mut`](GpuGraphRuntime::uniforms_mut)) and [`FrameUniform`] |
//! | `Upload` | staged CPU frame/field ([`staging_mut`](GpuGraphRuntime::staging_mut)) → GPU resource |
//! | `GpuPass` | the node's [`GpuPass`] recorder ([`GpuPass::stage`] sees this tick's derived values first) |
//! | `GpuKernel` | one dispatch with prebuilt bind groups |
//! | `Clear` | whole-resource clear (the plan orders it before every write of the resource, so clearing the domain complement and clearing everything give the same frame) |
//! | `Fill` | control register ([`controls_mut`](GpuGraphRuntime::controls_mut)) broadcast into a frame, α = 1 (CPU `fill`) |
//! | `FeedbackRead` / `FeedbackWrite` | copy from / into the pair's persistent store (black before the first write) |
//! | `FeedbackSwap` | flips the ping-pong parity (no copy): the next frame binds the other bind-group set |
//! | `InputFrame` | copy of the effect input frame ([`GpuGraphDesc::inputs`]) |
//! | `Sanitize` | built-in sanitize kernel (NaN/Inf → 0, colour clamped to `[0, FRAME_MAX]`, α to `[0, 1]`): identical to the CPU epilogue, idempotent after a kernel that already fused it |
//! | `ReadbackIssue` | copy into the next ring entry; mapped on submit |

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use lux_core::Epoch;
use lux_graph::plan::{
    KernelId, KernelOut, Lifetime, PlanStep, PlannedResource, ResSlot, ResourceDesc,
};
use lux_graph::program::ValueRef;
use lux_graph::state::StateKey;
use lux_graph::wgsl::abi::{self, IoBinding};
use lux_graph::{FrameMut, GraphProgram, RenderPlan};
use thiserror::Error;

use super::arena::{GpuResource, TransientArena, create_resource};
use super::device::GpuContext;
use super::encoder::{FrameEncoder, GpuRecorder, workgroups};
use super::frame::{GpuFrame, pack_f16x2, upload_planes};
use super::pipeline::{BindingKind, CompiledKernel};
use super::readback::ReadbackRing;
use super::rt::driver;
use super::scope::{self, GpuValidationError};
use super::upload::UploadBelt;
use crate::blend::Frame;

/// The `Frame` uniform of every kernel (02 §7.4 template:
/// `struct Frame { t: f32, dt: f32, beat: f32, frame_idx: u32, n_domain: u32, _pad: vec3<u32> }`,
/// 48 bytes with WGSL uniform layout: `_pad` is 16-byte aligned at offset 32).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct FrameUniform {
    /// Phase-safe time in seconds (02 §7.6: derived on the CPU in f64, narrowed here).
    pub t: f32,
    /// Seconds since the previous tick.
    pub dt: f32,
    /// Transport beat (phase-safe).
    pub beat: f32,
    /// Frame index (wrapping).
    pub frame_idx: u32,
    /// Invocations of the Pixels domain.
    pub n_domain: u32,
    /// Padding up to the `vec3<u32>` at offset 32.
    pub _pad0: [u32; 3],
    /// `_pad: vec3<u32>` plus struct tail padding.
    pub _pad1: [u32; 4],
}

/// Size of [`FrameUniform`] in bytes.
pub const FRAME_UNIFORM_BYTES: u64 = size_of::<FrameUniform>() as u64;

/// WGSL of the built-in sanitize kernel (02 §3.8 epilogue, same rules as the CPU runtime).
/// Infinity/NaN are detected on the bit pattern (WGSL compilers may assume finite math).
pub const SANITIZE_WGSL: &str = r"
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;

fn finite_or_zero(x: f32) -> f32 {
    let b = bitcast<u32>(x);
    if ((b & 0x7f800000u) == 0x7f800000u) { return 0.0; }
    return x;
}

fn clean2(v: u32, hi: f32) -> u32 {
    let f = unpack2x16float(v);
    let c = vec2<f32>(
        clamp(finite_or_zero(f.x), 0.0, hi),
        clamp(finite_or_zero(f.y), 0.0, hi),
    );
    return lux_pack2(c);
}

// Writes only the words that change: a clean frame (the usual case) costs one read of it,
// not a read and a write of every pixel.
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&alpha)) { return; }
    let p = rgbw[i];
    let c = vec2<u32>(clean2(p.x, FRAME_MAX), clean2(p.y, FRAME_MAX));
    if (any(c != p)) {
        rgbw[i] = c;
    }
    let a = alpha[i];
    let ca = clamp(finite_or_zero(a), 0.0, 1.0);
    if (bitcast<u32>(ca) != bitcast<u32>(a)) {
        alpha[i] = ca;
    }
}
";

/// Built-in (non-generated) kernels of the executor, created once per device.
#[derive(Debug)]
pub struct SystemKernels {
    /// Sanitize kernel.
    pub sanitize: wgpu::ComputePipeline,
    /// Its bind group layout (rgbw rw, alpha rw).
    pub sanitize_layout: wgpu::BindGroupLayout,
    /// Per-pixel state gather through a `PixelRemap` ([`super::remap`]).
    pub gather: wgpu::ComputePipeline,
    /// Its bind group layout (uniform, new_to_old, src, dst).
    pub gather_layout: wgpu::BindGroupLayout,
    /// Mip-level box downsample (`PlanStep::GenerateMips`, [`super::texture::MipChain`]).
    pub mip: super::raster::FullscreenPipeline,
}

impl SystemKernels {
    /// Creates the built-in pipelines (Control / Worker; blocking).
    ///
    /// # Errors
    /// [`GpuValidationError`].
    pub fn new(device: &wgpu::Device) -> Result<Self, GpuValidationError> {
        let source = format!("{}{SANITIZE_WGSL}", lux_graph::wgsl::pack::PACK_WGSL)
            .replace("FRAME_MAX", &format!("{:.1}", lux_graph::params::FRAME_MAX));
        scope::capture(device, || {
            let sanitize_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("lux.sys.sanitize"),
                    entries: &Self::sanitize_entries(),
                });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lux.sys.sanitize"),
                bind_group_layouts: &[Some(&sanitize_layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.sys.sanitize"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let sanitize = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("lux.sys.sanitize"),
                layout: Some(&layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            let (gather, gather_layout) = super::remap::create_pipeline(device);
            (sanitize, sanitize_layout, gather, gather_layout)
        })
        .and_then(|(sanitize, sanitize_layout, gather, gather_layout)| {
            Ok(Self {
                sanitize,
                sanitize_layout,
                gather,
                gather_layout,
                mip: super::texture::mip_pipeline(device)?,
            })
        })
    }

    /// Layout entries of the sanitize kernel (rgbw rw, alpha rw).
    fn sanitize_entries() -> [wgpu::BindGroupLayoutEntry; 2] {
        let entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        [entry(0), entry(1)]
    }

    /// Executes every built-in pipeline once with scratch bindings ([`super::warm`]); called
    /// by [`GpuContext::system_kernels`](super::GpuContext::system_kernels) on creation.
    /// Blocking; never on Render.
    ///
    /// # Errors
    /// [`GpuValidationError`] when wgpu rejects the warm-up (the kernels stay valid).
    pub fn warm(&self, ctx: &GpuContext) -> Result<(), GpuValidationError> {
        let mut w = super::Warmup::new(ctx);
        let sanitize = Self::sanitize_entries();
        w.compute(
            &self.sanitize,
            &[super::WarmGroup::scratch(&self.sanitize_layout, &sanitize)],
        )?;
        let gather = super::remap::layout_entries();
        w.compute(
            &self.gather,
            &[super::WarmGroup::scratch(&self.gather_layout, &gather)],
        )?;
        self.mip.warm(&mut w)?;
        w.run()
    }
}

/// Shared PixelTable columns of group 1: column `b` is bound at `@group(1) @binding(b)`.
/// Uploaded once per topology/geometry version (02 §7.1) and shared by every program; M1e's
/// `StageGpu` produces the full set, [`PixelColumns::from_columns`] builds any set from bytes.
#[derive(Clone, Debug, Default)]
pub struct PixelColumns {
    /// Column buffers (read-only storage).
    pub columns: Box<[wgpu::Buffer]>,
}

impl PixelColumns {
    /// Uploads each byte slice as one column (compile/Control side).
    #[must_use]
    pub fn from_columns(device: &wgpu::Device, queue: &wgpu::Queue, columns: &[&[u8]]) -> Self {
        let columns = columns
            .iter()
            .map(|bytes| {
                let size = (bytes.len() as u64).max(4).next_multiple_of(4);
                let buf = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lux.pixels.column"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let aligned = bytes.len() / 4 * 4;
                if aligned > 0 {
                    queue.write_buffer(&buf, 0, &bytes[..aligned]);
                }
                buf
            })
            .collect();
        Self { columns }
    }
}

/// A node-encoded GPU pass (`PlanStep::GpuPass`: `comp.blend`, WGSL `Image`/`Compute` shader
/// nodes). Built with its own bind groups at compile time; records allocation-free.
pub trait GpuPass: Send + std::fmt::Debug {
    /// Record this frame's work.
    fn record(&mut self, enc: &mut FrameEncoder<'_>);

    /// Record this frame's work for feedback parity `parity` (0 or 1; passes whose resources
    /// take part in ping-pong pairs bind the matching set). Defaults to [`GpuPass::record`].
    fn record_with(&mut self, enc: &mut FrameEncoder<'_>, parity: usize) {
        let _ = parity;
        self.record(enc);
    }

    /// Called right before this frame's [`record_with`](Self::record_with) with the
    /// instance's staged derived values (what the nodes' CPU control parts wrote this tick),
    /// for passes whose recorded work depends on them (e.g. how many simulation steps
    /// `gen.fire` dispatches). RT: must not allocate. Default: nothing.
    fn stage(&mut self, derived: &[f32]) {
        let _ = derived;
    }
}

/// What a [`GpuPassBuilder`] may bind: the instance's uniform buffers and its resolved plan
/// resources (M1c-B1 §11.4 seam; passes are built inside [`GpuGraphRuntime::build`] because
/// they bind buffers the runtime owns).
pub struct PassBuildCx<'a> {
    /// Device.
    pub ctx: &'a GpuContext,
    /// Params buffer (`STORAGE | UNIFORM`, the composed param block as `f32`s).
    pub params: &'a wgpu::Buffer,
    /// Frame uniform buffer ([`FrameUniform`]).
    pub frame: &'a wgpu::Buffer,
    /// Derived-uniform buffer (`STORAGE | UNIFORM`, written by `prepare`; at least 16 bytes).
    pub derived: &'a wgpu::Buffer,
    /// Linear, clamp-to-edge sampler.
    pub sampler: &'a wgpu::Sampler,
    /// Stage pixel count.
    pub pixels: u32,
    resolver: &'a Resolver<'a>,
    swap_pairs: &'a [(ResSlot, ResSlot)],
    dummy: &'a wgpu::TextureView,
}

impl std::fmt::Debug for PassBuildCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PassBuildCx")
            .field("pixels", &self.pixels)
            .finish_non_exhaustive()
    }
}

impl PassBuildCx<'_> {
    /// The texture of plan resource `slot`.
    ///
    /// # Errors
    /// [`GpuBuildError::Resource`] if the slot is not a texture.
    pub fn texture(&self, slot: ResSlot) -> Result<&wgpu::Texture, GpuBuildError> {
        match self.resolver.resolve(slot)? {
            Resolved::Res(GpuResource::Texture(t, _)) => Ok(t),
            _ => Err(GpuBuildError::Resource {
                slot,
                reason: "a pass binds it as a texture, but it is not one".to_owned(),
            }),
        }
    }

    /// The planes `(rgbw, alpha)` of frame resource `slot` under feedback parity `parity`.
    ///
    /// # Errors
    /// [`GpuBuildError::Resource`] if the slot is not a frame.
    pub fn frame(
        &self,
        slot: ResSlot,
        parity: usize,
    ) -> Result<(wgpu::Buffer, wgpu::Buffer), GpuBuildError> {
        let slot = swap_slot(slot, self.swap_pairs, parity);
        match self.resolver.resolve(slot)? {
            Resolved::Frame(f) | Resolved::Res(GpuResource::Frame(f)) => {
                Ok((f.rgbw.clone(), f.alpha.clone()))
            }
            _ => Err(GpuBuildError::Resource {
                slot,
                reason: "a pass binds it as a frame, but it is not one".to_owned(),
            }),
        }
    }

    /// A 1×1 transparent-black texture view (unconnected texture inputs).
    #[must_use]
    pub fn dummy_texture_view(&self) -> &wgpu::TextureView {
        self.dummy
    }
}

/// A [`GpuPass`] whose bind groups need the instance's buffers and resources: built once by
/// [`GpuGraphRuntime::build`] (build side). Implemented by `super::blend_pass::BlendPass`
/// and `super::raster::ImagePass` builders.
pub trait GpuPassBuilder: Send + std::fmt::Debug {
    /// Creates the pass.
    ///
    /// # Errors
    /// [`GpuBuildError`] (wgpu rejected the module or a binding, or a resource is missing).
    fn build(self: Box<Self>, cx: &PassBuildCx<'_>) -> Result<Box<dyn GpuPass>, GpuBuildError>;
}

/// What one group-2 I/O binding of a kernel is bound to.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum IoRef {
    /// A plan resource (frame, field, texture).
    Res(ResSlot),
    /// A per-pixel state buffer of `bytes` bytes owned by the instance, identified by its
    /// state key (carried across recompiles like CPU state, 02 §8.5).
    State {
        /// State identity.
        key: StateKey,
        /// Size in bytes.
        bytes: u64,
    },
    /// Read-only buffer `i` of [`GpuGraphDesc::buffers`] (compile-time data such as the
    /// selection masks of a kernel, `IoBinding::Mask`).
    Buffer(u16),
    /// Nothing connected (an unconnected user-shader input): a `TextureIn` binds a 1×1
    /// transparent-black texture, a `FrameIn` a zero frame.
    Unbound,
}

/// One fused kernel and what each entry of its `WgslKernel::io` list is bound to (in order).
#[derive(Clone, Debug)]
pub struct KernelBinding {
    /// The pipeline.
    pub kernel: Arc<CompiledKernel>,
    /// I/O kinds (copied from `WgslKernel::io`).
    pub io: Box<[IoBinding]>,
    /// One reference per I/O entry.
    pub refs: Box<[IoRef]>,
    /// Bind group 1 override (Texels-domain kernels bind their texel table's
    /// [`super::texture::TexelSet`] instead of the stage columns).
    pub columns: Option<PixelColumns>,
    /// The kernel stores its output already sanitized (`WgslKernel::sanitizes_output`). Only
    /// valid when the graph runs over every pixel (no `GpuGraphDesc::domain`).
    pub sanitizes_output: bool,
}

/// CPU-side data staged for a `PlanStep::Upload`.
#[derive(Debug)]
#[non_exhaustive]
pub enum CpuStaging {
    /// A frame (CPU node output).
    Frame(Frame),
    /// Raw `f32` lanes (materialized field from a CPU node).
    Floats(Box<[f32]>),
}

/// Everything [`GpuGraphRuntime::build`] needs.
#[derive(Debug)]
pub struct GpuGraphDesc<'a> {
    /// Program the plan was compiled from (`None` for plans not built from a graph program,
    /// e.g. system passes and tests).
    pub program: Option<Arc<GraphProgram>>,
    /// Plan (normally `program.plan`).
    pub plan: Arc<RenderPlan>,
    /// Kernels by `KernelId`.
    pub kernels: Vec<KernelBinding>,
    /// Exported slot of this instance in the arena.
    pub exported: u32,
    /// Stage pixel count.
    pub pixels: u32,
    /// Graph domain as pixel indices (`None`: all pixels, identity).
    pub domain: Option<&'a [u32]>,
    /// Shared PixelTable columns.
    pub columns: &'a PixelColumns,
    /// The show arena.
    pub arena: &'a TransientArena,
    /// Feedback ping-pong pairs for `FeedbackSwap` by `FeedbackId`: `(read, write)` slots.
    pub swap_pairs: &'a [(ResSlot, ResSlot)],
    /// Effect-graph input frames by input index (`InputFrame`).
    pub inputs: &'a [&'a GpuFrame],
    /// Extra read-only storage buffers referenced by [`IoRef::Buffer`] (kernel masks).
    pub buffers: Vec<wgpu::Buffer>,
    /// Node passes by node slot.
    pub passes: Vec<(u32, Box<dyn GpuPass>)>,
    /// Node passes built against this runtime's buffers and resources, by node slot
    /// (`comp.blend`, `Image` shaders; see [`GpuPassBuilder`]).
    pub pass_builders: Vec<(u32, Box<dyn GpuPassBuilder>)>,
    /// Persistent resources carried from the previous epoch, by state key.
    pub carried: Vec<(StateKey, GpuResource)>,
    /// `f32` count of the uniform block (ParamBlock, derived values, controls as codegen lays
    /// them out). Initialised from `program.params.defaults` when a program is given.
    pub uniform_floats: usize,
    /// Control registers (`Fill` sources, `ReadbackConsume` targets); at least
    /// `program.control_regs`.
    pub control_regs: u16,
    /// Built-in kernels of the device.
    pub system: &'a SystemKernels,
    /// Epoch the program belongs to (readback tags).
    pub epoch: Epoch,
}

/// Why a GPU runtime could not be built (the compile reports it; the old program keeps
/// running).
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum GpuBuildError {
    /// A `GpuKernel` step names a kernel that was not provided.
    #[error("plan step uses kernel {0}, which has no pipeline")]
    MissingKernel(KernelId),
    /// The kernel's reference list does not match its I/O list.
    #[error("kernel {kernel}: {got} references for {want} I/O bindings")]
    IoArity {
        /// Kernel.
        kernel: KernelId,
        /// Provided.
        got: usize,
        /// Needed.
        want: usize,
    },
    /// A resource slot is out of range or of the wrong kind for its use.
    #[error("resource slot {slot}: {reason}")]
    Resource {
        /// Slot.
        slot: ResSlot,
        /// Why.
        reason: String,
    },
    /// A kernel reads a PixelTable column that is not uploaded.
    #[error("PixelTable column {0} is not available")]
    MissingColumn(u32),
    /// A `GpuPass` step has no pass implementation.
    #[error("node {0} has a GpuPass step but no GPU pass")]
    MissingPass(u32),
    /// A feedback swap names an unknown pair.
    #[error("feedback pair {0} is not provided")]
    MissingFeedback(u16),
    /// An `InputFrame` step names an input that was not provided.
    #[error("effect input {0} is not provided")]
    MissingInput(u16),
    /// A kernel binds an extra buffer that was not provided.
    #[error("extra buffer {0} is not provided")]
    MissingBuffer(u16),
    /// wgpu rejected a resource or bind group.
    #[error(transparent)]
    Gpu(#[from] GpuValidationError),
}

/// What a resource slot resolves to on the GPU (wgpu handles are reference counted; these are
/// cloned at build time only).
#[derive(Clone, Debug, Default)]
enum Target {
    #[default]
    None,
    Frame {
        rgbw: wgpu::Buffer,
        alpha: wgpu::Buffer,
        len: u32,
    },
    Buffer(wgpu::Buffer),
    /// A texture (cleared through its `TextureClear`; kernels bind it by view).
    Texture,
}

impl Target {
    fn of_frame(f: &GpuFrame) -> Self {
        Self::Frame {
            rgbw: f.rgbw.clone(),
            alpha: f.alpha.clone(),
            len: f.len,
        }
    }

    fn of(r: &GpuResource) -> Self {
        match r {
            GpuResource::Frame(f) => Self::of_frame(f),
            GpuResource::Buffer(b) => Self::Buffer(b.clone()),
            GpuResource::Texture(..) => Self::Texture,
        }
    }
}

/// Copies frame `src` into frame `dst` (both planes), or clears `dst` if `src` is not a frame.
fn copy_frame(enc: &mut FrameEncoder<'_>, src: &Target, dst: &Target) {
    match (src, dst) {
        (
            Target::Frame {
                rgbw: sr,
                alpha: sa,
                len: sl,
            },
            Target::Frame {
                rgbw: dr,
                alpha: da,
                len: dl,
            },
        ) => {
            let n = u64::from((*sl).min(*dl));
            enc.copy_buffer(sr, dr, n * super::frame::RGBW_BYTES_PER_PIXEL);
            enc.copy_buffer(sa, da, n * super::frame::ALPHA_BYTES_PER_PIXEL);
        }
        (Target::Buffer(s), Target::Buffer(d)) => enc.copy_buffer(s, d, s.size()),
        (_, Target::Frame { rgbw, alpha, .. }) => {
            enc.clear_buffer(rgbw);
            enc.clear_buffer(alpha);
        }
        (_, Target::Buffer(b)) => enc.clear_buffer(b),
        _ => {}
    }
}

/// The packed-texel output of a Texels-domain kernel on an adapter without `rgba16float`
/// storage textures, copied into level 0 after the dispatch.
#[derive(Debug)]
struct TexelCopy {
    buffer: wgpu::Buffer,
    texture: wgpu::Texture,
    w: u32,
    h: u32,
}

impl TexelCopy {
    fn record(&self, enc: &mut FrameEncoder<'_>) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        driver(|| {
            enc.encoder().copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(abi::texel_row_texels(self.w) * 8),
                        rows_per_image: Some(self.h),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: self.w,
                    height: self.h,
                    depth_or_array_layers: 1,
                },
            );
        });
    }
}

/// Stand-ins bound for [`IoRef::Unbound`] inputs.
struct Unbound<'a> {
    texture: &'a wgpu::TextureView,
    frame: Option<&'a GpuFrame>,
}

/// Resolves plan resources to GPU objects during the build.
struct Resolver<'a> {
    plan: &'a RenderPlan,
    arena: &'a TransientArena,
    owned: &'a [Option<GpuResource>],
    exported: u32,
}

enum Resolved<'a> {
    Res(&'a GpuResource),
    Frame(&'a GpuFrame),
}

impl<'a> Resolver<'a> {
    fn planned(&self, slot: ResSlot) -> Result<&'a PlannedResource, GpuBuildError> {
        self.plan
            .resources
            .get(slot as usize)
            .ok_or_else(|| GpuBuildError::Resource {
                slot,
                reason: format!("out of range (plan has {})", self.plan.resources.len()),
            })
    }

    fn resolve(&self, slot: ResSlot) -> Result<Resolved<'a>, GpuBuildError> {
        let pr = self.planned(slot)?;
        let missing = |what: &str| GpuBuildError::Resource {
            slot,
            reason: what.to_owned(),
        };
        match pr.lifetime {
            Lifetime::Transient { .. } => self
                .arena
                .get(&pr.desc, pr.slot)
                .map(Resolved::Res)
                .ok_or_else(|| missing("transient slot not in the arena")),
            Lifetime::Exported => self
                .arena
                .exported(self.exported)
                .map(Resolved::Frame)
                .ok_or_else(|| missing("exported slot not in the arena")),
            _ => self
                .owned
                .get(slot as usize)
                .and_then(Option::as_ref)
                .map(Resolved::Res)
                .ok_or_else(|| missing("owned resource not allocated")),
        }
    }

    fn target(&self, slot: ResSlot) -> Result<Target, GpuBuildError> {
        Ok(match self.resolve(slot)? {
            Resolved::Res(r) => Target::of(r),
            Resolved::Frame(f) => Target::of_frame(f),
        })
    }
}

/// Maps a slot through the ping-pong pairs for `parity` (1 = swapped).
fn swap_slot(slot: ResSlot, pairs: &[(ResSlot, ResSlot)], parity: usize) -> ResSlot {
    if parity == 0 {
        return slot;
    }
    for &(a, b) in pairs {
        if slot == a {
            return b;
        }
        if slot == b {
            return a;
        }
    }
    slot
}

/// A carried resource can be reused if it has the same class and size.
fn fits(r: &GpuResource, desc: &ResourceDesc, pixels: u32) -> bool {
    match (r, desc) {
        (GpuResource::Frame(f), ResourceDesc::FrameBuf { .. }) => f.len == pixels,
        (GpuResource::Buffer(b), ResourceDesc::FieldBuf { elem }) => {
            b.size() == u64::from(pixels.max(1)) * super::arena::elem_lanes(*elem) * 4
        }
        (GpuResource::Buffer(b), ResourceDesc::Buffer { bytes, .. }) => {
            b.size() == (*bytes).max(4).next_multiple_of(4)
        }
        (GpuResource::Texture(t, _), ResourceDesc::Texture { w, h, .. }) => {
            t.width() == (*w).max(1) && t.height() == (*h).max(1)
        }
        _ => false,
    }
}

/// Takes a carried resource for `key` that fits `desc`.
fn take_carried(
    carried: &mut [Option<(StateKey, GpuResource)>],
    key: StateKey,
    desc: &ResourceDesc,
    pixels: u32,
) -> Option<GpuResource> {
    carried
        .iter_mut()
        .find(|c| {
            c.as_ref()
                .is_some_and(|(k, r)| *k == key && fits(r, desc, pixels))
        })
        .and_then(Option::take)
        .map(|(_, r)| r)
}

/// Per-instance GPU runtime (built on a Worker, moved to Render in the `ShowSwap`).
#[derive(Debug)]
pub struct GpuGraphRuntime {
    /// Program (`None` for plans not built from a graph program).
    pub program: Option<Arc<GraphProgram>>,
    /// Plan.
    pub plan: Arc<RenderPlan>,
    /// One pipeline per fusion group.
    pub kernels: Box<[Arc<CompiledKernel>]>,
    /// Exported slot index in the arena.
    pub exported: u32,
    queue: wgpu::Queue,
    epoch: Epoch,
    /// `[kernel][parity]` → bind groups 0, 1, 2.
    bind_groups: Box<[[[wgpu::BindGroup; 3]; 2]]>,
    /// Dispatch size per kernel.
    invocations: Box<[[u32; 2]]>,
    params_buf: wgpu::Buffer,
    frame_buf: wgpu::Buffer,
    _domain_buf: wgpu::Buffer,
    /// Derived uniforms (`@group(0) @binding(3)`), written by the CPU `prepare` step.
    derived_buf: wgpu::Buffer,
    derived: Box<[f32]>,
    /// Per-kernel control inputs (`@group(0) @binding(4)`, one `vec4` per kernel port),
    /// gathered from the control registers through `RenderPlan::kernel_io` at `ComposeParams`.
    ctl_bufs: Box<[Option<wgpu::Buffer>]>,
    ctl_stage: Box<[[f32; 4]]>,
    /// Per-frame uploads of the four uniform kinds above (no `write_buffer` staging
    /// allocation per frame; see [`UploadBelt`]).
    belt: UploadBelt,
    /// Kernels disabled for this frame (a member faulted or its `prepare` failed): the output
    /// is cleared instead of dispatched, as on the CPU.
    disabled: Box<[bool]>,
    uniforms: Box<[f32]>,
    frame: FrameUniform,
    controls: Box<[[f32; 4]]>,
    /// Resources owned by this instance (`Pinned`, `Persistent`), by `ResSlot`.
    owned: Box<[Option<GpuResource>]>,
    /// Kernel state buffers by key.
    states: Box<[(StateKey, GpuResource)]>,
    /// Feedback stores by `FeedbackId` (`FeedbackRead` / `FeedbackWrite`).
    feedback_stores: Box<[Target]>,
    /// Effect inputs by index.
    inputs: Box<[Target]>,
    /// Per resource slot and parity.
    targets: Box<[[Target; 2]]>,
    /// Sanitize bind groups per resource slot and parity (frames used by `Sanitize`).
    sanitize: Box<[Option<[wgpu::BindGroup; 2]>]>,
    sanitize_pipeline: wgpu::ComputePipeline,
    /// Per plan step: a `Sanitize` its kernel already applied (recorded as nothing).
    sanitized: Box<[bool]>,
    staging: Box<[Option<CpuStaging>]>,
    rings: Box<[Option<ReadbackRing>]>,
    readback_scratch: Box<[u8]>,
    passes: Box<[(u32, Box<dyn GpuPass>)]>,
    /// Mip chains by texture resource (`GenerateMips`).
    mips: Box<[(ResSlot, super::texture::MipChain)]>,
    /// Level clears by texture resource.
    tex_clears: Box<[(ResSlot, super::texture::TextureClear)]>,
    /// Per kernel: the texel buffer → texture copy of the storage-texture fallback.
    texel_copies: Box<[Option<TexelCopy>]>,
    parity: usize,
    pixels: u32,
    /// Per kernel: the owner its GPU time is reported under (`telemetry_frames`, M1c-C1 X5),
    /// matching the CPU timings ([`crate::runtime::step_owner`]): the node of a one-node
    /// kernel, else `KERNEL_BIT | kernel`.
    kernel_owner: Box<[u32]>,
}

/// The telemetry owner of each kernel of `program` (see `GpuGraphRuntime::kernel_owner`).
fn kernel_owners(program: Option<&GraphProgram>, kernels: usize) -> Box<[u32]> {
    let mut out: Box<[u32]> = (0..kernels)
        .map(|k| crate::runtime::KERNEL_BIT | u32::try_from(k).unwrap_or(u32::MAX >> 1))
        .collect();
    if let Some(p) = program {
        for step in &p.steps {
            if let lux_graph::program::Step::Kernel { node, kernel, .. } = step
                && let Some(o) = out.get_mut(usize::from(*kernel))
            {
                *o = u32::from(*node);
            }
        }
    }
    out
}

impl GpuGraphRuntime {
    /// Builds the runtime: owned resources, uniforms, readback rings and every bind group
    /// (Worker/Compiler thread; blocking; wrapped in an error scope).
    ///
    /// # Errors
    /// [`GpuBuildError`].
    pub fn build(ctx: &GpuContext, desc: GpuGraphDesc<'_>) -> Result<Self, GpuBuildError> {
        scope::capture(&ctx.device, || Self::build_inner(ctx, desc))?
    }

    #[allow(clippy::too_many_lines)]
    fn build_inner(ctx: &GpuContext, desc: GpuGraphDesc<'_>) -> Result<Self, GpuBuildError> {
        let device = &ctx.device;
        let GpuGraphDesc {
            program,
            plan,
            kernels,
            exported,
            pixels,
            domain,
            columns,
            arena,
            swap_pairs,
            inputs,
            buffers,
            passes,
            pass_builders,
            carried,
            uniform_floats,
            control_regs,
            system,
            epoch,
        } = desc;

        // Validate steps against what was provided; size the feedback stores.
        let mut n_feedback = 0usize;
        for step in &plan.steps {
            match *step {
                PlanStep::GpuKernel { kernel } if kernel as usize >= kernels.len() => {
                    return Err(GpuBuildError::MissingKernel(kernel));
                }
                PlanStep::GpuPass { node }
                    if !passes.iter().any(|(n, _)| *n == node)
                        && !pass_builders.iter().any(|(n, _)| *n == node) =>
                {
                    return Err(GpuBuildError::MissingPass(node));
                }
                PlanStep::FeedbackSwap { fb } if usize::from(fb) >= swap_pairs.len() => {
                    return Err(GpuBuildError::MissingFeedback(fb));
                }
                PlanStep::FeedbackRead { fb, .. } | PlanStep::FeedbackWrite { fb, .. } => {
                    n_feedback = n_feedback.max(usize::from(fb) + 1);
                }
                PlanStep::InputFrame { index, .. } if usize::from(index) >= inputs.len() => {
                    return Err(GpuBuildError::MissingInput(index));
                }
                _ => {}
            }
        }

        // Owned resources: Pinned / Persistent (carried by key when they fit).
        let mut carried: Vec<Option<(StateKey, GpuResource)>> =
            carried.into_iter().map(Some).collect();
        let mut owned = Vec::with_capacity(plan.resources.len());
        for (i, pr) in plan.resources.iter().enumerate() {
            let slot = ResSlot::try_from(i).unwrap_or(ResSlot::MAX);
            let fresh = || {
                create_resource(device, &pr.desc, pixels).map_err(|e| GpuBuildError::Resource {
                    slot,
                    reason: e.to_string(),
                })
            };
            owned.push(match pr.lifetime {
                Lifetime::Transient { .. } | Lifetime::Exported => None,
                Lifetime::Persistent(key) => {
                    match take_carried(&mut carried, key, &pr.desc, pixels) {
                        Some(r) => Some(r),
                        None => Some(fresh()?),
                    }
                }
                _ => Some(fresh()?),
            });
        }
        let owned = owned.into_boxed_slice();

        // Kernel state buffers.
        let mut states: Vec<(StateKey, GpuResource)> = Vec::new();
        for k in &kernels {
            for r in &k.refs {
                if let IoRef::State { key, bytes } = *r
                    && !states.iter().any(|(k, _)| *k == key)
                {
                    let desc = ResourceDesc::Buffer {
                        bytes,
                        usage: lux_graph::plan::BufUsage::Storage,
                    };
                    let res = match take_carried(&mut carried, key, &desc, pixels) {
                        Some(r) => r,
                        None => create_resource(device, &desc, pixels)?,
                    };
                    states.push((key, res));
                }
            }
        }
        let feedback_stores: Box<[Target]> = (0..n_feedback)
            .map(|_| Target::of_frame(&GpuFrame::new(device, pixels)))
            .collect();
        let inputs: Box<[Target]> = inputs.iter().map(|f| Target::of_frame(f)).collect();

        let resolver = Resolver {
            plan: &plan,
            arena,
            owned: &owned,
            exported,
        };

        // Uniform sizes: the largest any kernel declares, at least the staged block.
        let mut params_bytes = (uniform_floats.div_ceil(4) as u64 * 16).max(16);
        let mut frame_bytes = FRAME_UNIFORM_BYTES;
        for k in &kernels {
            for b in &k.kernel.reflection.groups[abi::GROUP_UNIFORMS as usize] {
                if let BindingKind::Uniform { size } = b.kind {
                    match b.binding {
                        0 => params_bytes = params_bytes.max(size),
                        1 => frame_bytes = frame_bytes.max(size),
                        _ => {}
                    }
                }
            }
        }
        let uniform = |label, size: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.next_multiple_of(16),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        // Params binds as a uniform block (hand-written kernels) or as read-only storage
        // (generated kernels, deviation V12): one buffer usable as both.
        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.uniform.params"),
            size: params_bytes.next_multiple_of(16),
            usage: wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let storage_buf = |label, bytes: u64| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.max(16).next_multiple_of(16),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let derived_floats = program.as_ref().map_or(0, |p| p.derived_len as usize);
        // Storage for kernels, uniform for raster passes (fragment stages, `ImagePass`).
        let derived_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.uniform.derived"),
            size: (derived_floats as u64 * 4).max(16).next_multiple_of(16),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::UNIFORM
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // One control block per kernel: a `vec4` per kernel input port (at least one).
        let ctl_ports = |ki: usize| plan.kernel_io.get(ki).map_or(0, |io| io.args.len()).max(1);
        let mut ctl_bufs = Vec::with_capacity(kernels.len());
        for (ki, k) in kernels.iter().enumerate() {
            let declared = k.kernel.reflection.groups[abi::GROUP_UNIFORMS as usize]
                .iter()
                .any(|b| b.binding == 4);
            ctl_bufs
                .push(declared.then(|| storage_buf("lux.uniform.ctl", ctl_ports(ki) as u64 * 16)));
        }
        let ctl_stage_len: usize = (0..kernels.len()).map(ctl_ports).sum();
        let frame_buf = uniform("lux.uniform.frame", frame_bytes);
        let identity: Vec<u32>;
        let domain_slice: &[u32] = match domain {
            Some(d) => d,
            None => {
                identity = (0..pixels).collect();
                &identity
            }
        };
        let n_domain = u32::try_from(domain_slice.len()).unwrap_or(u32::MAX);
        let domain_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.domain"),
            size: (domain_slice.len() as u64 * 4).max(4),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !domain_slice.is_empty() {
            ctx.queue
                .write_buffer(&domain_buf, 0, bytemuck::cast_slice(domain_slice));
        }
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("lux.sampler.linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // Texel buffers of Texels-domain kernels without storage textures (one per kernel).
        let mut texel_copies: Vec<Option<TexelCopy>> = Vec::with_capacity(kernels.len());
        for k in &kernels {
            let mut copy = None;
            for (io, r) in k.io.iter().zip(k.refs.iter()) {
                if let (IoBinding::TexelBuf, IoRef::Res(slot)) = (io, *r) {
                    let Resolved::Res(GpuResource::Texture(t, _)) = resolver.resolve(slot)? else {
                        return Err(GpuBuildError::Resource {
                            slot,
                            reason: "TexelBuf: output is not a texture".to_owned(),
                        });
                    };
                    let (w, h) = (t.width(), t.height());
                    let bytes = u64::from(abi::texel_row_texels(w)) * u64::from(h) * 8;
                    copy = Some(TexelCopy {
                        buffer: device.create_buffer(&wgpu::BufferDescriptor {
                            label: Some("lux.texels.out"),
                            size: bytes.max(16),
                            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                            mapped_at_creation: false,
                        }),
                        texture: t.clone(),
                        w,
                        h,
                    });
                }
            }
            texel_copies.push(copy);
        }

        // Stand-ins of unconnected inputs.
        let (_dummy_tex, dummy_view) = super::raster::dummy_texture(ctx);
        let zero_frame = kernels
            .iter()
            .any(|k| {
                k.io.iter()
                    .zip(k.refs.iter())
                    .any(|(io, r)| *io == IoBinding::FrameIn && *r == IoRef::Unbound)
            })
            .then(|| GpuFrame::new(device, pixels));
        let unbound = Unbound {
            texture: &dummy_view,
            frame: zero_frame.as_ref(),
        };

        // Bind groups for both parities.
        let mut bind_groups = Vec::with_capacity(kernels.len());
        let mut invocations = Vec::with_capacity(kernels.len());
        for (ki, k) in kernels.iter().enumerate() {
            let kid = KernelId::try_from(ki).unwrap_or(KernelId::MAX);
            if k.refs.len() != k.io.len() {
                return Err(GpuBuildError::IoArity {
                    kernel: kid,
                    got: k.refs.len(),
                    want: k.io.len(),
                });
            }
            // The kernel's own domain (`RenderPlan::kernel_io`), else its fusion group's.
            let domain = plan
                .kernel_io
                .get(ki)
                .map(|io| io.domain)
                .filter(|d| matches!(d, lux_graph::fusion::Domain::Texels { .. }))
                .or_else(|| plan.fusion.groups.get(ki).map(|g| g.domain));
            invocations.push(match domain {
                Some(lux_graph::fusion::Domain::Texels { w, h }) => [w, h],
                _ => [n_domain, 1],
            });

            let mut g0_entries: Vec<wgpu::BindGroupEntry<'_>> = Vec::with_capacity(5);
            for b in &k.kernel.reflection.groups[abi::GROUP_UNIFORMS as usize] {
                let resource = match b.binding {
                    0 => params_buf.as_entire_binding(),
                    1 => frame_buf.as_entire_binding(),
                    2 => domain_buf.as_entire_binding(),
                    3 => derived_buf.as_entire_binding(),
                    _ => match ctl_bufs.get(ki).and_then(Option::as_ref) {
                        Some(c) => c.as_entire_binding(),
                        None => {
                            return Err(GpuBuildError::Resource {
                                slot: ResSlot::MAX,
                                reason: format!(
                                    "kernel {kid}: group 0 binding {} has no buffer",
                                    b.binding
                                ),
                            });
                        }
                    },
                };
                g0_entries.push(wgpu::BindGroupEntry {
                    binding: b.binding,
                    resource,
                });
            }
            let mut g1_entries = Vec::new();
            let kernel_columns = k.columns.as_ref().unwrap_or(columns);
            for b in &k.kernel.reflection.groups[abi::GROUP_PIXELS as usize] {
                let col = kernel_columns
                    .columns
                    .get(b.binding as usize)
                    .ok_or(GpuBuildError::MissingColumn(b.binding))?;
                g1_entries.push(wgpu::BindGroupEntry {
                    binding: b.binding,
                    resource: col.as_entire_binding(),
                });
            }
            let g0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.bg.uniforms"),
                layout: &k.kernel.uniform_layout,
                entries: &g0_entries,
            });
            let g1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.bg.pixels"),
                layout: &k.kernel.pixel_layout,
                entries: &g1_entries,
            });
            let texel_buf = texel_copies
                .get(ki)
                .and_then(Option::as_ref)
                .map(|c| &c.buffer);
            let g2 = |parity: usize| -> Result<wgpu::BindGroup, GpuBuildError> {
                Self::io_bind_group(
                    device, k, &resolver, &states, &buffers, swap_pairs, parity, &sampler,
                    texel_buf, &unbound,
                )
            };
            let even = g2(0)?;
            let odd = g2(1)?;
            bind_groups.push([[g0.clone(), g1.clone(), even], [g0, g1, odd]]);
        }

        // Targets of non-kernel steps, per parity. Every slot is resolved; an unresolvable
        // slot is an error only if a step uses it.
        let used = |slot: ResSlot| {
            plan.steps.iter().any(|s| match *s {
                PlanStep::Clear { res, .. } | PlanStep::Sanitize { res } => res == slot,
                PlanStep::Upload { dst, .. }
                | PlanStep::Fill { dst, .. }
                | PlanStep::FeedbackRead { dst, .. }
                | PlanStep::InputFrame { dst, .. } => dst == slot,
                PlanStep::FeedbackWrite { src, .. } => src == Some(slot),
                PlanStep::ReadbackIssue { src, .. } => src == slot,
                PlanStep::Copy { src, dst } => src == slot || dst == slot,
                _ => false,
            })
        };
        let mut targets = Vec::with_capacity(plan.resources.len());
        for i in 0..plan.resources.len() {
            let slot = ResSlot::try_from(i).unwrap_or(ResSlot::MAX);
            let pair = [
                resolver.target(swap_slot(slot, swap_pairs, 0)),
                resolver.target(swap_slot(slot, swap_pairs, 1)),
            ];
            match pair {
                [Ok(a), Ok(b)] => targets.push([a, b]),
                [Err(e), _] | [_, Err(e)] if used(slot) => return Err(e),
                _ => targets.push([Target::None, Target::None]),
            }
        }

        // Sanitize steps the kernel right before them already applied when storing (02 §3.8;
        // only over every pixel: a partial domain leaves the rest of the frame to the pass).
        let sanitized: Box<[bool]> = (0..plan.steps.len())
            .map(|i| {
                domain.is_none()
                    && plan
                        .sanitize_writer(i)
                        .and_then(|k| kernels.get(usize::try_from(k).ok()?))
                        .is_some_and(|k| k.sanitizes_output)
            })
            .collect();

        // Sanitize bind groups.
        let mut sanitize = Vec::with_capacity(plan.resources.len());
        for (i, t) in targets.iter().enumerate() {
            let slot = ResSlot::try_from(i).unwrap_or(ResSlot::MAX);
            let wanted = plan.steps.iter().enumerate().any(|(si, s)| {
                matches!(*s, PlanStep::Sanitize { res } if res == slot)
                    && !sanitized.get(si).copied().unwrap_or(false)
            });
            if !wanted {
                sanitize.push(None);
                continue;
            }
            let mk = |t: &Target| -> Result<wgpu::BindGroup, GpuBuildError> {
                let Target::Frame { rgbw, alpha, .. } = t else {
                    return Err(GpuBuildError::Resource {
                        slot,
                        reason: "Sanitize needs a frame".to_owned(),
                    });
                };
                Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.bg.sanitize"),
                    layout: &system.sanitize_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: rgbw.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: alpha.as_entire_binding(),
                        },
                    ],
                }))
            };
            sanitize.push(Some([mk(&t[0])?, mk(&t[1])?]));
        }

        // Upload staging and readback rings.
        let mut staging: Vec<Option<CpuStaging>> =
            (0..plan.resources.len()).map(|_| None).collect();
        let mut ring_bytes: Vec<u64> = Vec::new();
        for step in &plan.steps {
            match *step {
                PlanStep::Upload { src, dst } => {
                    let pr = resolver.planned(dst)?;
                    let entry =
                        staging
                            .get_mut(src as usize)
                            .ok_or_else(|| GpuBuildError::Resource {
                                slot: src,
                                reason: "upload source out of range".to_owned(),
                            })?;
                    *entry = Some(match pr.desc {
                        ResourceDesc::FrameBuf { .. } => {
                            CpuStaging::Frame(Frame::new(pixels as usize))
                        }
                        ResourceDesc::FieldBuf { elem } => CpuStaging::Floats(
                            vec![0.0; pixels as usize * super::arena::elem_lanes(elem) as usize]
                                .into_boxed_slice(),
                        ),
                        _ => {
                            return Err(GpuBuildError::Resource {
                                slot: dst,
                                reason: "upload target must be a frame or field".to_owned(),
                            });
                        }
                    });
                }
                PlanStep::ReadbackIssue { src, ring } => {
                    let bytes = match resolver.target(src)? {
                        Target::Frame { len, .. } => {
                            u64::from(len.max(1)) * abi::FRAME_BYTES_PER_PIXEL
                        }
                        Target::Buffer(b) => b.size(),
                        _ => {
                            return Err(GpuBuildError::Resource {
                                slot: src,
                                reason: "readback source must be a buffer or frame".to_owned(),
                            });
                        }
                    };
                    let r = usize::from(ring);
                    if ring_bytes.len() <= r {
                        ring_bytes.resize(r + 1, 0);
                    }
                    ring_bytes[r] = ring_bytes[r].max(bytes);
                }
                _ => {}
            }
        }
        let rings: Box<[Option<ReadbackRing>]> = ring_bytes
            .iter()
            .map(|&b| (b > 0).then(|| ReadbackRing::new(device, b)))
            .collect();
        let scratch = ring_bytes.iter().copied().max().unwrap_or(0);

        // Mip chains of the textures the plan regenerates.
        let mut mips: Vec<(ResSlot, super::texture::MipChain)> = Vec::new();
        for step in &plan.steps {
            if let PlanStep::GenerateMips { tex } = *step
                && !mips.iter().any(|(s, _)| *s == tex)
            {
                let Resolved::Res(GpuResource::Texture(t, _)) = resolver.resolve(tex)? else {
                    return Err(GpuBuildError::Resource {
                        slot: tex,
                        reason: "GenerateMips: not a texture".to_owned(),
                    });
                };
                mips.push((tex, super::texture::MipChain::new(device, &system.mip, t)?));
            }
        }

        // First use of every texture-reading pipeline with the textures and sampler it reads
        // at its bind site ([`super::warm`]; buffers and storage targets stay scratch, so no
        // live resource is written): drivers may specialise texture functions on texture and
        // sampler state, which the pipeline cache's scratch warm-up cannot know.
        let mut warm = super::Warmup::new(ctx);
        let mut warm_ok = true;
        for (ki, k) in kernels.iter().enumerate() {
            if !k.io.contains(&IoBinding::TextureIn) {
                continue;
            }
            let texel_buf = texel_copies
                .get(ki)
                .and_then(Option::as_ref)
                .map(|c| &c.buffer);
            let bound = Self::io_bound(
                k, &resolver, &states, &buffers, swap_pairs, 0, texel_buf, &unbound,
            )?;
            let textures: Vec<wgpu::BindGroupEntry<'_>> = io_entries(&bound, &sampler)
                .into_iter()
                .filter(|e| {
                    matches!(
                        e.resource,
                        wgpu::BindingResource::TextureView(_) | wgpu::BindingResource::Sampler(_)
                    )
                })
                .collect();
            // Storage texture views are written by the kernel: never live.
            let storage: Vec<u32> = textures
                .iter()
                .filter(|e| {
                    k.kernel.reflection.groups[abi::GROUP_IO as usize]
                        .iter()
                        .any(|b| {
                            b.binding == e.binding
                                && matches!(b.kind, BindingKind::StorageTexture { .. })
                        })
                })
                .map(|e| e.binding)
                .collect();
            let sampled: Vec<wgpu::BindGroupEntry<'_>> = textures
                .into_iter()
                .filter(|e| !storage.contains(&e.binding))
                .collect();
            warm_ok &= k.kernel.record_warm(&mut warm, &sampled).is_ok();
        }
        for (slot, _) in &mips {
            if let Ok(Resolved::Res(GpuResource::Texture(t, _))) = resolver.resolve(*slot) {
                warm_ok &= super::texture::MipChain::record_warm(&system.mip, t, &mut warm).is_ok();
            }
        }
        if warm_ok {
            // Counted on the context (`warm_stats`); a rejected warm-up leaves the runtime valid.
            let _ = warm.run();
        }

        // Level clears of texture resources a step may clear (texel kernel outputs, Clear).
        let mut tex_clears: Vec<(ResSlot, super::texture::TextureClear)> = Vec::new();
        for step in &plan.steps {
            let slot = match *step {
                PlanStep::GpuKernel { kernel } => match plan.kernel_io.get(kernel as usize) {
                    Some(io) => match io.out {
                        KernelOut::Texture(s) => s,
                        _ => continue,
                    },
                    None => continue,
                },
                PlanStep::Clear { res, .. } => res,
                _ => continue,
            };
            if tex_clears.iter().any(|(s, _)| *s == slot) {
                continue;
            }
            if let Ok(Resolved::Res(GpuResource::Texture(t, _))) = resolver.resolve(slot) {
                tex_clears.push((slot, super::texture::TextureClear::new(t)));
            }
        }

        // Node passes that bind this runtime's buffers.
        let mut passes = passes;
        if !pass_builders.is_empty() {
            let (_dummy_tex, dummy_view) = super::raster::dummy_texture(ctx);
            let cx = PassBuildCx {
                ctx,
                params: &params_buf,
                frame: &frame_buf,
                derived: &derived_buf,
                sampler: &sampler,
                pixels,
                resolver: &resolver,
                swap_pairs,
                dummy: &dummy_view,
            };
            for (node, b) in pass_builders {
                passes.push((node, b.build(&cx)?));
            }
        }

        let mut uniforms = vec![0.0f32; (params_bytes / 4) as usize].into_boxed_slice();
        let mut n_controls = control_regs;
        if let Some(p) = &program {
            let n = p.params.defaults.len().min(uniforms.len());
            uniforms[..n].copy_from_slice(&p.params.defaults[..n]);
            n_controls = n_controls.max(p.control_regs);
        }
        let controls = vec![[0.0f32; 4]; usize::from(n_controls)].into_boxed_slice();

        let belt = {
            let bufs = [&params_buf, &frame_buf, &derived_buf]
                .into_iter()
                .chain(ctl_bufs.iter().flatten());
            let (bytes, writes) = bufs.fold((0u64, 0usize), |(b, n), buf| {
                (b + UploadBelt::footprint(buf.size()), n + 1)
            });
            UploadBelt::new(device, bytes, writes)
        };
        let kernel_owner = kernel_owners(program.as_deref(), kernels.len());
        Ok(Self {
            kernels: kernels.iter().map(|k| Arc::clone(&k.kernel)).collect(),
            kernel_owner,
            program,
            plan,
            exported,
            queue: ctx.queue.clone(),
            epoch,
            bind_groups: bind_groups.into_boxed_slice(),
            invocations: invocations.into_boxed_slice(),
            params_buf,
            frame_buf,
            _domain_buf: domain_buf,
            derived_buf,
            derived: vec![0.0; derived_floats].into_boxed_slice(),
            disabled: vec![false; ctl_bufs.len()].into_boxed_slice(),
            ctl_bufs: ctl_bufs.into_boxed_slice(),
            ctl_stage: vec![[0.0; 4]; ctl_stage_len].into_boxed_slice(),
            belt,
            uniforms,
            frame: FrameUniform {
                n_domain,
                ..FrameUniform::default()
            },
            controls,
            owned,
            states: states.into_boxed_slice(),
            feedback_stores,
            inputs,
            targets: targets.into_boxed_slice(),
            sanitize: sanitize.into_boxed_slice(),
            sanitize_pipeline: system.sanitize.clone(),
            sanitized,
            staging: staging.into_boxed_slice(),
            rings,
            readback_scratch: vec![0u8; scratch as usize].into_boxed_slice(),
            passes: passes.into_boxed_slice(),
            mips: mips.into_boxed_slice(),
            tex_clears: tex_clears.into_boxed_slice(),
            texel_copies: texel_copies.into_boxed_slice(),
            parity: 0,
            pixels,
        })
    }

    /// Group-2 bind group of kernel `k` for `parity`.
    #[allow(clippy::too_many_arguments)]
    fn io_bind_group(
        device: &wgpu::Device,
        k: &KernelBinding,
        resolver: &Resolver<'_>,
        states: &[(StateKey, GpuResource)],
        buffers: &[wgpu::Buffer],
        swap_pairs: &[(ResSlot, ResSlot)],
        parity: usize,
        sampler: &wgpu::Sampler,
        texel_buf: Option<&wgpu::Buffer>,
        unbound: &Unbound<'_>,
    ) -> Result<wgpu::BindGroup, GpuBuildError> {
        // Resolve first (views must outlive the entries).
        let bound = Self::io_bound(
            k, resolver, states, buffers, swap_pairs, parity, texel_buf, unbound,
        )?;
        let entries = io_entries(&bound, sampler);
        Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lux.bg.io"),
            layout: &k.kernel.io_layout,
            entries: &entries,
        }))
    }

    /// The resources of kernel `k`'s group 2 for `parity`, in `k.io` order.
    #[allow(clippy::too_many_arguments)]
    fn io_bound<'a>(
        k: &KernelBinding,
        resolver: &'a Resolver<'_>,
        states: &'a [(StateKey, GpuResource)],
        buffers: &'a [wgpu::Buffer],
        swap_pairs: &[(ResSlot, ResSlot)],
        parity: usize,
        texel_buf: Option<&'a wgpu::Buffer>,
        unbound: &Unbound<'a>,
    ) -> Result<Vec<Bound<'a>>, GpuBuildError> {
        let mut bound: Vec<Bound<'a>> = Vec::with_capacity(k.io.len());
        for (io, r) in k.io.iter().zip(k.refs.iter()) {
            if *io == IoBinding::TexelBuf {
                let buf = texel_buf.ok_or_else(|| GpuBuildError::Resource {
                    slot: ResSlot::MAX,
                    reason: "TexelBuf without a texel buffer".to_owned(),
                })?;
                bound.push(Bound::Buffer(buf));
                continue;
            }
            if *r == IoRef::Unbound {
                bound.push(match (io, unbound.frame) {
                    (IoBinding::TextureIn, _) => Bound::Sampled(unbound.texture),
                    (IoBinding::FrameIn, Some(f)) => Bound::Frame(f),
                    _ => {
                        return Err(GpuBuildError::Resource {
                            slot: ResSlot::MAX,
                            reason: format!("{io:?} cannot be unbound"),
                        });
                    }
                });
                continue;
            }
            let (slot, res) = match *r {
                IoRef::Res(slot) => {
                    let slot = swap_slot(slot, swap_pairs, parity);
                    (slot, resolver.resolve(slot)?)
                }
                IoRef::State { key, .. } => {
                    let Some((_, res)) = states.iter().find(|(k, _)| *k == key) else {
                        return Err(GpuBuildError::Resource {
                            slot: ResSlot::MAX,
                            reason: format!("state buffer {key:?} missing"),
                        });
                    };
                    (ResSlot::MAX, Resolved::Res(res))
                }
                IoRef::Unbound => continue,
                IoRef::Buffer(i) => {
                    let buf = buffers
                        .get(usize::from(i))
                        .ok_or(GpuBuildError::MissingBuffer(i))?;
                    if !matches!(io, IoBinding::Mask | IoBinding::FieldIn) {
                        return Err(GpuBuildError::Resource {
                            slot: ResSlot::MAX,
                            reason: format!("{io:?}: extra buffers bind only as masks/fields"),
                        });
                    }
                    bound.push(Bound::Buffer(buf));
                    continue;
                }
            };
            let bad = |why: &str| GpuBuildError::Resource {
                slot,
                reason: format!("{io:?}: {why}"),
            };
            bound.push(match (io, res) {
                (IoBinding::FrameIn | IoBinding::FrameOut, Resolved::Frame(f)) => Bound::Frame(f),
                (
                    IoBinding::FrameIn | IoBinding::FrameOut,
                    Resolved::Res(GpuResource::Frame(f)),
                ) => Bound::Frame(f),
                (
                    IoBinding::FieldIn | IoBinding::FieldOut | IoBinding::State | IoBinding::Mask,
                    Resolved::Res(GpuResource::Buffer(b)),
                ) => Bound::Buffer(b),
                (IoBinding::TextureIn, Resolved::Res(GpuResource::Texture(_, v))) => {
                    Bound::Sampled(v)
                }
                (IoBinding::TextureOut, Resolved::Res(GpuResource::Texture(t, _))) => {
                    Bound::Storage(t.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: 0,
                        mip_level_count: Some(1),
                        ..Default::default()
                    }))
                }
                _ => return Err(bad("resource kind does not match the binding")),
            });
        }
        Ok(bound)
    }

    /// The staged uniform block (ParamBlock, derived values and controls as codegen lays them
    /// out), uploaded at `ComposeParams`. RT-safe.
    pub fn uniforms_mut(&mut self) -> &mut [f32] {
        &mut self.uniforms
    }

    /// Control registers (`Fill` sources, `ReadbackConsume` destinations, kernel control
    /// inputs). RT-safe.
    pub fn controls_mut(&mut self) -> &mut [[f32; 4]] {
        &mut self.controls
    }

    /// The staged derived uniforms (written by the CPU `prepare` of the kernel nodes),
    /// uploaded at `ComposeParams`. RT-safe.
    pub fn derived_mut(&mut self) -> &mut [f32] {
        &mut self.derived
    }

    /// Enables or disables kernel `kernel` for the next [`GpuRecorder::record`]: a disabled
    /// kernel's output is cleared instead of dispatched (the CPU runtime's behaviour when a
    /// member is quarantined or its `prepare` fails). RT-safe.
    pub fn set_kernel_enabled(&mut self, kernel: KernelId, enabled: bool) {
        if let Some(d) = self.disabled.get_mut(kernel as usize) {
            *d = !enabled;
        }
    }

    /// Stages the control block of every kernel from the control registers (kernel input
    /// port `p` reads `RenderPlan::kernel_io[k].args[p]`, grey inputs broadcast `.x`).
    fn stage_kernel_controls(&mut self) {
        let mut at = 0usize;
        for io in &self.plan.kernel_io {
            let ports = io.args.len().max(1);
            let Some(block) = self.ctl_stage.get_mut(at..at + ports) else {
                break;
            };
            for (dst, arg) in block.iter_mut().zip(
                io.args
                    .iter()
                    .chain(std::iter::repeat(&lux_graph::plan::KernelArg::None)),
            ) {
                *dst = match *arg {
                    lux_graph::plan::KernelArg::Control(c) => self
                        .controls
                        .get(usize::from(c))
                        .copied()
                        .unwrap_or([0.0; 4]),
                    lux_graph::plan::KernelArg::ControlGray(c) => {
                        let g = self.controls.get(usize::from(c)).map_or(0.0, |v| v[0]);
                        [g, g, g, 0.0]
                    }
                    _ => [0.0; 4],
                };
            }
            at += ports;
        }
    }

    /// Control register `c`.
    #[must_use]
    pub fn control(&self, c: u16) -> Option<[f32; 4]> {
        self.controls.get(usize::from(c)).copied()
    }

    /// Sets the frame uniform for this tick (`n_domain` is kept from the build). RT-safe.
    pub fn set_frame(&mut self, mut frame: FrameUniform) {
        frame.n_domain = self.frame.n_domain;
        self.frame = frame;
    }

    /// Staged CPU data of upload source `src` (the CPU runtime writes CPU-node outputs here
    /// before `record`). RT-safe.
    pub fn staging_mut(&mut self, src: ResSlot) -> Option<&mut CpuStaging> {
        self.staging.get_mut(src as usize).and_then(Option::as_mut)
    }

    /// Mutable view of a staged frame. RT-safe.
    pub fn staged_frame_mut(&mut self, src: ResSlot) -> Option<FrameMut<'_>> {
        match self.staging_mut(src)? {
            CpuStaging::Frame(f) => Some(f.view_mut()),
            CpuStaging::Floats(_) => None,
        }
    }

    /// Counters of the per-frame uniform uploads.
    #[must_use]
    pub fn upload_stats(&self) -> super::upload::UploadStats {
        self.belt.stats()
    }

    /// Start of tick (before the CPU partition runs): for every `ReadbackFrameConsume` step,
    /// takes the newest completed download of its ring and hands `(dst, bytes)` to `f` (packed
    /// frame bytes, `super::frame::unpack_frame` layout). A ring with nothing new keeps the
    /// destination's previous contents (one frame of latency, `W0502`). Returns how many
    /// destinations were refreshed. RT-safe: no allocation.
    pub fn consume_frame_readbacks(&mut self, mut f: impl FnMut(ResSlot, &[u8])) -> usize {
        let mut n = 0usize;
        for step in &self.plan.steps {
            if let PlanStep::ReadbackFrameConsume { ring, dst } = *step
                && let Some(Some(r)) = self.rings.get_mut(usize::from(ring))
            {
                let bytes = (r.bytes() as usize).min(self.readback_scratch.len());
                if r.try_consume(self.epoch, &mut self.readback_scratch[..bytes]) {
                    f(dst, &self.readback_scratch[..bytes]);
                    n += 1;
                }
            }
        }
        n
    }

    /// Readback rings (stats).
    pub fn rings(&self) -> impl Iterator<Item = &ReadbackRing> {
        self.rings.iter().flatten()
    }

    /// Current feedback parity (0 or 1).
    #[must_use]
    pub fn parity(&self) -> usize {
        self.parity
    }

    /// Epoch the runtime was built for.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Pixel count.
    #[must_use]
    pub fn pixels(&self) -> u32 {
        self.pixels
    }

    /// Takes the persistent resources and kernel state buffers (with their state keys) so the
    /// next epoch's build can carry them (Control side, after the swap retired this runtime).
    pub fn take_persistent(&mut self) -> Vec<(StateKey, GpuResource)> {
        let mut out = Vec::new();
        for (pr, res) in self.plan.resources.iter().zip(self.owned.iter_mut()) {
            if let Lifetime::Persistent(key) = pr.lifetime
                && let Some(r) = res.take()
            {
                out.push((key, r));
            }
        }
        out.extend(std::mem::take(&mut self.states).into_vec());
        out
    }

    fn target(&self, slot: ResSlot) -> &Target {
        self.targets
            .get(slot as usize)
            .map_or(&Target::None, |t| &t[self.parity])
    }

    fn upload(&self, src: ResSlot, dst: ResSlot) {
        let Some(Some(stage)) = self.staging.get(src as usize) else {
            return;
        };
        match (stage, self.target(dst)) {
            (CpuStaging::Frame(f), Target::Frame { rgbw, alpha, len }) => {
                upload_planes(&self.queue, rgbw, alpha, *len, f.view());
            }
            (CpuStaging::Floats(v), Target::Buffer(b)) => {
                let bytes: &[u8] = bytemuck::cast_slice(v);
                let n = (bytes.len() as u64).min(b.size()) as usize / 4 * 4;
                if n > 0 {
                    driver(|| self.queue.write_buffer(b, 0, &bytes[..n]));
                }
            }
            _ => {}
        }
    }

    fn fill(&self, src: ValueRef, dst: ResSlot) {
        let v = match src {
            ValueRef::Control(c) => self.control(c).unwrap_or([0.0; 4]),
            ValueRef::ControlGray(c) => {
                let g = self.control(c).map_or(0.0, |v| v[0]);
                [g, g, g, 0.0]
            }
            _ => [0.0; 4],
        };
        let Target::Frame { rgbw, alpha, len } = self.target(dst) else {
            return;
        };
        let n = u64::from(*len);
        let (Some(rs), Some(as_)) = (
            wgpu::BufferSize::new(n * super::frame::RGBW_BYTES_PER_PIXEL),
            wgpu::BufferSize::new(n * super::frame::ALPHA_BYTES_PER_PIXEL),
        ) else {
            return;
        };
        let lo = pack_f16x2(v[0], v[1]).to_le_bytes();
        let hi = pack_f16x2(v[2], v[3]).to_le_bytes();
        let px = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1], hi[2], hi[3]];
        let one = 1.0f32.to_le_bytes();
        driver(|| {
            if let Some(mut view) = self.queue.write_buffer_with(rgbw, 0, rs) {
                view.slice(..)
                    .write_iter(std::iter::repeat_n(px, *len as usize).flatten());
            }
            if let Some(mut view) = self.queue.write_buffer_with(alpha, 0, as_) {
                view.slice(..)
                    .write_iter(std::iter::repeat_n(one, *len as usize).flatten());
            }
        });
    }
}

impl GpuRecorder for GpuGraphRuntime {
    #[allow(clippy::too_many_lines)]
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        let plan = Arc::clone(&self.plan);
        let mut swapped = false;
        for (si, step) in plan.steps.iter().enumerate() {
            match *step {
                PlanStep::ReadbackConsume { ring, dst } => {
                    let Some(Some(r)) = self.rings.get_mut(usize::from(ring)) else {
                        continue;
                    };
                    let n = (r.bytes() as usize).min(self.readback_scratch.len());
                    if r.try_consume(self.epoch, &mut self.readback_scratch[..n])
                        && let (Some(c), Some(b)) = (
                            self.controls.get_mut(usize::from(dst)),
                            self.readback_scratch.get(..4),
                        )
                    {
                        c[0] = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    }
                }
                PlanStep::ComposeParams => {
                    self.stage_kernel_controls();
                    let params: &[u8] = bytemuck::cast_slice(&self.uniforms);
                    let frame: &[u8] = bytemuck::bytes_of(&self.frame);
                    let derived: &[u8] = bytemuck::cast_slice(&self.derived);
                    let belt = &mut self.belt;
                    belt.begin();
                    belt.stage(&self.queue, &self.params_buf, params);
                    belt.stage(&self.queue, &self.frame_buf, frame);
                    belt.stage(&self.queue, &self.derived_buf, derived);
                    let mut at = 0usize;
                    for (ki, buf) in self.ctl_bufs.iter().enumerate() {
                        let ports = self
                            .plan
                            .kernel_io
                            .get(ki)
                            .map_or(0, |io| io.args.len())
                            .max(1);
                        if let (Some(buf), Some(block)) = (buf, self.ctl_stage.get(at..at + ports))
                        {
                            belt.stage(&self.queue, buf, bytemuck::cast_slice(block));
                        }
                        at += ports;
                    }
                    // The copies precede every dispatch of this program in the encoder.
                    belt.end(enc.encoder());
                }
                PlanStep::Upload { src, dst } => self.upload(src, dst),
                PlanStep::Fill { src, dst } => self.fill(src, dst),
                PlanStep::GpuPass { node } => {
                    enc.owner = node;
                    let parity = self.parity;
                    if let Some((_, pass)) = self.passes.iter_mut().find(|(n, _)| *n == node) {
                        pass.stage(&self.derived);
                        pass.record_with(enc, parity);
                    }
                }
                PlanStep::GenerateMips { tex } => {
                    if let Some((_, chain)) = self.mips.iter().find(|(s, _)| *s == tex) {
                        chain.record(enc);
                    }
                }
                PlanStep::GpuKernel { kernel } => {
                    let k = kernel as usize;
                    if self.disabled.get(k).copied().unwrap_or(false) {
                        if let Some(KernelOut::Frame(out) | KernelOut::Texture(out)) =
                            plan.kernel_io.get(k).map(|io| io.out)
                        {
                            match self.target(out) {
                                Target::Frame { rgbw, alpha, .. } => {
                                    enc.clear_buffer(rgbw);
                                    enc.clear_buffer(alpha);
                                }
                                Target::Buffer(b) => enc.clear_buffer(b),
                                // A failed texel kernel leaves a transparent texture (every
                                // level), like the CPU's `CpuImage::clear`.
                                Target::Texture => {
                                    if let Some((_, c)) =
                                        self.tex_clears.iter().find(|(s, _)| *s == out)
                                    {
                                        c.record(enc);
                                    }
                                }
                                Target::None => {}
                            }
                        }
                        continue;
                    }
                    if let (Some(kern), Some(bg), Some(inv)) = (
                        self.kernels.get(k),
                        self.bind_groups.get(k),
                        self.invocations.get(k),
                    ) {
                        let [g0, g1, g2] = &bg[self.parity];
                        enc.owner = self
                            .kernel_owner
                            .get(k)
                            .copied()
                            .unwrap_or(crate::runtime::KERNEL_BIT | kernel);
                        enc.dispatch(kern, [g0, g1, g2], *inv);
                    }
                    if let Some(Some(copy)) = self.texel_copies.get(k) {
                        copy.record(enc);
                    }
                }
                PlanStep::Clear { res, .. } => match self.target(res) {
                    Target::Frame { rgbw, alpha, .. } => {
                        enc.clear_buffer(rgbw);
                        enc.clear_buffer(alpha);
                    }
                    Target::Buffer(b) => enc.clear_buffer(b),
                    Target::Texture => {
                        if let Some((_, c)) = self.tex_clears.iter().find(|(s, _)| *s == res) {
                            c.record(enc);
                        }
                    }
                    Target::None => {}
                },
                PlanStep::Copy { src, dst } => {
                    copy_frame(enc, self.target(src), self.target(dst));
                }
                PlanStep::FeedbackRead { fb, dst } => {
                    if let Some(store) = self.feedback_stores.get(usize::from(fb)) {
                        copy_frame(enc, store, self.target(dst));
                    }
                }
                PlanStep::FeedbackWrite { fb, src } => {
                    if let Some(store) = self.feedback_stores.get(usize::from(fb)) {
                        let src = src.map_or(&Target::None, |s| self.target(s));
                        copy_frame(enc, src, store);
                    }
                }
                PlanStep::InputFrame { index, dst } => {
                    if let Some(input) = self.inputs.get(usize::from(index)) {
                        copy_frame(enc, input, self.target(dst));
                    }
                }
                PlanStep::Sanitize { .. } if self.sanitized.get(si).copied().unwrap_or(false) => {}
                PlanStep::Sanitize { res } => {
                    if let (Some(Some(bgs)), Target::Frame { len, .. }) =
                        (self.sanitize.get(res as usize), self.target(res))
                    {
                        let groups = workgroups(*len, 256);
                        if groups > 0 {
                            let bg = &bgs[self.parity];
                            let pipeline = &self.sanitize_pipeline;
                            enc.dispatch_groups(
                                pipeline,
                                &[bg],
                                [groups, 1, 1],
                                Some(super::timer::UNTRACKED),
                            );
                        }
                    }
                }
                PlanStep::ReadbackIssue { src, ring } => {
                    let Some(Some(r)) = self.rings.get_mut(usize::from(ring)) else {
                        continue;
                    };
                    let t = self
                        .targets
                        .get(src as usize)
                        .map_or(&Target::None, |t| &t[self.parity]);
                    match t {
                        Target::Frame { rgbw, alpha, len } => {
                            r.issue_planes(enc.encoder(), rgbw, alpha, *len, self.epoch);
                        }
                        Target::Buffer(b) => r.issue(enc.encoder(), b, self.epoch),
                        _ => {}
                    }
                }
                // All pairs swap every frame (step 8 runs for each pair): one parity bit.
                PlanStep::FeedbackSwap { .. } => swapped = true,
                // CPU-side steps (run by the CPU runtime before `record`) and future kinds.
                _ => {}
            }
        }
        if swapped {
            self.parity ^= 1;
        }
    }
}

/// One resolved group-2 resource of a kernel ([`GpuGraphRuntime::io_bound`]).
enum Bound<'a> {
    Frame(&'a GpuFrame),
    Buffer(&'a wgpu::Buffer),
    Sampled(&'a wgpu::TextureView),
    Storage(wgpu::TextureView),
}

/// The group-2 bind group entries of `bound` (bindings expand as [`super::pipeline::io_expansion`]).
fn io_entries<'b>(
    bound: &'b [Bound<'_>],
    sampler: &'b wgpu::Sampler,
) -> Vec<wgpu::BindGroupEntry<'b>> {
    let mut entries: Vec<wgpu::BindGroupEntry<'b>> = Vec::with_capacity(bound.len() * 2);
    let mut binding = 0u32;
    for b in bound {
        match b {
            Bound::Frame(f) => {
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: f.rgbw.as_entire_binding(),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: binding + 1,
                    resource: f.alpha.as_entire_binding(),
                });
                binding += 2;
            }
            Bound::Buffer(buf) => {
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: buf.as_entire_binding(),
                });
                binding += 1;
            }
            Bound::Sampled(v) => {
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(v),
                });
                entries.push(wgpu::BindGroupEntry {
                    binding: binding + 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                });
                binding += 2;
            }
            Bound::Storage(v) => {
                entries.push(wgpu::BindGroupEntry {
                    binding,
                    resource: wgpu::BindingResource::TextureView(v),
                });
                binding += 1;
            }
        }
    }
    entries
}
