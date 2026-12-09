//! The one f16 pack of every GPU frame write (02 §7.4).
//!
//! WGSL's `pack2x16float` is indeterminate for a finite value whose magnitude is beyond the f16
//! range (65504): drivers return ∞, 65504 or anything else, and one device may differ between
//! two shaders (seen on lavapipe). Every WGSL frame write therefore packs through
//! [`PACK_WGSL`]'s `lux_pack2` / `lux_pack4`, which saturate such a value to ±65504 first, so
//! every pack is defined and agrees with the CPU (whose f32 frames sanitize such a value to
//! `FRAME_MAX`, as the GPU then does from 65504). NaN and ±∞ pass through: they are
//! representable, and the sanitize maps them to 0. [`sat16`] is the Rust twin (CPU → GPU
//! uploads).
//!
//! `pack2x16float` appears in WGSL only here; `tests/wgsl_pack_lint.rs` (lux-render) fails on
//! any other call in the crates.

/// WGSL: `lux_sat16(x)`, `lux_pack2(v: vec2<f32>) -> u32`, `lux_pack4(c: vec4<f32>) ->
/// vec2<u32>`. Prepend to a module that writes frames. The bit test never takes a NaN into the
/// saturating branch.
pub const PACK_WGSL: &str = pack_wgsl!();

/// [`PACK_WGSL`] as a literal, so the prelude can `concat!` it in.
macro_rules! pack_wgsl {
    () => {
        "
fn lux_sat16(x: f32) -> f32 {
    let m = bitcast<u32>(x) & 0x7fffffffu;
    if (m > 0x477fe000u && m < 0x7f800000u) { return select(65504.0, -65504.0, x < 0.0); }
    return x;
}
fn lux_pack2(v: vec2<f32>) -> u32 {
    return pack2x16float(vec2<f32>(lux_sat16(v.x), lux_sat16(v.y)));
}
fn lux_pack4(c: vec4<f32>) -> vec2<u32> {
    return vec2<u32>(lux_pack2(c.xy), lux_pack2(c.zw));
}
"
    };
}
pub(crate) use pack_wgsl;

/// Largest finite f16 (`0x7bff`).
pub const F16_MAX: f32 = 65504.0;

/// Rust twin of `lux_sat16`: a finite `x` beyond ±65504 becomes ±65504; anything else is kept.
#[must_use]
#[inline]
pub fn sat16(x: f32) -> f32 {
    if x.is_finite() && x.abs() > F16_MAX {
        F16_MAX.copysign(x)
    } else {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sat16_matches_the_wgsl_bit_test() {
        // `m > 0x477fe000 && m < 0x7f800000` on the magnitude bits.
        let wgsl = |x: f32| {
            let m = x.to_bits() & 0x7fff_ffff;
            if m > 0x477f_e000 && m < 0x7f80_0000 {
                if x < 0.0 { -F16_MAX } else { F16_MAX }
            } else {
                x
            }
        };
        for x in [
            0.0,
            -0.0,
            1.0,
            F16_MAX,
            -F16_MAX,
            65504.01,
            65520.0,
            -1.0e6,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            6.0e-8,
        ] {
            assert_eq!(sat16(x).to_bits(), wgsl(x).to_bits(), "{x:e}");
        }
        assert!(sat16(f32::NAN).is_nan());
        assert_eq!(F16_MAX.to_bits(), 0x477f_e000);
    }
}
