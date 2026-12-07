//! Mixer on the GPU (05 §4.5, M1d-interfaces §7): records a [`MixerProgram`] into the tick's
//! [`FrameEncoder`], after the graph instances and before the output download (D7).
//!
//! The control side stays on the CPU: [`MixerRt::update`] resolves the live values, solo
//! masks, clip launches and the fade-to-black ramp each tick, and [`MixerGpu::prepare`] turns
//! them into one uniform upload. [`GpuRecorder::record`] then walks the op list:
//!
//! | `MixOp` | GPU |
//! |---|---|
//! | `Clear` | lazy: the accumulator is cleared on its first write (as on the CPU) |
//! | `EvalTrack { out: Live }` | aliases the playing instance's exported frame (zero-copy) |
//! | `EvalTrack { out: Frame }` | buffer copy into the mixer-owned frame |
//! | `Scope` | mask kernel (all five planes × weight) |
//! | `SendsPre` | composite kernel per pre send (`kernel(accum)`, amount, gain 1) |
//! | `Composite` | composite kernel per post send (`o·amount`, `i`), then the strip's blend |
//! | `MasterOut` | epilogue kernel: grand master × fade → flash → sanitize (no limiter, 09 D7) |
//!
//! Every blend goes through the shared WGSL library [`lux_render::blend_gpu`], whose functions
//! mirror the CPU reference [`lux_render::blend::blend_pixel`] (same formulas, f32 math; the
//! frame planes are f16, so results agree to f16 precision).
//!
//! Not on the GPU in M1d (the CPU executor covers them): insert effect chains (an `Inserts`
//! op passes its input through) and meters (read them from the CPU mixer).
//!
//! Recording allocates nothing in our code: bind groups for every op and every candidate
//! source are created up front ([`MixerGpu::new`]).

use std::num::NonZeroU64;
use std::sync::Arc;

use lux_core::rt::SlotState;
use lux_render::blend_gpu::wgsl_library;
use lux_render::gpu::scope::capture;
use lux_render::gpu::{
    FrameEncoder, GpuFrame, GpuRecorder, GpuValidationError, UploadBelt, rt::driver,
};

use crate::exec::MixerRt;
use crate::program::{FrameSlot, MixOp, MixerProgram, Src};
use crate::routing::SendTap;

/// Uniform stride (WebGPU `minUniformBufferOffsetAlignment` upper bound).
const UNIFORM_STRIDE: u64 = 256;
/// Bytes of one composite uniform (`o`, `g`, `mode`, `n`).
const COMPOSITE_UNIFORM: u64 = 16;
/// Bytes of the epilogue uniform (`flash colour`, `gain`, `flash level`, `n`, pad).
const EPILOGUE_UNIFORM: u64 = 32;
/// Workgroup size of every mixer kernel.
const WORKGROUP: u32 = 256;

const PRELUDE: &str = r"
fn lux_load(rgbw: vec2<u32>, a: f32) -> LuxPx {
    let rg = unpack2x16float(rgbw.x);
    let bw = unpack2x16float(rgbw.y);
    return LuxPx(vec4<f32>(rg.x, rg.y, bw.x, bw.y), a);
}

fn lux_pack(c: vec4<f32>) -> vec2<u32> {
    return vec2<u32>(pack2x16float(c.xy), pack2x16float(c.zw));
}
";

const COMPOSITE_MAIN: &str = r"
struct Composite { o: f32, g: f32, mode: u32, n: u32 }
@group(0) @binding(0) var<storage, read_write> d_rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> d_a: array<f32>;
@group(0) @binding(2) var<storage, read> s_rgbw: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read> s_a: array<f32>;
@group(0) @binding(4) var<uniform> u: Composite;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.n) { return; }
    let d = lux_load(d_rgbw[i], d_a[i]);
    let s = lux_load(s_rgbw[i], s_a[i]);
    let r = lux_blend(u.mode, d, s, u.o, u.g);
    d_rgbw[i] = lux_pack(r.c);
    d_a[i] = r.a;
}
";

const MASK_MAIN: &str = r"
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;
@group(0) @binding(2) var<storage, read> weights: array<f32>;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= arrayLength(&weights) || i >= arrayLength(&alpha)) { return; }
    let k = weights[i];
    let p = lux_load(rgbw[i], alpha[i]);
    rgbw[i] = lux_pack(p.c * k);
    alpha[i] = p.a * k;
}
";

const EPILOGUE_MAIN: &str = r"
struct Epilogue { flash: vec4<f32>, gain: f32, level: f32, n: u32, pad: u32 }
@group(0) @binding(0) var<storage, read_write> rgbw: array<vec2<u32>>;
@group(0) @binding(1) var<storage, read_write> alpha: array<f32>;
@group(0) @binding(2) var<uniform> u: Epilogue;

fn finite_or_zero(x: f32) -> f32 {
    let b = bitcast<u32>(x);
    if ((b & 0x7f800000u) == 0x7f800000u) { return 0.0; }
    return x;
}

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.n) { return; }
    let p = lux_load(rgbw[i], alpha[i]);
    // Grand master × fade to black: colour only.
    var c = p.c * u.gain;
    var a = p.a;
    // Flash layer: Normal-over of the opaque flash colour at `level`.
    if (u.level > 0.0) {
        c = c * (1.0 - u.level) + u.flash * u.level;
        a = a * (1.0 - u.level) + u.level;
    }
    // Sanitize: NaN/Inf → 0, colour in [0, FRAME_MAX], α in [0, 1]. No limiter (09 D7).
    let s = vec4<f32>(
        clamp(finite_or_zero(c.x), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.y), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.z), 0.0, FRAME_MAX),
        clamp(finite_or_zero(c.w), 0.0, FRAME_MAX),
    );
    rgbw[i] = lux_pack(s);
    alpha[i] = clamp(finite_or_zero(a), 0.0, 1.0);
}
";

/// Errors of [`MixerGpu::new`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MixerGpuError {
    /// Pipeline or resource creation failed validation (or the device is lost).
    #[error("mixer GPU resources: {0}")]
    Gpu(#[from] GpuValidationError),
    /// The program is malformed (see [`MixerProgram::validate`]).
    #[error("mixer program: {0}")]
    Program(#[from] crate::program::ProgramError),
}

/// Where a composite draw reads from.
#[derive(Debug)]
enum DrawSrc {
    /// The strip's playing instance (bind groups per candidate instance, in `PlayRt` order).
    Live {
        strip: u16,
        instances: Box<[Option<u32>]>,
    },
    /// A mixer-owned frame.
    Frame(FrameSlot),
}

/// One composite dispatch.
#[derive(Debug)]
struct Draw {
    dst: FrameSlot,
    src: DrawSrc,
    /// Uniform slot.
    uniform: u32,
    /// Bind group per candidate source (`DrawSrc::Frame`: exactly one).
    groups: Box<[Option<wgpu::BindGroup>]>,
}

/// A recorded op.
#[derive(Debug)]
enum GpuOp {
    Clear(FrameSlot),
    /// `EvalTrack { out: Live }`: the strip's source for the following draws.
    Live {
        strip: u16,
    },
    /// `EvalTrack { out: Frame }`: copy the playing instance into `frame`.
    Copy {
        strip: u16,
        frame: FrameSlot,
        instances: Box<[Option<u32>]>,
    },
    Mask {
        strip: u16,
        io: FrameSlot,
        group: wgpu::BindGroup,
    },
    Draw(u32),
    Master {
        acc: FrameSlot,
        group: wgpu::BindGroup,
    },
}

/// Per-draw decision made by [`MixerGpu::prepare`].
#[derive(Copy, Clone, Debug, Default)]
struct DrawState {
    run: bool,
}

/// A graph instance's exported frame planes (cheap `wgpu` handle clones).
#[derive(Clone, Debug)]
pub struct SourcePlanes {
    /// Packed RGBW plane.
    pub rgbw: wgpu::Buffer,
    /// α plane.
    pub alpha: wgpu::Buffer,
}

impl From<&GpuFrame> for SourcePlanes {
    fn from(f: &GpuFrame) -> Self {
        Self {
            rgbw: f.rgbw.clone(),
            alpha: f.alpha.clone(),
        }
    }
}

/// The mixer's GPU recorder (one per compiled show, moved to Render in the `ShowSwap`).
#[derive(Debug)]
pub struct MixerGpu {
    program: Arc<MixerProgram>,
    pixels: u32,
    frames: Box<[GpuFrame]>,
    empty: Box<[bool]>,
    sources: Box<[Option<SourcePlanes>]>,
    composite: wgpu::ComputePipeline,
    mask: wgpu::ComputePipeline,
    epilogue: wgpu::ComputePipeline,
    uniforms: wgpu::Buffer,
    /// Per-tick upload of `staging` into `uniforms` (no `write_buffer` allocation per tick).
    belt: UploadBelt,
    staging: Box<[u8]>,
    ops: Box<[GpuOp]>,
    draws: Box<[Draw]>,
    draw_state: Box<[DrawState]>,
    /// Candidate index of each strip's playing source this tick (`None`: nothing plays or the
    /// strip is inactive).
    live: Box<[Option<usize>]>,
    /// Strips active this tick (solo/mute).
    active: Box<[bool]>,
}

fn storage(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(size),
        },
        count: None,
    }
}

fn pipeline(
    device: &wgpu::Device,
    label: &str,
    main: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
) -> (wgpu::ComputePipeline, wgpu::BindGroupLayout) {
    let source = format!(
        "{}\n{PRELUDE}\n{}",
        wgsl_library(),
        main.replace("FRAME_MAX", &format!("{:.1}", crate::exec::FRAME_MAX))
    );
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let p = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: Some(&pl),
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    (p, layout)
}

fn whole(buffer: &wgpu::Buffer) -> wgpu::BindingResource<'_> {
    buffer.as_entire_binding()
}

impl MixerGpu {
    /// Builds the pipelines, the mixer-owned frames, the uniform buffer and every bind group
    /// (compile side; blocking). `sources[i]` is graph instance `i`'s exported frame (`None`:
    /// not on the GPU; strips playing it are silent here). `pixels` must match the frames.
    ///
    /// # Errors
    /// [`MixerGpuError`].
    pub fn new(
        device: &wgpu::Device,
        program: Arc<MixerProgram>,
        pixels: u32,
        sources: Vec<Option<SourcePlanes>>,
    ) -> Result<Self, MixerGpuError> {
        program.validate()?;
        let built = capture(device, || Self::build(device, &program, pixels, sources))?;
        let (parts, ops, draws) = built;
        let n_draws = draws.len();
        Ok(Self {
            pixels,
            draw_state: vec![DrawState::default(); n_draws].into_boxed_slice(),
            draws: draws.into_boxed_slice(),
            ops: ops.into_boxed_slice(),
            ..parts
        })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one linear walk of the op list building its GPU resources"
    )]
    fn build(
        device: &wgpu::Device,
        program: &Arc<MixerProgram>,
        pixels: u32,
        sources: Vec<Option<SourcePlanes>>,
    ) -> (Self, Vec<GpuOp>, Vec<Draw>) {
        let (composite, composite_layout) = pipeline(
            device,
            "lux.mixer.composite",
            COMPOSITE_MAIN,
            &[
                storage(0, false),
                storage(1, false),
                storage(2, true),
                storage(3, true),
                uniform(4, COMPOSITE_UNIFORM),
            ],
        );
        let (mask, mask_layout) = pipeline(
            device,
            "lux.mixer.mask",
            MASK_MAIN,
            &[storage(0, false), storage(1, false), storage(2, true)],
        );
        let (epilogue, epilogue_layout) = pipeline(
            device,
            "lux.mixer.epilogue",
            EPILOGUE_MAIN,
            &[
                storage(0, false),
                storage(1, false),
                uniform(2, EPILOGUE_UNIFORM),
            ],
        );
        let frames: Box<[GpuFrame]> = (0..program.frames)
            .map(|_| GpuFrame::new(device, pixels))
            .collect();

        // Draw list: one uniform slot per draw plus one for the epilogue (slot 0).
        let mut draws: Vec<Draw> = Vec::new();
        let mut ops: Vec<GpuOp> = Vec::new();
        let mut live_src: Option<(u16, Box<[Option<u32>]>)> = None;
        let instances_of = |strip: u16| -> Box<[Option<u32>]> {
            program
                .strips
                .get(usize::from(strip))
                .and_then(|s| s.play.as_ref())
                .map(|p| p.instances.iter().copied().collect())
                .unwrap_or_default()
        };
        let push_draw = |draws: &mut Vec<Draw>, dst: FrameSlot, src: DrawSrc| -> u32 {
            let k = u32::try_from(draws.len()).unwrap_or(u32::MAX);
            draws.push(Draw {
                dst,
                src,
                uniform: k + 1,
                groups: Box::new([]),
            });
            k
        };
        for op in &program.ops {
            match *op {
                MixOp::Clear { acc } => ops.push(GpuOp::Clear(acc)),
                MixOp::EvalTrack { strip, out } => match out {
                    Src::Live => {
                        live_src = Some((strip, instances_of(strip)));
                        ops.push(GpuOp::Live { strip });
                    }
                    Src::Frame(frame) => {
                        live_src = None;
                        ops.push(GpuOp::Copy {
                            strip,
                            frame,
                            instances: instances_of(strip),
                        });
                    }
                },
                MixOp::Scope { strip, io, scope } => {
                    let weights = program.routing.scopes.get(usize::from(scope));
                    let (Some(f), Some(w)) = (frames.get(io.index()), weights) else {
                        continue;
                    };
                    if pixels == 0 || w.weights.len() != pixels as usize {
                        continue;
                    }
                    let bytes: Vec<u8> = w.weights.iter().flat_map(|x| x.to_le_bytes()).collect();
                    let buf = wgpu::util::DeviceExt::create_buffer_init(
                        device,
                        &wgpu::util::BufferInitDescriptor {
                            label: Some("lux.mixer.scope"),
                            contents: &bytes,
                            usage: wgpu::BufferUsages::STORAGE,
                        },
                    );
                    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("lux.mixer.scope"),
                        layout: &mask_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: whole(&f.rgbw),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: whole(&f.alpha),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: whole(&buf),
                            },
                        ],
                    });
                    ops.push(GpuOp::Mask { strip, io, group });
                }
                // Insert chains are not on the GPU in M1d: pass-through.
                MixOp::Inserts { .. } => {}
                MixOp::SendsPre { strip, src } | MixOp::Composite { strip, src, .. } => {
                    let Some(s) = program.strips.get(usize::from(strip)) else {
                        continue;
                    };
                    let src_of =
                        || match src {
                            Src::Frame(f) => Some(DrawSrc::Frame(f)),
                            Src::Live => live_src.as_ref().filter(|(st, _)| *st == strip).map(
                                |(st, inst)| DrawSrc::Live {
                                    strip: *st,
                                    instances: inst.clone(),
                                },
                            ),
                        };
                    let sends = program
                        .routing
                        .sends
                        .get(s.sends.range())
                        .unwrap_or_default();
                    let pre = matches!(op, MixOp::SendsPre { .. });
                    let tap = if pre { SendTap::Pre } else { SendTap::Post };
                    for send in sends.iter().filter(|x| x.tap == tap) {
                        if let Some(ds) = src_of() {
                            let k = push_draw(&mut draws, send.frame, ds);
                            ops.push(GpuOp::Draw(k));
                        }
                    }
                    if let MixOp::Composite { dst, .. } = *op
                        && let Some(ds) = src_of()
                    {
                        let k = push_draw(&mut draws, dst, ds);
                        ops.push(GpuOp::Draw(k));
                    }
                }
                MixOp::MasterOut { acc, .. } => {
                    let Some(f) = frames.get(acc.index()) else {
                        continue;
                    };
                    ops.push(GpuOp::Master {
                        acc,
                        group: Self::epilogue_group(device, &epilogue_layout, f, None),
                    });
                }
            }
        }
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.mixer.uniforms"),
            size: (draws.len() as u64 + 1) * UNIFORM_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // The epilogue group needs the uniform buffer: rebuild it now that the buffer exists.
        for op in &mut ops {
            if let GpuOp::Master { acc, group } = op
                && let Some(f) = frames.get(acc.index())
            {
                *group = Self::epilogue_group(device, &epilogue_layout, f, Some(&uniforms));
            }
        }
        let plane = |src: &DrawSrc, cand: usize| -> Option<(wgpu::Buffer, wgpu::Buffer)> {
            match src {
                DrawSrc::Frame(f) => frames
                    .get(f.index())
                    .map(|x| (x.rgbw.clone(), x.alpha.clone())),
                DrawSrc::Live { instances, .. } => {
                    let inst = (*instances.get(cand)?)?;
                    let p = sources.get(inst as usize)?.as_ref()?;
                    Some((p.rgbw.clone(), p.alpha.clone()))
                }
            }
        };
        for d in &mut draws {
            let cands = match &d.src {
                DrawSrc::Frame(_) => 1,
                DrawSrc::Live { instances, .. } => instances.len(),
            };
            let Some(dst) = frames.get(d.dst.index()) else {
                continue;
            };
            d.groups = (0..cands)
                .map(|c| {
                    let (rgbw, alpha) = plane(&d.src, c)?;
                    if rgbw == dst.rgbw {
                        return None;
                    }
                    Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("lux.mixer.composite"),
                        layout: &composite_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: whole(&dst.rgbw),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: whole(&dst.alpha),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: whole(&rgbw),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: whole(&alpha),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &uniforms,
                                    offset: u64::from(d.uniform) * UNIFORM_STRIDE,
                                    size: NonZeroU64::new(COMPOSITE_UNIFORM),
                                }),
                            },
                        ],
                    }))
                })
                .collect();
        }
        let n_frames = frames.len();
        let parts = Self {
            program: Arc::clone(program),
            pixels,
            empty: vec![true; n_frames].into_boxed_slice(),
            frames,
            sources: sources.into_boxed_slice(),
            composite,
            mask,
            epilogue,
            staging: vec![0u8; usize::try_from(uniforms.size()).unwrap_or(0)].into_boxed_slice(),
            belt: UploadBelt::new(device, UploadBelt::footprint(uniforms.size()), 1),
            uniforms,
            ops: Box::new([]),
            draws: Box::new([]),
            draw_state: Box::new([]),
            live: vec![None; program.strips.len()].into_boxed_slice(),
            active: vec![false; program.strips.len()].into_boxed_slice(),
        };
        (parts, ops, draws)
    }

    fn epilogue_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        f: &GpuFrame,
        uniforms: Option<&wgpu::Buffer>,
    ) -> wgpu::BindGroup {
        // Before the uniform buffer exists a throwaway one keeps the descriptor valid; it is
        // replaced in `build`.
        let tmp;
        let ub = match uniforms {
            Some(u) => u,
            None => {
                tmp = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lux.mixer.uniforms.tmp"),
                    size: UNIFORM_STRIDE,
                    usage: wgpu::BufferUsages::UNIFORM,
                    mapped_at_creation: false,
                });
                &tmp
            }
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("lux.mixer.epilogue"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: whole(&f.rgbw),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: whole(&f.alpha),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: ub,
                        offset: 0,
                        size: NonZeroU64::new(EPILOGUE_UNIFORM),
                    }),
                },
            ],
        })
    }

    /// The program this recorder was built for.
    #[must_use]
    pub fn program(&self) -> &Arc<MixerProgram> {
        &self.program
    }

    /// The master output frame (valid after the tick's submission).
    #[must_use]
    pub fn output(&self) -> Option<&GpuFrame> {
        self.frames.get(self.program.out.index())
    }

    /// Instance `i`'s exported frame as given to [`new`](Self::new).
    #[must_use]
    pub fn source(&self, i: u32) -> Option<&SourcePlanes> {
        self.sources.get(i as usize)?.as_ref()
    }

    /// Writes this tick's uniforms from the control state of `rt` (after
    /// [`MixerRt::update`] with the same `slots`). `rt` must run the same program. Staged in a
    /// preallocated [`UploadBelt`] slot and copied at the start of `record` (call it in the same
    /// tick); no allocation in our code. RT-safe apart from the wgpu calls (driver scope).
    pub fn prepare(&mut self, queue: &wgpu::Queue, rt: &MixerRt, slots: &[SlotState]) {
        let program = Arc::clone(&self.program);
        let program = &*program;
        let masks = rt.masks();
        let values = rt.values();
        for (strip, (live, active)) in self.live.iter_mut().zip(self.active.iter_mut()).enumerate()
        {
            let Ok(s16) = u16::try_from(strip) else { break };
            *live = None;
            *active = masks.active.get(s16);
            let Some(s) = program.strips.get(strip) else {
                continue;
            };
            if !*active {
                continue;
            }
            if let (Some(play), Some(inst)) = (&s.play, rt.playing_instance(s16)) {
                *live = play.instances.iter().position(|x| *x == Some(inst));
            }
        }
        // Walk the program ops alongside the draws they produced (same order as `build`).
        let mut k = 0usize;
        let write = |staging: &mut [u8], slot: u32, words: [u32; 4]| {
            let at = slot as usize * UNIFORM_STRIDE as usize;
            if let Some(dst) = staging.get_mut(at..at + 16) {
                for (c, w) in dst.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                    *c = w.to_le_bytes();
                }
            }
        };
        let n = self.pixels;
        let mut live_strip: Option<u16> = None;
        for op in &program.ops {
            match *op {
                MixOp::EvalTrack { strip, out } => {
                    live_strip = (out == Src::Live).then_some(strip);
                }
                MixOp::SendsPre { strip, src } | MixOp::Composite { strip, src, .. } => {
                    if src == Src::Live && live_strip != Some(strip) {
                        continue;
                    }
                    let Some(s) = program.strips.get(usize::from(strip)) else {
                        continue;
                    };
                    let v = values.get(usize::from(strip)).copied().unwrap_or_default();
                    let (o, i) = if v.flash {
                        (1.0, 1.0)
                    } else {
                        (v.opacity, v.intensity)
                    };
                    let active = masks.active.get(strip);
                    let sends = program
                        .routing
                        .sends
                        .get(s.sends.range())
                        .unwrap_or_default();
                    let pre = matches!(op, MixOp::SendsPre { .. });
                    let tap = if pre { SendTap::Pre } else { SendTap::Post };
                    for send in sends.iter().filter(|x| x.tap == tap) {
                        let amount = send.amount(slots);
                        let (run, so, sg) = if pre {
                            (active && amount > 0.0, amount, 1.0)
                        } else {
                            (active && o > 0.0 && amount > 0.0, o * amount, i)
                        };
                        if let (Some(st), Some(d)) = (self.draw_state.get_mut(k), self.draws.get(k))
                        {
                            st.run = run;
                            let mode = u32::from(send.kernel().index());
                            write(
                                &mut self.staging,
                                d.uniform,
                                [so.to_bits(), sg.to_bits(), mode, n],
                            );
                        }
                        k += 1;
                    }
                    if let MixOp::Composite { .. } = *op {
                        let run = masks.contributes.get(strip) && o > 0.0;
                        if let (Some(st), Some(d)) = (self.draw_state.get_mut(k), self.draws.get(k))
                        {
                            st.run = run;
                            let mode = u32::from(v.blend.index());
                            write(
                                &mut self.staging,
                                d.uniform,
                                [o.to_bits(), i.to_bits(), mode, n],
                            );
                        }
                        k += 1;
                    }
                }
                MixOp::MasterOut { strip, .. } => {
                    let v = values.get(usize::from(strip)).copied().unwrap_or_default();
                    let m = &program.master;
                    let gain = v.intensity * rt.ftb_gain();
                    let level = if v.flash && m.flash_level > 0.0 {
                        m.flash_level
                    } else {
                        0.0
                    };
                    let c = m.flash_color;
                    write(
                        &mut self.staging,
                        0,
                        [
                            c[0].to_bits(),
                            c[1].to_bits(),
                            c[2].to_bits(),
                            c[3].to_bits(),
                        ],
                    );
                    if let Some(dst) = self.staging.get_mut(16..32) {
                        for (b, w) in dst.as_chunks_mut::<4>().0.iter_mut().zip([
                            gain.to_bits(),
                            level.to_bits(),
                            n,
                            0,
                        ]) {
                            *b = w.to_le_bytes();
                        }
                    }
                }
                _ => {}
            }
        }
        let used = (self.draws.len() + 1) * UNIFORM_STRIDE as usize;
        self.belt.begin();
        if let Some(bytes) = self.staging.get(..used) {
            // Copied into `uniforms` at the start of `record` (same tick).
            self.belt.stage(queue, &self.uniforms, bytes);
        }
    }

    fn dispatch(
        enc: &mut FrameEncoder<'_>,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        pixels: u32,
    ) {
        let x = pixels.div_ceil(WORKGROUP);
        if x == 0 {
            return;
        }
        driver(|| {
            let mut pass = enc
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: None,
                });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(x, 1, 1);
        });
        enc.dispatches += 1;
    }

    /// Clears `slot` before its first write this tick.
    fn touch(&mut self, enc: &mut FrameEncoder<'_>, slot: FrameSlot) -> bool {
        let i = slot.index();
        let (Some(e), Some(f)) = (self.empty.get_mut(i), self.frames.get(i)) else {
            return false;
        };
        if *e {
            enc.clear_buffer(&f.rgbw);
            enc.clear_buffer(&f.alpha);
            *e = false;
        }
        true
    }

    fn is_empty(&self, slot: FrameSlot) -> bool {
        self.empty.get(slot.index()).is_none_or(|e| *e)
    }
}

impl GpuRecorder for MixerGpu {
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        // This tick's uniforms (staged by `prepare`) land before any mixer dispatch.
        self.belt.end(&mut enc.encoder);
        let pixels = self.pixels;
        self.empty.fill(true);
        // Whether the current live source exists (`EvalTrack { out: Live }` succeeded).
        let mut live_ok = false;
        let ops = std::mem::take(&mut self.ops);
        for op in &*ops {
            match op {
                GpuOp::Clear(acc) => {
                    if let Some(e) = self.empty.get_mut(acc.index()) {
                        *e = true;
                    }
                }
                GpuOp::Live { strip } => {
                    live_ok = self
                        .live
                        .get(usize::from(*strip))
                        .copied()
                        .flatten()
                        .is_some();
                }
                GpuOp::Copy {
                    strip,
                    frame,
                    instances,
                } => {
                    live_ok = false;
                    if let Some(e) = self.empty.get_mut(frame.index()) {
                        *e = true;
                    }
                    let inst = self
                        .live
                        .get(usize::from(*strip))
                        .copied()
                        .flatten()
                        .and_then(|c| instances.get(c).copied().flatten());
                    let (Some(src), Some(dst)) = (
                        inst.and_then(|i| self.sources.get(i as usize))
                            .and_then(Option::as_ref),
                        self.frames.get(frame.index()),
                    ) else {
                        continue;
                    };
                    enc.copy_buffer(&src.rgbw, &dst.rgbw, dst.rgbw.size());
                    enc.copy_buffer(&src.alpha, &dst.alpha, dst.alpha.size());
                    if let Some(e) = self.empty.get_mut(frame.index()) {
                        *e = false;
                    }
                }
                GpuOp::Mask { strip, io, group } => {
                    let active = self
                        .active
                        .get(usize::from(*strip))
                        .copied()
                        .unwrap_or(false);
                    if active && !self.is_empty(*io) {
                        Self::dispatch(enc, &self.mask, group, pixels);
                    }
                }
                GpuOp::Draw(k) => {
                    let k = *k as usize;
                    let (Some(d), Some(st)) = (self.draws.get(k), self.draw_state.get(k).copied())
                    else {
                        continue;
                    };
                    if !st.run {
                        continue;
                    }
                    let cand = match &d.src {
                        DrawSrc::Frame(f) => {
                            if self.is_empty(*f) {
                                continue;
                            }
                            0
                        }
                        DrawSrc::Live { strip, .. } => {
                            match self.live.get(usize::from(*strip)).copied().flatten() {
                                Some(c) if live_ok => c,
                                _ => continue,
                            }
                        }
                    };
                    let dst = d.dst;
                    if !self.touch(enc, dst) {
                        continue;
                    }
                    if let Some(Some(group)) = self.draws.get(k).and_then(|d| d.groups.get(cand)) {
                        Self::dispatch(enc, &self.composite, group, pixels);
                    }
                }
                GpuOp::Master { acc, group } => {
                    if self.touch(enc, *acc) {
                        Self::dispatch(enc, &self.epilogue, group, pixels);
                    }
                }
            }
        }
        self.ops = ops;
    }
}
