//! Emergency output overrides (01 §16.2) and per-frame flags.
//!
//! [`OutputOverrides`] is a block of atomics shared (via `Arc`) by Control, Supervisor, the
//! signal handler and Output. Output reads it on every send, so blackout works even if Render
//! is stalled.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use bitflags::bitflags;

use crate::time::MonoNs;

bitflags! {
    /// Per-frame status flags (`FrameOut.flags`, `FrameStats.flags`).
    #[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
    pub struct FrameFlags: u8 {
        /// The frame was rendered after its deadline.
        const LATE = 1 << 0;
        /// Something was degraded (quarantined node, skipped work).
        const DEGRADED = 1 << 1;
        /// The frame is black (no show / blackout policy).
        const BLACK = 1 << 2;
        /// Output is frozen on this frame.
        const FROZEN = 1 << 3;
        /// GPU backend: no newer master download had completed, so the tick presented the
        /// held (previous) frame (01 §8.4; device lost, or the GPU behind the 60 Hz grid).
        const GPU_HELD = 1 << 4;
        /// GPU backend: the GPU had not finished any of the frames still in flight (all
        /// readback entries pending), so this tick's GPU work was not submitted (backpressure:
        /// the queue never grows beyond the readback depth; 01 §8.4). Implies `GPU_HELD` unless
        /// an older download completed meanwhile.
        const GPU_BEHIND = 1 << 5;
    }
}

/// What Output does while Render is stalled (01 §16.1 `watchdog.render_stall`), in the
/// compact form Output reads from [`OutputOverrides`] (packed into one atomic word).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum StallPolicyRt {
    /// Keep resending the last good frame (default).
    #[default]
    Hold,
    /// Hold for `after_ms`, then fade the held frame to black over `fade_ms` (via `stall_dim`).
    FadeToBlack {
        /// Hold time before the fade, ms (saturates at 2^24 − 1).
        after_ms: u32,
        /// Fade duration, ms (saturates at 2^24 − 1).
        fade_ms: u32,
    },
    /// Black as soon as the stall is detected.
    Blackout,
}

impl StallPolicyRt {
    const MS_MASK: u64 = (1 << 24) - 1;

    /// Packs into one word: bits 0–7 mode, 8–31 `after_ms`, 32–55 `fade_ms`.
    #[must_use]
    pub const fn pack(self) -> u64 {
        match self {
            Self::Hold => 0,
            Self::FadeToBlack { after_ms, fade_ms } => {
                let a = if (after_ms as u64) > Self::MS_MASK {
                    Self::MS_MASK
                } else {
                    after_ms as u64
                };
                let f = if (fade_ms as u64) > Self::MS_MASK {
                    Self::MS_MASK
                } else {
                    fade_ms as u64
                };
                1 | (a << 8) | (f << 32)
            }
            Self::Blackout => 2,
        }
    }

    /// Inverse of [`Self::pack`]; unknown modes decode as [`StallPolicyRt::Hold`].
    #[must_use]
    pub const fn unpack(w: u64) -> Self {
        match w & 0xff {
            1 => Self::FadeToBlack {
                after_ms: ((w >> 8) & Self::MS_MASK) as u32,
                fade_ms: ((w >> 32) & Self::MS_MASK) as u32,
            },
            2 => Self::Blackout,
            _ => Self::Hold,
        }
    }

    /// The stall fader value (`stall_dim`, 0..1) `stalled_for_ns` into a Render stall.
    #[must_use]
    pub fn dim_after(self, stalled_for_ns: u64) -> f32 {
        match self {
            Self::Hold => 1.0,
            Self::Blackout => 0.0,
            Self::FadeToBlack { after_ms, fade_ms } => {
                let after = u64::from(after_ms) * 1_000_000;
                if stalled_for_ns <= after {
                    return 1.0;
                }
                let fade = u64::from(fade_ms) * 1_000_000;
                if fade == 0 {
                    return 0.0;
                }
                let into = stalled_for_ns - after;
                if into >= fade {
                    0.0
                } else {
                    // Precision loss is irrelevant here: the result is a 0..1 fader value.
                    #[allow(clippy::cast_precision_loss)]
                    let x = 1.0 - (into as f64 / fade as f64);
                    #[allow(clippy::cast_possible_truncation)]
                    let x = x as f32;
                    x.clamp(0.0, 1.0)
                }
            }
        }
    }
}

/// Emergency override atomics. Cache-line aligned to avoid false sharing.
#[derive(Debug)]
#[repr(align(64))]
pub struct OutputOverrides {
    armed: AtomicBool,
    blackout: AtomicBool,
    freeze: AtomicBool,
    master_dim: AtomicU32,
    stall_dim: AtomicU32,
    generation: AtomicU64,
    /// `MonoNs` at which the Supervisor saw Render stall (0 = Render is running).
    render_stalled_since: AtomicU64,
    /// [`StallPolicyRt::pack`]ed stall policy.
    stall_policy: AtomicU64,
}

/// A consistent-enough snapshot of [`OutputOverrides`] for one send.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct OverrideSnapshot {
    /// Sending enabled at all.
    pub armed: bool,
    /// Send all-zero data.
    pub blackout: bool,
    /// Keep sending the previous frame.
    pub freeze: bool,
    /// Emergency scale on encoded bytes, 0..1.
    pub master_dim: f32,
    /// Output's own stall fader, 0..1.
    pub stall_dim: f32,
    /// Set while the Supervisor reports Render as stalled (01 §16.1): since when.
    pub render_stalled_since: Option<MonoNs>,
    /// The stall policy Output executes while `render_stalled_since` is set.
    pub stall_policy: StallPolicyRt,
}

impl OverrideSnapshot {
    /// Combined scale (`master_dim * stall_dim`, or 0 under blackout).
    #[must_use]
    pub fn scale(&self) -> f32 {
        if self.blackout {
            0.0
        } else {
            self.master_dim * self.stall_dim
        }
    }
}

impl OutputOverrides {
    /// Initial state: `armed` as given, no blackout/freeze, dims at 1.
    #[must_use]
    pub const fn new(armed: bool) -> Self {
        Self {
            armed: AtomicBool::new(armed),
            blackout: AtomicBool::new(false),
            freeze: AtomicBool::new(false),
            master_dim: AtomicU32::new(0x3f80_0000), // 1.0f32
            stall_dim: AtomicU32::new(0x3f80_0000),
            generation: AtomicU64::new(0),
            render_stalled_since: AtomicU64::new(0),
            stall_policy: AtomicU64::new(StallPolicyRt::Hold.pack()),
        }
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// Arms/disarms sending.
    pub fn set_armed(&self, on: bool) {
        self.armed.store(on, Ordering::Release);
        self.bump();
    }

    /// Sets blackout (async-signal-safe).
    pub fn set_blackout(&self, on: bool) {
        self.blackout.store(on, Ordering::Release);
        self.bump();
    }

    /// Toggles blackout, returning the new state (async-signal-safe; `SIGUSR1`).
    pub fn toggle_blackout(&self) -> bool {
        let new = !self.blackout.fetch_xor(true, Ordering::AcqRel);
        self.bump();
        new
    }

    /// Sets freeze.
    pub fn set_freeze(&self, on: bool) {
        self.freeze.store(on, Ordering::Release);
        self.bump();
    }

    /// Sets the emergency master dim (clamped to 0..1; NaN → 0).
    pub fn set_master_dim(&self, v: f32) {
        self.master_dim
            .store(clamp01(v).to_bits(), Ordering::Release);
        self.bump();
    }

    /// Sets the stall fader (Output only).
    pub fn set_stall_dim(&self, v: f32) {
        self.stall_dim
            .store(clamp01(v).to_bits(), Ordering::Release);
    }

    /// Supervisor: Render stalled at `since` (`Some`) or recovered (`None`). A stall at
    /// `MonoNs::ZERO` is recorded as 1 ns so it stays distinguishable from "running".
    pub fn set_render_stalled(&self, since: Option<MonoNs>) {
        let v = since.map_or(0, |t| t.0.max(1));
        let old = self.render_stalled_since.swap(v, Ordering::AcqRel);
        if (old == 0) != (v == 0) {
            self.bump();
        }
    }

    /// When Render was seen stalled, or `None` while it runs.
    #[must_use]
    pub fn render_stalled_since(&self) -> Option<MonoNs> {
        match self.render_stalled_since.load(Ordering::Acquire) {
            0 => None,
            t => Some(MonoNs(t)),
        }
    }

    /// Sets the Render stall policy Output executes (hot-reloadable `watchdog.render_stall`).
    pub fn set_stall_policy(&self, policy: StallPolicyRt) {
        self.stall_policy.store(policy.pack(), Ordering::Release);
        self.bump();
    }

    /// The current Render stall policy.
    #[must_use]
    pub fn stall_policy(&self) -> StallPolicyRt {
        StallPolicyRt::unpack(self.stall_policy.load(Ordering::Acquire))
    }

    /// The emergency master dim (0..1).
    #[must_use]
    pub fn master_dim(&self) -> f32 {
        f32::from_bits(self.master_dim.load(Ordering::Acquire))
    }

    /// The stall fader (0..1).
    #[must_use]
    pub fn stall_dim(&self) -> f32 {
        f32::from_bits(self.stall_dim.load(Ordering::Acquire))
    }

    /// Armed?
    #[must_use]
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    /// Blackout?
    #[must_use]
    pub fn blackout(&self) -> bool {
        self.blackout.load(Ordering::Acquire)
    }

    /// Frozen?
    #[must_use]
    pub fn freeze(&self) -> bool {
        self.freeze.load(Ordering::Acquire)
    }

    /// Change counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Loads all fields.
    #[must_use]
    pub fn load(&self) -> OverrideSnapshot {
        OverrideSnapshot {
            armed: self.armed(),
            blackout: self.blackout(),
            freeze: self.freeze(),
            master_dim: self.master_dim(),
            stall_dim: self.stall_dim(),
            render_stalled_since: self.render_stalled_since(),
            stall_policy: self.stall_policy(),
        }
    }
}

impl Default for OutputOverrides {
    fn default() -> Self {
        Self::new(false)
    }
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_toggles() {
        let o = OutputOverrides::new(false);
        let s = o.load();
        assert!(!s.armed && !s.blackout && !s.freeze);
        assert_eq!(s.master_dim, 1.0);
        assert_eq!(s.scale(), 1.0);
        assert!(o.toggle_blackout());
        assert!(o.blackout());
        assert_eq!(o.load().scale(), 0.0);
        assert!(!o.toggle_blackout());
        o.set_master_dim(2.0);
        assert_eq!(o.load().master_dim, 1.0);
        o.set_master_dim(f32::NAN);
        assert_eq!(o.load().master_dim, 0.0);
        assert!(o.generation() >= 4);
        assert_eq!(align_of::<OutputOverrides>(), 64);
    }

    #[test]
    fn stall_signal_and_policy() {
        let o = OutputOverrides::new(true);
        assert_eq!(o.render_stalled_since(), None);
        let g = o.generation();
        o.set_render_stalled(Some(MonoNs(0)));
        assert_eq!(o.render_stalled_since(), Some(MonoNs(1)));
        assert!(o.generation() > g);
        o.set_render_stalled(Some(MonoNs(500)));
        assert_eq!(o.load().render_stalled_since, Some(MonoNs(500)));
        o.set_render_stalled(None);
        assert_eq!(o.load().render_stalled_since, None);
        let p = StallPolicyRt::FadeToBlack {
            after_ms: 3000,
            fade_ms: 1000,
        };
        o.set_stall_policy(p);
        assert_eq!(o.stall_policy(), p);
        assert_eq!(o.load().stall_policy, p);
    }

    #[test]
    fn stall_policy_pack_round_trip_and_fader() {
        for p in [
            StallPolicyRt::Hold,
            StallPolicyRt::Blackout,
            StallPolicyRt::FadeToBlack {
                after_ms: 0,
                fade_ms: 0,
            },
            StallPolicyRt::FadeToBlack {
                after_ms: 3000,
                fade_ms: 1000,
            },
        ] {
            assert_eq!(StallPolicyRt::unpack(p.pack()), p);
        }
        let big = StallPolicyRt::FadeToBlack {
            after_ms: u32::MAX,
            fade_ms: u32::MAX,
        };
        assert_eq!(
            StallPolicyRt::unpack(big.pack()),
            StallPolicyRt::FadeToBlack {
                after_ms: (1 << 24) - 1,
                fade_ms: (1 << 24) - 1
            }
        );
        let ms = 1_000_000;
        let f = StallPolicyRt::FadeToBlack {
            after_ms: 3000,
            fade_ms: 1000,
        };
        assert_eq!(f.dim_after(0), 1.0);
        assert_eq!(f.dim_after(3000 * ms), 1.0);
        assert!((f.dim_after(3500 * ms) - 0.5).abs() < 1e-6);
        assert_eq!(f.dim_after(4000 * ms), 0.0);
        assert_eq!(f.dim_after(u64::MAX), 0.0);
        assert_eq!(StallPolicyRt::Hold.dim_after(u64::MAX), 1.0);
        assert_eq!(StallPolicyRt::Blackout.dim_after(0), 0.0);
        let instant = StallPolicyRt::FadeToBlack {
            after_ms: 10,
            fade_ms: 0,
        };
        assert_eq!(instant.dim_after(11 * ms), 0.0);
    }
}
