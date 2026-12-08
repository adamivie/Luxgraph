//! Rust twins of the shader prelude helpers (M1c-B1 §1.4), used by the parity tests and by
//! lowering (`prop_rand`). Hashes are bit-exact; float helpers perform the same operations in
//! the same order as the WGSL, so GPU results differ only within the WGSL accuracy table.

use crate::ir::math;

/// `lux_hash_u32` (PCG-RXS-M-XS).
#[must_use]
pub const fn hash_u32(x: u32) -> u32 {
    math::pcg(x)
}

/// `lx_unit24`: `f32(h >> 8) · 2⁻²⁴` (exact).
#[must_use]
pub fn unit24(h: u32) -> f32 {
    math::unit(h)
}

/// `lux_hash11`.
#[must_use]
pub fn hash11(x: u32) -> f32 {
    unit24(hash_u32(x))
}

/// `lux_hash21`.
#[must_use]
pub fn hash21(v: [u32; 2]) -> f32 {
    unit24(hash_u32(v[0] ^ hash_u32(v[1])))
}

/// `lux_hash31`.
#[must_use]
pub fn hash31(v: [u32; 3]) -> f32 {
    unit24(hash_u32(v[0] ^ hash_u32(v[1] ^ hash_u32(v[2]))))
}

/// `lux_hash33`.
#[must_use]
pub fn hash33(v: [u32; 3]) -> [f32; 3] {
    let h0 = hash_u32(v[0] ^ hash_u32(v[1] ^ hash_u32(v[2])));
    let h1 = hash_u32(h0);
    let h2 = hash_u32(h1);
    [unit24(h0), unit24(h1), unit24(h2)]
}

/// `lux_hashf11` (bit pattern).
#[must_use]
pub fn hashf11(x: f32) -> f32 {
    hash11(x.to_bits())
}

/// `lux_hashf31` (bit pattern).
#[must_use]
pub fn hashf31(v: [f32; 3]) -> f32 {
    hash31(v.map(f32::to_bits))
}

/// `lux_noise3` (= `Op::Noise3`).
#[must_use]
pub fn noise3(p: [f32; 3]) -> f32 {
    math::noise3(p[0], p[1], p[2])
}

/// `lux_fbm3`.
#[must_use]
pub fn fbm3(p: [f32; 3], octaves: i32, lacunarity: f32, gain: f32) -> f32 {
    let (mut sum, mut norm, mut amp) = (0.0f32, 0.0f32, 1.0f32);
    let mut q = p;
    for _ in 0..octaves.max(0) {
        sum += amp * noise3(q);
        norm += amp;
        amp *= gain;
        q = q.map(|c| c * lacunarity);
    }
    if norm == 0.0 { 0.0 } else { sum / norm }
}

/// `lux_worley3`: (F1, F2).
#[must_use]
pub fn worley3(p: [f32; 3]) -> [f32; 2] {
    let c = p.map(f32::floor);
    let (mut f1, mut f2) = (1.0e9f32, 1.0e9f32);
    for dz in -1i32..=1 {
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                let cell = [c[0] + dx as f32, c[1] + dy as f32, c[2] + dz as f32];
                let h = hash33(cell.map(|v| v as i32 as u32));
                let fp = [cell[0] + h[0], cell[1] + h[1], cell[2] + h[2]];
                let d = ((p[0] - fp[0]).powi(2) + (p[1] - fp[1]).powi(2) + (p[2] - fp[2]).powi(2))
                    .sqrt();
                if d < f1 {
                    f2 = f1;
                    f1 = d;
                } else if d < f2 {
                    f2 = d;
                }
            }
        }
    }
    [f1, f2]
}

/// `lux_hsv2rgb` (hue in turns).
#[must_use]
pub fn hsv2rgb(hsv: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|k| math::hsv2rgb(hsv[0], hsv[1], hsv[2], k))
}

/// `lux_rgb2hsv`.
#[must_use]
pub fn rgb2hsv(rgb: [f32; 3]) -> [f32; 3] {
    let mx = rgb[0].max(rgb[1].max(rgb[2]));
    let mn = rgb[0].min(rgb[1].min(rgb[2]));
    let d = mx - mn;
    let mut h = 0.0;
    if d > 0.0 {
        h = if mx == rgb[0] {
            (rgb[1] - rgb[2]) / d
        } else if mx == rgb[1] {
            (rgb[2] - rgb[0]) / d + 2.0
        } else {
            (rgb[0] - rgb[1]) / d + 4.0
        };
        h /= 6.0;
        h -= h.floor();
    }
    let s = if mx > 0.0 { d / mx } else { 0.0 };
    [h, s, mx]
}

/// `lux_rotate2` (counter-clockwise).
#[must_use]
pub fn rotate2(p: [f32; 2], rad: f32) -> [f32; 2] {
    let (s, c) = rad.sin_cos();
    [c * p[0] - s * p[1], s * p[0] + c * p[1]]
}

/// `lux_palette`.
#[must_use]
pub fn palette(t: f32) -> [f32; 3] {
    let d = [0.0, 0.33, 0.67];
    d.map(|d| 0.5 + 0.5 * (std::f32::consts::TAU * (t + d)).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_the_ir_hash() {
        assert_eq!(hash_u32(0), math::pcg(0));
        assert_eq!(hash11(7), math::unit(math::pcg(7)));
        let h = hash33([1, 2, 3]);
        assert!(h.iter().all(|v| (0.0..1.0).contains(v)));
    }

    #[test]
    fn colour_round_trip() {
        let rgb = [0.2, 0.6, 0.4];
        let back = hsv2rgb(rgb2hsv(rgb));
        for k in 0..3 {
            assert!((back[k] - rgb[k]).abs() < 1e-6);
        }
    }

    #[test]
    fn fbm_and_worley_ranges() {
        let v = fbm3([0.3, 1.7, 2.2], 5, 2.0, 0.5);
        assert!((0.0..=1.0).contains(&v));
        let w = worley3([0.5, 0.5, 0.5]);
        assert!(w[0] <= w[1]);
    }
}
