// GPU colour path (04 §5.10): pass A (current estimate → zone / port fuse sums), the
// single-workgroup limiter (04 §6.3) and pass B (duties → per-IC bytes, packed with atomicOr
// into the zero-template output arena).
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
const FUSE_WORDS: u32 = 8u;
const F32_MAX: f32 = 3.40282347e38;

struct Params {
    n_flat: u32,      // flattened segment pixels
    n_pixels: u32,    // master frame length
    n_segs: u32,
    n_zones: u32,
    n_psus: u32,
    groups_x: u32,    // workgroups per row of the 2-D pass dispatch
    limit: u32,       // 1: the plan limits power (pass B applies gains)
    has_cap: u32,
    dt: f32,
    release_s: f32,
    cap: f32,
    n_fuses: u32,
    attack_s: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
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

// One step of the W-extraction minimum: (kmax, found) folded with c / ex when ex > 0.
fn kmax_step(kf: vec2<f32>, c: f32, ex: f32) -> vec2<f32> {
    if (ex <= 0.0) { return kf; }
    let q = c / ex;
    if (kf.y == 0.0) { return vec2<f32>(q, 1.0); }
    return vec2<f32>(min(kf.x, q), 1.0);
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
        // min over the emitters' c / ex (constant components only, see `Solve`).
        var kf = vec2<f32>(0.0, 0.0);
        kf = kmax_step(kf, c.x, ex.x);
        kf = kmax_step(kf, c.y, ex.y);
        kf = kmax_step(kf, c.z, ex.z);
        let found = kf.y != 0.0;
        let kmax = kf.x;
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
        // Segment word 8: the sum cell (zone · 8 + class, or zones · 8 + fuse).
        let cell = segs[l.seg * SEG_WORDS + 8u];
        if (cell != NONE) {
            units = pixel_units(seg_duties(l), segf(l.seg, 10u));
            key = cell;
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
// Gains of every cell (f32 bit patterns), then a copy of the sums (2 words per cell) for the
// readback (the CPU computes the meters from both, 04 §6.5).
@group(0) @binding(7) var<storage, read_write> gstate: array<u32>;
// Zone records, then port fuse records.
@group(0) @binding(8) var<storage, read> zones: array<u32>;
@group(0) @binding(9) var<storage, read> psus: array<u32>;
// PSU zone lists, then zone fuse lists.
@group(0) @binding(10) var<storage, read> lists: array<u32>;
// t[zone · 8 + class], iz[zone · 8 + class] (fuse-limited zone currents), tf[fuse], then
// psu_u[psu · 8 + class], psu_q[psu], psu_v[psu].
@group(0) @binding(11) var<storage, read_write> scratch: array<f32>;

fn gain(k: u32) -> f32 { return bitcast<f32>(gstate[k]); }

var<workgroup> g_scale: f32;

fn sum_ma(cell: u32) -> f32 {
    let lo = atomicLoad(&sums[2u * cell]);
    let hi = atomicLoad(&sums[2u * cell + 1u]);
    return f32(hi) * 268435456.0 + f32(lo) * 0.0625;
}

// The 8 limit classes of one zone or PSU. Classes are only ever addressed by constant
// components (`.x` … `.w`), never by a dynamic index: a dynamically indexed write to a
// function-local vector or array is not natively addressable in HLSL, and FXC (D3D12 without
// dxcompiler) must then unroll the enclosing loop, which fails for runtime trip counts
// (`tests/shader_portability.rs` guards this for every kernel).
struct Solve { t0: vec4<f32>, t1: vec4<f32> };

fn splat8(v: f32) -> Solve { return Solve(vec4<f32>(v), vec4<f32>(v)); }
fn mul8(a: Solve, b: Solve) -> Solve { return Solve(a.t0 * b.t0, a.t1 * b.t1); }
// `x + c0 + c1 + … + c7`, left to right (the CPU's summation order).
fn sum8_from(x: f32, s: Solve) -> f32 {
    var acc = x;
    acc = acc + s.t0.x; acc = acc + s.t0.y; acc = acc + s.t0.z; acc = acc + s.t0.w;
    acc = acc + s.t1.x; acc = acc + s.t1.y; acc = acc + s.t1.z; acc = acc + s.t1.w;
    return acc;
}
fn load8(base: u32) -> Solve {
    return Solve(
        vec4<f32>(scratch[base], scratch[base + 1u], scratch[base + 2u], scratch[base + 3u]),
        vec4<f32>(scratch[base + 4u], scratch[base + 5u], scratch[base + 6u], scratch[base + 7u]),
    );
}
fn store8(base: u32, s: Solve) {
    scratch[base] = s.t0.x; scratch[base + 1u] = s.t0.y;
    scratch[base + 2u] = s.t0.z; scratch[base + 3u] = s.t0.w;
    scratch[base + 4u] = s.t1.x; scratch[base + 5u] = s.t1.y;
    scratch[base + 6u] = s.t1.z; scratch[base + 7u] = s.t1.w;
}

// One class of the priority policy: (t, excess left). Once the excess is used up the
// remaining classes keep t = 1 (the CPU loop breaks).
fn prio_class(ic: f32, floor: f32, excess: f32) -> vec2<f32> {
    if (excess <= 0.0) { return vec2<f32>(1.0, excess); }
    let reducible = ic * (1.0 - floor);
    let cut = min(excess, reducible);
    var t = 1.0;
    if (ic > 0.0) { t = 1.0 - cut / ic; }
    return vec2<f32>(t, excess - cut);
}

// `solve` (04 §6.3): policy 0 proportional, 1 priority with `floor`.
fn solve(policy: u32, floor: f32, i: Solve, iq: f32, l: f32) -> Solve {
    let iv = sum8_from(0.0, i);
    if (iq + iv <= l || iv <= 0.0) { return splat8(1.0); }
    if (policy == 0u) {
        return splat8(max((l - iq) / iv, 0.0));
    }
    var e = vec2<f32>(1.0, iq + iv - l);
    var t0 = vec4<f32>(1.0);
    var t1 = vec4<f32>(1.0);
    e = prio_class(i.t0.x, floor, e.y); t0.x = e.x;
    e = prio_class(i.t0.y, floor, e.y); t0.y = e.x;
    e = prio_class(i.t0.z, floor, e.y); t0.z = e.x;
    e = prio_class(i.t0.w, floor, e.y); t0.w = e.x;
    e = prio_class(i.t1.x, floor, e.y); t1.x = e.x;
    e = prio_class(i.t1.y, floor, e.y); t1.y = e.x;
    e = prio_class(i.t1.z, floor, e.y); t1.z = e.x;
    e = prio_class(i.t1.w, floor, e.y); t1.w = e.x;
    var t = Solve(t0, t1);
    if (e.y > 0.0) {
        // Floors are not enough: proportional on what is left, over every class.
        let denom = sum8_from(0.0, mul8(t, i));
        if (denom > 0.0) {
            t = mul8(t, splat8(max((l - iq) / denom, 0.0)));
        }
    }
    return t;
}

fn zone_currents(z: u32) -> Solve {
    let b = z * CLASSES;
    return Solve(
        vec4<f32>(sum_ma(b), sum_ma(b + 1u), sum_ma(b + 2u), sum_ma(b + 3u)),
        vec4<f32>(sum_ma(b + 4u), sum_ma(b + 5u), sum_ma(b + 6u), sum_ma(b + 7u)),
    );
}

fn zonef(z: u32, k: u32) -> f32 { return bitcast<f32>(zones[z * ZONE_WORDS + k]); }
fn psuf(p: u32, k: u32) -> f32 { return bitcast<f32>(psus[p * PSU_WORDS + k]); }
fn fuseu(f: u32, k: u32) -> u32 { return zones[P.n_zones * ZONE_WORDS + f * FUSE_WORDS + k]; }
fn fusef(f: u32, k: u32) -> f32 { return bitcast<f32>(fuseu(f, k)); }

// `solve_fuse`: one port's proportional scale.
fn solve_fuse(i: f32, iq: f32, l: f32) -> f32 {
    if (iq + i <= l || i <= 0.0) { return 1.0; }
    return max((l - iq) / i, 0.0);
}

// `i[c] += v` without a dynamic index: `v` goes to the component whose class matches, the
// others add +0 (exact: currents are never −0).
fn add_class(i: Solve, c: u32, v: f32) -> Solve {
    let lo = vec4<u32>(0u, 1u, 2u, 3u);
    let hi = vec4<u32>(4u, 5u, 6u, 7u);
    let cc = vec4<u32>(c);
    return Solve(
        i.t0 + select(vec4<f32>(0.0), vec4<f32>(v), lo == cc),
        i.t1 + select(vec4<f32>(0.0), vec4<f32>(v), hi == cc),
    );
}

// Smoothing rate per frame (`rate`): dt / time, or instant.
fn rate(time_s: f32) -> f32 {
    if (time_s > 0.0) { return max(P.dt, 0.0) / time_s; }
    return F32_MAX;
}

// `smooth` (a reserved word in WGSL, hence the name): linear attack by `att` (F32_MAX:
// instant), linear release by `rel`.
fn smooth_gain(g: f32, t: f32, att: f32, rel: f32) -> f32 {
    if (t < g) { return max(t, g - att); }
    return min(t, g + rel);
}

@compute @workgroup_size(256)
fn limiter(@builtin(local_invocation_index) lid: u32) {
    let nz = P.n_zones;
    let nf = P.n_fuses;
    let np = P.n_psus;
    let fbase = nz * CLASSES;          // first fuse cell
    let iz_base = nz * CLASSES;
    let tf_base = 2u * nz * CLASSES;
    let u_base = tf_base + nf;
    let q_base = u_base + np * CLASSES;
    let v_base = q_base + np;
    // Port fuse stage. Fuse record: zone, class, limit, quiescent, applied.
    for (var f = lid; f < nf; f = f + WG) {
        scratch[tf_base + f] = solve_fuse(sum_ma(fbase + f), fusef(f, 3u), fusef(f, 2u));
    }
    storageBarrier();
    workgroupBarrier();
    // Zone stage over the fuse-limited currents. Zone record: psu, limit, quiescent, mode
    // (0 estimate, 1 zone-only, 2 full), policy, floor, first fuse list entry, fuse count.
    for (var z = lid; z < nz; z = z + WG) {
        var i = zone_currents(z);
        let first = zones[z * ZONE_WORDS + 6u];
        let count = zones[z * ZONE_WORDS + 7u];
        for (var k = first; k < first + count; k = k + 1u) {
            if (k >= arrayLength(&lists)) { break; }
            let f = lists[k];
            if (f >= nf) { continue; }
            i = add_class(i, fuseu(f, 1u) % CLASSES, scratch[tf_base + f] * sum_ma(fbase + f));
        }
        store8(iz_base + z * CLASSES, i);
        store8(z * CLASSES, solve(zones[z * ZONE_WORDS + 4u], zonef(z, 5u), i,
                                  zonef(z, 2u), zonef(z, 1u)));
    }
    storageBarrier();
    workgroupBarrier();
    // PSU stage (estimate-only PSUs too, for their advisory gains; only limiting PSUs count
    // towards the global cap). PSU record: first, count, limit, policy, floor, enabled.
    for (var p = lid; p < np; p = p + WG) {
        var ip = splat8(0.0);
        var iq = 0.0;
        var u = splat8(1.0);
        let first = psus[p * PSU_WORDS + 0u];
        let count = psus[p * PSU_WORDS + 1u];
        for (var k = first; k < first + count; k = k + 1u) {
            if (k >= arrayLength(&lists)) { break; }
            let z = lists[k];
            if (z >= nz) { continue; }
            let tz = mul8(load8(z * CLASSES), load8(iz_base + z * CLASSES));
            ip = Solve(ip.t0 + tz.t0, ip.t1 + tz.t1);
            iq = iq + zonef(z, 2u);
        }
        let tot = sum8_from(iq, ip);
        let lim = psuf(p, 2u);
        if (tot > lim) {
            u = solve(psus[p * PSU_WORDS + 3u], psuf(p, 4u), ip, iq, lim);
        }
        let v = sum8_from(0.0, mul8(u, ip));
        store8(u_base + p * CLASSES, u);
        let enabled = psus[p * PSU_WORDS + 5u] != 0u;
        scratch[q_base + p] = select(0.0, iq, enabled);
        scratch[v_base + p] = select(0.0, v, enabled);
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
    let rel = rate(P.release_s);
    let att = rate(P.attack_s);
    for (var z = lid; z < nz; z = z + WG) {
        let p = zones[z * ZONE_WORDS + 0u];
        let mode = zones[z * ZONE_WORDS + 3u];
        let in_psu = p < np;
        let full = mode == 2u && in_psu;
        let advisory = mode == 0u;
        let a = select(F32_MAX, att, advisory);
        for (var c = 0u; c < CLASSES; c = c + 1u) {
            let k = z * CLASSES + c;
            var t = scratch[k];
            if ((full || advisory) && in_psu) {
                t = t * scratch[u_base + p * CLASSES + c];
            }
            if (full) {
                t = t * s;
            }
            gstate[k] = bitcast<u32>(smooth_gain(gain(k), t, a, rel));
        }
    }
    for (var f = lid; f < nf; f = f + WG) {
        let a = select(att, F32_MAX, fuseu(f, 4u) != 0u);
        let k = fbase + f;
        gstate[k] = bitcast<u32>(smooth_gain(gain(k), scratch[tf_base + f], a, rel));
    }
    // The sums go back to the CPU with the gains (meters).
    let cells = fbase + nf;
    for (var k = lid; k < 2u * cells; k = k + WG) {
        gstate[cells + k] = atomicLoad(&sums[k]);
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

// `d[slot]` for slot < 4 without a dynamic index into a function-local vector.
fn comp4(d: vec4<f32>, slot: u32) -> f32 {
    return select(select(select(d.x, d.y, slot == 1u), d.z, slot == 2u), d.w, slot == 3u);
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
    if (P.limit != 0u) {
        // `LimiterState::pixel_gain`: the (zone, class) gain times the fuse gain, each
        // where applied (segment words 9 and 11).
        let zg = segs[s * SEG_WORDS + 9u];
        let fg = segs[s * SEG_WORDS + 11u];
        var g = 1.0;
        if (zg != NONE) { g = gain(zg); }
        if (fg != NONE) { g = g * gain(fg); }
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
                v = u32(encode_unit(p, comp4(d, slot)) * 65535.0 + 0.5);
            } else if (slot >= 256u && slot < 512u) {
                v = (slot - 256u) * 257u;
            }
            put_byte(&word, &acc, base + 2u * j, v >> 8u);
            put_byte(&word, &acc, base + 2u * j + 1u, v);
        } else {
            if (slot < 4u) {
                v = u32(encode_unit(p, comp4(d, slot)) * 255.0 + 0.5);
            } else if (slot >= 256u && slot < 512u) {
                v = slot - 256u;
            }
            put_byte(&word, &acc, base + j, v);
        }
    }
    if (acc != 0u && word != NONE) { atomicOr(&arena[word], acc); }
}
