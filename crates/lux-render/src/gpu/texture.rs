//! GPU texture path (M1c-B1 §4.1–4.2): the bind-group-1 column set of Texels-domain kernels
//! ([`TexelSet`]) and mip generation ([`MipChain`]).
//!
//! # TexelSet
//!
//! A Texels-domain kernel (`conv.field_to_tex` and the field kernels fused into it) evaluates
//! one invocation per texel. Its pixel attributes come from the program's texel table
//! (`GraphProgram::texel_tables`: texel centres through the inverse default planar
//! projection) — the very table the CPU texel path runs the VM over. [`TexelSet::new`] packs
//! that table with the M1e StageGpu packer (`lux_stage::gpu::pack_buffer`, header included),
//! so `PosNorm*` is computed from identical constants on both backends. Built at GPU build
//! time; Render never touches it.
//!
//! # MipChain
//!
//! `PlanStep::GenerateMips` refreshes levels `1..` of a texture after its level 0 was written:
//! one fullscreen render pass per level `k ≥ 1` reads level `k − 1` with `textureLoad` at
//! `2x + {0, 1}, 2y + {0, 1}` (clamped to the previous level's edge) and writes the box mean
//! `0.25 · (a + b + c + d)` — `crate::texture::CpuImage::update_mips` (`downsample_into`)
//! term for term, including edge clamping for odd sizes and `size_k = max(1, size_{k−1} >> 1)`.
//! Level views and bind groups are created at build time; recording only encodes passes.
//!
//! **Owner:** texture agent.

use lux_stage::PixelTable;
use lux_stage::gpu::{StageBufferKind, StageGpuHeader, pack_buffer};

use super::encoder::FrameEncoder;
use super::executor::PixelColumns;
use super::raster::{self, FullscreenPipeline};
use super::scope::{self, GpuValidationError};

/// Fragment stage of one mip level (see the module docs).
pub const MIP_WGSL: &str = r"
@group(0) @binding(0) var lux_src: texture_2d<f32>;

@fragment
fn lux_mip(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let m = vec2<i32>(textureDimensions(lux_src)) - vec2<i32>(1);
    let p = vec2<i32>(floor(pos.xy)) * 2;
    let x0 = min(p.x, m.x);
    let x1 = min(p.x + 1, m.x);
    let y0 = min(p.y, m.y);
    let y1 = min(p.y + 1, m.y);
    let a = textureLoad(lux_src, vec2<i32>(x0, y0), 0);
    let b = textureLoad(lux_src, vec2<i32>(x1, y0), 0);
    let c = textureLoad(lux_src, vec2<i32>(x0, y1), 0);
    let d = textureLoad(lux_src, vec2<i32>(x1, y1), 0);
    return 0.25 * (a + b + c + d);
}
";

/// The device-wide mip pipeline (one per [`super::executor::SystemKernels`]).
///
/// # Errors
/// [`GpuValidationError`].
pub fn mip_pipeline(device: &wgpu::Device) -> Result<FullscreenPipeline, GpuValidationError> {
    FullscreenPipeline::new(
        device,
        "lux.sys.mip",
        MIP_WGSL,
        "lux_mip",
        &[&[raster::texture_entry(0)]],
    )
}

/// Level views and bind groups of one texture's mip chain.
#[derive(Debug)]
pub struct MipChain {
    pipeline: wgpu::RenderPipeline,
    /// Per level `k ≥ 1`: (bind group reading level `k − 1`, attachment view of level `k`).
    levels: Box<[(wgpu::BindGroup, wgpu::TextureView)]>,
}

impl MipChain {
    /// Builds the chain of `texture` with the device's mip `pipeline` (build side). A texture
    /// with a single level gets an empty chain (recording does nothing).
    ///
    /// # Errors
    /// [`GpuValidationError`].
    pub fn new(
        device: &wgpu::Device,
        pipeline: &FullscreenPipeline,
        texture: &wgpu::Texture,
    ) -> Result<Self, GpuValidationError> {
        let layout = pipeline.layouts.first().ok_or_else(|| {
            GpuValidationError::Layout("mip pipeline without a bind group layout".to_owned())
        })?;
        let levels = scope::capture(device, || {
            (1..texture.mip_level_count())
                .map(|k| {
                    let src = raster::level_view(texture, k - 1);
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("lux.mip"),
                        layout,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&src),
                        }],
                    });
                    (bg, raster::level_view(texture, k))
                })
                .collect::<Box<[_]>>()
        })?;
        Ok(Self {
            pipeline: pipeline.pipeline.clone(),
            levels,
        })
    }

    /// Records one draw per level `k ≥ 1` of `texture` into `w` reading level `k − 1` itself
    /// (the texture is only sampled; the target is scratch, see [`super::warm`]), so the
    /// driver's per-texture first-use work happens on the build side. Build side.
    ///
    /// # Errors
    /// [`GpuValidationError::Layout`] when the pipeline cannot be warmed.
    pub fn record_warm(
        pipeline: &FullscreenPipeline,
        texture: &wgpu::Texture,
        w: &mut super::Warmup<'_>,
    ) -> Result<(), GpuValidationError> {
        for k in 1..texture.mip_level_count() {
            let src = raster::level_view(texture, k - 1);
            let entry = [wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&src),
            }];
            pipeline.warm_with(w, &[&entry])?;
        }
        Ok(())
    }

    /// Mip levels this chain writes (`levels − 1`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.levels.len()
    }

    /// True for a single-level texture.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.levels.is_empty()
    }

    /// Records levels `1..` in order (each pass reads the level the previous one wrote).
    pub fn record(&self, enc: &mut FrameEncoder<'_>) {
        for (bg, target) in &self.levels {
            raster::draw_fullscreen(enc, &self.pipeline, &[bg], target);
        }
    }
}

/// Bind group 1 of a Texels-domain kernel: the StageGpu buffers of a texel table (see the
/// module docs).
#[derive(Clone, Debug)]
pub struct TexelSet {
    /// The buffers as kernel columns (binding `b` = column `b`).
    pub columns: PixelColumns,
    /// Texels (`w · h`).
    pub len: u32,
}

impl TexelSet {
    /// Packs and uploads `table` (build side; blocking writes through the queue).
    ///
    /// # Errors
    /// [`GpuValidationError`] when wgpu rejects a buffer.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        table: &PixelTable,
    ) -> Result<Self, GpuValidationError> {
        let header = StageGpuHeader::of(table);
        let columns = scope::capture(device, || {
            StageBufferKind::ALL
                .iter()
                .map(|&kind| {
                    let bytes = pack_buffer(table, &header, kind);
                    let usage = wgpu::BufferUsages::COPY_DST
                        | if kind.is_uniform() {
                            wgpu::BufferUsages::UNIFORM
                        } else {
                            wgpu::BufferUsages::STORAGE
                        };
                    let size = (bytes.len() as u64).max(16).next_multiple_of(16);
                    let buf = device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("lux.texels"),
                        size,
                        usage,
                        mapped_at_creation: false,
                    });
                    let aligned = bytes.len() / 4 * 4;
                    if aligned > 0 {
                        queue.write_buffer(&buf, 0, &bytes[..aligned]);
                    }
                    buf
                })
                .collect::<Box<[_]>>()
        })?;
        Ok(Self {
            columns: PixelColumns { columns },
            len: table.len,
        })
    }
}

/// Clears every mip level of a texture to transparent black with attachment load-clears (no
/// `Features::CLEAR_TEXTURE` needed): a failed texel kernel leaves a transparent texture, like
/// the CPU's `CpuImage::clear`. Views are created at build time.
#[derive(Debug)]
pub struct TextureClear {
    levels: Box<[wgpu::TextureView]>,
}

impl TextureClear {
    /// Views of every level of `texture` (build side).
    #[must_use]
    pub fn new(texture: &wgpu::Texture) -> Self {
        Self {
            levels: (0..texture.mip_level_count())
                .map(|k| raster::level_view(texture, k))
                .collect(),
        }
    }

    /// Records one load-clear render pass per level.
    pub fn record(&self, enc: &mut FrameEncoder<'_>) {
        for view in &self.levels {
            super::rt::driver(|| {
                let _pass = enc
                    .encoder()
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: None,
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
            });
        }
    }
}
