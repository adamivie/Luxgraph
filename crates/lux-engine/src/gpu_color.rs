//! The GPU colour/output path (04 §5.10, Q-04-9 resolved for M3): pass A (current estimate →
//! zone and port fuse sums), the single-workgroup power limiter and pass B (per-IC byte
//! packing with `atomicOr` into the zero-template output arena), recorded after the mixer
//! into the tick's encoder. The arena (and the limiter's gains and sums, from which the CPU
//! computes the power meters, 04 §6.5) come back through a readback ring in place of the
//! master frame, so the CPU neither unpacks the f16 master nor runs the colour pass.
//!
//! The kernels (`lux_color::gpu::COLOR_WGSL`) mirror the CPU reference
//! ([`lux_output::run_color_pass_with`]) operation for operation; `tests/gpu_color_parity.rs`
//! compares the bytes for every layout, depth, curve and limiter configuration.
//!
//! [`GpuColor`] is built on the Compiler thread for one epoch's output plan when it encodes more
//! than `color.gpu_threshold` pixels ([`DEFAULT_GPU_THRESHOLD`]). A plan the kernels cannot
//! encode exactly like the CPU (a layout wider than [`lux_color::gpu::MAX_SLOTS`] slots,
//! overlapping segments, a device without enough storage bindings) keeps the CPU colour pass,
//! with an info diagnostic. Recording allocates nothing in our code: per-tick parameters go
//! through an [`UploadBelt`].

use std::num::NonZeroU64;
use std::sync::Arc;

use lux_color::LimiterState;
use lux_color::gpu::{
    COLOR_WGSL, COLOR_WORKGROUP, ColorParams, PARAMS_WORDS, PROGRAM_WORDS, SegmentGpu, power_words,
    program_words,
};
use lux_color::power::{LIMIT_CLASSES, SrcCells};
use lux_core::rt::SlotState;
use lux_output::OutputPlan;
use lux_output::color_pass::{resolve_brightness, resolve_white, segment_bytes, segment_writes};
use lux_render::gpu::scope::{GpuValidationError, capture};
use lux_render::gpu::{FrameEncoder, GpuContext, GpuFrame, UploadBelt, WarmGroup, Warmup};

/// Default `color.gpu_threshold` (04 §5.10): the GPU colour path runs for plans that encode
/// more than this many pixels. On the GPU backend both paths download through the same
/// readback ring (the arena instead of the f16 master), so the GPU path adds no latency there
/// and saves the master unpack and the CPU colour pass (≈ 27 ns per pixel, p50, on the macOS CI
/// runner: 2.75 ms at 100 k). Below this the CPU pass costs about 0.5 ms or less, and small
/// shows keep the bit-exact CPU encoder.
pub const DEFAULT_GPU_THRESHOLD: u32 = 20_000;

/// Environment variable overriding `color.gpu_threshold` (encoded pixels; `max` or any
/// value ≥ 2³² − 1 keeps the CPU colour pass everywhere, `0` uses the GPU path for every GPU
/// epoch with output).
pub const THRESHOLD_ENV: &str = "LUX_COLOR_GPU_THRESHOLD";

/// `color.gpu_threshold` from [`THRESHOLD_ENV`], else [`DEFAULT_GPU_THRESHOLD`] (an
/// unparsable value is ignored with a warning).
#[must_use]
pub fn threshold_from_env() -> u32 {
    match std::env::var(THRESHOLD_ENV) {
        Ok(v) => parse_threshold(&v).unwrap_or_else(|| {
            tracing::warn!(value = %v, "{THRESHOLD_ENV} is not a pixel count; using the default");
            DEFAULT_GPU_THRESHOLD
        }),
        Err(_) => DEFAULT_GPU_THRESHOLD,
    }
}

/// Parses a `color.gpu_threshold` value (`max` or a non-negative integer, saturating).
#[must_use]
pub fn parse_threshold(v: &str) -> Option<u32> {
    let v = v.trim();
    if v.eq_ignore_ascii_case("max") {
        return Some(u32::MAX);
    }
    v.parse::<u64>()
        .ok()
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

/// Largest 1-D dispatch dimension (WebGPU's guaranteed `maxComputeWorkgroupsPerDimension`).
const MAX_GROUPS_X: u32 = 65_535;

/// Why a plan keeps the CPU colour pass.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GpuColorError {
    /// The plan needs something the kernels do not encode identically to the CPU.
    #[error("{0}")]
    Unsupported(String),
    /// wgpu rejected a pipeline, buffer or bind group.
    #[error(transparent)]
    Gpu(#[from] GpuValidationError),
}

/// Pixels the colour pass encodes for `plan` (Σ segment pixels): what `color.gpu_threshold`
/// is compared with.
#[must_use]
pub fn encoded_pixels(plan: &OutputPlan) -> u64 {
    plan.segments.iter().map(|s| u64::from(s.count)).sum()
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

fn uniform(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: NonZeroU64::new(PARAMS_WORDS as u64 * 4),
        },
        count: None,
    }
}

/// Bindings of `pass_a`: params, master, segments, workgroup index, programs, live, sums.
fn entries_a() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![
        uniform(0),
        storage(1, true),
        storage(2, true),
        storage(3, true),
        storage(4, true),
        storage(5, true),
        storage(6, false),
    ]
}

/// Bindings of `limiter`: params, sums, gain state, zones and fuses, PSUs, index lists,
/// scratch.
fn entries_limiter() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![
        uniform(0),
        storage(6, false),
        storage(7, false),
        storage(8, true),
        storage(9, true),
        storage(10, true),
        storage(11, false),
    ]
}

/// Bindings of `pass_b`: params, master, segments, workgroup index, programs, live, gain
/// state, arena.
fn entries_b() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![
        uniform(0),
        storage(1, true),
        storage(2, true),
        storage(3, true),
        storage(4, true),
        storage(5, true),
        storage(7, false),
        storage(12, false),
    ]
}

/// The colour kernels on one device: fixed source, created and executed once per device
/// ([`GpuContext::pipelines`], `lux_render::gpu::warm`) on the compile side.
#[derive(Debug)]
pub struct ColorPipelines {
    /// `pass_a`, `limiter`, `pass_b`.
    pipes: [wgpu::ComputePipeline; 3],
    layouts: [wgpu::BindGroupLayout; 3],
}

impl ColorPipelines {
    /// The device's set, created and warmed on first use (compile side; blocking then).
    ///
    /// # Errors
    /// [`GpuValidationError`] when a pipeline does not compile on this device.
    pub fn shared(ctx: &GpuContext) -> Result<Arc<Self>, GpuValidationError> {
        ctx.pipelines(Self::new)
    }

    fn new(ctx: &GpuContext) -> Result<Self, GpuValidationError> {
        let device = &ctx.device;
        let specs = [
            ("lux.color.pass_a", "pass_a", entries_a()),
            ("lux.color.limiter", "limiter", entries_limiter()),
            ("lux.color.pass_b", "pass_b", entries_b()),
        ];
        let made = capture(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.color"),
                source: wgpu::ShaderSource::Wgsl(COLOR_WGSL.into()),
            });
            specs.each_ref().map(|(label, main, entries)| {
                let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some(label),
                    entries,
                });
                let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                });
                let p = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pl),
                    module: &module,
                    entry_point: Some(main),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    cache: None,
                });
                (p, layout)
            })
        })?;
        let [(a, la), (l, ll), (b, lb)] = made;
        let set = Self {
            pipes: [a, l, b],
            layouts: [la, ll, lb],
        };
        // Executed once here with scratch bindings (zero parameters: every kernel returns at
        // once); a failed warm-up is counted on the context and leaves the pipelines valid.
        let mut w = Warmup::new(ctx);
        let recorded = set.pipes.iter().zip(&set.layouts).zip(&specs).try_for_each(
            |((p, layout), (_, _, entries))| w.compute(p, &[WarmGroup::scratch(layout, entries)]),
        );
        if recorded.is_ok() {
            let _ = w.run();
        }
        Ok(set)
    }
}

/// The GPU colour pass of one epoch's output plan (see the module docs).
#[derive(Debug)]
pub struct GpuColor {
    plan: Arc<OutputPlan>,
    pipes: Arc<ColorPipelines>,
    params: wgpu::Buffer,
    live: wgpu::Buffer,
    gains: wgpu::Buffer,
    sums: wgpu::Buffer,
    arena: wgpu::Buffer,
    template: wgpu::Buffer,
    bg_a: Option<wgpu::BindGroup>,
    bg_limiter: Option<wgpu::BindGroup>,
    bg_b: Option<wgpu::BindGroup>,
    /// Kept alive with the bind groups.
    _statics: Box<[wgpu::Buffer]>,
    belt: UploadBelt,
    base: ColorParams,
    groups: [u32; 2],
    /// Staging of the per-tick uploads (preallocated).
    params_bytes: Box<[u8]>,
    live_bytes: Box<[u8]>,
    gains_bytes: Box<[u8]>,
    upload_gains: bool,
    /// Cells of the plan's limiter (0 when it does not estimate).
    cells: usize,
    /// Padded arena size (multiple of 4).
    arena_buf: u64,
    written: Box<[bool]>,
}

fn buffer(
    device: &wgpu::Device,
    label: &str,
    bytes: u64,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: bytes.max(16).next_multiple_of(4),
        usage,
        mapped_at_creation: false,
    })
}

fn words_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

impl GpuColor {
    /// Builds the GPU colour pass of `plan` reading the master frame `master` (compile side;
    /// blocking).
    ///
    /// # Errors
    /// [`GpuColorError::Unsupported`] when the kernels cannot encode `plan` exactly like the
    /// CPU, [`GpuColorError::Gpu`] when the device rejects a resource.
    #[allow(clippy::too_many_lines)] // one linear build: records, template, buffers, groups
    pub fn build(
        ctx: &Arc<GpuContext>,
        plan: &Arc<OutputPlan>,
        master: &GpuFrame,
    ) -> Result<Self, GpuColorError> {
        let pipes = ColorPipelines::shared(ctx)?;
        let device = &ctx.device;
        let unsupported = |m: String| Err(GpuColorError::Unsupported(m));

        // Programs.
        let mut progs: Vec<u32> = Vec::with_capacity(plan.color_programs.len() * PROGRAM_WORDS);
        for (i, p) in plan.color_programs.iter().enumerate() {
            match program_words(p) {
                Some(w) => progs.extend(w),
                None => {
                    return unsupported(format!(
                        "colour program {i} has {} wire slots (the GPU kernels encode at most {})",
                        p.layout.emitters.len(),
                        lux_color::gpu::MAX_SLOTS
                    ));
                }
            }
        }

        // Segments in plan order: what the CPU writes, flattened.
        let estimate = plan.power.estimates();
        let limit = plan.power.limits();
        let zones = plan.power.zones.len();
        let arena_bytes = plan.arena_bytes as usize;
        let mut written = vec![false; plan.devices.len()].into_boxed_slice();
        let mut segs: Vec<SegmentGpu> = Vec::new();
        let mut footprints: Vec<(usize, usize)> = Vec::new();
        let mut flat = 0u32;
        let live_default = u32::try_from(plan.brightness.len()).unwrap_or(u32::MAX);
        for seg in plan.segments.iter() {
            let Some(prog) = plan.color_programs.get(usize::from(seg.color)) else {
                continue;
            };
            let bpp = prog.layout.bytes_per_px;
            let Some(range) = segment_bytes(seg, bpp) else {
                continue;
            };
            if range.end > arena_bytes {
                continue;
            }
            if let Some(w) = written.get_mut(usize::from(seg.device)) {
                *w = true;
            }
            if !segment_writes(seg, bpp) {
                continue;
            }
            footprints.push((range.start, range.end));
            let src = plan.power_src.get(usize::from(seg.power));
            let cells = match src {
                Some(s) if estimate => plan.power.src_cells(s.zone, s.class, s.fuse),
                _ => SrcCells::NONE,
            };
            let live = if usize::from(seg.bright) < plan.brightness.len() {
                u32::from(seg.bright)
            } else {
                live_default
            };
            segs.push(SegmentGpu {
                pix_start: seg.pix_start,
                pix_step: seg.pix_step,
                count: seg.count,
                dst: seg.dst,
                stride: u32::from(seg.dst_stride),
                prog: u32::from(seg.color),
                live,
                flat,
                cells,
                ma: src.map_or(0.0, |s| s.ma),
            });
            flat = match flat.checked_add(seg.count) {
                Some(f) => f,
                None => return unsupported("more than 2³² encoded pixels".into()),
            };
        }
        // `atomicOr` packing equals the CPU's overwrite only when no two segments share bytes.
        footprints.sort_unstable();
        if footprints.windows(2).any(|w| w[1].0 < w[0].1) {
            return unsupported("output segments overlap in the arena".into());
        }

        // Workgroup → first segment.
        let n_wg = flat.div_ceil(COLOR_WORKGROUP);
        let mut wg_first = Vec::with_capacity(n_wg as usize);
        for w in 0..n_wg {
            let i = w * COLOR_WORKGROUP;
            let s = segs.partition_point(|s| s.flat <= i).saturating_sub(1);
            wg_first.push(u32::try_from(s).unwrap_or(0));
        }
        let groups_x = n_wg.clamp(1, MAX_GROUPS_X);
        let groups = [n_wg.min(groups_x), n_wg.div_ceil(groups_x)];

        // Template: the CPU's freshly installed arena (zeros + black templates) with every byte
        // pass B writes cleared.
        let arena_buf = (arena_bytes as u64).max(4).next_multiple_of(4);
        let mut template = vec![0u8; arena_buf as usize];
        for dev in plan.devices.iter() {
            let start = dev.payload.start as usize;
            if let Some(dst) = template.get_mut(start..start + dev.black.len()) {
                dst.copy_from_slice(&dev.black);
            }
        }
        for s in &segs {
            let bpp = plan
                .color_programs
                .get(s.prog as usize)
                .map_or(0, |p| usize::from(p.layout.bytes_per_px));
            for k in 0..s.count as usize {
                let at = s.dst as usize + k * s.stride as usize;
                if let Some(px) = template.get_mut(at..at + bpp) {
                    px.fill(0);
                }
            }
        }

        let seg_words: Vec<u32> = segs.iter().flat_map(SegmentGpu::words).collect();
        let (zone_words, psu_words, list_words) = power_words(&plan.power);
        let fuses = plan.power.fuses.len();
        let cells = if estimate { plan.power.cells() } else { 0 };
        let n_live = plan.brightness.len() + 1;
        let count = |n: usize| {
            if estimate {
                u32::try_from(n).unwrap_or(0)
            } else {
                0
            }
        };
        let base = ColorParams {
            n_flat: flat,
            n_pixels: master.len,
            n_segs: u32::try_from(segs.len()).unwrap_or(u32::MAX),
            n_zones: count(zones),
            n_psus: count(plan.power.psus.len()),
            n_fuses: count(fuses),
            groups_x,
            limit,
            cap_ma: plan.power.global_cap_ma,
            dt: 0.0,
            attack_s: plan.power.attack_s,
            release_s: plan.power.release_s,
        };

        use wgpu::BufferUsages as U;
        let built = capture(device, || {
            let st = U::STORAGE | U::COPY_DST;
            let upload = |label: &str, words: &[u32]| {
                let b = buffer(device, label, words.len() as u64 * 4, st);
                if !words.is_empty() {
                    ctx.queue.write_buffer(&b, 0, &words_bytes(words));
                }
                b
            };
            let segs_b = upload("lux.color.segments", &seg_words);
            let wg_b = upload("lux.color.wg_first", &wg_first);
            let progs_b = upload("lux.color.programs", &progs);
            let zones_b = upload("lux.color.zones", &zone_words);
            let psus_b = upload("lux.color.psus", &psu_words);
            let list_b = upload("lux.color.psu_zones", &list_words);
            let params = buffer(
                device,
                "lux.color.params",
                PARAMS_WORDS as u64 * 4,
                U::UNIFORM | U::COPY_DST,
            );
            let live = buffer(device, "lux.color.live", n_live as u64 * 16, st);
            // Gains, then the sums copy (two words per cell) the limiter leaves for readback.
            let gains = buffer(
                device,
                "lux.color.gains",
                cells as u64 * 12,
                st | U::COPY_SRC,
            );
            if cells > 0 {
                ctx.queue
                    .write_buffer(&gains, 0, &words_bytes(&vec![1.0f32.to_bits(); cells]));
            }
            let sums = buffer(device, "lux.color.sums", cells as u64 * 8, st);
            let scratch = buffer(
                device,
                "lux.color.scratch",
                (2 * zones * LIMIT_CLASSES + fuses + plan.power.psus.len() * (LIMIT_CLASSES + 2))
                    as u64
                    * 4,
                U::STORAGE,
            );
            let arena = buffer(device, "lux.color.arena", arena_buf, st | U::COPY_SRC);
            let template_b = buffer(
                device,
                "lux.color.template",
                arena_buf,
                U::COPY_SRC | U::COPY_DST,
            );
            ctx.queue.write_buffer(&template_b, 0, &template);
            let group =
                |label: &str, layout: &wgpu::BindGroupLayout, entries: &[(u32, &wgpu::Buffer)]| {
                    let entries: Vec<wgpu::BindGroupEntry<'_>> = entries
                        .iter()
                        .map(|(binding, b)| wgpu::BindGroupEntry {
                            binding: *binding,
                            resource: b.as_entire_binding(),
                        })
                        .collect();
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some(label),
                        layout,
                        entries: &entries,
                    })
                };
            let common: [(u32, &wgpu::Buffer); 6] = [
                (0, &params),
                (1, &master.rgbw),
                (2, &segs_b),
                (3, &wg_b),
                (4, &progs_b),
                (5, &live),
            ];
            let bg_a = estimate.then(|| {
                let mut e = common.to_vec();
                e.push((6, &sums));
                group("lux.color.pass_a", &pipes.layouts[0], &e)
            });
            let bg_limiter = estimate.then(|| {
                group(
                    "lux.color.limiter",
                    &pipes.layouts[1],
                    &[
                        (0, &params),
                        (6, &sums),
                        (7, &gains),
                        (8, &zones_b),
                        (9, &psus_b),
                        (10, &list_b),
                        (11, &scratch),
                    ],
                )
            });
            let mut e = common.to_vec();
            e.push((7, &gains));
            e.push((12, &arena));
            let bg_b = group("lux.color.pass_b", &pipes.layouts[2], &e);
            (
                params,
                live,
                gains,
                sums,
                arena,
                template_b,
                bg_a,
                bg_limiter,
                bg_b,
                vec![segs_b, wg_b, progs_b, zones_b, psus_b, list_b, scratch],
            )
        })?;
        let (params, live, gains, sums, arena, template_b, bg_a, bg_limiter, bg_b, statics) = built;
        let gains_len = cells * 4;
        let belt_bytes = UploadBelt::footprint(PARAMS_WORDS as u64 * 4)
            + UploadBelt::footprint(n_live as u64 * 16)
            + UploadBelt::footprint(gains_len as u64);
        Ok(Self {
            plan: Arc::clone(plan),
            pipes,
            params,
            live,
            gains,
            sums,
            arena,
            template: template_b,
            bg_a,
            bg_limiter,
            bg_b: Some(bg_b),
            _statics: statics.into_boxed_slice(),
            belt: UploadBelt::new(device, belt_bytes, 3),
            base,
            groups,
            params_bytes: vec![0u8; PARAMS_WORDS * 4].into_boxed_slice(),
            live_bytes: vec![0u8; n_live * 16].into_boxed_slice(),
            gains_bytes: vec![0u8; gains_len].into_boxed_slice(),
            upload_gains: estimate,
            cells,
            arena_buf,
            written,
        })
    }

    /// The plan this pass encodes.
    #[must_use]
    pub fn plan(&self) -> &Arc<OutputPlan> {
        &self.plan
    }

    /// Devices the pass writes (the CPU pass's `written` flags for this plan).
    #[must_use]
    pub fn written(&self) -> &[bool] {
        &self.written
    }

    /// True if the plan estimates power (the limiter runs; the readback carries its state
    /// after the arena).
    #[must_use]
    pub fn estimates(&self) -> bool {
        self.cells > 0
    }

    /// Bytes of one readback: the arena buffer, then the limiter state (gains, then sums,
    /// [`Self::power_bytes`]) when the plan estimates power.
    #[must_use]
    pub fn readback_bytes(&self) -> u64 {
        self.arena.size() + self.power_bytes()
    }

    /// Bytes of the gains (`cells` f32, 0 unless the plan estimates power).
    #[must_use]
    pub fn gains_bytes(&self) -> u64 {
        self.gains_bytes.len() as u64
    }

    /// Bytes of the limiter state in a readback: the gains (`cells` f32), then the sums
    /// (`cells` × two little-endian u32 words, low first). 0 unless the plan estimates.
    #[must_use]
    pub fn power_bytes(&self) -> u64 {
        self.cells as u64 * 12
    }

    /// Bytes of the arena buffer at the start of a readback (`plan.arena_bytes` padded).
    #[must_use]
    pub fn arena_readback_bytes(&self) -> u64 {
        self.arena.size()
    }

    /// Exchanges the written flags with `other` (an epoch swap hands the arena on; this pass
    /// is retired afterwards). No allocation.
    pub fn swap_written(&mut self, other: &mut Box<[bool]>) {
        std::mem::swap(&mut self.written, other);
    }

    /// The arena and limiter state buffers (readback sources; read [`Self::power_bytes`] of
    /// the latter).
    #[must_use]
    pub fn readback_sources(&self) -> (&wgpu::Buffer, &wgpu::Buffer) {
        (&self.arena, &self.gains)
    }

    /// Uploads the CPU limiter's gains with the next recorded frame (the GPU path takes over
    /// from the CPU pass, or starts an epoch, mid-release).
    pub fn request_gain_upload(&mut self) {
        self.upload_gains = self.estimates();
    }

    /// Records the colour pass of this tick into `enc` (after the master frame is final):
    /// per-tick parameters, pass A and the limiter when the plan limits power, the template
    /// copy and pass B. `limiter` must follow this plan ([`LimiterState::adopt`]); its gains
    /// are uploaded when requested. RT-safe: no allocation in our code.
    pub fn record(
        &mut self,
        enc: &mut FrameEncoder<'_>,
        queue: &wgpu::Queue,
        slots: &[SlotState],
        dt: f32,
        limiter: &LimiterState,
    ) {
        let params = ColorParams { dt, ..self.base };
        for (dst, w) in self
            .params_bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(params.words())
        {
            *dst = w.to_le_bytes();
        }
        let mut lv = self.live_bytes.as_chunks_mut::<16>().0.iter_mut();
        for b in self.plan.brightness.iter() {
            let Some(dst) = lv.next() else { break };
            let v = [
                resolve_brightness(b, slots),
                resolve_white(b, slots).unwrap_or(-1.0),
                0.0,
                0.0,
            ];
            write_floats(dst, v);
        }
        if let Some(dst) = lv.next() {
            write_floats(dst, [1.0, -1.0, 0.0, 0.0]);
        }
        self.belt.begin();
        self.belt.stage(queue, &self.params, &self.params_bytes);
        self.belt.stage(queue, &self.live, &self.live_bytes);
        if self.upload_gains {
            let g = limiter.gains();
            if g.len() * 4 == self.gains_bytes.len() {
                for (dst, x) in self.gains_bytes.as_chunks_mut::<4>().0.iter_mut().zip(g) {
                    *dst = x.to_le_bytes();
                }
                self.belt.stage(queue, &self.gains, &self.gains_bytes);
            }
            self.upload_gains = false;
        }
        self.belt.end(enc.encoder());
        let [pa, pl, pb] = &self.pipes.pipes;
        if let (Some(a), Some(l)) = (&self.bg_a, &self.bg_limiter) {
            enc.clear_buffer(&self.sums);
            enc.dispatch_system(pa, a, self.groups);
            enc.dispatch_system(pl, l, [1, 1]);
        }
        enc.copy_buffer(&self.template, &self.arena, self.arena_buf);
        if let Some(b) = &self.bg_b {
            enc.dispatch_system(pb, b, self.groups);
        }
    }
}

fn write_floats(dst: &mut [u8; 16], v: [f32; 4]) {
    for (c, x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(v) {
        *c = x.to_le_bytes();
    }
}

/// Copies the limiter state of a readback (`bytes` after the padded arena: gains, then sums)
/// into `limiter`, which must follow the readback's plan. RT-safe.
pub fn adopt_power(bytes: &[u8], limiter: &mut LimiterState) {
    let n = limiter.cells();
    let (gains, sums) = bytes.split_at(bytes.len().min(n * 4));
    for (dst, src) in limiter.gains_mut().iter_mut().zip(gains.as_chunks::<4>().0) {
        *dst = f32::from_le_bytes(*src);
    }
    for (dst, src) in limiter.sums_mut().iter_mut().zip(sums.as_chunks::<8>().0) {
        let lo = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
        let hi = u32::from_le_bytes([src[4], src[5], src[6], src[7]]);
        *dst = (u64::from(hi) << 32) | u64::from(lo);
    }
}
