//! Thread heartbeats (01 §16.1, channel C17). Each long-lived thread owns one [`Heartbeat`] and
//! beats once per loop; the Supervisor reads them (M0: logs only).

use std::sync::atomic::{AtomicU64, Ordering};

use crate::time::MonoNs;

/// One thread's heartbeat slot. Cache-line aligned.
#[derive(Debug, Default)]
#[repr(align(64))]
pub struct Heartbeat {
    last_tick: AtomicU64,
    last_ns: AtomicU64,
}

/// Read side of a [`Heartbeat`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HeartbeatSample {
    /// Progress counter (frames, loops).
    pub tick: u64,
    /// Time of the last beat.
    pub at: MonoNs,
}

impl Heartbeat {
    /// New heartbeat (never beaten).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_tick: AtomicU64::new(0),
            last_ns: AtomicU64::new(0),
        }
    }

    /// Records progress `tick` at `now`. RT-safe.
    #[inline]
    pub fn beat(&self, tick: u64, now: MonoNs) {
        self.last_tick.store(tick, Ordering::Relaxed);
        self.last_ns.store(now.0, Ordering::Release);
    }

    /// Latest beat.
    #[must_use]
    pub fn sample(&self) -> HeartbeatSample {
        let at = MonoNs(self.last_ns.load(Ordering::Acquire));
        HeartbeatSample {
            tick: self.last_tick.load(Ordering::Relaxed),
            at,
        }
    }

    /// True if the last beat is older than `threshold_ns` at `now` (or never beaten).
    #[must_use]
    pub fn is_stalled(&self, now: MonoNs, threshold_ns: u64) -> bool {
        let s = self.sample();
        s.at == MonoNs::ZERO || now.0.saturating_sub(s.at.0) > threshold_ns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beat_and_stall() {
        let h = Heartbeat::new();
        assert!(h.is_stalled(MonoNs(10), 100));
        h.beat(5, MonoNs(1_000));
        assert_eq!(
            h.sample(),
            HeartbeatSample {
                tick: 5,
                at: MonoNs(1_000)
            }
        );
        assert!(!h.is_stalled(MonoNs(1_050), 100));
        assert!(h.is_stalled(MonoNs(1_200), 100));
    }
}
