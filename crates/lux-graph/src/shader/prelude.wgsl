// ---- LuxGraph shader prelude (02 §10.2; lux_graph::shader::prelude) ----
// Prepended to every user shader. Every helper is pure; `prelude_ref.rs` holds the Rust twins
// used by the parity tests. Names starting with `lux_` / `lx_` are reserved.
struct LuxCtx {
    pos: vec3<f32>,
    pos_norm: vec3<f32>,
    normal: vec3<f32>,
    uv: vec2<f32>,
    strand_u: f32,
    strand_index: u32,
    strand_len: u32,
    grid: vec2<f32>,
    grid_size: vec2<f32>,
    prop_index: u32,
    prop_rand: f32,
    pixel_rand: f32,
    time: f32,
    beat: f32,
    dt: f32,
}
// Frame values for helpers and the Image flavour (assigned by the call wrapper).
struct LuxFrame {
    time: f32,
    beat: f32,
    dt: f32,
    size: vec2<f32>,
}
var<private> lux_frame: LuxFrame;
// Total loop iteration budget of this invocation (loop guard, M1c-B1 §7.1).
var<private> lux_budget: u32;
// ---- hashing (PCG-RXS-M-XS, bit-exact with `ir::math::pcg`) ----
fn lux_hash_u32(x: u32) -> u32 {
    let state = x * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}
fn lx_unit24(h: u32) -> f32 {
    return f32(h >> 8u) * (1.0 / 16777216.0);
}
fn lux_hash11(x: u32) -> f32 {
    return lx_unit24(lux_hash_u32(x));
}
fn lux_hash21(v: vec2<u32>) -> f32 {
    return lx_unit24(lux_hash_u32(v.x ^ lux_hash_u32(v.y)));
}
fn lux_hash31(v: vec3<u32>) -> f32 {
    return lx_unit24(lux_hash_u32(v.x ^ lux_hash_u32(v.y ^ lux_hash_u32(v.z))));
}
fn lux_hash33(v: vec3<u32>) -> vec3<f32> {
    let h0 = lux_hash_u32(v.x ^ lux_hash_u32(v.y ^ lux_hash_u32(v.z)));
    let h1 = lux_hash_u32(h0);
    let h2 = lux_hash_u32(h1);
    return vec3<f32>(lx_unit24(h0), lx_unit24(h1), lx_unit24(h2));
}
// Float variants hash the bit pattern (WGSL has no overloading).
fn lux_hashf11(x: f32) -> f32 {
    return lux_hash11(bitcast<u32>(x));
}
fn lux_hashf21(v: vec2<f32>) -> f32 {
    return lux_hash21(bitcast<vec2<u32>>(v));
}
fn lux_hashf31(v: vec3<f32>) -> f32 {
    return lux_hash31(bitcast<vec3<u32>>(v));
}
fn lux_hashf33(v: vec3<f32>) -> vec3<f32> {
    return lux_hash33(bitcast<vec3<u32>>(v));
}
// ---- gradient noise (the same implementation as `Op::Noise3` / `lx_noise3`) ----
fn lx_n_finite(x: f32) -> bool {
    return abs(x) <= 3.4028235e38;
}
fn lx_n_mod(a: f32, b: f32) -> f32 {
    let q = floor(a / b);
    var r = a - b * q;
    if (r < 0.0) { r += b; }
    if (r >= b) { r -= b; }
    return r;
}
fn lx_n_grad(h: u32, x: f32, y: f32, z: f32) -> f32 {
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
fn lx_n_fade(t: f32) -> f32 {
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}
fn lx_n_corner(x: i32, y: i32, z: i32) -> u32 {
    return lux_hash_u32(bitcast<u32>(x) ^ lux_hash_u32(bitcast<u32>(y) ^ lux_hash_u32(bitcast<u32>(z))));
}
fn lux_noise3(p: vec3<f32>) -> f32 {
    let x = p.x;
    let y = p.y;
    let z = p.z;
    if (!(lx_n_finite(x) && lx_n_finite(y) && lx_n_finite(z))) {
        return 0.5;
    }
    let fx = floor(x);
    let fy = floor(y);
    let fz = floor(z);
    let ix = i32(lx_n_mod(fx, 1048576.0));
    let iy = i32(lx_n_mod(fy, 1048576.0));
    let iz = i32(lx_n_mod(fz, 256.0));
    let dx = x - fx;
    let dy = y - fy;
    let dz = z - fz;
    let u = lx_n_fade(dx);
    let v = lx_n_fade(dy);
    let w = lx_n_fade(dz);
    let g000 = lx_n_grad(lx_n_corner(ix, iy, iz % 256), dx, dy, dz);
    let g100 = lx_n_grad(lx_n_corner(ix + 1, iy, iz % 256), dx - 1.0, dy, dz);
    let g010 = lx_n_grad(lx_n_corner(ix, iy + 1, iz % 256), dx, dy - 1.0, dz);
    let g110 = lx_n_grad(lx_n_corner(ix + 1, iy + 1, iz % 256), dx - 1.0, dy - 1.0, dz);
    let g001 = lx_n_grad(lx_n_corner(ix, iy, (iz + 1) % 256), dx, dy, dz - 1.0);
    let g101 = lx_n_grad(lx_n_corner(ix + 1, iy, (iz + 1) % 256), dx - 1.0, dy, dz - 1.0);
    let g011 = lx_n_grad(lx_n_corner(ix, iy + 1, (iz + 1) % 256), dx, dy - 1.0, dz - 1.0);
    let g111 = lx_n_grad(lx_n_corner(ix + 1, iy + 1, (iz + 1) % 256), dx - 1.0, dy - 1.0, dz - 1.0);
    let x00 = g000 + (g100 - g000) * u;
    let x10 = g010 + (g110 - g010) * u;
    let x01 = g001 + (g101 - g001) * u;
    let x11 = g011 + (g111 - g011) * u;
    let a = x00 + (x10 - x00) * v;
    let b = x01 + (x11 - x01) * v;
    let n = a + (b - a) * w;
    return clamp(0.5 + 0.5 * n, 0.0, 1.0);
}
// Fractal sum of `octaves` noise layers normalised to [0, 1] by the geometric sum (no octave
// cap: the loop is under the loop guard, whose limits the node can raise).
fn lux_fbm3(p: vec3<f32>, octaves: i32, lacunarity: f32, gain: f32) -> f32 {
    var sum = 0.0;
    var norm = 0.0;
    var amp = 1.0;
    var q = p;
    for (var k = 0; k < octaves; k++) {
        sum += amp * lux_noise3(q);
        norm += amp;
        amp *= gain;
        q *= lacunarity;
    }
    if (norm == 0.0) {
        return 0.0;
    }
    return sum / norm;
}
// Worley (cellular) noise: (F1, F2) distances to the nearest feature points over a 3×3×3
// cell search; one feature point per integer cell from `lux_hash33`.
fn lux_worley3(p: vec3<f32>) -> vec2<f32> {
    let c = floor(p);
    var f1 = 1.0e9;
    var f2 = 1.0e9;
    for (var dz = -1; dz <= 1; dz++) {
        for (var dy = -1; dy <= 1; dy++) {
            for (var dx = -1; dx <= 1; dx++) {
                let cell = c + vec3<f32>(f32(dx), f32(dy), f32(dz));
                let fp = cell + lux_hash33(bitcast<vec3<u32>>(vec3<i32>(cell)));
                let d = distance(p, fp);
                if (d < f1) {
                    f2 = f1;
                    f1 = d;
                } else if (d < f2) {
                    f2 = d;
                }
            }
        }
    }
    return vec2<f32>(f1, f2);
}
// ---- colour ----
// HSV (hue in turns) → linear RGB: v · mix(1, clamp(|fract(h + o)·6 − 3| − 1, 0, 1), s),
// o = (1, 2/3, 1/3) (the same operations as `ir::math::hsv2rgb`).
fn lux_hsv2rgb(hsv: vec3<f32>) -> vec3<f32> {
    let t = vec3<f32>(hsv.x + 1.0, hsv.x + 2.0 / 3.0, hsv.x + 1.0 / 3.0);
    let c = clamp(abs((t - floor(t)) * 6.0 - 3.0) - 1.0, vec3<f32>(0.0), vec3<f32>(1.0));
    return hsv.z * (1.0 + (c - 1.0) * hsv.y);
}
// Linear RGB → HSV (hue in turns, [0, 1)).
fn lux_rgb2hsv(rgb: vec3<f32>) -> vec3<f32> {
    let mx = max(rgb.x, max(rgb.y, rgb.z));
    let mn = min(rgb.x, min(rgb.y, rgb.z));
    let d = mx - mn;
    var h = 0.0;
    if (d > 0.0) {
        if (mx == rgb.x) {
            h = (rgb.y - rgb.z) / d;
        } else if (mx == rgb.y) {
            h = (rgb.z - rgb.x) / d + 2.0;
        } else {
            h = (rgb.x - rgb.y) / d + 4.0;
        }
        h = h / 6.0;
        h = h - floor(h);
    }
    var s = 0.0;
    if (mx > 0.0) {
        s = d / mx;
    }
    return vec3<f32>(h, s, mx);
}
fn lx_cbrt(x: f32) -> f32 {
    return sign(x) * pow(abs(x), 1.0 / 3.0);
}
// OKLab (Björn Ottosson, 2020) ↔ linear sRGB.
fn lux_lin_to_oklab(c: vec3<f32>) -> vec3<f32> {
    let l = 0.4122214708 * c.x + 0.5363325363 * c.y + 0.0514459929 * c.z;
    let m = 0.2119034982 * c.x + 0.6806995451 * c.y + 0.1073969566 * c.z;
    let s = 0.0883024619 * c.x + 0.2817188376 * c.y + 0.6299787005 * c.z;
    let l_ = lx_cbrt(l);
    let m_ = lx_cbrt(m);
    let s_ = lx_cbrt(s);
    return vec3<f32>(
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    );
}
fn lux_oklab_to_lin(lab: vec3<f32>) -> vec3<f32> {
    let l_ = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
    let m_ = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
    let s_ = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    return vec3<f32>(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    );
}
// ---- geometry / palettes ----
// Counter-clockwise rotation by `rad`.
fn lux_rotate2(p: vec2<f32>, rad: f32) -> vec2<f32> {
    let c = cos(rad);
    let s = sin(rad);
    return vec2<f32>(c * p.x - s * p.y, s * p.x + c * p.y);
}
// Cosine palette a + b·cos(2π(c·t + d)) (Inigo Quilez).
fn lux_palette_cos(t: f32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, d: vec3<f32>) -> vec3<f32> {
    return a + b * cos(6.2831853071795864 * (c * t + d));
}
fn lux_palette(t: f32) -> vec3<f32> {
    return lux_palette_cos(t, vec3<f32>(0.5), vec3<f32>(0.5), vec3<f32>(1.0), vec3<f32>(0.0, 0.33, 0.67));
}
// Audio band level; 0 until the audio graph exists (M1).
fn lux_audio_band(i: u32) -> f32 {
    return 0.0;
}
// ---- texture sampling (mirrors `lux_render::texture::sample_planes` / `sample_level`) ----
// Manual bilinear over `textureLoad`: UV (0, 0) is the top-left corner, clamp-to-edge,
// x = u·w − ½, the same operations and association order as the CPU.
fn lx_tex_level(t: texture_2d<f32>, uv_in: vec2<f32>, k: u32) -> vec4<f32> {
    // Level size from level 0 (`max(1, size >> k)`, the mip chain definition), not
    // `textureDimensions(t, k)`: lavapipe mis-evaluates a size query at a lane-varying level
    // (a per-pixel LOD), which sent loads out of bounds (M1c-B1 audit).
    let d0 = textureDimensions(t);
    if (d0.x == 0u || d0.y == 0u) {
        return vec4<f32>(0.0);
    }
    let dims = vec2<u32>(max(d0.x >> k, 1u), max(d0.y >> k, 1u));
    var uv = uv_in;
    if (!lx_n_finite(uv.x)) { uv.x = 0.0; }
    if (!lx_n_finite(uv.y)) { uv.y = 0.0; }
    let x = uv.x * f32(dims.x) - 0.5;
    let y = uv.y * f32(dims.y) - 0.5;
    let x0 = floor(x);
    let y0 = floor(y);
    let fx = x - x0;
    let fy = y - y0;
    let xa = i32(min(u32(max(x0, 0.0)), dims.x - 1u));
    let xb = i32(min(u32(max(x0 + 1.0, 0.0)), dims.x - 1u));
    let ya = i32(min(u32(max(y0, 0.0)), dims.y - 1u));
    let yb = i32(min(u32(max(y0 + 1.0, 0.0)), dims.y - 1u));
    let l = i32(k);
    let t00 = textureLoad(t, vec2<i32>(xa, ya), l);
    let t10 = textureLoad(t, vec2<i32>(xb, ya), l);
    let t01 = textureLoad(t, vec2<i32>(xa, yb), l);
    let t11 = textureLoad(t, vec2<i32>(xb, yb), l);
    let top = t00 + (t10 - t00) * fx;
    let bot = t01 + (t11 - t01) * fx;
    return top + (bot - top) * fy;
}
fn lux_sample(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {
    return lx_tex_level(t, uv, 0u);
}
fn lux_sample_level(t: texture_2d<f32>, uv: vec2<f32>, lod: f32) -> vec4<f32> {
    let mx = f32(textureNumLevels(t) - 1u);
    var l = 0.0;
    if (lx_n_finite(lod)) {
        l = clamp(lod, 0.0, mx);
    }
    let k0 = floor(l);
    let f = l - k0;
    let a = lx_tex_level(t, uv, u32(k0));
    if (f <= 0.0) {
        return a;
    }
    let b = lx_tex_level(t, uv, u32(k0) + 1u);
    return a + (b - a) * f;
}
