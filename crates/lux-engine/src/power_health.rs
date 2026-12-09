//! `HealthIssue::PowerLimiting{psu}` (04 §6.5): Control watches the power meters of the
//! published readbacks (≤ 30 Hz) and raises a warning for a PSU whose gain stayed below
//! [`RAISE_BELOW`] for more than [`RAISE_AFTER`]; the issue clears once the gain has stayed at
//! or above [`CLEAR_AT`] for [`CLEAR_AFTER`] (hysteresis: a gain between the two thresholds
//! neither raises nor clears), or when the PSU leaves the plan.
//!
//! An estimate-only PSU reports the gain its limiter *would* apply, so an overloaded supply
//! without limiting raises the issue too: the designer should fix the content or add supplies.

use std::time::{Duration, Instant};

use lux_api::proto::{HealthIssue, PsuMeterMsg};

/// Gain below which limiting counts as heavy.
pub const RAISE_BELOW: f32 = 0.7;
/// Heavy limiting must last longer than this to raise the issue.
pub const RAISE_AFTER: Duration = Duration::from_secs(5);
/// Gain at or above which the limiting counts as over.
pub const CLEAR_AT: f32 = 0.8;
/// The gain must stay at or above [`CLEAR_AT`] this long to clear a raised issue.
pub const CLEAR_AFTER: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct Track {
    psu: String,
    /// Gain below [`RAISE_BELOW`] since.
    low_since: Option<(Instant, u64)>,
    /// Gain at or above [`CLEAR_AT`] since (while raised).
    high_since: Option<Instant>,
    /// Raised: when the sustained limiting began (Unix ms).
    raised: Option<u64>,
}

/// The sustained-limiting state of every PSU (Control thread).
#[derive(Debug, Default)]
pub struct PowerHealth {
    tracks: Vec<Track>,
}

impl PowerHealth {
    /// Feeds one readback's power meters observed at `now` (`unix_ms` is the same instant
    /// on the wall clock, for `since_ms`). PSUs missing from `meters` are forgotten.
    pub fn observe(&mut self, meters: &[PsuMeterMsg], now: Instant, unix_ms: u64) {
        self.tracks
            .retain(|t| meters.iter().any(|m| m.psu == t.psu));
        for m in meters {
            let i = match self.tracks.iter().position(|t| t.psu == m.psu) {
                Some(i) => i,
                None => {
                    self.tracks.push(Track {
                        psu: m.psu.clone(),
                        low_since: None,
                        high_since: None,
                        raised: None,
                    });
                    self.tracks.len() - 1
                }
            };
            let t = &mut self.tracks[i];
            let g = if m.gain_min.is_finite() {
                m.gain_min
            } else {
                1.0
            };
            if g < RAISE_BELOW {
                t.high_since = None;
                let (since, since_ms) = *t.low_since.get_or_insert((now, unix_ms));
                if t.raised.is_none() && now.saturating_duration_since(since) > RAISE_AFTER {
                    t.raised = Some(since_ms);
                }
            } else {
                t.low_since = None;
                if g >= CLEAR_AT {
                    if t.raised.is_some() {
                        let since = *t.high_since.get_or_insert(now);
                        if now.saturating_duration_since(since) >= CLEAR_AFTER {
                            t.raised = None;
                            t.high_since = None;
                        }
                    }
                } else {
                    t.high_since = None;
                }
            }
        }
    }

    /// Forgets every PSU (no show, engine stopped).
    pub fn clear(&mut self) {
        self.tracks.clear();
    }

    /// The raised issues, in meter (PSU) order.
    #[must_use]
    pub fn issues(&self) -> Vec<HealthIssue> {
        self.tracks
            .iter()
            .filter_map(|t| {
                t.raised.map(|since_ms| HealthIssue::PowerLimiting {
                    psu: t.psu.clone(),
                    since_ms,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meter(psu: &str, gain_min: f32) -> PsuMeterMsg {
        PsuMeterMsg {
            psu: psu.to_owned(),
            est_a: 10.0,
            out_a: 10.0 * gain_min,
            gain_min,
            limiting: gain_min < 1.0,
            est_w: 50.0,
        }
    }

    /// Feeds `gain` at 30 Hz for `secs` seconds from `*t`.
    fn feed(h: &mut PowerHealth, t: &mut Instant, ms: &mut u64, gains: &[(&str, f32)], secs: f32) {
        let step = Duration::from_millis(33);
        let end = *t + Duration::from_secs_f32(secs);
        while *t < end {
            let m: Vec<_> = gains.iter().map(|(p, g)| meter(p, *g)).collect();
            h.observe(&m, *t, *ms);
            *t += step;
            *ms += 33;
        }
    }

    #[test]
    fn raises_after_five_seconds_below_point_seven_and_clears_with_hysteresis() {
        let mut h = PowerHealth::default();
        let mut t = Instant::now();
        let mut ms = 1_000_000u64;
        // Brief or mild limiting never raises.
        feed(&mut h, &mut t, &mut ms, &[("a", 0.5)], 4.5);
        feed(&mut h, &mut t, &mut ms, &[("a", 0.75)], 0.1);
        feed(&mut h, &mut t, &mut ms, &[("a", 0.5)], 4.5);
        feed(&mut h, &mut t, &mut ms, &[("a", 0.72)], 10.0);
        assert!(h.issues().is_empty());
        // Sustained: raised once the 5 s have passed, with the start time.
        let start = ms;
        feed(&mut h, &mut t, &mut ms, &[("a", 0.6), ("b", 1.0)], 5.2);
        assert_eq!(
            h.issues(),
            vec![HealthIssue::PowerLimiting {
                psu: "a".into(),
                since_ms: start
            }]
        );
        // Inside the hysteresis band (0.7 ≤ g < 0.8) it stays raised.
        feed(&mut h, &mut t, &mut ms, &[("a", 0.75), ("b", 1.0)], 10.0);
        assert_eq!(h.issues().len(), 1);
        // At or above 0.8, but not for 2 s: still raised.
        feed(&mut h, &mut t, &mut ms, &[("a", 0.9), ("b", 1.0)], 1.5);
        feed(&mut h, &mut t, &mut ms, &[("a", 0.75), ("b", 1.0)], 0.1);
        feed(&mut h, &mut t, &mut ms, &[("a", 0.9), ("b", 1.0)], 1.5);
        assert_eq!(h.issues().len(), 1);
        // 2 s at or above 0.8 clears it.
        feed(&mut h, &mut t, &mut ms, &[("a", 0.95), ("b", 1.0)], 2.2);
        assert!(h.issues().is_empty());
    }

    #[test]
    fn a_psu_leaving_the_plan_clears_its_issue() {
        let mut h = PowerHealth::default();
        let mut t = Instant::now();
        let mut ms = 0u64;
        feed(&mut h, &mut t, &mut ms, &[("a", 0.2)], 6.0);
        assert_eq!(h.issues().len(), 1);
        h.observe(&[], t, ms);
        assert!(h.issues().is_empty());
        feed(&mut h, &mut t, &mut ms, &[("a", 0.2)], 6.0);
        h.clear();
        assert!(h.issues().is_empty());
    }
}
