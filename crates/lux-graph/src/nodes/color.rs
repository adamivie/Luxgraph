//! Pointwise colour filters (02 §15.4, M1): `fx.hue_shift`, `fx.saturation`, `fx.contrast`,
//! `fx.levels`, `fx.invert`, `fx.posterize`, `fx.colorize`, `fx.gradient_map`, `fx.tint`,
//! `fx.threshold`, `fx.fade`.
//!
//! Every node here is a fusible Pixel-IR kernel over a `Pointwise` input (`Frame`, `Field`,
//! `PixelSignal`; the output keeps the input's type). Colour work happens on the straight
//! (un-premultiplied) colour and is premultiplied again on output, so α is preserved.
//!
//! **Precision contract.** None of these nodes feeds a quotient into a discontinuity. The two
//! quantising nodes (`fx.posterize`, `fx.threshold`) ramp every step over a minimum width in
//! *value* space (`smoothness` / `softness`, never 0): their inputs may be f16-materialised on
//! the GPU, and a hard step would flip whole levels between backends. The ramp's slope
//! (1.5 / width) multiplies that storage error, so the defaults (0.2, slope 7.5) keep a
//! one-ULP f16 input difference inside the parity budget.

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::TypeClass;

use crate::ir::{IrBuilder, Op, Val};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};

use super::common::{
    Def, Kern, PAL_1, PAL_2, PAL_3, PAL_4, PAL_STOPS, color, desc, emit_premul, enumeration, float,
    luma, mix4, palette, palette_stops, pcolor, pv, straight, var_port,
};

/// `fx.hue_shift` type ref.
pub const HUE_SHIFT: &str = "lux.fx.hue_shift@1";
/// `fx.saturation` type ref.
pub const SATURATION: &str = "lux.fx.saturation@1";
/// `fx.contrast` type ref.
pub const CONTRAST: &str = "lux.fx.contrast@1";
/// `fx.levels` type ref.
pub const LEVELS: &str = "lux.fx.levels@1";
/// `fx.invert` type ref.
pub const INVERT: &str = "lux.fx.invert@1";
/// `fx.posterize` type ref.
pub const POSTERIZE: &str = "lux.fx.posterize@1";
/// `fx.colorize` type ref.
pub const COLORIZE: &str = "lux.fx.colorize@1";
/// `fx.gradient_map` type ref.
pub const GRADIENT_MAP: &str = "lux.fx.gradient_map@1";
/// `fx.tint` type ref.
pub const TINT: &str = "lux.fx.tint@1";
/// `fx.threshold` type ref.
pub const THRESHOLD: &str = "lux.fx.threshold@1";
/// `fx.fade` type ref.
pub const FADE: &str = "lux.fx.fade@1";

/// The common `Pointwise → Pointwise` port pair.
pub(crate) const PW_IN: &[PortDescriptor] = &[var_port("in", "In", TypeClass::Pointwise, true)];
/// Output of [`PW_IN`] nodes (same type as the input).
pub(crate) const PW_OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Pointwise, false)];

const fn filter(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Filter, label, doc, PW_IN, PW_OUT, params)
}

const AMOUNT_UNIT: ParamDescriptor = float(
    "amount",
    "Amount",
    0.0,
    1.0,
    1.0,
    Unit::None,
    "Mix between the input (0) and the full effect (1).",
);

// ---------------------------------------------------------------------------------------------
// fx.hue_shift

const HUE_MODES: &[(&str, &str)] = &[("hsv", "HSV"), ("oklch", "OKLCh")];

const HUE_PARAMS: &[ParamDescriptor] = &[
    float(
        "amount",
        "Shift",
        -4.0,
        4.0,
        0.0,
        Unit::None,
        "Hue rotation in turns (1 = a full turn).",
    ),
    enumeration(
        "mode",
        "Space",
        HUE_MODES,
        0,
        false,
        "Colour space of the rotation: HSV (classic hue wheel) or OKLCh (perceptual: keeps \
         lightness and chroma; structural).",
    ),
];

static HUE_DESC: NodeDescriptor = filter(
    HUE_SHIFT,
    "Hue shift",
    "Rotates the hue of the input. HSV mode keeps value and saturation; OKLCh mode rotates in \
     the OKLab a/b plane and keeps perceptual lightness and chroma. W and α are unchanged.",
    HUE_PARAMS,
);

/// Linear sRGB → OKLab (Björn Ottosson's matrices; cube root of non-negative LMS).
pub(crate) fn rgb_to_oklab(b: &mut IrBuilder, c: [Val; 3]) -> [Val; 3] {
    const M1: [[f32; 3]; 3] = [
        [0.412_221_46, 0.536_332_55, 0.051_445_995],
        [0.211_903_5, 0.680_699_5, 0.107_396_96],
        [0.088_302_46, 0.281_718_85, 0.629_978_7],
    ];
    const M2: [[f32; 3]; 3] = [
        [0.210_454_26, 0.793_617_8, -0.004_072_047],
        [1.977_998_5, -2.428_592_2, 0.450_593_7],
        [0.025_904_037, 0.782_771_77, -0.808_675_77],
    ];
    let third = b.konst(1.0 / 3.0);
    let lms = mat3(b, &M1, c).map(|v| b.bin(Op::Pow, v, third));
    mat3(b, &M2, lms)
}

/// OKLab → linear sRGB (inverse of [`rgb_to_oklab`]).
pub(crate) fn oklab_to_rgb(b: &mut IrBuilder, lab: [Val; 3]) -> [Val; 3] {
    const M2I: [[f32; 3]; 3] = [
        [1.0, 0.396_337_78, 0.215_803_76],
        [1.0, -0.105_561_346, -0.063_854_17],
        [1.0, -0.089_484_18, -1.291_485_5],
    ];
    const M1I: [[f32; 3]; 3] = [
        [4.076_741_7, -3.307_711_6, 0.230_969_94],
        [-1.268_438, 2.609_757_4, -0.341_319_38],
        [-0.004_196_086_3, -0.703_418_6, 1.707_614_7],
    ];
    let l = mat3(b, &M2I, lab);
    let cube = l.map(|v| {
        let s = b.mul(v, v);
        b.mul(s, v)
    });
    mat3(b, &M1I, cube)
}

fn mat3(b: &mut IrBuilder, m: &[[f32; 3]; 3], v: [Val; 3]) -> [Val; 3] {
    [0, 1, 2].map(|r| {
        let k0 = b.konst(m[r][0]);
        let k1 = b.konst(m[r][1]);
        let k2 = b.konst(m[r][2]);
        let acc = b.mul(v[0], k0);
        let acc = b.tri(Op::Fma, v[1], k1, acc);
        b.tri(Op::Fma, v[2], k2, acc)
    })
}

/// Linear RGB → HSV with hue in turns. Continuous wherever the colour is not grey; at grey
/// (chroma 0) the hue is 0 and saturation 0, so every consumer that scales by saturation is
/// continuous there too.
pub(crate) fn rgb_to_hsv(b: &mut IrBuilder, c: [Val; 3]) -> [Val; 3] {
    let [r, g, bl] = c;
    let v = b.max(r, g);
    let v = b.max(v, bl);
    let mn = b.min(r, g);
    let mn = b.min(mn, bl);
    let ch = b.sub(v, mn);
    let s = b.div(ch, v);
    let gb = b.sub(g, bl);
    let br = b.sub(bl, r);
    let rg = b.sub(r, g);
    let h_r = b.div(gb, ch);
    let h_g = b.div(br, ch);
    let two = b.konst(2.0);
    let h_g = b.add(h_g, two);
    let h_b = b.div(rg, ch);
    let four = b.konst(4.0);
    let h_b = b.add(h_b, four);
    // r is the max: r ≥ g and r ≥ b; else g is the max: g ≥ b.
    let r_ge_g = b.bin(Op::Step, g, r);
    let r_ge_b = b.bin(Op::Step, bl, r);
    let r_max = b.mul(r_ge_g, r_ge_b);
    let g_max = b.bin(Op::Step, bl, g);
    let h_gb = b.select(g_max, h_g, h_b);
    let h6 = b.select(r_max, h_r, h_gb);
    let sixth = b.konst(1.0 / 6.0);
    let h = b.mul(h6, sixth);
    let h = b.fract(h);
    [h, s, v]
}

fn lower_hue(b: &mut IrBuilder, p: &ParamRefs, mode: &u32) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let turns = pv(b, p, "amount");
    let rgb = if *mode == 1 {
        let tau = b.konst(std::f32::consts::TAU);
        let ang = b.mul(turns, tau);
        let cs = b.un(Op::Cos, ang);
        let sn = b.un(Op::Sin, ang);
        let zero = b.konst(0.0);
        let rgb = [c[0], c[1], c[2]].map(|v| b.max(v, zero));
        let [l, la, lb] = rgb_to_oklab(b, rgb);
        let a1 = b.mul(la, cs);
        let nb = b.mul(lb, sn);
        let a2 = b.sub(a1, nb);
        let b1 = b.mul(la, sn);
        let b2 = b.tri(Op::Fma, lb, cs, b1);
        oklab_to_rgb(b, [l, a2, b2])
    } else {
        let [h, s, v] = rgb_to_hsv(b, [c[0], c[1], c[2]]);
        let h = b.add(h, turns);
        b.hsv2rgb(h, s, v)
    };
    emit_premul(b, [rgb[0], rgb[1], rgb[2], c[3]], a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.saturation

const SAT_PARAMS: &[ParamDescriptor] = &[float(
    "amount",
    "Saturation",
    0.0,
    4.0,
    1.0,
    Unit::None,
    "0 = greyscale (luma), 1 = unchanged, above 1 = boosted (linear-light, luma-preserving).",
)];

static SAT_DESC: NodeDescriptor = filter(
    SATURATION,
    "Saturation",
    "Scales colour saturation around the Rec. 709 luma, preserving luminance.",
    SAT_PARAMS,
);

fn lower_saturation(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let zero = b.konst(0.0);
    let y = luma(b, [c[0], c[1], c[2], zero]);
    let k = pv(b, p, "amount");
    let rgb = [c[0], c[1], c[2]].map(|v| b.mix(y, v, k));
    emit_premul(b, [rgb[0], rgb[1], rgb[2], c[3]], a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.contrast

const CONTRAST_PARAMS: &[ParamDescriptor] = &[
    float(
        "contrast",
        "Contrast",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Slope around the pivot (1 = unchanged, 0 = flat at the pivot).",
    ),
    float(
        "pivot",
        "Pivot",
        0.0,
        1.0,
        0.18,
        Unit::None,
        "Level that stays fixed (linear light; 0.18 = mid grey).",
    ),
];

static CONTRAST_DESC: NodeDescriptor = filter(
    CONTRAST,
    "Contrast",
    "Scales every colour channel (RGBW) away from the pivot level; results below 0 clamp to 0.",
    CONTRAST_PARAMS,
);

fn lower_contrast(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let k = pv(b, p, "contrast");
    let pivot = pv(b, p, "pivot");
    let zero = b.konst(0.0);
    let out = c.map(|v| {
        let d = b.sub(v, pivot);
        let o = b.tri(Op::Fma, d, k, pivot);
        b.max(o, zero)
    });
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.levels

const LEVELS_PARAMS: &[ParamDescriptor] = &[
    float(
        "in_black",
        "Input black",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Input level mapped to the output black.",
    ),
    float(
        "in_white",
        "Input white",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Input level mapped to the output white.",
    ),
    float(
        "gamma",
        "Gamma",
        0.1,
        10.0,
        1.0,
        Unit::None,
        "Midtone gamma (above 1 brightens the midtones).",
    ),
    float(
        "out_black",
        "Output black",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Output level of the input black.",
    ),
    float(
        "out_white",
        "Output white",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Output level of the input white.",
    ),
];

static LEVELS_DESC: NodeDescriptor = filter(
    LEVELS,
    "Levels",
    "Classic levels: maps [input black, input white] to [0, 1] (clamped), applies the midtone \
     gamma, then maps to [output black, output white]. Applies to R, G, B and W.",
    LEVELS_PARAMS,
);

fn lower_levels(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let ib = pv(b, p, "in_black");
    let iw = pv(b, p, "in_white");
    let gamma = pv(b, p, "gamma");
    let ob = pv(b, p, "out_black");
    let ow = pv(b, p, "out_white");
    // Uniform-only quotients: the per-pixel work is a multiply (no per-pixel division).
    let span = b.sub(iw, ib);
    let eps = b.konst(1.0e-6);
    let span = b.max(span, eps);
    let one = b.konst(1.0);
    let inv_span = b.div(one, span);
    let inv_gamma = b.div(one, gamma);
    let orange = b.sub(ow, ob);
    let out = c.map(|v| {
        let t = b.sub(v, ib);
        let t = b.mul(t, inv_span);
        let t = b.saturate(t);
        let t = b.bin(Op::Pow, t, inv_gamma);
        b.tri(Op::Fma, t, orange, ob)
    });
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.invert

const INVERT_PARAMS: &[ParamDescriptor] = &[AMOUNT_UNIT];

static INVERT_DESC: NodeDescriptor = filter(
    INVERT,
    "Invert",
    "Inverts the straight colour (`1 − c`, HDR values above 1 invert to 0). W and α are kept.",
    INVERT_PARAMS,
);

fn lower_invert(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let k = pv(b, p, "amount");
    let one = b.konst(1.0);
    let rgb = [c[0], c[1], c[2]].map(|v| {
        let s = b.saturate(v);
        let inv = b.sub(one, s);
        b.mix(v, inv, k)
    });
    emit_premul(b, [rgb[0], rgb[1], rgb[2], c[3]], a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.posterize

const POSTER_MODES: &[(&str, &str)] = &[("channels", "Per channel"), ("luma", "Luma")];

const POSTER_PARAMS: &[ParamDescriptor] = &[
    float(
        "levels",
        "Levels",
        2.0,
        64.0,
        4.0,
        Unit::None,
        "Output levels per channel between 0 and 1 (2 = on/off).",
    ),
    enumeration(
        "mode",
        "Mode",
        POSTER_MODES,
        0,
        false,
        "Quantise each channel, or quantise the luma and keep the hue (structural).",
    ),
    float(
        "smoothness",
        "Smoothness",
        0.001,
        1.0,
        0.2,
        Unit::None,
        "Width of each step's ramp as a fraction of the step (never a hard edge). The ramp's \
         slope is 1.5 / smoothness, which also scales any input error.",
    ),
];

static POSTER_DESC: NodeDescriptor = filter(
    POSTERIZE,
    "Posterize",
    "Quantises colour to a number of levels, per channel or by luma. Each step ramps over \
     `smoothness` of a level, so slowly moving content steps without flicker.",
    POSTER_PARAMS,
);

/// Staircase `x → round-down(x · (L − 1)) / (L − 1)` on `[0, 1]` whose steps ramp over the top
/// `smooth` fraction of each level (continuous).
fn soft_quantize(b: &mut IrBuilder, x: Val, levels: Val, smooth: Val) -> Val {
    let one = b.konst(1.0);
    let steps = b.sub(levels, one);
    let s = b.saturate(x);
    let y = b.mul(s, steps);
    let k = b.un(Op::Floor, y);
    let f = b.sub(y, k);
    let lo = b.sub(one, smooth);
    let ramp = b.smoothstep(lo, one, f);
    let q = b.add(k, ramp);
    let q = b.min(q, steps);
    let inv = b.div(one, steps);
    b.mul(q, inv)
}

fn lower_posterize(b: &mut IrBuilder, p: &ParamRefs, mode: &u32) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let levels = pv(b, p, "levels");
    let smooth = pv(b, p, "smoothness");
    let out = if *mode == 1 {
        let y = luma(b, c);
        let q = soft_quantize(b, y, levels, smooth);
        // Scale the colour by q / y (y > 0) — a uniform-free quotient, but continuous: it
        // feeds no edge.
        let k = b.div(q, y);
        c.map(|v| b.mul(v, k))
    } else {
        c.map(|v| soft_quantize(b, v, levels, smooth))
    };
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.colorize

const COLORIZE_PARAMS: &[ParamDescriptor] = &[
    color(
        "color",
        "Colour",
        LinColor::rgb(1.0, 0.6, 0.2),
        "Colour the luma is mapped onto.",
    ),
    AMOUNT_UNIT,
];

static COLORIZE_DESC: NodeDescriptor = filter(
    COLORIZE,
    "Colorize",
    "Replaces the colour by `luma · colour` (a monochrome tint), mixed by amount.",
    COLORIZE_PARAMS,
);

fn lower_colorize(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let y = luma(b, c);
    let tint = pcolor(b, p, "color");
    let k = pv(b, p, "amount");
    let mono = tint.map(|t| b.mul(t, y));
    let out = mix4(b, c, mono, k);
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.gradient_map

const GMAP_PARAMS: &[ParamDescriptor] = &[PAL_STOPS, PAL_1, PAL_2, PAL_3, PAL_4, AMOUNT_UNIT];

static GMAP_DESC: NodeDescriptor = filter(
    GRADIENT_MAP,
    "Gradient map",
    "Maps the luma (clamped to [0, 1]) through the palette: colour 1 at black … last colour \
     at white, linearly interpolated.",
    GMAP_PARAMS,
);

fn lower_gradient_map(b: &mut IrBuilder, p: &ParamRefs, stops: &u32) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let y = luma(b, c);
    let mapped = palette(b, p, *stops, y, false);
    let k = pv(b, p, "amount");
    let out = mix4(b, c, mapped, k);
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.tint

const TINT_MODES: &[(&str, &str)] = &[
    ("multiply", "Multiply"),
    ("screen", "Screen"),
    ("overlay", "Overlay"),
];

const TINT_PARAMS: &[ParamDescriptor] = &[
    color(
        "color",
        "Colour",
        LinColor::rgb(1.0, 0.8, 0.6),
        "Tint colour.",
    ),
    AMOUNT_UNIT,
    enumeration(
        "mode",
        "Mode",
        TINT_MODES,
        0,
        false,
        "How the tint combines with the input (structural).",
    ),
];

static TINT_DESC: NodeDescriptor = filter(
    TINT,
    "Tint",
    "Tints the input with a colour by multiply, screen or overlay (overlay on values clamped \
     to [0, 1] with the HDR excess added back, 02 §15.5).",
    TINT_PARAMS,
);

fn lower_tint(b: &mut IrBuilder, p: &ParamRefs, mode: &u32) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let t = pcolor(b, p, "color");
    let k = pv(b, p, "amount");
    let one = b.konst(1.0);
    let two = b.konst(2.0);
    let half = b.konst(0.5);
    let tinted: [Val; 4] = [0, 1, 2, 3].map(|i| match *mode {
        0 => b.mul(c[i], t[i]),
        1 => {
            let x = b.sub(one, c[i]);
            let y = b.sub(one, t[i]);
            let xy = b.mul(x, y);
            b.sub(one, xy)
        }
        _ => {
            // Overlay on display-referred [0, 1] values, HDR excess added back.
            let s = b.saturate(c[i]);
            let excess = b.sub(c[i], s);
            let mul = b.mul(s, t[i]);
            let mul = b.mul(mul, two);
            let x = b.sub(one, s);
            let y = b.sub(one, t[i]);
            let scr = b.mul(x, y);
            let scr = b.mul(scr, two);
            let scr = b.sub(one, scr);
            let lo = b.bin(Op::Lt, s, half);
            let o = b.select(lo, mul, scr);
            b.add(o, excess)
        }
    });
    let out = mix4(b, c, tinted, k);
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.threshold

const THRESH_MODES: &[(&str, &str)] = &[("mask", "White mask"), ("keep", "Keep input")];

const THRESH_PARAMS: &[ParamDescriptor] = &[
    float(
        "level",
        "Level",
        0.0,
        4.0,
        0.5,
        Unit::None,
        "Luma threshold.",
    ),
    float(
        "softness",
        "Softness",
        0.001,
        1.0,
        0.2,
        Unit::None,
        "Width of the transition around the level (never a hard edge). The transition's slope \
         is 1.5 / softness, which also scales any input error.",
    ),
    enumeration(
        "mode",
        "Output",
        THRESH_MODES,
        0,
        false,
        "White where above the level (a mask), or the input where above (structural).",
    ),
];

static THRESH_DESC: NodeDescriptor = filter(
    THRESHOLD,
    "Threshold",
    "Luma threshold with a soft transition: outputs a white mask (or the input) where the \
     luma exceeds the level, black below.",
    THRESH_PARAMS,
);

fn lower_threshold(b: &mut IrBuilder, p: &ParamRefs, mode: &u32) -> Result<(), Diagnostic> {
    let (c, a) = straight(b, 0);
    let y = luma(b, c);
    let level = pv(b, p, "level");
    let soft = pv(b, p, "softness");
    let half = b.konst(0.5);
    let hs = b.mul(soft, half);
    let lo = b.sub(level, hs);
    let hi = b.add(level, hs);
    let k = b.smoothstep(lo, hi, y);
    let out = if *mode == 1 {
        c.map(|v| b.mul(v, k))
    } else {
        let zero = b.konst(0.0);
        [k, k, k, zero]
    };
    emit_premul(b, out, a);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.fade

const FADE_TARGETS: &[(&str, &str)] = &[
    ("black", "Black"),
    ("white", "White"),
    ("color", "Colour"),
    ("transparent", "Transparent"),
];

const FADE_PARAMS: &[ParamDescriptor] = &[
    float(
        "amount",
        "Amount",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "0 = input, 1 = fully faded to the target.",
    ),
    enumeration(
        "to",
        "To",
        FADE_TARGETS,
        0,
        false,
        "Fade target (structural).",
    ),
    color(
        "color",
        "Colour",
        LinColor::BLACK,
        "Target colour for `to = colour`.",
    ),
];

static FADE_DESC: NodeDescriptor = filter(
    FADE,
    "Fade",
    "Fades the input towards black, white, a colour or transparency (premultiplied mix).",
    FADE_PARAMS,
);

fn lower_fade(b: &mut IrBuilder, p: &ParamRefs, to: &u32) -> Result<(), Diagnostic> {
    let input = b.input_rgbwa(0);
    let k = pv(b, p, "amount");
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let target = match *to {
        0 => [zero, zero, zero, zero, one],
        1 => [one, one, one, zero, one],
        2 => {
            let c = pcolor(b, p, "color");
            [c[0], c[1], c[2], c[3], one]
        }
        _ => [zero; 5],
    };
    let out = super::common::mix5(b, input, target, k);
    b.output(out);
    Ok(())
}

/// Kernel configured by the structural enum param `key`.
fn build_mode(
    req: &BuildRequest<'_>,
    key: &str,
    lower: super::common::LowerFn<u32>,
) -> Result<BuiltNode, Diagnostic> {
    Ok(Kern::built(req.params.index(key), lower))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &HUE_DESC,
            build: |q| build_mode(q, "mode", lower_hue),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SAT_DESC,
            build: |_| Ok(Kern::built((), lower_saturation)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CONTRAST_DESC,
            build: |_| Ok(Kern::built((), lower_contrast)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &LEVELS_DESC,
            build: |_| Ok(Kern::built((), lower_levels)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &INVERT_DESC,
            build: |_| Ok(Kern::built((), lower_invert)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &POSTER_DESC,
            build: |q| build_mode(q, "mode", lower_posterize),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &COLORIZE_DESC,
            build: |_| Ok(Kern::built((), lower_colorize)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &GMAP_DESC,
            build: |q| Ok(Kern::built(palette_stops(q.params), lower_gradient_map)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TINT_DESC,
            build: |q| build_mode(q, "mode", lower_tint),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &THRESH_DESC,
            build: |q| build_mode(q, "mode", lower_threshold),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &FADE_DESC,
            build: |q| build_mode(q, "to", lower_fade),
            state: None,
        }
    );
}
