//! The GPU half of a compiled show (01 §8.4, 02 §6.12, M1d-interfaces D7 and §7): built on the
//! Compiler thread next to the CPU runtimes, moved to Render in [`ShowSwap::gpu`], recorded
//! into **one** command encoder per tick and submitted once.
//!
//! # What runs where
//!
//! | Part | GPU backend |
//! |---|---|
//! | Control nodes, param composition, kernel `prepare` | CPU ([`GraphRuntime::eval_controls`]) |
//! | Kernel bodies (single and fused) | GPU: WGSL emitted from the very `VmProgram` the VM runs ([`lux_graph::wgsl::emit_program`]) |
//! | Feedback pairs (02 §6.7) | GPU: copies into / out of the executor's persistent feedback stores |
//! | Texel kernels, mip chains, texture sampling (M1c-B1 §4) | GPU: kernels in the plan's Texels domain into `rgba16float` textures (or packed texels + copy), `GenerateMips` passes |
//! | `comp.blend` | GPU `BlendPass` |
//! | WGSL shader nodes (02 §10) | GPU: Field / Pixel shaders inside the fused kernels, Image shaders as `ImagePass`es ([`crate::gpu_shader`]) |
//! | GPU-lowered CPU nodes (`gen.fire`) | GPU: a node pass ([`lux_render::gpu::fire_pass`]) over the node's per-pixel state (carried and remapped like kernel state); the control part (`CpuNode::prepare`) runs with the other control parts |
//! | CPU-only nodes (none built in) | CPU partition of the instance ([`GraphRuntime::eval_partition`]), uploaded in the same tick (no latency); a GPU frame such a node reads is read back with one frame of latency (`W0502`) |
//! | `node_tap` values (01-10) | read back from the device (pinned registers; one frame of latency), so a tap never moves an instance off the GPU; a tap whose primary instance does not play runs its preview instance in the same encoder |
//! | Programs with no GPU lowering (no output, an effect input outside an insert chain, a failed build) | CPU ([`GraphRuntime::eval`]), output uploaded into the instance's exported frame |
//! | Mixer control (solo, launches, fade) | CPU ([`MixerRt::update`]) |
//! | Mixer pixels and the master epilogue (no limiter, 09 D7) | GPU ([`MixerGpu`]) |
//! | Insert effects (05-6) | GPU: the effect instance's kernels, recorded by the mixer at its chain position, reading the strip frame through `InputFrame` |
//! | Strip and master meters (05-11) | GPU reduction, downloaded through a second [`ReadbackRing`] |
//! | Colour pass and output encode | CPU, from the downloaded master frame |
//!
//! An insert effect whose graph cannot run on the GPU cannot read the GPU strip frame, so such
//! a show compiles for the CPU as a whole (a [`codes::GPU_BUILD`] warning names the insert).
//! Every other fallback is per instance and reported as a [`codes::GPU_FALLBACK`] info
//! diagnostic, never silently — except the editor preview instances of `node_tap`
//! ([`GraphOwner::Preview`]), which are CPU by design and never mixed.
//!
//! The controls of a running insert instance are evaluated even when its strip frame turns
//! out empty on the GPU (the CPU mixer skips the chain then); this affects only stateful
//! control nodes of effect graphs on silent strips.
//!
//! # Latency and determinism
//!
//! The master frame reaches the CPU through a [`ReadbackRing`] that never waits: in the live
//! engine ([`Latency::Pipelined`]) the colour pass uses the download submitted a fixed number of
//! ticks earlier (1, or 2 while the GPU's completion needs it; 01 §8.4), and no GPU work is
//! submitted while every download is still in flight (backpressure); until a download of the
//! current epoch completes the last good frame is held (also across recompiles, see
//! [`GpuShow::inherit_master`]). Offline renders and parity tests use [`Latency::Synchronous`]:
//! the tick waits for its own download, so frame `k` of the GPU backend is frame `k` of the CPU
//! backend.
//!
//! # Stage data (M1e)
//!
//! Bind group 1 of every kernel is the StageGpu set the compiler keeps resident
//! ([`lux_render::gpu::StageGpu`], passed in [`GpuBuildCx::columns`]). A geometry-only edit
//! rewrites its header, positions and emitter ranges in place, so a geometry swap keeps this
//! GPU half and its kernels see the new positions. A topology edit uploads a new set and
//! rebuilds the GPU half; per-pixel kernel state and feedback history (02 §6.7) then follow
//! their pixels through the `PixelRemap` ([`GpuRemap`]): fresh buffers and fresh feedback
//! frames are gathered from the previous epoch's at the start of the new epoch's first tick
//! ([`StateGather`], [`frame_gathers`]), exactly when the CPU gathers its own (a surviving pixel
//! keeps its history at its new index, an added pixel starts transparent black, a removed
//! pixel's history is dropped). The gathers are one dispatch each into the tick's encoder; the
//! gather pipeline is a system kernel, warmed off Render with the others.
//!
//! # Real-time rules
//!
//! [`GpuShow::render`] allocates nothing in our code: bind groups, uniform staging, readback
//! entries and the CPU master frame are built by [`build`]. Every pipeline the show records has
//! been **executed once** before the show reaches Render — by the pipeline cache, the device's
//! shared pipeline sets and the executor's texture warm-up ([`lux_render::gpu::warm`]) — so a
//! driver that finishes its compile on first use (lavapipe's LLVM JIT) does so on the Compiler
//! side, not inside Render's first submit of the epoch. Every call into wgpu runs inside a
//! [`lux_render::gpu::rt::DriverScope`] (wgpu's own allocations are counted separately, M1d §9).
//! A lost device is observed through a relaxed atomic; Render then holds the last good frame
//! and records nothing until Control's CPU recompile lands.

use std::collections::HashMap;
use std::sync::Arc;

use lux_color::LimiterState;
use lux_core::Diagnostic;
use lux_core::rt::SlotState;
use lux_core::time::{Epoch, FrameIndex, MonoNs};
use lux_graph::caps::{EngineCaps, GpuCaps};
use lux_graph::feedback::{FEEDBACK_PLANES, SLOT_FEEDBACK};
use lux_graph::fusion::{Domain, FusionPlan};
use lux_graph::node::GpuLowering;
use lux_graph::plan::{
    KernelArg, KernelId, KernelOut, Lifetime, PlanInput, RenderPlan, ResourceDesc,
};
use lux_graph::program::{Step, ValueRef};
use lux_graph::registry::BuiltinOp;
use lux_graph::state::StateKey;
use lux_graph::wgsl::{
    CanvasEmitter, EmitCx, EmitDomain, TexelTarget, abi::IoBinding, emit_program,
};
use lux_graph::{FrameCtx, FrameRef, GraphOwner, GraphProgram};
use lux_mixer::gpu::{GpuStripTap, InsertRecorder, MixerFrames, MixerGpu, SourcePlanes};
use lux_mixer::{MeterBlock, MixCx, MixerRt};
use lux_model::doc::graph::SHADER_TYPE_PREFIX;
use lux_output::OutputPlan;
use lux_render::blend::Frame;
use lux_render::gpu::arena::merge_requirements;
use lux_render::gpu::blend_pass::{self, BlendPass, BlendPassDesc};
use lux_render::gpu::executor::{
    FrameUniform, GpuGraphDesc, GpuGraphRuntime, IoRef, KernelBinding, PixelColumns,
};
use lux_render::gpu::fire_pass::FirePassDesc;
use lux_render::gpu::frame::{GpuFrame, unpack_frame};
use lux_render::gpu::readback::READBACK_DEPTH;
use lux_render::gpu::remap::{StateGather, frame_gathers, upload_remap_table};
use lux_render::gpu::rt::driver;
use lux_render::gpu::texture::TexelSet;
use lux_render::gpu::timer::UNTRACKED;
use lux_render::gpu::{
    FrameEncoder, GpuContext, GpuPassBuilder, GpuPassTime, GpuRecorder, GpuResource, GpuTimer,
    GpuTimestamps, PipelineCache, ReadbackRing, TransientArena,
};
use lux_render::{GraphRuntime, StateStore};
use lux_stage::PixelRemap;

use crate::gpu_color::{GpuColor, adopt_power, encoded_pixels};
use crate::node_tap::NodeTapBinding;
use crate::preview_bus::TRACK_SLOTS;
use crate::preview_pack::{PackLayout, Packed, PreviewPack};
use crate::show::CompiledShow;
use crate::track_tap::TrackTapWriter;

/// Diagnostic codes of the GPU backend.
pub mod codes {
    /// Part of the show runs on the CPU although the GPU backend is active (info; the
    /// message names the graph or mixer feature and the reason).
    pub const GPU_FALLBACK: &str = "I01-GPU-FALLBACK";
    /// The GPU half of the show could not be built; the whole show runs on the CPU this
    /// epoch (warning; the message carries the wgpu / codegen error).
    pub const GPU_BUILD: &str = "W01-GPU-BUILD";
    /// A shader node's instance could not be built for the GPU (pipeline or pass rejected):
    /// error at the node, whose last good version keeps running (02 §10.4) or, without one,
    /// which renders black on the CPU fallback. Messages start with [`SHADER_GPU_REJECTED_MSG`].
    pub const SHADER_GPU_REJECTED: &str = "E0701";
    /// Start of the message of every GPU-build rejection reported at a shader node (with
    /// [`SHADER_GPU_REJECTED`] or the code the build error names, e.g. `E0707`).
    pub const SHADER_GPU_REJECTED_MSG: &str = "GPU pipeline rejected shader";
    /// End of a rejection message when the node's last good version keeps running (02 §10.4
    /// F3); `shader.status` reports it as `rejected_last_good`.
    pub const SHADER_LAST_GOOD_SUFFIX: &str =
        "the last good version keeps running until the new one builds";
    /// End of a rejection message when the node has no last good version and renders black;
    /// `shader.status` reports it as `rejected_black`.
    pub const SHADER_BLACK_SUFFIX: &str = "the node renders black until the source is fixed";
    /// A CPU node reads a frame produced on the GPU: it sees the previous tick's value (one
    /// frame of latency, 02 §6.9; warning, once per build, targeted at the consuming node).
    pub const GPU_CPU_LATENCY: &str = "W0502";
}

/// Bound on the extra polls of a [`Latency::Synchronous`] tick waiting for its own download.
const SYNC_CONSUME_TRIES: u32 = 10_000;

/// Staging memory the track preview taps of one epoch may use (all lanes, all ring entries).
/// A show of up to ~230 k pixels gets one lane per track slot; larger shows get fewer lanes,
/// which take turns (at least one).
const TAP_LANE_BUDGET_BYTES: u64 = 64 << 20;
/// Shortest interval between two track tap downloads of one lane (30 Hz; thumbnails stream
/// at 15 Hz, 07 §12.3).
const TAP_INTERVAL_S: f32 = 1.0 / 30.0;

/// When the CPU sees the GPU master frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Latency {
    /// Live engine: never wait; the newest completed download is used (normally the previous
    /// tick's frame).
    #[default]
    Pipelined,
    /// Offline renders and tests: wait for this tick's download (frame-exact parity with the
    /// CPU backend; blocks the calling thread).
    Synchronous,
}

/// Why the GPU half of a show could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GpuShowError {
    /// The stage has no pixels (nothing to render on any backend).
    #[error("the stage has no pixels")]
    NoPixels,
    /// The mixer needs a feature the GPU mixer does not run.
    #[error("mixer: {0}")]
    Mixer(String),
    /// wgpu rejected a pipeline, resource or bind group.
    #[error(transparent)]
    Gpu(#[from] lux_render::gpu::GpuValidationError),
    /// A graph instance's GPU runtime could not be built.
    #[error("graph instance {instance}: {source}")]
    Instance {
        /// Instance index.
        instance: usize,
        /// Cause.
        source: lux_render::gpu::executor::GpuBuildError,
    },
    /// The GPU mixer could not be built.
    #[error(transparent)]
    MixerGpu(#[from] lux_mixer::gpu::MixerGpuError),
}

/// Compile-side inputs of [`build`].
#[derive(Debug)]
pub struct GpuBuildCx<'a> {
    /// Device.
    pub ctx: &'a Arc<GpuContext>,
    /// Pipeline cache shared across compiles (02 §6.14).
    pub pipelines: &'a PipelineCache,
    /// Capabilities of this compile (pipeline keys).
    pub caps: &'a EngineCaps,
    /// Per-pixel GPU kernel state carried across epochs, by state key (Control-owned pool;
    /// handles are shared, never used by two epochs in the same tick).
    pub states: &'a mut GpuStatePool,
    /// Download latency policy.
    pub latency: Latency,
    /// Bind group 1: the resident StageGpu buffers of this show's pixel table.
    pub columns: PixelColumns,
    /// Per-pixel state remap of a topology change (`None` otherwise).
    pub remap: Option<&'a GpuRemap>,
    /// `color.gpu_threshold` (04 §5.10): the colour pass runs on the GPU when the output plan
    /// encodes more pixels than this ([`crate::gpu_color::DEFAULT_GPU_THRESHOLD`]).
    pub color_threshold: u32,
}

/// What [`instance_kernels`] needs of [`GpuBuildCx`] (also used by [`probe`] with a scratch
/// state pool).
struct KernelCx<'a> {
    ctx: &'a Arc<GpuContext>,
    pipelines: &'a PipelineCache,
    caps: &'a EngineCaps,
    states: &'a mut GpuStatePool,
    remap: Option<&'a GpuRemap>,
}

/// The diagnostic code of a GPU build rejection `reason`: the code it names itself
/// (`"E0707: …"`), else [`codes::SHADER_GPU_REJECTED`].
#[must_use]
pub fn rejection_code(reason: &str) -> &str {
    reason
        .split_once(':')
        .map(|(c, _)| c)
        .filter(|c| {
            c.len() == 5 && c.starts_with('E') && c[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .unwrap_or(codes::SHADER_GPU_REJECTED)
}

/// Result of [`probe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    /// The instance builds its kernels and passes on the GPU.
    Accepted,
    /// The instance cannot run on the GPU for a reason no node version changes (no output,
    /// an effect input outside an insert chain, …); it falls back to the CPU as a whole.
    Ineligible(String),
    /// The device rejected the instance's kernels or passes (the reason, possibly starting
    /// with its own code, see [`rejection_code`]).
    Rejected(String),
}

/// Checks whether one instance's `program` builds on the GPU (02 §10.4: a new shader version
/// must validate before it replaces the running one). Compiler thread; blocking. Exactly the
/// per-instance part of [`build`]: kernels are emitted and their pipelines created through
/// `pipelines` (the real build then hits the cache), Image passes are prepared, texel tables and
/// masks are uploaded; carried per-pixel state is never touched (state buffers come from a
/// scratch pool and are dropped). `effect_inputs`: the instance is an insert effect.
#[must_use]
pub fn probe(
    ctx: &Arc<GpuContext>,
    pipelines: &PipelineCache,
    caps: &EngineCaps,
    stage: &lux_stage::CompiledStage,
    program: &GraphProgram,
    effect_inputs: bool,
) -> Probe {
    if let Some(why) = gpu_ineligible(program, effect_inputs) {
        return Probe::Ineligible(why);
    }
    let gpu_caps = ctx.caps;
    let pixels = stage.table().len;
    let canvases = &*stage.canvases;
    let canvas: Option<&dyn CanvasEmitter> = (!canvases.slots.is_empty()).then_some(canvases);
    let mut scratch = GpuStatePool::default();
    let mut cx = KernelCx {
        ctx,
        pipelines,
        caps,
        states: &mut scratch,
        remap: None,
    };
    match instance_kernels(&mut cx, &gpu_caps, canvas, program, pixels) {
        Ok(_) => Probe::Accepted,
        Err(reason) => Probe::Rejected(reason),
    }
}

/// One remapped per-pixel state (from a `crate::remap::PixelRemapJob`), by its new key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GpuRemapJob {
    /// Key of the state in the previous epoch.
    pub old: StateKey,
    /// Floats per pixel (and plane) of the CPU buffer.
    pub elems: u32,
    /// Planes of the CPU buffer (`1` for kernel state, [`FEEDBACK_PLANES`] for a feedback
    /// buffer, whose GPU twin is a feedback frame).
    pub planes: u32,
    /// Length of the previous CPU buffer in floats (`old pixels × elems × planes`).
    pub old_len: u32,
}

impl GpuRemapJob {
    /// Pixel count of the previous epoch (`old_len / (elems × planes)`).
    #[must_use]
    pub fn old_pixels(&self) -> u32 {
        self.old_len / self.elems.saturating_mul(self.planes).max(1)
    }
}

/// The GPU side of a swap's `PixelRemapSwap`: the pixel mapping and the remapped per-pixel
/// states by their new key.
#[derive(Clone, Debug)]
pub struct GpuRemap {
    /// Pixel mapping (`new_to_old`).
    pub remap: Arc<PixelRemap>,
    /// Remapped states by new key.
    pub jobs: HashMap<StateKey, GpuRemapJob>,
}

impl GpuRemap {
    /// Resolves the jobs of `swap` to state keys: `prev_keys` are the previous epoch's keys
    /// (old index → key), `new_keys` the new epoch's.
    #[must_use]
    pub fn new(
        swap: &crate::remap::PixelRemapSwap,
        prev_keys: &[StateKey],
        new_keys: &[StateKey],
    ) -> Self {
        let jobs = swap
            .jobs
            .iter()
            .filter_map(|j| {
                let new = *new_keys.get(j.new as usize)?;
                let old = *prev_keys.get(j.old as usize)?;
                Some((
                    new,
                    GpuRemapJob {
                        old,
                        elems: j.elems,
                        planes: j.planes,
                        old_len: j.old_len,
                    },
                ))
            })
            .collect();
        Self {
            remap: Arc::clone(&swap.remap),
            jobs,
        }
    }
}

/// A gather to prepare for one remapped state.
enum GatherSpec {
    /// A kernel state buffer: rows of `elems` words, `src_len` words in the old buffer.
    Buffer {
        src: wgpu::Buffer,
        dst: wgpu::Buffer,
        elems: u32,
        src_len: u32,
    },
    /// A feedback frame (both planes, [`frame_gathers`]).
    Frame { src: GpuFrame, dst: GpuFrame },
}

/// Per-pixel kernel state buffers by key, kept across recompiles so stateful GPU kernels
/// carry their state like the CPU `StateStore` does (02 §8.5).
#[derive(Debug, Default)]
pub struct GpuStatePool {
    buffers: HashMap<StateKey, wgpu::Buffer>,
    used: Vec<StateKey>,
    /// Feedback stores (02 §6.7) by the pair's state key, kept across recompiles so a
    /// feedback loop keeps its history like the CPU `StateStore` does (M1c-C1 §3.8).
    frames: HashMap<StateKey, GpuFrame>,
    used_frames: Vec<StateKey>,
}

impl GpuStatePool {
    /// The buffer of `key` with `bytes` bytes (reused when the size matches, else fresh and
    /// zeroed, like a fresh CPU `PixelBuf`).
    fn get(&mut self, device: &wgpu::Device, key: StateKey, bytes: u64) -> wgpu::Buffer {
        let size = bytes.max(4).next_multiple_of(4);
        self.used.push(key);
        match self.buffers.get(&key) {
            Some(b) if b.size() == size => b.clone(),
            _ => {
                let b = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lux.state.pixel"),
                    size,
                    usage: wgpu::BufferUsages::STORAGE
                        | wgpu::BufferUsages::COPY_DST
                        | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                self.buffers.insert(key, b.clone());
                b
            }
        }
    }

    /// The buffer of `key` for a state that follows its pixels through a remap: the first
    /// request in a build allocates a **fresh** zeroed buffer (replacing a carried one, whose
    /// rows sit at the old pixel indices) and returns the previous epoch's buffer of
    /// `job.old` as the gather source when its size is `job.old_len` floats (else `None`: the
    /// state starts fresh, as on the CPU when lengths disagree). Later requests in the same
    /// build return the fresh buffer.
    fn get_remapped(
        &mut self,
        device: &wgpu::Device,
        key: StateKey,
        bytes: u64,
        job: &GpuRemapJob,
    ) -> (wgpu::Buffer, Option<wgpu::Buffer>) {
        if self.used.contains(&key) {
            return (self.get(device, key, bytes), None);
        }
        let old_size = (u64::from(job.old_len) * 4).max(4).next_multiple_of(4);
        let src = self
            .buffers
            .get(&job.old)
            .filter(|b| b.size() == old_size)
            .cloned();
        let size = bytes.max(4).next_multiple_of(4);
        let fresh = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.state.pixel"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        self.buffers.insert(key, fresh.clone());
        self.used.push(key);
        (fresh, src)
    }

    /// The feedback store of pair `key` for `pixels` pixels: the previous build's frame when
    /// its pixel count matches and `fresh` is false (the loop keeps its history across the
    /// recompile), else a new zeroed (black) frame that replaces it. The returned frame shares
    /// the pooled buffers, so the running epoch keeps writing the history the next one reads.
    fn feedback(
        &mut self,
        device: &wgpu::Device,
        key: StateKey,
        pixels: u32,
        fresh: bool,
    ) -> GpuFrame {
        self.used_frames.push(key);
        let frame = match self.frames.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut e) => {
                if fresh || e.get().len != pixels {
                    e.insert(GpuFrame::new(device, pixels));
                }
                e.into_mut()
            }
            std::collections::hash_map::Entry::Vacant(e) => e.insert(GpuFrame::new(device, pixels)),
        };
        share_frame(frame)
    }

    /// The feedback store of pair `key` for a pair that follows its pixels through a remap
    /// (`job`): the first request in a build allocates a **fresh** zeroed frame of `pixels`
    /// pixels (replacing a carried one, whose rows sit at the old pixel indices) and returns
    /// the previous epoch's frame of `job.old` as the gather source when it has the previous
    /// pixel count (else `None`: the loop starts black, as on the CPU when lengths disagree).
    /// A later request in the same build returns the fresh frame and no source.
    fn feedback_remapped(
        &mut self,
        device: &wgpu::Device,
        key: StateKey,
        pixels: u32,
        job: &GpuRemapJob,
    ) -> (GpuFrame, Option<GpuFrame>) {
        if self.used_frames.contains(&key) {
            return (self.feedback(device, key, pixels, false), None);
        }
        let src = self
            .frames
            .get(&job.old)
            .filter(|f| f.len == job.old_pixels())
            .map(share_frame);
        let fresh = GpuFrame::new(device, pixels);
        let dst = share_frame(&fresh);
        self.frames.insert(key, fresh);
        self.used_frames.push(key);
        (dst, src)
    }

    /// Drops the buffers the last build did not use (call after each build).
    fn retain_used(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.buffers.retain(|k, _| used.contains(k));
        let used = std::mem::take(&mut self.used_frames);
        self.frames.retain(|k, _| used.contains(k));
    }

    /// Forgets every buffer (device change).
    pub fn clear(&mut self) {
        self.buffers.clear();
        self.used.clear();
        self.frames.clear();
        self.used_frames.clear();
    }

    /// Number of carried feedback stores.
    #[must_use]
    pub fn feedback_len(&self) -> usize {
        self.frames.len()
    }

    /// Number of carried state buffers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// True when no state is carried.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }
}

/// A handle to the same frame buffers (wgpu handles are reference counted).
fn share_frame(frame: &GpuFrame) -> GpuFrame {
    GpuFrame {
        rgbw: frame.rgbw.clone(),
        alpha: frame.alpha.clone(),
        len: frame.len,
    }
}

/// How one graph instance runs on the GPU backend.
#[derive(Debug)]
#[non_exhaustive]
pub enum GpuInstance {
    /// Kernel bodies dispatched on the GPU; the CPU runtime does the control part.
    Kernels(Box<GpuGraphRuntime>),
    /// Evaluated by the CPU runtime; its output is uploaded into the exported frame.
    Upload,
}

/// Master readback entries: frames `k`, `k − 1` and `k − 2` in flight at 2 frames of latency,
/// plus one so a late frame does not stop the next submit (backpressure, 01 §8.4).
pub const MASTER_READBACK_DEPTH: usize = 4;

/// Ticks at 2 frames of latency whose 1-frame-old download was already complete before the
/// latency drops back to 1 (10 s at 60 Hz: one late frame raises it at once).
pub const LATENCY_RELAX_TICKS: u32 = 600;

/// Counters of the GPU path (diagnostics, tests).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuTickStats {
    /// Ticks recorded and submitted.
    pub submitted: u64,
    /// Master downloads consumed.
    pub downloaded: u64,
    /// Ticks that presented a held frame (no newer download yet, or the device is lost).
    pub held: u64,
    /// Ticks skipped because the device is lost.
    pub lost: u64,
    /// Ticks whose GPU work was not submitted because every master download was still in
    /// flight (the GPU behind the grid by the readback depth; pipelined only).
    pub behind: u64,
    /// Ticks whose due master download (submitted `latency_frames` ticks earlier) had not
    /// completed (pipelined only); each raises the latency to 2 frames.
    pub late: u64,
    /// Ticks that presented an output arena encoded on the GPU (04 §5.10; fresh or held,
    /// this epoch's or one inherited from the previous epoch).
    pub arena: u64,
}

/// Host-side wall time of the last [`GpuShow::render`] call, split by section
/// (diagnostics; the bench reports it to locate where a slow tick spends its time).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuTickTiming {
    /// ns per section, in [`GpuTickTiming::SECTIONS`] order.
    pub phase_ns: [u32; lux_core::rt::stats::GPU_SECTIONS],
    /// Compute dispatches recorded into the tick's command buffer.
    pub dispatches: u32,
    /// The GPU was behind: nothing was recorded or submitted this tick.
    pub behind: bool,
    /// Frames of readback latency this tick presented at (0: synchronous).
    pub latency_frames: u8,
    /// Compute passes recorded into the tick's command buffer.
    pub passes: u32,
    /// Downloads of the presented frame's ring (the arena while the GPU colour path encodes,
    /// else the master) first seen complete this tick, by ticks since their submit
    /// (`[1, 2, 3, ≥4]`; pipelined only). Observed at the tick's poll, before its submit.
    pub done_age: [u8; 4],
}

impl GpuTickTiming {
    /// Section names: CPU controls and instance setup; the non-blocking device poll (map
    /// callbacks, completed submissions retired) with the backpressure and completion
    /// checks; command-encoder creation; recording
    /// (graphs, mixer, readback copies); queue submit (plus the wait when synchronous);
    /// download consume, unpack, meters and taps. Then three parts of `consume`: the copies
    /// out of the mapped staging buffers (the master, the GPU colour path's arena and the
    /// GPU-packed master preview, whichever were delivered), their unmaps, and the master's
    /// unpack into the CPU master (zero on a tick that delivered no master).
    pub const SECTIONS: [&'static str; lux_core::rt::stats::GPU_SECTIONS] = [
        "controls",
        "poll",
        "encoder",
        "record",
        "submit",
        "consume",
        "consume.copy",
        "consume.unmap",
        "consume.unpack",
    ];
}

/// `LUX_GPU_SPLIT_PROFILE=1` (diagnostics, never a measured run): where a tick's GPU time
/// goes on an adapter without timestamp queries. Each tick submits an empty command buffer
/// (the round-trip floor), then every graph instance, the mixer (with its inserts and the
/// master epilogue) and the GPU colour path as separate command buffers, waiting for each;
/// the host times from submit to completion are logged every [`SplitProfile::EVERY`] ticks
/// as median / p90 per segment, with its dispatches. Subtract the empty round trip.
#[derive(Debug)]
struct SplitProfile {
    /// Segment names: `empty`, `instance <i>`…, `mixer`, `colour`.
    names: Vec<String>,
    /// Per segment: (ms, dispatches) samples since the last log.
    samples: Vec<Vec<(f64, u32)>>,
    ticks: u32,
}

impl SplitProfile {
    const EVERY: u32 = 240;

    fn from_env(instances: usize) -> Option<Self> {
        if std::env::var("LUX_GPU_SPLIT_PROFILE").ok().as_deref() != Some("1") {
            return None;
        }
        let mut names = vec!["empty".to_owned()];
        names.extend((0..instances).map(|i| format!("instance {i}")));
        names.push("mixer".to_owned());
        names.push("colour".to_owned());
        let samples = vec![Vec::new(); names.len()];
        tracing::warn!(
            "LUX_GPU_SPLIT_PROFILE=1: every GPU tick is split and waited on (diagnostics)"
        );
        Some(Self {
            names,
            samples,
            ticks: 0,
        })
    }

    fn add(&mut self, segment: usize, t: Option<std::time::Duration>, dispatches: u32) {
        if let (Some(t), Some(v)) = (t, self.samples.get_mut(segment)) {
            v.push((t.as_secs_f64() * 1e3, dispatches));
        }
    }

    fn tick(&mut self, pixels: u32) {
        self.ticks += 1;
        if !self.ticks.is_multiple_of(Self::EVERY) {
            return;
        }
        let mut line = format!("gpu split profile ({pixels} px, {} ticks):", Self::EVERY);
        for (name, v) in self.names.iter().zip(&mut self.samples) {
            if v.is_empty() {
                continue;
            }
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            let q = |f: f64| v[((v.len() - 1) as f64 * f).round() as usize].0;
            let d = v[v.len() / 2].1;
            line.push_str(&format!(
                " | {name}: {:.3} / {:.3} ms, {d} disp",
                q(0.5),
                q(0.9)
            ));
            v.clear();
        }
        tracing::info!("{line}");
    }
}

/// The device's submit thread for a pipelined show (`LUX_GPU_SUBMIT_THREAD=0`: inline submits,
/// diagnostics; never with `LUX_GPU_SPLIT_PROFILE=1`, whose ticks wait for each segment).
fn submit_thread(
    ctx: &Arc<GpuContext>,
    latency: Latency,
) -> Option<Arc<lux_render::gpu::Submitter>> {
    let env = |k: &str| std::env::var(k).ok();
    if latency != Latency::Pipelined
        || env("LUX_GPU_SUBMIT_THREAD").as_deref() == Some("0")
        || env("LUX_GPU_SPLIT_PROFILE").as_deref() == Some("1")
    {
        return None;
    }
    let s = ctx.submitter();
    if s.is_none() {
        tracing::warn!("GPU submit thread could not be started; submitting on Render");
    }
    s
}

/// Master downloads that completed since the last call (seen after this tick's poll), by
/// ticks since their submit: `[1, 2, 3, ≥4]` ([`GpuTickTiming::done_age`]). Downloads complete
/// in issue order; `observed` is the newest issue number seen complete or already consumed.
fn observe_completions(
    ring: &ReadbackRing,
    observed: &mut u64,
    delivered: u64,
    submit_tick: &[u64; 16],
    tick_no: u64,
) -> [u8; 4] {
    let mut ages = [0u8; 4];
    while *observed < ring.last_seq() {
        let s = *observed + 1;
        if s > delivered && !ring.is_mapped(s) {
            break;
        }
        *observed = s;
        if s <= delivered {
            // Consumed before an observation could see it: age unknown.
            continue;
        }
        let at = submit_tick.get((s % 16) as usize).copied().unwrap_or(0);
        let age = tick_no.saturating_sub(at).clamp(1, 4);
        if let Some(a) = ages.get_mut(usize::try_from(age - 1).unwrap_or(3)) {
            *a = a.saturating_add(1);
        }
    }
    ages
}

fn ns_since(t: std::time::Instant) -> u32 {
    u32::try_from(t.elapsed().as_nanos()).unwrap_or(u32::MAX)
}

/// The GPU half of one epoch (see the module docs).
#[derive(Debug)]
pub struct GpuShow {
    ctx: Arc<GpuContext>,
    epoch: Epoch,
    pixels: u32,
    arena: TransientArena,
    instances: Box<[GpuInstance]>,
    mixer: MixerGpu,
    ring: ReadbackRing,
    scratch: Box<[u8]>,
    master: Frame,
    have_master: bool,
    latency: Latency,
    /// Pipelined: frames between the tick that submits a master and the tick that presents
    /// it (1 or 2, adaptive; see [`GpuShow::render`]).
    latency_frames: u64,
    /// Issue number of the newest master download presented.
    delivered_seq: u64,
    /// Consecutive ticks at 2 frames whose 1-frame-old download was already complete.
    early_streak: u32,
    /// Render ticks so far (completion ages, [`GpuTickTiming::done_age`]).
    tick_no: u64,
    /// Tick of each master download's submit, by issue number modulo the array length (longer
    /// than any readback ring).
    submit_tick: [u64; 16],
    /// Newest issue number seen complete (or already consumed).
    observed_seq: u64,
    needed: Box<[bool]>,
    /// Instances whose exported frame is transparent black and has not been written since:
    /// an instance that does not run is cleared once, not every tick (a 1 M-pixel frame is
    /// 12 MB of writes).
    blank: Box<[bool]>,
    /// `node_tap` bindings (bits, [`crate::node_tap::binding_bit`]) whose primary instance ran
    /// this tick, and those whose preview instance ran in its place (01-10; see
    /// [`GpuShow::tap_marks`]).
    tap_primary: u32,
    tap_preview: u32,
    /// Instance `i` is an insert effect (recorded by the mixer, never on its own).
    is_insert: Box<[bool]>,
    /// Meter downloads (`None` when the program has no meters).
    meter_ring: Option<ReadbackRing>,
    meter_scratch: Box<[u8]>,
    meters: MeterBlock,
    have_meters: bool,
    /// Track preview taps (M1c A2 E7): strip outputs downloaded for `tap: "track"` streams.
    taps: TrackTaps,
    stats: GpuTickStats,
    tick_timing: GpuTickTiming,
    /// Per-pixel state and feedback-frame gathers of a topology change, recorded once at the
    /// start of the first tick (see the module docs).
    gathers: Box<[StateGather]>,
    gathers_pending: bool,
    /// Timestamp queries of this epoch (`None` without `TIMESTAMP_QUERY`; M1c-C1 X5).
    timer: Option<GpuTimer>,
    /// The tick's storage-buffer clears and copies as dispatches in its shared compute pass,
    /// not blit encoders (`None` when the device rejected the kernels: blit commands).
    buffer_ops: Option<lux_render::gpu::buffer_ops::BufferOps>,
    /// Diagnostics only (`LUX_GPU_SPLIT_PROFILE=1`): every tick is split into one blocking
    /// submit per segment, timed (see [`SplitProfile`]). Never set by a measured run.
    split: Option<SplitProfile>,
    /// Pipelined: the device's submit thread, which submits the tick's command buffer and
    /// polls the device (Render never waits in `submit` or `poll`; `None`: inline).
    submitter: Option<Arc<lux_render::gpu::Submitter>>,
    /// The GPU colour path (04 §5.10; `None` below `color.gpu_threshold` or when the plan
    /// keeps the CPU colour pass).
    color: Option<Box<ColorPath>>,
    /// The GPU-packed master preview (`None` when the device rejected it: the f32 master
    /// then feeds the preview).
    pack: Option<PreviewPack>,
    /// Master readback tag: bumped whenever master downloads restart after a pause, so a
    /// download older than the arenas presented meanwhile is never presented.
    master_gen: u64,
    /// Master downloads were issued last tick.
    master_issuing: bool,
    /// Download the master every tick even while the arena is presented (offline renders,
    /// whose callers read [`GpuShow::master`]).
    master_wanted: bool,
    /// The previous epoch's newest arena, presented with its own plan and epoch until this
    /// epoch's first download (no black flash across a swap; 04 §5.10 ERRATA E7).
    inherited: InheritedArena,
    /// What the last tick presented.
    source: Source,
    /// Kept alive with the bind groups that reference them.
    _columns: PixelColumns,
    _masks: Box<[wgpu::Buffer]>,
}

/// The GPU colour path of one epoch: the kernels, the arena readback ring and its generation
/// bookkeeping.
#[derive(Debug)]
struct ColorPath {
    color: GpuColor,
    ring: ReadbackRing,
    /// The newest consumed readback: the arena, then the limiter's gains.
    scratch: Box<[u8]>,
    /// Readback tag, bumped whenever arena downloads restart after a pause.
    tag: u64,
    /// Arena downloads were issued last tick.
    issuing: bool,
    /// An arena of the current tag was consumed (`scratch` holds it).
    ok: bool,
    /// Issue number of the newest arena download delivered (fixed latency, see
    /// [`deliver_at_latency`]).
    delivered_seq: u64,
    /// Tick of each arena download's submit, by issue number modulo the array length
    /// ([`GpuTickTiming::done_age`]).
    submit_tick: [u64; 16],
    /// Newest arena issue number seen complete (or already consumed).
    observed_seq: u64,
}

/// Outcome of [`deliver_at_latency`] for one ring and tick.
#[derive(Copy, Clone, Debug, Default)]
struct Delivery {
    /// A download was delivered into the scratch.
    got: bool,
    /// The due download (issued `latency` ticks ago) had not completed.
    late: bool,
    /// The download issued one tick ago has already completed.
    next_mapped: bool,
}

/// Delivers the download issued `latency` ticks ago from `ring` (or the newest completed one
/// before it), tracking the newest delivered issue number in `delivered` (01 §8.4 fixed
/// readback latency). Newer completed downloads wait their turn. RT-safe.
fn deliver_at_latency(
    ring: &mut ReadbackRing,
    tag: Epoch,
    dst: &mut [u8],
    delivered: &mut u64,
    latency: u64,
) -> Delivery {
    let last = ring.last_seq();
    let target = last.saturating_sub(latency);
    let next_mapped = ring.is_mapped(last.saturating_sub(1));
    let got = ring.try_consume_upto(tag, target, dst);
    let due = target > *delivered;
    if let Some(seq) = got {
        *delivered = seq;
    }
    Delivery {
        got: got.is_some(),
        late: due && got != Some(target),
        next_mapped,
    }
}

/// An output arena carried over from the previous epoch (see [`GpuShow::inherit_master`]).
#[derive(Debug, Default)]
struct InheritedArena {
    bytes: Box<[u8]>,
    written: Box<[bool]>,
    plan: Option<Arc<OutputPlan>>,
    epoch: Epoch,
    valid: bool,
}

/// The source of the frame a tick presents.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum Source {
    /// The CPU master frame (encoded by the CPU colour pass).
    #[default]
    Master,
    /// This epoch's GPU-encoded arena.
    Arena,
    /// The previous epoch's arena.
    Inherited,
}

/// The GPU colour path inputs of one tick (see [`GpuTick::color`]).
#[derive(Debug)]
pub struct ColorTick<'a> {
    /// Encode on the GPU when the epoch has a colour path. `false` while something the CPU
    /// colour pass applies to the master planes is active (test-pattern / identify overlays):
    /// the master is then downloaded and encoded on the CPU.
    pub on: bool,
    /// The CPU master frame is wanted this tick (master preview subscribers).
    pub want_master: bool,
    /// The power limiter (04 §6.3), shared with the CPU colour pass: its gains are uploaded
    /// when the GPU path takes over and read back while the GPU arena is presented.
    pub limiter: &'a mut LimiterState,
    /// Frame time step in seconds (limiter release).
    pub dt: f32,
}

/// An output arena encoded on the GPU, with the plan and epoch it was encoded for.
#[derive(Copy, Clone, Debug)]
pub struct ArenaOut<'a> {
    /// `plan.arena_bytes` bytes.
    pub bytes: &'a [u8],
    /// Devices written (as the CPU colour pass would mark them).
    pub written: &'a [bool],
    /// The plan the arena was encoded for.
    pub plan: &'a Arc<OutputPlan>,
    /// Its epoch (the previous epoch's for an inherited arena, ERRATA E7).
    pub epoch: Epoch,
}

/// What [`GpuShow::render`] presents.
#[derive(Copy, Clone, Debug)]
pub enum GpuOut<'a> {
    /// The master frame: the CPU colour pass encodes it.
    Master(FrameRef<'a>),
    /// An arena the GPU colour path encoded: published as is.
    Arena(ArenaOut<'a>),
}

/// Per-tick inputs of [`GpuShow::render`] (split borrows of the Render state).
pub struct GpuTick<'a, 'f> {
    /// Graph runtimes (index = instance).
    pub runtimes: &'a mut [GraphRuntime],
    /// Node state.
    pub store: &'a mut StateStore,
    /// The CPU mixer (control part only on this path).
    pub mixer: &'a mut MixerRt,
    /// Live slots.
    pub slots: &'a [SlotState],
    /// Frame context.
    pub fx: &'a FrameCtx<'f>,
    /// Mixer frame context (transport, dt).
    pub mix: &'a MixCx,
    /// Render pool (CPU-evaluated instances).
    pub pool: &'a rayon::ThreadPool,
    /// Track preview taps wanted this tick (`None`: no `tap: "track"` stream is open).
    pub track_taps: Option<&'a mut TrackTapWriter<'a>>,
    /// The show's `node_tap` bindings (01-10).
    pub taps: &'a [NodeTapBinding],
    /// Bits ([`crate::node_tap::binding_bit`]) of the bindings with subscribers: a binding
    /// whose primary instance does not play this tick runs its preview instance instead.
    pub taps_wanted: u32,
    /// Time this tick's kernels with timestamp queries (a `telemetry_frames` subscriber wants
    /// node timings; M1c-C1 X5): the frame index to tag the timing with.
    pub timed: Option<u64>,
    /// The GPU colour path inputs (04 §5.10).
    pub color: ColorTick<'a>,
    /// The master preview packed on the GPU this tick ([`crate::preview_pack`]): the layout
    /// the master `pixels` streams want, and the frame and time to tag it with. `None`: not
    /// due, or no stream the packer serves.
    pub preview_pack: Option<(PackLayout, FrameIndex, MonoNs)>,
}

impl std::fmt::Debug for GpuTick<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuTick")
            .field("runtimes", &self.runtimes.len())
            .field("slots", &self.slots.len())
            .field("mix", self.mix)
            .finish_non_exhaustive()
    }
}

impl GpuShow {
    /// The device.
    #[must_use]
    pub fn context(&self) -> &Arc<GpuContext> {
        &self.ctx
    }

    /// Epoch this half was built for.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// How each instance runs.
    #[must_use]
    pub fn instances(&self) -> &[GpuInstance] {
        &self.instances
    }

    /// `true` if instance `i` was evaluated by its CPU runtime in the last
    /// [`GpuShow::render`] (an [`GpuInstance::Upload`] instance that ran), so values tapped
    /// from it are current (`node_tap`, 01-10).
    #[must_use]
    pub fn cpu_evaluated(&self, i: usize) -> bool {
        self.needed.get(i).copied().unwrap_or(false)
            && matches!(self.instances.get(i), Some(GpuInstance::Upload))
    }

    /// `node_tap` marks of the last [`GpuShow::render`] (01-10): `(primary, preview)` bits
    /// ([`crate::node_tap::binding_bit`]) of the subscribed bindings whose primary instance,
    /// respectively preview instance, ran. The tapped values of a ran instance are readable
    /// from its CPU runtime: CPU-produced values from this tick, device-produced ones read
    /// back from the previous tick (one frame of latency; the plan's `ReadbackIssue` →
    /// `ReadbackFrameConsume` of each pinned register).
    #[must_use]
    pub fn tap_marks(&self) -> (u32, u32) {
        (self.tap_primary, self.tap_preview)
    }

    /// Number of instances whose kernels run on the GPU.
    #[must_use]
    pub fn gpu_instances(&self) -> usize {
        self.instances
            .iter()
            .filter(|i| matches!(i, GpuInstance::Kernels(_)))
            .count()
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> GpuTickStats {
        self.stats
    }

    /// Host-side section timing of the last tick.
    #[must_use]
    pub fn tick_timing(&self) -> GpuTickTiming {
        self.tick_timing
    }

    /// Per-pixel state gathers this half carries (`0` unless it was built for a topology
    /// change with remapped GPU state; a feedback frame counts two, one per plane), and
    /// whether they are still to be recorded.
    #[must_use]
    pub fn gathers(&self) -> (usize, bool) {
        (self.gathers.len(), self.gathers_pending)
    }

    /// Download latency policy.
    #[must_use]
    pub fn latency(&self) -> Latency {
        self.latency
    }

    /// Changes the download latency policy (Control, before the swap is published).
    pub fn set_latency(&mut self, latency: Latency) {
        self.latency = latency;
    }

    /// The newest downloaded strip and master meters (05-11), `None` before the first meter
    /// download of this epoch. They lag the master frame like the download does.
    #[must_use]
    pub fn meters(&self) -> Option<&MeterBlock> {
        self.have_meters.then_some(&self.meters)
    }

    /// The CPU copy of the newest downloaded master frame (transparent black before the
    /// first download of the first GPU epoch).
    #[must_use]
    pub fn master(&self) -> FrameRef<'_> {
        self.master.view()
    }

    /// True if this epoch encodes its output on the GPU when nothing forces the CPU colour
    /// pass (04 §5.10).
    #[must_use]
    pub fn has_gpu_color(&self) -> bool {
        self.color.is_some()
    }

    /// Downloads the master every tick even while the GPU arena is presented (offline renders,
    /// whose callers read [`GpuShow::master`]).
    pub fn set_master_wanted(&mut self, wanted: bool) {
        self.master_wanted = wanted;
    }

    /// Adopts what the previous epoch presented until this epoch's first download completes,
    /// so a recompile never flashes black (Render, tick step 0; bounded copy or buffer swap,
    /// no allocation): its master frame, or its GPU-encoded arena, which is then presented
    /// with the previous plan and epoch (04 §5.10, ERRATA E7). `prev` is retired afterwards.
    pub fn inherit_master(&mut self, prev: &mut Self) {
        // The readback latency the device needed carries over (a recompile does not make the
        // GPU faster).
        self.latency_frames = prev.latency_frames;
        if self.have_master || self.inherited.valid {
            return;
        }
        match prev.source {
            Source::Arena => {
                if let Some(c) = prev.color.as_mut().filter(|c| c.ok) {
                    std::mem::swap(&mut self.inherited.bytes, &mut c.scratch);
                    c.color.swap_written(&mut self.inherited.written);
                    // Refcount bump (`prev`'s plan stays referenced by `prev`, retired to
                    // Control; a fresh epoch holds no inherited plan to release here).
                    self.inherited.plan = Some(Arc::clone(c.color.plan()));
                    self.inherited.epoch = prev.epoch;
                    self.inherited.valid = true;
                    self.source = Source::Inherited;
                    c.ok = false;
                    return;
                }
            }
            Source::Inherited if prev.inherited.valid => {
                std::mem::swap(&mut self.inherited, &mut prev.inherited);
                self.source = Source::Inherited;
                return;
            }
            _ => {}
        }
        if !prev.have_master {
            return;
        }
        let src = prev.master.view();
        let dst = self.master.view_mut();
        let n = src.r.len().min(dst.r.len());
        dst.r[..n].copy_from_slice(&src.r[..n]);
        dst.g[..n].copy_from_slice(&src.g[..n]);
        dst.b[..n].copy_from_slice(&src.b[..n]);
        dst.w[..n].copy_from_slice(&src.w[..n]);
        dst.a[..n].copy_from_slice(&src.a[..n]);
        self.have_master = true;
    }

    /// What the last tick presented (see [`GpuOut`]).
    #[must_use]
    pub fn output(&self) -> GpuOut<'_> {
        match self.source {
            Source::Arena => {
                if let Some(c) = self.color.as_ref() {
                    let plan = c.color.plan();
                    if let Some(bytes) = c.scratch.get(..plan.arena_bytes as usize) {
                        return GpuOut::Arena(ArenaOut {
                            bytes,
                            written: c.color.written(),
                            plan,
                            epoch: self.epoch,
                        });
                    }
                }
            }
            Source::Inherited => {
                if let Some(plan) = self.inherited.plan.as_ref()
                    && let Some(bytes) = self.inherited.bytes.get(..plan.arena_bytes as usize)
                {
                    return GpuOut::Arena(ArenaOut {
                        bytes,
                        written: &self.inherited.written,
                        plan,
                        epoch: self.inherited.epoch,
                    });
                }
            }
            Source::Master => {}
        }
        GpuOut::Master(self.master.view())
    }

    /// One Render tick on the GPU (tick steps 4–6): control parts on the CPU, kernels, mixer
    /// and epilogue recorded into one encoder, one submit, master download. Returns the
    /// frame to present: the master frame the CPU colour pass must encode, or an output arena
    /// the GPU colour path encoded (the newest completed download, or the held one; see
    /// [`GpuOut`]). RT-safe: no allocation in our code.
    pub fn render(&mut self, t: GpuTick<'_, '_>) -> GpuOut<'_> {
        self.tick_no += 1;
        if self.ctx.is_lost() {
            // Hold the last good frame; Control recompiles for the CPU (01 §8.4).
            self.stats.lost += 1;
            self.stats.held += 1;
            self.tick_timing = GpuTickTiming::default();
            return self.output();
        }
        let t_start = std::time::Instant::now();
        let GpuTick {
            runtimes,
            store,
            mixer,
            slots,
            fx,
            mix,
            pool,
            track_taps,
            taps,
            taps_wanted,
            timed,
            color: ctick,
            preview_pack,
        } = t;

        // Mixer control step: which instances play this tick, and the mixer uniforms.
        mixer.update(mix, slots);
        let queue = &self.ctx.queue;
        // The previous tick's command buffer has not reached the driver yet (the submit
        // thread is stuck in `submit`): this tick writes nothing to the queue (its writes
        // would execute before that command buffer) and records nothing (`behind` below).
        let handoff_busy = self.submitter.as_ref().is_some_and(|s| s.busy());
        if !handoff_busy {
            self.mixer.prepare(queue, mixer, slots);
        }
        self.needed.fill(false);
        for i in self.mixer.running_inserts() {
            if let Some(n) = self.needed.get_mut(i as usize) {
                *n = true;
            }
        }
        {
            let masks = mixer.masks();
            for s in 0..mixer.program().strips.len() {
                let Ok(s) = u16::try_from(s) else { break };
                if masks.active.get(s)
                    && let Some(i) = mixer.playing_instance(s)
                    && let Some(n) = self.needed.get_mut(i as usize)
                {
                    *n = true;
                }
            }
        }

        // `node_tap` (01-10): a subscribed tap reads its primary instance when that plays,
        // else its never-mixed preview instance, which then runs here like any other instance
        // (on the GPU when it has kernels: a shader graph previews lit, never black).
        self.tap_primary = 0;
        self.tap_preview = 0;
        for (b, tap) in taps.iter().enumerate().take(32) {
            let bit = crate::node_tap::binding_bit(b);
            if taps_wanted & bit == 0 {
                continue;
            }
            if tap
                .primary
                .is_some_and(|p| self.needed.get(p as usize).copied().unwrap_or(false))
            {
                self.tap_primary |= bit;
            } else if let Some(p) = tap.preview
                && let Some(n) = self.needed.get_mut(p as usize)
                && !self.is_insert.get(p as usize).copied().unwrap_or(true)
            {
                *n = true;
                self.tap_preview |= bit;
            }
        }

        // Graph instances: control parts (and CPU instances) on the CPU.
        let frame = FrameUniform {
            t: fx.time.show_t as f32,
            dt: fx.time.dt,
            beat: fx.time.beat as f32,
            frame_idx: fx.time.frame as u32,
            ..FrameUniform::default()
        };
        for (i, inst) in self.instances.iter_mut().enumerate() {
            if !self.needed.get(i).copied().unwrap_or(false) {
                continue;
            }
            let Some(rt) = runtimes.get_mut(i) else {
                continue;
            };
            match inst {
                GpuInstance::Kernels(g) => {
                    partition_instance(g, rt, fx, store, pool, self.pixels as usize);
                    stage_instance(g, rt);
                    g.set_frame(frame);
                }
                GpuInstance::Upload => {
                    if let Some(exported) = self.arena.exported.get(i) {
                        match rt.eval(fx, store, pool) {
                            // Not uploaded: this tick records nothing (behind).
                            Some(_) if handoff_busy => {}
                            Some(f) => exported.upload_view(queue, f),
                            None => {
                                // No output: transparent black (cleared in the encoder below).
                                if let Some(n) = self.needed.get_mut(i) {
                                    *n = false;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Backpressure (01 §8.4): when the GPU has not finished any of the frames in flight
        // (every master readback entry pending), submitting another would only queue it behind
        // them — the queue would grow until the driver blocks `submit` (seen on the macOS
        // runner's paravirtual GPU: a 16 ms median submit, and 4 fresh frames/s because each
        // download waited behind the whole queue). Nothing is recorded
        // this tick: the CPU side above has advanced, the GPU-side state advances on the next
        // submitted tick, and the newest completed download (or the held frame) is presented.
        let t_cpu = std::time::Instant::now();
        // Which downloads this tick needs (04 §5.10). The GPU arena replaces the master
        // download unless the CPU colour pass must run (`ctick.on == false`), the master is
        // wanted, or no arena has arrived yet; arena downloads continue until a master
        // arrives, so switching either way presents the other source meanwhile.
        let color_on = ctick.on && self.color.is_some();
        let arena_ok = self.color.as_ref().is_some_and(|c| c.ok);
        let issue_master = !color_on || ctick.want_master || self.master_wanted || !arena_ok;
        let issue_color = self.color.is_some() && (color_on || !self.have_master);
        if issue_master && !self.master_issuing {
            // Downloads restart: the CPU master is older than what was presented meanwhile,
            // and downloads issued before the pause are not due (fixed latency).
            self.master_gen += 1;
            self.have_master = false;
            self.delivered_seq = self.ring.last_seq();
        }
        self.master_issuing = issue_master;
        if let Some(c) = self.color.as_mut() {
            if issue_color && !c.issuing {
                c.tag += 1;
                c.ok = false;
                c.delivered_seq = c.ring.last_seq();
                // The CPU limiter ran meanwhile: the GPU limiter continues from its gains.
                c.color.request_gain_upload();
            }
            c.issuing = issue_color;
        }
        let behind = handoff_busy
            || self.latency == Latency::Pipelined && !self.gathers_pending && {
                if self.submitter.is_none() {
                    let device = &self.ctx.device;
                    driver(|| {
                        // Runs the map callbacks of finished frames; errors mean the device is
                        // lost. With a submit thread, that thread polls.
                        let _ = device.poll(wgpu::PollType::Poll);
                    });
                }
                (issue_master && self.ring.all_pending())
                    || (issue_color && self.color.as_ref().is_some_and(|c| c.ring.all_pending()))
            };
        let done_age = if self.latency == Latency::Pipelined {
            let master = observe_completions(
                &self.ring,
                &mut self.observed_seq,
                self.delivered_seq,
                &self.submit_tick,
                self.tick_no,
            );
            let arena = self.color.as_mut().map(|c| {
                observe_completions(
                    &c.ring,
                    &mut c.observed_seq,
                    c.delivered_seq,
                    &c.submit_tick,
                    self.tick_no,
                )
            });
            match arena {
                // The ring that feeds the presented frame (as for the readback latency).
                Some(a) if issue_color && color_on => a,
                _ => master,
            }
        } else {
            [0; 4]
        };
        let t_polled = std::time::Instant::now();
        let (mut dispatches, mut passes, mut t_encoder, mut t_record) = (0, 0, t_polled, t_polled);
        if behind {
            self.stats.behind += 1;
        } else {
            // One encoder: state gathers (first tick only), graphs, mixer (with its inserts) +
            // epilogue, downloads (D7).
            let timer = match (timed, self.timer.as_mut()) {
                // A split tick is never timed (its timestamps would span command buffers).
                (Some(frame), Some(t)) if self.split.is_none() => {
                    t.poll();
                    t.begin(frame);
                    Some(t)
                }
                _ => None,
            };
            let mut enc = FrameEncoder::timed(&self.ctx.device, timer);
            if let Some(ops) = self.buffer_ops.as_mut() {
                enc = enc.with_buffer_ops(ops);
            }
            if let Some(sp) = self.split.as_mut() {
                sp.add(0, enc.split(queue), 0);
            }
            t_encoder = std::time::Instant::now();
            if self.gathers_pending {
                for g in &self.gathers {
                    g.record(&mut enc);
                }
                self.gathers_pending = false;
            }
            for (i, inst) in self.instances.iter_mut().enumerate() {
                if self.is_insert.get(i).copied().unwrap_or(false) {
                    continue;
                }
                let needed = self.needed.get(i).copied().unwrap_or(false);
                let Some(blank) = self.blank.get_mut(i) else {
                    continue;
                };
                enc.instance = u32::try_from(i).unwrap_or(UNTRACKED);
                match inst {
                    GpuInstance::Kernels(g) if needed => {
                        let d0 = enc.dispatches;
                        g.record(&mut enc);
                        *blank = false;
                        if let Some(sp) = self.split.as_mut() {
                            let d = enc.dispatches - d0;
                            sp.add(1 + i, enc.split(queue), d);
                        }
                    }
                    GpuInstance::Upload if needed => *blank = false,
                    _ if *blank => {}
                    _ => {
                        if let Some(f) = self.arena.exported.get(i) {
                            enc.clear_buffer(&f.rgbw);
                            enc.clear_buffer(&f.alpha);
                        }
                        *blank = true;
                    }
                }
            }
            enc.instance = UNTRACKED;
            if let Some(w) = track_taps.as_deref() {
                self.taps.assign(w, fx.time.dt);
            }
            let d0 = enc.dispatches;
            self.mixer.record_tapped(
                &mut enc,
                &mut InsertKernels {
                    instances: &mut self.instances,
                    needed: &self.needed,
                },
                &mut self.taps.recorder(),
            );
            if let Some(sp) = self.split.as_mut() {
                let d = enc.dispatches - d0;
                sp.add(1 + self.instances.len(), enc.split(queue), d);
            }
            if let Some(out) = self.mixer.output() {
                if issue_master {
                    self.ring
                        .issue_frame(enc.encoder(), out, Epoch(self.master_gen));
                    let seq = self.ring.last_seq();
                    if let Some(slot) = self.submit_tick.get_mut((seq % 16) as usize) {
                        *slot = self.tick_no;
                    }
                }
                if issue_color && let Some(c) = self.color.as_mut() {
                    // 04 §5.10: pass A, limiter, pass B after the master is final, then the
                    // arena (and the limiter state) download.
                    ctick.limiter.adopt(&c.color.plan().power);
                    let d0 = enc.dispatches;
                    c.color
                        .record(&mut enc, queue, slots, ctick.dt, ctick.limiter);
                    if let Some(sp) = self.split.as_mut() {
                        let d = enc.dispatches - d0;
                        sp.add(2 + self.instances.len(), enc.split(queue), d);
                    }
                    let (arena, gains) = c.color.readback_sources();
                    let tag = Epoch(c.tag);
                    if c.color.estimates() {
                        c.ring.issue_two(
                            enc.encoder(),
                            (arena, arena.size()),
                            (gains, c.color.power_bytes()),
                            tag,
                        );
                    } else {
                        c.ring.issue(enc.encoder(), arena, tag);
                    }
                    let seq = c.ring.last_seq();
                    if let Some(slot) = c.submit_tick.get_mut((seq % 16) as usize) {
                        *slot = self.tick_no;
                    }
                }
                if let (Some((layout, frame, time)), Some(p)) = (preview_pack, self.pack.as_mut()) {
                    // The master preview in its wire format, from the final master.
                    p.record(&mut enc, queue, layout, frame, time);
                }
            }
            if let (Some(ring), Some(buf)) = (self.meter_ring.as_mut(), self.mixer.meter_buffer()) {
                ring.issue(enc.encoder(), buf, self.epoch);
            }
            dispatches = enc.dispatches;
            passes = enc.passes;
            if let Some(sp) = self.split.as_mut() {
                sp.tick(self.pixels);
            }
            t_record = std::time::Instant::now();
            match self.submitter.as_ref() {
                Some(s) => {
                    if let Err(cb) = s.submit(enc.finish(queue)) {
                        // The thread cannot take it: submit here.
                        driver(|| queue.submit(Some(cb)));
                    }
                }
                None => enc.submit(queue),
            }
            self.stats.submitted += 1;
            if self.latency == Latency::Synchronous {
                let device = &self.ctx.device;
                driver(|| {
                    // A loss surfaces through the lost callback; the frame is then held.
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                });
            }
        }

        let t_submit = std::time::Instant::now();
        // Completed downloads → CPU master / arena (else hold). Pipelined, at a fixed latency of
        // L frames: the download submitted L ticks ago (01 §8.4 `gpu.readback_latency_frames`),
        // so frames arrive at an even cadence instead of alternating between 1 and 2 frames
        // old with the GPU's completion jitter (a held tick, then two arrivals, one discarded).
        // L starts at 1; a due download of the ring that feeds the presented frame (the arena
        // while the GPU colour path encodes, else the master) that has not completed raises it
        // to 2 at once, and it returns to 1 after LATENCY_RELAX_TICKS ticks in which that
        // ring's 1-frame-old download was always already complete. A ring not issued this tick
        // is drained (newest completed). Synchronous: this tick's own downloads.
        let master_tag = Epoch(self.master_gen);
        let arena_primary = issue_color && color_on;
        let latency = self.latency_frames;
        let pipelined = self.latency == Latency::Pipelined;
        let mut adapt = Delivery::default();
        let mut consumed = if pipelined && issue_master {
            let d = deliver_at_latency(
                &mut self.ring,
                master_tag,
                &mut self.scratch,
                &mut self.delivered_seq,
                latency,
            );
            if !arena_primary {
                adapt = d;
            }
            d.got
        } else {
            self.ring.try_consume(master_tag, &mut self.scratch)
        };
        let mut arena = match self.color.as_mut() {
            Some(c) if pipelined && issue_color => {
                let d = deliver_at_latency(
                    &mut c.ring,
                    Epoch(c.tag),
                    &mut c.scratch,
                    &mut c.delivered_seq,
                    latency,
                );
                if arena_primary {
                    adapt = d;
                }
                d.got
            }
            Some(c) => c.ring.try_consume(Epoch(c.tag), &mut c.scratch),
            None => false,
        };
        if pipelined && !behind {
            if latency == 2 {
                if adapt.next_mapped {
                    self.early_streak += 1;
                } else {
                    self.early_streak = 0;
                }
            }
            if adapt.late {
                self.stats.late += 1;
                self.latency_frames = 2;
                self.early_streak = 0;
            } else if self.latency_frames == 2 && self.early_streak >= LATENCY_RELAX_TICKS {
                self.latency_frames = 1;
                self.early_streak = 0;
            }
        }
        if self.latency == Latency::Synchronous && !behind {
            // On a shared device another thread's `poll` may be running our map callback when
            // our wait returns; offline rendering may block, so wait until it has run.
            let device = &self.ctx.device;
            let mut tries = 0u32;
            while ((issue_master && !consumed) || (issue_color && !arena))
                && tries < SYNC_CONSUME_TRIES
                && !self.ctx.is_lost()
            {
                std::thread::yield_now();
                driver(|| {
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                });
                if !consumed {
                    consumed = self.ring.try_consume(master_tag, &mut self.scratch);
                }
                if !arena {
                    arena = self
                        .color
                        .as_mut()
                        .is_some_and(|c| c.ring.try_consume(Epoch(c.tag), &mut c.scratch));
                }
                tries += 1;
            }
        }
        // Host time of this tick's deliveries out of the mapped staging buffers, `[copy,
        // unmap]`: the master and, on the GPU colour path, the arena (which needs no unpack).
        // Both rings are consumed every tick, so neither reports a stale delivery.
        let mut copy_unmap = self.ring.last_consume_ns();
        if let Some(c) = self.color.as_ref() {
            let [copy, unmap] = c.ring.last_consume_ns();
            copy_unmap[0] = copy_unmap[0].saturating_add(copy);
            copy_unmap[1] = copy_unmap[1].saturating_add(unmap);
        }
        // The packed master preview (taken by Render after the tick, `take_packed`).
        if let Some(p) = self.pack.as_mut() {
            let [copy, unmap] = p.poll();
            copy_unmap[0] = copy_unmap[0].saturating_add(copy);
            copy_unmap[1] = copy_unmap[1].saturating_add(unmap);
        }
        let t_unpack = std::time::Instant::now();
        let mut unpack_ns = 0;
        if consumed {
            unpack_frame(
                &self.scratch,
                self.pixels as usize,
                &mut self.master.view_mut(),
            );
            unpack_ns = ns_since(t_unpack);
            self.have_master = true;
        }
        if arena && let Some(c) = self.color.as_mut() {
            c.ok = true;
        }
        let arena_ok = self.color.as_ref().is_some_and(|c| c.ok);
        let source = if color_on && arena_ok {
            Source::Arena
        } else if self.have_master {
            Source::Master
        } else if arena_ok {
            Source::Arena
        } else if self.inherited.valid {
            Source::Inherited
        } else {
            Source::Master
        };
        if source != Source::Inherited {
            self.inherited.valid = false;
        }
        self.source = source;
        let fresh = match source {
            Source::Master => consumed,
            Source::Arena => arena,
            Source::Inherited => false,
        };
        if fresh {
            self.stats.downloaded += 1;
        } else {
            self.stats.held += 1;
        }
        if source != Source::Master {
            self.stats.arena += 1;
        }
        if source == Source::Arena
            && arena
            && let Some(c) = self.color.as_ref()
            && c.color.estimates()
        {
            // The presented frame's limiter state (gains and sums) becomes the CPU's: the
            // meters read it, and the CPU colour pass continues from it when it takes over.
            ctick.limiter.adopt(&c.color.plan().power);
            if let Some(g) = c.scratch.get(c.color.arena_readback_bytes() as usize..) {
                adopt_power(g, ctick.limiter);
            }
        }
        if let Some(ring) = self.meter_ring.as_mut()
            && ring.try_consume(self.epoch, &mut self.meter_scratch)
        {
            self.mixer
                .decode_meters(&self.meter_scratch, &mut self.meters);
            self.have_meters = true;
        }
        if !behind && let Some(w) = track_taps {
            self.taps.publish(w, mixer);
        }
        let t_end = std::time::Instant::now();
        let ns = |a: std::time::Instant, b: std::time::Instant| {
            u32::try_from(b.saturating_duration_since(a).as_nanos()).unwrap_or(u32::MAX)
        };
        self.tick_timing = GpuTickTiming {
            phase_ns: [
                ns(t_start, t_cpu),
                ns(t_cpu, t_polled),
                ns(t_polled, t_encoder),
                ns(t_encoder, t_record),
                ns(t_record, t_submit),
                ns(t_submit, t_end),
                copy_unmap[0],
                copy_unmap[1],
                unpack_ns,
            ],
            dispatches,
            passes,
            behind,
            done_age,
            latency_frames: if self.latency == Latency::Pipelined {
                u8::try_from(self.latency_frames).unwrap_or(u8::MAX)
            } else {
                0
            },
        };
        self.output()
    }

    /// The newest master preview packed on the GPU that completed since the last call
    /// ([`crate::preview_pack`]). Never waits. RT-safe.
    pub fn take_packed(&mut self) -> Option<Packed<'_>> {
        self.pack.as_mut()?.take()
    }

    /// `true` when the GPU packs the master preview (else the f32 master feeds it).
    #[must_use]
    pub fn packs_preview(&self) -> bool {
        self.pack.is_some()
    }

    /// Pixels of the epoch's master frame.
    #[must_use]
    pub const fn pixels(&self) -> u32 {
        self.pixels
    }

    /// The GPU times of the newest completed timed frame (once per completed frame): each
    /// timed pass `(instance, owner, ns)` and the frame's span (M1c-C1 X5). RT-safe.
    pub fn take_gpu_times(&mut self) -> Option<(&[GpuPassTime], u32)> {
        self.timer.as_mut()?.take()
    }

    /// Whether this epoch's kernels can be timed (the device has timestamp queries).
    #[must_use]
    pub fn timestamps(&self) -> GpuTimestamps {
        if self.timer.is_some() {
            GpuTimestamps::Measured
        } else {
            match self.ctx.timestamps() {
                GpuTimestamps::Measured => GpuTimestamps::Unsupported,
                other => other,
            }
        }
    }

    /// Number of track tap readback lanes of this epoch (diagnostics and tests).
    #[must_use]
    pub fn track_tap_lanes(&self) -> usize {
        self.taps.rings.len()
    }
}

/// A wanted track slot this tick: `(slot, strip, binding generation)`.
type Wanted = (u16, u16, u32);

/// Bookkeeping of one track tap readback lane (the ring itself is in [`TrackTaps::rings`]).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
struct Lane {
    /// Track slot served (`None`: idle).
    slot: Option<u16>,
    /// Binding generation of that slot when the lane took it.
    generation: u32,
    /// Strip of the slot's track in this epoch's program.
    strip: u16,
    /// Readback tag: a private value passed to the ring as its epoch, renewed whenever the
    /// lane starts serving another binding or its track stops producing, so copies still in
    /// flight from before are discarded instead of published under the wrong track.
    tag: u64,
    /// Seconds since the last copy (downloads are paced at [`TAP_INTERVAL_S`]).
    since: f32,
    /// A copy is due this tick.
    due: bool,
    /// This tick: the mixer offered the strip (`Some(true)`: with output, `Some(false)`: it
    /// produced nothing).
    offered: Option<bool>,
    /// The track produced nothing on an earlier tick (black published since).
    black: bool,
}

/// The lane assignment of the track taps: which lane serves which wanted slot, turn-taking
/// when slots outnumber lanes, and the readback tags. Pure bookkeeping (no GPU), real-time
/// safe.
#[derive(Debug)]
struct LaneTable {
    lanes: Box<[Lane]>,
    next_tag: u64,
    /// Where the next turn-taking search starts.
    cursor: u16,
}

impl LaneTable {
    fn new(lanes: usize) -> Self {
        Self {
            lanes: vec![Lane::default(); lanes].into_boxed_slice(),
            next_tag: 1,
            cursor: 0,
        }
    }

    fn tag(&mut self) -> u64 {
        let t = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        t
    }

    /// The next wanted slot (from the cursor, wrapping around) that no lane serves.
    fn unserved(&self, wanted: &[Option<Wanted>]) -> Option<Wanted> {
        let served = |slot: u16| self.lanes.iter().any(|l| l.slot == Some(slot));
        let mut first: Option<Wanted> = None;
        for w in wanted.iter().flatten() {
            if served(w.0) {
                continue;
            }
            if w.0 >= self.cursor {
                return Some(*w);
            }
            first = first.or(Some(*w));
        }
        first
    }

    /// Points `lane` at `want` with a fresh tag; its first copy is due at once.
    fn take(&mut self, lane: usize, (slot, strip, generation): Wanted) {
        let tag = self.tag();
        if let Some(l) = self.lanes.get_mut(lane) {
            *l = Lane {
                slot: Some(slot),
                generation,
                strip,
                tag,
                since: TAP_INTERVAL_S,
                due: false,
                offered: None,
                black: false,
            };
        }
        self.cursor = slot.wrapping_add(1) % TRACK_SLOTS;
    }

    /// Matches the lanes to this tick's wanted slots and decides which copies are due.
    fn assign(&mut self, wanted: &[Option<Wanted>], dt: f32) {
        for l in &mut *self.lanes {
            l.offered = None;
            l.due = false;
            if let Some(slot) = l.slot {
                match wanted.iter().flatten().find(|w| w.0 == slot) {
                    Some(&(_, strip, generation)) if generation == l.generation => l.strip = strip,
                    // Unwanted now, or rebound to another track: idle.
                    _ => l.slot = None,
                }
            }
        }
        for lane in 0..self.lanes.len() {
            if self.lanes.get(lane).is_some_and(|l| l.slot.is_none())
                && let Some(next) = self.unserved(wanted)
            {
                self.take(lane, next);
            }
        }
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        for l in self.lanes.iter_mut().filter(|l| l.slot.is_some()) {
            l.since += dt;
            l.due = l.since >= TAP_INTERVAL_S;
        }
    }

    /// The mixer offered `strip` (`output`: it produced a frame). Returns the lanes whose copy
    /// should be recorded now, as a bit mask.
    fn offer(&mut self, strip: u16, output: bool) -> u16 {
        let mut record = 0u16;
        for (i, l) in self.lanes.iter_mut().enumerate() {
            if l.slot.is_none() || l.strip != strip {
                continue;
            }
            l.offered = Some(output);
            if output && l.due {
                record |= 1 << i;
            }
        }
        record
    }

    /// A copy of `lane` was recorded: the next one is due after [`TAP_INTERVAL_S`].
    fn recorded(&mut self, lane: usize) {
        if let Some(l) = self.lanes.get_mut(lane) {
            l.since = 0.0;
        }
    }

    /// What `lane` publishes after the submit.
    fn outcome(&mut self, lane: usize) -> LaneOutcome {
        let renew = self.next_tag;
        let Some(l) = self.lanes.get_mut(lane) else {
            return LaneOutcome::Idle;
        };
        let Some(slot) = l.slot else {
            return LaneOutcome::Idle;
        };
        if l.offered == Some(true) {
            l.black = false;
            return LaneOutcome::Download {
                slot,
                strip: l.strip,
                tag: l.tag,
            };
        }
        // Stopped, muted or not mixed this tick: black, and copies of the picture before
        // are dropped (new tag on the transition).
        if !l.black {
            l.black = true;
            l.tag = renew;
            self.next_tag = self.next_tag.wrapping_add(1).max(1);
        }
        LaneOutcome::Black { slot }
    }

    /// `lane` delivered a frame (or black): it moves on to the next unserved slot, if any.
    fn delivered(&mut self, lane: usize, wanted: &[Option<Wanted>]) {
        if let Some(next) = self.unserved(wanted) {
            self.take(lane, next);
        }
    }
}

/// What a lane does after the submit ([`LaneTable::outcome`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum LaneOutcome {
    Idle,
    /// Publish the newest download of `tag`, if one is ready.
    Download {
        slot: u16,
        strip: u16,
        tag: u64,
    },
    /// Publish black.
    Black {
        slot: u16,
    },
}

/// Track preview taps on the GPU backend (M1c A2 E7). Each wanted track slot is served by a
/// lane: the mixer offers the strip's output right before its blend
/// ([`MixerGpu::record_tapped`]), the lane records a copy into its readback ring, and the
/// newest completed download is scaled by the strip's `opacity × intensity` and published to
/// the preview bus, exactly what the CPU backend publishes (one or two frames later, like the
/// master). Slots beyond the lane count take turns: a lane moves on to the next unserved slot
/// after each delivered frame. Everything is preallocated at build; no allocation per tick.
#[derive(Debug)]
struct TrackTaps {
    table: LaneTable,
    rings: Box<[ReadbackRing]>,
    pixels: u32,
    /// Download scratch (one frame, `FRAME_BYTES_PER_PIXEL` per pixel).
    scratch: Box<[u8]>,
    /// The unpacked download.
    frame: Frame,
    /// This tick's wanted slots.
    wanted: [Option<Wanted>; TRACK_SLOTS as usize],
}

/// Lanes for a show of `pixels` pixels and `content` content strips (see
/// [`TAP_LANE_BUDGET_BYTES`]).
fn tap_lanes(pixels: u32, content: usize) -> usize {
    let frame_bytes = u64::from(pixels) * lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
    let per_lane = frame_bytes.saturating_mul(READBACK_DEPTH as u64).max(1);
    let budget = usize::try_from(TAP_LANE_BUDGET_BYTES / per_lane).unwrap_or(usize::MAX);
    budget.clamp(1, usize::from(TRACK_SLOTS)).min(content)
}

impl TrackTaps {
    fn new(device: &wgpu::Device, pixels: u32, content: usize) -> Self {
        let lanes = tap_lanes(pixels, content);
        let frame_bytes = u64::from(pixels) * lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
        let rings: Box<[ReadbackRing]> = (0..lanes)
            .map(|_| ReadbackRing::new(device, frame_bytes))
            .collect();
        let (scratch, px) = if lanes > 0 {
            (usize::try_from(frame_bytes).unwrap_or(0), pixels as usize)
        } else {
            (0, 0)
        };
        Self {
            table: LaneTable::new(lanes),
            rings,
            pixels,
            scratch: vec![0u8; scratch].into_boxed_slice(),
            frame: Frame::new(px),
            wanted: [None; TRACK_SLOTS as usize],
        }
    }

    /// Before recording: this tick's wanted slots and due copies.
    fn assign(&mut self, w: &TrackTapWriter<'_>, dt: f32) {
        self.wanted = [None; TRACK_SLOTS as usize];
        for (dst, want) in self.wanted.iter_mut().zip(w.resolved()) {
            *dst = Some(want);
        }
        self.table.assign(&self.wanted, dt);
    }

    fn recorder(&mut self) -> TapRecorder<'_> {
        TapRecorder {
            table: &mut self.table,
            rings: &mut self.rings,
        }
    }

    /// After the submit: publishes the newest download of each lane (or black when its track
    /// produced nothing) and lets lanes take turns.
    fn publish(&mut self, w: &mut TrackTapWriter<'_>, mixer: &MixerRt) {
        let pixels = self.pixels as usize;
        for lane in 0..self.rings.len() {
            let delivered = match self.table.outcome(lane) {
                LaneOutcome::Idle => false,
                LaneOutcome::Black { slot } => {
                    w.publish_black(slot, pixels);
                    true
                }
                LaneOutcome::Download { slot, strip, tag } => {
                    let ready = self
                        .rings
                        .get_mut(lane)
                        .is_some_and(|r| r.try_consume(Epoch(tag), &mut self.scratch));
                    if ready {
                        unpack_frame(&self.scratch, pixels, &mut self.frame.view_mut());
                        let gain = mixer.values().get(usize::from(strip)).map_or(0.0, |v| {
                            if v.flash {
                                1.0
                            } else {
                                v.opacity * v.intensity
                            }
                        });
                        w.publish(slot, self.frame.view(), gain);
                    }
                    ready
                }
            };
            if delivered {
                self.table.delivered(lane, &self.wanted);
            }
        }
    }
}

/// The [`GpuStripTap`] of one tick: records a readback copy for each due lane.
struct TapRecorder<'a> {
    table: &'a mut LaneTable,
    rings: &'a mut [ReadbackRing],
}

impl GpuStripTap for TapRecorder<'_> {
    fn wants(&self, strip: u16) -> bool {
        self.table
            .lanes
            .iter()
            .any(|l| l.slot.is_some() && l.strip == strip)
    }

    fn record_strip(
        &mut self,
        strip: u16,
        planes: Option<(&wgpu::Buffer, &wgpu::Buffer)>,
        len: u32,
        enc: &mut FrameEncoder<'_>,
    ) {
        let record = self.table.offer(strip, planes.is_some());
        let Some((rgbw, alpha)) = planes else { return };
        for (lane, ring) in self.rings.iter_mut().enumerate() {
            if record & (1 << lane) == 0 {
                continue;
            }
            let tag = self.table.lanes.get(lane).map_or(0, |l| l.tag);
            if ring.issue_planes(enc.encoder(), rgbw, alpha, len, Epoch(tag)) {
                self.table.recorded(lane);
            }
        }
    }
}

/// Records insert effect instances for the mixer (their kernels write the instance's
/// exported frame, which the mixer's dry/wet pass reads).
struct InsertKernels<'a> {
    instances: &'a mut [GpuInstance],
    needed: &'a [bool],
}

impl InsertRecorder for InsertKernels<'_> {
    fn record_insert(&mut self, instance: u32, enc: &mut FrameEncoder<'_>) -> bool {
        let i = instance as usize;
        if !self.needed.get(i).copied().unwrap_or(false) {
            return false;
        }
        match self.instances.get_mut(i) {
            Some(GpuInstance::Kernels(g)) => {
                let outer = enc.instance;
                enc.instance = instance;
                g.record(enc);
                enc.instance = outer;
                true
            }
            _ => false,
        }
    }
}

/// Short description of an instance owner for diagnostics.
fn owner_label(owner: &GraphOwner) -> String {
    match owner {
        GraphOwner::Clip { track, .. } => format!("track {track}"),
        GraphOwner::Insert { insert } => format!("insert {insert}"),
        GraphOwner::Transition { track } => format!("transition on track {track}"),
        GraphOwner::Modulator { id } => format!("modulator {id}"),
        GraphOwner::Preview { session, .. } => format!("editor preview of session {session}"),
        _ => "another owner".to_owned(),
    }
}

/// The CPU half of a GPU instance (M1c-B1 §4.6): last tick's GPU → CPU downloads land in
/// their CPU frame registers, the control parts and the CPU partition (`plan.cpu_steps`) run,
/// and every `Upload` source is staged for this tick's queue write (no latency). RT-safe:
/// no allocation (the plan `Arc` is cloned, not its contents).
fn partition_instance(
    g: &mut GpuGraphRuntime,
    rt: &mut GraphRuntime,
    fx: &FrameCtx<'_>,
    store: &mut StateStore,
    pool: &rayon::ThreadPool,
    pixels: usize,
) {
    let plan = Arc::clone(&g.plan);
    // Resource → frame register (frame registers are the plan's first resources).
    let reg_of = |res: u32| {
        plan.frame_res
            .iter()
            .position(|&r| r == res)
            .and_then(|i| u16::try_from(i).ok())
    };
    g.consume_frame_readbacks(|dst, bytes| {
        if let Some(mut f) = reg_of(dst).and_then(|reg| rt.frame_mut(reg)) {
            unpack_frame(bytes, pixels, &mut f);
        }
    });
    rt.eval_partition(fx, store, pool, &plan.cpu_steps);
    for step in &plan.steps {
        if let lux_graph::plan::PlanStep::Upload { src, .. } = *step
            && let Some(cpu) = reg_of(src).and_then(|reg| rt.frame(reg))
            && let Some(dst) = g.staged_frame_mut(src)
        {
            let n = cpu.len().min(dst.len());
            dst.r[..n].copy_from_slice(&cpu.r[..n]);
            dst.g[..n].copy_from_slice(&cpu.g[..n]);
            dst.b[..n].copy_from_slice(&cpu.b[..n]);
            dst.w[..n].copy_from_slice(&cpu.w[..n]);
            dst.a[..n].copy_from_slice(&cpu.a[..n]);
        }
    }
}

/// Copies the control results of the CPU runtime into the GPU runtime's staging (param block,
/// derived values, control registers, per-kernel enable flags). Allocation-free.
fn stage_instance(g: &mut GpuGraphRuntime, rt: &GraphRuntime) {
    let block = rt.param_block();
    let u = g.uniforms_mut();
    let n = block.len().min(u.len());
    u[..n].copy_from_slice(&block[..n]);
    let derived = rt.derived();
    let d = g.derived_mut();
    let n = derived.len().min(d.len());
    d[..n].copy_from_slice(&derived[..n]);
    let controls = rt.controls();
    let c = g.controls_mut();
    let n = controls.len().min(c.len());
    c[..n].copy_from_slice(&controls[..n]);
    let kernels = g.kernels.len();
    for k in 0..kernels {
        let id = u16::try_from(k).unwrap_or(u16::MAX);
        g.set_kernel_enabled(k as u32, rt.kernel_ok(id));
    }
}

/// Why a program cannot run its pixel work on the GPU (`None`: it can). `effect_inputs`:
/// the instance is an insert whose `InputFrame` steps are bound to the strip frame.
fn gpu_ineligible(program: &GraphProgram, effect_inputs: bool) -> Option<String> {
    if program.output.is_none() {
        return Some("the graph has no output".to_owned());
    }
    // A `node_tap` value produced on the device is read back (pinned registers, see
    // `RenderPlan::build`): taps never move an instance off the GPU (01-10).
    for step in &program.steps {
        let why = match step {
            Step::Control { .. }
            | Step::Kernel { .. }
            | Step::FusedKernel { .. }
            | Step::Fill { .. }
            | Step::Clear { .. }
            | Step::Sanitize { .. }
            // Feedback pairs are frame copies into / out of the executor's persistent stores
            // (02 §6.7, 02-16).
            | Step::FeedbackRead { .. }
            | Step::FeedbackWrite { .. }
            // Textures (M1c-B1 §4): texel kernels into rgba16float textures + mip chains.
            | Step::TexelKernel { .. }
            // GPU-lowered CPU nodes (`gen.fire`) are node passes; other CPU nodes run in the
            // CPU partition, uploaded in the same tick (§4.6).
            | Step::Cpu { .. }
            // `comp.blend` is a GPU `BlendPass`.
            | Step::Builtin { .. }
            // Image shaders are node-encoded passes; one without a pass builder falls back
            // in `instance_kernels`.
            | Step::ShaderImage { .. } => continue,
            Step::InputFrame { .. } if effect_inputs => continue,
            Step::InputFrame { .. } => "an effect input outside an insert chain".to_owned(),
            _ => "a step kind without a GPU lowering".to_owned(),
        };
        return Some(format!("{why} runs on the CPU"));
    }
    None
}

/// The GPU plan, kernels, node passes and extra buffers of one eligible program.
struct InstanceKernels {
    plan: Arc<RenderPlan>,
    kernels: Vec<KernelBinding>,
    buffers: Vec<wgpu::Buffer>,
    carried: Vec<(StateKey, GpuResource)>,
    gathers: Vec<GatherSpec>,
    /// Node passes built against the runtime (`comp.blend`, Image shaders).
    pass_builders: Vec<(u32, Box<dyn GpuPassBuilder>)>,
    /// Node slots running in the CPU partition (I01-GPU-FALLBACK per node).
    cpu_nodes: Vec<u16>,
}

/// The emission domain of a plan kernel (texels: storage texture when the adapter supports
/// `rgba16float` storage, else the packed-buffer + copy fallback).
fn emit_domain(domain: Domain, caps: &GpuCaps) -> Result<EmitDomain, String> {
    Ok(match domain {
        Domain::Pixels => EmitDomain::Pixels,
        Domain::Texels { w, h } => EmitDomain::Texels {
            w,
            h,
            target: if caps.storage_rgba16f {
                TexelTarget::Storage
            } else {
                TexelTarget::Attachment
            },
        },
        other => return Err(format!("kernel domain {other:?} has no GPU emission")),
    })
}

/// Emits, compiles and binds every kernel of `program` (Compiler thread; blocking). `Err`
/// carries a human-readable reason (the instance then runs on the CPU).
#[allow(clippy::too_many_lines)]
fn instance_kernels(
    cx: &mut KernelCx<'_>,
    gpu_caps: &GpuCaps,
    canvas: Option<&dyn CanvasEmitter>,
    program: &GraphProgram,
    pixels: u32,
) -> Result<InstanceKernels, String> {
    let device = &cx.ctx.device;
    let pinned: Vec<u16> = program
        .taps
        .iter()
        .filter_map(|t| match t.value {
            ValueRef::Frame(f) => Some(f),
            _ => None,
        })
        .collect();
    let state_keys: Vec<StateKey> = program.state_entries().map(|(k, _)| k).collect();
    let plan = RenderPlan::build(
        &PlanInput {
            steps: &program.steps,
            frame_regs: program.frame_regs,
            textures: &program.textures,
            output: program.output,
            pinned: &pinned,
            state_keys: &state_keys,
        },
        FusionPlan::default(),
        lux_graph::caps::BackendKind::Gpu,
    );
    let mut kernels = Vec::with_capacity(program.kernels.len());
    let mut buffers: Vec<wgpu::Buffer> = Vec::new();
    let mut carried: Vec<(StateKey, GpuResource)> = Vec::new();
    let mut gathers: Vec<GatherSpec> = Vec::new();
    // Feedback stores (02 §6.7, persistent frame resources keyed by the pair's state key)
    // carry their history across recompiles like kernel state (M1c-C1 §3.8): an unchanged key
    // (instance, node, slot, signature) at an unchanged pixel count keeps its buffer. On a stage
    // topology change the history follows its pixels like the CPU feedback buffer
    // (`crate::remap`): a fresh frame gathered from the previous one through the remap table.
    // A pair the CPU does not remap under a remap (no previous state) starts black.
    for pr in &plan.resources {
        if let (Lifetime::Persistent(key), ResourceDesc::FrameBuf { .. }) = (pr.lifetime, pr.desc)
            && !carried.iter().any(|(k, _)| *k == key)
        {
            let job = cx
                .remap
                .and_then(|r| r.jobs.get(&key))
                .filter(|j| key.slot == SLOT_FEEDBACK && j.planes == FEEDBACK_PLANES);
            let frame = match job {
                Some(job) => {
                    let (dst, src) = cx.states.feedback_remapped(device, key, pixels, job);
                    if let Some(src) = src {
                        gathers.push(GatherSpec::Frame {
                            src,
                            dst: share_frame(&dst),
                        });
                    }
                    dst
                }
                None => cx.states.feedback(device, key, pixels, cx.remap.is_some()),
            };
            carried.push((key, GpuResource::Frame(frame)));
        }
    }
    // Texel tables uploaded once per texture register.
    let mut texel_sets: Vec<Option<PixelColumns>> = vec![None; program.textures.len()];
    // The engine runs every graph over all pixels (no partial domain), so the kernel that
    // writes the program output right before its sanitize stores it sanitized instead.
    let sanitizing: Vec<KernelId> = plan.sanitizing_kernels().collect();
    for (ki, vm) in program.kernels.iter().enumerate() {
        let io = plan
            .kernel_io
            .get(ki)
            .ok_or_else(|| format!("kernel {ki} has no bindings in the plan"))?;
        let emit = EmitCx {
            domain: emit_domain(io.domain, gpu_caps).map_err(|e| format!("kernel {ki}: {e}"))?,
            caps: gpu_caps,
            canvas,
            sanitize_out: sanitizing
                .iter()
                .any(|&k| usize::try_from(k).ok() == Some(ki)),
        };
        let wk = emit_program(vm, &[], &emit).map_err(|e| format!("kernel {ki}: {e}"))?;
        let compiled = cx
            .pipelines
            .get_or_create(cx.ctx, &wk, cx.caps)
            .map_err(|e| format!("kernel {ki}: {e}"))?;
        // References in `wk.io` order; inputs resolve through their kernel port.
        let mut refs: Vec<IoRef> = Vec::with_capacity(wk.io.len());
        let mut masks = 0usize;
        let mut columns: Option<PixelColumns> = None;
        for (bi, b) in wk.io.iter().enumerate() {
            let port = wk.io_ports.get(bi).copied().unwrap_or(u16::MAX);
            let arg = io.args.get(usize::from(port)).copied();
            refs.push(match b {
                IoBinding::FrameIn => match arg {
                    Some(KernelArg::Frame(r)) => IoRef::Res(r),
                    // Unconnected port (reads 0).
                    None | Some(KernelArg::None) => IoRef::Unbound,
                    Some(other) => {
                        return Err(format!(
                            "kernel {ki}: frame input port {port} is bound to {other:?}"
                        ));
                    }
                },
                IoBinding::TextureIn => match arg {
                    Some(KernelArg::Texture(r)) => IoRef::Res(r),
                    None | Some(KernelArg::None) => IoRef::Unbound,
                    Some(other) => {
                        return Err(format!(
                            "kernel {ki}: texture input port {port} is bound to {other:?}"
                        ));
                    }
                },
                IoBinding::Mask => {
                    let m = vm
                        .masks
                        .get(masks)
                        .ok_or_else(|| format!("kernel {ki}: mask {masks} missing"))?;
                    masks += 1;
                    let buf = upload_floats(cx.ctx, "lux.kernel.mask", m);
                    let idx = u16::try_from(buffers.len())
                        .map_err(|_| "too many kernel masks".to_owned())?;
                    buffers.push(buf);
                    IoRef::Buffer(idx)
                }
                IoBinding::State => {
                    let node = io
                        .state_node
                        .and_then(|n| program.nodes.get(usize::from(n)))
                        .ok_or_else(|| format!("kernel {ki}: state without a state node"))?;
                    let key = node
                        .pixel_state
                        .and_then(|s| state_keys.get(s as usize))
                        .copied()
                        .ok_or_else(|| format!("kernel {ki}: state node has no pixel state"))?;
                    let elems = u32::from(vm.state_elems);
                    let bytes = u64::from(pixels) * u64::from(elems) * 4;
                    let _ = pixel_state_buffer(cx, &mut carried, &mut gathers, key, elems, pixels);
                    IoRef::State { key, bytes }
                }
                IoBinding::FrameOut => match io.out {
                    KernelOut::Frame(r) => IoRef::Res(r),
                    other => {
                        return Err(format!("kernel {ki}: frame output bound to {other:?}"));
                    }
                },
                IoBinding::TextureOut | IoBinding::TexelBuf => match io.out {
                    KernelOut::Texture(r) => {
                        // Group 1 is the texture's texel table (positions at texel centres).
                        let t = plan
                            .texture_res
                            .iter()
                            .position(|&x| x == r)
                            .ok_or_else(|| format!("kernel {ki}: output {r} is not a texture"))?;
                        let set = match texel_sets.get(t).cloned().flatten() {
                            Some(c) => c,
                            None => {
                                let table = program.texel_tables.get(t).ok_or_else(|| {
                                    format!("kernel {ki}: texture {t} has no texel table")
                                })?;
                                let c = TexelSet::new(device, &cx.ctx.queue, table)
                                    .map_err(|e| format!("kernel {ki}: texel table: {e}"))?
                                    .columns;
                                if let Some(slot) = texel_sets.get_mut(t) {
                                    *slot = Some(c.clone());
                                }
                                c
                            }
                        };
                        columns = Some(set);
                        IoRef::Res(r)
                    }
                    other => {
                        return Err(format!("kernel {ki}: texture output bound to {other:?}"));
                    }
                },
                other => return Err(format!("kernel {ki}: binding {other:?} not supported")),
            });
        }
        kernels.push(KernelBinding {
            kernel: compiled,
            io: wk.io.clone(),
            refs: refs.into_boxed_slice(),
            columns,
            sanitizes_output: wk.sanitizes_output,
        });
    }

    // Node passes: `comp.blend` as a `BlendPass` (mode / opacity read from the param block
    // every frame, like the CPU arm).
    let mut pass_builders: Vec<(u32, Box<dyn GpuPassBuilder>)> = Vec::new();
    let mut cpu_nodes: Vec<u16> = Vec::new();
    let fres = |f: u16| plan.frame_res.get(usize::from(f)).copied();
    for st in &program.steps {
        match st {
            Step::Builtin {
                node,
                op,
                inputs,
                output,
            } => {
                if !matches!(op, BuiltinOp::Blend) {
                    return Err(format!("built-in node #{node} has no GPU pass"));
                }
                let spec = program
                    .nodes
                    .get(usize::from(*node))
                    .ok_or_else(|| format!("built-in node #{node} out of range"))?;
                let offset = |key: &str| {
                    program
                        .params
                        .slots
                        .get(spec.params.0 as usize..spec.params.1 as usize)
                        .and_then(|s| s.iter().find(|s| s.key == key))
                        .map_or(blend_pass::NO_PARAM, |s| s.offset)
                };
                let out = fres(*output).ok_or_else(|| format!("node #{node}: bad output"))?;
                pass_builders.push((
                    u32::from(*node),
                    BlendPass::new(BlendPassDesc {
                        a: inputs.first().copied().flatten().and_then(fres),
                        b: inputs.get(1).copied().flatten().and_then(fres),
                        out,
                        mode_offset: offset("mode"),
                        opacity_offset: offset("opacity"),
                    }),
                ));
            }
            // A GPU-lowered CPU node (`gen.fire`): its pass over the node's per-pixel state
            // (carried by key and gathered through a remap like kernel state).
            Step::Cpu {
                node,
                frame_out,
                gpu: Some(lowering),
                ..
            } => {
                let spec = program
                    .nodes
                    .get(usize::from(*node))
                    .ok_or_else(|| format!("CPU node #{node} out of range"))?;
                let out = frame_out
                    .and_then(fres)
                    .ok_or_else(|| format!("node #{node}: no frame output"))?;
                let key = spec
                    .pixel_state
                    .and_then(|s| state_keys.get(s as usize))
                    .copied()
                    .ok_or_else(|| format!("node #{node}: no per-pixel state"))?;
                let heat = pixel_state_buffer(
                    cx,
                    &mut carried,
                    &mut gathers,
                    key,
                    spec.pixel_state_elems,
                    pixels,
                );
                match &**lowering {
                    GpuLowering::Fire(fire) => pass_builders.push((
                        u32::from(*node),
                        FirePassDesc {
                            fire: fire.clone(),
                            heat,
                            out,
                            derived_offset: spec.derived.0,
                        }
                        .builder(),
                    )),
                    _ => return Err(format!("node #{node}: GPU lowering not supported")),
                }
            }
            Step::Cpu { node, .. } => cpu_nodes.push(*node),
            _ => {}
        }
    }
    // SEAM: shader passes — `gpu_shader::build_shader_passes` (shader agent) extends
    // `pass_builders` with one `raster::ImagePass` per `Step::ShaderImage` node. A node left
    // without a builder sends its graph to the CPU fallback (checked below), never black.
    crate::gpu_shader::build_shader_passes(program, &plan, cx.ctx, &mut pass_builders)?;
    for st in &program.steps {
        if let Step::ShaderImage { node, .. } = st
            && !pass_builders.iter().any(|(n, _)| *n == u32::from(*node))
        {
            return Err(format!("Image shader node #{node} has no GPU pass"));
        }
    }
    Ok(InstanceKernels {
        plan: Arc::new(plan),
        kernels,
        buffers,
        carried,
        gathers,
        pass_builders,
        cpu_nodes,
    })
}

/// The per-pixel state buffer of `key` (`elems` floats per pixel) for this build (kernel
/// state, GPU-lowered CPU nodes): the carried buffer of an unchanged key, or — on a stage
/// topology change whose remap has a job for `key` — a fresh buffer that a gather fills from
/// the previous epoch's through the remap table before the first tick (02 §8.5). Requested
/// once per key and build; later requests return the same buffer.
fn pixel_state_buffer(
    cx: &mut KernelCx<'_>,
    carried: &mut Vec<(StateKey, GpuResource)>,
    gathers: &mut Vec<GatherSpec>,
    key: StateKey,
    elems: u32,
    pixels: u32,
) -> wgpu::Buffer {
    if let Some((_, GpuResource::Buffer(b))) = carried.iter().find(|(k, _)| *k == key) {
        return b.clone();
    }
    let device = &cx.ctx.device;
    let bytes = u64::from(pixels) * u64::from(elems) * 4;
    let job = cx
        .remap
        .and_then(|r| r.jobs.get(&key))
        .filter(|j| j.planes == 1 && j.elems == elems);
    let buf = match job {
        Some(job) => {
            let (dst, src) = cx.states.get_remapped(device, key, bytes, job);
            if let Some(src) = src {
                gathers.push(GatherSpec::Buffer {
                    src,
                    dst: dst.clone(),
                    elems: job.elems,
                    src_len: job.old_len,
                });
            }
            dst
        }
        None => cx.states.get(device, key, bytes),
    };
    carried.push((key, GpuResource::Buffer(buf.clone())));
    buf
}

/// A read-only storage buffer holding `data` (compile side).
fn upload_floats(ctx: &GpuContext, label: &str, data: &[f32]) -> wgpu::Buffer {
    let bytes: &[u8] = bytemuck::cast_slice(data);
    let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (bytes.len() as u64).max(4).next_multiple_of(4),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !bytes.is_empty() {
        ctx.queue.write_buffer(&buf, 0, bytes);
    }
    buf
}

/// The GPU colour path of `show` when its output plan encodes more than
/// `color.gpu_threshold` pixels (04 §5.10); `None` (with an info diagnostic when the plan
/// needs something the kernels lack) keeps the CPU colour pass.
fn build_color(
    cx: &GpuBuildCx<'_>,
    show: &CompiledShow,
    mixer: &MixerGpu,
    diags: &mut Vec<Diagnostic>,
) -> Option<Box<ColorPath>> {
    let plan = &show.output_plan;
    if encoded_pixels(plan) <= u64::from(cx.color_threshold) {
        return None;
    }
    let master = mixer.output()?;
    match GpuColor::build(cx.ctx, plan, master) {
        Ok(color) => {
            let bytes = color.readback_bytes();
            Some(Box::new(ColorPath {
                ring: ReadbackRing::with_depth(&cx.ctx.device, bytes, MASTER_READBACK_DEPTH),
                scratch: vec![0u8; usize::try_from(bytes).unwrap_or(0)].into_boxed_slice(),
                color,
                tag: 0,
                issuing: true,
                ok: false,
                delivered_seq: 0,
                submit_tick: [0; 16],
                observed_seq: 0,
            }))
        }
        Err(e) => {
            diags.push(
                Diagnostic::info(
                    codes::GPU_FALLBACK,
                    format!("the colour pass runs on the CPU: {e}"),
                )
                .with_epoch(show.epoch),
            );
            None
        }
    }
}

/// Builds the GPU half of `show` (Compiler thread; blocking). Instances that cannot run their
/// pixel work on the GPU fall back to CPU evaluation plus upload, each reported in the
/// returned info diagnostics.
///
/// # Errors
/// [`GpuShowError`] when the show as a whole cannot use the GPU (no pixels, mixer features
/// the GPU mixer lacks, or wgpu failures); the caller then runs the epoch on the CPU.
pub fn build(
    cx: &mut GpuBuildCx<'_>,
    show: &CompiledShow,
) -> Result<(GpuShow, Vec<Diagnostic>), GpuShowError> {
    let pixels = u32::try_from(show.pixel_count()).unwrap_or(u32::MAX);
    if pixels == 0 {
        return Err(GpuShowError::NoPixels);
    }
    // The mixer's intermediate frames exist before the instances: insert effects read
    // their strip frame through `InputFrame`.
    let frames = MixerFrames::new(&cx.ctx.device, &show.mixer, pixels);
    let insert_io: Vec<Option<_>> = (0..show.instances.len())
        .map(|i| {
            u32::try_from(i)
                .ok()
                .and_then(|i| show.mixer.insert_io(i))
                .and_then(|slot| frames.get(slot))
        })
        .collect();
    let gpu_caps = cx.ctx.caps;
    let system = cx.ctx.system_kernels()?;
    let columns = cx.columns.clone();
    let canvases = &*show.stage.canvases;
    let canvas: Option<&dyn CanvasEmitter> = (!canvases.slots.is_empty()).then_some(canvases);
    let mut diags = Vec::new();

    // Kernels per instance (CPU fallback per instance with a reason).
    let mut per: Vec<Option<InstanceKernels>> = Vec::with_capacity(show.instances.len());
    for (i, inst) in show.instances.iter().enumerate() {
        let Some(program) = show.graphs.get(inst.program as usize) else {
            per.push(None);
            continue;
        };
        let is_insert = insert_io.get(i).is_some_and(Option::is_some);
        let reason = match gpu_ineligible(program, is_insert) {
            Some(r) => Some(r),
            None => match instance_kernels(
                &mut KernelCx {
                    ctx: cx.ctx,
                    pipelines: cx.pipelines,
                    caps: cx.caps,
                    states: &mut *cx.states,
                    remap: cx.remap,
                },
                &gpu_caps,
                canvas,
                program,
                pixels,
            ) {
                Ok(k) => {
                    // Per-step mixing (M1c-B1 §4.6): each CPU node is reported, and CPU nodes
                    // reading a GPU-produced frame see it one tick late.
                    let node_target = |n: u16| {
                        program.nodes.get(usize::from(n)).map_or_else(
                            || format!("/graphs/{}", program.graph),
                            |spec| format!("/graphs/{}/nodes/{}", program.graph, spec.id),
                        )
                    };
                    for &n in &k.cpu_nodes {
                        diags.push(
                            Diagnostic::info(
                                codes::GPU_FALLBACK,
                                format!(
                                    "node #{n} of graph {} ({}) runs on the CPU; its output is \
                                     uploaded in the same tick",
                                    program.graph,
                                    owner_label(&inst.owner)
                                ),
                            )
                            .with_target(node_target(n))
                            .with_epoch(show.epoch),
                        );
                    }
                    for &n in &*k.plan.latent {
                        let n = u16::try_from(n).unwrap_or(u16::MAX);
                        diags.push(
                            Diagnostic::warning(
                                codes::GPU_CPU_LATENCY,
                                format!(
                                    "CPU node #{n} of graph {} reads a frame produced on the \
                                     GPU: it sees the previous frame's value",
                                    program.graph
                                ),
                            )
                            .with_target(node_target(n))
                            .with_epoch(show.epoch),
                        );
                    }
                    per.push(Some(k));
                    None
                }
                Err(e) => Some(e),
            },
        };
        if let Some(reason) = reason {
            if is_insert {
                // The strip frame lives on the GPU; a CPU effect cannot read it.
                cx.states.retain_used();
                return Err(GpuShowError::Mixer(format!(
                    "insert effect graph {} ({}) needs the CPU: {reason}",
                    program.graph,
                    owner_label(&inst.owner)
                )));
            }
            per.push(None);
            // An editor preview instance (`node_tap`) is CPU by design and never reaches the
            // output, so it is not a fallback worth reporting; every show instance is.
            if matches!(inst.owner, GraphOwner::Preview { .. }) {
                continue;
            }
            diags.push(
                Diagnostic::info(
                    codes::GPU_FALLBACK,
                    format!(
                        "graph {} ({}) runs on the CPU: {reason}",
                        program.graph,
                        owner_label(&inst.owner)
                    ),
                )
                .with_target(format!("/graphs/{}", program.graph))
                .with_epoch(show.epoch),
            );
            // WGSL shader nodes are GPU-only: on the CPU they are black, so a rejected GPU
            // build is an error at each of them (02 §10.4, M1c-B1 §6 step 4), never a silent
            // black node. A build error naming its own code (`E0707: …`) keeps it. (When the
            // node has a last good version, the compiler already substituted it after a
            // failed `probe`; reaching this point means none exists or it fails too.)
            for spec in program
                .nodes
                .iter()
                .filter(|n| n.ty.0.starts_with(SHADER_TYPE_PREFIX))
            {
                diags.push(
                    Diagnostic::error(
                        rejection_code(&reason).to_owned(),
                        format!(
                            "{}: {reason}; {}",
                            codes::SHADER_GPU_REJECTED_MSG,
                            codes::SHADER_BLACK_SUFFIX
                        ),
                    )
                    .with_target(format!("/graphs/{}/nodes/{}", program.graph, spec.id))
                    .with_epoch(show.epoch),
                );
            }
        }
    }
    cx.states.retain_used();

    let req = merge_requirements(per.iter().flatten().map(|k| &*k.plan.transient));
    let n_inst = u32::try_from(show.instances.len()).unwrap_or(u32::MAX);
    let arena = TransientArena::try_build(&cx.ctx.device, &req, n_inst, pixels)?;

    // Per-pixel state and feedback history that follow their pixels through the topology
    // change (03 §9.4, 02 §6.7).
    let specs: Vec<GatherSpec> = per
        .iter_mut()
        .flatten()
        .flat_map(|k| std::mem::take(&mut k.gathers))
        .collect();
    let mut gathers = Vec::with_capacity(specs.len());
    if let (Some(remap), false) = (cx.remap, specs.is_empty()) {
        let table = upload_remap_table(cx.ctx, &remap.remap)?;
        let rows = u32::try_from(remap.remap.new_to_old.len()).unwrap_or(u32::MAX);
        for g in &specs {
            match g {
                GatherSpec::Buffer {
                    src,
                    dst,
                    elems,
                    src_len,
                } => gathers.push(StateGather::new(
                    cx.ctx, &system, &table, src, dst, rows, *elems, *src_len,
                )?),
                GatherSpec::Frame { src, dst } => {
                    gathers.extend(frame_gathers(cx.ctx, &system, &table, src, dst, rows)?);
                }
            }
        }
    }

    let mut instances = Vec::with_capacity(per.len());
    let mut masks = Vec::new();
    for (i, (inst, k)) in show.instances.iter().zip(per).enumerate() {
        let Some(k) = k else {
            instances.push(GpuInstance::Upload);
            continue;
        };
        let program = show.graphs.get(inst.program as usize).cloned();
        let (uniform_floats, control_regs) = program
            .as_ref()
            .map_or((0, 0), |p| (p.params.defaults.len(), p.control_regs));
        masks.extend(k.buffers.iter().cloned());
        let input: Vec<&GpuFrame> = insert_io.get(i).copied().flatten().into_iter().collect();
        let rt = GpuGraphRuntime::build(
            cx.ctx,
            GpuGraphDesc {
                program,
                plan: k.plan,
                kernels: k.kernels,
                exported: u32::try_from(i).unwrap_or(u32::MAX),
                pixels,
                domain: None,
                columns: &columns,
                arena: &arena,
                swap_pairs: &[],
                inputs: &input,
                buffers: k.buffers,
                passes: Vec::new(),
                pass_builders: k.pass_builders,
                carried: k.carried,
                uniform_floats,
                control_regs,
                system: &system,
                epoch: show.epoch,
            },
        )
        .map_err(|source| GpuShowError::Instance {
            instance: i,
            source,
        })?;
        instances.push(GpuInstance::Kernels(Box::new(rt)));
    }

    let sources: Vec<Option<SourcePlanes>> = arena
        .exported
        .iter()
        .map(|f| Some(SourcePlanes::from(f)))
        .collect();
    let is_insert: Box<[bool]> = insert_io.iter().map(Option::is_some).collect();
    drop(insert_io);
    let mixer = MixerGpu::with_frames(cx.ctx, Arc::clone(&show.mixer), pixels, sources, frames)?;
    let meter_bytes = mixer.meter_bytes();
    let meter_ring = (meter_bytes > 0).then(|| ReadbackRing::new(&cx.ctx.device, meter_bytes));
    let meters = MeterBlock::new(show.mixer.strips.len());
    let bytes = u64::from(pixels) * lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
    let ring = ReadbackRing::with_depth(&cx.ctx.device, bytes, MASTER_READBACK_DEPTH);
    let content = show
        .mixer
        .strips
        .iter()
        .filter(|s| s.track.is_some() && s.play.is_some())
        .count();
    let taps = TrackTaps::new(&cx.ctx.device, pixels, content);
    let color = build_color(cx, show, &mixer, &mut diags);
    let pack = mixer
        .output()
        .and_then(|out| match PreviewPack::new(cx.ctx, out, pixels) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "GPU preview packer unavailable; the f32 master feeds the preview");
                None
            }
        });
    let n = instances.len();
    Ok((
        GpuShow {
            ctx: Arc::clone(cx.ctx),
            epoch: show.epoch,
            pixels,
            arena,
            instances: instances.into_boxed_slice(),
            mixer,
            ring,
            scratch: vec![0u8; usize::try_from(bytes).unwrap_or(0)].into_boxed_slice(),
            master: Frame::new(pixels as usize),
            have_master: false,
            latency: cx.latency,
            latency_frames: 1,
            delivered_seq: 0,
            early_streak: 0,
            tick_no: 0,
            submit_tick: [0; 16],
            observed_seq: 0,
            needed: vec![false; n].into_boxed_slice(),
            blank: vec![false; n].into_boxed_slice(),
            tap_primary: 0,
            tap_preview: 0,
            is_insert,
            meter_ring,
            meter_scratch: vec![0u8; usize::try_from(meter_bytes).unwrap_or(0)].into_boxed_slice(),
            meters,
            have_meters: false,
            taps,
            stats: GpuTickStats::default(),
            tick_timing: GpuTickTiming::default(),
            gathers_pending: !gathers.is_empty(),
            gathers: gathers.into_boxed_slice(),
            timer: GpuTimer::new(&cx.ctx.device, &cx.ctx.queue, show.epoch),
            buffer_ops: match lux_render::gpu::buffer_ops::BufferPipelines::shared(cx.ctx) {
                Ok(pipes) => Some(lux_render::gpu::buffer_ops::BufferOps::new(pipes)),
                Err(e) => {
                    tracing::warn!("GPU buffer clear/copy kernels rejected ({e}); blit commands");
                    None
                }
            },
            split: SplitProfile::from_env(n),
            submitter: submit_thread(cx.ctx, cx.latency),
            color,
            pack,
            master_gen: 0,
            master_issuing: true,
            master_wanted: false,
            inherited: InheritedArena::default(),
            source: Source::Master,
            _columns: columns,
            _masks: masks.into_boxed_slice(),
        },
        diags,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = TAP_INTERVAL_S;

    fn wanted(slots: &[(u16, u16, u32)]) -> [Option<Wanted>; TRACK_SLOTS as usize] {
        let mut w = [None; TRACK_SLOTS as usize];
        for (dst, s) in w.iter_mut().zip(slots) {
            *dst = Some(*s);
        }
        w
    }

    /// One tick of one lane: the mixer offers every strip with output; returns the slot the
    /// lane delivered (its download is ready at once here).
    fn tick(t: &mut LaneTable, w: &[Option<Wanted>]) -> Option<u16> {
        t.assign(w, DT);
        for (_, strip, _) in w.iter().flatten() {
            let rec = t.offer(*strip, true);
            for lane in 0..t.lanes.len() {
                if rec & (1 << lane) != 0 {
                    t.recorded(lane);
                }
            }
        }
        match t.outcome(0) {
            LaneOutcome::Download { slot, .. } => {
                t.delivered(0, w);
                Some(slot)
            }
            LaneOutcome::Black { slot } => {
                t.delivered(0, w);
                Some(slot)
            }
            LaneOutcome::Idle => None,
        }
    }

    #[test]
    fn lane_budget_scales_with_the_show() {
        assert_eq!(
            tap_lanes(812, 3),
            3,
            "small show: one lane per content track"
        );
        assert_eq!(tap_lanes(812, 20), usize::from(TRACK_SLOTS));
        assert_eq!(tap_lanes(812, 0), 0, "no content tracks, no lanes");
        assert_eq!(tap_lanes(1_000_000, 8), 1, "a million pixels: one lane");
        assert!(tap_lanes(300_000, 8) >= 1);
    }

    #[test]
    fn one_lane_serves_every_wanted_slot_in_turn() {
        let mut t = LaneTable::new(1);
        let w = wanted(&[(0, 4, 1), (3, 6, 1), (5, 2, 1)]);
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(tick(&mut t, &w));
        }
        assert_eq!(
            seen,
            [Some(0), Some(3), Some(5), Some(0), Some(3), Some(5)],
            "the lane takes turns over the wanted slots"
        );
    }

    #[test]
    fn enough_lanes_pin_one_slot_each() {
        let mut t = LaneTable::new(3);
        let w = wanted(&[(0, 4, 1), (1, 6, 1)]);
        t.assign(&w, DT);
        let slots: Vec<Option<u16>> = t.lanes.iter().map(|l| l.slot).collect();
        assert_eq!(slots, [Some(0), Some(1), None]);
        let tags: Vec<u64> = t.lanes.iter().map(|l| l.tag).collect();
        for _ in 0..4 {
            t.assign(&w, DT);
            let _ = t.offer(4, true);
            let _ = t.offer(6, true);
            for lane in 0..2 {
                assert!(matches!(t.outcome(lane), LaneOutcome::Download { .. }));
                t.delivered(lane, &w);
            }
        }
        assert_eq!(
            t.lanes.iter().map(|l| l.tag).collect::<Vec<_>>(),
            tags,
            "a pinned lane keeps its tag (no copies discarded)"
        );
    }

    #[test]
    fn copies_are_paced_and_rebinding_renews_the_tag() {
        let mut t = LaneTable::new(1);
        let w = wanted(&[(2, 7, 1)]);
        t.assign(&w, 0.0);
        assert_eq!(t.offer(7, true), 1, "the first copy is due at once");
        t.recorded(0);
        t.assign(&w, DT / 4.0);
        assert_eq!(t.offer(7, true), 0, "paced at TAP_INTERVAL_S");
        let before = t.lanes[0].tag;
        // The slot is rebound to another track (new generation): the lane starts over.
        let w2 = wanted(&[(2, 3, 2)]);
        t.assign(&w2, DT / 4.0);
        assert_eq!(t.lanes[0].slot, Some(2));
        assert_eq!(t.lanes[0].strip, 3);
        assert_ne!(
            t.lanes[0].tag, before,
            "copies of the old track are discarded"
        );
        // Unwanted: idle.
        t.assign(&wanted(&[]), DT);
        assert_eq!(t.lanes[0].slot, None);
        assert_eq!(t.outcome(0), LaneOutcome::Idle);
    }

    #[test]
    fn a_track_that_stops_publishes_black_and_drops_older_copies() {
        let mut t = LaneTable::new(1);
        let w = wanted(&[(1, 5, 1)]);
        t.assign(&w, DT);
        let _ = t.offer(5, true);
        let LaneOutcome::Download { tag: playing, .. } = t.outcome(0) else {
            panic!("a playing strip downloads");
        };
        // Stopped: the mixer offers it without output (or not at all).
        t.assign(&w, DT);
        assert_eq!(t.offer(5, false), 0, "nothing to copy");
        assert_eq!(t.outcome(0), LaneOutcome::Black { slot: 1 });
        t.assign(&w, DT);
        assert_eq!(
            t.outcome(0),
            LaneOutcome::Black { slot: 1 },
            "not offered: black"
        );
        // Playing again: a new tag, so a copy from before the stop is never shown.
        t.assign(&w, DT);
        let _ = t.offer(5, true);
        let LaneOutcome::Download { tag, .. } = t.outcome(0) else {
            panic!("downloads again");
        };
        assert_ne!(tag, playing);
    }

    /// The GPU side of a remap resolves each job to the keys of both epochs and keeps its
    /// layout: a feedback job (planar, [`FEEDBACK_PLANES`] planes) is told apart from kernel
    /// state, and its previous pixel count comes from the CPU buffer length.
    #[test]
    fn gpu_remap_resolves_feedback_jobs_by_key() {
        use crate::remap::{PixelRemapJob, PixelRemapSwap};
        use lux_graph::instance::GraphInstanceId;
        let key = |node: u128, slot: u16, signature: u64| StateKey {
            instance: GraphInstanceId(3),
            node: lux_core::id::NodeId::from_u128(node),
            slot,
            signature,
        };
        let prev = [
            key(1, lux_graph::state::SLOT_PIXELS, 10),
            key(2, SLOT_FEEDBACK, 20),
        ];
        let new = [
            key(2, SLOT_FEEDBACK, 21),
            key(1, lux_graph::state::SLOT_PIXELS, 11),
        ];
        let swap = PixelRemapSwap {
            remap: Arc::new(PixelRemap {
                from: 1,
                to: 2,
                new_to_old: vec![1, 0, lux_stage::NO_SOURCE].into_boxed_slice(),
                kept: 2,
            }),
            jobs: vec![
                PixelRemapJob {
                    old: 1,
                    new: 0,
                    elems: 1,
                    planes: FEEDBACK_PLANES,
                    old_len: 2 * FEEDBACK_PLANES,
                },
                PixelRemapJob {
                    old: 0,
                    new: 1,
                    elems: 3,
                    planes: 1,
                    old_len: 6,
                },
                // A job whose index is outside the plans is dropped.
                PixelRemapJob {
                    old: 7,
                    new: 0,
                    elems: 1,
                    planes: 1,
                    old_len: 2,
                },
            ]
            .into_boxed_slice(),
        };
        let r = GpuRemap::new(&swap, &prev, &new);
        assert_eq!(r.jobs.len(), 2);
        let fb = r.jobs[&new[0]];
        assert_eq!(fb.old, prev[1]);
        assert_eq!(fb.planes, FEEDBACK_PLANES);
        assert_eq!(fb.old_pixels(), 2);
        let st = r.jobs[&new[1]];
        assert_eq!(st.old, prev[0]);
        assert_eq!((st.elems, st.planes, st.old_pixels()), (3, 1, 2));
        assert_eq!(&*r.remap.new_to_old, &[1, 0, lux_stage::NO_SOURCE]);
    }
}
