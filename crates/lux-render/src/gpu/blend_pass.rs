//! `comp.blend` on the GPU (M1c-B1 §4.6): the graph's built-in blend step
//! (`Step::Builtin { op: Blend }` → `PlanStep::GpuPass`) as one compute dispatch over the
//! shared WGSL blend library ([`crate::blend_gpu`]), so a graph with a blend no longer runs on
//! the CPU.
//!
//! Semantics are the CPU runtime's (`crate::runtime`, `Step::Builtin`):
//! `out = a` (transparent black when `a` is unconnected), then, when `b` is connected,
//! `out = blend(mode, out, b, opacity, gain = 1)` with `opacity` NaN → 0 and clamped to
//! `[0, 1]`, and `mode` the param read like `BlendMode::from_index(m as u16)
//! .unwrap_or_default()`: truncation, negative and NaN saturate to index 0 (`Normal`), indices
//! past the last mode (`BlendMode::ALL.len()` and up, `+∞` included) fall back to
//! `BlendMode::default()`. `mode` and `opacity` are read every frame from the
//! instance's composed param block (modulation and wiring apply), at offsets fixed at build.
//!
//! **Owner:** texture agent.

use std::sync::{Arc, OnceLock};

use lux_graph::plan::ResSlot;

use crate::blend::BlendMode;

use super::encoder::{FrameEncoder, workgroups};
use super::executor::{GpuBuildError, GpuPass, GpuPassBuilder, PassBuildCx};
use super::device::GpuContext;
use super::scope;
use super::warm::{WarmGroup, Warmup};

/// Offset value meaning "this param does not exist" (the CPU default applies).
pub const NO_PARAM: u32 = u32::MAX;

/// Workgroup size of the blend kernel.
const WORKGROUP: u32 = 256;

fn source() -> &'static str {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(|| {
        format!(
            "{}\n{}",
            crate::blend_gpu::wgsl_library(),
            r"
struct BlendCfg {
    mode_off: u32,
    opacity_off: u32,
    has_a: u32,
    has_b: u32,
    n: u32,
    modes: u32,
    fallback: u32,
    pad2: u32,
}
@group(0) @binding(0) var<storage, read> params: array<f32>;
@group(0) @binding(1) var<uniform> cfg: BlendCfg;
@group(1) @binding(0) var<storage, read> a_rgbw: array<vec2<u32>>;
@group(1) @binding(1) var<storage, read> a_a: array<f32>;
@group(1) @binding(2) var<storage, read> b_rgbw: array<vec2<u32>>;
@group(1) @binding(3) var<storage, read> b_a: array<f32>;
@group(1) @binding(4) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(1) @binding(5) var<storage, read_write> out_a: array<f32>;

fn unpack(v: vec2<u32>) -> vec4<f32> {
    return vec4<f32>(unpack2x16float(v.x), unpack2x16float(v.y));
}

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= cfg.n) { return; }
    var d = LuxPx(vec4<f32>(0.0), 0.0);
    if (cfg.has_a != 0u) {
        d = LuxPx(unpack(a_rgbw[i]), a_a[i]);
    }
    if (cfg.has_b != 0u) {
        var mode = 0u;
        if (cfg.mode_off != 0xffffffffu) {
            let m = params[cfg.mode_off];
            if (m >= f32(cfg.modes)) {
                mode = cfg.fallback;
            } else if (m >= 0.0) {
                mode = u32(m);
            }
        }
        var o = 1.0;
        if (cfg.opacity_off != 0xffffffffu) {
            let x = params[cfg.opacity_off];
            if (abs(x) <= 3.4028235e38) { o = clamp(x, 0.0, 1.0); } else { o = 0.0; }
        }
        let s = LuxPx(unpack(b_rgbw[i]), b_a[i]);
        d = lux_blend(mode, d, s, o, 1.0);
    }
    out_rgbw[i] = vec2<u32>(pack2x16float(d.c.xy), pack2x16float(d.c.zw));
    out_a[i] = d.a;
}
"
        )
    })
}

/// What one `comp.blend` step blends.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlendPassDesc {
    /// Destination input `a` (`None`: transparent black).
    pub a: Option<ResSlot>,
    /// Source input `b` (`None`: `out = a`).
    pub b: Option<ResSlot>,
    /// Output frame.
    pub out: ResSlot,
    /// Param-block offset of `mode` ([`NO_PARAM`]: `Normal`).
    pub mode_offset: u32,
    /// Param-block offset of `opacity` ([`NO_PARAM`]: 1).
    pub opacity_offset: u32,
}

/// The device-wide blend pipeline: the kernel source is the same for every `comp.blend`, so it
/// is created and warmed once per device ([`GpuContext::pipelines`], [`super::warm`]) instead
/// of once per pass and build.
#[derive(Debug)]
struct BlendPipeline {
    pipeline: wgpu::ComputePipeline,
    /// Group 0 (params, cfg) and group 1 (a, b, out planes).
    layouts: [wgpu::BindGroupLayout; 2],
}

impl BlendPipeline {
    /// Layout entries of groups 0 and 1 (see [`source`]).
    fn entries() -> [Vec<wgpu::BindGroupLayoutEntry>; 2] {
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let read = wgpu::BufferBindingType::Storage { read_only: true };
        let write = wgpu::BufferBindingType::Storage { read_only: false };
        [
            vec![
                buffer(0, read),
                buffer(1, wgpu::BufferBindingType::Uniform),
            ],
            vec![
                buffer(0, read),
                buffer(1, read),
                buffer(2, read),
                buffer(3, read),
                buffer(4, write),
                buffer(5, write),
            ],
        ]
    }

    /// Creates and warms the pipeline (Compiler / Worker; blocking).
    fn new(ctx: &GpuContext) -> Result<Self, scope::GpuValidationError> {
        let device = &ctx.device;
        let entries = Self::entries();
        let made = scope::capture(device, || {
            let layouts = [0, 1].map(|g| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("lux.blend.graph"),
                    entries: &entries[g],
                })
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lux.blend.graph"),
                bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1])],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.blend.graph"),
                source: wgpu::ShaderSource::Wgsl(source().into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("lux.blend.graph"),
                layout: Some(&layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            Self { pipeline, layouts }
        })?;
        // A failed warm-up is counted on the context and leaves the pipeline valid.
        let mut w = Warmup::new(ctx);
        let groups = [0, 1].map(|g| WarmGroup::scratch(&made.layouts[g], &entries[g]));
        if w.compute(&made.pipeline, &groups).is_ok() {
            let _ = w.run();
        }
        Ok(made)
    }
}

/// The built blend dispatch (bind groups for both feedback parities).
#[derive(Debug)]
pub struct BlendPass {
    pipeline: Arc<BlendPipeline>,
    g0: wgpu::BindGroup,
    io: [wgpu::BindGroup; 2],
    groups: u32,
    _cfg: wgpu::Buffer,
    _dummy: wgpu::Buffer,
}

impl BlendPass {
    /// A builder for `desc` (resolved against the instance's executor at build).
    #[must_use]
    #[allow(
        clippy::new_ret_no_self,
        reason = "seam API: a pass is built later against the executor (`GpuPassBuilder`)"
    )]
    pub fn new(desc: BlendPassDesc) -> Box<dyn GpuPassBuilder> {
        Box::new(desc)
    }
}

impl GpuPassBuilder for BlendPassDesc {
    fn build(self: Box<Self>, cx: &PassBuildCx<'_>) -> Result<Box<dyn GpuPass>, GpuBuildError> {
        let d = *self;
        let device = &cx.ctx.device;
        let n = cx.pixels;
        let pipeline = cx
            .ctx
            .pipelines(BlendPipeline::new)
            .map_err(GpuBuildError::Gpu)?;
        let built = scope::capture(device, || {
            let cfg_words: [u32; 8] = [
                d.mode_offset,
                d.opacity_offset,
                u32::from(d.a.is_some()),
                u32::from(d.b.is_some()),
                n,
                BlendMode::ALL.len() as u32,
                BlendMode::ALL
                    .iter()
                    .position(|m| *m == BlendMode::default())
                    .unwrap_or(0) as u32,
                0,
            ];
            let cfg = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.blend.cfg"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            cx.ctx
                .queue
                .write_buffer(&cfg, 0, bytemuck::cast_slice(&cfg_words));
            let dummy = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.blend.dummy"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            (cfg, dummy)
        })?;
        let (cfg, dummy) = built;
        let frames = |slot: Option<ResSlot>, parity: usize| -> Result<_, GpuBuildError> {
            Ok(match slot {
                Some(s) => {
                    let f = cx.frame(s, parity)?;
                    (Some(f.0), Some(f.1))
                }
                None => (None, None),
            })
        };
        let mut io = Vec::with_capacity(2);
        let mut g0 = None;
        for parity in 0..2 {
            let (ar, aa) = frames(d.a, parity)?;
            let (br, ba) = frames(d.b, parity)?;
            let (or, oa) = cx.frame(d.out, parity)?;
            let pick = |b: &Option<wgpu::Buffer>| b.clone().unwrap_or_else(|| dummy.clone());
            let bufs = [pick(&ar), pick(&aa), pick(&br), pick(&ba), or, oa];
            let (g0p, g1) = scope::capture(device, || {
                let g0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.blend.uniforms"),
                    layout: &pipeline.layouts[0],
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: cx.params.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: cfg.as_entire_binding(),
                        },
                    ],
                });
                let entries: Vec<wgpu::BindGroupEntry<'_>> = bufs
                    .iter()
                    .enumerate()
                    .map(|(k, b)| wgpu::BindGroupEntry {
                        binding: k as u32,
                        resource: b.as_entire_binding(),
                    })
                    .collect();
                let g1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.blend.io"),
                    layout: &pipeline.layouts[1],
                    entries: &entries,
                });
                (g0, g1)
            })?;
            g0.get_or_insert(g0p);
            io.push(g1);
        }
        let [even, odd]: [wgpu::BindGroup; 2] = io.try_into().map_err(|_| {
            GpuBuildError::Gpu(scope::GpuValidationError::Layout(
                "blend pass: bind groups".to_owned(),
            ))
        })?;
        let g0 = g0.ok_or_else(|| {
            GpuBuildError::Gpu(scope::GpuValidationError::Layout(
                "blend pass: uniforms".to_owned(),
            ))
        })?;
        Ok(Box::new(BlendPass {
            pipeline,
            g0,
            io: [even, odd],
            groups: workgroups(n, WORKGROUP),
            _cfg: cfg,
            _dummy: dummy,
        }))
    }
}

impl GpuPass for BlendPass {
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        self.record_with(enc, 0);
    }

    fn record_with(&mut self, enc: &mut FrameEncoder<'_>, parity: usize) {
        if self.groups == 0 {
            return;
        }
        let io = &self.io[parity & 1];
        let (pipeline, g0, groups) = (&self.pipeline, &self.g0, self.groups);
        let owner = enc.owner;
        let FrameEncoder {
            encoder,
            timer,
            instance,
            ..
        } = enc;
        let timestamp_writes = timer
            .as_deref_mut()
            .and_then(|t| t.next_pass(*instance, owner));
        super::rt::driver(|| {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes,
            });
            pass.set_pipeline(&pipeline.pipeline);
            pass.set_bind_group(0, g0, &[]);
            pass.set_bind_group(1, io, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        });
        enc.dispatches += 1;
    }
}
