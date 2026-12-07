//! WGSL twins of [`crate::blend`] (05 §5.3–5.5): one WGSL function per [`BlendMode`], used by
//! the mixer's fused `Composite` kernel and by `comp.blend` in graph codegen. Parity with the CPU
//! kernels is pinned by the 05 §5.5 golden values ([`crate::blend::GOLDEN_CASES`]: 1e-5 on the
//! CPU, f16 tolerance 2e-3 on the GPU) and by a randomized CPU/GPU parity test.
//!
//! # ABI
//!
//! ```wgsl
//! struct LuxPx { c: vec4<f32>, a: f32 }   // premultiplied linear RGBW + α
//! fn blend_<mode>(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx
//! fn lux_blend(mode: u32, d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx   // by slot index
//! fn lux_luma(c: vec4<f32>) -> f32
//! ```
//!
//! `d` is the destination, `s` the **pre-gain** source, `o` the opacity (scales colour and α) and
//! `g` the colour gain (intensity); the caller passes sanitized values (`o ∈ [0, 1]`, `g ≥ 0`),
//! exactly like [`crate::blend::blend`]. All identifiers the library declares start with `lux_`
//! or `blend_`, so it can be concatenated into any kernel.
//!
//! **Owner:** mixer agent.

use crate::blend::BlendMode;

/// The WGSL library (see the module docs for the ABI).
const LIBRARY: &str = r"
struct LuxPx {
    c: vec4<f32>,
    a: f32,
}

const LUX_LUMA: vec4<f32> = vec4<f32>(0.2126, 0.7152, 0.0722, 1.0);

fn lux_luma(c: vec4<f32>) -> f32 {
    return dot(c, LUX_LUMA);
}

fn lux_straight(c: vec4<f32>, a: f32) -> vec4<f32> {
    return c / max(a, 1.0e-6);
}

// The HDR excess added back by the display-referred modes (05 §5.4).
fn lux_excess(s: vec4<f32>, d: vec4<f32>) -> vec4<f32> {
    return max(s - min(s, vec4<f32>(1.0)), d - min(d, vec4<f32>(1.0)));
}

fn lux_hard_light(s: vec4<f32>, d: vec4<f32>) -> vec4<f32> {
    let lo = 2.0 * s * d;
    let hi = vec4<f32>(1.0) - 2.0 * (vec4<f32>(1.0) - s) * (vec4<f32>(1.0) - d);
    return select(hi, lo, s <= vec4<f32>(0.5));
}

fn lux_soft_light(s: vec4<f32>, d: vec4<f32>) -> vec4<f32> {
    let lo = d - (vec4<f32>(1.0) - 2.0 * s) * d * (vec4<f32>(1.0) - d);
    let e = select(sqrt(max(d, vec4<f32>(0.0))), ((16.0 * d - 12.0) * d + 4.0) * d,
                   d <= vec4<f32>(0.25));
    let hi = d + (2.0 * s - 1.0) * (e - d);
    return select(hi, lo, s <= vec4<f32>(0.5));
}

// Gain stage (05 §5.2): s' colour and α.
fn lux_gain(s: LuxPx, o: f32, g: f32) -> LuxPx {
    return LuxPx(s.c * (o * g), s.a * o);
}

// W3C premultiplied separable form with the blend result `b` on straight colours.
fn lux_separable(d: LuxPx, sp: LuxPx, b: vec4<f32>) -> LuxPx {
    let c = sp.a * d.a * b + sp.c * (1.0 - d.a) + d.c * (1.0 - sp.a);
    return LuxPx(c, sp.a + d.a * (1.0 - sp.a));
}

fn lux_mask(d: LuxPx, o: f32, m: f32) -> LuxPx {
    let k = 1.0 - o + o * m;
    return LuxPx(d.c * k, d.a * k);
}

fn blend_normal(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return LuxPx(sp.c + d.c * (1.0 - sp.a), sp.a + d.a * (1.0 - sp.a));
}

fn blend_add(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return LuxPx(d.c + sp.c, sp.a + d.a * (1.0 - sp.a));
}

fn blend_multiply(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return lux_separable(d, sp, lux_straight(sp.c, sp.a) * lux_straight(d.c, d.a));
}

fn blend_screen(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    let ss = lux_straight(sp.c, sp.a);
    let dd = lux_straight(d.c, d.a);
    let s1 = min(ss, vec4<f32>(1.0));
    let d1 = min(dd, vec4<f32>(1.0));
    return lux_separable(d, sp, s1 + d1 - s1 * d1 + lux_excess(ss, dd));
}

fn blend_max(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return lux_separable(d, sp, max(lux_straight(sp.c, sp.a), lux_straight(d.c, d.a)));
}

fn blend_min(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return lux_separable(d, sp, min(lux_straight(sp.c, sp.a), lux_straight(d.c, d.a)));
}

fn blend_subtract(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return LuxPx(max(d.c - sp.c, vec4<f32>(0.0)), d.a);
}

fn blend_difference(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return lux_separable(d, sp, abs(lux_straight(sp.c, sp.a) - lux_straight(d.c, d.a)));
}

fn blend_overlay(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    let ss = lux_straight(sp.c, sp.a);
    let dd = lux_straight(d.c, d.a);
    let b = lux_hard_light(min(dd, vec4<f32>(1.0)), min(ss, vec4<f32>(1.0)));
    return lux_separable(d, sp, b + lux_excess(ss, dd));
}

fn blend_soft_light(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    let ss = lux_straight(sp.c, sp.a);
    let dd = lux_straight(d.c, d.a);
    let b = lux_soft_light(min(ss, vec4<f32>(1.0)), min(dd, vec4<f32>(1.0)));
    return lux_separable(d, sp, b + lux_excess(ss, dd));
}

fn blend_hard_light(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    let ss = lux_straight(sp.c, sp.a);
    let dd = lux_straight(d.c, d.a);
    let b = lux_hard_light(min(ss, vec4<f32>(1.0)), min(dd, vec4<f32>(1.0)));
    return lux_separable(d, sp, b + lux_excess(ss, dd));
}

fn blend_exclusion(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    let ss = lux_straight(sp.c, sp.a);
    let dd = lux_straight(d.c, d.a);
    let s1 = min(ss, vec4<f32>(1.0));
    let d1 = min(dd, vec4<f32>(1.0));
    return lux_separable(d, sp, s1 + d1 - 2.0 * s1 * d1 + lux_excess(ss, dd));
}

fn blend_mask(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    return lux_mask(d, o, clamp(lux_luma(s.c), 0.0, 1.0));
}

fn blend_inverse_mask(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    return lux_mask(d, o, 1.0 - clamp(lux_luma(s.c), 0.0, 1.0));
}

fn blend_alpha_mask(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    return lux_mask(d, o, clamp(s.a, 0.0, 1.0));
}

fn blend_htp(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    return LuxPx(max(d.c, sp.c), max(d.a, sp.a));
}

fn blend_ltp(d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    let sp = lux_gain(s, o, g);
    if (sp.a > 0.0) {
        return LuxPx(sp.c + d.c * (1.0 - sp.a), sp.a + d.a * (1.0 - sp.a));
    }
    return d;
}

// Dispatch by `BlendMode` slot index; unknown indices behave as Normal (like the CPU, whose
// slot resolution never yields an unknown mode).
fn lux_blend(mode: u32, d: LuxPx, s: LuxPx, o: f32, g: f32) -> LuxPx {
    switch mode {
        case 1u: { return blend_add(d, s, o, g); }
        case 2u: { return blend_multiply(d, s, o, g); }
        case 3u: { return blend_screen(d, s, o, g); }
        case 4u: { return blend_max(d, s, o, g); }
        case 5u: { return blend_min(d, s, o, g); }
        case 6u: { return blend_subtract(d, s, o, g); }
        case 7u: { return blend_difference(d, s, o, g); }
        case 8u: { return blend_overlay(d, s, o, g); }
        case 9u: { return blend_soft_light(d, s, o, g); }
        case 10u: { return blend_hard_light(d, s, o, g); }
        case 11u: { return blend_exclusion(d, s, o, g); }
        case 12u: { return blend_mask(d, s, o, g); }
        case 13u: { return blend_inverse_mask(d, s, o, g); }
        case 14u: { return blend_alpha_mask(d, s, o, g); }
        case 15u: { return blend_htp(d, s, o, g); }
        case 16u: { return blend_ltp(d, s, o, g); }
        default: { return blend_normal(d, s, o, g); }
    }
}
";

/// WGSL source of all blend functions (see the module docs for the ABI).
#[must_use]
pub fn wgsl_library() -> &'static str {
    LIBRARY
}

/// WGSL function name for `mode` (e.g. `"blend_add"`).
#[must_use]
pub fn wgsl_fn(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Add => "blend_add",
        BlendMode::Multiply => "blend_multiply",
        BlendMode::Screen => "blend_screen",
        BlendMode::Max => "blend_max",
        BlendMode::Min => "blend_min",
        BlendMode::Subtract => "blend_subtract",
        BlendMode::Difference => "blend_difference",
        BlendMode::Overlay => "blend_overlay",
        BlendMode::SoftLight => "blend_soft_light",
        BlendMode::HardLight => "blend_hard_light",
        BlendMode::Exclusion => "blend_exclusion",
        BlendMode::Mask => "blend_mask",
        BlendMode::InverseMask => "blend_inverse_mask",
        BlendMode::AlphaMask => "blend_alpha_mask",
        BlendMode::Htp => "blend_htp",
        BlendMode::Ltp => "blend_ltp",
        // Normal and any mode added later without a WGSL twin (the live blend slot never
        // carries such an index: modes are added together with both kernels, D8).
        _ => "blend_normal",
    }
}

#[cfg(test)]
mod tests {
    use wgpu::naga;

    use super::*;

    fn validate(src: &str) -> naga::valid::ModuleInfo {
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)))
    }

    #[test]
    fn library_validates_without_a_device() {
        let _ = validate(wgsl_library());
    }

    #[test]
    fn every_mode_has_a_distinct_declared_function() {
        let module = naga::front::wgsl::parse_str(wgsl_library()).expect("parse");
        let names: Vec<&str> = module
            .functions
            .iter()
            .filter_map(|(_, f)| f.name.as_deref())
            .collect();
        let mut seen = std::collections::HashSet::new();
        for m in BlendMode::ALL {
            let f = wgsl_fn(m);
            assert!(names.contains(&f), "{m:?}: `{f}` is not declared");
            assert!(seen.insert(f), "{m:?}: `{f}` shared with another mode");
            // The dispatcher routes the slot index to the same function.
            let case = format!("case {}u: {{ return {f}(", m.index());
            assert!(
                m == BlendMode::Normal || wgsl_library().contains(&case),
                "{m:?}: lux_blend does not dispatch index {} to {f}",
                m.index()
            );
        }
    }

    #[test]
    fn library_composes_into_a_kernel() {
        let src = format!(
            "{}\n@group(0) @binding(0) var<storage, read_write> buf: array<vec4<f32>>;\n\
             @compute @workgroup_size(64)\n\
             fn main(@builtin(global_invocation_id) id: vec3<u32>) {{\n\
                 let i = id.x;\n\
                 let r = lux_blend(i % 17u, LuxPx(buf[i], 1.0), LuxPx(buf[i], 0.5), 0.5, 1.0);\n\
                 buf[i] = r.c * r.a;\n\
             }}\n",
            wgsl_library()
        );
        let _ = validate(&src);
    }
}
