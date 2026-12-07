//! Tap tempo (05 §8.4): BPM from the last taps, applied to the transport as a `SetBpm`
//! `TransportEvent` from Control (or directly with [`TransportState::set_bpm`]). Fixed-size, no
//! allocation.
//!
//! Estimate, after every tap with at least one interval in the history:
//! 1. the intervals between consecutive remembered taps (up to [`TAP_HISTORY`] − 1);
//! 2. their median `m`; intervals outside `m · (1 ± TAP_OUTLIER)` are dropped (a missed or a
//!    double tap does not drag the tempo);
//! 3. the mean of the kept intervals → `60 / mean` BPM, clamped to
//!    `[TAP_BPM_MIN, TAP_BPM_MAX]` and rounded to 0.1 BPM.
//!
//! The history restarts (the tap becomes the first of a new run) when the gap since the last
//! tap exceeds [`TAP_RESET_GAP_NS`], when it exceeds [`TAP_RESET_FACTOR`] × the current median
//! interval (the performer stopped and started again), or when time goes backwards.
//!
//! [`TransportState::set_bpm`]: crate::transport::TransportState::set_bpm

use lux_core::time::MonoNs;

/// Taps remembered.
pub const TAP_HISTORY: usize = 8;
/// A gap longer than this (2 s) starts a new run of taps.
pub const TAP_RESET_GAP_NS: u64 = 2_000_000_000;
/// A gap longer than this multiple of the median interval starts a new run of taps.
pub const TAP_RESET_FACTOR: f64 = 2.5;
/// Intervals further than this fraction from the median are outliers.
pub const TAP_OUTLIER: f64 = 0.25;
/// Lowest tapped tempo.
pub const TAP_BPM_MIN: f64 = 40.0;
/// Highest tapped tempo.
pub const TAP_BPM_MAX: f64 = 300.0;

/// Tap tempo estimator (fixed size, `Copy`: it lives inside the RT transport state).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TapTempo {
    /// Tap times, oldest first; `taps[..len]` are valid.
    taps: [MonoNs; TAP_HISTORY],
    len: u8,
}

impl TapTempo {
    /// A new estimator without taps.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of taps in the current run (at most [`TAP_HISTORY`]).
    #[must_use]
    pub fn taps(&self) -> usize {
        usize::from(self.len)
    }

    /// Registers a tap at `t`; returns the new BPM estimate once the current run has at least
    /// two taps (see the module docs for the estimator and the reset rules).
    pub fn tap(&mut self, t: MonoNs) -> Option<f64> {
        let len = self.taps();
        if let Some(last) = len.checked_sub(1).map(|i| self.taps[i]) {
            let restart = match t.0.checked_sub(last.0) {
                None => true,
                Some(gap) => {
                    gap > TAP_RESET_GAP_NS
                        || self
                            .median_interval()
                            .is_some_and(|m| gap as f64 > TAP_RESET_FACTOR * m)
                }
            };
            if restart {
                self.len = 0;
            }
        }
        let len = self.taps();
        if len == TAP_HISTORY {
            self.taps.copy_within(1.., 0);
            self.taps[TAP_HISTORY - 1] = t;
        } else {
            self.taps[len] = t;
            self.len += 1;
        }
        self.bpm()
    }

    /// Current estimate without tapping (`None` with fewer than two taps).
    #[must_use]
    pub fn bpm(&self) -> Option<f64> {
        let (iv, n) = self.intervals();
        let m = median(&iv[..n])?;
        let (sum, kept) = iv[..n]
            .iter()
            .filter(|x| (**x - m).abs() <= TAP_OUTLIER * m)
            .fold((0.0, 0u32), |(s, k), x| (s + x, k + 1));
        // The median itself always passes the filter, so `kept ≥ 1`; guard anyway.
        let mean = if kept == 0 { m } else { sum / f64::from(kept) };
        if mean.is_nan() || mean <= 0.0 {
            return None;
        }
        let bpm = (60.0e9 / mean).clamp(TAP_BPM_MIN, TAP_BPM_MAX);
        Some((bpm * 10.0).round() / 10.0)
    }

    /// Forget all taps.
    pub fn reset(&mut self) {
        self.len = 0;
    }

    /// Intervals (ns) between consecutive taps and their count.
    fn intervals(&self) -> ([f64; TAP_HISTORY], usize) {
        let mut out = [0.0; TAP_HISTORY];
        let taps = &self.taps[..self.taps()];
        let mut n = 0;
        for (slot, w) in out.iter_mut().zip(taps.windows(2)) {
            *slot = w[1].0.saturating_sub(w[0].0) as f64;
            n += 1;
        }
        (out, n)
    }

    fn median_interval(&self) -> Option<f64> {
        let (iv, n) = self.intervals();
        median(&iv[..n])
    }
}

/// Median of a small slice (sorted copy on the stack); mean of the middle two for even sizes.
fn median(xs: &[f64]) -> Option<f64> {
    if xs.is_empty() || xs.len() > TAP_HISTORY {
        return None;
    }
    let mut buf = [0.0f64; TAP_HISTORY];
    let s = &mut buf[..xs.len()];
    s.copy_from_slice(xs);
    s.sort_unstable_by(f64::total_cmp);
    let mid = s.len() / 2;
    Some(if s.len() % 2 == 1 {
        s[mid]
    } else {
        0.5 * (s[mid - 1] + s[mid])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const MS: u64 = 1_000_000;

    fn run(tt: &mut TapTempo, times_ms: &[u64]) -> Option<f64> {
        let mut last = None;
        for t in times_ms {
            last = tt.tap(MonoNs(t * MS));
        }
        last
    }

    #[test]
    fn steady_taps_give_the_tempo() {
        let mut tt = TapTempo::new();
        assert_eq!(tt.tap(MonoNs(1_000 * MS)), None, "one tap: no estimate");
        assert_eq!(tt.tap(MonoNs(1_500 * MS)), Some(120.0));
        assert_eq!(run(&mut tt, &[2_000, 2_500, 3_000]), Some(120.0));
        assert_eq!(tt.taps(), 5);
    }

    #[test]
    fn outliers_are_ignored_and_rounding_is_to_a_tenth() {
        let mut tt = TapTempo::new();
        // 128 BPM ≈ 468.75 ms; one late tap (+150 ms) and its early follower.
        let t = [0, 469, 938, 1_406, 1_875, 2_494, 2_813, 3_281];
        let bpm = run(&mut tt, &t).expect("bpm");
        // Kept: 469, 469, 468, 469, 468 (the 619/319 pair is out) → 468.6 ms → 128.04 → 128.0.
        assert_eq!(bpm, 128.0);
    }

    #[test]
    fn history_is_a_window_of_eight() {
        let mut tt = TapTempo::new();
        let mut t = 0;
        for _ in 0..8 {
            tt.tap(MonoNs(t * MS));
            t += 1_000; // 60 BPM
        }
        // Speed up gradually: 900 ms; the window drops the oldest intervals.
        let mut bpm = None;
        for _ in 0..8 {
            bpm = tt.tap(MonoNs(t * MS));
            t += 900;
        }
        assert_eq!(tt.taps(), TAP_HISTORY);
        assert_eq!(bpm, Some(66.7));
    }

    #[test]
    fn long_gaps_restart_the_run() {
        let mut tt = TapTempo::new();
        run(&mut tt, &[0, 500, 1_000]);
        // 2.1 s later: new run.
        assert_eq!(tt.tap(MonoNs(3_100 * MS)), None);
        assert_eq!(tt.taps(), 1);
        // 2.5 × median: with 300 ms taps, a 900 ms gap restarts.
        let mut tt = TapTempo::new();
        run(&mut tt, &[0, 300, 600]);
        assert_eq!(tt.tap(MonoNs(1_500 * MS)), None);
        // Time going backwards restarts too.
        assert_eq!(tt.tap(MonoNs(1_000 * MS)), None);
        assert_eq!(tt.taps(), 1);
        tt.reset();
        assert_eq!(tt.taps(), 0);
        assert_eq!(tt.bpm(), None);
    }

    #[test]
    fn tempo_is_clamped() {
        let mut tt = TapTempo::new();
        assert_eq!(run(&mut tt, &[0, 100, 200]), Some(TAP_BPM_MAX));
        let mut tt = TapTempo::new();
        assert_eq!(run(&mut tt, &[0, 1_900, 3_800]), Some(TAP_BPM_MIN));
        let mut tt = TapTempo::new();
        // Two taps at the same instant: zero interval, no estimate.
        assert_eq!(run(&mut tt, &[0, 0]), None);
    }

    proptest! {
        #[test]
        fn jittered_taps_stay_near_the_tempo(
            bpm in 60.0f64..200.0,
            jitter in prop::collection::vec(-5.0f64..5.0, 8),
        ) {
            let period_ms = 60_000.0 / bpm;
            let mut tt = TapTempo::new();
            let mut est = None;
            for (k, j) in jitter.iter().enumerate() {
                let t = 10_000.0 + k as f64 * period_ms + j;
                est = tt.tap(MonoNs((t * MS as f64) as u64));
            }
            let est = est.expect("estimate");
            // ±5 ms jitter on each tap: the mean interval moves by at most 10 ms / 7.
            let lo = 60_000.0 / (period_ms + 10.0 / 7.0) - 0.1;
            let hi = 60_000.0 / (period_ms - 10.0 / 7.0) + 0.1;
            prop_assert!(est >= lo && est <= hi, "{} not in [{}, {}]", est, lo, hi);
            prop_assert!((est * 10.0).fract().abs() < 1e-6 || (est * 10.0).fract() > 1.0 - 1e-6);
        }
    }
}
