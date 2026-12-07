//! Emergency output overrides (01 §16.2) and per-frame flags.
//!
//! [`OutputOverrides`] is a block of atomics shared (via `Arc`) by Control, Supervisor, the
//! signal handler and Output. Output reads it on every send, so blackout works even if Render
//! is stalled.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use bitflags::bitflags;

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
            master_dim: f32::from_bits(self.master_dim.load(Ordering::Acquire)),
            stall_dim: f32::from_bits(self.stall_dim.load(Ordering::Acquire)),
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
}
