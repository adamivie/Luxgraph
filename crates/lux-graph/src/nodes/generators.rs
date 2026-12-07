//! Generators (02 §15.1, M0 subset): `gen.solid`, `gen.gradient`, `gen.rainbow`, `gen.chase`,
//! `gen.sparkle`, `gen.noise`, `gen.test_pattern`. All are Pixel-IR kernels producing an
//! opaque `Field<Color>` (test pattern: `Frame`).

use std::borrow::Cow;

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, ErrorPolicy, PortType};

use crate::context::EvalCtx;
use crate::ir::math::NOISE_Z_PERIOD;
use crate::ir::{IrBuilder, Op, PixelAttr};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, PhaseState, StateDesc};

use super::common::{
    COORD_MODES, Def, INTENSITY, Kern, PHASE_OFFSET, PhaseParams, SYNC, WHITE, color, coord,
    emit_opaque, enumeration, fingerprint, float, int, mix4, pcolor, phase_state, port, pv, scale4,
    seed, seed_f32, speed,
};

/// `gen.solid` type ref.
pub const SOLID: &str = "lux.gen.solid@1";
/// `gen.gradient` type ref.
pub const GRADIENT: &str = "lux.gen.gradient@1";
/// `gen.rainbow` type ref.
pub const RAINBOW: &str = "lux.gen.rainbow@1";
/// `gen.chase` type ref.
pub const CHASE: &str = "lux.gen.chase@1";
/// `gen.sparkle` type ref.
pub const SPARKLE: &str = "lux.gen.sparkle@1";
/// `gen.noise` type ref.
pub const NOISE: &str = "lux.gen.noise@1";
/// `gen.test_pattern` type ref.
pub const TEST_PATTERN: &str = "lux.gen.test_pattern@1";

const FIELD_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Color), false)];

const fn gen_desc(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    NodeDescriptor {
        ty,
        category: Category::Generator,
        label,
        doc,
        inputs: Cow::Borrowed(&[]),
        outputs: Cow::Borrowed(FIELD_OUT),
        params: Cow::Borrowed(params),
        default_on_error: ErrorPolicy::Black,
        deterministic: true,
    }
}

/// Writes the phase (turns) into `derived[0]`.
fn prepare_phase(
    p: &PhaseParams,
    cx: &EvalCtx<'_>,
    derived: &mut [f32],
    state: Option<&mut dyn NodeState>,
) {
    let ph = p.phase(cx, state, 1.0);
    if let Some(d) = derived.first_mut() {
        *d = ph as f32;
    }
}

// ---------------------------------------------------------------------------------------------
// gen.solid

const SOLID_PARAMS: &[ParamDescriptor] = &[
    color("color", "Colour", LinColor::WHITE, "Fill colour."),
    INTENSITY,
    WHITE,
];

static SOLID_DESC: NodeDescriptor = gen_desc(
    SOLID,
    "Solid",
    "Fills every pixel with one colour.",
    SOLID_PARAMS,
);

fn lower_solid(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let c = pcolor(b, p, "color");
    emit_opaque(b, p, c);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// gen.gradient

const EXTEND_MODES: &[(&str, &str)] = &[
    ("clamp", "Clamp"),
    ("repeat", "Repeat"),
    ("mirror", "Mirror"),
];

const GRADIENT_PARAMS: &[ParamDescriptor] = &[
    color(
        "color_a",
        "Colour A",
        LinColor::BLACK,
        "Colour at coordinate 0.",
    ),
    color(
        "color_b",
        "Colour B",
        LinColor::WHITE,
        "Colour at coordinate 1.",
    ),
    enumeration(
        "mode",
        "Coordinate",
        COORD_MODES,
        0,
        false,
        "Coordinate the gradient runs along.",
    ),
    enumeration(
        "extend",
        "Extend",
        EXTEND_MODES,
        1,
        false,
        "Behaviour outside [0, 1].",
    ),
    float(
        "repeat",
        "Repeat",
        0.01,
        100.0,
        1.0,
        Unit::None,
        "Gradient repetitions over the coordinate range.",
    ),
    speed(0.0),
    SYNC,
    PHASE_OFFSET,
    INTENSITY,
    WHITE,
];

static GRADIENT_DESC: NodeDescriptor = gen_desc(
    GRADIENT,
    "Gradient",
    "Two-colour linear gradient along a spatial or topological coordinate, optionally scrolling.",
    GRADIENT_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct GradientCfg {
    mode: u32,
    extend: u32,
    phase: PhaseParams,
}

fn lower_gradient(b: &mut IrBuilder, p: &ParamRefs, c: &GradientCfg) -> Result<(), Diagnostic> {
    let u = coord(b, c.mode);
    let rep = pv(b, p, "repeat");
    let ph = b.derived(0);
    let t = b.mul(u, rep);
    let t = b.sub(t, ph);
    let t = match c.extend {
        0 => b.saturate(t),
        1 => b.fract(t),
        _ => {
            let half = b.konst(0.5);
            let h = b.mul(t, half);
            b.un(Op::Tri, h)
        }
    };
    let ca = pcolor(b, p, "color_a");
    let cb = pcolor(b, p, "color_b");
    let col = mix4(b, ca, cb, t);
    emit_opaque(b, p, col);
    Ok(())
}

fn build_gradient(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let cfg = GradientCfg {
        mode: req.params.index("mode"),
        extend: req.params.index("extend"),
        phase: PhaseParams::of(req.params),
    };
    Ok(Kern::built_with(cfg, lower_gradient, 1, |c, cx, d, s| {
        prepare_phase(&c.phase, cx, d, s);
    }))
}

// ---------------------------------------------------------------------------------------------
// gen.rainbow

const RAINBOW_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "mode",
        "Coordinate",
        COORD_MODES,
        0,
        false,
        "Coordinate the hue runs along.",
    ),
    float(
        "spread",
        "Spread",
        0.0,
        16.0,
        1.0,
        Unit::None,
        "Hue cycles over the coordinate range.",
    ),
    float(
        "saturation",
        "Saturation",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "Colour saturation.",
    ),
    speed(0.1),
    SYNC,
    PHASE_OFFSET,
    INTENSITY,
    WHITE,
];

static RAINBOW_DESC: NodeDescriptor = gen_desc(
    RAINBOW,
    "Rainbow",
    "Hue sweep along a coordinate, scrolling with speed.",
    RAINBOW_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct RainbowCfg {
    mode: u32,
    phase: PhaseParams,
}

fn lower_rainbow(b: &mut IrBuilder, p: &ParamRefs, c: &RainbowCfg) -> Result<(), Diagnostic> {
    let u = coord(b, c.mode);
    let spread = pv(b, p, "spread");
    let ph = b.derived(0);
    let h = b.mul(u, spread);
    let h = b.add(h, ph);
    let s = pv(b, p, "saturation");
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let [r, g, bl] = b.hsv2rgb(h, s, one);
    emit_opaque(b, p, [r, g, bl, zero]);
    Ok(())
}

fn build_rainbow(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let cfg = RainbowCfg {
        mode: req.params.index("mode"),
        phase: PhaseParams::of(req.params),
    };
    Ok(Kern::built_with(cfg, lower_rainbow, 1, |c, cx, d, s| {
        prepare_phase(&c.phase, cx, d, s);
    }))
}

// ---------------------------------------------------------------------------------------------
// gen.chase

const CHASE_SCOPES: &[(&str, &str)] = &[
    ("strand", "Per strand"),
    ("prop", "Per prop"),
    ("all", "Whole stage"),
];

/// Directions shared by the chase nodes.
pub(crate) const DIRECTIONS: &[(&str, &str)] = &[
    ("forward", "Forward"),
    ("reverse", "Reverse"),
    ("center_out", "Centre out"),
    ("out_center", "Out to centre"),
];

const CHASE_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "scope",
        "Scope",
        CHASE_SCOPES,
        0,
        false,
        "Index space the pulses travel along.",
    ),
    enumeration(
        "direction",
        "Direction",
        DIRECTIONS,
        0,
        false,
        "Travel direction.",
    ),
    float(
        "width",
        "Width",
        0.0,
        10_000.0,
        5.0,
        Unit::None,
        "Pulse width in pixels.",
    ),
    float(
        "gap",
        "Gap",
        0.0,
        10_000.0,
        20.0,
        Unit::None,
        "Gap between pulses in pixels.",
    ),
    float(
        "softness",
        "Softness",
        0.0,
        1000.0,
        1.0,
        Unit::None,
        "Edge ramp length in pixels (edges are anti-aliased over at least one pixel).",
    ),
    float(
        "speed",
        "Speed",
        -10_000.0,
        10_000.0,
        30.0,
        Unit::None,
        "Pixels per second (per beat when sync is on).",
    ),
    SYNC,
    color("color", "Colour", LinColor::WHITE, "Pulse colour."),
    color(
        "background",
        "Background",
        LinColor::BLACK,
        "Colour between pulses.",
    ),
    INTENSITY,
    WHITE,
];

static CHASE_DESC: NodeDescriptor = gen_desc(
    CHASE,
    "Chase",
    "Repeating pulses travelling along strands, props or the whole stage (pixel units).",
    CHASE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct ChaseCfg {
    scope: u32,
    direction: u32,
    phase: PhaseParams,
    width: u32,
    gap: u32,
}

fn lower_chase(b: &mut IrBuilder, p: &ParamRefs, c: &ChaseCfg) -> Result<(), Diagnostic> {
    let (idx, len) = match c.scope {
        0 => (PixelAttr::StrandIndex, PixelAttr::StrandLen),
        1 => (PixelAttr::PropLocal, PixelAttr::PropLen),
        _ => (PixelAttr::PixelIndex, PixelAttr::PixelCount),
    };
    let i = b.attr(idx);
    let n = b.attr(len);
    let x = directed(b, i, n, c.direction);
    let width = pv(b, p, "width");
    let gap = pv(b, p, "gap");
    let period = b.add(width, gap);
    let off = b.derived(0);
    let pos = b.sub(x, off);
    let m = b.bin(Op::Mod, pos, period);
    let k = pulse(b, p, m, width);
    let fg = pcolor(b, p, "color");
    let bg = pcolor(b, p, "background");
    let col = mix4(b, bg, fg, k);
    emit_opaque(b, p, col);
    Ok(())
}

/// Index transformed by a [`DIRECTIONS`] mode (`n` = length of the index space).
pub(crate) fn directed(
    b: &mut IrBuilder,
    i: crate::ir::Val,
    n: crate::ir::Val,
    dir: u32,
) -> crate::ir::Val {
    let one = b.konst(1.0);
    let last = b.sub(n, one);
    match dir {
        0 => i,
        1 => b.sub(last, i),
        _ => {
            let half = b.konst(0.5);
            let mid = b.mul(last, half);
            let d = b.sub(i, mid);
            let d = b.un(Op::Abs, d);
            if dir == 2 { d } else { b.sub(mid, d) }
        }
    }
}

/// Soft pulse `[0, width)` with `softness`-pixel ramps at both ends (at most half the width,
/// at least one pixel).
///
/// The one-pixel floor anti-aliases hard edges (`softness = 0`): the pulse is continuous in
/// `m`, including across the period wrap (0 at `m = 0` and as `m → period`), so a last-bit
/// difference between backends in `m` cannot switch a pixel fully on or off (conditioning
/// rule, see [`Op::Div`]). Pulses narrower than two pixels peak below 1 (their coverage).
fn pulse(
    b: &mut IrBuilder,
    p: &ParamRefs,
    m: crate::ir::Val,
    width: crate::ir::Val,
) -> crate::ir::Val {
    let soft = pv(b, p, "softness");
    let half = b.konst(0.5);
    let hw = b.mul(width, half);
    let soft = b.min(soft, hw);
    let one_px = b.konst(1.0);
    let soft = b.max(soft, one_px);
    let zero = b.konst(0.0);
    let rise = b.smoothstep(zero, soft, m);
    let e0 = b.sub(width, soft);
    let fall = b.smoothstep(e0, width, m);
    let one = b.konst(1.0);
    let keep = b.sub(one, fall);
    let k = b.mul(rise, keep);
    // Zero-width pulses render nothing.
    let has = b.bin(Op::Lt, zero, width);
    b.mul(k, has)
}

fn build_chase(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let p = req.params;
    let cfg = ChaseCfg {
        scope: p.index("scope"),
        direction: p.index("direction"),
        phase: PhaseParams::of(p),
        width: p.offset("width").unwrap_or(0),
        gap: p.offset("gap").unwrap_or(0),
    };
    Ok(Kern::built_with(cfg, lower_chase, 1, |c, cx, d, s| {
        let period = f64::from(cx.params.f32(c.width as usize) + cx.params.f32(c.gap as usize));
        let off = if period > 0.0 {
            c.phase.phase(cx, s, 1.0 / period) * period
        } else {
            0.0
        };
        if let Some(d) = d.first_mut() {
            *d = off as f32;
        }
    }))
}

// ---------------------------------------------------------------------------------------------
// gen.sparkle

const SPARKLE_PARAMS: &[ParamDescriptor] = &[
    float(
        "density",
        "Density",
        0.0,
        100.0,
        1.0,
        Unit::Hz,
        "Sparkles per pixel per second.",
    ),
    float(
        "decay",
        "Decay",
        0.001,
        10.0,
        0.3,
        Unit::Seconds,
        "Exponential decay time constant.",
    ),
    color("color", "Colour", LinColor::WHITE, "Sparkle colour."),
    seed(),
    INTENSITY,
    WHITE,
];

static SPARKLE_DESC: NodeDescriptor = gen_desc(
    SPARKLE,
    "Sparkle",
    "Random per-pixel flashes with exponential decay (per-pixel state).",
    SPARKLE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct SparkleCfg {
    density: u32,
    decay: u32,
    seed: Option<u32>,
}

fn lower_sparkle(b: &mut IrBuilder, p: &ParamRefs, _: &SparkleCfg) -> Result<(), Diagnostic> {
    let k = b.derived(0);
    let prob = b.derived(1);
    let salt = b.derived(2);
    let e = b.state_load(0);
    let i = b.attr(PixelAttr::PixelIndex);
    let r = b.hash(i, salt);
    let trig = b.bin(Op::Lt, r, prob);
    let decayed = b.mul(e, k);
    let e2 = b.max(decayed, trig);
    b.state_store(0, e2);
    let c = pcolor(b, p, "color");
    let col = scale4(b, c, e2);
    emit_opaque(b, p, col);
    Ok(())
}

fn prepare_sparkle(c: &SparkleCfg, cx: &EvalCtx<'_>, d: &mut [f32], _: Option<&mut dyn NodeState>) {
    let dt = cx.fx.time.dt.max(0.0);
    let decay = cx.params.f32(c.decay as usize).max(1.0e-3);
    let density = cx.params.f32(c.density as usize).max(0.0);
    let seed_p = c.seed.map_or(0.0, |o| cx.params.f32(o as usize));
    let k = (-dt / decay).exp();
    let prob = 1.0 - (-density * dt).exp();
    // Frame salt: exact integer < 2^23, different every frame and per seed.
    let salt = (crate::ir::math::pcg(cx.fx.time.frame as u32 ^ seed_f32(cx.seed, seed_p) as u32)
        >> 9) as f32;
    if let [dk, dp, ds, ..] = d {
        *dk = k;
        *dp = prob;
        *ds = salt;
    }
}

fn build_sparkle(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let p = req.params;
    let cfg = SparkleCfg {
        density: p.offset("density").unwrap_or(0),
        decay: p.offset("decay").unwrap_or(0),
        seed: p.offset("seed"),
    };
    Ok(Kern::built_with(cfg, lower_sparkle, 3, prepare_sparkle))
}

// ---------------------------------------------------------------------------------------------
// gen.noise

/// Maximum fBm octaves.
pub const MAX_OCTAVES: i32 = 6;

const NOISE_PARAMS: &[ParamDescriptor] = &[
    int(
        "octaves",
        "Octaves",
        1,
        MAX_OCTAVES,
        3,
        "fBm octaves (structural).",
    ),
    float(
        "scale",
        "Scale",
        0.01,
        100.0,
        4.0,
        Unit::None,
        "Noise cells across the stage.",
    ),
    float(
        "lacunarity",
        "Lacunarity",
        1.0,
        4.0,
        2.0,
        Unit::None,
        "Frequency multiplier per octave.",
    ),
    float(
        "gain",
        "Gain",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Amplitude multiplier per octave.",
    ),
    float(
        "speed",
        "Speed",
        -100.0,
        100.0,
        0.25,
        Unit::Hz,
        "Evolution rate (noise cells per second along time).",
    ),
    color("color_a", "Colour A", LinColor::BLACK, "Colour at noise 0."),
    color("color_b", "Colour B", LinColor::WHITE, "Colour at noise 1."),
    seed(),
    INTENSITY,
    WHITE,
];

static NOISE_DESC: NodeDescriptor = gen_desc(
    NOISE,
    "Noise",
    "Animated fractal gradient noise over stage x/y, mapped between two colours.",
    NOISE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct NoiseCfg {
    octaves: u32,
    speed: u32,
    seed: Option<u32>,
}

fn lower_noise(b: &mut IrBuilder, p: &ParamRefs, c: &NoiseCfg) -> Result<(), Diagnostic> {
    let x = b.attr(PixelAttr::PosNormX);
    let y = b.attr(PixelAttr::PosNormY);
    let scale = pv(b, p, "scale");
    let lac = pv(b, p, "lacunarity");
    let gain = pv(b, p, "gain");
    let mut sum = b.konst(0.0);
    let mut norm = b.konst(0.0);
    for k in 0..c.octaves {
        let kf = b.konst(k as f32);
        let f = b.bin(Op::Pow, lac, kf);
        let f = b.mul(f, scale);
        let a = b.bin(Op::Pow, gain, kf);
        let z = b.derived(2 * k);
        let o = b.derived(2 * k + 1);
        let xs = b.tri(Op::Fma, x, f, o);
        let ys = b.tri(Op::Fma, y, f, o);
        let n = b.tri(Op::Noise3, xs, ys, z);
        sum = b.tri(Op::Fma, n, a, sum);
        norm = b.add(norm, a);
    }
    let t = b.div(sum, norm);
    let t = b.saturate(t);
    let ca = pcolor(b, p, "color_a");
    let cb = pcolor(b, p, "color_b");
    let col = mix4(b, ca, cb, t);
    emit_opaque(b, p, col);
    Ok(())
}

fn prepare_noise(c: &NoiseCfg, cx: &EvalCtx<'_>, d: &mut [f32], state: Option<&mut dyn NodeState>) {
    let speed = f64::from(cx.params.f32(c.speed as usize));
    // Time coordinate integrated in turns of the noise z period (seamless wrap).
    let period = f64::from(NOISE_Z_PERIOD);
    let z = match state.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
        Some(ps) => ps.advance(speed / period, f64::from(cx.fx.time.dt)) * period,
        None => {
            let t = cx.fx.time.clip_t * speed / period;
            (t - t.floor()) * period
        }
    } as f32;
    let seed_p = c.seed.map_or(0.0, |o| cx.params.f32(o as usize));
    let s = seed_f32(cx.seed, seed_p) as u32;
    for (k, pair) in d.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let h = crate::ir::math::pcg(s ^ (k as u32).wrapping_mul(0x9e37_79b9));
        pair[0] = z + 37.0 * k as f32;
        // Per-octave lattice offset (integer part keeps precision; < 4096 cells).
        pair[1] = (h >> 20) as f32 + 0.5 * crate::ir::math::unit(h);
    }
}

fn build_noise(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let p = req.params;
    let octaves = (p.scalar("octaves") as i32).clamp(1, MAX_OCTAVES) as u32;
    let cfg = NoiseCfg {
        octaves,
        speed: p.offset("speed").unwrap_or(0),
        seed: p.offset("seed"),
    };
    Ok(Kern::built_with(
        cfg,
        lower_noise,
        2 * octaves,
        prepare_noise,
    ))
}

// ---------------------------------------------------------------------------------------------
// gen.test_pattern

const PATTERNS: &[(&str, &str)] = &[
    ("walk", "Pixel walk"),
    ("strand_colors", "Strand colours"),
    ("prop_colors", "Prop colours"),
    ("rgbw_cycle", "RGBW cycle"),
    ("color_bars", "Colour bars"),
    ("ramp", "Ramp"),
    ("level", "Level"),
];

const TEST_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "pattern",
        "Pattern",
        PATTERNS,
        0,
        false,
        "Pattern (structural).",
    ),
    float(
        "speed",
        "Speed",
        0.0,
        10_000.0,
        10.0,
        Unit::None,
        "Walk speed in pixels per second; RGBW cycle steps per second / 10.",
    ),
    float("level", "Level", 0.0, 1.0, 1.0, Unit::None, "Output level."),
];

const FRAME_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Frame, false)];

static TEST_DESC: NodeDescriptor = NodeDescriptor {
    ty: TEST_PATTERN,
    category: Category::Generator,
    label: "Test pattern",
    doc: "Commissioning patterns: pixel walk, per-strand/prop colours, RGBW cycle, colour bars, \
          ramp and flat level.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(FRAME_OUT),
    params: Cow::Borrowed(TEST_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

#[derive(Copy, Clone, Debug)]
struct TestCfg {
    pattern: u32,
    speed: u32,
}

const GOLDEN: f32 = 0.618_034;

fn lower_test(b: &mut IrBuilder, p: &ParamRefs, c: &TestCfg) -> Result<(), Diagnostic> {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let half = b.konst(0.5);
    let level = pv(b, p, "level");
    let [r, g, bl, w] = match c.pattern {
        0 => {
            let i = b.attr(PixelAttr::PixelIndex);
            let pos = b.derived(0);
            let d = b.sub(i, pos);
            let d = b.un(Op::Abs, d);
            let on = b.bin(Op::Lt, d, half);
            [on, on, on, zero]
        }
        1 | 2 => {
            let id = b.attr(if c.pattern == 1 {
                PixelAttr::StrandId
            } else {
                PixelAttr::PropIndex
            });
            let gk = b.konst(GOLDEN);
            let h = b.mul(id, gk);
            let [r, g, bl] = b.hsv2rgb(h, one, one);
            [r, g, bl, zero]
        }
        3 => {
            let s = b.derived(1);
            let k = [0.5, 1.5, 2.5].map(|e| b.konst(e));
            let lt0 = b.bin(Op::Lt, s, k[0]);
            let lt1 = b.bin(Op::Lt, s, k[1]);
            let lt2 = b.bin(Op::Lt, s, k[2]);
            let r = lt0;
            let g = b.sub(lt1, lt0);
            let bl = b.sub(lt2, lt1);
            let w = b.sub(one, lt2);
            [r, g, bl, w]
        }
        4 => {
            let u = b.attr(PixelAttr::PixelU);
            let eight = b.konst(8.0);
            let seven = b.konst(7.0);
            let x = b.mul(u, eight);
            let x = b.un(Op::Floor, x);
            let idx = b.min(x, seven);
            let four = b.konst(4.0);
            let two = b.konst(2.0);
            let g = b.bin(Op::Lt, idx, four);
            let hidx = b.mul(idx, half);
            let hidx = b.un(Op::Floor, hidx);
            let rbit = b.bin(Op::Mod, hidx, two);
            let r = b.sub(one, rbit);
            let bbit = b.bin(Op::Mod, idx, two);
            let bl = b.sub(one, bbit);
            [r, g, bl, zero]
        }
        5 => {
            let u = b.attr(PixelAttr::StrandU);
            [u, u, u, zero]
        }
        _ => [one, one, one, zero],
    };
    let out = [r, g, bl, w].map(|v| b.mul(v, level));
    b.output([out[0], out[1], out[2], out[3], one]);
    Ok(())
}

fn prepare_test(c: &TestCfg, cx: &EvalCtx<'_>, d: &mut [f32], state: Option<&mut dyn NodeState>) {
    let speed = f64::from(cx.params.f32(c.speed as usize));
    let n = f64::from(cx.fx.stage.table.len.max(1));
    // Walk: integrate pixels/s over a period of N pixels.
    let walk = match state.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
        Some(ps) => ps.advance(speed / n, f64::from(cx.fx.time.dt)),
        None => {
            let t = cx.fx.time.clip_t * speed / n;
            t - t.floor()
        }
    };
    let pos = (walk * n).floor().min(n - 1.0);
    let step = (cx.fx.time.clip_t * speed / 10.0).floor();
    let cyc = if step.is_finite() {
        step.rem_euclid(4.0)
    } else {
        0.0
    };
    if let [dp, dc, ..] = d {
        *dp = pos as f32;
        *dc = cyc as f32;
    }
}

fn build_test(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let cfg = TestCfg {
        pattern: req.params.index("pattern"),
        speed: req.params.offset("speed").unwrap_or(0),
    };
    Ok(Kern::built_with(cfg, lower_test, 2, prepare_test))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &SOLID_DESC,
            build: |_| Ok(Kern::built((), lower_solid)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &GRADIENT_DESC,
            build: build_gradient,
            state: Some(phase_state(GRADIENT)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &RAINBOW_DESC,
            build: build_rainbow,
            state: Some(phase_state(RAINBOW)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CHASE_DESC,
            build: build_chase,
            state: Some(phase_state(CHASE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SPARKLE_DESC,
            build: build_sparkle,
            state: Some(StateDesc {
                fingerprint: fingerprint(SPARKLE, 1),
                cpu: None,
                per_pixel_elems: 1,
                reset_on_launch: true,
            }),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &NOISE_DESC,
            build: build_noise,
            state: Some(phase_state(NOISE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TEST_DESC,
            build: build_test,
            state: Some(phase_state(TEST_PATTERN)),
        }
    );
}
