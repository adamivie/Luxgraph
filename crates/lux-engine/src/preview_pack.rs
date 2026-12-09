//! GPU-packed master preview: the master `pixels` stream's wire bytes (`rgb8` / `rgb565`,
//! a decimated window of the PixelTable) packed on the GPU from the final master frame, so
//! Render never downloads, unpacks or copies the f32 master for a preview (PERF.md §4).
//!
//! The CPU path ([`lux_api::stream::pixels::convert`] on the Preview thread) stays the
//! reference: the kernel produces the same bytes for the same master, bit for bit. The master
//! planes are `pack2x16float` words; the kernel widens each half to `f32` exactly in integer
//! arithmetic (subnormals included, never through `unpack2x16float`, which a driver may flush),
//! adds white to each colour channel (one correctly rounded `f32` add, like the CPU), and
//! finds the sRGB code by comparing against [`srgb8_thresholds`] (exact comparisons; the CPU
//! table's `v · 4095 + 0.5` could be fused into one rounding by a GPU compiler). Non-finite
//! sums are code 0, as on the CPU.
//!
//! [`PreviewPack`] belongs to one epoch's GPU half: built on the compile side with the
//! mixer's output frame, it records one dispatch and one copy into a small readback slot of
//! its own [`ReadbackRing`] on the ticks the preview is due, and hands Render the newest
//! completed bytes (never waits). Nothing on Render allocates: the uniform goes through an
//! [`UploadBelt`] when the layout changes, the ring and the scratch are preallocated.
//!
//! [`srgb8_thresholds`]: lux_api::stream::pixels::srgb8_thresholds

use std::sync::Arc;

use lux_api::stream::pixels::{PixelFormat, PixelsSubHeader, srgb8_thresholds};
use lux_core::{Epoch, FrameIndex, MonoNs};
use lux_render::gpu::scope::{self, GpuValidationError};
use lux_render::gpu::{
    FrameEncoder, GpuContext, GpuFrame, ReadbackRing, UploadBelt, WarmGroup, Warmup,
};

/// Workgroup size of the pack kernel (one invocation per output word).
pub const PACK_WORKGROUP: u32 = 64;

/// WGSL of the pack kernel.
pub const PACK_WGSL: &str = r"
struct PackU { first: u32, count: u32, decimate: u32, format: u32, words: u32, row_stride: u32, p0: u32, p1: u32 }
@group(0) @binding(0) var<uniform> u: PackU;
@group(0) @binding(1) var<storage, read> thresholds: array<f32, 256>;
@group(0) @binding(2) var<storage, read> rgbw: array<vec2<u32>>;
@group(0) @binding(3) var<storage, read_write> out: array<u32>;

// binary16 bits (low 16) → f32, exactly; the caller has excluded Inf / NaN.
fn widen(h: u32) -> f32 {
    let e = (h >> 10u) & 31u;
    let m = h & 1023u;
    var mag: f32;
    if (e == 0u) {
        mag = f32(m) * 5.9604644775390625e-8; // m · 2^-24, exact
    } else {
        mag = bitcast<f32>(((e + 112u) << 23u) | (m << 13u));
    }
    if ((h & 32768u) != 0u) { mag = -mag; }
    return mag;
}

fn finite(h: u32) -> bool { return ((h >> 10u) & 31u) != 31u; }

// linear_to_srgb8(c + w): the largest k with thresholds[k] <= v (0 for non-finite).
fn code(c: u32, w: u32) -> u32 {
    if (!finite(c) || !finite(w)) { return 0u; }
    let v = widen(c) + widen(w);
    var k = 0u;
    var bit = 128u;
    loop {
        if (bit == 0u) { break; }
        if (thresholds[k + bit] <= v) { k = k + bit; }
        bit = bit >> 1u;
    }
    return k;
}

fn rgb(p: u32) -> vec3<u32> {
    let i = u.first + p * u.decimate;
    if (i >= arrayLength(&rgbw)) { return vec3<u32>(0u); }
    let px = rgbw[i];
    let w = px.y >> 16u;
    return vec3<u32>(code(px.x & 65535u, w), code(px.x >> 16u, w), code(px.y & 65535u, w));
}

fn rgb565(p: u32) -> u32 {
    let c = rgb(p);
    return ((c.x >> 3u) << 11u) | ((c.y >> 2u) << 5u) | (c.z >> 3u);
}

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let j = gid.x + gid.y * u.row_stride;
    if (j >= u.words || j >= arrayLength(&out)) { return; }
    var word = 0u;
    if (u.format == 2u) {
        let p = 2u * j;
        word = rgb565(p);
        if (p + 1u < u.count) { word = word | (rgb565(p + 1u) << 16u); }
    } else {
        let bytes = u.count * 3u;
        for (var k = 0u; k < 4u; k = k + 1u) {
            let b = 4u * j + k;
            if (b >= bytes) { break; }
            let c = rgb(b / 3u);
            let ch = b % 3u;
            var v = c.x;
            if (ch == 1u) { v = c.y; } else if (ch == 2u) { v = c.z; }
            word = word | (v << (8u * k));
        }
    }
    out[j] = word;
}
";

/// The pack kernel on one device: created and warmed once ([`GpuContext::pipelines`]).
#[derive(Debug)]
pub struct PackPipeline {
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    /// [`srgb8_thresholds`] (read-only storage, 256 `f32`).
    thresholds: wgpu::Buffer,
}

fn entries() -> [wgpu::BindGroupLayoutEntry; 4] {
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

impl PackPipeline {
    /// The device's pipeline, created and warmed on first use (compile side; blocking then).
    ///
    /// # Errors
    /// [`GpuValidationError`] when the kernel does not compile on this device.
    pub fn shared(ctx: &GpuContext) -> Result<Arc<Self>, GpuValidationError> {
        ctx.pipelines(Self::new)
    }

    fn new(ctx: &GpuContext) -> Result<Self, GpuValidationError> {
        let device = &ctx.device;
        let entries = entries();
        let (pipeline, layout, thresholds) = scope::capture(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("lux.preview.pack"),
                source: wgpu::ShaderSource::Wgsl(PACK_WGSL.into()),
            });
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("lux.preview.pack"),
                entries: &entries,
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("lux.preview.pack"),
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("lux.preview.pack"),
                layout: Some(&pl),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
            let bytes: Vec<u8> = srgb8_thresholds()
                .iter()
                .flat_map(|t| t.to_le_bytes())
                .collect();
            let thresholds = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.preview.srgb_thresholds"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            ctx.queue.write_buffer(&thresholds, 0, &bytes);
            (pipeline, layout, thresholds)
        })?;
        // Executed once with scratch bindings (zero words: returns at once); a failed warm-up
        // is counted on the context and leaves the pipeline valid.
        let mut w = Warmup::new(ctx);
        if w.compute(&pipeline, &[WarmGroup::scratch(&layout, &entries)])
            .is_ok()
        {
            let _ = w.run();
        }
        Ok(Self {
            pipeline,
            layout,
            thresholds,
        })
    }
}

/// What the packer produces: a [`PixelsSubHeader`] layout ([`convert_layout`] of the master's
/// pixel count and the stream's window), `rgb8` or `rgb565`.
///
/// [`convert_layout`]: lux_api::stream::pixels::convert_layout
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PackLayout {
    /// First pixel.
    pub first: u32,
    /// Pixels packed.
    pub count: u32,
    /// Every `decimate`-th pixel (≥ 1).
    pub decimate: u16,
    /// `Rgb8` or `Rgb565`.
    pub format: PixelFormat,
}

impl PackLayout {
    /// The layout of `sub` when the kernel can pack it (`rgb8` / `rgb565`).
    #[must_use]
    pub fn of(sub: &PixelsSubHeader) -> Option<Self> {
        matches!(sub.format, PixelFormat::Rgb8 | PixelFormat::Rgb565).then_some(Self {
            first: sub.first_pixel,
            count: sub.count,
            decimate: sub.decimate.max(1),
            format: sub.format,
        })
    }

    /// Wire bytes of one frame.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.count as usize * self.format.bytes_per_pixel()
    }

    fn words(&self) -> u32 {
        u32::try_from(self.bytes().div_ceil(4)).unwrap_or(u32::MAX)
    }
}

/// A packed frame delivered by [`PreviewPack::take`].
#[derive(Debug)]
pub struct Packed<'a> {
    /// Layout of `bytes`.
    pub layout: PackLayout,
    /// The frame it was packed from.
    pub frame: FrameIndex,
    /// That frame's time.
    pub frame_time: MonoNs,
    /// Wire bytes (`layout.bytes()`).
    pub bytes: &'a [u8],
}

/// Issue numbers remembered per ring entry (more than the ring's depth).
const META: usize = 16;

/// The master preview packer of one epoch (see the module docs).
#[derive(Debug)]
pub struct PreviewPack {
    pipes: Arc<PackPipeline>,
    group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    out: wgpu::Buffer,
    belt: UploadBelt,
    ring: ReadbackRing,
    scratch: Box<[u8]>,
    uniform_bytes: [u8; 32],
    /// Layout of the uniform as uploaded, and its generation (the ring's tag: downloads of an
    /// older layout are discarded).
    layout: Option<PackLayout>,
    generation: u64,
    groups: [u32; 2],
    meta: [(u64, PackLayout, FrameIndex, MonoNs); META],
    delivered: u64,
    /// Delivered by [`PreviewPack::poll`], not taken yet.
    ready: Option<(PackLayout, FrameIndex, MonoNs)>,
    max_x: u32,
    capacity: usize,
}

impl PreviewPack {
    /// Builds the packer of `master` (the mixer's output frame) for frames of up to `pixels`
    /// pixels (compile side).
    ///
    /// # Errors
    /// [`GpuValidationError`] if the device rejects the kernel or a resource.
    pub fn new(
        ctx: &Arc<GpuContext>,
        master: &GpuFrame,
        pixels: u32,
    ) -> Result<Self, GpuValidationError> {
        let pipes = PackPipeline::shared(ctx)?;
        let device = &ctx.device;
        // rgb8 is the widest packed format.
        let capacity = (pixels as usize).max(1) * 3;
        let out_bytes = (capacity as u64).next_multiple_of(4);
        let (uniform, out, group) = scope::capture(device, || {
            let uniform = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.preview.pack.u"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let out = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.preview.pack.out"),
                size: out_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.preview.pack"),
                layout: &pipes.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: pipes.thresholds.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: master.rgbw.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: out.as_entire_binding(),
                    },
                ],
            });
            (uniform, out, group)
        })?;
        let ring = ReadbackRing::new(device, out_bytes);
        let zero = PackLayout {
            first: 0,
            count: 0,
            decimate: 1,
            format: PixelFormat::Rgb8,
        };
        Ok(Self {
            pipes,
            group,
            uniform,
            out,
            belt: UploadBelt::new(device, UploadBelt::footprint(32), 1),
            ring,
            scratch: vec![0u8; out_bytes as usize].into_boxed_slice(),
            uniform_bytes: [0; 32],
            layout: None,
            generation: 0,
            groups: [0, 0],
            meta: [(0, zero, FrameIndex(0), MonoNs(0)); META],
            delivered: 0,
            ready: None,
            max_x: ctx.caps.max_workgroups_per_dimension.max(1),
            capacity,
        })
    }

    /// Largest frame (bytes) this packer can produce.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Records the pack of the master as `layout` (after the master is final) and its
    /// download, for frame `frame` at `frame_time`. Returns `false` when nothing was recorded
    /// (a layout larger than the capacity, or no readback slot free: every one in flight or
    /// holding a pack not taken yet).
    /// RT-safe: no allocation in our code, nothing waits.
    pub fn record(
        &mut self,
        enc: &mut FrameEncoder<'_>,
        queue: &wgpu::Queue,
        layout: PackLayout,
        frame: FrameIndex,
        frame_time: MonoNs,
    ) -> bool {
        if layout.bytes() > self.capacity || layout.count == 0 || !self.ring.has_free() {
            return false;
        }
        if self.layout != Some(layout) {
            let words = layout.words();
            let total = words.div_ceil(PACK_WORKGROUP);
            let x = total.clamp(1, self.max_x);
            let y = total.div_ceil(x).max(1);
            let row_stride = x.saturating_mul(PACK_WORKGROUP);
            let format = match layout.format {
                PixelFormat::Rgb565 => 2u32,
                _ => 1,
            };
            let params = [
                layout.first,
                layout.count,
                u32::from(layout.decimate),
                format,
                words,
                row_stride,
                0,
                0,
            ];
            for (dst, w) in self
                .uniform_bytes
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(params)
            {
                *dst = w.to_le_bytes();
            }
            self.belt.begin();
            self.belt.stage(queue, &self.uniform, &self.uniform_bytes);
            self.belt.end(enc.encoder());
            self.groups = [x, y];
            self.layout = Some(layout);
            self.generation += 1;
        }
        enc.dispatch_system(&self.pipes.pipeline, &self.group, self.groups);
        let len = u64::from(layout.words()) * 4;
        let tag = Epoch(self.generation);
        if !self.ring.issue_len(enc.encoder(), &self.out, len, tag) {
            return false;
        }
        let seq = self.ring.last_seq();
        if let Some(m) = self.meta.get_mut((seq % META as u64) as usize) {
            *m = (seq, layout, frame, frame_time);
        }
        true
    }

    /// Copies the newest completed pack not delivered yet out of its staging buffer (older
    /// ones are discarded); [`take`](Self::take) then returns it. Never waits. Returns the
    /// host time of the copy and the unmap, `[copy, unmap]` ns (zero when nothing was
    /// delivered). RT-safe.
    pub fn poll(&mut self) -> [u32; 2] {
        let Some(layout) = self.layout else {
            return [0, 0];
        };
        let n = layout.bytes().min(self.scratch.len());
        let copy = n.next_multiple_of(4).min(self.scratch.len());
        let Some(seq) =
            self.ring
                .try_consume_upto(Epoch(self.generation), u64::MAX, &mut self.scratch[..copy])
        else {
            return [0, 0];
        };
        let spent = self.ring.last_consume_ns();
        if seq <= self.delivered {
            return spent;
        }
        self.delivered = seq;
        self.ready = match self.meta.get((seq % META as u64) as usize) {
            Some(&(s, l, frame, frame_time)) if s == seq && l == layout => {
                Some((layout, frame, frame_time))
            }
            _ => None,
        };
        spent
    }

    /// The pack [`poll`](Self::poll) delivered, once. RT-safe.
    pub fn take(&mut self) -> Option<Packed<'_>> {
        let (layout, frame, frame_time) = self.ready.take()?;
        let n = layout.bytes().min(self.scratch.len());
        Some(Packed {
            layout,
            frame,
            frame_time,
            bytes: &self.scratch[..n],
        })
    }
}
