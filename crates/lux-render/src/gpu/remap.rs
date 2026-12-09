//! Swap-time gather of GPU per-pixel state through the M1e [`PixelRemap`] (03 §9.4, errata
//! E14): the GPU twin of `lux_stage::gather_rows`, which the CPU runs on Render right after
//! `StateStore::install`.
//!
//! On a topology change the compiler gives every remapped per-pixel state of a GPU kernel a
//! **fresh** zeroed buffer (zero is the fresh CPU `PixelBuf` value) and builds one
//! [`StateGather`] per buffer: the bind group pairs the previous epoch's buffer (`src`, kept
//! alive by the gather) with the fresh one (`dst`) and the uploaded `new_to_old` table. The new
//! epoch's GPU half records its gathers **once, at the start of its first tick**, before any
//! kernel of that tick. Queue order makes the gather read the old buffer after the previous
//! epoch's last frame wrote it, so the rows follow their `(EmitterId, wire node)` identity
//! exactly at the swap, like the CPU state. Recording is a single dispatch into the tick's
//! encoder: no allocation in our code, nothing waits.
//!
//! Semantics match `gather_rows` exactly: a row with [`NO_SOURCE`] keeps its fresh value, and
//! a row whose source lies (partly) outside the old buffer is skipped. The kernel moves 32-bit
//! **words**, never floats, so a gather is bit-exact for every payload (no NaN canonicalisation
//! or denormal flush on any driver): `f32` kernel state and the packed `pack2x16float` words of
//! a frame alike.
//!
//! **Feedback frames (02 §6.7, M1c-C1 §10.3).** A feedback pair's persistent [`GpuFrame`] is
//! per-pixel state too: [`frame_gathers`] prepares the two gathers of one frame (the packed
//! RGBW plane, [`RGBW_WORDS_PER_PIXEL`] words per row, and the α plane, one word per row)
//! through the same table, so a surviving pixel keeps its history at its new index and an
//! added pixel keeps the fresh frame's zero (transparent black, the CPU's fresh value), like
//! the CPU's planar gather of its feedback buffer. Both run through the one gather pipeline
//! of [`SystemKernels`], which the device warms off Render with the other system kernels.

use lux_stage::{NO_SOURCE, PixelRemap};

use super::device::GpuContext;
use super::encoder::FrameEncoder;
use super::executor::SystemKernels;
use super::frame::{ALPHA_BYTES_PER_PIXEL, GpuFrame, RGBW_BYTES_PER_PIXEL};
use super::scope::{self, GpuValidationError};

/// Workgroup size of the gather kernel.
pub const GATHER_WORKGROUP: u32 = 64;

/// 32-bit words per pixel of a [`GpuFrame`]'s packed RGBW plane (`vec2<u32>`).
pub const RGBW_WORDS_PER_PIXEL: u32 = (RGBW_BYTES_PER_PIXEL / 4) as u32;
/// 32-bit words per pixel of a [`GpuFrame`]'s α plane.
pub const ALPHA_WORDS_PER_PIXEL: u32 = (ALPHA_BYTES_PER_PIXEL / 4) as u32;

/// WGSL of the gather kernel.
pub const GATHER_WGSL: &str = r"
struct GatherU { rows: u32, elems: u32, src_len: u32, row_stride: u32 }
@group(0) @binding(0) var<uniform> u: GatherU;
@group(0) @binding(1) var<storage, read> new_to_old: array<u32>;
@group(0) @binding(2) var<storage, read> src: array<u32>;
@group(0) @binding(3) var<storage, read_write> dst: array<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x + gid.y * u.row_stride;
    if (i >= u.rows || i >= arrayLength(&new_to_old) || u.elems == 0u) { return; }
    if (i >= arrayLength(&dst) / u.elems) { return; }
    let o = new_to_old[i];
    // NO_SOURCE keeps the fresh row; a source row outside the old buffer is skipped.
    if (o == NO_SOURCE || o >= u.src_len / u.elems) { return; }
    for (var e = 0u; e < u.elems; e = e + 1u) {
        dst[i * u.elems + e] = src[o * u.elems + e];
    }
}
";

/// Layout entries of the gather pipeline (uniform, `new_to_old`, src, dst).
pub(crate) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 4] {
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    [
        entry(0, wgpu::BufferBindingType::Uniform),
        entry(1, wgpu::BufferBindingType::Storage { read_only: true }),
        entry(2, wgpu::BufferBindingType::Storage { read_only: true }),
        entry(3, wgpu::BufferBindingType::Storage { read_only: false }),
    ]
}

/// Creates the gather pipeline and its layout (part of [`SystemKernels`]; call inside an
/// error scope).
pub(crate) fn create_pipeline(
    device: &wgpu::Device,
) -> (wgpu::ComputePipeline, wgpu::BindGroupLayout) {
    let source = GATHER_WGSL.replace("NO_SOURCE", &format!("{NO_SOURCE}u"));
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("lux.sys.gather"),
        entries: &layout_entries(),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("lux.sys.gather"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("lux.sys.gather"),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("lux.sys.gather"),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    (pipeline, layout)
}

/// The `new_to_old` table of a remap as a read-only storage buffer (compile side; one per
/// remap, shared by every gather of the epoch): the words of `PixelRemap::new_to_old`
/// verbatim, [`NO_SOURCE`] included. Copyable for diagnostics and tests.
///
/// # Errors
/// [`GpuValidationError`] if the device rejects the buffer.
pub fn upload_remap_table(
    ctx: &GpuContext,
    remap: &PixelRemap,
) -> Result<wgpu::Buffer, GpuValidationError> {
    let words: &[u32] = &remap.new_to_old;
    let bytes: &[u8] = bytemuck::cast_slice(words);
    scope::capture(&ctx.device, || {
        let buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.remap.new_to_old"),
            size: (bytes.len() as u64).max(4).next_multiple_of(4),
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        if !bytes.is_empty() {
            ctx.queue.write_buffer(&buf, 0, bytes);
        }
        buf
    })
}

/// One prepared gather `src → dst` (see the module docs).
#[derive(Debug)]
pub struct StateGather {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
    groups: [u32; 2],
    /// Kept alive until the gather has been recorded and the epoch retired.
    _src: wgpu::Buffer,
    _dst: wgpu::Buffer,
    _uniform: wgpu::Buffer,
}

impl StateGather {
    /// Prepares the gather of `rows` rows of `elems` 32-bit words from `src` (the previous
    /// epoch's buffer, `src_len` words) into the fresh `dst` (compile side).
    ///
    /// # Errors
    /// [`GpuValidationError`] if the device rejects a resource.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &GpuContext,
        system: &SystemKernels,
        new_to_old: &wgpu::Buffer,
        src: &wgpu::Buffer,
        dst: &wgpu::Buffer,
        rows: u32,
        elems: u32,
        src_len: u32,
    ) -> Result<Self, GpuValidationError> {
        let max_x = ctx.caps.max_workgroups_per_dimension.max(1);
        let total = rows.div_ceil(GATHER_WORKGROUP);
        let x = total.clamp(1, max_x);
        let y = total.div_ceil(x).max(1);
        let row_stride = x.saturating_mul(GATHER_WORKGROUP);
        let params: [u32; 4] = [rows, elems, src_len, row_stride];
        let device = &ctx.device;
        let (uniform, group) = scope::capture(device, || {
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.remap.gather"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue
                .write_buffer(&uniform, 0, bytemuck::cast_slice(&params));
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.remap.gather"),
                layout: &system.gather_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: new_to_old.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: src.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: dst.as_entire_binding(),
                    },
                ],
            });
            (uniform, group)
        })?;
        Ok(Self {
            pipeline: system.gather.clone(),
            group,
            groups: if rows == 0 { [0, 0] } else { [x, y] },
            _src: src.clone(),
            _dst: dst.clone(),
            _uniform: uniform,
        })
    }

    /// Records the gather into the tick's encoder (Render; one dispatch, no allocation in our
    /// code).
    pub fn record(&self, enc: &mut FrameEncoder<'_>) {
        enc.dispatch_system(&self.pipeline, &self.group, self.groups);
    }
}

/// The two gathers of a feedback frame (see the module docs): `src` is the previous epoch's
/// frame, `dst` the fresh frame of the new epoch (zeroed), `rows` the new pixel count
/// (`new_to_old.len()`). Compile side.
///
/// # Errors
/// [`GpuValidationError`] if the device rejects a resource.
pub fn frame_gathers(
    ctx: &GpuContext,
    system: &SystemKernels,
    new_to_old: &wgpu::Buffer,
    src: &GpuFrame,
    dst: &GpuFrame,
    rows: u32,
) -> Result<[StateGather; 2], GpuValidationError> {
    let rgbw = StateGather::new(
        ctx,
        system,
        new_to_old,
        &src.rgbw,
        &dst.rgbw,
        rows,
        RGBW_WORDS_PER_PIXEL,
        src.len.saturating_mul(RGBW_WORDS_PER_PIXEL),
    )?;
    let alpha = StateGather::new(
        ctx,
        system,
        new_to_old,
        &src.alpha,
        &dst.alpha,
        rows,
        ALPHA_WORDS_PER_PIXEL,
        src.len.saturating_mul(ALPHA_WORDS_PER_PIXEL),
    )?;
    Ok([rgbw, alpha])
}
