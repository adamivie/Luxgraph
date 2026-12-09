// GPU colour path (04 §5.10): pass A (current estimate → zone sums), the single-workgroup
// limiter (04 §6.3) and pass B (duties → per-IC bytes, packed with atomicOr into the
// zero-template output arena).
//
// Every function mirrors its CPU reference in `lux-color` (kernel.rs, power.rs) operation for
// operation; keep them in step (the parity suite compares the bytes). Record layouts are
// defined in gpu.rs.

const WG: u32 = 256u;
const NONE: u32 = 0xffffffffu;
const CLASSES: u32 = 8u;
const MAX_PIXEL_UNITS: f32 = 65535.0;
const PROG_WORDS: u32 = 36u;
const SEG_WORDS: u32 = 12u;
const ZONE_WORDS: u32 = 8u;
const PSU_WORDS: u32 = 8u;

struct Params {
    n_flat: u32,      // flattened segment pixels
    n_pixels: u32,    // master frame length
    n_segs: u32,
    n_zones: u32,
    n_psus: u32,
    groups_x: u32,    // workgroups per row of the 2-D pass dispatch
    limit: u32,       // 1: the plan limits power (pass A ran, pass B applies gains)
    has_cap: u32,
    dt: f32,
    release_s: f32,
    cap: f32,
    _pad: u32,
};

@group(0) @binding(0) var<uniform> P: Params;

// ---- pass A / pass B bindings -------------------------------------------------------------
@group(0) @binding(1) var<storage, read> master: array<vec2<u32>>;
@group(0) @binding(2) var<storage, read> segs: array<u32>;
@group(0) @binding(3) var<storage, read> wg_first: array<u32>;
@group(0) @binding(4) var<storage, read> progs: array<u32>;
@group(0) @binding(5) var<storage, read> live: array<vec4<f32>>;

fn fin(x: f32) -> f32 {
    // `finite_or_zero`: exponent all ones = ∞ or NaN.
    if ((bitcast<u32>(x) & 0x7f800000u) == 0x7f800000u) { return 0.0; }
    return x;
}

fn segf(s: u32, k: u32) -> f32 { return bitcast<f32>(segs[s * SEG_WORDS + k]); }
fn progf(p: u32, k: u32) -> f32 { return bitcast<f32>(progs[p * PROG_WORDS + k]); }
fn progu(p: u32, k: u32) -> u32 { return progs[p * PROG_WORDS + k]; }

fn min3(c: vec3<f32>) -> f32 { return min(min(c.x, c.y), c.z); }
fn max3(c: vec3<f32>) -> f32 { return max(max(c.x, c.y), c.z); }

fn limit_over(clip: bool, c: vec3<f32>) -> vec3<f32> {
    if (clip) { return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)); }
    let mx = max3(c);
    if (mx > 1.0) { return vec3<f32>(c.x / mx, c.y / mx, c.z / mx); }
    return c;
}

fn gamut_map(clip: bool, c_in: vec3<f32>) -> vec3<f32> {
    if (clip) { return clamp(c_in, vec3<f32>(0.0), vec3<f32>(1.0)); }
    var c = c_in;
    let mn = min3(c);
    if (mn < 0.0) {
        let y = c.x * 0.2126 + c.y * 0.7152 + c.z * 0.0722;
        if (y <= 0.0) { return vec3<f32>(0.0); }
        let t = y / (y - mn);
        c = vec3<f32>(
            max(y + t * (c.x - y), 0.0),
            max(y + t * (c.y - y), 0.0),
            max(y + t * (c.z - y), 0.0),
        );
    }
    return limit_over(false, c);
}

// Stages 1–5 (`pixel_duties_live`): emitter duties [r, g, b, w].
fn duties(p: u32, rgbw_in: vec4<f32>, bright: f32, white: f32) -> vec4<f32> {
    let k = max(fin(bright), 0.0);
    var r = fin(rgbw_in.x) * k;
    var g = fin(rgbw_in.y) * k;
    var b = fin(rgbw_in.z) * k;
    let w = fin(rgbw_in.w) * k;
    let look = progf(p, 9u);
    if (look != 0.0) {
        if (r > 0.0) { r = pow(r, look); }
        if (g > 0.0) { g = pow(g, look); }
        if (b > 0.0) { b = pow(b, look); }
    }
    let m0 = progf(p, 0u); let m1 = progf(p, 1u); let m2 = progf(p, 2u);
    let m3 = progf(p, 3u); let m4 = progf(p, 4u); let m5 = progf(p, 5u);
    let m6 = progf(p, 6u); let m7 = progf(p, 7u); let m8 = progf(p, 8u);
    var c = vec3<f32>(
        fin(m0 * r + m1 * g + m2 * b),
        fin(m3 * r + m4 * g + m5 * b),
        fin(m6 * r + m7 * g + m8 * b),
    );
    let clip = progu(p, 10u) == 1u;
    c = gamut_map(clip, c);
    let w_req = max(w, 0.0);
    let ex = vec3<f32>(progf(p, 12u), progf(p, 13u), progf(p, 14u));
    if (progu(p, 11u) == 0u) {
        // RGB device: explicit W merges as the calibrated white.
        if (w_req > 0.0) {
            c = vec3<f32>(c.x + w_req * ex.x, c.y + w_req * ex.y, c.z + w_req * ex.z);
            c = limit_over(clip, c);
        }
        return vec4<f32>(c, 0.0);
    }
    // Greedy W extraction.
    var amount = progf(p, 15u);
    if (white >= 0.0) { amount = clamp(fin(white), 0.0, 1.0); }
    var w_emit = min(w_req, 1.0);
    let excess = w_req - w_emit;
    if (excess > 0.0) {
        c = vec3<f32>(c.x + excess * ex.x, c.y + excess * ex.y, c.z + excess * ex.z);
        c = limit_over(clip, c);
    }
    if (amount > 0.0) {
        var found = false;
        var kmax = 0.0;
        for (var i = 0u; i < 3u; i = i + 1u) {
            if (ex[i] > 0.0) {
                let q = c[i] / ex[i];
                if (!found) { kmax = q; found = true; } else { kmax = min(kmax, q); }
            }
        }
        if (found) {
            let kk = clamp(kmax * amount, 0.0, 1.0 - w_emit);
            c = vec3<f32>(
                max(c.x - kk * ex.x, 0.0),
                max(c.y - kk * ex.y, 0.0),
                max(c.z - kk * ex.z, 0.0),
            );
            w_emit = w_emit + kk;
        }
    }
    return vec4<f32>(c, w_emit);
}

struct Located {
    seg: u32,
    pix: i32,   // master pixel index (may be outside the frame)
    k: u32,     // pixel within the segment
};

fn wg_index(wid: vec3<u32>) -> u32 { return wid.x + wid.y * P.groups_x; }

fn locate(i: u32, w: u32) -> Located {
    var s = wg_first[w];
    loop {
        if (s + 1u >= P.n_segs) { break; }
        if (segs[(s + 1u) * SEG_WORDS + 7u] > i) { break; }
        s = s + 1u;
    }
    let k = i - segs[s * SEG_WORDS + 7u];
    let start = i32(segs[s * SEG_WORDS + 0u]);
    let step = bitcast<i32>(segs[s * SEG_WORDS + 1u]);
    return Located(s, start + step * i32(k), k);
}

fn read_master(pix: i32) -> vec4<f32> {
    if (pix < 0 || u32(pix) >= P.n_pixels || u32(pix) >= arrayLength(&master)) {
        return vec4<f32>(0.0);
    }
    let v = master[u32(pix)];
    return vec4<f32>(unpack2x16float(v.x), unpack2x16float(v.y));
}

fn seg_duties(l: Located) -> vec4<f32> {
    let lv = live[segs[l.seg * SEG_WORDS + 6u]];
    return duties(segs[l.seg * SEG_WORDS + 5u], read_master(l.pix), lv.x, lv.y);
}

// ---- pass A -------------------------------------------------------------------------------
@group(0) @binding(6) var<storage, read_write> sums: array<atomic<u32>>;

var<workgroup> wg_key: atomic<u32>;
var<workgroup> wg_sum: atomic<u32>;

fn add64(cell: u32, v: u32) {
    if (v == 0u) { return; }
    let old = atomicAdd(&sums[2u * cell], v);
    if (old > 0xffffffffu - v) { atomicAdd(&sums[2u * cell + 1u], 1u); }
}

fn pixel_units(d: vec4<f32>, ma: f32) -> u32 {
    let s = d.x + d.y + d.z + d.w;
    let x = ceil(s * ma * 16.0);
    if ((bitcast<u32>(x) & 0x7f800000u) != 0x7f800000u && x > 0.0) {
        return u32(min(x, MAX_PIXEL_UNITS));
    }
    return 0u;
}

@compute @workgroup_size(256)
fn pass_a(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    if (lid == 0u) {
        atomicStore(&wg_key, NONE);
        atomicStore(&wg_sum, 0u);
    }
    workgroupBarrier();
    let w = wg_index(wid);
    let i = w * WG + lid;
    var key = NONE;
    var units = 0u;
    if (i < P.n_flat && P.n_segs > 0u) {
        let l = locate(i, w);
        let zone = segs[l.seg * SEG_WORDS + 8u];
        if (zone != NONE) {
            units = pixel_units(seg_duties(l), segf(l.seg, 10u));
            key = zone * CLASSES + (segs[l.seg * SEG_WORDS + 9u] % CLASSES);
        }
    }
    if (key != NONE) { atomicMin(&wg_key, key); }
    workgroupBarrier();
    let wk = atomicLoad(&wg_key);
    if (key != NONE) {
        if (key == wk) {
            atomicAdd(&wg_sum, units);
        } else {
            add64(key, units);
        }
    }
    workgroupBarrier();
    if (lid == 0u && wk != NONE) {
        add64(wk, atomicLoad(&wg_sum));
    }
}

// ---- limiter (one workgroup) ----------------------------------------------------------------
@group(0) @binding(7) var<storage, read_write> gains: array<f32>;
@group(0) @binding(8) var<storage, read> zones: array<u32>;
@group(0) @binding(9) var<storage, read> psus: array<u32>;
@group(0) @binding(10) var<storage, read> psu_zones: array<u32>;
// t[zone · 8 + class], then psu_u[psu · 8 + class], psu_q[psu], psu_v[psu], then the global s.
@group(0) @binding(11) var<storage, read_write> scratch: array<f32>;

var<workgroup> g_scale: f32;

fn sum_ma(cell: u32) -> f32 {
    let lo = atomicLoad(&sums[2u * cell]);
    let hi = atomicLoad(&sums[2u * cell + 1u]);
    return f32(hi) * 268435456.0 + f32(lo) * 0.0625;
}

struct Solve { t0: vec4<f32>, t1: vec4<f32> };

fn get8(s: Solve, c: u32) -> f32 { if (c < 4u) { return s.t0[c]; } return s.t1[c - 4u]; }
fn set8(s: ptr<function, Solve>, c: u32, v: f32) {
    if (c < 4u) { (*s).t0[c] = v; } else { (*s).t1[c - 4u] = v; }
}

// `solve` (04 §6.3): policy 0 proportional, 1 priority with `floor`.
fn solve(policy: u32, floor: f32, i: Solve, iq: f32, l: f32) -> Solve {
    var t = Solve(vec4<f32>(1.0), vec4<f32>(1.0));
    var iv = 0.0;
    for (var c = 0u; c < CLASSES; c = c + 1u) { iv = iv + get8(i, c); }
    if (iq + iv <= l || iv <= 0.0) { return t; }
    if (policy == 0u) {
        let s = max((l - iq) / iv, 0.0);
        return Solve(vec4<f32>(s), vec4<f32>(s));
    }
    var excess = iq + iv - l;
    for (var c = 0u; c < CLASSES; c = c + 1u) {
        let ic = get8(i, c);
        let reducible = ic * (1.0 - floor);
        let cut = min(excess, reducible);
        if (ic > 0.0) { set8(&t, c, 1.0 - cut / ic); }
        excess = excess - cut;
        if (excess <= 0.0) { break; }
    }
    if (excess > 0.0) {
        var denom = 0.0;
        for (var c = 0u; c < CLASSES; c = c + 1u) { denom = denom + get8(t, c) * get8(i, c); }
        if (denom > 0.0) {
            let s = max((l - iq) / denom, 0.0);
            for (var c = 0u; c < CLASSES; c = c + 1u) { set8(&t, c, get8(t, c) * s); }
        }
    }
    return t;
}

fn zone_currents(z: u32) -> Solve {
    var i = Solve(vec4<f32>(0.0), vec4<f32>(0.0));
    for (var c = 0u; c < CLASSES; c = c + 1u) { set8(&i, c, sum_ma(z * CLASSES + c)); }
    return i;
}

fn zonef(z: u32, k: u32) -> f32 { return bitcast<f32>(zones[z * ZONE_WORDS + k]); }
fn psuf(p: u32, k: u32) -> f32 { return bitcast<f32>(psus[p * PSU_WORDS + k]); }

@compute @workgroup_size(256)
fn limiter(@builtin(local_invocation_index) lid: u32) {
    let nz = P.n_zones;
    let np = P.n_psus;
    let u_base = nz * CLASSES;
    let q_base = u_base + np * CLASSES;
    let v_base = q_base + np;
    // Zone stage. Zone record: psu, limit, quiescent, mode (0 estimate, 1 zone-only, 2 full),
    // policy, floor.
    for (var z = lid; z < nz; z = z + WG) {
        var t = Solve(vec4<f32>(1.0), vec4<f32>(1.0));
        if (zones[z * ZONE_WORDS + 3u] != 0u) {
            t = solve(zones[z * ZONE_WORDS + 4u], zonef(z, 5u), zone_currents(z),
                      zonef(z, 2u), zonef(z, 1u));
        }
        for (var c = 0u; c < CLASSES; c = c + 1u) { scratch[z * CLASSES + c] = get8(t, c); }
    }
    storageBarrier();
    workgroupBarrier();
    // PSU stage. PSU record: first, count, limit, policy, floor, enabled.
    for (var p = lid; p < np; p = p + WG) {
        var ip = Solve(vec4<f32>(0.0), vec4<f32>(0.0));
        var iq = 0.0;
        var u = Solve(vec4<f32>(1.0), vec4<f32>(1.0));
        if (psus[p * PSU_WORDS + 5u] != 0u) {
            let first = psus[p * PSU_WORDS + 0u];
            let count = psus[p * PSU_WORDS + 1u];
            for (var k = first; k < first + count; k = k + 1u) {
                if (k >= arrayLength(&psu_zones)) { break; }
                let z = psu_zones[k];
                if (z >= nz) { continue; }
                let i = zone_currents(z);
                for (var c = 0u; c < CLASSES; c = c + 1u) {
                    set8(&ip, c, get8(ip, c) + scratch[z * CLASSES + c] * get8(i, c));
                }
                iq = iq + zonef(z, 2u);
            }
            var tot = iq;
            for (var c = 0u; c < CLASSES; c = c + 1u) { tot = tot + get8(ip, c); }
            let lim = psuf(p, 2u);
            if (tot > lim) {
                u = solve(psus[p * PSU_WORDS + 3u], psuf(p, 4u), ip, iq, lim);
            }
        }
        var v = 0.0;
        for (var c = 0u; c < CLASSES; c = c + 1u) {
            v = v + get8(u, c) * get8(ip, c);
            scratch[u_base + p * CLASSES + c] = get8(u, c);
        }
        scratch[q_base + p] = iq;
        scratch[v_base + p] = v;
    }
    storageBarrier();
    workgroupBarrier();
    // Global cap (fixed order).
    if (lid == 0u) {
        var s = 1.0;
        if (P.has_cap != 0u) {
            var q = 0.0;
            var v = 0.0;
            for (var p = 0u; p < np; p = p + 1u) {
                q = q + scratch[q_base + p];
                v = v + scratch[v_base + p];
            }
            if (q + v > P.cap && v > 0.0) { s = max((P.cap - q) / v, 0.0); }
        }
        g_scale = s;
    }
    workgroupBarrier();
    let s = g_scale;
    var rel = 3.40282347e38;
    if (P.release_s > 0.0) { rel = max(P.dt, 0.0) / P.release_s; }
    for (var z = lid; z < nz; z = z + WG) {
        let p = zones[z * ZONE_WORDS + 0u];
        let full = zones[z * ZONE_WORDS + 3u] == 2u && p < np;
        for (var c = 0u; c < CLASSES; c = c + 1u) {
            let k = z * CLASSES + c;
            var t = scratch[k];
            if (full) {
                t = t * scratch[u_base + p * CLASSES + c];
                t = t * s;
            }
            let g = gains[k];
            if (t < g) { gains[k] = t; } else { gains[k] = min(t, g + rel); }
        }
    }
}

// ---- pass B -------------------------------------------------------------------------------
@group(0) @binding(12) var<storage, read_write> arena: array<atomic<u32>>;

fn encode_unit(p: u32, duty: f32) -> f32 {
    let d = clamp(fin(duty), 0.0, 1.0);
    var code = d;
    if (progu(p, 16u) == 1u) {
        if (d > 0.0) { code = pow(d, progf(p, 17u)); } else { code = 0.0; }
    }
    return clamp(code, 0.0, 1.0);
}

fn put_byte(word: ptr<function, u32>, acc: ptr<function, u32>, off: u32, b: u32) {
    let wi = off >> 2u;
    if (wi != *word) {
        if (*acc != 0u && *word != NONE) { atomicOr(&arena[*word], *acc); }
        *word = wi;
        *acc = 0u;
    }
    *acc = *acc | ((b & 0xffu) << ((off & 3u) * 8u));
}

@compute @workgroup_size(256)
fn pass_b(@builtin(workgroup_id) wid: vec3<u32>, @builtin(local_invocation_index) lid: u32) {
    let w = wg_index(wid);
    let i = w * WG + lid;
    if (i >= P.n_flat || P.n_segs == 0u) { return; }
    let l = locate(i, w);
    let s = l.seg;
    let p = segs[s * SEG_WORDS + 5u];
    var d = seg_duties(l);
    let zone = segs[s * SEG_WORDS + 8u];
    if (P.limit != 0u && zone != NONE) {
        let cell = zone * CLASSES + (segs[s * SEG_WORDS + 9u] % CLASSES);
        let g = gains[cell];
        if (g != 1.0) { d = vec4<f32>(d.x * g, d.y * g, d.z * g, d.w * g); }
    }
    let depth = progu(p, 18u);
    let n = progu(p, 19u);
    let base = segs[s * SEG_WORDS + 3u] + l.k * segs[s * SEG_WORDS + 4u];
    var word = NONE;
    var acc = 0u;
    for (var j = 0u; j < n; j = j + 1u) {
        let slot = progu(p, 20u + j);
        var v = 0u;
        if (depth == 2u) {
            if (slot < 4u) {
                v = u32(encode_unit(p, d[slot]) * 65535.0 + 0.5);
            } else if (slot >= 256u && slot < 512u) {
                v = (slot - 256u) * 257u;
            }
            put_byte(&word, &acc, base + 2u * j, v >> 8u);
            put_byte(&word, &acc, base + 2u * j + 1u, v);
        } else {
            if (slot < 4u) {
                v = u32(encode_unit(p, d[slot]) * 255.0 + 0.5);
            } else if (slot >= 256u && slot < 512u) {
                v = slot - 256u;
            }
            put_byte(&word, &acc, base + j, v);
        }
    }
    if (acc != 0u && word != NONE) { atomicOr(&arena[word], acc); }
}
