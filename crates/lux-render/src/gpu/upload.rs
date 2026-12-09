//! Upload belt: per-frame uploads (uniforms, derived values, control blocks) from the Render
//! thread through preallocated, recycled `MAP_WRITE` staging buffers — the upload twin of the
//! [`ReadbackRing`](super::ReadbackRing).
//!
//! `Queue::write_buffer` creates a fresh staging buffer on every call (wgpu-core 31,
//! `StagingBuffer::new` → `Device::create_buffer` in the driver) and frees it when the
//! submission retires, i.e. a device allocation and a free per upload per frame on the Render
//! thread. The belt allocates [`UPLOAD_DEPTH`] staging buffers once (compile side, mapped at
//! creation) and cycles them:
//!
//! 1. [`begin`](UploadBelt::begin) picks a slot that is mapped (free);
//! 2. [`stage`](UploadBelt::stage) copies bytes into its mapped memory and remembers the copy;
//! 3. [`end`](UploadBelt::end) records the copies into the tick's encoder, unmaps the slot and
//!    registers `map_buffer_on_submit(Write)`, whose callback (run by a later non-blocking poll)
//!    marks the slot mapped again once the GPU has executed the copies.
//!
//! When no slot is mapped yet (the GPU is [`UPLOAD_DEPTH`] frames behind) or the data does not
//! fit, `stage` falls back to `write_buffer` for that upload and counts it: correctness never
//! depends on the belt. Each map gets a generation, so a late callback can never flip a reused
//! slot. Nothing here blocks or allocates in our code (pending copies live in a list
//! preallocated for `max_writes`); wgpu calls run in a [`DriverScope`](super::rt::DriverScope).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::device::with_mapped_view;
use super::rt::driver;

/// Staging buffers per belt: frames that may be in flight before uploads fall back.
pub const UPLOAD_DEPTH: usize = 4;

const MAPPED: u64 = 0;
const PENDING: u64 = 1;
const FAILED: u64 = 2;
const STATE_MASK: u64 = 3;

#[inline]
fn tag(generation: u64, state: u64) -> u64 {
    (generation << 2) | state
}

/// Counters of one belt (diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct UploadStats {
    /// Uploads that went through a staging slot.
    pub staged: u64,
    /// Uploads that fell back to `Queue::write_buffer` (no slot mapped, or no room).
    pub fallback: u64,
    /// Frames whose slot was submitted (and re-mapped on completion).
    pub frames: u64,
}

#[derive(Debug)]
struct Slot {
    buffer: wgpu::Buffer,
    /// `generation << 2 | state`, shared with the map callback.
    state: Arc<AtomicU64>,
}

/// One copy recorded at [`UploadBelt::end`].
#[derive(Debug)]
struct Copy {
    dst: wgpu::Buffer,
    src_offset: u64,
    len: u64,
}

/// Preallocated upload staging for one owner (a graph runtime, the mixer).
#[derive(Debug)]
pub struct UploadBelt {
    slots: Box<[Slot]>,
    capacity: u64,
    active: Option<usize>,
    offset: u64,
    pending: Vec<Copy>,
    max_writes: usize,
    next_generation: u64,
    stats: UploadStats,
}

impl UploadBelt {
    /// Allocates [`UPLOAD_DEPTH`] staging buffers of `capacity` bytes (the sum of
    /// [`UploadBelt::footprint`] of every upload of one frame), mapped at creation, for at
    /// most `max_writes` uploads per frame (compile side).
    #[must_use]
    pub fn new(device: &wgpu::Device, capacity: u64, max_writes: usize) -> Self {
        let capacity = capacity.max(wgpu::MAP_ALIGNMENT);
        let slots = (0..UPLOAD_DEPTH)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("lux.upload"),
                    size: capacity,
                    usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: true,
                }),
                state: Arc::new(AtomicU64::new(tag(0, MAPPED))),
            })
            .collect();
        Self {
            slots,
            capacity,
            active: None,
            offset: 0,
            pending: Vec::with_capacity(max_writes),
            max_writes,
            next_generation: 1,
            stats: UploadStats::default(),
        }
    }

    /// Bytes an upload of `len` bytes occupies in a slot (copy size rounded to 4, start
    /// aligned to `MAP_ALIGNMENT`).
    #[must_use]
    pub const fn footprint(len: u64) -> u64 {
        len.next_multiple_of(wgpu::MAP_ALIGNMENT)
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> UploadStats {
        self.stats
    }

    /// Starts this frame's uploads: picks a mapped slot (if any). A frame that was begun but
    /// never ended is restarted in its (still mapped) slot.
    pub fn begin(&mut self) {
        self.pending.clear();
        self.offset = 0;
        if let Some(i) = self.active
            && self.slots[i].state.load(Ordering::Acquire) & STATE_MASK == MAPPED
        {
            return;
        }
        self.active = self
            .slots
            .iter()
            .position(|s| s.state.load(Ordering::Acquire) & STATE_MASK == MAPPED);
    }

    /// `true` when [`begin`](Self::begin) found a mapped slot, so [`stage`](Self::stage) goes
    /// through staging (until the slot is full) instead of `write_buffer`.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.active.is_some()
    }

    /// Uploads `bytes` to the start of `dst` this frame: into the active slot (the copy is
    /// recorded at [`end`](Self::end)), else with `queue.write_buffer`. The length is
    /// truncated to a multiple of 4 and to `dst`.
    pub fn stage(&mut self, queue: &wgpu::Queue, dst: &wgpu::Buffer, bytes: &[u8]) {
        let len = (bytes.len() as u64).min(dst.size()) / wgpu::COPY_BUFFER_ALIGNMENT
            * wgpu::COPY_BUFFER_ALIGNMENT;
        if len == 0 {
            return;
        }
        let bytes = &bytes[..len as usize];
        let at = self.offset;
        let room = self.pending.len() < self.max_writes
            && at.saturating_add(Self::footprint(len)) <= self.capacity;
        if let Some(i) = self.active.filter(|_| room) {
            let slot = &self.slots[i];
            let written = with_mapped_view(|| {
                driver(|| match slot.buffer.get_mapped_range_mut(at..at + len) {
                    Ok(mut view) => {
                        view.copy_from_slice(bytes);
                        true
                    }
                    Err(_) => false,
                })
            })
            .unwrap_or(false);
            if written {
                self.pending.push(Copy {
                    dst: dst.clone(),
                    src_offset: at,
                    len,
                });
                self.offset = at + Self::footprint(len);
                self.stats.staged += 1;
                return;
            }
        }
        self.stats.fallback += 1;
        driver(|| queue.write_buffer(dst, 0, bytes));
    }

    /// Ends this frame's uploads: records the staged copies into `enc` (before anything
    /// recorded after this call), unmaps the slot and registers its re-map for the tick's
    /// submit. No-op if nothing was staged.
    pub fn end(&mut self, enc: &mut wgpu::CommandEncoder) {
        let Some(i) = self.active else {
            return;
        };
        if self.pending.is_empty() {
            return;
        }
        self.active = None;
        let generation = self.next_generation;
        self.next_generation += 1;
        let slot = &self.slots[i];
        slot.state
            .store(tag(generation, PENDING), Ordering::Release);
        let state = Arc::clone(&slot.state);
        let pending = &self.pending;
        driver(|| {
            slot.buffer.unmap();
            for c in pending {
                enc.copy_buffer_to_buffer(&slot.buffer, c.src_offset, &c.dst, 0, c.len);
            }
            enc.map_buffer_on_submit(&slot.buffer, wgpu::MapMode::Write, .., move |r| {
                let to = if r.is_ok() { MAPPED } else { FAILED };
                let _ = state.compare_exchange(
                    tag(generation, PENDING),
                    tag(generation, to),
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                );
            });
        });
        self.pending.clear();
        self.stats.frames += 1;
    }
}
