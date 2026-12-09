//! Per-tick command encoding (02 §6.12 step 6). Render owns one [`FrameEncoder`] per tick:
//! every graph's `GpuKernel`/`GpuPass` steps, then the mixer's GPU ops (05 §4.5), then the
//! master epilogue and the output download are recorded into it and submitted **once**.
//! `submit` never waits; readbacks are mapped asynchronously and consumed next tick.
//!
//! Every wgpu call here runs inside a [`DriverScope`](super::rt::DriverScope): the encoder,
//! pass objects and the submission are wgpu heap objects, counted separately from our code by
//! the GPU allocation measurement (M1d-interfaces §9).

use super::buffer_ops::BufferOps;
use super::pipeline::CompiledKernel;
use super::rt::driver;
use super::timer::{GpuTimer, UNTRACKED};

/// Something that records compute work for a tick (graph executor, mixer, master epilogue).
pub trait GpuRecorder {
    /// Record this frame's passes.
    fn record(&mut self, enc: &mut FrameEncoder<'_>);
}

/// The tick's encoder.
///
/// Untimed dispatches are recorded into one shared compute pass, kept open across consecutive
/// dispatches and ended by anything that needs the command encoder itself (a clear, a copy, a
/// readback issue, a render pass — all through [`encoder`](Self::encoder)) or by the submit.
/// wgpu tracks resource usage per dispatch inside a compute pass, so storage writes of one
/// dispatch are visible to the next exactly as across passes; what is saved is the per-pass
/// cost (on Metal one `MTLComputeCommandEncoder` per pass), which dominated the GPU frame on the
/// macOS runner's paravirtual device at 61 passes per tick. A timed tick (timestamp queries
/// armed) keeps one pass per dispatch: the timestamps are per pass.
#[derive(Debug)]
pub struct FrameEncoder<'a> {
    /// Device.
    pub device: &'a wgpu::Device,
    raw: wgpu::CommandEncoder,
    /// The open shared compute pass (untimed dispatches), if any.
    pass: Option<wgpu::ComputePass<'static>>,
    /// Dispatches recorded so far this tick.
    pub dispatches: u32,
    /// Compute passes begun so far this tick.
    pub passes: u32,
    /// Timestamp queries of this tick, when armed (M1c-C1 X5): every compute pass gets a
    /// timed pair tagged `(instance, owner)`.
    pub timer: Option<&'a mut GpuTimer>,
    /// Graph instance of the passes recorded next (`UNTRACKED` outside instances).
    pub instance: u32,
    /// Owner (node slot or `KERNEL_BIT | kernel`) of the next kernel dispatch.
    pub owner: u32,
    /// Clears and copies of storage buffers as dispatches in the shared compute pass
    /// ([`with_buffer_ops`](Self::with_buffer_ops)); `None`: blit encoder commands.
    ops: Option<&'a mut BufferOps>,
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
        Self::timed(device, None)
    }

    /// Starts the tick's encoder with timestamp queries armed by `timer` (see
    /// [`GpuTimer::begin`]); `None` records untimed passes like [`new`](Self::new).
    #[must_use]
    pub fn timed(device: &'a wgpu::Device, timer: Option<&'a mut GpuTimer>) -> Self {
        let raw = driver(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lux.frame"),
            })
        });
        Self {
            device,
            raw,
            pass: None,
            dispatches: 0,
            passes: 0,
            timer,
            instance: UNTRACKED,
            owner: UNTRACKED,
            ops: None,
        }
    }

    /// Records [`clear_buffer`](Self::clear_buffer) and [`copy_buffer`](Self::copy_buffer)
    /// of storage buffers as compute dispatches in the shared pass, through `ops` (one per
    /// show: it caches their bind groups), instead of blit commands that end the pass.
    #[must_use]
    pub fn with_buffer_ops(mut self, ops: &'a mut BufferOps) -> Self {
        self.ops = Some(ops);
        self
    }

    /// The command encoder, for work outside compute dispatches (copies, clears, readback
    /// issues, render passes). Ends the shared compute pass first.
    pub fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        if let Some(pass) = self.pass.take() {
            driver(|| drop(pass));
        }
        &mut self.raw
    }

    /// The timestamp writes for a pass of `owner` in the current instance (`None` when the
    /// tick is not timed). For passes recorded outside [`dispatch`](Self::dispatch).
    pub fn timestamp_writes(&mut self, owner: u32) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        self.timer.as_deref_mut()?.next_pass(self.instance, owner)
    }

    /// Records one dispatch of `pipeline` with `groups` bound at 0.. over `workgroups`
    /// (`[x, y, z]`, all non-zero). `owner`: the timestamp tag in a timed tick (`None`: never
    /// timed). Untimed dispatches share one compute pass (see the type docs).
    pub fn dispatch_groups(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        groups: &[&wgpu::BindGroup],
        workgroups: [u32; 3],
        owner: Option<u32>,
    ) {
        if workgroups.contains(&0) {
            return;
        }
        let [x, y, z] = workgroups;
        let instance = self.instance;
        let timestamps = match (owner, self.timer.as_deref_mut()) {
            (Some(o), Some(t)) => t.next_pass(instance, o),
            _ => None,
        };
        if let Some(timestamp_writes) = timestamps {
            // Timed: a pass of its own, so its timestamps bracket this dispatch alone.
            if let Some(pass) = self.pass.take() {
                driver(|| drop(pass));
            }
            let raw = &mut self.raw;
            driver(|| {
                let mut pass = raw.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: Some(timestamp_writes),
                });
                pass.set_pipeline(pipeline);
                for (i, g) in groups.iter().enumerate() {
                    pass.set_bind_group(i as u32, *g, &[]);
                }
                pass.dispatch_workgroups(x, y, z);
            });
            self.passes += 1;
        } else {
            if self.pass.is_none() {
                let raw = &mut self.raw;
                self.pass = Some(driver(|| {
                    raw.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("lux.frame.compute"),
                        timestamp_writes: None,
                    })
                    .forget_lifetime()
                }));
                self.passes += 1;
            }
            if let Some(pass) = self.pass.as_mut() {
                driver(|| {
                    pass.set_pipeline(pipeline);
                    for (i, g) in groups.iter().enumerate() {
                        pass.set_bind_group(i as u32, *g, &[]);
                    }
                    pass.dispatch_workgroups(x, y, z);
                });
            }
        }
        self.dispatches += 1;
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
        let owner = self.owner;
        self.dispatch_groups(&kernel.pipeline, &groups, [x, y, 1], Some(owner));
    }

    /// Dispatch a built-in pipeline with one bind group (group 0) over `groups` workgroups
    /// (`[x, y]`). Nothing is recorded for an empty dispatch.
    pub fn dispatch_system(
        &mut self,
        pipeline: &wgpu::ComputePipeline,
        group: &wgpu::BindGroup,
        groups: [u32; 2],
    ) {
        self.dispatch_groups(
            pipeline,
            &[group],
            [groups[0], groups[1], 1],
            Some(UNTRACKED),
        );
    }

    /// Clears a whole buffer to zero (`PlanStep::Clear`, transparent black for frames).
    pub fn clear_buffer(&mut self, buffer: &wgpu::Buffer) {
        if let Some(ops) = self.ops.take() {
            let device = self.device;
            let done = match ops.clear(device, buffer) {
                Some((pipeline, group, n)) => {
                    self.dispatch_groups(pipeline, &[group], [n, 1, 1], None);
                    true
                }
                None => false,
            };
            self.ops = Some(ops);
            if done {
                return;
            }
        }
        let raw = self.encoder();
        driver(|| raw.clear_buffer(buffer, 0, None));
    }

    /// Copies `bytes` from the start of `src` to the start of `dst`.
    pub fn copy_buffer(&mut self, src: &wgpu::Buffer, dst: &wgpu::Buffer, bytes: u64) {
        let bytes = bytes.min(src.size()).min(dst.size()) / wgpu::COPY_BUFFER_ALIGNMENT
            * wgpu::COPY_BUFFER_ALIGNMENT;
        if bytes > 0 {
            if let Some(ops) = self.ops.take() {
                let device = self.device;
                let done = match ops.copy(device, src, dst, bytes) {
                    Some((pipeline, group, n)) => {
                        self.dispatch_groups(pipeline, &[group], [n, 1, 1], None);
                        true
                    }
                    None => false,
                };
                self.ops = Some(ops);
                if done {
                    return;
                }
            }
            let raw = self.encoder();
            driver(|| raw.copy_buffer_to_buffer(src, 0, dst, 0, bytes));
        }
    }

    /// Diagnostics (`LUX_GPU_SPLIT_PROFILE`): submits everything recorded so far as its own
    /// command buffer, waits until the GPU has finished it, and continues in a fresh command
    /// encoder. Returns the host time from that submit to its completion (`None` in a timed
    /// tick, whose timestamp queries span the one command buffer: nothing is split). Blocks:
    /// never on a measured tick.
    pub fn split(&mut self, queue: &wgpu::Queue) -> Option<std::time::Duration> {
        if self.timer.is_some() {
            return None;
        }
        if let Some(pass) = self.pass.take() {
            driver(|| drop(pass));
        }
        let device = self.device;
        let fresh = driver(|| {
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("lux.frame.split"),
            })
        });
        let done = std::mem::replace(&mut self.raw, fresh);
        Some(driver(|| {
            let t = std::time::Instant::now();
            queue.submit(Some(done.finish()));
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            t.elapsed()
        }))
    }

    /// Finish and submit; pending `map_buffer_on_submit` readbacks start now; non-blocking
    /// `poll` drives callbacks of earlier ticks. Never waits.
    pub fn submit(self, queue: &wgpu::Queue) {
        let device = self.device;
        let cb = self.finish(queue);
        driver(|| {
            queue.submit(Some(cb));
            // Errors here mean the device is lost; the lost callback reports that.
            let _ = device.poll(wgpu::PollType::Poll);
        });
    }

    /// Ends the open pass and the timer's queries and finishes the command buffer without
    /// submitting it (a [`super::Submitter`] submits it).
    #[must_use]
    pub fn finish(mut self, queue: &wgpu::Queue) -> wgpu::CommandBuffer {
        if let Some(pass) = self.pass.take() {
            driver(|| drop(pass));
        }
        let mut encoder = self.raw;
        if let Some(t) = self.timer {
            t.finish(queue, &mut encoder);
        }
        driver(|| encoder.finish())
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
