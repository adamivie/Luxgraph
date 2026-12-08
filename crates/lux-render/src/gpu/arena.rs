//! Show-level transient arena (02 §6.13): one pool per `ResourceDesc` class sized by the max
//! over all graphs' `RenderPlan::transient` (graphs run sequentially), plus one exported slot per
//! evaluated instance. Built by the Compiler (Worker) and moved into the `ShowSwap`; Render only
//! indexes it. Dropped through the Graveyard.
//!
//! wgpu objects are reference counted internally: bind groups built against arena resources keep
//! them alive, so dropping an old arena on Control while Render still runs a program whose bind
//! groups point into it is safe (the memory is released when the last bind group goes).

use lux_graph::plan::{ResourceDesc, TexFmt};
use lux_model::doc::graph::Elem;

use super::frame::GpuFrame;
use super::scope::{self, GpuValidationError};

/// A pooled GPU resource.
#[derive(Debug)]
#[non_exhaustive]
pub enum GpuResource {
    /// Frame.
    Frame(GpuFrame),
    /// Field / scratch buffer.
    Buffer(wgpu::Buffer),
    /// Texture with its default view.
    Texture(wgpu::Texture, wgpu::TextureView),
}

impl GpuResource {
    /// GPU bytes held (approximate for textures: no driver padding).
    #[must_use]
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Frame(f) => f.bytes(),
            Self::Buffer(b) => b.size(),
            Self::Texture(t, _) => {
                let mut total = 0u64;
                for mip in 0..t.mip_level_count() {
                    let w = u64::from((t.width() >> mip).max(1));
                    let h = u64::from((t.height() >> mip).max(1));
                    let bpp = u64::from(t.format().block_copy_size(None).unwrap_or(8));
                    total += w * h * bpp;
                }
                total
            }
        }
    }

    /// The frame, if this is one.
    #[must_use]
    pub fn as_frame(&self) -> Option<&GpuFrame> {
        match self {
            Self::Frame(f) => Some(f),
            _ => None,
        }
    }

    /// The buffer, if this is one.
    #[must_use]
    pub fn as_buffer(&self) -> Option<&wgpu::Buffer> {
        match self {
            Self::Buffer(b) => Some(b),
            _ => None,
        }
    }

    /// The texture view, if this is a texture.
    #[must_use]
    pub fn as_texture_view(&self) -> Option<&wgpu::TextureView> {
        match self {
            Self::Texture(_, v) => Some(v),
            _ => None,
        }
    }
}

/// `f32` lanes of one element of a materialized field (flat `array<f32>` storage).
#[must_use]
pub fn elem_lanes(elem: Elem) -> u64 {
    match elem {
        Elem::Scalar => 1,
        Elem::Vec2 => 2,
        Elem::Vec3 => 3,
        Elem::Color => 4,
    }
}

/// wgpu format of a plan texture format.
#[must_use]
pub fn texture_format(fmt: TexFmt) -> Option<wgpu::TextureFormat> {
    Some(match fmt {
        TexFmt::Rgba16F => wgpu::TextureFormat::Rgba16Float,
        TexFmt::Rgba8Srgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        TexFmt::R32F => wgpu::TextureFormat::R32Float,
        _ => return None,
    })
}

/// Allocates one resource of class `desc` for an `pixels`-pixel stage.
///
/// # Errors
/// [`GpuValidationError::Layout`] for a resource class this backend does not know.
pub fn create_resource(
    device: &wgpu::Device,
    desc: &ResourceDesc,
    pixels: u32,
) -> Result<GpuResource, GpuValidationError> {
    let n = u64::from(pixels.max(1));
    let storage =
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    Ok(match *desc {
        ResourceDesc::FrameBuf { .. } => GpuResource::Frame(GpuFrame::new(device, pixels)),
        ResourceDesc::FieldBuf { elem } => {
            GpuResource::Buffer(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.arena.field"),
                size: n * elem_lanes(elem) * 4,
                usage: storage,
                mapped_at_creation: false,
            }))
        }
        ResourceDesc::Buffer { bytes, usage } => {
            let usage = match usage {
                lux_graph::plan::BufUsage::Uniform => {
                    wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST
                }
                _ => storage,
            };
            GpuResource::Buffer(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.arena.buffer"),
                size: bytes.max(4).next_multiple_of(4),
                usage,
                mapped_at_creation: false,
            }))
        }
        ResourceDesc::Texture { w, h, fmt, mips } => {
            let format = texture_format(fmt).ok_or_else(|| {
                GpuValidationError::Layout(format!("texture format {fmt:?} not supported"))
            })?;
            let (w, h) = (w.max(1), h.max(1));
            let mip_level_count = if mips {
                32 - w.max(h).leading_zeros()
            } else {
                1
            };
            let allowed = format
                .guaranteed_format_features(device.features())
                .allowed_usages;
            // Render attachment: mip generation, `Image` shader passes and level clears are
            // fullscreen render passes (`super::raster`).
            let mut usage = wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::RENDER_ATTACHMENT;
            if allowed.contains(wgpu::TextureUsages::STORAGE_BINDING) {
                usage |= wgpu::TextureUsages::STORAGE_BINDING;
            }
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("lux.arena.texture"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            GpuResource::Texture(texture, view)
        }
        _ => {
            return Err(GpuValidationError::Layout(format!(
                "resource class {desc:?} is not supported by the GPU arena"
            )));
        }
    })
}

/// Merges per-graph transient requirements: `max` count per class (graphs run sequentially,
/// 02 §6.13). Order: first appearance.
#[must_use]
pub fn merge_requirements<'a>(
    graphs: impl IntoIterator<Item = &'a [(ResourceDesc, u32)]>,
) -> Vec<(ResourceDesc, u32)> {
    let mut out: Vec<(ResourceDesc, u32)> = Vec::new();
    for req in graphs {
        for (desc, count) in req {
            match out.iter_mut().find(|(d, _)| d == desc) {
                Some((_, c)) => *c = (*c).max(*count),
                None => out.push((*desc, *count)),
            }
        }
    }
    out
}

/// The arena.
#[derive(Debug, Default)]
pub struct TransientArena {
    /// Pools by class, slot-indexed.
    pub pools: Vec<(ResourceDesc, Vec<GpuResource>)>,
    /// Exported slots (graph outputs read by the mixer).
    pub exported: Vec<GpuFrame>,
}

impl TransientArena {
    /// Build for the merged requirements of a show. Unknown resource classes get no pool (a
    /// program referring to them fails its bind-group build, i.e. the compile, not Render);
    /// use [`try_build`](Self::try_build) to surface them and wgpu creation errors.
    #[must_use]
    pub fn build(
        device: &wgpu::Device,
        req: &[(ResourceDesc, u32)],
        exported: u32,
        pixels: u32,
    ) -> Self {
        let mut pools = Vec::with_capacity(req.len());
        for (desc, count) in req {
            let pool: Vec<GpuResource> = (0..*count)
                .map_while(|_| create_resource(device, desc, pixels).ok())
                .collect();
            pools.push((*desc, pool));
        }
        let exported = (0..exported)
            .map(|_| GpuFrame::new(device, pixels))
            .collect();
        Self { pools, exported }
    }

    /// [`build`](Self::build) inside an error scope (compile job; blocking). Fails on unknown
    /// resource classes, validation errors (e.g. textures above the adapter limit) and OOM, so
    /// the compile reports `E0601` and the running program is untouched.
    ///
    /// # Errors
    /// [`GpuValidationError`].
    pub fn try_build(
        device: &wgpu::Device,
        req: &[(ResourceDesc, u32)],
        exported: u32,
        pixels: u32,
    ) -> Result<Self, GpuValidationError> {
        scope::capture(device, || -> Result<Self, GpuValidationError> {
            let mut pools = Vec::with_capacity(req.len());
            for (desc, count) in req {
                let pool = (0..*count)
                    .map(|_| create_resource(device, desc, pixels))
                    .collect::<Result<Vec<_>, _>>()?;
                pools.push((*desc, pool));
            }
            let exported = (0..exported)
                .map(|_| GpuFrame::new(device, pixels))
                .collect();
            Ok(Self { pools, exported })
        })?
    }

    /// Resource `slot` of class `desc`.
    #[must_use]
    pub fn get(&self, desc: &ResourceDesc, slot: u32) -> Option<&GpuResource> {
        self.pools
            .iter()
            .find(|(d, _)| d == desc)
            .and_then(|(_, pool)| pool.get(slot as usize))
    }

    /// Exported frame `i`.
    #[must_use]
    pub fn exported(&self, i: u32) -> Option<&GpuFrame> {
        self.exported.get(i as usize)
    }

    /// Total GPU bytes (memory budget, `E0601`).
    #[must_use]
    pub fn bytes(&self) -> u64 {
        let pools: u64 = self
            .pools
            .iter()
            .flat_map(|(_, p)| p.iter())
            .map(GpuResource::bytes)
            .sum();
        pools + self.exported.iter().map(GpuFrame::bytes).sum::<u64>()
    }

    /// Bytes [`build`](Self::build) would allocate (budget check before allocating).
    #[must_use]
    pub fn estimate_bytes(req: &[(ResourceDesc, u32)], exported: u32, pixels: u32) -> u64 {
        let n = u64::from(pixels.max(1));
        let frame = n * lux_graph::wgsl::abi::FRAME_BYTES_PER_PIXEL;
        let per = |d: &ResourceDesc| -> u64 {
            match *d {
                ResourceDesc::FrameBuf { .. } => frame,
                ResourceDesc::FieldBuf { elem } => n * elem_lanes(elem) * 4,
                ResourceDesc::Buffer { bytes, .. } => bytes.max(4),
                ResourceDesc::Texture { w, h, fmt, mips } => {
                    let bpp = texture_format(fmt)
                        .and_then(|f| f.block_copy_size(None))
                        .map_or(8, u64::from);
                    let base = u64::from(w.max(1)) * u64::from(h.max(1)) * bpp;
                    if mips { base * 4 / 3 } else { base }
                }
                _ => 0,
            }
        };
        req.iter().map(|(d, c)| per(d) * u64::from(*c)).sum::<u64>() + u64::from(exported) * frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_takes_max_per_class() {
        let f = ResourceDesc::FrameBuf { alpha: true };
        let s = ResourceDesc::FieldBuf { elem: Elem::Scalar };
        let a = [(f, 2), (s, 1)];
        let b = [(s, 3)];
        let c = [(f, 1)];
        let m = merge_requirements([&a[..], &b[..], &c[..]]);
        assert_eq!(m, vec![(f, 2), (s, 3)]);
    }

    #[test]
    fn estimate_counts_frames_fields_and_exports() {
        let req = [
            (ResourceDesc::FrameBuf { alpha: true }, 2),
            (ResourceDesc::FieldBuf { elem: Elem::Color }, 1),
        ];
        assert_eq!(
            TransientArena::estimate_bytes(&req, 3, 100),
            2 * 1200 + 1600 + 3 * 1200
        );
    }
}
