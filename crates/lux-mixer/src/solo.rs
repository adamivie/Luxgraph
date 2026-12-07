//! Solo / mute resolution (05 §4.2): per-frame bit operations over strip bitsets, no
//! allocation.
//!
//! Semantics (solo-in-place):
//! * `M[i]`: the strip or one of its ancestor groups is muted. Muted strips are silent, sends
//!   included (05 §6.3).
//! * `audible[i]` (composites into the master mix): `!M[i]` and either no strip is soloed, or
//!   it is `solo_safe`, or it is a bus and no bus is soloed (returns stay audible), or it, an
//!   ancestor or a descendant is soloed. The master is always audible.
//! * `feeder[i]`: the strip sends to a soloed bus. Soloing a return keeps the strips that feed
//!   it running (their sends reach the bus) without showing them in the mix.
//! * `active[i]` (evaluated; scope, inserts and sends run): `!M[i]` and audible, a feeder, or
//!   a descendant of a feeder group (the group's frame is built from all its children).
//! * `contributes[i]` (composites into its parent): `audible[i]` or a descendant of a feeder;
//!   for strips whose parent is the master accumulator this is `audible[i]`.
//!
//! The solo matrix test (`tests/solo_matrix.rs`) pins these rules on ≥ 40 cases.
//!
//! **Owner:** mixer agent.

use crate::program::{MAX_STRIPS, MixerProgram, NO_PARENT, StripKind};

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

    /// Set or clear bit `i` (ignored for `i >= MAX_STRIPS`).
    pub fn assign(&mut self, i: u16, on: bool) {
        if let Some(w) = self.0.get_mut(usize::from(i) / 64) {
            if on {
                *w |= 1 << (i % 64);
            } else {
                *w &= !(1 << (i % 64));
            }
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

    /// `self & other` has any bit set.
    #[must_use]
    pub fn intersects(&self, other: &Self) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }

    /// Bitwise and.
    #[must_use]
    pub fn and(&self, other: &Self) -> Self {
        let mut out = *self;
        for (a, b) in out.0.iter_mut().zip(&other.0) {
            *a &= b;
        }
        out
    }

    /// Bitwise or.
    #[must_use]
    pub fn or(&self, other: &Self) -> Self {
        let mut out = *self;
        for (a, b) in out.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
        out
    }

    /// Clear all bits.
    pub fn clear(&mut self) {
        self.0 = [0; STRIP_WORDS];
    }
}

/// Resolved masks for one frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SoloMasks {
    /// Strips that contribute to the master mix (directly or through their groups).
    pub audible: StripBits,
    /// Strips that are evaluated and whose scope, inserts and sends run.
    pub active: StripBits,
    /// Strips that composite into their parent accumulator.
    pub contributes: StripBits,
}

/// Resolve solo/mute from the live values (`mute`, `solo`, `solo_safe` per strip) and the
/// program's parent/send topology (see the module docs). RT-safe: bit operations only.
#[must_use]
pub fn resolve(
    prog: &MixerProgram,
    mute: &StripBits,
    solo: &StripBits,
    solo_safe: &StripBits,
) -> SoloMasks {
    let r = &prog.routing;
    let n = prog.strips.len().min(MAX_STRIPS);
    let any_solo = solo.any();
    let bus_soloed = solo.intersects(&r.is_bus);
    let mut out = SoloMasks::default();
    // Feeders of a soloed bus.
    let mut feeder = StripBits::default();
    for i in 0..n {
        let Ok(i) = u16::try_from(i) else { break };
        if r.send_targets
            .get(usize::from(i))
            .is_some_and(|t| t.intersects(solo))
        {
            feeder.set(i);
        }
    }
    let empty = StripBits::default();
    for (idx, strip) in prog.strips.iter().enumerate().take(n) {
        let Ok(i) = u16::try_from(idx) else { break };
        if strip.kind == StripKind::Master {
            out.audible.set(i);
            out.active.set(i);
            out.contributes.set(i);
            continue;
        }
        let ancestors = r.ancestors.get(idx).unwrap_or(&empty);
        let descendants = r.descendants.get(idx).unwrap_or(&empty);
        if mute.get(i) || mute.intersects(ancestors) {
            continue;
        }
        let audible = !any_solo
            || solo_safe.get(i)
            || (r.is_bus.get(i) && !bus_soloed)
            || solo.get(i)
            || solo.intersects(ancestors)
            || solo.intersects(descendants);
        let under_feeder = feeder.intersects(ancestors);
        out.audible.assign(i, audible);
        out.active
            .assign(i, audible || feeder.get(i) || under_feeder);
        let top = r.parent.get(idx).is_none_or(|p| *p == NO_PARENT);
        out.contributes.assign(i, audible || (!top && under_feeder));
    }
    out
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
        b.assign(0, false);
        assert!(!b.get(0));
        let mut c = StripBits::default();
        c.set(511);
        assert!(b.intersects(&c));
        assert_eq!(b.and(&c), c);
        c.set(3);
        assert!(b.or(&c).get(3));
        c.clear();
        assert!(!c.any());
    }
}
