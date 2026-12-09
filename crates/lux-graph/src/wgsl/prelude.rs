//! WGSL prelude: the GPU twins of [`crate::ir::math`] and the frame pack/unpack helpers.
//! Every generated kernel starts with [`source`].
//!
//! Each `lx_*` function mirrors one [`crate::ir::Op`]'s CPU semantics (safe division, clamped
//! `exp`, NaN-to-zero saturate, …); `lx_pcg` / `lx_hash2` are bit-exact with
//! [`crate::ir::math::pcg`] / [`crate::ir::math::hash2`].

use std::sync::atomic::{AtomicI32, Ordering};

/// WGSL text of the prelude (`hash_u32`, `unit`, `hash2`, `noise3`, `hsv2rgb`, `load_rgbwa`,
/// `store_rgbwa`, `sanitize`). Must match `ir::math` bit-for-bit on integer hashing and within
/// 1e-5 on float helpers (golden-tested).
#[must_use]
pub fn source() -> &'static str {
    PRELUDE
}

/// Appends the prelude kernels are generated with to `w`: [`source`], unless a division
/// perturbation is set ([`set_division_perturbation_ulps`]).
pub fn write_source(w: &mut String) {
    let k = DIV_ULPS.load(Ordering::Relaxed);
    if k == 0 {
        w.push_str(PRELUDE);
    } else {
        w.push_str(&PRELUDE.replace(QUOT_EXACT, &quot_perturbed(k)));
    }
}

/// Division perturbation of generated kernels in ULPs (0 = off).
static DIV_ULPS: AtomicI32 = AtomicI32::new(0);

/// Largest perturbation accepted: WGSL only guarantees `x / y` to 2.5 ULP.
pub const MAX_DIVISION_PERTURBATION_ULPS: i32 = 2;

/// **Test hook (conformance).** Makes every kernel generated from now on in this process
/// compute `lx_quot` (the quotient behind [`crate::ir::Op::Div`] and [`crate::ir::Op::Mod`])
/// `ulps` ULPs away from the GPU's own `a / b` (positive = larger magnitude), clamped to
/// ±[`MAX_DIVISION_PERTURBATION_ULPS`]. This emulates, on any adapter, a GPU that divides as
/// inaccurately as WGSL allows (Metal's fast-math division does), so CPU/GPU parity tests
/// prove that no node lets a division error reach a discontinuity. Process-global: use it
/// only in a dedicated test binary. Never set in production.
#[doc(hidden)]
pub fn set_division_perturbation_ulps(ulps: i32) {
    DIV_ULPS.store(
        ulps.clamp(
            -MAX_DIVISION_PERTURBATION_ULPS,
            MAX_DIVISION_PERTURBATION_ULPS,
        ),
        Ordering::Relaxed,
    );
}

/// The quotient helper of the prelude (exact text, replaced by the perturbation hook).
const QUOT_EXACT: &str = "fn lx_quot(a: f32, b: f32) -> f32 {
    return a / b;
}
";

fn quot_perturbed(k: i32) -> String {
    format!(
        "fn lx_quot(a: f32, b: f32) -> f32 {{
    // Conformance hook: quotient perturbed by {k} ULP (within WGSL's 2.5 ULP allowance).
    let q = a / b;
    if (q == 0.0 || !lx_finite(q)) {{ return q; }}
    return bitcast<f32>(bitcast<i32>(q) + ({k}));
}}
"
    )
}

const PRELUDE: &str = r"// ---- LuxGraph prelude (lux_graph::wgsl::prelude) ----
// Normalised coordinate (`lux_stage::norm_coord`): `(p - mn) * inv`, or 0.5 on a degenerate
// axis. Subtraction and multiplication only, so it is bit-identical to the CPU VM.
fn lx_norm(p: f32, mn: f32, inv: f32) -> f32 {
    return select((p - mn) * inv, 0.5, inv == 0.0);
}
fn lx_pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}
fn lx_unit(h: u32) -> f32 {
    return f32(h >> 8u) * (1.0 / 16777216.0);
}
fn lx_hash2(a: f32, b: f32) -> f32 {
    return lx_unit(lx_pcg(bitcast<u32>(a + 0.0) ^ lx_pcg(bitcast<u32>(b + 0.0))));
}
fn lx_fract(x: f32) -> f32 {
    return x - floor(x);
}
fn lx_grad(h: u32, x: f32, y: f32, z: f32) -> f32 {
    switch (h % 12u) {
        case 0u: { return x + y; }
        case 1u: { return -x + y; }
        case 2u: { return x - y; }
        case 3u: { return -x - y; }
        case 4u: { return x + z; }
        case 5u: { return -x + z; }
        case 6u: { return x - z; }
        case 7u: { return -x - z; }
        case 8u: { return y + z; }
        case 9u: { return -y + z; }
        case 10u: { return y - z; }
        default: { return -y - z; }
    }
}
fn lx_fade(t: f32) -> f32 {
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}
fn lx_corner(x: i32, y: i32, z: i32) -> u32 {
    return lx_pcg(bitcast<u32>(x) ^ lx_pcg(bitcast<u32>(y) ^ lx_pcg(bitcast<u32>(z))));
}
fn lx_wrap(f: f32, p: f32) -> i32 {
    // `rem_euclid` of an integer-valued f: exact whatever the division accuracy.
    return i32(lx_mod(f, p));
}
fn lx_finite(x: f32) -> bool {
    return abs(x) <= 3.4028235e38;
}
fn lx_noise3(x: f32, y: f32, z: f32) -> f32 {
    if (!(lx_finite(x) && lx_finite(y) && lx_finite(z))) {
        return 0.5;
    }
    let fx = floor(x);
    let fy = floor(y);
    let fz = floor(z);
    let ix = lx_wrap(fx, 1048576.0);
    let iy = lx_wrap(fy, 1048576.0);
    let iz = lx_wrap(fz, 256.0);
    let dx = x - fx;
    let dy = y - fy;
    let dz = z - fz;
    let u = lx_fade(dx);
    let v = lx_fade(dy);
    let w = lx_fade(dz);
    let g000 = lx_grad(lx_corner(ix, iy, iz % 256), dx, dy, dz);
    let g100 = lx_grad(lx_corner(ix + 1, iy, iz % 256), dx - 1.0, dy, dz);
    let g010 = lx_grad(lx_corner(ix, iy + 1, iz % 256), dx, dy - 1.0, dz);
    let g110 = lx_grad(lx_corner(ix + 1, iy + 1, iz % 256), dx - 1.0, dy - 1.0, dz);
    let g001 = lx_grad(lx_corner(ix, iy, (iz + 1) % 256), dx, dy, dz - 1.0);
    let g101 = lx_grad(lx_corner(ix + 1, iy, (iz + 1) % 256), dx - 1.0, dy, dz - 1.0);
    let g011 = lx_grad(lx_corner(ix, iy + 1, (iz + 1) % 256), dx, dy - 1.0, dz - 1.0);
    let g111 = lx_grad(lx_corner(ix + 1, iy + 1, (iz + 1) % 256), dx - 1.0, dy - 1.0, dz - 1.0);
    let x00 = g000 + (g100 - g000) * u;
    let x10 = g010 + (g110 - g010) * u;
    let x01 = g001 + (g101 - g001) * u;
    let x11 = g011 + (g111 - g011) * u;
    let a = x00 + (x10 - x00) * v;
    let b = x01 + (x11 - x01) * v;
    let n = a + (b - a) * w;
    return clamp(0.5 + 0.5 * n, 0.0, 1.0);
}
fn lx_hsv2rgb(h: f32, s: f32, v: f32, k: u32) -> f32 {
    var o = 1.0 / 3.0;
    if (k == 0u) { o = 1.0; } else if (k == 1u) { o = 2.0 / 3.0; }
    let t = h + o;
    let c = clamp(abs((t - floor(t)) * 6.0 - 3.0) - 1.0, 0.0, 1.0);
    return v * (1.0 + (c - 1.0) * s);
}
fn lx_quot(a: f32, b: f32) -> f32 {
    return a / b;
}
fn lx_div(a: f32, b: f32) -> f32 {
    if (b == 0.0) { return 0.0; }
    return lx_quot(a, b);
}
// Floored modulo, corrected into the canonical range so an inexact quotient (WGSL: 2.5 ULP)
// cannot move the wrap: exact for integer operands (ir::math::modulo, same operations).
fn lx_mod(a: f32, b: f32) -> f32 {
    if (b == 0.0) { return 0.0; }
    let q = floor(lx_quot(a, b));
    var r = a - b * q;
    if (b > 0.0) {
        if (r < 0.0) { r += b; }
        if (r >= b) { r -= b; }
    } else {
        if (r > 0.0) { r += b; }
        if (r <= b) { r -= b; }
    }
    return r;
}
fn lx_saturate(a: f32) -> f32 {
    if (a != a) { return 0.0; }
    return clamp(a, 0.0, 1.0);
}
fn lx_exp(a: f32) -> f32 {
    return exp(min(a, 80.0));
}
fn lx_sqrt(a: f32) -> f32 {
    return sqrt(max(a, 0.0));
}
fn lx_tri(a: f32) -> f32 {
    return 1.0 - abs(2.0 * lx_fract(a) - 1.0);
}
fn lx_pow(a: f32, b: f32) -> f32 {
    return pow(max(a, 0.0), b);
}
fn lx_step(a: f32, b: f32) -> f32 {
    return select(0.0, 1.0, b >= a);
}
fn lx_lt(a: f32, b: f32) -> f32 {
    return select(0.0, 1.0, a < b);
}
fn lx_select(a: f32, b: f32, c: f32) -> f32 {
    return select(c, b, a > 0.5);
}
fn lx_smoothstep(a: f32, b: f32, c: f32) -> f32 {
    if (a == b) { return select(0.0, 1.0, c >= a); }
    let t = clamp((c - a) / (b - a), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}
fn lx_round(a: f32) -> f32 {
    // Rust `f32::round`: half away from zero.
    return sign(a) * floor(abs(a) + 0.5);
}
fn lx_sign(a: f32) -> f32 {
    if (a > 0.0) { return 1.0; }
    if (a < 0.0) { return -1.0; }
    return 0.0;
}
fn lx_log(a: f32) -> f32 {
    if (a > 0.0) { return log(a); }
    return 0.0;
}
fn lx_atan2(a: f32, b: f32) -> f32 {
    if (a == 0.0 && b == 0.0) { return 0.0; }
    return atan2(a, b);
}
fn lx_unpack(rgbw: vec2<u32>) -> vec4<f32> {
    return vec4<f32>(unpack2x16float(rgbw.x), unpack2x16float(rgbw.y));
}
// A finite magnitude above the f16 range (65504) packs to an indeterminate value in WGSL
// (drivers return inf, 65504 or anything else, and may differ between shaders on one device):
// it is saturated to ±65504 first, so every pack is defined. NaN and ±inf pass through (they
// are representable). Compared as bits, so NaN never takes the saturating branch.
fn lx_sat16(x: f32) -> f32 {
    let m = bitcast<u32>(x) & 0x7fffffffu;
    if (m > 0x477fe000u && m < 0x7f800000u) { return select(65504.0, -65504.0, x < 0.0); }
    return x;
}
fn lx_pack(c: vec4<f32>) -> vec2<u32> {
    let s = vec4<f32>(lx_sat16(c.x), lx_sat16(c.y), lx_sat16(c.z), lx_sat16(c.w));
    return vec2<u32>(pack2x16float(s.xy), pack2x16float(s.zw));
}
fn lx_sanitize(x: f32, hi: f32) -> f32 {
    if (x != x) { return 0.0; }
    return clamp(x, 0.0, hi);
}
// Bilinear sample of mip level `k` (`lux_render::texture::sample_planes`): taps by
// `textureLoad` (no hardware filtering, whose precision WGSL leaves implementation-defined),
// clamp-to-edge, the CPU's association order. A non-finite UV component reads as 0.
fn lx_tex_level(t: texture_2d<f32>, uv: vec2<f32>, k: i32) -> vec4<f32> {
    // Level size from level 0 (`max(1, size >> k)`, the mip chain definition): some drivers
    // (lavapipe) mis-evaluate a size query at a lane-varying level.
    let d0 = textureDimensions(t);
    let ku = u32(k);
    let w = f32(max(d0.x >> ku, 1u));
    let h = f32(max(d0.y >> ku, 1u));
    let u = select(0.0, uv.x, lx_finite(uv.x));
    let v = select(0.0, uv.y, lx_finite(uv.y));
    let x = u * w - 0.5;
    let y = v * h - 0.5;
    let x0 = floor(x);
    let y0 = floor(y);
    let fx = x - x0;
    let fy = y - y0;
    let xa = i32(clamp(x0, 0.0, w - 1.0));
    let xb = i32(clamp(x0 + 1.0, 0.0, w - 1.0));
    let ya = i32(clamp(y0, 0.0, h - 1.0));
    let yb = i32(clamp(y0 + 1.0, 0.0, h - 1.0));
    let t00 = textureLoad(t, vec2<i32>(xa, ya), k);
    let t10 = textureLoad(t, vec2<i32>(xb, ya), k);
    let t01 = textureLoad(t, vec2<i32>(xa, yb), k);
    let t11 = textureLoad(t, vec2<i32>(xb, yb), k);
    let top = t00 + (t10 - t00) * fx;
    let bot = t01 + (t11 - t01) * fx;
    return top + (bot - top) * fy;
}
// Bilinear sample of level 0 (`CpuImage::sample`).
fn lx_tex_sample(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    return lx_tex_level(t, uv, 0);
}
// Trilinear sample at mip level `lod` (`CpuImage::sample_level`): `lod` clamped to the
// texture's levels (non-finite reads as 0), blend of the two nearest levels.
fn lx_tex_sample_level(t: texture_2d<f32>, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    let mx = f32(textureNumLevels(t) - 1u);
    let l = select(0.0, clamp(lod, 0.0, mx), lx_finite(lod));
    let k0 = floor(l);
    let f = l - k0;
    let a = lx_tex_level(t, uv, i32(k0));
    if (f <= 0.0) { return a; }
    let b = lx_tex_level(t, uv, i32(k0) + 1);
    return a + (b - a) * f;
}
// ---- end prelude ----
";
