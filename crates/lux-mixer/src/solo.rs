//! Solo / mute resolution (05 §4.2): per-frame bit operations over strip bitsets, no
//! allocation. A strip is audible iff not muted, and either no strip is soloed or it is soloed,
//! an ancestor/descendant of a soloed strip, or `solo_safe`.
//!
//! The M1d solo matrix test (≥ 40 cases: groups × buses × solo_safe × mute) lives in
//! `tests/solo_matrix.rs` (mixer owner).
//!
//! **Owner:** mixer agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use crate::program::{MAX_STRIPS, MixerProgram};

/// Words of a strip bitset.
pub const STRIP_WORDS: usize = MAX_STRIPS.div_ceil(64);

/// Fixed-size strip bitset.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StripBits(pub [u64; STRIP_WORDS]);

impl StripBits {
    /// Set bit `i` (ignored for `i >= MAX_STRIPS`).
    pub fn set(&mut self, i: u16) {
        if let Some(w) = self.0.get_mut(usize::from(i) / 64) {
            *w |= 1 << (i % 64);
        }
    }

    /// Test bit `i` (`false` for `i >= MAX_STRIPS`).
    #[must_use]
    pub fn get(&self, i: u16) -> bool {
        self.0
            .get(usize::from(i) / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// Any bit set.
    #[must_use]
    pub fn any(&self) -> bool {
        self.0.iter().any(|w| *w != 0)
    }
}

/// Resolved masks for one frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SoloMasks {
    /// Strips that contribute to master.
    pub audible: StripBits,
}

/// Resolve solo/mute from the live slot values (`solo`, `mute`, `solo_safe` per strip) and the
/// program's parent/send topology.
#[must_use]
pub fn resolve(
    prog: &MixerProgram,
    mute: &StripBits,
    solo: &StripBits,
    solo_safe: &StripBits,
) -> SoloMasks {
    let _ = (prog, mute, solo, solo_safe);
    unimplemented!("owner: mixer agent")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_roundtrip_and_bounds() {
        let mut b = StripBits::default();
        assert!(!b.any());
        b.set(0);
        b.set(511);
        b.set(600);
        assert!(b.get(0) && b.get(511) && !b.get(1) && !b.get(600));
        assert!(b.any());
    }
}
