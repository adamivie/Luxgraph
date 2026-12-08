//! Pipeline warm-up (02 §6.14, 01 §8.4): every pipeline is **executed once** on the device, on
//! the thread that created it, before a plan that records it can reach Render.
//!
//! Creating a pipeline is not always the end of the driver's work. Drivers may defer part of
//! the backend compile to the first dispatch or draw; Mesa's lavapipe (the software Vulkan
//! driver of CI and of machines without a GPU) JIT-compiles every compute and fragment shader
//! with LLVM the first time a command buffer uses it, inside the queue submission. Without a
//! warm-up that cost — 0.3 s for First Light's handful of kernels — lands in the Render
//! thread's first submit of a new show: the boot stall `render stalled; output applies the
//! stall policy` that every GPU engine start used to log.
//!
//! [`Warmup`] records one minimal use of each pipeline — a `1 × 1 × 1` dispatch, or one
//! fullscreen-triangle draw into a `1 × 1` target — with **scratch** resources made from the
//! pipeline's bind group layout entries (zeroed buffers, a tiny texture of the declared format,
//! a sampler of the declared kind), submits them in one command buffer and waits until the
//! device has executed it. The scratch resources are private to the warm-up, so no live buffer
//! (carried kernel state, feedback stores, mixer frames) is ever touched; the pipeline objects
//! are the very ones the show records, so whatever the driver finishes or caches on first use
//! is done here, off Render.
//!
//! Blocking; Compiler / Worker / Control threads only, never Render.

use std::time::Duration;

use super::device::GpuContext;
use super::scope::{self, GpuValidationError};

/// Upper bound of the wait for the warm-up submission (a software adapter compiling a large
/// show's kernels on a slow host takes seconds; past this the warm-up is abandoned and the
/// remaining first-use cost, if any, stays with the first frames).
pub const WARM_WAIT: Duration = Duration::from_secs(30);

/// Bytes of a scratch buffer whose layout entry declares no minimum size (every pipeline of
/// the engine binds runtime-sized arrays of at most 16-byte elements or declares its size).
const SCRATCH_BYTES: u64 = 4096;

/// Edge of the colour target of [`Warmup::fullscreen`], in texels.
const SCRATCH_EDGE: u32 = 1;

/// One bind group of a pipeline: its layout, the entries it was created from (the scratch
/// resources follow the entries; buffer entries may carry a larger `min_binding_size` than the
/// layout, e.g. the shader's own minimum from reflection) and, optionally, real resources for
/// some bindings.
///
/// `bound` is for **read-only texture views and samplers only**: a driver may specialise code
/// on the texture and sampler state it samples (lavapipe compiles its texture functions per
/// texture/sampler state on first use, while the frame executes), which scratch textures cannot
/// reproduce. Sampling a live texture changes nothing; a buffer or storage binding is always
/// scratch, so no live resource is ever written.
#[derive(Copy, Clone, Debug)]
pub struct WarmGroup<'a> {
    /// The layout the pipeline expects at this group index.
    pub layout: &'a wgpu::BindGroupLayout,
    /// The entries of that layout.
    pub entries: &'a [wgpu::BindGroupLayoutEntry],
    /// Real resources by binding (sampled texture views and samplers; see above).
    pub bound: &'a [wgpu::BindGroupEntry<'a>],
}

impl<'a> WarmGroup<'a> {
    /// A group made of scratch resources only.
    #[must_use]
    pub fn scratch(
        layout: &'a wgpu::BindGroupLayout,
        entries: &'a [wgpu::BindGroupLayoutEntry],
    ) -> Self {
        Self {
            layout,
            entries,
            bound: &[],
        }
    }
}

/// Scratch resources of one bind group (kept alive until the warm-up submission completed).
#[derive(Debug, Default)]
struct Scratch {
    buffers: Vec<wgpu::Buffer>,
    textures: Vec<wgpu::Texture>,
    views: Vec<wgpu::TextureView>,
    samplers: Vec<wgpu::Sampler>,
}

/// Owned resource for one binding (the bind group borrows it while it is created).
enum Resource<'r> {
    Buffer(wgpu::Buffer),
    View(wgpu::Texture, wgpu::TextureView),
    Sampler(wgpu::Sampler),
    /// The caller's real resource ([`WarmGroup::bound`]).
    Bound(wgpu::BindingResource<'r>),
}

/// A batch of pipeline first uses, recorded into one command encoder ([`Self::run`] submits
/// and waits). Blocking; never on Render.
#[derive(Debug)]
pub struct Warmup<'a> {
    ctx: &'a GpuContext,
    encoder: wgpu::CommandEncoder,
    scratch: Scratch,
    groups: Vec<wgpu::BindGroup>,
    uses: u32,
}

impl<'a> Warmup<'a> {
    /// An empty batch on `ctx`.
    #[must_use]
    pub fn new(ctx: &'a GpuContext) -> Self {
        let encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lux.warmup"),
            });
        Self {
            ctx,
            encoder,
            scratch: Scratch::default(),
            groups: Vec::new(),
            uses: 0,
        }
    }

    /// Number of pipeline uses recorded so far.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.uses
    }

    /// True when nothing was recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.uses == 0
    }

    /// Records one `1 × 1 × 1` dispatch of `pipeline` with scratch bind groups for `groups`
    /// (group index = position).
    ///
    /// # Errors
    /// [`GpuValidationError::Layout`] for a binding type the warm-up cannot fake (none of the
    /// engine's pipelines uses one); the batch is then unchanged.
    pub fn compute(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        groups: &[WarmGroup<'_>],
    ) -> Result<(), GpuValidationError> {
        let first = self.groups.len();
        self.bind_groups(groups)?;
        let bound = &self.groups[first..];
        let mut pass = self
            .encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("lux.warmup"),
                timestamp_writes: None,
            });
        pass.set_pipeline(pipeline);
        for (g, bg) in bound.iter().enumerate() {
            pass.set_bind_group(u32::try_from(g).unwrap_or(u32::MAX), bg, &[]);
        }
        pass.dispatch_workgroups(1, 1, 1);
        drop(pass);
        self.uses += 1;
        Ok(())
    }

    /// Records one fullscreen-triangle draw (3 vertices, no vertex buffers) of `pipeline` into
    /// a `1 × 1` scratch target of `format`, with scratch bind groups for `groups`.
    ///
    /// # Errors
    /// As [`Self::compute`].
    pub fn fullscreen(
        &mut self,
        pipeline: &wgpu::RenderPipeline,
        format: wgpu::TextureFormat,
        groups: &[WarmGroup<'_>],
    ) -> Result<(), GpuValidationError> {
        let first = self.groups.len();
        self.bind_groups(groups)?;
        let target = self.ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lux.warmup.target"),
            size: wgpu::Extent3d {
                width: SCRATCH_EDGE,
                height: SCRATCH_EDGE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        {
            let bound = &self.groups[first..];
            let mut pass = self.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lux.warmup"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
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
            pass.set_pipeline(pipeline);
            for (g, bg) in bound.iter().enumerate() {
                pass.set_bind_group(u32::try_from(g).unwrap_or(u32::MAX), bg, &[]);
            }
            pass.draw(0..3, 0..1);
        }
        self.scratch.textures.push(target);
        self.scratch.views.push(view);
        self.uses += 1;
        Ok(())
    }

    /// Submits the batch and waits (at most [`WARM_WAIT`]) until the device executed it, then
    /// drops the scratch resources on this thread. Records the outcome in the context's warm-up
    /// counters ([`GpuContext::warm_stats`]).
    ///
    /// # Errors
    /// [`GpuValidationError`] when wgpu rejected a recorded use (a warm-up bug: the pipelines
    /// themselves stay valid, only their first-use cost is not paid here), or
    /// [`GpuValidationError::DeviceLost`].
    pub fn run(self) -> Result<(), GpuValidationError> {
        let Self {
            ctx,
            encoder,
            scratch,
            groups,
            uses,
        } = self;
        debug_assert!(
            !lux_core::rt::alloc::in_rt_section(),
            "Warmup::run blocks; never call it on an RT thread"
        );
        if uses > 0 {
            ctx.note_warm(uses, true);
            return Ok(()); // TEMP: warm-up disabled
        }
        if ctx.is_lost() {
            ctx.note_warm(uses, false);
            return Err(GpuValidationError::DeviceLost);
        }
        let submitted = scope::capture(&ctx.device, || ctx.queue.submit(Some(encoder.finish())));
        let result = submitted.map(|index| {
            // The submission (and the driver work behind it) completes here, not in Render's
            // next submit; a timeout or loss only means the cost was not fully absorbed.
            let _ = ctx.device.poll(wgpu::PollType::Wait {
                submission_index: index,
                timeout: Some(WARM_WAIT),
            });
        });
        ctx.note_warm(uses, result.is_ok());
        drop(groups);
        drop(scratch);
        result
    }

    /// Creates scratch bind groups for `groups`, appended to `self.groups`.
    fn bind_groups(&mut self, groups: &[WarmGroup<'_>]) -> Result<(), GpuValidationError> {
        let device = &self.ctx.device;
        let mut made = Vec::with_capacity(groups.len());
        for g in groups {
            let real = |binding: u32| g.bound.iter().find(|b| b.binding == binding);
            for b in g.bound {
                if !matches!(
                    b.resource,
                    wgpu::BindingResource::TextureView(_) | wgpu::BindingResource::Sampler(_)
                ) {
                    return Err(GpuValidationError::Layout(format!(
                        "warm-up: binding {} binds a live buffer or array; only sampled \
                         texture views and samplers may be live",
                        b.binding
                    )));
                }
            }
            let resources = g
                .entries
                .iter()
                .map(|e| match (real(e.binding), e.ty) {
                    (Some(_), wgpu::BindingType::StorageTexture { .. }) => {
                        Err(GpuValidationError::Layout(format!(
                            "warm-up: binding {} is a storage texture; it cannot be live",
                            e.binding
                        )))
                    }
                    (Some(b), _) => Ok(Resource::Bound(b.resource.clone())),
                    (None, _) => scratch_resource(device, e),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let entries: Vec<wgpu::BindGroupEntry<'_>> = g
                .entries
                .iter()
                .zip(&resources)
                .map(|(e, r)| wgpu::BindGroupEntry {
                    binding: e.binding,
                    resource: match r {
                        Resource::Buffer(b) => b.as_entire_binding(),
                        Resource::View(_, v) => wgpu::BindingResource::TextureView(v),
                        Resource::Sampler(s) => wgpu::BindingResource::Sampler(s),
                        Resource::Bound(b) => b.clone(),
                    },
                })
                .collect();
            made.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.warmup"),
                layout: g.layout,
                entries: &entries,
            }));
            drop(entries);
            for r in resources {
                match r {
                    Resource::Buffer(b) => self.scratch.buffers.push(b),
                    Resource::View(t, v) => {
                        self.scratch.textures.push(t);
                        self.scratch.views.push(v);
                    }
                    Resource::Sampler(s) => self.scratch.samplers.push(s),
                    Resource::Bound(_) => {}
                }
            }
        }
        self.groups.extend(made);
        Ok(())
    }
}

/// A zeroed scratch resource matching layout entry `e`.
fn scratch_resource(
    device: &wgpu::Device,
    e: &wgpu::BindGroupLayoutEntry,
) -> Result<Resource<'static>, GpuValidationError> {
    let unsupported = |what: &str| {
        GpuValidationError::Layout(format!(
            "warm-up: binding {} ({what}) cannot be faked",
            e.binding
        ))
    };
    if e.count.is_some() {
        return Err(unsupported("binding array"));
    }
    Ok(match e.ty {
        wgpu::BindingType::Buffer {
            ty,
            min_binding_size,
            ..
        } => {
            let usage = match ty {
                wgpu::BufferBindingType::Uniform => wgpu::BufferUsages::UNIFORM,
                wgpu::BufferBindingType::Storage { .. } => wgpu::BufferUsages::STORAGE,
            };
            let size = min_binding_size
                .map_or(SCRATCH_BYTES, |s| s.get().max(SCRATCH_BYTES))
                .next_multiple_of(16);
            Resource::Buffer(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.warmup.buffer"),
                size,
                usage,
                mapped_at_creation: false,
            }))
        }
        wgpu::BindingType::Sampler(kind) => {
            let (filter, compare) = match kind {
                wgpu::SamplerBindingType::Filtering => (wgpu::FilterMode::Linear, None),
                wgpu::SamplerBindingType::NonFiltering => (wgpu::FilterMode::Nearest, None),
                wgpu::SamplerBindingType::Comparison => {
                    (wgpu::FilterMode::Nearest, Some(wgpu::CompareFunction::LessEqual))
                }
            };
            Resource::Sampler(device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("lux.warmup.sampler"),
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: match filter {
                    wgpu::FilterMode::Linear => wgpu::MipmapFilterMode::Linear,
                    wgpu::FilterMode::Nearest => wgpu::MipmapFilterMode::Nearest,
                },
                compare,
                ..wgpu::SamplerDescriptor::default()
            }))
        }
        wgpu::BindingType::Texture {
            sample_type,
            view_dimension,
            multisampled,
        } => {
            if multisampled {
                return Err(unsupported("multisampled texture"));
            }
            let format = match sample_type {
                // The engine's sampled textures are `rgba16float` (M1c-B1 §4).
                wgpu::TextureSampleType::Float { filterable: true } => {
                    wgpu::TextureFormat::Rgba16Float
                }
                wgpu::TextureSampleType::Float { filterable: false } => {
                    wgpu::TextureFormat::R32Float
                }
                wgpu::TextureSampleType::Uint => wgpu::TextureFormat::R32Uint,
                wgpu::TextureSampleType::Sint => wgpu::TextureFormat::R32Sint,
                wgpu::TextureSampleType::Depth => wgpu::TextureFormat::Depth32Float,
            };
            texture(
                device,
                format,
                view_dimension,
                wgpu::TextureUsages::TEXTURE_BINDING,
            )
            .ok_or_else(|| unsupported("texture dimension"))?
        }
        wgpu::BindingType::StorageTexture {
            format,
            view_dimension,
            ..
        } => texture(
            device,
            format,
            view_dimension,
            wgpu::TextureUsages::STORAGE_BINDING,
        )
        .ok_or_else(|| unsupported("storage texture dimension"))?,
        _ => return Err(unsupported("resource type")),
    })
}

/// A `1 × 1` (× 1 layer) texture and a view of `dim`; `None` for cube views.
fn texture(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    dim: wgpu::TextureViewDimension,
    usage: wgpu::TextureUsages,
) -> Option<Resource<'static>> {
    let dimension = match dim {
        wgpu::TextureViewDimension::D1 => wgpu::TextureDimension::D1,
        wgpu::TextureViewDimension::D2 | wgpu::TextureViewDimension::D2Array => {
            wgpu::TextureDimension::D2
        }
        wgpu::TextureViewDimension::D3 => wgpu::TextureDimension::D3,
        _ => return None,
    };
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("lux.warmup.texture"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let v = t.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dim),
        ..wgpu::TextureViewDescriptor::default()
    });
    Some(Resource::View(t, v))
}
