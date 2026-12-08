//! GPU timestamp queries for the per-node perf telemetry (01 §17.1 `FrameStats.nodes`,
//! `gpu_frame_ns`; 07 §8.8; M1c-C1 X5).
//!
//! A [`GpuTimer`] lives with one installed show on a device that has
//! `wgpu::Features::TIMESTAMP_QUERY`. While it is armed (a `telemetry_frames` subscriber wants
//! node timings), every compute pass the [`FrameEncoder`](super::FrameEncoder) records gets a
//! begin/end timestamp pair tagged with `(instance, owner)`, where `owner` is the node slot or
//! `KERNEL_BIT | kernel` the CPU timings use too (untracked passes such as the mixer's carry
//! [`UNTRACKED`] and only widen the frame span).
//!
//! At the end of the tick the pairs are resolved into a buffer, and the tags (written with the
//! upload belt's queue writes) and the resolved timestamps are copied into an epoch-tagged
//! [`ReadbackRing`] entry. A later tick consumes the newest completed entry without waiting
//! (usually two frames later: the `gpu_lag` of the stream header) and reports each pair's
//! duration in ns plus the frame's span.
//!
//! Everything is preallocated at install; per tick only wgpu's own pass objects and queue
//! writes allocate, inside a [`DriverScope`](super::rt::DriverScope), like every other GPU
//! call of the tick.

use lux_core::Epoch;

use super::readback::ReadbackRing;
use super::rt::driver;

/// Timestamp pairs per frame (passes timed; later passes of a frame are not timed).
pub const MAX_PAIRS: usize = 256;
/// The `owner` of a timed pass that is no node (mixer, epilogue): it widens the frame span only.
pub const UNTRACKED: u32 = u32::MAX;

/// Header of the tag block: pair count, then the tick's frame index (low 32 bits).
const HEADER_BYTES: usize = 8;
/// One tag: `instance`, `owner`.
const TAG_BYTES: usize = 8;
const TAGS_BYTES: usize = HEADER_BYTES + MAX_PAIRS * TAG_BYTES;
/// One resolved timestamp.
const TS_BYTES: usize = 8;
const QUERIES: u32 = (MAX_PAIRS * 2) as u32;

/// One timed pass of a completed frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuPassTime {
    /// Graph instance index (`UNTRACKED` for passes outside any instance).
    pub instance: u32,
    /// Node slot, `KERNEL_BIT | kernel`, or [`UNTRACKED`].
    pub owner: u32,
    /// Duration (ns, saturating).
    pub ns: u32,
}

/// The timestamp queries of one installed show.
#[derive(Debug)]
pub struct GpuTimer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    tags_buf: wgpu::Buffer,
    ring: ReadbackRing,
    epoch: Epoch,
    /// ns per timestamp tick (`Queue::get_timestamp_period`).
    period: f32,
    /// Tag block of the frame being recorded (`HEADER_BYTES` + tags).
    tags: Box<[u8]>,
    pairs: u32,
    recording: bool,
    /// Bytes of the newest consumed entry.
    scratch: Box<[u8]>,
    /// The newest consumed frame: durations and its span.
    done: Box<[GpuPassTime]>,
    done_len: usize,
    done_frame_ns: u32,
    /// A consumed frame not yet reported by [`take`](Self::take).
    fresh: bool,
}

impl GpuTimer {
    /// Allocates the query set, resolve and tag buffers and the readback ring (compile /
    /// install thread). `None` when the device has no `TIMESTAMP_QUERY`.
    #[must_use]
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, epoch: Epoch) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("lux.timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: QUERIES,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.timestamps.resolve"),
            size: (MAX_PAIRS * 2 * TS_BYTES) as u64,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let tags_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lux.timestamps.tags"),
            size: TAGS_BYTES as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let total = TAGS_BYTES + MAX_PAIRS * 2 * TS_BYTES;
        Some(Self {
            queries,
            resolve,
            tags_buf,
            ring: ReadbackRing::new(device, total as u64),
            epoch,
            period: queue.get_timestamp_period(),
            tags: vec![0; TAGS_BYTES].into_boxed_slice(),
            pairs: 0,
            recording: false,
            scratch: vec![0; total].into_boxed_slice(),
            done: vec![GpuPassTime::default(); MAX_PAIRS].into_boxed_slice(),
            done_len: 0,
            done_frame_ns: 0,
            fresh: false,
        })
    }

    /// Starts timing frame `frame` (RT-safe).
    pub fn begin(&mut self, frame: u64) {
        self.pairs = 0;
        self.recording = true;
        // The tag header carries the low 32 bits of the frame index.
        #[allow(clippy::cast_possible_truncation)]
        let f = frame as u32;
        self.tags[4..8].copy_from_slice(&f.to_le_bytes());
    }

    /// The timestamp writes of the next pass, tagged `(instance, owner)`; `None` when not
    /// recording or the frame's pairs are used up (that pass is not timed). RT-safe.
    pub fn next_pass(
        &mut self,
        instance: u32,
        owner: u32,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        if !self.recording || self.pairs as usize >= MAX_PAIRS {
            return None;
        }
        let i = self.pairs as usize;
        let at = HEADER_BYTES + i * TAG_BYTES;
        self.tags[at..at + 4].copy_from_slice(&instance.to_le_bytes());
        self.tags[at + 4..at + 8].copy_from_slice(&owner.to_le_bytes());
        self.pairs += 1;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(2 * i as u32),
            end_of_pass_write_index: Some(2 * i as u32 + 1),
        })
    }

    /// Ends the frame: resolves its pairs and queues their readback (before the tick's
    /// submit). RT-safe in our code.
    pub fn finish(&mut self, queue: &wgpu::Queue, enc: &mut wgpu::CommandEncoder) {
        if !std::mem::take(&mut self.recording) || self.pairs == 0 {
            return;
        }
        let pairs = self.pairs;
        self.tags[0..4].copy_from_slice(&pairs.to_le_bytes());
        let tag_bytes = HEADER_BYTES + pairs as usize * TAG_BYTES;
        let ts_bytes = (pairs as usize * 2 * TS_BYTES) as u64;
        driver(|| {
            queue.write_buffer(&self.tags_buf, 0, &self.tags[..tag_bytes]);
            enc.resolve_query_set(&self.queries, 0..pairs * 2, &self.resolve, 0);
        });
        self.ring.issue_two(
            enc,
            (&self.tags_buf, TAGS_BYTES as u64),
            (&self.resolve, ts_bytes),
            self.epoch,
        );
    }

    /// Consumes the newest completed frame, if any (never waits; RT-safe).
    pub fn poll(&mut self) {
        if !self.ring.try_consume(self.epoch, &mut self.scratch) {
            return;
        }
        let b = &self.scratch;
        let u32_at = |at: usize| {
            b.get(at..at + 4)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .map_or(0, u32::from_le_bytes)
        };
        let u64_at = |at: usize| {
            b.get(at..at + 8)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map_or(0, u64::from_le_bytes)
        };
        let pairs = (u32_at(0) as usize).min(MAX_PAIRS);
        let mut lo = u64::MAX;
        let mut hi = 0u64;
        let mut n = 0;
        for i in 0..pairs {
            let tag = HEADER_BYTES + i * TAG_BYTES;
            let ts = TAGS_BYTES + i * 2 * TS_BYTES;
            let (t0, t1) = (u64_at(ts), u64_at(ts + TS_BYTES));
            if t1 < t0 || t0 == 0 {
                // A pass the device did not time (or a reset counter): skip it.
                continue;
            }
            lo = lo.min(t0);
            hi = hi.max(t1);
            if let Some(slot) = self.done.get_mut(n) {
                *slot = GpuPassTime {
                    instance: u32_at(tag),
                    owner: u32_at(tag + 4),
                    ns: ticks_to_ns(self.period, t1 - t0),
                };
                n += 1;
            }
        }
        self.done_len = n;
        self.done_frame_ns = if hi > lo {
            ticks_to_ns(self.period, hi - lo)
        } else {
            0
        };
        self.fresh = n > 0;
    }

    /// The newest completed frame's passes and span (ns), once per completed frame. RT-safe.
    pub fn take(&mut self) -> Option<(&[GpuPassTime], u32)> {
        if !std::mem::take(&mut self.fresh) {
            return None;
        }
        Some((&self.done[..self.done_len], self.done_frame_ns))
    }
}

/// Timestamp ticks → ns (saturating below "not measured").
fn ticks_to_ns(period: f32, ticks: u64) -> u32 {
    let ns = ticks as f64 * f64::from(period);
    if ns.is_finite() && ns > 0.0 {
        // Saturating: an overlong span reads as u32::MAX - 1, never "not measured".
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let v = ns.min(f64::from(u32::MAX - 1)) as u32;
        v
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testenv::gpu_or_skip;

    /// Two timed passes on a real device come back as durations with a span, a frame later
    /// or so; with timing off nothing is recorded.
    #[test]
    fn timed_passes_come_back() {
        let Some(ctx) = gpu_or_skip("timer::timed_passes_come_back") else {
            return;
        };
        let Some(mut timer) = GpuTimer::new(&ctx.device, &ctx.queue, Epoch(1)) else {
            eprintln!("SKIP timer::timed_passes_come_back: adapter has no timestamp queries");
            return;
        };
        let mut got = None;
        for frame in 0..50u64 {
            let mut enc = ctx
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            timer.begin(frame);
            for owner in [3, crate::runtime::KERNEL_BIT | 1] {
                let tw = timer.next_pass(0, owner);
                assert!(tw.is_some());
                let _pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: None,
                    timestamp_writes: tw,
                });
            }
            timer.finish(&ctx.queue, &mut enc);
            ctx.queue.submit(Some(enc.finish()));
            let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
            timer.poll();
            if let Some((passes, span)) = timer.take() {
                got = Some((passes.to_vec(), span));
                break;
            }
        }
        let (passes, span) = got.expect("a timed frame completes");
        assert_eq!(passes.len(), 2);
        assert_eq!(passes[0].owner, 3);
        assert_eq!(passes[1].owner, crate::runtime::KERNEL_BIT | 1);
        assert!(passes.iter().all(|p| p.instance == 0));
        assert!(span >= passes[0].ns.max(passes[1].ns));
        // Not recording: no pairs handed out.
        assert!(timer.next_pass(0, 1).is_none());
    }
}
