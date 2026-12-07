//! Time value types (01 §4.1, 06 §3.1).
//!
//! * [`MonoNs`] — engine monotonic time, nanoseconds since the engine clock origin (process
//!   start). The only time base for animation (rule C1: never the wall clock).
//! * [`DeltaNs`] — signed nanosecond offsets (lateness, drift).
//! * [`FrameIndex`] — render tick index on the absolute frame grid (01 §4.3).
//! * [`Beats`] — musical time in quarter-note beats (`f64`).
//! * [`Epoch`] / [`DocRev`] — monotonic counters for published shows and document revisions.
//! * [`Tick`], [`PPQ`], [`Micros`], [`SongTime`] — arrangement / transport units (06 §3.1).
//!
//! All arithmetic on these types saturates instead of wrapping or panicking: a clock anomaly
//! must never crash the RT path.

use std::fmt;
use std::ops::{Add, AddAssign, Sub};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const NS_PER_SEC: f64 = 1_000_000_000.0;

/// Engine monotonic time in nanoseconds since the engine clock origin.
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MonoNs(pub u64);

impl MonoNs {
    /// The clock origin.
    pub const ZERO: Self = Self(0);
    /// The far future (used as "never").
    pub const MAX: Self = Self(u64::MAX);

    /// From a duration since the origin (saturating at `u64::MAX` ns ≈ 584 years).
    #[inline]
    #[must_use]
    pub fn from_duration(d: Duration) -> Self {
        Self(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
    }

    /// From seconds since the origin; negative and NaN map to zero.
    #[inline]
    #[must_use]
    pub fn from_secs_f64(s: f64) -> Self {
        if s.is_nan() || s <= 0.0 {
            return Self::ZERO;
        }
        // `as` saturates for out-of-range floats.
        Self((s * NS_PER_SEC) as u64)
    }

    /// Seconds since the origin.
    #[inline]
    #[must_use]
    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / NS_PER_SEC
    }

    /// Duration since the origin.
    #[inline]
    #[must_use]
    pub const fn as_duration(self) -> Duration {
        Duration::from_nanos(self.0)
    }

    /// `self + d`, saturating.
    #[inline]
    #[must_use]
    pub fn saturating_add(self, d: Duration) -> Self {
        Self(
            self.0
                .saturating_add(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        )
    }

    /// `self − d`, saturating at zero.
    #[inline]
    #[must_use]
    pub fn saturating_sub(self, d: Duration) -> Self {
        Self(
            self.0
                .saturating_sub(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        )
    }

    /// Unsigned elapsed time from `earlier` to `self` (zero if `earlier` is later).
    #[inline]
    #[must_use]
    pub fn saturating_since(self, earlier: MonoNs) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    /// Adds a nanosecond count, saturating.
    #[inline]
    #[must_use]
    pub const fn add_ns(self, ns: u64) -> Self {
        Self(self.0.saturating_add(ns))
    }
}

impl fmt::Display for MonoNs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:.6}s", self.as_secs_f64())
    }
}

impl Sub for MonoNs {
    type Output = DeltaNs;
    /// Signed difference `self − rhs`, saturating at `i64` bounds.
    #[inline]
    fn sub(self, rhs: MonoNs) -> DeltaNs {
        let d = i128::from(self.0) - i128::from(rhs.0);
        DeltaNs(i64::try_from(d).unwrap_or(if d < 0 { i64::MIN } else { i64::MAX }))
    }
}

impl Add<DeltaNs> for MonoNs {
    type Output = MonoNs;
    /// Applies a signed offset, saturating at zero and `u64::MAX`.
    #[inline]
    fn add(self, rhs: DeltaNs) -> MonoNs {
        if rhs.0 >= 0 {
            MonoNs(self.0.saturating_add(rhs.0.unsigned_abs()))
        } else {
            MonoNs(self.0.saturating_sub(rhs.0.unsigned_abs()))
        }
    }
}

impl Add<Duration> for MonoNs {
    type Output = MonoNs;
    #[inline]
    fn add(self, rhs: Duration) -> MonoNs {
        self.saturating_add(rhs)
    }
}

impl AddAssign<Duration> for MonoNs {
    #[inline]
    fn add_assign(&mut self, rhs: Duration) {
        *self = self.saturating_add(rhs);
    }
}

/// Signed duration in nanoseconds (offsets, lateness, drift).
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct DeltaNs(pub i64);

impl DeltaNs {
    /// Zero offset.
    pub const ZERO: Self = Self(0);

    /// From an unsigned duration (saturating).
    #[inline]
    #[must_use]
    pub fn from_duration(d: Duration) -> Self {
        Self(i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
    }

    /// Value in seconds.
    #[inline]
    #[must_use]
    pub fn as_secs_f64(self) -> f64 {
        self.0 as f64 / NS_PER_SEC
    }

    /// Absolute value as an unsigned duration.
    #[inline]
    #[must_use]
    pub const fn abs_duration(self) -> Duration {
        Duration::from_nanos(self.0.unsigned_abs())
    }

    /// The positive part as a duration (zero when negative).
    #[inline]
    #[must_use]
    pub const fn positive_duration(self) -> Duration {
        if self.0 > 0 {
            Duration::from_nanos(self.0.unsigned_abs())
        } else {
            Duration::ZERO
        }
    }

    /// True when negative.
    #[inline]
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }
}

/// Render frame number on the absolute frame grid (not "since start": see 01 §4.3).
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct FrameIndex(pub u64);

impl FrameIndex {
    /// The next frame index (saturating).
    #[inline]
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

impl Add<u64> for FrameIndex {
    type Output = FrameIndex;
    #[inline]
    fn add(self, rhs: u64) -> FrameIndex {
        FrameIndex(self.0.saturating_add(rhs))
    }
}

/// Musical time in quarter-note beats.
#[derive(Copy, Clone, Default, PartialEq, PartialOrd, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Beats(pub f64);

impl Beats {
    /// Fractional part in `[0, 1)` (beat phase). Returns 0 for non-finite input.
    #[inline]
    #[must_use]
    pub fn phase(self) -> f64 {
        if !self.0.is_finite() {
            return 0.0;
        }
        self.0 - self.0.floor()
    }

    /// Beats elapsed over `d` at `bpm`.
    #[inline]
    #[must_use]
    pub fn from_duration(d: Duration, bpm: f64) -> Self {
        Self(d.as_secs_f64() * bpm / 60.0)
    }
}

impl Add for Beats {
    type Output = Beats;
    #[inline]
    fn add(self, rhs: Beats) -> Beats {
        Beats(self.0 + rhs.0)
    }
}

/// Monotonic id of a published `CompiledShow` (01 §1.3). `Epoch(0)` is the empty boot show.
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Epoch(pub u64);

impl Epoch {
    /// The empty show Render starts with.
    pub const BOOT: Self = Self(0);

    /// The following epoch (saturating).
    #[inline]
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Monotonic Document revision; incremented once per applied command batch (01 §5.1 D3).
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct DocRev(pub u64);

impl DocRev {
    /// The following revision (saturating).
    #[inline]
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Pulses (ticks) per quarter note for musical document positions (06 §3.1).
pub const PPQ: i64 = 960;

/// Musical document position: 1/[`PPQ`] beat. Integer so that sorting, equality and
/// serialization are exact (06 K1).
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Tick(pub i64);

impl Tick {
    /// Converts to beats.
    #[inline]
    #[must_use]
    pub fn to_beats(self) -> Beats {
        Beats(self.0 as f64 / PPQ as f64)
    }

    /// Nearest tick to `b` beats (round half away from zero; saturating).
    #[inline]
    #[must_use]
    pub fn from_beats(b: Beats) -> Self {
        Self((b.0 * PPQ as f64).round() as i64)
    }
}

/// Absolute song time in microseconds (06 §3.1).
#[derive(
    Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Micros(pub i64);

/// RT-side song position: seconds and beats at the same instant (06 §3.1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SongTime {
    /// Song seconds.
    pub secs: f64,
    /// Song beats (quarter notes).
    pub beats: f64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn mono_sub_and_add_saturate() {
        assert_eq!(MonoNs(10) - MonoNs(15), DeltaNs(-5));
        assert_eq!(MonoNs(u64::MAX) - MonoNs(0), DeltaNs(i64::MAX));
        assert_eq!(MonoNs(0) - MonoNs(u64::MAX), DeltaNs(i64::MIN));
        assert_eq!(MonoNs(3) + DeltaNs(-10), MonoNs(0));
        assert_eq!(MonoNs(u64::MAX - 1) + DeltaNs(10), MonoNs::MAX);
        assert_eq!(MonoNs(5).saturating_since(MonoNs(9)), Duration::ZERO);
    }

    #[test]
    fn secs_conversions() {
        assert_eq!(MonoNs::from_secs_f64(1.5), MonoNs(1_500_000_000));
        assert_eq!(MonoNs::from_secs_f64(-1.0), MonoNs::ZERO);
        assert_eq!(MonoNs::from_secs_f64(f64::NAN), MonoNs::ZERO);
        assert_eq!(MonoNs::from_secs_f64(f64::INFINITY), MonoNs::MAX);
        assert!((MonoNs(250_000_000).as_secs_f64() - 0.25).abs() < 1e-12);
    }

    #[test]
    fn beats_phase() {
        assert!((Beats(3.25).phase() - 0.25).abs() < 1e-12);
        assert!((Beats(-0.25).phase() - 0.75).abs() < 1e-12);
        assert_eq!(Beats(f64::NAN).phase(), 0.0);
        let b = Beats::from_duration(Duration::from_secs(30), 120.0);
        assert!((b.0 - 60.0).abs() < 1e-12);
    }

    #[test]
    fn ticks() {
        assert_eq!(Tick(960).to_beats(), Beats(1.0));
        assert_eq!(Tick::from_beats(Beats(0.5)), Tick(480));
    }

    #[test]
    fn serde_is_transparent() {
        assert_eq!(serde_json::to_string(&MonoNs(7)).unwrap(), "7");
        assert_eq!(serde_json::to_string(&Epoch(3)).unwrap(), "3");
        let s: SongTime = serde_json::from_str(r#"{"secs":1.0,"beats":2.0}"#).unwrap();
        assert_eq!(
            s,
            SongTime {
                secs: 1.0,
                beats: 2.0
            }
        );
    }

    proptest! {
        #[test]
        fn add_sub_inverse(a in 0u64..u64::MAX / 2, d in -(i64::MAX / 4)..(i64::MAX / 4)) {
            let t = MonoNs(a) + DeltaNs(d);
            if i128::from(a) + i128::from(d) >= 0 {
                prop_assert_eq!(t - MonoNs(a), DeltaNs(d));
            } else {
                prop_assert_eq!(t, MonoNs::ZERO);
            }
        }
    }
}
