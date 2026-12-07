//! Per-tick command encoding (02 §6.12 step 6). Render owns one [`FrameEncoder`] per tick:
//! every graph's `GpuKernel`/`GpuPass` steps, then the mixer's GPU ops (05 §4.5), then the
//! master epilogue and the output download are recorded into it and submitted **once**.
//! `submit` never waits; readbacks are mapped asynchronously and consumed next tick.
//!
//! Every wgpu call here runs inside a [`DriverScope`](super::rt::DriverScope): the encoder,
//! pass objects and the submission are wgpu heap objects, counted separately from our code by
//! the GPU allocation measurement (M1d-interfaces §9).

use super::pipeline::CompiledKernel;
use super::rt::driver;

/// Something that records compute work for a tick (graph executor, mixer, master epilogue).
pub trait GpuRecorder {
    /// Record this frame's passes.
    fn record(&mut self, enc: &mut FrameEncoder<'_>);
}

/// The tick's encoder.
#[derive(Debug)]
pub struct FrameEncoder<'a> {
    /// Device.
    pub device: &'a wgpu::Device,
    /// Encoder.
    pub encoder: wgpu::CommandEncoder,
    /// Dispatches recorded so far this tick.
    pub dispatches: u32,
}

/// Workgroups needed for `invocations` threads with groups of `size`.
#[inline]
#[must_use]
pub fn workgroups(invocations: u32, size: u32) -> u32 {
    invocations.div_ceil(size.max(1))
}

impl<'a> FrameEncoder<'a> {
    /// Starts the tick's encoder.
    #[must_use]
    pub fn new(device: &'a wgpu::Device) -> Self {
        let encoder = driver(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lux.frame"),
            })
        });
        Self {
            device,
            encoder,
            dispatches: 0,
        }
    }

    /// Dispatch `kernel` with groups `[uniforms, pixels, io]` over `invocations` (1-D) or
    /// `w × h` (2-D) threads. No allocation besides wgpu's own pass objects. A zero-sized
    /// dispatch records nothing.
    pub fn dispatch(
        &mut self,
        kernel: &CompiledKernel,
        groups: [&wgpu::BindGroup; 3],
        invocations: [u32; 2],
    ) {
        let x = workgroups(invocations[0], kernel.workgroup[0]);
        let y = workgroups(invocations[1].max(1), kernel.workgroup[1]);
        if x == 0 || y == 0 {
            return;
        }
        driver(|| {
            let mut pass = self
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: None,
                });
            pass.set_pipeline(&kernel.pipeline);
            for (i, g) in groups.into_iter().enumerate() {
                pass.set_bind_group(i as u32, g, &[]);
            }
            pass.dispatch_workgroups(x, y, 1);
        });
        self.dispatches += 1;
    }

    /// Dispatch a built-in pipeline with one bind group (group 0) over `groups` workgroups
    /// (`[x, y]`). Nothing is recorded for an empty dispatch.
    pub fn dispatch_system(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        groups: [u32; 2],
    ) {
        if groups[0] == 0 || groups[1] == 0 {
            return;
        }
        driver(|| {
            let mut pass = self
                .encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: None,
                });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(groups[0], groups[1], 1);
        });
        self.dispatches += 1;
    }

    /// Clears a whole buffer to zero (`PlanStep::Clear`, transparent black for frames).
    pub fn clear_buffer(&mut self, buffer: &wgpu::Buffer) {
        driver(|| self.encoder.clear_buffer(buffer, 0, None));
    }

    /// Copies `bytes` from the start of `src` to the start of `dst`.
    pub fn copy_buffer(&mut self, src: &wgpu::Buffer, dst: &wgpu::Buffer, bytes: u64) {
        let bytes = bytes.min(src.size()).min(dst.size()) / wgpu::COPY_BUFFER_ALIGNMENT
            * wgpu::COPY_BUFFER_ALIGNMENT;
        if bytes > 0 {
            driver(|| self.encoder.copy_buffer_to_buffer(src, 0, dst, 0, bytes));
        }
    }

    /// Finish and submit; pending `map_buffer_on_submit` readbacks start now; non-blocking
    /// `poll` drives callbacks of earlier ticks. Never waits.
    pub fn submit(self, queue: &wgpu::Queue) {
        let device = self.device;
        let encoder = self.encoder;
        driver(|| {
            queue.submit(Some(encoder.finish()));
            // Errors here mean the device is lost; the lost callback reports that.
            let _ = device.poll(wgpu::PollType::Poll);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::workgroups;

    #[test]
    fn workgroup_rounding() {
        assert_eq!(workgroups(0, 256), 0);
        assert_eq!(workgroups(1, 256), 1);
        assert_eq!(workgroups(256, 256), 1);
        assert_eq!(workgroups(257, 256), 2);
        assert_eq!(workgroups(10, 0), 10);
    }
}
