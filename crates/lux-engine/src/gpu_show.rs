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
//! | Programs with CPU nodes, built-in blends or textures | CPU ([`GraphRuntime::eval`]), output uploaded into the instance's exported frame |
//! | Mixer control (solo, launches, fade) | CPU ([`MixerRt::update`]) |
//! | Mixer pixels and the master epilogue (no limiter, 09 D7) | GPU ([`MixerGpu`]) |
//! | Insert effects (05-6) | GPU: the effect instance's kernels, recorded by the mixer at its chain position, reading the strip frame through `InputFrame` |
//! | Strip and master meters (05-11) | GPU reduction, downloaded through a second [`ReadbackRing`] |
//! | Colour pass and output encode | CPU, from the downloaded master frame |
//!
//! An insert effect whose graph needs the CPU (CPU nodes, textures) cannot read the
//! GPU strip frame, so such a show compiles for the CPU as a whole (a [`codes::GPU_BUILD`]
//! warning names the insert). Every other fallback is per instance and reported as a
//! [`codes::GPU_FALLBACK`] info diagnostic, never silently.
//!
//! The controls of a running insert instance are evaluated even when its strip frame turns
//! out empty on the GPU (the CPU mixer skips the chain then); this affects only stateful
//! control nodes of effect graphs on silent strips.
//!
//! # Latency and determinism
//!
//! The master frame reaches the CPU through a [`ReadbackRing`] that never waits: in the live
//! engine ([`Latency::Pipelined`]) the colour pass uses the newest completed download, which is
//! normally the previous tick's master (one frame of latency, 01 §8.4); until a download of the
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
//! rebuilds the GPU half; per-pixel kernel state then follows its pixels through the
//! `PixelRemap` ([`GpuRemap`]): fresh buffers are gathered from the previous epoch's at the
//! start of the new epoch's first tick ([`StateGather`]), exactly when the CPU gathers its own.
//!
//! # Real-time rules
//!
//! [`GpuShow::render`] allocates nothing in our code: bind groups, uniform staging, readback
//! entries and the CPU master frame are built by [`build`]. Every call into wgpu runs inside a
//! [`lux_render::gpu::rt::DriverScope`] (wgpu's own allocations are counted separately, M1d §9).
//! A lost device is observed through a relaxed atomic; Render then holds the last good frame
//! and records nothing until Control's CPU recompile lands.

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::rt::SlotState;
use lux_core::time::Epoch;
use lux_graph::caps::{EngineCaps, GpuCaps};
use lux_graph::fusion::FusionPlan;
use lux_graph::plan::{KernelArg, KernelOut, PlanInput, RenderPlan};
use lux_graph::program::{Step, ValueRef};
use lux_graph::state::StateKey;
use lux_graph::wgsl::{CanvasEmitter, EmitCx, abi::IoBinding, emit_program};
use lux_graph::{FrameCtx, FrameRef, GraphOwner, GraphProgram};
use lux_mixer::gpu::{GpuStripTap, InsertRecorder, MixerFrames, MixerGpu, SourcePlanes};
use lux_mixer::{MeterBlock, MixCx, MixerRt};
use lux_render::blend::Frame;
use lux_render::gpu::arena::merge_requirements;
use lux_render::gpu::executor::{
    FrameUniform, GpuGraphDesc, GpuGraphRuntime, IoRef, KernelBinding, PixelColumns,
};
use lux_render::gpu::frame::unpack_frame;
use lux_render::gpu::readback::READBACK_DEPTH;
use lux_render::gpu::remap::{StateGather, upload_remap_table};
use lux_render::gpu::rt::driver;
use lux_render::gpu::{
    FrameEncoder, GpuContext, GpuRecorder, GpuResource, PipelineCache, ReadbackRing, TransientArena,
};
use lux_render::{GraphRuntime, StateStore};
use lux_stage::PixelRemap;

use crate::preview_bus::TRACK_SLOTS;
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
}

/// One remapped per-pixel state (from a `crate::remap::PixelRemapJob`), by its new key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GpuRemapJob {
    /// Key of the state in the previous epoch.
    pub old: StateKey,
    /// Floats per pixel.
    pub elems: u32,
    /// Length of the previous buffer in floats (`old pixels × elems`).
    pub old_len: u32,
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

/// A gather to prepare for one remapped state buffer.
struct GatherSpec {
    src: wgpu::Buffer,
    dst: wgpu::Buffer,
    elems: u32,
    src_len: u32,
}

/// Per-pixel kernel state buffers by key, kept across recompiles so stateful GPU kernels
/// carry their state like the CPU `StateStore` does (02 §8.5).
#[derive(Debug, Default)]
pub struct GpuStatePool {
    buffers: HashMap<StateKey, wgpu::Buffer>,
    used: Vec<StateKey>,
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

    /// Drops the buffers the last build did not use (call after each build).
    fn retain_used(&mut self) {
        let used = std::mem::take(&mut self.used);
        self.buffers.retain(|k, _| used.contains(k));
    }

    /// Forgets every buffer (device change).
    pub fn clear(&mut self) {
        self.buffers.clear();
        self.used.clear();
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

/// How one graph instance runs on the GPU backend.
#[derive(Debug)]
#[non_exhaustive]
pub enum GpuInstance {
    /// Kernel bodies dispatched on the GPU; the CPU runtime does the control part.
    Kernels(Box<GpuGraphRuntime>),
    /// Evaluated by the CPU runtime; its output is uploaded into the exported frame.
    Upload,
}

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
    needed: Box<[bool]>,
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
    /// Per-pixel state gathers of a topology change, recorded once at the start of the
    /// first tick (see the module docs).
    gathers: Box<[StateGather]>,
    gathers_pending: bool,
    /// Kept alive with the bind groups that reference them.
    _columns: PixelColumns,
    _masks: Box<[wgpu::Buffer]>,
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
    /// [`GpuShow::render`] (an [`GpuInstance::Upload`] instance the mixer needed), so values
    /// tapped from it are current (`node_tap`, 01-10).
    #[must_use]
    pub fn cpu_evaluated(&self, i: usize) -> bool {
        self.needed.get(i).copied().unwrap_or(false)
            && matches!(self.instances.get(i), Some(GpuInstance::Upload))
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

    /// Per-pixel state gathers this half carries (`0` unless it was built for a topology
    /// change with remapped GPU state), and whether they are still to be recorded.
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

    /// Adopts the master frame of the previous epoch until this epoch's first download
    /// completes, so a recompile never flashes black (Render, tick step 0; bounded copy, no
    /// allocation).
    pub fn inherit_master(&mut self, prev: &Self) {
        if !prev.have_master || self.have_master {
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

    /// One Render tick on the GPU (tick steps 4–6): control parts on the CPU, kernels, mixer
    /// and epilogue recorded into one encoder, one submit, master download. Returns the
    /// master frame the colour pass must use (the newest completed download, or the held
    /// frame). RT-safe: no allocation in our code.
    pub fn render(&mut self, t: GpuTick<'_, '_>) -> FrameRef<'_> {
        if self.ctx.is_lost() {
            // Hold the last good frame; Control recompiles for the CPU (01 §8.4).
            self.stats.lost += 1;
            self.stats.held += 1;
            return self.master.view();
        }
        let GpuTick {
            runtimes,
            store,
            mixer,
            slots,
            fx,
            mix,
            pool,
            track_taps,
        } = t;

        // Mixer control step: which instances play this tick, and the mixer uniforms.
        mixer.update(mix, slots);
        let queue = &self.ctx.queue;
        self.mixer.prepare(queue, mixer, slots);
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
                    rt.eval_controls(fx, store);
                    stage_instance(g, rt);
                    g.set_frame(frame);
                }
                GpuInstance::Upload => {
                    if let Some(exported) = self.arena.exported.get(i) {
                        match rt.eval(fx, store, pool) {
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

        // One encoder: state gathers (first tick only), graphs, mixer (with its inserts) +
        // epilogue, downloads (D7).
        let mut enc = FrameEncoder::new(&self.ctx.device);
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
            match inst {
                GpuInstance::Kernels(g) if needed => g.record(&mut enc),
                GpuInstance::Upload if needed => {}
                _ => {
                    if let Some(f) = self.arena.exported.get(i) {
                        enc.clear_buffer(&f.rgbw);
                        enc.clear_buffer(&f.alpha);
                    }
                }
            }
        }
        if let Some(w) = track_taps.as_deref() {
            self.taps.assign(w, fx.time.dt);
        }
        self.mixer.record_tapped(
            &mut enc,
            &mut InsertKernels {
                instances: &mut self.instances,
                needed: &self.needed,
            },
            &mut self.taps.recorder(),
        );
        if let Some(out) = self.mixer.output() {
            self.ring.issue_frame(&mut enc.encoder, out, self.epoch);
        }
        if let (Some(ring), Some(buf)) = (self.meter_ring.as_mut(), self.mixer.meter_buffer()) {
            ring.issue(&mut enc.encoder, buf, self.epoch);
        }
        enc.submit(queue);
        self.stats.submitted += 1;
        if self.latency == Latency::Synchronous {
            let device = &self.ctx.device;
            driver(|| {
                // A loss surfaces through the lost callback; the frame is then held.
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
            });
        }

        // Newest completed download → CPU master (else hold).
        let mut consumed = self.ring.try_consume(self.epoch, &mut self.scratch);
        if self.latency == Latency::Synchronous {
            // On a shared device another thread's `poll` may be running our map callback when
            // our wait returns; offline rendering may block, so wait until it has run.
            let device = &self.ctx.device;
            let mut tries = 0u32;
            while !consumed && tries < SYNC_CONSUME_TRIES && !self.ctx.is_lost() {
                std::thread::yield_now();
                driver(|| {
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                });
                consumed = self.ring.try_consume(self.epoch, &mut self.scratch);
                tries += 1;
            }
        }
        if consumed {
            unpack_frame(
                &self.scratch,
                self.pixels as usize,
                &mut self.master.view_mut(),
            );
            self.have_master = true;
            self.stats.downloaded += 1;
        } else {
            self.stats.held += 1;
        }
        if let Some(ring) = self.meter_ring.as_mut()
            && ring.try_consume(self.epoch, &mut self.meter_scratch)
        {
            self.mixer
                .decode_meters(&self.meter_scratch, &mut self.meters);
            self.have_meters = true;
        }
        if let Some(w) = track_taps {
            self.taps.publish(w, mixer);
        }
        self.master.view()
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
            if ring.issue_planes(&mut enc.encoder, rgbw, alpha, len, Epoch(tag)) {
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
                g.record(enc);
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
        other => format!("{other:?}"),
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
    // A `node_tap` reads the tapped value on the CPU (01-10). Insert effects keep their
    // kernels (their strip frame lives on the GPU); their taps use the preview instance.
    if !program.taps.is_empty() && !effect_inputs {
        return Some("a node_tap preview of it is open".to_owned());
    }
    if !program.textures.is_empty() {
        return Some("texture resources run on the CPU in M1d".to_owned());
    }
    for step in &program.steps {
        let why = match step {
            Step::Control { .. }
            | Step::Kernel { .. }
            | Step::FusedKernel { .. }
            | Step::Fill { .. }
            | Step::Rasterize { .. }
            | Step::Clear { .. }
            | Step::Sanitize { .. }
            // Feedback pairs are frame copies into / out of the executor's persistent stores
            // (02 §6.7, 02-16).
            | Step::FeedbackRead { .. }
            | Step::FeedbackWrite { .. } => continue,
            Step::InputFrame { .. } if effect_inputs => continue,
            Step::InputFrame { .. } => "an effect input outside an insert chain".to_owned(),
            Step::Cpu { node, .. } => format!("CPU node #{node}"),
            Step::Builtin { node, .. } => format!("built-in node #{node} (blend)"),
            _ => "a step kind without a GPU lowering".to_owned(),
        };
        return Some(format!("{why} runs on the CPU"));
    }
    None
}

/// The GPU plan, kernels and extra buffers of one eligible program.
struct InstanceKernels {
    plan: Arc<RenderPlan>,
    kernels: Vec<KernelBinding>,
    buffers: Vec<wgpu::Buffer>,
    carried: Vec<(StateKey, GpuResource)>,
    gathers: Vec<GatherSpec>,
}

/// Emits, compiles and binds every kernel of `program` (Compiler thread; blocking). `Err`
/// carries a human-readable reason (the instance then runs on the CPU).
fn instance_kernels(
    cx: &mut GpuBuildCx<'_>,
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
            textures: &[],
            output: program.output,
            pinned: &pinned,
            state_keys: &state_keys,
        },
        FusionPlan::default(),
        lux_graph::caps::BackendKind::Gpu,
    );
    let emit = EmitCx {
        caps: gpu_caps,
        canvas,
    };
    let mut kernels = Vec::with_capacity(program.kernels.len());
    let mut buffers: Vec<wgpu::Buffer> = Vec::new();
    let mut carried: Vec<(StateKey, GpuResource)> = Vec::new();
    let mut gathers: Vec<GatherSpec> = Vec::new();
    for (ki, vm) in program.kernels.iter().enumerate() {
        let io = plan
            .kernel_io
            .get(ki)
            .ok_or_else(|| format!("kernel {ki} has no bindings in the plan"))?;
        let wk = emit_program(vm, &[], &emit).map_err(|e| format!("kernel {ki}: {e}"))?;
        let compiled = cx
            .pipelines
            .get_or_create(device, &wk, cx.caps)
            .map_err(|e| format!("kernel {ki}: {e}"))?;
        // References in `wk.io` order: frame inputs by ascending port, masks, state, output.
        let mut refs: Vec<IoRef> = Vec::with_capacity(wk.io.len());
        let mut frame_ports = vm
            .varying
            .iter()
            .chain(vm.uniform.iter())
            .filter(|i| {
                matches!(
                    i.op,
                    lux_graph::ir::Op::FrameIn | lux_graph::ir::Op::FrameLoadAt
                )
            })
            .map(|i| i.imm >> 8)
            .collect::<Vec<u32>>();
        frame_ports.sort_unstable();
        frame_ports.dedup();
        let mut ports = frame_ports.into_iter();
        let mut masks = 0usize;
        for b in &*wk.io {
            refs.push(match b {
                IoBinding::FrameIn => {
                    let port = ports
                        .next()
                        .ok_or_else(|| format!("kernel {ki}: frame input list mismatch"))?;
                    match io.args.get(port as usize) {
                        Some(KernelArg::Frame(r)) => IoRef::Res(*r),
                        _ => {
                            return Err(format!(
                                "kernel {ki}: frame input port {port} is not bound to a frame"
                            ));
                        }
                    }
                }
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
                    let bytes = u64::from(pixels) * u64::from(vm.state_elems) * 4;
                    if !carried.iter().any(|(k, _)| *k == key) {
                        let job = cx
                            .remap
                            .and_then(|r| r.jobs.get(&key))
                            .filter(|j| j.elems == u32::from(vm.state_elems));
                        let buf = match job {
                            Some(job) => {
                                let (dst, src) = cx.states.get_remapped(device, key, bytes, job);
                                if let Some(src) = src {
                                    gathers.push(GatherSpec {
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
                        carried.push((key, GpuResource::Buffer(buf)));
                    }
                    IoRef::State { key, bytes }
                }
                IoBinding::FrameOut => match io.out {
                    KernelOut::Frame(r) => IoRef::Res(r),
                    _ => {
                        return Err(format!(
                            "kernel {ki}: texture output runs on the CPU in M1d"
                        ));
                    }
                },
                other => return Err(format!("kernel {ki}: binding {other:?} not supported")),
            });
        }
        kernels.push(KernelBinding {
            kernel: compiled,
            io: wk.io.clone(),
            refs: refs.into_boxed_slice(),
        });
    }
    Ok(InstanceKernels {
        plan: Arc::new(plan),
        kernels,
        buffers,
        carried,
        gathers,
    })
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
            None => match instance_kernels(cx, &gpu_caps, canvas, program, pixels) {
                Ok(k) => {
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
        }
    }
    cx.states.retain_used();

    let req = merge_requirements(per.iter().flatten().map(|k| &*k.plan.transient));
    let n_inst = u32::try_from(show.instances.len()).unwrap_or(u32::MAX);
    let arena = TransientArena::try_build(&cx.ctx.device, &req, n_inst, pixels)?;

    // Per-pixel state that follows its pixels through the topology change (03 §9.4).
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
            gathers.push(StateGather::new(
                cx.ctx, &system, &table, &g.src, &g.dst, rows, g.elems, g.src_len,
            )?);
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
        let input: Vec<&lux_render::gpu::GpuFrame> =
            insert_io.get(i).copied().flatten().into_iter().collect();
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
    let mixer = MixerGpu::with_frames(
        &cx.ctx.device,
        Arc::clone(&show.mixer),
        pixels,
        sources,
        frames,
    )?;
    let meter_bytes = mixer.meter_bytes();
    let meter_ring = (meter_bytes > 0).then(|| ReadbackRing::new(&cx.ctx.device, meter_bytes));
    let meters = MeterBlock::new(show.mixer.strips.len());
    let bytes = u64::from(pixels) * lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
    let ring = ReadbackRing::new(&cx.ctx.device, bytes);
    let content = show
        .mixer
        .strips
        .iter()
        .filter(|s| s.track.is_some() && s.play.is_some())
        .count();
    let taps = TrackTaps::new(&cx.ctx.device, pixels, content);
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
            needed: vec![false; n].into_boxed_slice(),
            is_insert,
            meter_ring,
            meter_scratch: vec![0u8; usize::try_from(meter_bytes).unwrap_or(0)].into_boxed_slice(),
            meters,
            have_meters: false,
            taps,
            stats: GpuTickStats::default(),
            gathers_pending: !gathers.is_empty(),
            gathers: gathers.into_boxed_slice(),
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
}
