//! Backend-neutral render plan of one graph program: the 02 §6.12 schedule and the 02 §6.13
//! resource allocation. Built from the scheduled nodes and a [`crate::fusion::FusionPlan`];
//! executed by `lux_render::runtime::GraphRuntime` (CPU steps only) and
//! `lux_render::gpu::GpuGraphRuntime` (all steps).
//!
//! The M0 [`crate::program::Step`] list stays the CPU executor's input until the graph owner
//! migrates `GraphRuntime` onto [`RenderPlan`]; both are produced by the same compile so CPU and
//! GPU schedules are identical by construction (same order, same tie-break `(level, NodeId)`).
//!
//! **Mixer.** The mixer is not part of a graph plan. Its GPU ops are recorded into the same
//! frame `CommandEncoder` after all graph plans (`lux_render::gpu::FrameEncoder`), reading
//! graph outputs from [`Lifetime::Exported`] slots (05 §4.3–4.5).
//!
//! **Building.** [`RenderPlan::build`] derives the plan from a compiled program's steps
//! (`crate::program::Step`): every frame register becomes one resource value, kernels map to
//! [`PlanStep::CpuKernel`] or [`PlanStep::GpuKernel`] by backend, and [`RenderPlan::kernel_io`]
//! gives each kernel's argument bindings in resource slots (what the GPU executor binds in
//! group 2, [`crate::wgsl::abi`]).
//!
//! **Owner:** graph agent.

use lux_model::doc::graph::Elem;
use smallvec::SmallVec;

use crate::caps::BackendKind;
use crate::fusion::{Domain, FusionPlan};
use crate::program::{Step, TextureDesc, ValueRef};
use crate::state::StateKey;

/// Index of a step in [`RenderPlan::steps`] (interval endpoints for [`Lifetime::Transient`]).
pub type StepIdx = u32;
/// Index of a kernel in [`FusionPlan::groups`].
pub type KernelId = u32;
/// Index of a virtual resource slot in [`RenderPlan::resources`].
pub type ResSlot = u32;
/// Index of a readback ring (01 §8.4, N = 3).
pub type ReadbackRingId = u16;
/// Index of a feedback pair (02 §6.7).
pub type FeedbackId = u16;

/// Texture formats the M1 engine allocates (02 §6.13 `TexFmt`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TexFmt {
    /// `rgba16float` (GPU default; CPU stores f32 planes).
    Rgba16F,
    /// `rgba8unorm-srgb` (decoded media, M2).
    Rgba8Srgb,
    /// `r32float` (masks, data textures).
    R32F,
}

/// Buffer usage class for node scratch buffers.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BufUsage {
    /// Read/write storage.
    Storage,
    /// Uniform block.
    Uniform,
    /// Copy source for readback.
    Readback,
}

/// What a resource is (02 §6.13). Equivalence classes for pooling are exact equality.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResourceDesc {
    /// N-pixel frame (premultiplied RGBW, optional α plane).
    FrameBuf {
        /// Has α.
        alpha: bool,
    },
    /// N × elem, a materialized Field / PixelSignal.
    FieldBuf {
        /// Element.
        elem: Elem,
    },
    /// 2-D texture.
    Texture {
        /// Width.
        w: u32,
        /// Height.
        h: u32,
        /// Format.
        fmt: TexFmt,
        /// Mip chain.
        mips: bool,
    },
    /// Node scratch.
    Buffer {
        /// Size in bytes.
        bytes: u64,
        /// Usage.
        usage: BufUsage,
    },
}

/// Lifetime of a resource value (02 §6.13).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Lifetime {
    /// Pooled; live on `[first, last]` steps.
    Transient {
        /// First step.
        first: StepIdx,
        /// Last step.
        last: StepIdx,
    },
    /// Program output, live until the mixer consumed it this frame.
    Exported,
    /// Never aliased (LastGood policy, taps).
    Pinned,
    /// Survives frames and recompiles (feedback, trails).
    Persistent(StateKey),
}

/// One schedule step (02 §6.12). Order within a plan is normative (see the module docs of
/// 02 §6.12: readback consume → control → compose → CPU → upload → GPU → readback issue →
/// feedback swap).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlanStep {
    /// Poll a readback ring without blocking; keep the previous value if not mapped yet.
    ReadbackConsume {
        /// Ring.
        ring: ReadbackRingId,
        /// Destination control register.
        dst: u16,
    },
    /// Control-rate node evaluation (node slot).
    Control {
        /// Node slot.
        node: u32,
    },
    /// Compose base + wired + modulation into the ParamBlock; upload uniforms on the GPU.
    ComposeParams,
    /// CPU node `process()`.
    Cpu {
        /// Node slot.
        node: u32,
    },
    /// VM run of a fused kernel over its domain.
    CpuKernel {
        /// Kernel.
        kernel: KernelId,
    },
    /// CPU → GPU upload.
    Upload {
        /// CPU-side resource.
        src: ResSlot,
        /// GPU-side resource.
        dst: ResSlot,
    },
    /// Plane copy of one frame resource into another (the `Rasterize` auto-converter).
    Copy {
        /// Source resource.
        src: ResSlot,
        /// Destination resource.
        dst: ResSlot,
    },
    /// Node-encoded GPU pass (texture nodes, WGSL `Image`/`Compute` shader nodes).
    GpuPass {
        /// Node slot.
        node: u32,
    },
    /// Compute dispatch of a fused kernel.
    GpuKernel {
        /// Kernel.
        kernel: KernelId,
    },
    /// Clear a resource (optionally only the complement of the graph domain).
    Clear {
        /// Resource.
        res: ResSlot,
        /// Only pixels outside the graph's selection.
        domain_complement: bool,
    },
    /// `copy_buffer_to_buffer` + `map_async` after submit.
    ReadbackIssue {
        /// Source resource.
        src: ResSlot,
        /// Ring.
        ring: ReadbackRingId,
    },
    /// Ping-pong swap of a feedback pair (no copy).
    FeedbackSwap {
        /// Pair.
        fb: FeedbackId,
    },
    /// Broadcast a control value into a frame resource (control → non-kernel consumer).
    Fill {
        /// Control source.
        src: ValueRef,
        /// Destination resource.
        dst: ResSlot,
    },
    /// Copy last frame's feedback value into a resource (the read half of pair `fb`).
    FeedbackRead {
        /// Pair.
        fb: FeedbackId,
        /// Destination resource.
        dst: ResSlot,
    },
    /// Store a resource as the next frame's feedback value (the write half of pair `fb`).
    FeedbackWrite {
        /// Pair.
        fb: FeedbackId,
        /// Source resource (`None` = black).
        src: Option<ResSlot>,
    },
    /// Effect-graph input `index` copied into a resource.
    InputFrame {
        /// External input index.
        index: u16,
        /// Destination resource.
        dst: ResSlot,
    },
    /// Program output sanitize epilogue (02 §3.8); the GPU fuses it into the last writer.
    Sanitize {
        /// Resource.
        res: ResSlot,
    },
    /// Regenerate mip levels 1.. of a texture resource from level 0 (2×2 box per level,
    /// matching `CpuImage::downsample_into`; M1c-B1 §4.2).
    GenerateMips {
        /// Texture resource.
        tex: ResSlot,
    },
    /// Start-of-tick copy of last tick's GPU→CPU readback into a CPU frame (one frame of
    /// latency, `W0502`; M1c-B1 §4.6).
    ReadbackFrameConsume {
        /// Ring.
        ring: ReadbackRingId,
        /// Destination resource.
        dst: ResSlot,
    },
}

/// One argument of a kernel in resource terms (group-2 binding order = argument order).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KernelArg {
    /// Unconnected (reads 0).
    None,
    /// Frame / materialized field resource.
    Frame(ResSlot),
    /// Control register (uniform).
    Control(u16),
    /// Control register read as grey.
    ControlGray(u16),
    /// Texture resource.
    Texture(ResSlot),
}

/// Where a kernel writes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum KernelOut {
    /// Frame resource (Pixels domain).
    Frame(ResSlot),
    /// Texture resource (Texels domain).
    Texture(ResSlot),
}

/// Bindings of one kernel (index = `KernelId` = index into `GraphProgram::kernels`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelIo {
    /// Domain.
    pub domain: Domain,
    /// Arguments by kernel input port.
    pub args: Box<[KernelArg]>,
    /// Output.
    pub out: KernelOut,
    /// Member node slots (params composed, faults checked).
    pub members: SmallVec<[u16; 8]>,
    /// Members whose control part (`prepare`) runs with this kernel.
    pub prepare: SmallVec<[u16; 8]>,
    /// Node whose per-pixel state the kernel uses.
    pub state_node: Option<u16>,
}

/// One allocated virtual slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PlannedResource {
    /// Kind.
    pub desc: ResourceDesc,
    /// Lifetime.
    pub lifetime: Lifetime,
    /// Arena slot after linear scan (transients share slots; invariant A1).
    pub slot: u32,
}

/// Per-graph schedule + resources. Immutable once built; shared by CPU and GPU executors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderPlan {
    /// Backend the steps were built for.
    pub backend: Option<BackendKind>,
    /// Fusion result the kernels refer to.
    pub fusion: FusionPlan,
    /// Kernel bindings (index = `KernelId`).
    pub kernel_io: Box<[KernelIo]>,
    /// Resource of each frame register of the program (index = register).
    pub frame_res: Box<[ResSlot]>,
    /// Resource of each texture register of the program.
    pub texture_res: Box<[ResSlot]>,
    /// Resource holding the program output.
    pub output: Option<ResSlot>,
    /// Steps in execution order.
    pub steps: Box<[PlanStep]>,
    /// Resource values.
    pub resources: Box<[PlannedResource]>,
    /// Transient arena requirement: slot count per resource class (02 §6.13
    /// `TransientRequirements`), merged by max over graphs into the show-level arena.
    pub transient: Box<[(ResourceDesc, u32)]>,
    /// Per program step (index = `GraphProgram::steps` index): `true` when the step's data
    /// work runs on the CPU in this plan (M1c-B1 §4.6 per-step mixing). The CPU backend marks
    /// every step; the GPU backend marks CPU-only nodes (`Step::Cpu`), whose outputs are
    /// uploaded in the same tick (no latency).
    pub cpu_steps: Box<[bool]>,
    /// Node slots of CPU steps that read a GPU-produced frame: they see last tick's value
    /// (one frame of latency through `ReadbackIssue` → `ReadbackFrameConsume`, `W0502`).
    pub latent: Box<[u32]>,
}

/// Linear-scan allocation of transient values (02 §6.13). Writes [`PlannedResource::slot`] and
/// returns the per-class requirement of the transient arena.
///
/// * Transients of one class (exact [`ResourceDesc`] equality) share slots: a slot is reused
///   only when the previous value's last step is strictly before the new value's first step
///   (invariant **A1**: values sharing `(desc, slot)` have disjoint intervals; property-tested).
/// * `Exported`, `Pinned` and `Persistent` values are never aliased: each gets its own slot,
///   numbered after the class's transient slots, and they are not part of the requirement.
#[must_use]
pub fn allocate(resources: &mut [PlannedResource]) -> Box<[(ResourceDesc, u32)]> {
    let mut classes: Vec<ResourceDesc> = Vec::new();
    for r in resources.iter() {
        if !classes.contains(&r.desc) {
            classes.push(r.desc);
        }
    }
    let mut req = Vec::with_capacity(classes.len());
    for class in classes {
        let mut transients: Vec<usize> = resources
            .iter()
            .enumerate()
            .filter(|(_, r)| r.desc == class && matches!(r.lifetime, Lifetime::Transient { .. }))
            .map(|(i, _)| i)
            .collect();
        let interval = |r: &PlannedResource| match r.lifetime {
            Lifetime::Transient { first, last } => (first, last.max(first)),
            _ => (0, StepIdx::MAX),
        };
        transients.sort_by_key(|&i| (interval(&resources[i]), i));
        // (last step, slot) of active values; free slots popped lowest first.
        let mut active: Vec<(StepIdx, u32)> = Vec::new();
        let mut free: Vec<u32> = Vec::new();
        let mut n_slots: u32 = 0;
        for i in transients {
            let (first, last) = interval(&resources[i]);
            active.retain(|&(l, s)| {
                if l < first {
                    free.push(s);
                    false
                } else {
                    true
                }
            });
            free.sort_unstable_by(|a, b| b.cmp(a));
            let slot = free.pop().unwrap_or_else(|| {
                n_slots += 1;
                n_slots - 1
            });
            resources[i].slot = slot;
            active.push((last, slot));
        }
        // Non-transient values get unique slots after the transient ones; they are owned
        // outside the transient pool (persistent state / exported buffers) and are not part
        // of the pool requirement.
        let others = resources
            .iter_mut()
            .filter(|r| r.desc == class && !matches!(r.lifetime, Lifetime::Transient { .. }));
        for (r, slot) in others.zip(n_slots..) {
            r.slot = slot;
        }
        if n_slots > 0 {
            req.push((class, n_slots));
        }
    }
    req.into_boxed_slice()
}

/// Inputs of [`RenderPlan::build`] taken from a compiled program.
#[derive(Clone, Copy, Debug)]
pub struct PlanInput<'a> {
    /// Program steps.
    pub steps: &'a [Step],
    /// Frame register count.
    pub frame_regs: u16,
    /// Texture registers.
    pub textures: &'a [TextureDesc],
    /// Output register.
    pub output: Option<u16>,
    /// Registers that must stay readable after `eval` (taps).
    pub pinned: &'a [u16],
    /// Program-local state index → key (feedback buffers are persistent resources).
    pub state_keys: &'a [StateKey],
}

impl RenderPlan {
    /// The kernel that can store the program output already sanitized (02 §3.8) in place of
    /// the `Sanitize` at step `i`: a Pixels-domain GPU kernel recorded right before it, that
    /// writes the sanitized frame and is dispatched by no other step. Nothing runs between the
    /// two, so no reader sees the frame unsanitized either way.
    #[must_use]
    pub fn sanitize_writer(&self, i: usize) -> Option<KernelId> {
        let PlanStep::Sanitize { res } = *self.steps.get(i)? else {
            return None;
        };
        let PlanStep::GpuKernel { kernel } = *self.steps.get(i.checked_sub(1)?)? else {
            return None;
        };
        let io = self.kernel_io.get(usize::try_from(kernel).ok()?)?;
        let once = self
            .steps
            .iter()
            .filter(|s| matches!(**s, PlanStep::GpuKernel { kernel: k } if k == kernel))
            .count()
            == 1;
        (once && io.domain == Domain::Pixels && io.out == KernelOut::Frame(res)).then_some(kernel)
    }

    /// Every kernel [`sanitize_writer`](Self::sanitize_writer) names.
    pub fn sanitizing_kernels(&self) -> impl Iterator<Item = KernelId> + '_ {
        (0..self.steps.len()).filter_map(|i| self.sanitize_writer(i))
    }

    /// Builds the plan of a compiled program for `backend` (02 §6.12 order: control →
    /// compose → CPU → upload → kernels → readback issue → feedback).
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn build(input: &PlanInput<'_>, fusion: FusionPlan, backend: BackendKind) -> Self {
        let gpu = backend == BackendKind::Gpu;
        let nf = usize::from(input.frame_regs);
        let mut resources: Vec<PlannedResource> = Vec::with_capacity(nf + input.textures.len());
        let mut first = vec![StepIdx::MAX; nf];
        let mut last = vec![0 as StepIdx; nf];
        let mut steps: Vec<PlanStep> = Vec::with_capacity(input.steps.len() + 2);
        let mut kernel_io: Vec<(u16, KernelIo)> = Vec::new();
        let mut feedback: Vec<u32> = Vec::new();
        // Per-step CPU/GPU mixing (M1c-B1 §4.6): which program steps run on the CPU, which
        // frame registers a CPU step produced this tick, registers that must not alias
        // (uploads land before the tick's commands; readback sources are read after them),
        // and the GPU → CPU edges (ring, register) read back with one frame of latency.
        let mut cpu_steps: Vec<bool> = vec![!gpu; input.steps.len()];
        let mut cpu_written = vec![false; nf];
        let mut pin_extra: Vec<u16> = Vec::new();
        let mut readbacks: Vec<(ReadbackRingId, u16)> = Vec::new();
        let mut latent: Vec<u32> = Vec::new();
        let fb_id = |state: u32, fb: &mut Vec<u32>| -> FeedbackId {
            let i = fb.iter().position(|&s| s == state).unwrap_or_else(|| {
                fb.push(state);
                fb.len() - 1
            });
            FeedbackId::try_from(i).unwrap_or(FeedbackId::MAX)
        };
        // Frame registers are resources 0..nf; textures follow.
        let frame_res: Box<[ResSlot]> = (0..nf as u32).collect();
        let texture_res: Box<[ResSlot]> = (0..input.textures.len() as u32)
            .map(|t| nf as u32 + t)
            .collect();
        let fres = |f: u16| frame_res.get(usize::from(f)).copied();
        // Feedback buffers follow the frames and textures, one per pair in pair order.
        let fb_base = (nf + input.textures.len()) as u32;
        let fb_res = |fb: FeedbackId| fb_base + u32::from(fb);
        let tres = |t: u16| texture_res.get(usize::from(t)).copied();
        let arg = |r: &Option<ValueRef>| match r {
            None => KernelArg::None,
            Some(ValueRef::Frame(f)) => fres(*f).map_or(KernelArg::None, KernelArg::Frame),
            Some(ValueRef::Control(c)) => KernelArg::Control(*c),
            Some(ValueRef::ControlGray(c)) => KernelArg::ControlGray(*c),
            Some(ValueRef::Texture(t)) => tres(*t).map_or(KernelArg::None, KernelArg::Texture),
        };
        let touch = |f: u16, at: usize, first: &mut [StepIdx], last: &mut [StepIdx]| {
            let f = usize::from(f);
            if f < first.len() {
                let at = StepIdx::try_from(at).unwrap_or(StepIdx::MAX);
                first[f] = first[f].min(at);
                last[f] = last[f].max(at);
            }
        };
        // Control steps first (they are already first in program order).
        let mut composed = false;
        for (si, st) in input.steps.iter().enumerate() {
            let is_control = matches!(st, Step::Control { .. });
            if !is_control && !composed {
                steps.push(PlanStep::ComposeParams);
                composed = true;
            }
            let at = steps.len();
            let frames_of = |inputs: &[Option<ValueRef>]| -> SmallVec<[u16; 8]> {
                inputs
                    .iter()
                    .filter_map(|r| match r {
                        Some(ValueRef::Frame(f)) => Some(*f),
                        _ => None,
                    })
                    .collect()
            };
            match st {
                Step::Control { node, .. } => steps.push(PlanStep::Control {
                    node: u32::from(*node),
                }),
                Step::Kernel {
                    node,
                    kernel,
                    inputs,
                    output,
                } => {
                    for f in frames_of(inputs) {
                        touch(f, at, &mut first, &mut last);
                    }
                    touch(*output, at, &mut first, &mut last);
                    kernel_io.push((
                        *kernel,
                        KernelIo {
                            domain: Domain::Pixels,
                            args: inputs.iter().map(arg).collect(),
                            out: KernelOut::Frame(fres(*output).unwrap_or(ResSlot::MAX)),
                            members: smallvec::smallvec![*node],
                            prepare: smallvec::smallvec![*node],
                            state_node: Some(*node),
                        },
                    ));
                    steps.push(kernel_step(gpu, *kernel));
                }
                Step::FusedKernel {
                    kernel,
                    members,
                    prepare,
                    inputs,
                    output,
                    state_node,
                } => {
                    for f in frames_of(inputs) {
                        touch(f, at, &mut first, &mut last);
                    }
                    touch(*output, at, &mut first, &mut last);
                    kernel_io.push((
                        *kernel,
                        KernelIo {
                            domain: Domain::Pixels,
                            args: inputs.iter().map(arg).collect(),
                            out: KernelOut::Frame(fres(*output).unwrap_or(ResSlot::MAX)),
                            members: members.clone(),
                            prepare: prepare.clone(),
                            state_node: *state_node,
                        },
                    ));
                    steps.push(kernel_step(gpu, *kernel));
                }
                Step::TexelKernel {
                    kernel,
                    members,
                    prepare,
                    inputs,
                    texture,
                } => {
                    let td = input.textures.get(usize::from(*texture));
                    kernel_io.push((
                        *kernel,
                        KernelIo {
                            domain: Domain::Texels {
                                w: td.map_or(0, |t| t.w),
                                h: td.map_or(0, |t| t.h),
                            },
                            args: inputs.iter().map(arg).collect(),
                            out: KernelOut::Texture(tres(*texture).unwrap_or(ResSlot::MAX)),
                            members: members.clone(),
                            prepare: prepare.clone(),
                            state_node: None,
                        },
                    ));
                    steps.push(kernel_step(gpu, *kernel));
                    // GPU texel kernels regenerate the texture's mip chain on the device (the
                    // CPU runtime downsamples after its own texel run).
                    if gpu
                        && let Some(tex) = tres(*texture)
                        && td.is_some_and(|t| t.mips)
                    {
                        steps.push(PlanStep::GenerateMips { tex });
                    }
                }
                // A GPU-lowered CPU node (`gen.fire`) is a node-encoded GPU pass on the GPU
                // backend: its control part runs with the other control parts, no upload.
                Step::Cpu {
                    node,
                    inputs,
                    frame_out,
                    gpu: Some(_),
                    ..
                } if gpu => {
                    for f in frames_of(inputs) {
                        touch(f, at, &mut first, &mut last);
                    }
                    if let Some(o) = frame_out {
                        touch(*o, at, &mut first, &mut last);
                    }
                    steps.push(PlanStep::GpuPass {
                        node: u32::from(*node),
                    });
                }
                Step::Cpu {
                    node,
                    inputs,
                    frame_out,
                    ..
                } => {
                    if let Some(c) = cpu_steps.get_mut(si) {
                        *c = true;
                    }
                    for f in frames_of(inputs) {
                        touch(f, at, &mut first, &mut last);
                        // A GPU-produced frame read by a CPU node: last tick's GPU value is
                        // read back (one frame of latency, W0502).
                        if gpu && !cpu_written.get(usize::from(f)).copied().unwrap_or(true) {
                            if !readbacks.iter().any(|&(_, r)| r == f) {
                                let ring =
                                    ReadbackRingId::try_from(readbacks.len()).unwrap_or(u16::MAX);
                                readbacks.push((ring, f));
                                pin_extra.push(f);
                            }
                            if !latent.contains(&u32::from(*node)) {
                                latent.push(u32::from(*node));
                            }
                        }
                    }
                    steps.push(PlanStep::Cpu {
                        node: u32::from(*node),
                    });
                    if let Some(o) = frame_out {
                        touch(*o, at, &mut first, &mut last);
                        if let Some(w) = cpu_written.get_mut(usize::from(*o)) {
                            *w = true;
                        }
                        if gpu && let Some(r) = fres(*o) {
                            // Same-tick upload (no latency): queue writes land before the
                            // tick's commands, so the destination must not alias.
                            steps.push(PlanStep::Upload { src: r, dst: r });
                            pin_extra.push(*o);
                        }
                    }
                }
                Step::Builtin {
                    node,
                    inputs,
                    output,
                    ..
                } => {
                    for f in inputs.iter().flatten() {
                        touch(*f, at, &mut first, &mut last);
                    }
                    touch(*output, at, &mut first, &mut last);
                    let node = u32::from(*node);
                    steps.push(if gpu {
                        PlanStep::GpuPass { node }
                    } else {
                        PlanStep::Cpu { node }
                    });
                }
                Step::Fill { src, dst } => {
                    touch(*dst, at, &mut first, &mut last);
                    if let Some(d) = fres(*dst) {
                        steps.push(PlanStep::Fill { src: *src, dst: d });
                    }
                }
                Step::Clear { frame } => {
                    touch(*frame, at, &mut first, &mut last);
                    if let Some(r) = fres(*frame) {
                        steps.push(PlanStep::Clear {
                            res: r,
                            domain_complement: false,
                        });
                    }
                }
                Step::Sanitize { frame } => {
                    touch(*frame, at, &mut first, &mut last);
                    if let Some(r) = fres(*frame) {
                        steps.push(PlanStep::Sanitize { res: r });
                    }
                }
                // Feedback pairs (02 §6.7) lower to copies from / into the pair's persistent
                // buffer (resource `fb_res(fb)`, never aliased): the read sees last tick's write.
                Step::FeedbackRead { state, dst } => {
                    touch(*dst, at, &mut first, &mut last);
                    let fb = fb_id(*state, &mut feedback);
                    if let Some(d) = fres(*dst) {
                        steps.push(PlanStep::Copy {
                            src: fb_res(fb),
                            dst: d,
                        });
                    }
                }
                Step::FeedbackWrite { state, src } => {
                    if let Some(s) = src {
                        touch(*s, at, &mut first, &mut last);
                    }
                    let fb = fb_id(*state, &mut feedback);
                    steps.push(match src.and_then(fres) {
                        Some(s) => PlanStep::Copy {
                            src: s,
                            dst: fb_res(fb),
                        },
                        None => PlanStep::Clear {
                            res: fb_res(fb),
                            domain_complement: false,
                        },
                    });
                }
                Step::InputFrame { index, dst } => {
                    touch(*dst, at, &mut first, &mut last);
                    if let Some(d) = fres(*dst) {
                        steps.push(PlanStep::InputFrame {
                            index: *index,
                            dst: d,
                        });
                    }
                }
                // Image-flavour shader (02 §10.1): a node-encoded render pass into the texture,
                // then its mip chain. The CPU backend runs the node's (black) CPU arm.
                Step::ShaderImage { node, texture, .. } => {
                    let node = u32::from(*node);
                    if gpu {
                        steps.push(PlanStep::GpuPass { node });
                        if let Some(tex) = tres(*texture)
                            && input
                                .textures
                                .get(usize::from(*texture))
                                .is_some_and(|t| t.mips)
                        {
                            steps.push(PlanStep::GenerateMips { tex });
                        }
                    } else {
                        steps.push(PlanStep::Cpu { node });
                    }
                }
            }
        }
        if !composed {
            steps.push(PlanStep::ComposeParams);
        }
        // Pinned registers are `node_tap` values (01-10), read on the CPU: on the GPU every one
        // the device produces is read back too (one frame of latency, like a GPU → CPU edge,
        // but no consuming node is latent). CPU-produced registers are already on the host.
        if gpu {
            for &f in input.pinned {
                if usize::from(f) < nf
                    && !cpu_written.get(usize::from(f)).copied().unwrap_or(true)
                    && !readbacks.iter().any(|&(_, r)| r == f)
                {
                    let ring = ReadbackRingId::try_from(readbacks.len()).unwrap_or(u16::MAX);
                    readbacks.push((ring, f));
                }
            }
        }
        // GPU → CPU edges: consume last tick's download at the start of the tick (before the
        // CPU partition), issue this tick's download after the GPU steps.
        if !readbacks.is_empty() {
            let mut consume: Vec<PlanStep> = readbacks
                .iter()
                .filter_map(|&(ring, f)| {
                    fres(f).map(|dst| PlanStep::ReadbackFrameConsume { ring, dst })
                })
                .collect();
            let shift = consume.len();
            consume.append(&mut steps);
            steps = consume;
            // Step indices moved; shift the recorded intervals.
            let shift = StepIdx::try_from(shift).unwrap_or(StepIdx::MAX);
            for (a, b) in first.iter_mut().zip(last.iter_mut()) {
                if *a != StepIdx::MAX {
                    *a = a.saturating_add(shift);
                    *b = b.saturating_add(shift);
                }
            }
            for &(ring, f) in &readbacks {
                if let Some(src) = fres(f) {
                    steps.push(PlanStep::ReadbackIssue { src, ring });
                }
            }
        }
        // Resources: frame registers, then textures, then feedback buffers.
        for f in 0..nf {
            let pinned = input
                .pinned
                .iter()
                .chain(pin_extra.iter())
                .any(|&p| usize::from(p) == f);
            let lifetime = if input.output.is_some_and(|o| usize::from(o) == f) {
                Lifetime::Exported
            } else if pinned {
                Lifetime::Pinned
            } else if first[f] == StepIdx::MAX {
                Lifetime::Transient { first: 0, last: 0 }
            } else {
                Lifetime::Transient {
                    first: first[f],
                    last: last[f],
                }
            };
            resources.push(PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha: true },
                lifetime,
                slot: 0,
            });
        }
        for t in input.textures {
            resources.push(PlannedResource {
                desc: ResourceDesc::Texture {
                    w: t.w,
                    h: t.h,
                    fmt: TexFmt::Rgba16F,
                    mips: t.mips,
                },
                lifetime: Lifetime::Pinned,
                slot: 0,
            });
        }
        for &state in &feedback {
            // Keyed so a backend can carry the buffer across recompiles; a program without the
            // state declaration (never produced by the compiler) still gets a private buffer.
            let lifetime = input
                .state_keys
                .get(state as usize)
                .map_or(Lifetime::Pinned, |key| Lifetime::Persistent(*key));
            resources.push(PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha: true },
                lifetime,
                slot: 0,
            });
        }
        let transient = allocate(&mut resources);
        // Kernel io in kernel-index order.
        kernel_io.sort_by_key(|(k, _)| *k);
        let max_k = kernel_io.last().map_or(0, |(k, _)| usize::from(*k) + 1);
        let mut io: Vec<KernelIo> = Vec::with_capacity(max_k);
        let mut it = kernel_io.into_iter().peekable();
        for k in 0..max_k {
            match it.peek() {
                Some((kk, _)) if usize::from(*kk) == k => {
                    if let Some((_, v)) = it.next() {
                        io.push(v);
                    }
                }
                _ => io.push(KernelIo {
                    domain: Domain::Pixels,
                    args: Box::new([]),
                    out: KernelOut::Frame(ResSlot::MAX),
                    members: SmallVec::new(),
                    prepare: SmallVec::new(),
                    state_node: None,
                }),
            }
        }
        Self {
            backend: Some(backend),
            fusion,
            kernel_io: io.into_boxed_slice(),
            output: input.output.and_then(fres),
            frame_res,
            texture_res,
            steps: steps.into_boxed_slice(),
            resources: resources.into_boxed_slice(),
            transient,
            cpu_steps: cpu_steps.into_boxed_slice(),
            latent: latent.into_boxed_slice(),
        }
    }
}

const fn kernel_step(gpu: bool, kernel: u16) -> PlanStep {
    let kernel = kernel as KernelId;
    if gpu {
        PlanStep::GpuKernel { kernel }
    } else {
        PlanStep::CpuKernel { kernel }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn tr(first: StepIdx, last: StepIdx) -> PlannedResource {
        PlannedResource {
            desc: ResourceDesc::FrameBuf { alpha: true },
            lifetime: Lifetime::Transient { first, last },
            slot: 0,
        }
    }

    #[test]
    fn linear_scan_reuses_after_last_use() {
        let mut r = vec![tr(0, 1), tr(1, 2), tr(2, 3), tr(3, 4)];
        let req = allocate(&mut r);
        assert_eq!(r.iter().map(|x| x.slot).collect::<Vec<_>>(), [0, 1, 0, 1]);
        assert_eq!(&*req, &[(ResourceDesc::FrameBuf { alpha: true }, 2)]);
        // Exported values are never aliased and not part of the requirement.
        let mut r = vec![
            tr(0, 0),
            PlannedResource {
                lifetime: Lifetime::Exported,
                ..tr(0, 0)
            },
        ];
        let req = allocate(&mut r);
        assert_eq!(r[1].slot, 1);
        assert_eq!(req[0].1, 1);
    }

    fn build(steps: &[Step], nf: u16, textures: &[TextureDesc], gpu: bool) -> RenderPlan {
        RenderPlan::build(
            &PlanInput {
                steps,
                frame_regs: nf,
                textures,
                output: Some(nf - 1),
                pinned: &[],
                state_keys: &[],
            },
            FusionPlan::default(),
            if gpu {
                BackendKind::Gpu
            } else {
                BackendKind::Cpu
            },
        )
    }

    fn cpu_step(node: u16, input: Option<u16>, out: u16) -> Step {
        Step::Cpu {
            node,
            inputs: input.map(ValueRef::Frame).into_iter().map(Some).collect(),
            frame_out: Some(out),
            controls_out: SmallVec::new(),
            gpu: None,
        }
    }

    /// A CPU node with a GPU lowering (`gen.fire`).
    fn lowered_step(node: u16, out: u16) -> Step {
        let fire = crate::nodes::fire::FireGpu::default();
        Step::Cpu {
            node,
            inputs: SmallVec::new(),
            frame_out: Some(out),
            controls_out: SmallVec::new(),
            gpu: Some(std::sync::Arc::new(crate::node::GpuLowering::Fire(fire))),
        }
    }

    fn kernel(node: u16, k: u16, input: Option<u16>, out: u16) -> Step {
        Step::Kernel {
            node,
            kernel: k,
            inputs: input.map(ValueRef::Frame).into_iter().map(Some).collect(),
            output: out,
        }
    }

    /// M1c-B1 §4.6: a CPU node feeding the GPU uploads in the same tick (pinned destination,
    /// no latency); the CPU backend marks every step as CPU work.
    #[test]
    fn cpu_to_gpu_edge_uploads_same_tick() {
        let steps = [cpu_step(0, None, 0), kernel(1, 0, Some(0), 1)];
        let p = build(&steps, 2, &[], true);
        assert_eq!(&*p.cpu_steps, &[true, false]);
        assert!(p.latent.is_empty());
        let up = p
            .steps
            .iter()
            .position(|s| matches!(s, PlanStep::Upload { src: 0, dst: 0 }))
            .expect("upload");
        let k = p
            .steps
            .iter()
            .position(|s| matches!(s, PlanStep::GpuKernel { kernel: 0 }))
            .expect("kernel");
        assert!(up < k, "{:?}", p.steps);
        assert_eq!(p.resources[0].lifetime, Lifetime::Pinned);
        assert!(!p.steps.iter().any(|s| matches!(
            s,
            PlanStep::ReadbackIssue { .. } | PlanStep::ReadbackFrameConsume { .. }
        )));
        let c = build(&steps, 2, &[], false);
        assert_eq!(&*c.cpu_steps, &[true, true]);
        assert!(!c.steps.iter().any(|s| matches!(s, PlanStep::Upload { .. })));
    }

    /// A GPU-lowered CPU node (`gen.fire`) is a node-encoded GPU pass on the GPU backend: no
    /// CPU-partition step, no upload, no pinned register; the CPU backend runs it as a CPU
    /// step.
    #[test]
    fn lowered_cpu_node_is_a_gpu_pass() {
        let steps = [lowered_step(0, 0), kernel(1, 0, Some(0), 1)];
        let p = build(&steps, 2, &[], true);
        assert_eq!(&*p.cpu_steps, &[false, false]);
        let pass = p
            .steps
            .iter()
            .position(|s| matches!(s, PlanStep::GpuPass { node: 0 }))
            .expect("GPU pass");
        let k = p
            .steps
            .iter()
            .position(|s| matches!(s, PlanStep::GpuKernel { kernel: 0 }))
            .expect("kernel");
        assert!(pass < k, "{:?}", p.steps);
        assert!(
            !p.steps
                .iter()
                .any(|s| matches!(s, PlanStep::Upload { .. } | PlanStep::Cpu { .. })),
            "{:?}",
            p.steps
        );
        assert_ne!(p.resources[0].lifetime, Lifetime::Pinned);
        let c = build(&steps, 2, &[], false);
        assert_eq!(&*c.cpu_steps, &[true, true]);
        assert!(
            c.steps
                .iter()
                .any(|s| matches!(s, PlanStep::Cpu { node: 0 }))
        );
    }

    /// M1c-B1 §4.6: a GPU-produced frame read by a CPU node is read back with one frame of
    /// latency: consume at the start of the tick, issue at the end, source pinned, node latent.
    #[test]
    fn gpu_to_cpu_edge_reads_back_with_latency() {
        let steps = [kernel(0, 0, None, 0), cpu_step(1, Some(0), 1)];
        let p = build(&steps, 2, &[], true);
        assert_eq!(&*p.latent, &[1]);
        assert!(matches!(
            p.steps.first(),
            Some(PlanStep::ReadbackFrameConsume { ring: 0, dst: 0 })
        ));
        assert!(matches!(
            p.steps.last(),
            Some(PlanStep::ReadbackIssue { src: 0, ring: 0 })
        ));
        assert_eq!(p.resources[0].lifetime, Lifetime::Pinned);
        // CPU-produced inputs need no readback.
        let steps = [cpu_step(0, None, 0), cpu_step(1, Some(0), 1)];
        let p = build(&steps, 2, &[], true);
        assert!(p.latent.is_empty());
        assert!(
            !p.steps
                .iter()
                .any(|s| matches!(s, PlanStep::ReadbackIssue { .. }))
        );
    }

    /// 01-10 on the GPU: a pinned (tapped) register produced by a kernel is read back like a
    /// GPU → CPU edge (consumed at the start of the tick, issued at the end) without making
    /// any node latent; a CPU-produced tap needs no readback; the CPU backend reads none.
    #[test]
    fn gpu_taps_read_back_with_latency() {
        let steps = [
            cpu_step(0, None, 0),
            kernel(1, 0, Some(0), 1),
            kernel(2, 1, Some(1), 2),
        ];
        let plan = |gpu: bool| {
            RenderPlan::build(
                &PlanInput {
                    steps: &steps,
                    frame_regs: 3,
                    textures: &[],
                    output: Some(2),
                    pinned: &[0, 1],
                    state_keys: &[],
                },
                FusionPlan::default(),
                if gpu {
                    BackendKind::Gpu
                } else {
                    BackendKind::Cpu
                },
            )
        };
        let p = plan(true);
        assert!(p.latent.is_empty());
        assert!(matches!(
            p.steps.first(),
            Some(PlanStep::ReadbackFrameConsume { ring: 0, dst: 1 })
        ));
        assert!(matches!(
            p.steps.last(),
            Some(PlanStep::ReadbackIssue { src: 1, ring: 0 })
        ));
        let rings = p
            .steps
            .iter()
            .filter(|s| matches!(s, PlanStep::ReadbackIssue { .. }))
            .count();
        assert_eq!(
            rings, 1,
            "the CPU-produced tap is not read back: {:?}",
            p.steps
        );
        assert_eq!(p.resources[1].lifetime, Lifetime::Pinned);
        assert!(!plan(false).steps.iter().any(|s| matches!(
            s,
            PlanStep::ReadbackIssue { .. } | PlanStep::ReadbackFrameConsume { .. }
        )));
    }

    /// M1c-B1 §4.2: GPU texel kernels into a mipped texture regenerate the chain; the CPU
    /// backend (which downsamples inside its texel run) and mip-less textures do not.
    #[test]
    fn gpu_texel_kernel_regenerates_mips() {
        let texel = |texture| Step::TexelKernel {
            kernel: 0,
            members: smallvec::smallvec![0],
            prepare: smallvec::smallvec![0],
            inputs: SmallVec::new(),
            texture,
        };
        let tex = [
            TextureDesc {
                w: 5,
                h: 3,
                mips: true,
            },
            TextureDesc {
                w: 4,
                h: 4,
                mips: false,
            },
        ];
        let p = build(&[texel(0)], 1, &tex, true);
        let gm = p
            .steps
            .iter()
            .position(|s| matches!(s, PlanStep::GenerateMips { tex: 1 }))
            .expect("mips");
        assert!(matches!(p.steps[gm - 1], PlanStep::GpuKernel { kernel: 0 }));
        assert_eq!(p.kernel_io[0].domain, Domain::Texels { w: 5, h: 3 });
        let p = build(&[texel(1)], 1, &tex, true);
        assert!(
            !p.steps
                .iter()
                .any(|s| matches!(s, PlanStep::GenerateMips { .. }))
        );
        let p = build(&[texel(0)], 1, &tex, false);
        assert!(
            !p.steps
                .iter()
                .any(|s| matches!(s, PlanStep::GenerateMips { .. }))
        );
    }

    proptest! {
        /// Invariant A1: values sharing `(desc, slot)` have disjoint live intervals.
        #[test]
        fn a1_disjoint_intervals(iv in proptest::collection::vec((0u32..40, 0u32..8, any::<bool>()), 0..60)) {
            let mut r: Vec<PlannedResource> = iv.iter().map(|&(f, len, alpha)| PlannedResource {
                desc: ResourceDesc::FrameBuf { alpha },
                lifetime: Lifetime::Transient { first: f, last: f + len },
                slot: 0,
            }).collect();
            let req = allocate(&mut r);
            for (i, a) in r.iter().enumerate() {
                for b in &r[i + 1..] {
                    if a.desc == b.desc && a.slot == b.slot {
                        let (Lifetime::Transient { first: f1, last: l1 }, Lifetime::Transient { first: f2, last: l2 }) = (a.lifetime, b.lifetime) else { unreachable!() };
                        prop_assert!(l1 < f2 || l2 < f1, "{a:?} overlaps {b:?}");
                    }
                }
                let cap = req.iter().find(|(d, _)| *d == a.desc).map_or(0, |(_, n)| *n);
                prop_assert!(a.slot < cap);
            }
        }
    }
}
