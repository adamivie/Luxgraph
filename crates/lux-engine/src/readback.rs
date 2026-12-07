//! Readback snapshot (01 §5.6, channel C8), M1a owner key **compiler** (buffers are sized by
//! the Compiler per epoch and handed over with the swap; Render writes them in place every
//! `readback_every` ticks into a triple buffer; Control reads the latest and republishes an
//! immutable [`lux_api::ReadbackSnapshot`] for the API at ≤ 30 Hz).

use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_swap::ArcSwapOption;
use lux_api::ReadbackSnapshot;
use lux_api::control::TransportView;
use lux_core::rt::SlotState;
use lux_core::{Epoch, FrameIndex, MonoNs};
use lux_show::transport::{PlayStateTag, TransportSnapshot};

/// Maximum republish rate of the API view (01 §5.6: ≤ 30 Hz).
pub const READBACK_PUBLISH_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// One readback, preallocated (Render never allocates to fill it).
#[derive(Clone, Debug)]
pub struct Readback {
    /// Epoch.
    pub epoch: Epoch,
    /// Frame.
    pub frame: FrameIndex,
    /// Frame time.
    pub frame_time: MonoNs,
    /// Resolved value per slot (len = slots in epoch; capacity = max slots).
    pub resolved: Box<[[f32; 4]]>,
    /// `live_active` bitset per slot.
    pub live_mask: Box<[u64]>,
    /// `arr_overridden` bitset per slot (06 SC-06-2).
    pub arr_mask: Box<[u64]>,
    /// Back-to-arrangement lit.
    pub bta_needed: bool,
    /// Transport.
    pub transport: Option<TransportSnapshot>,
}

impl Readback {
    /// Preallocate for `slots` slots.
    #[must_use]
    pub fn with_capacity(slots: usize) -> Self {
        let words = slots.div_ceil(64);
        Self {
            epoch: Epoch::default(),
            frame: FrameIndex::default(),
            frame_time: MonoNs::default(),
            resolved: vec![[0.0; 4]; slots].into_boxed_slice(),
            live_mask: vec![0; words].into_boxed_slice(),
            arr_mask: vec![0; words].into_boxed_slice(),
            bta_needed: false,
            transport: None,
        }
    }

    /// Number of slots this buffer holds.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.resolved.len()
    }

    /// Fills the buffer from Render's slot table (tick end). Real-time safe: no allocation, no
    /// lock; slots beyond [`Self::capacity`] are ignored (Control replaces the buffer before
    /// it installs an epoch with a different slot count).
    pub fn fill(
        &mut self,
        epoch: Epoch,
        frame: FrameIndex,
        frame_time: MonoNs,
        slots: &[SlotState],
        transport: TransportSnapshot,
    ) {
        self.epoch = epoch;
        self.frame = frame;
        self.frame_time = frame_time;
        self.transport = Some(transport);
        self.live_mask.fill(0);
        self.arr_mask.fill(0);
        let mut bta = false;
        for (i, (s, out)) in slots.iter().zip(self.resolved.iter_mut()).enumerate() {
            *out = s.resolved;
            let (word, bit) = (i / 64, 1u64 << (i % 64));
            if s.live_active
                && let Some(w) = self.live_mask.get_mut(word)
            {
                *w |= bit;
            }
            if s.arr_overridden {
                bta = true;
                if let Some(w) = self.arr_mask.get_mut(word) {
                    *w |= bit;
                }
            }
        }
        self.bta_needed = bta;
    }

    /// Immutable API view (allocates; Control thread only).
    #[must_use]
    pub fn to_snapshot(&self) -> ReadbackSnapshot {
        let transport = self.transport.as_ref().map_or_else(
            || TransportView {
                at_ns: self.frame_time.0,
                ..TransportView::default()
            },
            |t| TransportView {
                playing: t.state == PlayStateTag::Playing,
                bpm: t.bpm,
                beat: t.pos.beats,
                at_ns: self.frame_time.0,
            },
        );
        ReadbackSnapshot {
            epoch: self.epoch,
            frame: self.frame,
            frame_time: self.frame_time,
            resolved: Arc::from(&*self.resolved),
            live_mask: Arc::from(&*self.live_mask),
            arr_mask: Arc::from(&*self.arr_mask),
            transport,
        }
    }
}

/// Render's end of the C8 triple buffer.
pub type ReadbackInput = triple_buffer::Input<Readback>;
/// Control's end of the C8 triple buffer.
pub type ReadbackOutput = triple_buffer::Output<Readback>;

/// Creates the C8 triple buffer for an epoch with `slots` slots (Control; allocates).
#[must_use]
pub fn readback_buffer(slots: usize) -> (ReadbackInput, ReadbackOutput) {
    triple_buffer::triple_buffer(&Readback::with_capacity(slots))
}

/// Control-side republisher of the C8 readback (01 §5.6): turns the newest Render readback
/// into an immutable [`ReadbackSnapshot`] behind an `ArcSwapOption` at most every
/// [`READBACK_PUBLISH_INTERVAL`]. The API reads [`ReadbackPublisher::shared`] lock-free.
#[derive(Debug)]
pub struct ReadbackPublisher {
    latest: Arc<ArcSwapOption<ReadbackSnapshot>>,
    interval: Duration,
    last: Option<Instant>,
    last_key: Option<(Epoch, FrameIndex)>,
}

impl Default for ReadbackPublisher {
    fn default() -> Self {
        Self::new(READBACK_PUBLISH_INTERVAL)
    }
}

impl ReadbackPublisher {
    /// Publisher with a custom minimum interval (tests use virtual time).
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            latest: Arc::new(ArcSwapOption::empty()),
            interval,
            last: None,
            last_key: None,
        }
    }

    /// The shared cell the API reads (`EngineHandle::readback`).
    #[must_use]
    pub fn shared(&self) -> Arc<ArcSwapOption<ReadbackSnapshot>> {
        Arc::clone(&self.latest)
    }

    /// Latest published snapshot.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<ReadbackSnapshot>> {
        self.latest.load_full()
    }

    /// Whether a poll at `now` may publish (rate limit), so callers can skip reading the
    /// triple buffer entirely in between.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|t| now.saturating_duration_since(t) >= self.interval)
    }

    /// Republishes `rb` if the rate limit allows and it is newer than the last published one.
    /// Returns `true` if a new snapshot was stored. Allocates (Control thread only).
    pub fn offer(&mut self, rb: &Readback, now: Instant) -> bool {
        if !self.due(now) {
            return false;
        }
        let key = (rb.epoch, rb.frame);
        if self.last_key == Some(key) {
            return false;
        }
        self.latest.store(Some(Arc::new(rb.to_snapshot())));
        self.last = Some(now);
        self.last_key = Some(key);
        true
    }

    /// Clears the view (project closed / engine stopped).
    pub fn clear(&mut self) {
        self.latest.store(None);
        self.last_key = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_copies_values_and_transport() {
        let mut rb = Readback::with_capacity(70);
        rb.epoch = Epoch(3);
        rb.frame = FrameIndex(9);
        rb.frame_time = MonoNs(1234);
        rb.resolved[69] = [1.0, 2.0, 3.0, 4.0];
        rb.live_mask[1] = 0b10;
        let snap = rb.to_snapshot();
        assert_eq!(snap.epoch, Epoch(3));
        assert_eq!(snap.resolved.len(), 70);
        assert_eq!(snap.resolved[69], [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(snap.live_mask.len(), 2);
        assert_eq!(snap.live_mask[1], 0b10);
        assert!(!snap.transport.playing);
        assert_eq!(snap.transport.at_ns, 1234);
    }

    #[test]
    fn publisher_rate_limits_and_dedupes() {
        let mut p = ReadbackPublisher::new(Duration::from_millis(33));
        let t0 = Instant::now();
        let mut rb = Readback::with_capacity(4);
        assert!(p.offer(&rb, t0));
        rb.frame = FrameIndex(1);
        assert!(
            !p.offer(&rb, t0 + Duration::from_millis(10)),
            "rate limited"
        );
        assert!(p.offer(&rb, t0 + Duration::from_millis(40)));
        assert!(
            !p.offer(&rb, t0 + Duration::from_millis(80)),
            "same frame is not republished"
        );
        assert_eq!(p.latest().map(|s| s.frame), Some(FrameIndex(1)));
        p.clear();
        assert!(p.latest().is_none());
    }
}
