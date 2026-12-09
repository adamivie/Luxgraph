//! Buffer clears and copies as compute dispatches in the tick's shared compute pass.
//!
//! `CommandEncoder::clear_buffer` / `copy_buffer_to_buffer` end the open compute pass and open
//! a blit encoder; the next dispatch opens a new compute pass. On the macOS runner's
//! paravirtual GPU every encoder has a fixed cost (docs/dev/PERF.md, `--adapter-profile`), and
//! a 1 M-pixel tick alternated compute and blit encoders about ten times. A [`BufferOps`]
//! attached to the [`FrameEncoder`](super::FrameEncoder) records the clears and copies of
//! storage buffers as kernels in the shared pass instead: the bytes written are the same (a
//! copy moves words bit for bit, a clear writes zero words), only the encoder differs. Buffers
//! that are not storage buffers (readback staging), too large for one storage binding, or a
//! copy onto itself keep the blit path.
//!
//! Bind groups are cached per (buffer, buffer, bytes) for the owner's lifetime (one show):
//! the first tick that clears or copies a pair creates its group, later ticks only look it
//! up. The cache is preallocated, so a steady-state tick allocates nothing in our code.

use std::sync::Arc;

use super::device::GpuContext;
use super::rt::driver;
use super::scope::{self, GpuValidationError};

/// Threads per workgroup of both kernels.
const WORKGROUP: u32 = 256;
/// Most workgroups of one dispatch; larger buffers are covered by a grid-stride loop.
const MAX_GROUPS: u32 = 1024;
/// Cached bind groups reserved up front (a show uses a few dozen).
const CACHE: usize = 256;

const CLEAR_WGSL: &str = r"
@group(0) @binding(0) var<storage, read_write> dst: array<u32>;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) ng: vec3<u32>) {
    let n = arrayLength(&dst);
    let stride = ng.x * 256u;
    for (var i = gid.x; i < n; i = i + stride) {
        dst[i] = 0u;
    }
}
";

const COPY_WGSL: &str = r"
@group(0) @binding(0) var<storage, read> src: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>, @builtin(num_workgroups) ng: vec3<u32>) {
    let n = arrayLength(&dst);
    let stride = ng.x * 256u;
    for (var i = gid.x; i < n; i = i + stride) {
        dst[i] = src[i];
    }
}
";

/// The two kernels on one device ([`GpuContext::pipelines`]).
#[derive(Debug)]
pub struct BufferPipelines {
    clear: wgpu::ComputePipeline,
    copy: wgpu::ComputePipeline,
    clear_layout: wgpu::BindGroupLayout,
    copy_layout: wgpu::BindGroupLayout,
    max_binding: u64,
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

fn pipeline(
    device: &wgpu::Device,
    src: &str,
    entries: &[wgpu::BindGroupLayoutEntry],
    label: &str,
) -> (wgpu::ComputePipeline, wgpu::BindGroupLayout) {
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries,
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let p = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: Some(&pl),
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });
    (p, layout)
}

impl BufferPipelines {
    /// The device's kernels, created (and executed once) on first use. Blocking: call off
    /// Render.
    ///
    /// # Errors
    /// [`GpuValidationError`] when the device rejects a kernel.
    pub fn shared(ctx: &GpuContext) -> Result<Arc<Self>, GpuValidationError> {
        ctx.pipelines(Self::new)
    }

    fn new(ctx: &GpuContext) -> Result<Self, GpuValidationError> {
        let device = &ctx.device;
        let ((clear, clear_layout), (copy, copy_layout)) = scope::capture(device, || {
            (
                pipeline(device, CLEAR_WGSL, &[storage(0, false)], "lux.sys.clear"),
                pipeline(
                    device,
                    COPY_WGSL,
                    &[storage(0, true), storage(1, false)],
                    "lux.sys.copy",
                ),
            )
        })?;
        let me = Self {
            clear,
            copy,
            clear_layout,
            copy_layout,
            max_binding: device.limits().max_storage_buffer_binding_size,
        };
        // Executed once here, so the first use on Render finds both kernels compiled.
        scope::capture(device, || {
            let usage = wgpu::BufferUsages::STORAGE;
            let a = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.sys.copy.warm"),
                size: 16,
                usage,
                mapped_at_creation: false,
            });
            let b = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("lux.sys.copy.warm"),
                size: 16,
                usage,
                mapped_at_creation: false,
            });
            let mut ops = BufferOps::with_capacity(Arc::new(me.clone_handles()), 2);
            let mut enc = super::FrameEncoder::new(device).with_buffer_ops(&mut ops);
            enc.clear_buffer(&a);
            enc.copy_buffer(&a, &b, 16);
            enc.submit(&ctx.queue);
        })?;
        Ok(me)
    }

    fn clone_handles(&self) -> Self {
        Self {
            clear: self.clear.clone(),
            copy: self.copy.clone(),
            clear_layout: self.clear_layout.clone(),
            copy_layout: self.copy_layout.clone(),
            max_binding: self.max_binding,
        }
    }
}

/// One cached bind group: the destination, the copy source (`None`: a clear) and the bytes.
#[derive(Debug)]
struct Entry {
    dst: wgpu::Buffer,
    src: Option<wgpu::Buffer>,
    bytes: u64,
    group: wgpu::BindGroup,
}

/// Clears and copies as compute dispatches, with their bind groups cached (see the module
/// docs). One per show; attach it with [`FrameEncoder::with_buffer_ops`](super::FrameEncoder).
#[derive(Debug)]
pub struct BufferOps {
    pipes: Arc<BufferPipelines>,
    cache: Vec<Entry>,
}

impl BufferOps {
    /// An empty cache on `pipes`.
    #[must_use]
    pub fn new(pipes: Arc<BufferPipelines>) -> Self {
        Self::with_capacity(pipes, CACHE)
    }

    fn with_capacity(pipes: Arc<BufferPipelines>, n: usize) -> Self {
        Self {
            pipes,
            cache: Vec::with_capacity(n),
        }
    }

    /// Whether `buffer` can be bound whole (`bytes` of it) as a storage buffer here.
    fn bindable(&self, buffer: &wgpu::Buffer, bytes: u64) -> bool {
        buffer.usage().contains(wgpu::BufferUsages::STORAGE)
            && bytes > 0
            && bytes.is_multiple_of(4)
            && bytes <= self.pipes.max_binding
    }

    /// The pipeline, bind group and workgroups that clear `dst` (`None`: use the blit path).
    pub(super) fn clear(
        &mut self,
        device: &wgpu::Device,
        dst: &wgpu::Buffer,
    ) -> Option<(&wgpu::ComputePipeline, &wgpu::BindGroup, u32)> {
        let bytes = dst.size();
        if !self.bindable(dst, bytes) {
            return None;
        }
        let at = self.find(dst, None, bytes, device)?;
        let group = &self.cache.get(at)?.group;
        Some((&self.pipes.clear, group, groups(bytes)))
    }

    /// The pipeline, bind group and workgroups that copy the first `bytes` of `src` to `dst`
    /// (`None`: use the blit path).
    pub(super) fn copy(
        &mut self,
        device: &wgpu::Device,
        src: &wgpu::Buffer,
        dst: &wgpu::Buffer,
        bytes: u64,
    ) -> Option<(&wgpu::ComputePipeline, &wgpu::BindGroup, u32)> {
        if src == dst || !self.bindable(src, bytes) || !self.bindable(dst, bytes) {
            return None;
        }
        let at = self.find(dst, Some(src), bytes, device)?;
        let group = &self.cache.get(at)?.group;
        Some((&self.pipes.copy, group, groups(bytes)))
    }

    /// Index of the cached group, created on a miss (`None` when the cache is full: blit).
    fn find(
        &mut self,
        dst: &wgpu::Buffer,
        src: Option<&wgpu::Buffer>,
        bytes: u64,
        device: &wgpu::Device,
    ) -> Option<usize> {
        if let Some(at) = self
            .cache
            .iter()
            .position(|e| e.bytes == bytes && &e.dst == dst && e.src.as_ref() == src)
        {
            return Some(at);
        }
        if self.cache.len() == self.cache.capacity() {
            return None;
        }
        let size = wgpu::BufferSize::new(bytes)?;
        fn range(
            b: &wgpu::Buffer,
            binding: u32,
            size: wgpu::BufferSize,
        ) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: b,
                    offset: 0,
                    size: Some(size),
                }),
            }
        }
        let group = driver(|| match src {
            None => device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.sys.clear"),
                layout: &self.pipes.clear_layout,
                entries: &[range(dst, 0, size)],
            }),
            Some(s) => device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.sys.copy"),
                layout: &self.pipes.copy_layout,
                entries: &[range(s, 0, size), range(dst, 1, size)],
            }),
        });
        let entry = driver(|| Entry {
            dst: dst.clone(),
            src: src.cloned(),
            bytes,
            group,
        });
        self.cache.push(entry);
        Some(self.cache.len() - 1)
    }
}

/// Workgroups for `bytes` (one word per thread, at most [`MAX_GROUPS`]; the kernels loop).
fn groups(bytes: u64) -> u32 {
    let words = bytes / 4;
    u32::try_from(words.div_ceil(u64::from(WORKGROUP)))
        .unwrap_or(MAX_GROUPS)
        .clamp(1, MAX_GROUPS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::frame::map_read_blocking;
    use crate::gpu::testenv::gpu_or_skip;

    fn buffer(ctx: &GpuContext, words: &[u32], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        ctx.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: &bytes,
                usage,
            })
    }

    fn read(ctx: &GpuContext, b: &wgpu::Buffer) -> Vec<u32> {
        let staging = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: b.size(),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        enc.copy_buffer_to_buffer(b, 0, &staging, 0, b.size());
        ctx.queue.submit(Some(enc.finish()));
        let bytes = map_read_blocking(&ctx.device, &staging).expect("map");
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    }

    #[test]
    fn compute_clears_and_copies_match_the_blit_path() {
        let Some(ctx) = gpu_or_skip("buffer_ops::compute_clears_and_copies_match_the_blit_path")
        else {
            return;
        };
        let pipes = BufferPipelines::shared(&ctx).expect("pipelines");
        let usage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST;
        // More words than one dispatch covers (1024 groups × 256), so the loop runs.
        let n = 1024 * 256 * 2 + 37;
        let words: Vec<u32> = (0..n as u32)
            .map(|i| i.wrapping_mul(2_654_435_761))
            .collect();
        let src = buffer(&ctx, &words, usage);
        let ones = vec![u32::MAX; n];
        let (copied, cleared, partial) = (
            buffer(&ctx, &ones, usage),
            buffer(&ctx, &ones, usage),
            buffer(&ctx, &ones, usage),
        );
        let mut ops = BufferOps::new(pipes);
        for _ in 0..2 {
            // Twice: the second tick hits the cache.
            let mut enc = crate::gpu::FrameEncoder::new(&ctx.device).with_buffer_ops(&mut ops);
            enc.copy_buffer(&src, &copied, src.size());
            enc.clear_buffer(&cleared);
            enc.copy_buffer(&src, &partial, 4 * 1000);
            assert_eq!(enc.passes, 1, "one compute pass, no blit encoder");
            assert_eq!(enc.dispatches, 3);
            enc.submit(&ctx.queue);
        }
        assert_eq!(ops.cache.len(), 3);
        assert_eq!(read(&ctx, &copied), words);
        assert!(read(&ctx, &cleared).iter().all(|&w| w == 0));
        let p = read(&ctx, &partial);
        assert_eq!(&p[..1000], &words[..1000]);
        assert!(p[1000..].iter().all(|&w| w == u32::MAX));
    }

    #[test]
    fn non_storage_buffers_keep_the_blit_path() {
        let Some(ctx) = gpu_or_skip("buffer_ops::non_storage_buffers_keep_the_blit_path") else {
            return;
        };
        let pipes = BufferPipelines::shared(&ctx).expect("pipelines");
        let src = buffer(
            &ctx,
            &[1, 2, 3, 4],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let dst = buffer(
            &ctx,
            &[0; 4],
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
        );
        let mut ops = BufferOps::new(pipes);
        let mut enc = crate::gpu::FrameEncoder::new(&ctx.device).with_buffer_ops(&mut ops);
        enc.copy_buffer(&src, &dst, 16);
        assert_eq!(enc.dispatches, 0);
        enc.submit(&ctx.queue);
        assert_eq!(read(&ctx, &dst), [1, 2, 3, 4]);
    }
}
