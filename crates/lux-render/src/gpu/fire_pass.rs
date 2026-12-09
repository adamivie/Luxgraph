//! `gen.fire` on the GPU: the node's GPU lowering (`lux_graph::node::GpuLowering::Fire`,
//! `PlanStep::GpuPass`) as one compute pass of the shared kernel
//! [`lux_graph::nodes::fire::fire_wgsl`], so a fire graph no longer runs the simulation in the
//! CPU partition of its instance and uploads it every tick (`I01-GPU-FALLBACK`).
//!
//! Per frame, with `steps` the step count the node's CPU control part wrote into the derived
//! values this tick (`derived::STEPS`, read in [`GpuPass::stage`]):
//!
//! 1. when the control part asks for it (`derived::CLEAR`, after a reset), the heat buffer is
//!    cleared;
//! 2. for each step `j < steps`: `sim` (one invocation per strand: cool, drift up, spark, from
//!    the heat into the strand's scratch row) then `wind` (one invocation per strand: blend
//!    with the neighbouring strand, store into the heat), the step index `j` bound through
//!    group 2;
//! 3. `colour` (one invocation per pixel): heat → palette ramp into the output frame.
//!
//! Bindings (see the WGSL): group 0 = derived values (the instance's derived buffer; the
//! node's range starts at `cfg.d_off`), `cfg`, strand table, pixel list, strand mask; group 1 =
//! heat (the node's per-pixel state buffer, carried and remapped by the engine like kernel
//! state), scratch, output planes (one bind group per feedback parity); group 2 = the step
//! index (one bind group per step, each over its own aligned slice of one uniform buffer).
//!
//! The heat buffer is owned by the engine's state pool (keyed by the node's `SLOT_PIXELS`
//! state key), never by the pass: an unchanged key keeps the same buffer across recompiles and
//! a topology change gathers it through the pixel remap before the first tick of the new epoch.

use std::sync::{Arc, OnceLock};

use lux_graph::nodes::fire::{FireGpu, MAX_STEPS, derived, fire_wgsl};
use lux_graph::plan::ResSlot;

use super::encoder::{FrameEncoder, workgroups};
use super::executor::{GpuBuildError, GpuPass, GpuPassBuilder, PassBuildCx};
use super::scope;
use super::warm::{WarmGroup, Warmup};

/// Workgroup size of `sim` and `wind` (strands).
const STRAND_WORKGROUP: u32 = 64;
/// Workgroup size of `colour` (pixels).
const PIXEL_WORKGROUP: u32 = 256;
/// Bytes of one strand table entry (the WGSL `Strand`).
const STRAND_BYTES: usize = 32;

fn source() -> &'static str {
    static SRC: OnceLock<String> = OnceLock::new();
    SRC.get_or_init(fire_wgsl)
}

/// The device-wide fire pipelines (`sim`, `wind`, `colour`), created and warmed once per
/// device ([`super::GpuContext::pipelines`], [`super::warm`]).
#[derive(Debug)]
struct FirePipelines {
    sim: wgpu::ComputePipeline,
    wind: wgpu::ComputePipeline,
    colour: wgpu::ComputePipeline,
    /// Groups 0 (derived, cfg, tables), 1 (heat, scratch, output), 2 (step index).
    layouts: [wgpu::BindGroupLayout; 3],
}

impl FirePipelines {
    fn entries() -> [Vec<wgpu::BindGroupLayoutEntry>; 3] {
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
        let uniform = wgpu::BufferBindingType::Uniform;
        [
            vec![
                buffer(0, read),
                buffer(1, uniform),
                buffer(2, read),
                buffer(3, read),
                buffer(4, read),
            ],
            vec![
                buffer(0, write),
                buffer(1, write),
                buffer(2, write),
                buffer(3, write),
            ],
            vec![buffer(0, uniform)],
        ]
    }

    /// Creates and warms the pipelines (Compiler / Worker; blocking).
    fn new(ctx: &super::GpuContext) -> Result<Self, scope::GpuValidationError> {
        let device = &ctx.device;
        let entries = Self::entries();
        let made = scope::capture(device, || {
            let layouts = [0, 1, 2].map(|g| {
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("lux.fire"),
                    entries: &entries[g],
                })
            });
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lux.fire"),
                bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.fire"),
                source: wgpu::ShaderSource::Wgsl(source().into()),
            });
            let pipeline = |entry: &str| {
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("lux.fire"),
                    layout: Some(&layout),
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    cache: None,
                })
            };
            Self {
                sim: pipeline("sim"),
                wind: pipeline("wind"),
                colour: pipeline("colour"),
                layouts,
            }
        })?;
        // A failed warm-up is counted on the context and leaves the pipelines valid.
        let mut w = Warmup::new(ctx);
        let groups = [0, 1, 2].map(|g| WarmGroup::scratch(&made.layouts[g], &entries[g]));
        let ok = [&made.sim, &made.wind, &made.colour]
            .into_iter()
            .all(|p| w.compute(p, &groups).is_ok());
        if ok {
            let _ = w.run();
        }
        Ok(made)
    }
}

/// What one `gen.fire` node renders (resolved against the instance's executor at build).
#[derive(Debug)]
pub struct FirePassDesc {
    /// The node's lowering (strand layout, palette stops).
    pub fire: FireGpu,
    /// The node's heat: its per-pixel state buffer (`pixels × 4` bytes at least), owned by
    /// the engine's state pool.
    pub heat: wgpu::Buffer,
    /// Output frame.
    pub out: ResSlot,
    /// Start of the node's derived range in the instance's derived values.
    pub derived_offset: u32,
}

impl FirePassDesc {
    /// A builder for this pass.
    #[must_use]
    pub fn builder(self) -> Box<dyn GpuPassBuilder> {
        Box::new(self)
    }
}

/// The built fire pass.
#[derive(Debug)]
pub struct FirePass {
    pipelines: Arc<FirePipelines>,
    g0: wgpu::BindGroup,
    io: [wgpu::BindGroup; 2],
    steps_bg: Box<[wgpu::BindGroup]>,
    heat: wgpu::Buffer,
    strand_groups: u32,
    pixel_groups: u32,
    derived_offset: usize,
    /// This tick's steps and clear request ([`GpuPass::stage`]).
    steps: u32,
    clear: bool,
    _buffers: [wgpu::Buffer; 6],
}

/// A storage buffer holding `bytes` (at least 16 bytes; compile side).
fn storage(
    ctx: &super::GpuContext,
    label: &str,
    bytes: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (bytes.len() as u64).max(16).next_multiple_of(16),
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if !bytes.is_empty() {
        ctx.queue.write_buffer(&buf, 0, bytes);
    }
    buf
}

impl GpuPassBuilder for FirePassDesc {
    fn build(self: Box<Self>, cx: &PassBuildCx<'_>) -> Result<Box<dyn GpuPass>, GpuBuildError> {
        let d = *self;
        let device = &cx.ctx.device;
        let layout = &*d.fire.layout;
        let pipelines = cx
            .ctx
            .pipelines(FirePipelines::new)
            .map_err(GpuBuildError::Gpu)?;
        let n_strands = u32::try_from(layout.strands.len()).unwrap_or(u32::MAX);
        let pixels = cx.pixels;
        let need = u64::from(pixels) * 4;
        if d.heat.size() < need {
            return Err(GpuBuildError::Resource {
                slot: d.out,
                reason: format!(
                    "fire heat buffer of {} bytes for {pixels} pixels",
                    d.heat.size()
                ),
            });
        }
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(16);
        let built = scope::capture(device, || {
            let storage_ro = wgpu::BufferUsages::STORAGE;
            let cfg_words: [u32; 4] = [n_strands, pixels, d.derived_offset, d.fire.stops];
            let cfg = storage(
                cx.ctx,
                "lux.fire.cfg",
                &words_bytes(&cfg_words),
                wgpu::BufferUsages::UNIFORM,
            );
            let mut table: Vec<u8> = Vec::with_capacity(layout.strands.len() * STRAND_BYTES);
            for s in &*layout.strands {
                for w in [
                    s.off,
                    s.len,
                    s.prev,
                    s.next,
                    s.cool_k.to_bits(),
                    s.salt,
                    0,
                    0,
                ] {
                    table.extend_from_slice(&w.to_le_bytes());
                }
            }
            let strands = storage(cx.ctx, "lux.fire.strands", &table, storage_ro);
            let list = storage(
                cx.ctx,
                "lux.fire.list",
                &words_bytes(&layout.list),
                storage_ro,
            );
            let mask = storage(
                cx.ctx,
                "lux.fire.mask",
                &words_bytes(&layout.mask),
                storage_ro,
            );
            let scratch = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.fire.scratch"),
                size: (layout.list.len() as u64 * 4).max(16).next_multiple_of(16),
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let mut step_bytes = vec![0u8; (align * u64::from(MAX_STEPS)) as usize];
            for j in 0..MAX_STEPS {
                let at = (align * u64::from(j)) as usize;
                step_bytes[at..at + 4].copy_from_slice(&j.to_le_bytes());
            }
            let step = storage(
                cx.ctx,
                "lux.fire.step",
                &step_bytes,
                wgpu::BufferUsages::UNIFORM,
            );
            (cfg, strands, list, mask, scratch, step)
        })?;
        let (cfg, strands, list, mask, scratch, step) = built;
        let g0 = scope::capture(device, || {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.fire.tables"),
                layout: &pipelines.layouts[0],
                entries: &[
                    entry(0, cx.derived),
                    entry(1, &cfg),
                    entry(2, &strands),
                    entry(3, &list),
                    entry(4, &mask),
                ],
            })
        })?;
        let mut io = Vec::with_capacity(2);
        for parity in 0..2 {
            let (rgbw, alpha) = cx.frame(d.out, parity)?;
            io.push(scope::capture(device, || {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.fire.io"),
                    layout: &pipelines.layouts[1],
                    entries: &[
                        entry(0, &d.heat),
                        entry(1, &scratch),
                        entry(2, &rgbw),
                        entry(3, &alpha),
                    ],
                })
            })?);
        }
        let mut steps_bg = Vec::with_capacity(MAX_STEPS as usize);
        for j in 0..MAX_STEPS {
            steps_bg.push(scope::capture(device, || {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("lux.fire.step"),
                    layout: &pipelines.layouts[2],
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &step,
                            offset: align * u64::from(j),
                            size: wgpu::BufferSize::new(16),
                        }),
                    }],
                })
            })?);
        }
        let [even, odd]: [wgpu::BindGroup; 2] = io.try_into().map_err(|_| {
            GpuBuildError::Gpu(scope::GpuValidationError::Layout(
                "fire pass: bind groups".to_owned(),
            ))
        })?;
        Ok(Box::new(FirePass {
            pipelines,
            g0,
            io: [even, odd],
            steps_bg: steps_bg.into_boxed_slice(),
            heat: d.heat,
            strand_groups: workgroups(n_strands, STRAND_WORKGROUP),
            pixel_groups: workgroups(pixels, PIXEL_WORKGROUP),
            derived_offset: d.derived_offset as usize,
            steps: 0,
            clear: false,
            _buffers: [cfg, strands, list, mask, scratch, step],
        }))
    }
}

/// A bind group entry over the whole of `buf`.
fn entry(binding: u32, buf: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: buf.as_entire_binding(),
    }
}

/// Little-endian bytes of `words`.
fn words_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl GpuPass for FirePass {
    fn stage(&mut self, values: &[f32]) {
        let at = |k: usize| values.get(self.derived_offset + k).copied().unwrap_or(0.0);
        let steps = at(derived::STEPS);
        // `as` saturates (NaN → 0).
        self.steps = (steps.max(0.0) as u32).min(MAX_STEPS);
        self.clear = at(derived::CLEAR) != 0.0;
    }

    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        self.record_with(enc, 0);
    }

    fn record_with(&mut self, enc: &mut FrameEncoder<'_>, parity: usize) {
        if self.clear {
            enc.clear_buffer(&self.heat);
            self.clear = false;
        }
        if self.pixel_groups == 0 {
            return;
        }
        let steps = if self.strand_groups == 0 {
            0
        } else {
            self.steps
        };
        let owner = enc.owner;
        let FrameEncoder {
            encoder,
            timer,
            instance,
            dispatches,
            ..
        } = enc;
        let timestamp_writes = timer
            .as_deref_mut()
            .and_then(|t| t.next_pass(*instance, owner));
        let p = &*self.pipelines;
        let (g0, io) = (&self.g0, &self.io[parity & 1]);
        let (sg, pg) = (self.strand_groups, self.pixel_groups);
        let steps_bg = &self.steps_bg;
        super::rt::driver(|| {
            // One compute pass: WebGPU orders the storage writes of each dispatch before the
            // next dispatch of the pass.
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes,
            });
            pass.set_bind_group(0, g0, &[]);
            pass.set_bind_group(1, io, &[]);
            for bg in steps_bg.iter().take(steps as usize) {
                pass.set_bind_group(2, bg, &[]);
                pass.set_pipeline(&p.sim);
                pass.dispatch_workgroups(sg, 1, 1);
                pass.set_pipeline(&p.wind);
                pass.dispatch_workgroups(sg, 1, 1);
            }
            if let Some(bg) = steps_bg.first() {
                pass.set_bind_group(2, bg, &[]);
            }
            pass.set_pipeline(&p.colour);
            pass.dispatch_workgroups(pg, 1, 1);
        });
        *dispatches += 2 * steps + 1;
    }
}
