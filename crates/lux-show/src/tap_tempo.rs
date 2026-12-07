//! Tap tempo (05 §8.4): BPM from the last taps (median of up to 8 intervals, reset after a 2 s
//! gap), applied to the transport as a `TransportEvent` from Control. Fixed-size, no allocation.
//!
//! **Owner:** mixer agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_core::time::MonoNs;

/// Taps remembered.
pub const TAP_HISTORY: usize = 8;

/// Tap tempo estimator.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TapTempo {
    taps: [MonoNs; TAP_HISTORY],
    len: u8,
}

impl TapTempo {
    /// Register a tap at `t`; returns the new BPM estimate once at least two taps are in range.
    pub fn tap(&mut self, t: MonoNs) -> Option<f64> {
        let _ = (t, &mut self.taps, self.len);
        unimplemented!("owner: mixer agent")
    }

    /// Forget all taps.
    pub fn reset(&mut self) {
        self.len = 0;
    }
}
