//! Compute pipeline cache (02 §6.14). In-memory, keyed by [`PipelineKey`]; pipelines are created
//! on Workers fanned out by the compile job, never on Render, and executed once there with
//! scratch bindings ([`super::warm`]) so a driver that finishes its compile on first use
//! (lavapipe's LLVM JIT) does so before Render records the pipeline.
//!
//! # Binding contract (codegen ↔ executor)
//!
//! Layouts are **derived from the kernel's WGSL** with naga ([`reflect`]), so codegen and the
//! executor cannot drift apart silently:
//!
//! * group 0 ([`abi::GROUP_UNIFORMS`]): binding 0 `Params` uniform, binding 1 `Frame` uniform,
//!   binding 2 `domain_idx` read-only storage, binding 5 `canvas_params` uniform (canvas
//!   projection kernels); a kernel declares only what it uses;
//! * group 1 ([`abi::GROUP_PIXELS`]): the M1e StageGpu bind group (`lux_stage::gpu`): binding 0
//!   the header uniform, bindings 1..=7 read-only storage, provided by
//!   [`super::stage::StageGpu`] as [`super::PixelColumns`];
//! * group 2 ([`abi::GROUP_IO`]): consecutive bindings from 0 in the order of
//!   [`WgslKernel::io`], each [`IoBinding`] expanding to the slots of [`io_expansion`]
//!   (`FrameIn` → rgbw + α read-only, `FrameOut` → rgbw + α read-write, `FieldIn` → 1 read-only,
//!   `FieldOut`/`State` → 1 read-write, `TextureIn` → sampled texture + sampler, `TextureOut` →
//!   write-only storage texture).
//!
//! [`reflect`] rejects a kernel whose group 2 differs from the expansion of its `io` list
//! ([`GpuValidationError::Layout`]), whose entry point or workgroup size differs from the
//! [`WgslKernel`] metadata, or that uses more storage buffers than the adapter allows. WGSL
//! errors are reported with line/column and the source-map node before any device call.

#![allow(
    clippy::disallowed_types,
    reason = "the pipeline cache lives on Control/Worker/Compiler threads; Render only holds \
              `Arc<CompiledKernel>`s moved to it in a swap"
)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use lux_graph::caps::EngineCaps;
use lux_graph::wgsl::WgslKernel;
use lux_graph::wgsl::abi::{self, IoBinding};
use wgpu::naga;

use super::device::GpuContext;
use super::scope::{self, GpuValidationError};
use super::warm::{WarmGroup, Warmup};

/// `blake3(wgsl ‖ layout ‖ caps)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PipelineKey(pub [u8; 32]);

/// Stable byte encoding of one [`IoBinding`] for hashing.
fn io_tag(io: &IoBinding) -> u8 {
    match io {
        IoBinding::FrameIn => 1,
        IoBinding::FrameOut => 2,
        IoBinding::FieldIn => 3,
        IoBinding::FieldOut => 4,
        IoBinding::State => 5,
        IoBinding::TextureIn => 6,
        IoBinding::TextureOut => 7,
        IoBinding::Mask => 8,
        IoBinding::TexelBuf => 9,
        _ => 0xFF,
    }
}

impl PipelineKey {
    /// Key of `kernel` under `caps`: the WGSL text, the group-2 layout (I/O list), entry point,
    /// workgroup size and the caps fingerprint.
    #[must_use]
    pub fn of(kernel: &WgslKernel, caps: &EngineCaps) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(&(kernel.source.len() as u64).to_le_bytes());
        h.update(kernel.source.as_bytes());
        h.update(&(kernel.io.len() as u64).to_le_bytes());
        for io in &kernel.io {
            h.update(&[io_tag(io)]);
            if io_tag(io) == 0xFF {
                // Future variants: fall back to their debug name (stable within a build).
                h.update(format!("{io:?}").as_bytes());
            }
        }
        h.update(kernel.entry.as_bytes());
        for w in kernel.workgroup {
            h.update(&w.to_le_bytes());
        }
        h.update(&caps.fingerprint().to_le_bytes());
        Self(*h.finalize().as_bytes())
    }
}

/// Resource kind of one reflected binding.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BindingKind {
    /// Uniform buffer of `size` bytes (naga layout size).
    Uniform {
        /// Size in bytes.
        size: u64,
    },
    /// Read-only storage buffer.
    StorageRead,
    /// Read-write storage buffer.
    StorageReadWrite,
    /// Sampled 2-D float texture.
    Texture,
    /// Filtering sampler.
    Sampler,
    /// Storage texture.
    StorageTexture {
        /// Format.
        format: wgpu::TextureFormat,
        /// Access.
        access: wgpu::StorageTextureAccess,
    },
}

impl BindingKind {
    fn is_storage_buffer(&self) -> bool {
        matches!(self, Self::StorageRead | Self::StorageReadWrite)
    }

    fn layout_type(&self) -> wgpu::BindingType {
        match *self {
            Self::Uniform { size } => wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            Self::StorageRead => wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            Self::StorageReadWrite => wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: false },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            Self::Texture => wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            Self::Sampler => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            Self::StorageTexture { format, access } => wgpu::BindingType::StorageTexture {
                access,
                format,
                view_dimension: wgpu::TextureViewDimension::D2,
            },
        }
    }
}

/// One reflected `@group(g) @binding(b)` global.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReflectedBinding {
    /// Binding index within its group.
    pub binding: u32,
    /// WGSL variable name (diagnostics).
    pub name: String,
    /// Kind.
    pub kind: BindingKind,
    /// Minimum size in bytes of a buffer binding as the shader declares it (naga layout; for a
    /// runtime-sized array one element); 0 for textures and samplers.
    pub min_size: u64,
}

/// What a kernel's WGSL declares (naga reflection; no device needed).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KernelReflection {
    /// Bindings of groups 0, 1, 2, sorted by binding index.
    pub groups: [Box<[ReflectedBinding]>; 3],
    /// `@workgroup_size` of the entry point.
    pub workgroup: [u32; 3],
    /// Storage buffers bound in the compute stage (all groups).
    pub storage_buffers: u32,
}

/// The group-2 slots an `io` list expands to (see the module docs).
#[must_use]
pub fn io_expansion(io: &[IoBinding]) -> Vec<BindingKind> {
    let mut out = Vec::with_capacity(io.len() * 2);
    for b in io {
        match b {
            IoBinding::FrameIn => {
                out.push(BindingKind::StorageRead);
                out.push(BindingKind::StorageRead);
            }
            IoBinding::FrameOut => {
                out.push(BindingKind::StorageReadWrite);
                out.push(BindingKind::StorageReadWrite);
            }
            IoBinding::FieldIn | IoBinding::Mask => out.push(BindingKind::StorageRead),
            IoBinding::FieldOut | IoBinding::State | IoBinding::TexelBuf => {
                out.push(BindingKind::StorageReadWrite);
            }
            IoBinding::TextureIn => {
                out.push(BindingKind::Texture);
                out.push(BindingKind::Sampler);
            }
            IoBinding::TextureOut => out.push(BindingKind::StorageTexture {
                format: wgpu::TextureFormat::Rgba16Float,
                access: wgpu::StorageTextureAccess::WriteOnly,
            }),
            // Unknown future variants cannot be matched by reflection: report as layout error.
            _ => out.push(BindingKind::Uniform { size: 0 }),
        }
    }
    out
}

/// Number of group-2 slots each `io` entry occupies (parallel to `io`).
#[must_use]
pub fn io_slot_count(io: &IoBinding) -> u32 {
    match io {
        IoBinding::FrameIn | IoBinding::FrameOut | IoBinding::TextureIn => 2,
        _ => 1,
    }
}

fn storage_format(f: naga::StorageFormat) -> Option<wgpu::TextureFormat> {
    Some(match f {
        naga::StorageFormat::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        naga::StorageFormat::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        naga::StorageFormat::R32Float => wgpu::TextureFormat::R32Float,
        naga::StorageFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        _ => return None,
    })
}

fn line_to_node(kernel: &WgslKernel, line: u32) -> Option<lux_core::id::NodeId> {
    kernel
        .source_map
        .iter()
        .find(|(range, _)| range.contains(&line))
        .map(|(_, node)| *node)
}

fn shader_error(
    kernel: &WgslKernel,
    message: String,
    loc: Option<naga::SourceLocation>,
) -> GpuValidationError {
    let (line, column) = loc.map_or((0, 0), |l| (l.line_number, l.line_position));
    GpuValidationError::Shader {
        message,
        line,
        column,
        node: line_to_node(kernel, line),
    }
}

/// Parses and validates `kernel` with naga and reflects its bindings (no device).
///
/// `max_storage_buffers` is the adapter limit (`None`: unchecked, e.g. compile-only tests).
///
/// # Errors
/// [`GpuValidationError::Shader`] (parse / validation, with position and node),
/// [`GpuValidationError::Layout`] (ABI mismatch or storage-buffer limit).
pub fn reflect(
    kernel: &WgslKernel,
    max_storage_buffers: Option<u32>,
    shader_f16: bool,
) -> Result<KernelReflection, GpuValidationError> {
    let module = naga::front::wgsl::parse_str(&kernel.source).map_err(|e| {
        shader_error(
            kernel,
            e.emit_to_string(&kernel.source),
            e.location(&kernel.source),
        )
    })?;
    let mut caps = naga::valid::Capabilities::default();
    if shader_f16 {
        caps |= naga::valid::Capabilities::SHADER_FLOAT16;
    }
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), caps)
        .validate(&module)
        .map_err(|e| {
            shader_error(
                kernel,
                e.emit_to_string(&kernel.source),
                e.location(&kernel.source),
            )
        })?;

    let entry = module
        .entry_points
        .iter()
        .find(|ep| ep.name == kernel.entry && ep.stage == naga::ShaderStage::Compute)
        .ok_or_else(|| {
            GpuValidationError::Layout(format!("no @compute entry point named `{}`", kernel.entry))
        })?;
    if entry.workgroup_size != kernel.workgroup {
        return Err(GpuValidationError::Layout(format!(
            "entry point workgroup size {:?} differs from kernel metadata {:?}",
            entry.workgroup_size, kernel.workgroup
        )));
    }

    let mut groups: [Vec<ReflectedBinding>; 3] = Default::default();
    for (_, var) in module.global_variables.iter() {
        let Some(rb) = &var.binding else { continue };
        let name = var.name.clone().unwrap_or_default();
        let group = usize::try_from(rb.group)
            .ok()
            .filter(|g| *g < 3)
            .ok_or_else(|| {
                GpuValidationError::Layout(format!(
                    "`{name}` uses @group({}); the ABI has groups 0..=2",
                    rb.group
                ))
            })?;
        let inner = &module.types[var.ty].inner;
        let kind = match (var.space, inner) {
            (naga::AddressSpace::Uniform, _) => BindingKind::Uniform {
                size: u64::from(inner.size(module.to_ctx())),
            },
            (naga::AddressSpace::Storage { access }, _) => {
                if access.contains(naga::StorageAccess::STORE) {
                    BindingKind::StorageReadWrite
                } else {
                    BindingKind::StorageRead
                }
            }
            (
                naga::AddressSpace::Handle,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class:
                        naga::ImageClass::Sampled {
                            kind: naga::ScalarKind::Float,
                            multi: false,
                        },
                },
            ) => BindingKind::Texture,
            (
                naga::AddressSpace::Handle,
                naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2,
                    arrayed: false,
                    class: naga::ImageClass::Storage { format, access },
                },
            ) => {
                let format = storage_format(*format).ok_or_else(|| {
                    GpuValidationError::Layout(format!(
                        "`{name}`: storage texture format {format:?} is not allocated by M1"
                    ))
                })?;
                let access = match (
                    access.contains(naga::StorageAccess::LOAD),
                    access.contains(naga::StorageAccess::STORE),
                ) {
                    (true, true) => wgpu::StorageTextureAccess::ReadWrite,
                    (true, false) => wgpu::StorageTextureAccess::ReadOnly,
                    _ => wgpu::StorageTextureAccess::WriteOnly,
                };
                BindingKind::StorageTexture { format, access }
            }
            (naga::AddressSpace::Handle, naga::TypeInner::Sampler { comparison: false }) => {
                BindingKind::Sampler
            }
            _ => {
                return Err(GpuValidationError::Layout(format!(
                    "`{name}` (@group({}) @binding({})): resource type not in the kernel ABI",
                    rb.group, rb.binding
                )));
            }
        };
        let min_size = match var.space {
            naga::AddressSpace::Uniform | naga::AddressSpace::Storage { .. } => {
                u64::from(inner.size(module.to_ctx()))
            }
            _ => 0,
        };
        groups[group].push(ReflectedBinding {
            binding: rb.binding,
            name,
            kind,
            min_size,
        });
    }
    for g in &mut groups {
        g.sort_by_key(|b| b.binding);
    }

    // Group 0: fixed slots.
    for b in &groups[abi::GROUP_UNIFORMS as usize] {
        // Params(0) is a uniform block or (deviation V12, generated kernels) a read-only
        // `array<f32>`; Frame(1) is a uniform; domain_idx(2), derived(3) and ctl(4) are
        // read-only storage.
        let ok = matches!(
            (b.binding, &b.kind),
            (0, BindingKind::Uniform { .. } | BindingKind::StorageRead)
                | (1 | abi::CANVAS_PARAMS_BINDING, BindingKind::Uniform { .. })
                | (2..=4, BindingKind::StorageRead)
        );
        if !ok {
            return Err(GpuValidationError::Layout(format!(
                "group 0 binding {} (`{}`) must be Params(0) uniform or read-only storage, \
                 Frame(1) uniform, domain_idx(2)/derived(3)/ctl(4) read-only storage or \
                 canvas_params({}) uniform",
                b.binding,
                b.name,
                abi::CANVAS_PARAMS_BINDING
            )));
        }
    }
    // Group 1: the StageGpu bind group (M1e layout): the header uniform, read-only columns.
    for b in &groups[abi::GROUP_PIXELS as usize] {
        let ok = match abi::StageBufferKind::from_binding(b.binding) {
            Some(k) if k.is_uniform() => matches!(b.kind, BindingKind::Uniform { .. }),
            Some(_) => b.kind == BindingKind::StorageRead,
            None => false,
        };
        if !ok {
            return Err(GpuValidationError::Layout(format!(
                "group 1 binding {} (`{}`) is not a StageGpu binding of layout version {} \
                 (0: header uniform, 1..=7: read-only storage)",
                b.binding,
                b.name,
                abi::STAGE_LAYOUT_VERSION
            )));
        }
    }
    // Group 2: exactly the expansion of `io`.
    let expected = io_expansion(&kernel.io);
    let io_group = &groups[abi::GROUP_IO as usize];
    if io_group.len() != expected.len() {
        return Err(GpuValidationError::Layout(format!(
            "group 2 declares {} bindings, the io list {:?} expands to {}",
            io_group.len(),
            kernel.io,
            expected.len()
        )));
    }
    for (i, (b, want)) in io_group.iter().zip(&expected).enumerate() {
        if b.binding as usize != i || b.kind != *want {
            return Err(GpuValidationError::Layout(format!(
                "group 2 binding {} (`{}`) is {:?}, expected binding {i} as {want:?}",
                b.binding, b.name, b.kind
            )));
        }
    }

    let storage_buffers = groups
        .iter()
        .flatten()
        .filter(|b| b.kind.is_storage_buffer())
        .count();
    let storage_buffers = u32::try_from(storage_buffers).unwrap_or(u32::MAX);
    if let Some(max) = max_storage_buffers
        && storage_buffers > max
    {
        return Err(GpuValidationError::Layout(format!(
            "kernel binds {storage_buffers} storage buffers, adapter allows {max} per stage"
        )));
    }

    Ok(KernelReflection {
        groups: groups.map(Vec::into_boxed_slice),
        workgroup: entry.workgroup_size,
        storage_buffers,
    })
}

/// A ready pipeline and its bind group layouts.
#[derive(Debug)]
pub struct CompiledKernel {
    /// Pipeline.
    pub pipeline: wgpu::ComputePipeline,
    /// Group 2 layout (per-kernel I/O).
    pub io_layout: wgpu::BindGroupLayout,
    /// Group 0 layout (only the uniform slots the kernel declares).
    pub uniform_layout: wgpu::BindGroupLayout,
    /// Group 1 layout (only the PixelTable columns the kernel declares).
    pub pixel_layout: wgpu::BindGroupLayout,
    /// Workgroup size.
    pub workgroup: [u32; 3],
    /// What the WGSL declares (the executor builds bind groups from it).
    pub reflection: KernelReflection,
    /// Cache key.
    pub key: PipelineKey,
}

impl CompiledKernel {
    /// Layout of group `g` (0..=2).
    #[must_use]
    pub fn layout(&self, g: u32) -> Option<&wgpu::BindGroupLayout> {
        match g {
            abi::GROUP_UNIFORMS => Some(&self.uniform_layout),
            abi::GROUP_PIXELS => Some(&self.pixel_layout),
            abi::GROUP_IO => Some(&self.io_layout),
            _ => None,
        }
    }

    /// Executes the pipeline once (`1 × 1 × 1` dispatch) with scratch bindings sized from the
    /// reflection ([`super::warm`]). [`PipelineCache::get_or_create`] does this for every
    /// pipeline it creates. Worker thread; blocking.
    ///
    /// # Errors
    /// [`GpuValidationError`] when wgpu rejects the warm-up (the pipeline stays valid).
    pub fn warm(&self, ctx: &GpuContext) -> Result<(), GpuValidationError> {
        let mut w = Warmup::new(ctx);
        self.record_warm(&mut w, &[])?;
        w.run()
    }

    /// Records one `1 × 1 × 1` dispatch into `w` with scratch bindings, except group 2's
    /// `io_textures` (live sampled texture views and samplers of one bind site, see
    /// [`WarmGroup::bound`]). Build side.
    ///
    /// # Errors
    /// [`GpuValidationError::Layout`] for a binding the warm-up cannot fake or a live entry
    /// that is not a sampled texture view or sampler.
    pub fn record_warm(
        &self,
        w: &mut Warmup<'_>,
        io_textures: &[wgpu::BindGroupEntry<'_>],
    ) -> Result<(), GpuValidationError> {
        let entries: [Vec<wgpu::BindGroupLayoutEntry>; 3] = std::array::from_fn(|g| {
            self.reflection.groups[g]
                .iter()
                .map(|b| wgpu::BindGroupLayoutEntry {
                    binding: b.binding,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: match b.kind.layout_type() {
                        // The shader's own minimum (fixed-size arrays and structs).
                        wgpu::BindingType::Buffer {
                            ty,
                            has_dynamic_offset,
                            min_binding_size,
                        } => wgpu::BindingType::Buffer {
                            ty,
                            has_dynamic_offset,
                            min_binding_size: min_binding_size
                                .or(wgpu::BufferSize::new(b.min_size)),
                        },
                        other => other,
                    },
                    count: None,
                })
                .collect()
        });
        let groups = [
            WarmGroup::scratch(&self.uniform_layout, &entries[0]),
            WarmGroup::scratch(&self.pixel_layout, &entries[1]),
            WarmGroup {
                layout: &self.io_layout,
                entries: &entries[2],
                bound: io_textures,
            },
        ];
        w.compute(&self.pipeline, &groups)
    }

    /// Compiles `kernel` on `device` without caching (Worker thread; blocking).
    ///
    /// # Errors
    /// [`GpuValidationError`].
    pub fn create(
        device: &wgpu::Device,
        kernel: &WgslKernel,
        caps: &EngineCaps,
    ) -> Result<Self, GpuValidationError> {
        let gpu = caps.gpu;
        let reflection = reflect(
            kernel,
            gpu.map(|g| g.max_storage_buffers_per_stage),
            gpu.is_some_and(|g| g.shader_f16),
        )?;
        let key = PipelineKey::of(kernel, caps);
        let label = format!("lux.kernel.{}", hex8(&key));
        scope::capture(device, || {
            let layouts: [wgpu::BindGroupLayout; 3] = std::array::from_fn(|g| {
                let entries: Vec<wgpu::BindGroupLayoutEntry> = reflection.groups[g]
                    .iter()
                    .map(|b| wgpu::BindGroupLayoutEntry {
                        binding: b.binding,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: b.kind.layout_type(),
                        count: None,
                    })
                    .collect();
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some(&label),
                    entries: &entries,
                })
            });
            let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(&label),
                bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&label),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(&kernel.source)),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(&label),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(kernel.entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            (layouts, pipeline)
        })
        .map(
            |([uniform_layout, pixel_layout, io_layout], pipeline)| Self {
                pipeline,
                io_layout,
                uniform_layout,
                pixel_layout,
                workgroup: reflection.workgroup,
                reflection,
                key,
            },
        )
    }
}

fn hex8(key: &PipelineKey) -> String {
    key.0[..4].iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug)]
struct Entry {
    kernel: Arc<CompiledKernel>,
    last_used: u64,
}

#[derive(Debug, Default)]
struct Inner {
    /// Device the entries belong to; a different device (after loss) flushes the cache.
    device: Option<wgpu::Device>,
    entries: HashMap<PipelineKey, Entry>,
}

/// Counters of a [`PipelineCache`] (tests and `doctor`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PipelineCacheStats {
    /// Lookups served from the cache.
    pub hits: u64,
    /// Pipelines created.
    pub misses: u64,
    /// Entries currently held.
    pub entries: usize,
}

/// Pipeline cache shared by compile jobs (internally synchronized; Control/Worker side only).
///
/// Generations: every [`trim`](Self::trim) closes one compile generation. Entries stamped by a
/// lookup in the last `keep_epochs` generations survive the trim.
#[derive(Debug, Default)]
pub struct PipelineCache {
    inner: Mutex<Inner>,
    generation: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl PipelineCache {
    /// Empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves the map consistent (single inserts/removes).
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Get or create the pipeline for `kernel`. A created pipeline is executed once with
    /// scratch bindings before it is returned ([`CompiledKernel::warm`]), so the driver's
    /// first-use work never lands on Render.
    ///
    /// # Errors
    /// [`GpuValidationError`] (reported as `E0701` via the kernel's source map).
    pub fn get_or_create(
        &self,
        ctx: &GpuContext,
        kernel: &WgslKernel,
        caps: &EngineCaps,
    ) -> Result<Arc<CompiledKernel>, GpuValidationError> {
        let device = &ctx.device;
        let key = PipelineKey::of(kernel, caps);
        let generation = self.generation.load(Ordering::Relaxed);
        {
            let mut inner = self.lock();
            if inner.device.as_ref() != Some(device) {
                inner.entries.clear();
                inner.device = Some(device.clone());
            }
            if let Some(e) = inner.entries.get_mut(&key) {
                e.last_used = generation;
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(Arc::clone(&e.kernel));
            }
        }
        // Create (and warm) outside the lock: other Workers keep using the cache meanwhile.
        let created = CompiledKernel::create(device, kernel, caps)?;
        // A failed warm-up is counted on the context (`warm_stats`); the pipeline stays valid.
        let _ = created.warm(ctx);
        let created = Arc::new(created);
        self.misses.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.lock();
        if inner.device.as_ref() != Some(device) {
            // The device changed while we compiled: do not mix devices in the map.
            return Ok(created);
        }
        let e = inner.entries.entry(key).or_insert(Entry {
            kernel: created,
            last_used: generation,
        });
        e.last_used = generation;
        Ok(Arc::clone(&e.kernel))
    }

    /// Drop entries unused by the last `keep_epochs` compiles, then start a new generation.
    /// Call once per published compile (Control/Compiler). Dropped pipelines stay alive while a
    /// running program still holds its `Arc`.
    pub fn trim(&self, keep_epochs: u32) {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed);
        let keep = u64::from(keep_epochs.max(1));
        self.lock()
            .entries
            .retain(|_, e| e.last_used.saturating_add(keep) > generation);
    }

    /// Drops everything (device loss).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.device = None;
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> PipelineCacheStats {
        PipelineCacheStats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            entries: self.lock().entries.len(),
        }
    }
}
