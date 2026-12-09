//! Fullscreen raster infrastructure (M1c-B1 §4.2, §4.5): one fullscreen triangle drawn into a
//! single mip level of an `rgba16float` texture. Shared by the mip chain
//! ([`super::texture::MipChain`]) and the WGSL `Image` shader flavour ([`ImagePass`]).
//!
//! # Fullscreen convention
//!
//! The vertex stage ([`FULLSCREEN_VS`], entry [`FULLSCREEN_VS_ENTRY`]) emits one triangle that
//! covers clip space; a fragment shader sees `@builtin(position)` at the **texel centre**
//! `(x + ½, y + ½)` of target texel `(x, y)`, origin top-left (the same texel convention as
//! `crate::texture`: UV `(0, 0)` is the top-left corner). `floor(pos.xy)` is the integer texel.
//!
//! # `ImagePass` binding ABI (the seam of the `Image` shader flavour)
//!
//! An [`ImagePassDesc`] carries a fragment-only WGSL module; the vertex stage is supplied
//! here. The module must declare exactly the bindings it reads, from this layout:
//!
//! | Group | Binding | WGSL | Bound to |
//! |---|---|---|---|
//! | 0 | 0 | `var<uniform> lux_pv: array<vec4<f32>, P>` (only if `params_vec4 = P > 0`) | the instance's param block (the executor's params buffer; offset `o` is `lux_pv[o / 4][o % 4]`) |
//! | 0 | 1 | `var<uniform> lux_frame_u: FrameU` (`struct FrameU { t: f32, dt: f32, beat: f32, frame_idx: u32, n: u32, pad: vec3<u32> }`) | the executor's frame uniform (`super::executor::FrameUniform`) |
//! | 0 | 2 | `var<uniform> lux_dv: array<vec4<f32>, D>` (only if `derived_vec4 = D > 0`) | the instance's derived uniforms (written by `prepare`) |
//! | 0 | 3 | `var<uniform> lux_image: LuxImage` (`struct LuxImage { size: vec2<f32>, inv_size: vec2<f32> }`) | per-pass constants: the output size and `1 / size` rounded **once** from f64 (no quotient in the shader) |
//! | 1 | 2k | `var lux_tex{k}: texture_2d<f32>` | input `k` ([`ImagePassDesc::inputs`]); an unconnected input binds a 1×1 transparent-black texture |
//! | 1 | 2k + 1 | `var lux_tex{k}_s: sampler` | linear filtering, clamp-to-edge |
//!
//! The pass renders level 0 of [`ImagePassDesc::output`] (every texel is written); a mip chain
//! is refreshed by the plan's `PlanStep::GenerateMips` that follows.
//!
//! **Owner:** texture agent.

use std::sync::Arc;

use lux_graph::plan::ResSlot;

use super::device::GpuContext;
use super::encoder::FrameEncoder;
use super::executor::{GpuBuildError, GpuPass, GpuPassBuilder, PassBuildCx};
use super::rt::driver;
use super::scope;

/// Format every raster target uses (the plan's `TexFmt::Rgba16F`).
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Vertex entry point of [`FULLSCREEN_VS`].
pub const FULLSCREEN_VS_ENTRY: &str = "lux_fullscreen_vs";

/// The fullscreen-triangle vertex stage (draw 3 vertices, no vertex buffers).
pub const FULLSCREEN_VS: &str = r"
@vertex
fn lux_fullscreen_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let x = f32((i << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(i & 2u) * 2.0 - 1.0;
    return vec4<f32>(x, y, 0.0, 1.0);
}
";

/// A render pipeline drawing the fullscreen triangle with a caller's fragment stage.
#[derive(Debug)]
pub struct FullscreenPipeline {
    /// Pipeline.
    pub pipeline: wgpu::RenderPipeline,
    /// Its bind group layouts, by group.
    pub layouts: Box<[wgpu::BindGroupLayout]>,
    /// The entries of each layout (scratch bindings of [`Self::warm`]).
    entries: Box<[Box<[wgpu::BindGroupLayoutEntry]>]>,
}

impl FullscreenPipeline {
    /// Creates the pipeline: `fragment` (WGSL) entry `entry`, bind groups from `groups`
    /// (entries of group `g` at index `g`), one [`TARGET_FORMAT`] colour target. Build side
    /// (Compiler / Worker); runs in an error scope.
    ///
    /// # Errors
    /// [`scope::GpuValidationError`] when wgpu rejects the module, layout or pipeline.
    pub fn new(
        device: &wgpu::Device,
        label: &str,
        fragment: &str,
        entry: &str,
        groups: &[&[wgpu::BindGroupLayoutEntry]],
    ) -> Result<Self, scope::GpuValidationError> {
        scope::capture(device, || {
            let layouts: Box<[wgpu::BindGroupLayout]> = groups
                .iter()
                .map(|entries| {
                    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some(label),
                        entries,
                    })
                })
                .collect();
            let refs: Vec<Option<&wgpu::BindGroupLayout>> = layouts.iter().map(Some).collect();
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &refs,
                immediate_size: 0,
            });
            let vs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.raster.vs"),
                source: wgpu::ShaderSource::Wgsl(FULLSCREEN_VS.into()),
            });
            let fs = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(fragment.into()),
            });
            let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &vs,
                    entry_point: Some(FULLSCREEN_VS_ENTRY),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &fs,
                    entry_point: Some(entry),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: TARGET_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            Self {
                pipeline,
                layouts,
                entries: groups.iter().map(|g| Box::from(*g)).collect(),
            }
        })
    }

    /// Records one draw of the pipeline with scratch bindings into `w` ([`super::warm`]), so
    /// the driver's first-use work happens before Render records it. Build side.
    ///
    /// # Errors
    /// [`scope::GpuValidationError::Layout`] for a binding the warm-up cannot fake.
    pub fn warm(&self, w: &mut super::Warmup<'_>) -> Result<(), scope::GpuValidationError> {
        self.warm_with(w, &[])
    }

    /// [`Self::warm`] with live sampled texture views and samplers of one bind site:
    /// `bound[g]` for group `g` (missing groups are scratch; see [`super::WarmGroup::bound`]).
    ///
    /// # Errors
    /// As [`Self::warm`], and for a live entry that is not a sampled view or sampler.
    pub fn warm_with(
        &self,
        w: &mut super::Warmup<'_>,
        bound: &[&[wgpu::BindGroupEntry<'_>]],
    ) -> Result<(), scope::GpuValidationError> {
        let groups: Vec<super::WarmGroup<'_>> = self
            .layouts
            .iter()
            .zip(&self.entries)
            .enumerate()
            .map(|(g, (layout, entries))| super::WarmGroup {
                layout,
                entries,
                bound: bound.get(g).copied().unwrap_or(&[]),
            })
            .collect();
        w.fullscreen(&self.pipeline, TARGET_FORMAT, &groups)
    }
}

/// Records one fullscreen draw of `pipeline` with `groups` into `target` (a single-level
/// view). Allocation-free in our code (wgpu's pass objects are counted in the driver scope).
pub fn draw_fullscreen(
    enc: &mut FrameEncoder<'_>,
    pipeline: &wgpu::RenderPipeline,
    groups: &[&wgpu::BindGroup],
    target: &wgpu::TextureView,
) {
    driver(|| {
        let mut pass = enc
            .encoder()
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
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
        for (i, g) in groups.iter().enumerate() {
            pass.set_bind_group(i as u32, Some(*g), &[]);
        }
        pass.draw(0..3, 0..1);
    });
    enc.dispatches += 1;
}

/// A view of exactly mip level `level` of `texture` (sampled input or colour attachment).
#[must_use]
pub fn level_view(texture: &wgpu::Texture, level: u32) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("lux.texture.level"),
        base_mip_level: level,
        mip_level_count: Some(1),
        ..Default::default()
    })
}

/// Layout entry of a uniform buffer of at least `size` bytes visible to the fragment stage.
fn uniform_entry(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

/// Layout entry of a filterable `texture_2d<f32>` visible to the fragment stage.
#[must_use]
pub fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// Size of the `FrameU` uniform ([`super::executor::FRAME_UNIFORM_BYTES`]).
const FRAME_U_BYTES: u64 = super::executor::FRAME_UNIFORM_BYTES;
/// Size of the `LuxImage` uniform.
const IMAGE_U_BYTES: u64 = 16;

/// What an `Image` shader node renders (see the module docs for the binding ABI).
#[derive(Clone, Debug)]
pub struct ImagePassDesc {
    /// Debug label (pipeline, bind groups).
    pub label: String,
    /// Fragment-only WGSL module.
    pub wgsl: String,
    /// `@fragment` entry point (returns `@location(0) vec4<f32>`, premultiplied RGBA).
    pub entry: String,
    /// Texture resources of the inputs by input index (`None`: unconnected).
    pub inputs: Vec<Option<ResSlot>>,
    /// Output texture resource (level 0 is rendered).
    pub output: ResSlot,
    /// `P` of `lux_pv: array<vec4<f32>, P>` (0: the module reads no params).
    pub params_vec4: u32,
    /// `D` of `lux_dv: array<vec4<f32>, D>` (0: the module reads no derived values).
    pub derived_vec4: u32,
}

/// The pipeline and bind groups of one `Image` shader instance (built by
/// [`GpuPassBuilder::build`] against the instance's executor buffers; records one draw).
#[derive(Debug)]
pub struct ImagePass {
    pipeline: Arc<FullscreenPipeline>,
    groups: [wgpu::BindGroup; 2],
    target: wgpu::TextureView,
    _constants: wgpu::Buffer,
}

impl ImagePass {
    /// A builder for `desc` (resolved when the instance's GPU runtime is built).
    #[must_use]
    #[allow(
        clippy::new_ret_no_self,
        reason = "seam API (M1c-B1 §11.4): the pass is built later against the executor"
    )]
    pub fn new(desc: ImagePassDesc) -> Box<dyn GpuPassBuilder> {
        Box::new(ImagePassBuilder {
            desc,
            pipeline: None,
        })
    }

    /// A builder for `desc` whose pipeline is created **now**, inside an error scope
    /// (Compiler / Worker; blocking). A module the driver rejects — WGSL that naga accepts but
    /// the backend compiler or pipeline validation refuses — is reported here, while the
    /// caller can still keep the instance's previous program (02 §10.4), instead of when the
    /// instance's runtime is built.
    ///
    /// # Errors
    /// [`scope::GpuValidationError`] when wgpu rejects the module, layout or pipeline.
    pub fn prepare(
        ctx: &GpuContext,
        desc: ImagePassDesc,
    ) -> Result<Box<dyn GpuPassBuilder>, scope::GpuValidationError> {
        let pipeline = Arc::new(Self::pipeline(ctx, &desc)?);
        Ok(Box::new(ImagePassBuilder {
            desc,
            pipeline: Some(pipeline),
        }))
    }

    /// The fullscreen pipeline of `desc` (error scope; blocking), executed once with scratch
    /// bindings ([`super::warm`]) so Render never pays its first use.
    fn pipeline(
        ctx: &GpuContext,
        desc: &ImagePassDesc,
    ) -> Result<FullscreenPipeline, scope::GpuValidationError> {
        let device = &ctx.device;
        let g0_entries = Self::group0_entries(desc);
        let g1_entries: Vec<wgpu::BindGroupLayoutEntry> = (0..desc.inputs.len() as u32)
            .flat_map(|k| [texture_entry(2 * k), sampler_entry(2 * k + 1)])
            .collect();
        let pipeline = FullscreenPipeline::new(
            device,
            &desc.label,
            &desc.wgsl,
            &desc.entry,
            &[&g0_entries, &g1_entries],
        )?;
        // A failed warm-up is counted on the context and leaves the pipeline valid.
        let mut w = super::Warmup::new(ctx);
        if pipeline.warm(&mut w).is_ok() {
            let _ = w.run();
        }
        Ok(pipeline)
    }

    /// Group-0 layout entries of `desc` (exposed for tests and tools).
    #[must_use]
    pub fn group0_entries(desc: &ImagePassDesc) -> Vec<wgpu::BindGroupLayoutEntry> {
        let mut g0 = Vec::with_capacity(4);
        if desc.params_vec4 > 0 {
            g0.push(uniform_entry(0, u64::from(desc.params_vec4) * 16));
        }
        g0.push(uniform_entry(1, FRAME_U_BYTES));
        if desc.derived_vec4 > 0 {
            g0.push(uniform_entry(2, u64::from(desc.derived_vec4) * 16));
        }
        g0.push(uniform_entry(3, IMAGE_U_BYTES));
        g0
    }
}

#[derive(Debug)]
struct ImagePassBuilder {
    desc: ImagePassDesc,
    /// Created by [`ImagePass::prepare`]; `None`: created in [`GpuPassBuilder::build`].
    pipeline: Option<Arc<FullscreenPipeline>>,
}

impl GpuPassBuilder for ImagePassBuilder {
    fn build(self: Box<Self>, cx: &PassBuildCx<'_>) -> Result<Box<dyn GpuPass>, GpuBuildError> {
        let Self { desc, pipeline } = *self;
        let device = &cx.ctx.device;
        let output = cx.texture(desc.output)?;
        let (w, h) = (output.width(), output.height());
        let pipeline = match pipeline {
            Some(p) => p,
            None => Arc::new(ImagePass::pipeline(cx.ctx, &desc)?),
        };
        // `1 / size` in f64, rounded once (no quotient in the shader, Precision contract).
        let consts: [f32; 4] = [
            w as f32,
            h as f32,
            (1.0 / f64::from(w)) as f32,
            (1.0 / f64::from(h)) as f32,
        ];
        let constants = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.image.constants"),
            size: IMAGE_U_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        cx.ctx
            .queue
            .write_buffer(&constants, 0, bytemuck::cast_slice(&consts));
        let mut views = Vec::with_capacity(desc.inputs.len());
        for input in &desc.inputs {
            views.push(match input {
                Some(slot) => cx.texture(*slot)?.create_view(&Default::default()),
                None => cx.dummy_texture_view().clone(),
            });
        }
        let mut e1 = Vec::with_capacity(views.len() * 2);
        for (k, v) in views.iter().enumerate() {
            let k = k as u32;
            e1.push(wgpu::BindGroupEntry {
                binding: 2 * k,
                resource: wgpu::BindingResource::TextureView(v),
            });
            e1.push(wgpu::BindGroupEntry {
                binding: 2 * k + 1,
                resource: wgpu::BindingResource::Sampler(cx.sampler),
            });
        }
        let groups = scope::capture(device, || {
            let mut e0 = Vec::with_capacity(4);
            if desc.params_vec4 > 0 {
                e0.push(wgpu::BindGroupEntry {
                    binding: 0,
                    resource: cx.params.as_entire_binding(),
                });
            }
            e0.push(wgpu::BindGroupEntry {
                binding: 1,
                resource: cx.frame.as_entire_binding(),
            });
            if desc.derived_vec4 > 0 {
                e0.push(wgpu::BindGroupEntry {
                    binding: 2,
                    resource: cx.derived.as_entire_binding(),
                });
            }
            e0.push(wgpu::BindGroupEntry {
                binding: 3,
                resource: constants.as_entire_binding(),
            });
            [
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(&desc.label),
                    layout: &pipeline.layouts[0],
                    entries: &e0,
                }),
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(&desc.label),
                    layout: &pipeline.layouts[1],
                    entries: &e1,
                }),
            ]
        })?;
        // First use with this pass's own input textures and sampler (the driver may specialise
        // its texture functions on their state); everything else is scratch. A rejected
        // warm-up is counted on the context and leaves the pass valid.
        let mut warm = super::Warmup::new(cx.ctx);
        if pipeline.warm_with(&mut warm, &[&[], &e1]).is_ok() {
            let _ = warm.run();
        }
        drop(e1);
        Ok(Box::new(ImagePass {
            pipeline,
            groups,
            target: level_view(output, 0),
            _constants: constants,
        }))
    }
}

impl GpuPass for ImagePass {
    fn record(&mut self, enc: &mut FrameEncoder<'_>) {
        let [g0, g1] = &self.groups;
        draw_fullscreen(enc, &self.pipeline.pipeline, &[g0, g1], &self.target);
    }
}

/// A 1×1 transparent-black `rgba16float` texture (unconnected texture inputs).
#[must_use]
pub fn dummy_texture(ctx: &GpuContext) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("lux.texture.dummy"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TARGET_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    // Fresh textures are zero-initialised by wgpu (transparent black).
    let view = texture.create_view(&Default::default());
    (texture, view)
}
