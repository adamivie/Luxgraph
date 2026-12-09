//! Readback ring (01 §8.4): N = 3 staging buffers tagged by epoch; `issue` after the copy is
//! recorded, `try_consume` at the start of the next frame without waiting. A ring entry from an
//! older epoch is discarded, never delivered.
//!
//! Each entry moves `Free → Pending → Mapped | Failed → Free`. `issue` records the copy and
//! registers the map with [`wgpu::CommandEncoder::map_buffer_on_submit`], so the map starts when
//! the tick's single submit happens; the callback (run inside a later non-blocking `poll`) flips
//! the entry to `Mapped`. Each issue gets a generation number and the callback only acts if the
//! entry still carries it, so a late callback can never corrupt a recycled entry.
//!
//! Nothing here blocks or allocates in our code; wgpu calls run in a
//! [`DriverScope`](super::rt::DriverScope).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lux_core::Epoch;

use super::device::with_mapped_view;
use super::frame::{ALPHA_BYTES_PER_PIXEL, GpuFrame, RGBW_BYTES_PER_PIXEL};
use super::rt::driver;

/// Ring depth (default; [`ReadbackRing::with_depth`] for others).
pub const READBACK_DEPTH: usize = 3;

/// `try_consume` calls after which a still-pending entry is cancelled and recycled (a submit
/// that never happened, e.g. an encoder dropped on device loss). ~10 s at 60 Hz.
pub const STALL_POLLS: u64 = 600;

const FREE: u64 = 0;
const PENDING: u64 = 1;
const MAPPED: u64 = 2;
const FAILED: u64 = 3;
const STATE_MASK: u64 = 3;

#[inline]
fn tag(generation: u64, state: u64) -> u64 {
    (generation << 2) | state
}

#[derive(Debug)]
struct Entry {
    buffer: wgpu::Buffer,
    /// `generation << 2 | state`, shared with the map callback.
    state: Arc<AtomicU64>,
    epoch: Epoch,
    /// Issue order (newest wins).
    seq: u64,
    /// `polls` when issued (stall detection).
    issued_at: u64,
    /// [`super::submit::mono_ns`] when the map callback ran (0: not yet; diagnostics).
    mapped_ns: Arc<AtomicU64>,
}

/// Counters of one ring (diagnostics; `stale_readbacks` of 02 §6.12).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ReadbackStats {
    /// Copies issued.
    pub issued: u64,
    /// Issues skipped because every entry was in flight.
    pub skipped_busy: u64,
    /// Entries delivered by `try_consume`.
    pub consumed: u64,
    /// `try_consume` calls that found nothing ready (the caller keeps its previous value).
    pub not_ready: u64,
    /// Mapped entries of an older epoch, or superseded by a newer one, discarded unread.
    pub discarded: u64,
    /// Map failures (device lost, cancelled).
    pub failed: u64,
    /// Entries cancelled after [`STALL_POLLS`].
    pub stalled: u64,
}

/// One ring.
#[derive(Debug)]
pub struct ReadbackRing {
    bytes: u64,
    entries: Box<[Entry]>,
    next_generation: u64,
    seq: u64,
    polls: u64,
    stats: ReadbackStats,
    /// Host wall time of the last [`try_consume_upto`](Self::try_consume_upto)'s delivery:
    /// `[copy out of the mapped range, unmap]` ns (zero when it delivered nothing).
    last_consume_ns: [u32; 2],
}

fn elapsed_ns(a: std::time::Instant, b: std::time::Instant) -> u32 {
    u32::try_from(b.saturating_duration_since(a).as_nanos()).unwrap_or(u32::MAX)
}

impl ReadbackRing {
    /// Allocate `READBACK_DEPTH` staging buffers of `bytes` each (compile time). `bytes` is
    /// rounded up to the copy alignment (4).
    #[must_use]
    pub fn new(device: &wgpu::Device, bytes: u64) -> Self {
        Self::with_depth(device, bytes, READBACK_DEPTH)
    }

    /// [`new`](Self::new) with `depth` entries (at least 1).
    #[must_use]
    pub fn with_depth(device: &wgpu::Device, bytes: u64, depth: usize) -> Self {
        let bytes = bytes.max(4).next_multiple_of(wgpu::COPY_BUFFER_ALIGNMENT);
        let entries = (0..depth.max(1))
            .map(|_| Entry {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lux.readback"),
                    size: bytes,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU64::new(FREE)),
                epoch: Epoch::BOOT,
                seq: 0,
                issued_at: 0,
                mapped_ns: Arc::new(AtomicU64::new(0)),
            })
            .collect();
        Self {
            bytes,
            entries,
            next_generation: 1,
            seq: 0,
            polls: 0,
            stats: ReadbackStats::default(),
            last_consume_ns: [0; 2],
        }
    }

    /// Bytes per entry.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> ReadbackStats {
        self.stats
    }

    /// Host wall time of the last consume call's delivery, `[copy, unmap]` ns: the copy out of
    /// the mapped staging buffer and its unmap (diagnostics; zero when nothing was delivered).
    #[must_use]
    pub fn last_consume_ns(&self) -> [u32; 2] {
        self.last_consume_ns
    }

    /// Entries currently in flight (pending or mapped, not yet consumed).
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state.load(Ordering::Acquire) & STATE_MASK != FREE)
            .count()
    }

    /// Entries whose map has not completed yet (issued, callback not yet run). On a device
    /// shared between threads, another thread's `poll` may still be running a map callback
    /// when this thread's `poll(Wait)` returns; tests wait for this to reach 0 before
    /// asserting on what [`try_consume`](Self::try_consume) delivers. Never waits.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.state.load(Ordering::Acquire) & STATE_MASK == PENDING)
            .count()
    }

    /// Every entry is in flight: the GPU has not finished any of the last
    /// [`READBACK_DEPTH`] issued copies. A pipelined renderer that submitted another frame now
    /// would only lengthen the GPU queue (and its latency) without a ring entry to download it
    /// into; it holds instead (01 §8.4). Never waits.
    #[must_use]
    pub fn all_pending(&self) -> bool {
        self.pending() == self.entries.len()
    }

    /// Entries.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.entries.len()
    }

    /// Issue number of the newest issued copy (`0` before the first; increases by one per
    /// issue, skipped issues excluded).
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.seq
    }

    /// Whether the copy issued as `seq` has completed and is waiting to be consumed.
    #[must_use]
    pub fn is_mapped(&self, seq: u64) -> bool {
        self.entries
            .iter()
            .any(|e| e.seq == seq && e.state.load(Ordering::Acquire) & STATE_MASK == MAPPED)
    }

    /// When the map callback of the copy issued as `seq` ran ([`super::submit::mono_ns`];
    /// `None` if it has not, or the entry was recycled). Diagnostics.
    #[must_use]
    pub fn mapped_ns(&self, seq: u64) -> Option<u64> {
        self.entries
            .iter()
            .find(|e| e.seq == seq)
            .map(|e| e.mapped_ns.load(Ordering::Acquire))
            .filter(|&t| t != 0)
    }

    fn free_entry(&self) -> Option<usize> {
        self.entries
            .iter()
            .position(|e| e.state.load(Ordering::Acquire) & STATE_MASK == FREE)
    }

    /// Records copies of `parts` (`(buffer, bytes)`, packed back to back) into a free entry
    /// and registers its map for the tick's submit. Skips (and counts) if all entries are busy.
    fn issue_parts(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        parts: &[(&wgpu::Buffer, u64)],
        epoch: Epoch,
    ) -> bool {
        let Some(i) = self.free_entry() else {
            self.stats.skipped_busy += 1;
            return false;
        };
        let generation = self.next_generation;
        self.next_generation += 1;
        self.seq += 1;
        let bytes = self.bytes;
        let entry = &mut self.entries[i];
        entry.epoch = epoch;
        entry.seq = self.seq;
        entry.issued_at = self.polls;
        entry
            .state
            .store(tag(generation, PENDING), Ordering::Release);
        let state = Arc::clone(&entry.state);
        entry.mapped_ns.store(0, Ordering::Release);
        let mapped_ns = Arc::clone(&entry.mapped_ns);
        driver(|| {
            let mut offset = 0u64;
            for (src, len) in parts {
                let len = (*len).min(src.size()).min(bytes.saturating_sub(offset))
                    / wgpu::COPY_BUFFER_ALIGNMENT
                    * wgpu::COPY_BUFFER_ALIGNMENT;
                if len > 0 {
                    enc.copy_buffer_to_buffer(src, 0, &entry.buffer, offset, len);
                }
                offset += len;
            }
            enc.map_buffer_on_submit(&entry.buffer, wgpu::MapMode::Read, .., move |r| {
                mapped_ns.store(super::submit::mono_ns(), Ordering::Release);
                let to = if r.is_ok() { MAPPED } else { FAILED };
                let _ = state.compare_exchange(
                    tag(generation, PENDING),
                    tag(generation, to),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            });
        });
        self.stats.issued += 1;
        true
    }

    /// Record `copy_buffer_to_buffer(src → next free entry)`; the map is registered on the
    /// encoder and starts at [`super::FrameEncoder::submit`]. Skips (and counts) if all entries
    /// are busy.
    pub fn issue(&mut self, enc: &mut wgpu::CommandEncoder, src: &wgpu::Buffer, epoch: Epoch) {
        let len = src.size();
        self.issue_parts(enc, &[(src, len)], epoch);
    }

    /// [`issue`](Self::issue) of the first `len` bytes of `src` (a frame smaller than its
    /// buffer). Returns `false` if skipped (ring busy).
    pub fn issue_len(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        src: &wgpu::Buffer,
        len: u64,
        epoch: Epoch,
    ) -> bool {
        self.issue_parts(enc, &[(src, len)], epoch)
    }

    /// `true` if an entry is free, so the next issue is recorded.
    #[must_use]
    pub fn has_free(&self) -> bool {
        self.free_entry().is_some()
    }

    /// Records copies of two buffers packed back to back (`(buffer, bytes)` each; the
    /// timestamp readback's tags and resolved queries). Returns `false` if skipped (ring busy).
    pub fn issue_two(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        a: (&wgpu::Buffer, u64),
        b: (&wgpu::Buffer, u64),
        epoch: Epoch,
    ) -> bool {
        self.issue_parts(enc, &[a, b], epoch)
    }

    /// Records a whole frame (`rgbw` plane then `alpha` plane), the layout
    /// [`super::frame::unpack_frame`] reads. Returns `false` if skipped (ring busy).
    pub fn issue_frame(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        frame: &GpuFrame,
        epoch: Epoch,
    ) -> bool {
        self.issue_planes(enc, &frame.rgbw, &frame.alpha, frame.len, epoch)
    }

    /// [`issue_frame`](Self::issue_frame) from the two planes of an `len`-pixel frame.
    pub fn issue_planes(
        &mut self,
        enc: &mut wgpu::CommandEncoder,
        rgbw: &wgpu::Buffer,
        alpha: &wgpu::Buffer,
        len: u32,
        epoch: Epoch,
    ) -> bool {
        let n = u64::from(len);
        self.issue_parts(
            enc,
            &[
                (rgbw, n * RGBW_BYTES_PER_PIXEL),
                (alpha, n * ALPHA_BYTES_PER_PIXEL),
            ],
            epoch,
        )
    }

    /// Recycles an entry (unmapping it if needed).
    fn release(entry: &Entry, mapped: bool) {
        if mapped {
            driver(|| entry.buffer.unmap());
        }
        entry.state.store(FREE, Ordering::Release);
    }

    /// Copy the newest mapped entry of `epoch` into `dst`; `false` if none is ready (stale).
    /// Never waits: completion is driven by the non-blocking poll in
    /// [`super::FrameEncoder::submit`]. Older-epoch entries are discarded.
    pub fn try_consume(&mut self, epoch: Epoch, dst: &mut [u8]) -> bool {
        self.try_consume_upto(epoch, u64::MAX, dst).is_some()
    }

    /// [`try_consume`](Self::try_consume) limited to copies issued as `max_seq` or earlier
    /// (fixed-latency delivery, 01 §8.4 `gpu.readback_latency_frames`): the newest such mapped
    /// entry is delivered and older ones are discarded; mapped entries issued after `max_seq`
    /// are kept for a later call. Returns the issue number delivered. Never waits.
    pub fn try_consume_upto(&mut self, epoch: Epoch, max_seq: u64, dst: &mut [u8]) -> Option<u64> {
        self.polls += 1;
        self.last_consume_ns = [0; 2];
        let mut best: Option<usize> = None;
        for i in 0..self.entries.len() {
            let entry = &self.entries[i];
            let st = entry.state.load(Ordering::Acquire);
            match st & STATE_MASK {
                MAPPED if entry.epoch != epoch => {
                    Self::release(entry, true);
                    self.stats.discarded += 1;
                }
                MAPPED if entry.seq <= max_seq => {
                    if best.is_none_or(|b| self.entries[b].seq < entry.seq) {
                        best = Some(i);
                    }
                }
                FAILED => {
                    Self::release(entry, false);
                    self.stats.failed += 1;
                }
                PENDING if self.polls.saturating_sub(entry.issued_at) > STALL_POLLS => {
                    // Cancel: unmap aborts a pending map; the callback's CAS then fails
                    // harmlessly because we reset the state first.
                    entry.state.store(FREE, Ordering::Release);
                    driver(|| entry.buffer.unmap());
                    self.stats.stalled += 1;
                }
                _ => {}
            }
        }
        let Some(b) = best else {
            self.stats.not_ready += 1;
            return None;
        };
        // Older mapped entries of the same epoch are superseded (newer ones wait their turn).
        let best_seq = self.entries[b].seq;
        for i in 0..self.entries.len() {
            let entry = &self.entries[i];
            if i != b
                && entry.seq < best_seq
                && entry.state.load(Ordering::Acquire) & STATE_MASK == MAPPED
            {
                Self::release(entry, true);
                self.stats.discarded += 1;
            }
        }
        let entry = &self.entries[b];
        let n = dst.len().min(self.bytes as usize);
        let t_copy = std::time::Instant::now();
        let ok = with_mapped_view(|| {
            driver(|| match entry.buffer.get_mapped_range(..) {
                Ok(view) => {
                    dst[..n].copy_from_slice(&view[..n]);
                    true
                }
                Err(_) => false,
            })
        })
        .unwrap_or(false);
        let t_unmap = std::time::Instant::now();
        Self::release(entry, true);
        let t_done = std::time::Instant::now();
        self.last_consume_ns = [elapsed_ns(t_copy, t_unmap), elapsed_ns(t_unmap, t_done)];
        if ok {
            self.stats.consumed += 1;
            Some(best_seq)
        } else {
            self.stats.failed += 1;
            None
        }
    }
}
