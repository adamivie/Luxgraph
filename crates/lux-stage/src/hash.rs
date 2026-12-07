//! Stable, platform-independent 64-bit hashing for versions and seeds.
//!
//! `std`'s `DefaultHasher` is not guaranteed stable across Rust releases, and `Hash` impls of
//! `usize` depend on the target width; versions and per-pixel seeds must not change with the
//! toolchain. This is FNV-1a 64 over explicitly little-endian encoded values, finished with a
//! SplitMix64 avalanche so close inputs give unrelated outputs.

use lux_model::doc::stage::EmitterId;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Incremental stable hasher.
#[derive(Clone, Debug)]
pub(crate) struct StableHasher(u64);

impl StableHasher {
    pub(crate) const fn new() -> Self {
        Self(FNV_OFFSET)
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) -> &mut Self {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(FNV_PRIME);
        }
        self
    }

    pub(crate) fn u8(&mut self, v: u8) -> &mut Self {
        self.bytes(&[v])
    }

    pub(crate) fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn u64(&mut self, v: u64) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn i32(&mut self, v: i32) -> &mut Self {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn f32(&mut self, v: f32) -> &mut Self {
        self.u32(v.to_bits())
    }

    pub(crate) fn emitter(&mut self, e: &EmitterId) -> &mut Self {
        match e {
            EmitterId::Prop(id) => self.u8(0).bytes(&id.to_u128().to_le_bytes()),
            EmitterId::Fixture(id) => self.u8(1).bytes(&id.to_u128().to_le_bytes()),
        }
    }

    pub(crate) fn finish(&self) -> u64 {
        mix64(self.0)
    }
}

/// SplitMix64 finaliser.
pub(crate) const fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Stable 64-bit hash of an emitter id (03 §8.1 `id_lo`/`id_hi`, PropRand).
pub(crate) fn emitter_hash(e: &EmitterId) -> u64 {
    StableHasher::new().emitter(e).finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values_are_stable() {
        // FNV-1a("a") = 0xaf63dc4c8601ec8c (published test vector), then the mixer.
        let mut h = StableHasher::new();
        h.bytes(b"a");
        assert_eq!(h.0, 0xaf63_dc4c_8601_ec8c);
        assert_eq!(h.finish(), mix64(0xaf63_dc4c_8601_ec8c));
        assert_ne!(mix64(1), mix64(2));
    }
}
