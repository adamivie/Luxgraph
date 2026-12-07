//! M1 generators and spatial fields (02 §15.1, §15.2): `gen.plasma`, `gen.bars`,
//! `gen.strobe_gen`, `gen.color_wash`, `field.sphere`, `field.plane_wave`, `field.radial`,
//! `field.noise3d`, `field.box`, `field.cylinder`, `field.cone`, `field.sdf_op`,
//! `field.sweep`, `field.distance`, `field.coords`, `field.transform`.
//!
//! **Fields** output `Field(Scalar)` (value in the R plane, 1 inside / 0 outside for shapes)
//! in stage metres. Every spatial field has an optional `pos` input (`Field(Vec3)`): when
//! connected it replaces the stage position, so domain transforms (`field.transform`,
//! `fx.rotate`, `fx.kaleidoscope`, …) compose by feeding transformed coordinates into a field
//! (the coordinate form of 02's `WithCtx(Pos)`, which the fused IR expresses without
//! re-lowering upstream nodes).
//!
//! **Precision** (02 §6.11 division conformance): every quotient is uniform (a reciprocal of a
//! param computed once per frame); per-pixel work multiplies. Every edge that could be hard is
//! a smoothstep over a softness with a positive minimum.

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, PortType};

use crate::context::EvalCtx;
use crate::ir::{Channel, IrBuilder, Op, PixelAttr, Val, math::NOISE_Z_PERIOD};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, PhaseState};

use super::common::{
    COORD_MODES, Def, INTENSITY, Kern, PAL_1, PAL_2, PAL_3, PAL_4, PAL_STOPS, PHASE_OFFSET,
    PhaseParams, SYNC, WHITE, color, coord, desc, emit_opaque, enumeration, float, int, palette,
    palette_stops, pcolor, phase_kernel, phase_state, port, pv, seed, seed_f32, speed,
};

/// `gen.plasma` type ref.
pub const PLASMA: &str = "lux.gen.plasma@1";
/// `gen.bars` type ref.
pub const BARS: &str = "lux.gen.bars@1";
/// `gen.strobe_gen` type ref.
pub const STROBE_GEN: &str = "lux.gen.strobe_gen@1";
/// `gen.color_wash` type ref.
pub const COLOR_WASH: &str = "lux.gen.color_wash@1";
/// `field.sphere` type ref.
pub const SPHERE: &str = "lux.field.sphere@1";
/// `field.plane_wave` type ref.
pub const PLANE_WAVE: &str = "lux.field.plane_wave@1";
/// `field.radial` type ref.
pub const RADIAL: &str = "lux.field.radial@1";
/// `field.noise3d` type ref.
pub const NOISE3D: &str = "lux.field.noise3d@1";
/// `field.box` type ref.
pub const BOX: &str = "lux.field.box@1";
/// `field.cylinder` type ref.
pub const CYLINDER: &str = "lux.field.cylinder@1";
/// `field.cone` type ref.
pub const CONE: &str = "lux.field.cone@1";
/// `field.sdf_op` type ref.
pub const SDF_OP: &str = "lux.field.sdf_op@1";
/// `field.sweep` type ref.
pub const SWEEP: &str = "lux.field.sweep@1";
/// `field.distance` type ref.
pub const DISTANCE: &str = "lux.field.distance@1";
/// `field.coords` type ref.
pub const COORDS: &str = "lux.field.coords@1";
/// `field.transform` type ref.
pub const TRANSFORM: &str = "lux.field.transform@1";

const COLOR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Color), false)];
const SCALAR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Scalar), false)];
const VEC_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Vec3), false)];
const POS_IN: &[PortDescriptor] = &[port("pos", "Position", PortType::Field(Elem::Vec3), false)];

const TAU: f32 = std::f32::consts::TAU;

const fn generator(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Generator, label, doc, &[], COLOR_OUT, params)
}

const fn field(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    inputs: &'static [PortDescriptor],
    outputs: &'static [PortDescriptor],
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Field, label, doc, inputs, outputs, params)
}

const fn metres(
    key: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    doc: &'static str,
) -> ParamDescriptor {
    float(key, label, min, max, default, Unit::StageMeters, doc)
}

const CX: ParamDescriptor = metres("center_x", "Centre X", -1.0e4, 1.0e4, 0.0, "Centre x.");
const CY: ParamDescriptor = metres("center_y", "Centre Y", -1.0e4, 1.0e4, 0.0, "Centre y.");
const CZ: ParamDescriptor = metres("center_z", "Centre Z", -1.0e4, 1.0e4, 0.0, "Centre z.");
const SOFT: ParamDescriptor = metres(
    "softness",
    "Softness",
    0.001,
    100.0,
    0.1,
    "Width of the edge ramp (smoothstep; never a hard edge).",
);
const FIELD_INTENSITY: ParamDescriptor = float(
    "intensity",
    "Intensity",
    0.0,
    4.0,
    1.0,
    Unit::None,
    "Output scale.",
);

const AXES: &[(&str, &str)] = &[("x", "X"), ("y", "Y"), ("z", "Z")];

/// A phase-driven kernel's config.
#[derive(Copy, Clone, Debug)]
struct Ph<T> {
    ph: PhaseParams,
    c: T,
}

impl<T> AsRef<PhaseParams> for Ph<T> {
    fn as_ref(&self) -> &PhaseParams {
        &self.ph
    }
}

fn ph<T: Send + Copy + 'static>(
    req: &BuildRequest<'_>,
    c: T,
    lower: super::common::LowerFn<Ph<T>>,
) -> Result<BuiltNode, Diagnostic> {
    Ok(phase_kernel(
        Ph {
            ph: PhaseParams::of(req.params),
            c,
        },
        lower,
    ))
}

/// Position (metres) from input `port`, or the stage position when it is unconnected.
fn pos3(b: &mut IrBuilder, port: usize) -> [Val; 3] {
    if b.input_connected(port) {
        [Channel::R, Channel::G, Channel::B].map(|c| b.input(port, c))
    } else {
        [PixelAttr::PosX, PixelAttr::PosY, PixelAttr::PosZ].map(|a| b.attr(a))
    }
}

fn center(b: &mut IrBuilder, p: &ParamRefs) -> [Val; 3] {
    ["center_x", "center_y", "center_z"].map(|k| pv(b, p, k))
}

fn sub3(b: &mut IrBuilder, x: [Val; 3], y: [Val; 3]) -> [Val; 3] {
    [0, 1, 2].map(|k| b.sub(x[k], y[k]))
}

fn dot3(b: &mut IrBuilder, x: [Val; 3], y: [Val; 3]) -> Val {
    let m = b.mul(x[0], y[0]);
    let m = b.tri(Op::Fma, x[1], y[1], m);
    b.tri(Op::Fma, x[2], y[2], m)
}

fn len3(b: &mut IrBuilder, x: [Val; 3]) -> Val {
    let d = dot3(b, x, x);
    b.un(Op::Sqrt, d)
}

fn len2(b: &mut IrBuilder, x: Val, y: Val) -> Val {
    let d = b.mul(x, x);
    let d = b.tri(Op::Fma, y, y, d);
    b.un(Op::Sqrt, d)
}

/// `1 − smoothstep(0, soft, d)`: 1 inside (`d ≤ 0`), 0 beyond the ramp.
fn inside(b: &mut IrBuilder, d: Val, soft: Val) -> Val {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let s = b.smoothstep(zero, soft, d);
    b.sub(one, s)
}

/// Emits a scalar field value scaled by `intensity`.
fn emit_scalar(b: &mut IrBuilder, p: &ParamRefs, v: Val) {
    let i = pv(b, p, "intensity");
    let v = b.mul(v, i);
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    b.output([v, zero, zero, zero, one]);
}

fn emit_vec(b: &mut IrBuilder, v: [Val; 3]) {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    b.output([v[0], v[1], v[2], zero, one]);
}

/// `(axial, u, v)` components of `d` for an axis index (x, y, z).
fn axis_split(d: [Val; 3], axis: u32) -> (Val, Val, Val) {
    match axis {
        0 => (d[0], d[1], d[2]),
        1 => (d[1], d[2], d[0]),
        _ => (d[2], d[0], d[1]),
    }
}

// ---------------------------------------------------------------------------------------------
// gen.plasma

const PLASMA_PARAMS: &[ParamDescriptor] = &[
    float(
        "scale",
        "Scale",
        0.01,
        64.0,
        2.0,
        Unit::None,
        "Pattern cycles across the stage bounds.",
    ),
    int(
        "complexity",
        "Complexity",
        1,
        4,
        3,
        "Number of interfering sine terms (structural).",
    ),
    speed(0.1),
    SYNC,
    PHASE_OFFSET,
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    INTENSITY,
    WHITE,
];

static PLASMA_DESC: NodeDescriptor = generator(
    PLASMA,
    "Plasma",
    "Classic plasma: interfering sine waves over the normalised stage coordinates mapped \
     through a cyclic palette.",
    PLASMA_PARAMS,
);

fn lower_plasma(b: &mut IrBuilder, p: &ParamRefs, c: &Ph<(u32, u32)>) -> Result<(), Diagnostic> {
    let (terms, stops) = c.c;
    let x = b.attr(PixelAttr::PosNormX);
    let y = b.attr(PixelAttr::PosNormY);
    let z = b.attr(PixelAttr::PosNormZ);
    let s = pv(b, p, "scale");
    let tau = b.konst(TAU);
    let s = b.mul(s, tau);
    let phase = b.derived(0);
    let t = b.mul(phase, tau);
    let mut sum = b.konst(0.0);
    // Integer multiples of the phase keep the pattern seamless at the phase wrap.
    let specs: [([f32; 3], f32); 4] = [
        ([1.0, 0.0, 0.0], 1.0),
        ([0.0, 0.8, 0.3], -1.0),
        ([0.6, 0.6, 0.0], 2.0),
        ([0.35, -0.5, 0.7], -2.0),
    ];
    for (w, k) in specs.iter().take(terms.clamp(1, 4) as usize) {
        let mut a = b.konst(0.0);
        for (axis, wv) in [x, y, z].into_iter().zip(w) {
            if *wv != 0.0 {
                let wk = b.konst(*wv);
                a = b.tri(Op::Fma, axis, wk, a);
            }
        }
        let a = b.mul(a, s);
        let kk = b.konst(*k);
        let a = b.tri(Op::Fma, t, kk, a);
        let v = b.un(Op::Sin, a);
        sum = b.add(sum, v);
    }
    let half = b.konst(0.5 / terms.clamp(1, 4) as f32);
    let hv = b.konst(0.5);
    let v = b.tri(Op::Fma, sum, half, hv);
    let col = palette(b, p, stops, v, true);
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// gen.bars

const BAR_MOTION: &[(&str, &str)] = &[
    ("scroll", "Scroll"),
    ("bounce", "Bounce"),
    ("compress", "Compress (towards the centre)"),
];

const BARS_PARAMS: &[ParamDescriptor] = &[
    int(
        "count",
        "Count",
        1,
        64,
        4,
        "Bars across the coordinate range (structural).",
    ),
    enumeration(
        "direction",
        "Direction",
        COORD_MODES,
        0,
        false,
        "Coordinate the bars run across (structural).",
    ),
    float(
        "width",
        "Width",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Lit fraction of each bar period.",
    ),
    float(
        "softness",
        "Softness",
        0.0,
        1.0,
        0.1,
        Unit::None,
        "Edge ramp as a fraction of the period (at least one pixel).",
    ),
    enumeration(
        "motion",
        "Motion",
        BAR_MOTION,
        0,
        false,
        "Motion (structural).",
    ),
    speed(0.25),
    SYNC,
    PHASE_OFFSET,
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    INTENSITY,
    WHITE,
];

static BARS_DESC: NodeDescriptor = generator(
    BARS,
    "Bars",
    "Moving colour bars: `count` bars across a coordinate, each coloured from the palette, \
     scrolling, bouncing or compressing towards the centre.",
    BARS_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct BarsCfg {
    count: u32,
    dir: u32,
    motion: u32,
    stops: u32,
}

fn lower_bars(b: &mut IrBuilder, p: &ParamRefs, c: &Ph<BarsCfg>) -> Result<(), Diagnostic> {
    let c2 = c.c;
    let u = coord(b, c2.dir);
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let half = b.konst(0.5);
    let n = b.konst(c2.count as f32);
    let phase = b.derived(0);
    let x = match c2.motion {
        1 => {
            // Bounce: triangle offset of half a period.
            let two = b.konst(2.0);
            let neg1 = b.konst(-1.0);
            let tri = b.tri(Op::Fma, phase, two, neg1);
            let tri = b.un(Op::Abs, tri);
            let off = b.mul(tri, half);
            let f = b.mul(u, n);
            b.add(f, off)
        }
        2 => {
            let d = b.sub(u, half);
            let d = b.un(Op::Abs, d);
            let two = b.konst(2.0);
            let d = b.mul(d, two);
            let f = b.mul(d, n);
            b.add(f, phase)
        }
        _ => {
            let f = b.mul(u, n);
            b.sub(f, phase)
        }
    };
    let m = b.fract(x);
    let k = b.un(Op::Floor, x);
    let width = pv(b, p, "width");
    let soft = pv(b, p, "softness");
    // One pixel in bar units (uniform reciprocal of the pixel count).
    let count = b.attr(PixelAttr::PixelCount);
    let inv = b.div(one, count);
    let px = b.mul(n, inv);
    let inv_n = b.konst(1.0 / c2.count as f32);
    let k01 = b.tri(Op::Fma, k, inv_n, zero);
    let lit = super::common::aa_pulse(b, m, one, width, soft, soft, px);
    let col = palette(b, p, c2.stops, k01, true);
    let col = col.map(|v| b.mul(v, lit));
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// gen.strobe_gen

const STROBE_PARAMS: &[ParamDescriptor] = &[
    float(
        "rate",
        "Rate",
        0.0,
        60.0,
        4.0,
        Unit::Hz,
        "Flashes per second (exact; no limiter, 09 Part D).",
    ),
    SYNC,
    float(
        "beats",
        "Period (beats)",
        0.015_625,
        64.0,
        0.25,
        Unit::Beats,
        "Flash period in beats when sync is on (1/64 … 64).",
    ),
    float(
        "duty",
        "Duty",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Lit fraction of each period.",
    ),
    color("color", "Colour", LinColor::WHITE, "Flash colour."),
    PHASE_OFFSET,
    INTENSITY,
    WHITE,
];

static STROBE_DESC: NodeDescriptor = generator(
    STROBE_GEN,
    "Strobe",
    "Flashes a colour at an exact rate (Hz, or a period in beats with sync). The lit state is \
     decided once per frame for the whole stage.",
    STROBE_PARAMS,
);

/// Param offsets of a strobe (shared with `fx.strobe`).
#[derive(Copy, Clone, Debug)]
pub(crate) struct StrobeCfg {
    pub rate: usize,
    pub sync: usize,
    pub beats: usize,
    pub duty: usize,
    pub offset: usize,
}

impl StrobeCfg {
    pub(crate) fn of(p: &ParamRefs) -> Self {
        let o = |k: &str| p.offset(k).unwrap_or(0) as usize;
        Self {
            rate: o("rate"),
            sync: o("sync"),
            beats: o("beats"),
            duty: o("duty"),
            offset: o("phase_offset"),
        }
    }

    /// Lit state (0/1) of this frame: free-running `rate · dt` integration (exact rate, no
    /// cap), or `beat / beats` when synced.
    pub(crate) fn lit(&self, cx: &EvalCtx<'_>, state: Option<&mut dyn NodeState>) -> f32 {
        let p = cx.params;
        let phase = if p.f32(self.sync) > 0.5 {
            let beats = f64::from(p.f32(self.beats).max(1.0 / 64.0));
            let x = cx.fx.time.beat / beats;
            if x.is_finite() { x - x.floor() } else { 0.0 }
        } else {
            let rate = f64::from(p.f32(self.rate).clamp(0.0, 60.0));
            match state.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
                Some(ps) => ps.advance(rate, f64::from(cx.fx.time.dt)),
                None => {
                    let x = cx.fx.time.clip_t * rate;
                    if x.is_finite() { x - x.floor() } else { 0.0 }
                }
            }
        };
        let ph = phase + f64::from(p.f32(self.offset));
        let ph = ph - ph.floor();
        f32::from(u8::from(ph < f64::from(p.f32(self.duty))))
    }
}

fn lower_strobe(b: &mut IrBuilder, p: &ParamRefs, _: &StrobeCfg) -> Result<(), Diagnostic> {
    let lit = b.derived(0);
    let c = pcolor(b, p, "color");
    let c = c.map(|v| b.mul(v, lit));
    emit_opaque(b, p, c);
    Ok(())
}

fn build_strobe(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    Ok(Kern::built_with(
        StrobeCfg::of(req.params),
        lower_strobe,
        1,
        |c, cx, d, s| {
            if let Some(d) = d.first_mut() {
                *d = c.lit(cx, s);
            }
        },
    ))
}

// ---------------------------------------------------------------------------------------------
// gen.color_wash

const WASH_MODES: &[(&str, &str)] = &[("smooth", "Smooth"), ("step", "Step")];

const WASH_PARAMS: &[ParamDescriptor] = &[
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    float(
        "cycle",
        "Cycle time",
        0.05,
        3600.0,
        8.0,
        Unit::Seconds,
        "Seconds per trip through the palette.",
    ),
    enumeration(
        "mode",
        "Mode",
        WASH_MODES,
        0,
        false,
        "Blend between colours or jump (structural).",
    ),
    float(
        "shimmer",
        "Shimmer",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Per-pixel palette offset (a stable random spread).",
    ),
    SYNC,
    PHASE_OFFSET,
    INTENSITY,
    WHITE,
];

static WASH_DESC: NodeDescriptor = generator(
    COLOR_WASH,
    "Colour wash",
    "The whole stage cycles through the palette (smoothly or in steps), optionally with a \
     per-pixel shimmer.",
    WASH_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct WashCfg {
    cycle: usize,
    sync: usize,
    offset: usize,
    stops: u32,
    step: bool,
}

fn lower_wash(b: &mut IrBuilder, p: &ParamRefs, c: &WashCfg) -> Result<(), Diagnostic> {
    let mut t = b.derived(0);
    let n = c.stops.clamp(2, 4) as f32;
    if c.step {
        let nf = b.konst(n);
        let inv = b.konst(1.0 / n);
        let s = b.mul(t, nf);
        let s = b.un(Op::Floor, s);
        t = b.mul(s, inv);
    }
    let sh = pv(b, p, "shimmer");
    let r = b.attr(PixelAttr::PixelRand);
    let t = b.tri(Op::Fma, r, sh, t);
    let col = palette(b, p, c.stops, t, true);
    emit_opaque(b, p, col);
    Ok(())
}

fn prepare_wash(c: &WashCfg, cx: &EvalCtx<'_>, d: &mut [f32], s: Option<&mut dyn NodeState>) {
    let p = cx.params;
    let cycle = f64::from(p.f32(c.cycle).max(0.05));
    let base = if p.f32(c.sync) > 0.5 {
        // Cycle time in beats when synced.
        let x = cx.fx.time.beat / cycle;
        if x.is_finite() { x - x.floor() } else { 0.0 }
    } else {
        match s.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
            Some(ps) => ps.advance(1.0 / cycle, f64::from(cx.fx.time.dt)),
            None => {
                let x = cx.fx.time.clip_t / cycle;
                if x.is_finite() { x - x.floor() } else { 0.0 }
            }
        }
    };
    let ph = base + f64::from(p.f32(c.offset));
    if let Some(d) = d.first_mut() {
        *d = (ph - ph.floor()) as f32;
    }
}

// ---------------------------------------------------------------------------------------------
// field.sphere

const SPHERE_PARAMS: &[ParamDescriptor] = &[
    CX,
    CY,
    CZ,
    metres("radius", "Radius", 0.0, 1.0e4, 1.0, "Sphere radius."),
    SOFT,
    enumeration(
        "falloff",
        "Falloff",
        &[
            ("smooth", "Smooth edge"),
            ("linear", "Linear from the centre"),
            ("exp", "Exponential from the centre"),
        ],
        0,
        false,
        "Profile (structural): a soft-edged ball, or a falloff from the centre.",
    ),
    metres(
        "shell",
        "Shell thickness",
        0.0,
        1.0e4,
        0.0,
        "When > 0, only a ring of this thickness at the radius is lit.",
    ),
    FIELD_INTENSITY,
];

static SPHERE_DESC: NodeDescriptor = field(
    SPHERE,
    "Sphere",
    "Sphere SDF field: 1 inside, 0 outside, with a soft edge, a falloff from the centre or a \
     shell. Colourise with `fx.colorize` / `fx.gradient_map`.",
    POS_IN,
    SCALAR_OUT,
    SPHERE_PARAMS,
);

fn lower_sphere(b: &mut IrBuilder, p: &ParamRefs, falloff: &u32) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let c = center(b, p);
    let d = sub3(b, pos, c);
    let r = len3(b, d);
    let radius = pv(b, p, "radius");
    let soft = pv(b, p, "softness");
    let shell = pv(b, p, "shell");
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let sd = b.sub(r, radius);
    // Shell: distance to the surface minus half the thickness (when thickness > 0).
    let half = b.konst(0.5);
    let ad = b.un(Op::Abs, sd);
    let th = b.mul(shell, half);
    let shell_d = b.sub(ad, th);
    let has_shell = b.bin(Op::Lt, zero, shell);
    let sd = b.select(has_shell, shell_d, sd);
    let v = match *falloff {
        1 => {
            let inv = b.div(one, radius);
            let t = b.mul(r, inv);
            let v = b.sub(one, t);
            let v = b.max(v, zero);
            let e = inside(b, sd, soft);
            b.select(has_shell, e, v)
        }
        2 => {
            let inv = b.div(one, radius);
            let t = b.mul(r, inv);
            let k = b.konst(-3.0);
            let t = b.mul(t, k);
            let v = b.un(Op::Exp, t);
            let e = inside(b, sd, soft);
            b.select(has_shell, e, v)
        }
        _ => inside(b, sd, soft),
    };
    emit_scalar(b, p, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.plane_wave

const PROFILES: &[(&str, &str)] = &[
    ("sine", "Sine"),
    ("triangle", "Triangle"),
    ("square", "Square"),
    ("saw", "Saw"),
];

const PLANE_PARAMS: &[ParamDescriptor] = &[
    float(
        "dir_x",
        "Direction X",
        -1.0,
        1.0,
        1.0,
        Unit::None,
        "Travel direction x.",
    ),
    float(
        "dir_y",
        "Direction Y",
        -1.0,
        1.0,
        0.0,
        Unit::None,
        "Travel direction y.",
    ),
    float(
        "dir_z",
        "Direction Z",
        -1.0,
        1.0,
        0.0,
        Unit::None,
        "Travel direction z.",
    ),
    metres(
        "wavelength",
        "Wavelength",
        0.01,
        1.0e4,
        2.0,
        "Distance between crests.",
    ),
    enumeration(
        "profile",
        "Profile",
        PROFILES,
        0,
        false,
        "Wave shape (structural).",
    ),
    float(
        "gradient",
        "Edge softness",
        0.01,
        0.5,
        0.05,
        Unit::None,
        "Edge ramp of the square and saw profiles (fraction of a wavelength).",
    ),
    speed(0.5),
    SYNC,
    PHASE_OFFSET,
    FIELD_INTENSITY,
];

static PLANE_DESC: NodeDescriptor = field(
    PLANE_WAVE,
    "Plane wave",
    "A wave travelling along a direction through the stage (sine, triangle, square or saw), \
     values in [0, 1].",
    POS_IN,
    SCALAR_OUT,
    PLANE_PARAMS,
);

/// Wave profile of `x` (turns) in `[0, 1]`; square and saw ramp over `soft` turns.
fn profile(b: &mut IrBuilder, kind: u32, x: Val, soft: Val) -> Val {
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let half = b.konst(0.5);
    let f = b.fract(x);
    match kind {
        1 => {
            let d = b.sub(f, half);
            let d = b.un(Op::Abs, d);
            let two = b.konst(2.0);
            let d = b.mul(d, two);
            b.sub(one, d)
        }
        2 => {
            // Rising edge at 0 (wrapping), falling at ½; both ramps `soft` wide.
            let hs = b.mul(soft, half);
            let lo = b.sub(zero, hs);
            let up = b.smoothstep(lo, hs, f);
            let f1 = b.sub(f, one);
            let up2 = b.smoothstep(lo, hs, f1);
            let up = b.add(up, up2);
            let dlo = b.sub(half, hs);
            let dhi = b.add(half, hs);
            let down = b.smoothstep(dlo, dhi, f);
            let keep = b.sub(one, down);
            b.mul(up, keep)
        }
        3 => {
            let s1 = b.sub(one, soft);
            let drop = b.smoothstep(s1, one, f);
            let keep = b.sub(one, drop);
            b.mul(f, keep)
        }
        _ => {
            let tau = b.konst(TAU);
            let a = b.mul(x, tau);
            let c = b.un(Op::Cos, a);
            b.tri(Op::Fma, c, half, half)
        }
    }
}

fn lower_plane(b: &mut IrBuilder, p: &ParamRefs, c: &Ph<u32>) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let dir = ["dir_x", "dir_y", "dir_z"].map(|k| pv(b, p, k));
    let one = b.konst(1.0);
    let len = len3(b, dir);
    let wl = pv(b, p, "wavelength");
    let den = b.mul(len, wl);
    let inv = b.div(one, den);
    let d = dot3(b, pos, dir);
    let x = b.mul(d, inv);
    let phase = b.derived(0);
    let x = b.sub(x, phase);
    let soft = pv(b, p, "gradient");
    let v = profile(b, c.c, x, soft);
    emit_scalar(b, p, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.radial

const RADIAL_AXES: &[(&str, &str)] = &[
    ("x", "Around X (cylindrical)"),
    ("y", "Around Y (cylindrical)"),
    ("z", "Around Z (cylindrical)"),
    ("sphere", "Spherical"),
];

const RADIAL_PARAMS: &[ParamDescriptor] = &[
    CX,
    CY,
    CZ,
    enumeration(
        "axis",
        "Axis",
        RADIAL_AXES,
        2,
        false,
        "Ring geometry (structural).",
    ),
    float(
        "rings",
        "Rings",
        0.0,
        100.0,
        1.0,
        Unit::None,
        "Rings per metre of radius.",
    ),
    int(
        "twist",
        "Twist (arms)",
        -16,
        16,
        0,
        "Spiral arms: the rings advance one ring per arm around the axis (structural).",
    ),
    speed(0.5),
    SYNC,
    PHASE_OFFSET,
    FIELD_INTENSITY,
];

static RADIAL_DESC: NodeDescriptor = field(
    RADIAL,
    "Radial",
    "Rings (or spiral arms) radiating from a centre around an axis, or spherical shells; \
     values in [0, 1], travelling outwards with speed.",
    POS_IN,
    SCALAR_OUT,
    RADIAL_PARAMS,
);

fn lower_radial(b: &mut IrBuilder, p: &ParamRefs, c: &Ph<(u32, i32)>) -> Result<(), Diagnostic> {
    let (axis, twist) = c.c;
    let pos = pos3(b, 0);
    let ctr = center(b, p);
    let d = sub3(b, pos, ctr);
    let rings = pv(b, p, "rings");
    let (r, ang) = if axis == 3 {
        (len3(b, d), None)
    } else {
        let (_, u, v) = axis_split(d, axis);
        let r = len2(b, u, v);
        let a = b.bin(Op::Atan2, v, u);
        (r, Some(a))
    };
    let mut x = b.mul(r, rings);
    if let (Some(a), true) = (ang, twist != 0) {
        // Integer arms keep the pattern continuous across the atan2 branch cut.
        let k = b.konst(twist as f32 / TAU);
        x = b.tri(Op::Fma, a, k, x);
    }
    let phase = b.derived(0);
    let x = b.sub(x, phase);
    let zero = b.konst(0.0);
    let v = profile(b, 0, x, zero);
    emit_scalar(b, p, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.noise3d

const NOISE_TYPES: &[(&str, &str)] = &[
    ("gradient", "Gradient (smooth)"),
    ("ridged", "Ridged"),
    ("billow", "Billow"),
];

const NOISE_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "type",
        "Type",
        NOISE_TYPES,
        0,
        false,
        "Noise flavour (structural).",
    ),
    float(
        "scale",
        "Scale",
        0.001,
        100.0,
        1.0,
        Unit::None,
        "Noise features per metre.",
    ),
    int("octaves", "Octaves", 1, 6, 2, "fBm octaves (structural)."),
    speed(0.2),
    float(
        "warp",
        "Warp",
        0.0,
        4.0,
        0.0,
        Unit::None,
        "Domain warp: offsets the lookup by a second noise (metres × scale).",
    ),
    seed(),
    FIELD_INTENSITY,
];

static NOISE_DESC: NodeDescriptor = field(
    NOISE3D,
    "Noise 3D",
    "Fractal 3D gradient noise over stage space, animated through a seamlessly wrapping time \
     slice (02 §7.6); values in [0, 1].",
    POS_IN,
    SCALAR_OUT,
    NOISE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct NoiseCfg {
    kind: u32,
    octaves: u32,
    speed: usize,
    seed: usize,
}

fn lower_noise(b: &mut IrBuilder, p: &ParamRefs, c: &NoiseCfg) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let scale = pv(b, p, "scale");
    let z = b.derived(0);
    let o = b.derived(1);
    let [x, y, w] = pos.map(|v| b.tri(Op::Fma, v, scale, o));
    // The third spatial axis folds into the noise y; time is the noise z (wrapping).
    let k = b.konst(0.618_034);
    let y = b.tri(Op::Fma, w, k, y);
    let warp = pv(b, p, "warp");
    let wn = b.tri(Op::Noise3, y, x, z);
    let half = b.konst(0.5);
    let wn = b.sub(wn, half);
    let x = b.tri(Op::Fma, wn, warp, x);
    let y = b.tri(Op::Fma, wn, warp, y);
    let mut sum = b.konst(0.0);
    let mut norm = 0.0f32;
    let one = b.konst(1.0);
    let two = b.konst(2.0);
    let neg1 = b.konst(-1.0);
    for i in 0..c.octaves.clamp(1, 6) {
        let f = b.konst((1u32 << i) as f32);
        let a = 0.5f32.powi(i as i32);
        let xs = b.mul(x, f);
        let ys = b.mul(y, f);
        let zo = b.konst(37.0 * i as f32);
        let zs = b.add(z, zo);
        let n = b.tri(Op::Noise3, xs, ys, zs);
        let n = match c.kind {
            1 => {
                let s = b.tri(Op::Fma, n, two, neg1);
                let s = b.un(Op::Abs, s);
                b.sub(one, s)
            }
            2 => {
                let s = b.tri(Op::Fma, n, two, neg1);
                b.un(Op::Abs, s)
            }
            _ => n,
        };
        let ak = b.konst(a);
        sum = b.tri(Op::Fma, n, ak, sum);
        norm += a;
    }
    let inv = b.konst(1.0 / norm);
    let v = b.mul(sum, inv);
    let v = b.saturate(v);
    emit_scalar(b, p, v);
    Ok(())
}

fn prepare_noise(c: &NoiseCfg, cx: &EvalCtx<'_>, d: &mut [f32], s: Option<&mut dyn NodeState>) {
    let speed = f64::from(cx.params.f32(c.speed));
    let period = f64::from(NOISE_Z_PERIOD);
    let z = match s.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
        Some(ps) => ps.advance(speed / period, f64::from(cx.fx.time.dt)) * period,
        None => {
            let t = cx.fx.time.clip_t * speed / period;
            (t - t.floor()) * period
        }
    };
    let sd = seed_f32(cx.seed, cx.params.f32(c.seed)) as u32;
    if let [dz, doff, ..] = d {
        *dz = z as f32;
        *doff = ((sd >> 12) & 0x3ff) as f32 + 0.25;
    }
}

// ---------------------------------------------------------------------------------------------
// field.box / field.cylinder / field.cone

const BOX_PARAMS: &[ParamDescriptor] = &[
    CX,
    CY,
    CZ,
    metres("size_x", "Size X", 0.0, 1.0e4, 2.0, "Box size along x."),
    metres("size_y", "Size Y", 0.0, 1.0e4, 2.0, "Box size along y."),
    metres("size_z", "Size Z", 0.0, 1.0e4, 2.0, "Box size along z."),
    SOFT,
    FIELD_INTENSITY,
];

static BOX_DESC: NodeDescriptor = field(
    BOX,
    "Box",
    "Axis-aligned box SDF field (1 inside, soft edge, 0 outside). Rotate it by feeding \
     transformed coordinates (`field.transform`) into `pos`.",
    POS_IN,
    SCALAR_OUT,
    BOX_PARAMS,
);

fn lower_box(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let c = center(b, p);
    let d = sub3(b, pos, c);
    let half = b.konst(0.5);
    let zero = b.konst(0.0);
    let size = ["size_x", "size_y", "size_z"].map(|k| pv(b, p, k));
    let q: [Val; 3] = [0, 1, 2].map(|k| {
        let a = b.un(Op::Abs, d[k]);
        let h = b.mul(size[k], half);
        b.sub(a, h)
    });
    let qo = q.map(|v| b.max(v, zero));
    let outside = len3(b, qo);
    let m = b.max(q[0], q[1]);
    let m = b.max(m, q[2]);
    let inner = b.min(m, zero);
    let sd = b.add(outside, inner);
    let soft = pv(b, p, "softness");
    let v = inside(b, sd, soft);
    emit_scalar(b, p, v);
    Ok(())
}

const CYL_PARAMS: &[ParamDescriptor] = &[
    CX,
    CY,
    CZ,
    enumeration(
        "axis",
        "Axis",
        AXES,
        1,
        false,
        "Cylinder axis (structural).",
    ),
    metres("radius", "Radius", 0.0, 1.0e4, 1.0, "Radius."),
    metres(
        "height",
        "Height",
        0.0,
        1.0e4,
        2.0,
        "Length along the axis.",
    ),
    SOFT,
    FIELD_INTENSITY,
];

static CYL_DESC: NodeDescriptor = field(
    CYLINDER,
    "Cylinder",
    "Capped cylinder SDF field around an axis through the centre.",
    POS_IN,
    SCALAR_OUT,
    CYL_PARAMS,
);

fn lower_cyl(b: &mut IrBuilder, p: &ParamRefs, axis: &u32) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let c = center(b, p);
    let d = sub3(b, pos, c);
    let (ax, u, v) = axis_split(d, *axis);
    let r = len2(b, u, v);
    let radius = pv(b, p, "radius");
    let h = pv(b, p, "height");
    let half = b.konst(0.5);
    let zero = b.konst(0.0);
    let dr = b.sub(r, radius);
    let aa = b.un(Op::Abs, ax);
    let hh = b.mul(h, half);
    let dh = b.sub(aa, hh);
    let o1 = b.max(dr, zero);
    let o2 = b.max(dh, zero);
    let outside = len2(b, o1, o2);
    let m = b.max(dr, dh);
    let inner = b.min(m, zero);
    let sd = b.add(outside, inner);
    let soft = pv(b, p, "softness");
    let v = inside(b, sd, soft);
    emit_scalar(b, p, v);
    Ok(())
}

const CONE_PARAMS: &[ParamDescriptor] = &[
    metres("center_x", "Apex X", -1.0e4, 1.0e4, 0.0, "Apex x."),
    metres("center_y", "Apex Y", -1.0e4, 1.0e4, 2.0, "Apex y."),
    metres("center_z", "Apex Z", -1.0e4, 1.0e4, 0.0, "Apex z."),
    enumeration(
        "axis",
        "Axis",
        &[
            ("-x", "Opens towards −X"),
            ("-y", "Opens towards −Y"),
            ("-z", "Opens towards −Z"),
            ("x", "Opens towards +X"),
            ("y", "Opens towards +Y"),
            ("z", "Opens towards +Z"),
        ],
        1,
        false,
        "Direction the cone opens from its apex (structural).",
    ),
    metres(
        "radius",
        "Base radius",
        0.0,
        1.0e4,
        1.0,
        "Radius at the base.",
    ),
    metres(
        "height",
        "Height",
        0.001,
        1.0e4,
        2.0,
        "Apex-to-base length.",
    ),
    SOFT,
    FIELD_INTENSITY,
];

static CONE_DESC: NodeDescriptor = field(
    CONE,
    "Cone",
    "Cone field from an apex along an axis (a beam / spotlight volume).",
    POS_IN,
    SCALAR_OUT,
    CONE_PARAMS,
);

fn lower_cone(b: &mut IrBuilder, p: &ParamRefs, axis: &u32) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let c = center(b, p);
    let d = sub3(b, pos, c);
    let (ax, u, v) = axis_split(d, axis % 3);
    let ax = if *axis < 3 { b.un(Op::Neg, ax) } else { ax };
    let r = len2(b, u, v);
    let radius = pv(b, p, "radius");
    let h = pv(b, p, "height");
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let inv_h = b.div(one, h);
    let t = b.mul(ax, inv_h);
    let rt = b.mul(radius, t);
    let dr = b.sub(r, rt);
    let below = b.sub(zero, ax);
    let beyond = b.sub(ax, h);
    let cap = b.max(below, beyond);
    let sd = b.max(dr, cap);
    let soft = pv(b, p, "softness");
    let v = inside(b, sd, soft);
    emit_scalar(b, p, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.sdf_op

const SDF_OPS: &[(&str, &str)] = &[
    ("union", "Union (max)"),
    ("intersect", "Intersect (min)"),
    ("subtract", "Subtract (a and not b)"),
    ("smooth_union", "Smooth union"),
];

const SDF_IN: &[PortDescriptor] = &[
    port("a", "A", PortType::Field(Elem::Scalar), true),
    port("b", "B", PortType::Field(Elem::Scalar), false),
];

const SDF_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "op",
        "Operation",
        SDF_OPS,
        0,
        false,
        "Set operation (structural).",
    ),
    float(
        "k",
        "Smoothness",
        0.001,
        1.0,
        0.1,
        Unit::None,
        "Blend width of the smooth union.",
    ),
];

static SDF_DESC: NodeDescriptor = field(
    SDF_OP,
    "Shape op",
    "Combines two shape fields (1 inside, 0 outside): union, intersection, subtraction or a \
     smooth union (polynomial smooth-max with width k).",
    SDF_IN,
    SCALAR_OUT,
    SDF_PARAMS,
);

fn lower_sdf(b: &mut IrBuilder, p: &ParamRefs, op: &u32) -> Result<(), Diagnostic> {
    let a = b.input(0, Channel::R);
    let c = b.input(1, Channel::R);
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let v = match *op {
        1 => b.min(a, c),
        2 => {
            let nb = b.sub(one, c);
            b.min(a, nb)
        }
        3 => {
            // smax(a, b) = max(a, b) + h²·k/4 with h = max(k − |a − b|, 0) / k.
            let k = pv(b, p, "k");
            let d = b.sub(a, c);
            let d = b.un(Op::Abs, d);
            let h = b.sub(k, d);
            let h = b.max(h, zero);
            let inv = b.div(one, k);
            let h = b.mul(h, inv);
            let q = b.konst(0.25);
            let hk = b.mul(h, h);
            let hk = b.mul(hk, k);
            let m = b.max(a, c);
            b.tri(Op::Fma, hk, q, m)
        }
        _ => b.max(a, c),
    };
    let z = b.konst(0.0);
    let o = b.konst(1.0);
    b.output([v, z, z, z, o]);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.sweep

const SWEEP_PARAMS: &[ParamDescriptor] = &[
    CX,
    CY,
    CZ,
    enumeration(
        "axis",
        "Axis",
        AXES,
        1,
        false,
        "Rotation axis (structural).",
    ),
    float(
        "width",
        "Width",
        0.0,
        1.0,
        0.1,
        Unit::None,
        "Beam width in turns.",
    ),
    float(
        "softness",
        "Softness",
        0.001,
        1.0,
        0.05,
        Unit::None,
        "Edge ramp in turns.",
    ),
    speed(0.5),
    SYNC,
    PHASE_OFFSET,
    FIELD_INTENSITY,
];

static SWEEP_DESC: NodeDescriptor = field(
    SWEEP,
    "Sweep",
    "A rotating half-plane beam around an axis (radar / lighthouse); speed in turns per second.",
    POS_IN,
    SCALAR_OUT,
    SWEEP_PARAMS,
);

fn lower_sweep(b: &mut IrBuilder, p: &ParamRefs, c: &Ph<u32>) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let ctr = center(b, p);
    let d = sub3(b, pos, ctr);
    let (_, u, v) = axis_split(d, c.c);
    let a = b.bin(Op::Atan2, v, u);
    let k = b.konst(1.0 / TAU);
    let a = b.mul(a, k);
    let phase = b.derived(0);
    let x = b.sub(a, phase);
    let f = b.fract(x);
    let one = b.konst(1.0);
    let g = b.sub(one, f);
    let dist = b.min(f, g);
    let half = b.konst(0.5);
    let w = pv(b, p, "width");
    let hw = b.mul(w, half);
    let soft = pv(b, p, "softness");
    let e1 = b.add(hw, soft);
    let s = b.smoothstep(hw, e1, dist);
    let v = b.sub(one, s);
    emit_scalar(b, p, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.distance

const TARGETS: &[(&str, &str)] = &[
    ("point", "Point"),
    ("line", "Line through the point"),
    ("selection", "Selection centroid"),
];

const DIST_IN: &[PortDescriptor] = &[
    port("pos", "Position", PortType::Field(Elem::Vec3), false),
    port("selection", "Selection", PortType::Selection, false),
];

const DIST_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "target",
        "Target",
        TARGETS,
        0,
        false,
        "Distance target (structural).",
    ),
    CX,
    CY,
    CZ,
    enumeration(
        "axis",
        "Line axis",
        AXES,
        1,
        false,
        "Line direction (structural).",
    ),
    float(
        "scale",
        "Scale",
        0.0,
        100.0,
        1.0,
        Unit::None,
        "Multiplier on the distance in metres.",
    ),
];

static DIST_DESC: NodeDescriptor = field(
    DISTANCE,
    "Distance",
    "Distance (metres × scale) from each pixel to a point, a line through the point along an \
     axis, or the centroid of a selection.",
    DIST_IN,
    SCALAR_OUT,
    DIST_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct DistCfg {
    target: u32,
    axis: u32,
    centroid: [f32; 3],
}

fn lower_dist(b: &mut IrBuilder, p: &ParamRefs, c: &DistCfg) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let ctr = if c.target == 2 {
        c.centroid.map(|v| b.konst(v))
    } else {
        center(b, p)
    };
    let d = sub3(b, pos, ctr);
    let dist = if c.target == 1 {
        let (_, u, v) = axis_split(d, c.axis);
        len2(b, u, v)
    } else {
        len3(b, d)
    };
    let s = pv(b, p, "scale");
    let v = b.mul(dist, s);
    let z = b.konst(0.0);
    let o = b.konst(1.0);
    b.output([v, z, z, z, o]);
    Ok(())
}

fn build_dist(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let mut centroid = [0.0f32; 3];
    if let Some(set) = req.selections.get(1).copied().flatten() {
        let t = req.stage.table();
        let mut sum = [0.0f64; 3];
        let mut n = 0u64;
        for r in set.iter_ranges() {
            for i in r.start..r.start + r.len {
                if let Some(p) = t.pos.get(i as usize) {
                    for k in 0..3 {
                        sum[k] += f64::from(p[k]);
                    }
                    n += 1;
                }
            }
        }
        if n > 0 {
            centroid = sum.map(|s| (s / n as f64) as f32);
        }
    }
    Ok(Kern::built(
        DistCfg {
            target: req.params.index("target"),
            axis: req.params.index("axis"),
            centroid,
        },
        lower_dist,
    ))
}

// ---------------------------------------------------------------------------------------------
// field.coords

const COORD_OUTPUTS: &[(&str, &str)] = &[
    ("pos", "Position (metres)"),
    ("pos_norm", "Normalised position [0, 1]³"),
    ("uv", "Canvas UV (planar XY of the normalised position)"),
    ("topology", "Topology (strand u, prop u, pixel u)"),
];

static COORDS_DESC: NodeDescriptor = field(
    COORDS,
    "Coordinates",
    "Per-pixel coordinates as a Vec3 field: stage position, normalised position, the default \
     planar canvas UV, or topology coordinates. The building block of coordinate math.",
    &[],
    VEC_OUT,
    &[enumeration(
        "output",
        "Output",
        COORD_OUTPUTS,
        0,
        false,
        "Which coordinates (structural).",
    )],
);

fn lower_coords(b: &mut IrBuilder, _: &ParamRefs, which: &u32) -> Result<(), Diagnostic> {
    let v = match *which {
        1 => [
            PixelAttr::PosNormX,
            PixelAttr::PosNormY,
            PixelAttr::PosNormZ,
        ]
        .map(|a| b.attr(a)),
        2 => {
            let z = b.konst(0.0);
            [b.attr(PixelAttr::PosNormX), b.attr(PixelAttr::PosNormY), z]
        }
        3 => [PixelAttr::StrandU, PixelAttr::PropU, PixelAttr::PixelU].map(|a| b.attr(a)),
        _ => [PixelAttr::PosX, PixelAttr::PosY, PixelAttr::PosZ].map(|a| b.attr(a)),
    };
    emit_vec(b, v);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// field.transform

const XFORM_PARAMS: &[ParamDescriptor] = &[
    metres(
        "translate_x",
        "Translate X",
        -1.0e4,
        1.0e4,
        0.0,
        "Translation x.",
    ),
    metres(
        "translate_y",
        "Translate Y",
        -1.0e4,
        1.0e4,
        0.0,
        "Translation y.",
    ),
    metres(
        "translate_z",
        "Translate Z",
        -1.0e4,
        1.0e4,
        0.0,
        "Translation z.",
    ),
    float(
        "rotate_x",
        "Rotate X",
        -360.0,
        360.0,
        0.0,
        Unit::Degrees,
        "Rotation about x.",
    ),
    float(
        "rotate_y",
        "Rotate Y",
        -360.0,
        360.0,
        0.0,
        Unit::Degrees,
        "Rotation about y.",
    ),
    float(
        "rotate_z",
        "Rotate Z",
        -360.0,
        360.0,
        0.0,
        Unit::Degrees,
        "Rotation about z.",
    ),
    float(
        "scale",
        "Scale",
        0.001,
        1000.0,
        1.0,
        Unit::None,
        "Uniform scale.",
    ),
    metres(
        "pivot_x",
        "Pivot X",
        -1.0e4,
        1.0e4,
        0.0,
        "Rotation / scale pivot x.",
    ),
    metres(
        "pivot_y",
        "Pivot Y",
        -1.0e4,
        1.0e4,
        0.0,
        "Rotation / scale pivot y.",
    ),
    metres(
        "pivot_z",
        "Pivot Z",
        -1.0e4,
        1.0e4,
        0.0,
        "Rotation / scale pivot z.",
    ),
];

static XFORM_DESC: NodeDescriptor = field(
    TRANSFORM,
    "Transform",
    "Transforms a field's domain: outputs the coordinates at which a downstream field is \
     evaluated so that the field appears translated, rotated (XYZ Euler, degrees) and scaled \
     about the pivot. Feed the result into a field's `pos` input.",
    POS_IN,
    VEC_OUT,
    XFORM_PARAMS,
);

/// Rotation of `v` about axis `k` by `-angle` degrees (inverse transform of the domain).
fn rot(b: &mut IrBuilder, v: [Val; 3], k: usize, deg: Val) -> [Val; 3] {
    let kr = b.konst(-std::f32::consts::PI / 180.0);
    let a = b.mul(deg, kr);
    let s = b.un(Op::Sin, a);
    let c = b.un(Op::Cos, a);
    let (i, j) = ((k + 1) % 3, (k + 2) % 3);
    let mut out = v;
    let ci = b.mul(v[i], c);
    let sj = b.mul(v[j], s);
    out[i] = b.sub(ci, sj);
    let si = b.mul(v[i], s);
    out[j] = b.tri(Op::Fma, v[j], c, si);
    out
}

fn lower_xform(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let pos = pos3(b, 0);
    let t = ["translate_x", "translate_y", "translate_z"].map(|k| pv(b, p, k));
    let pv3 = ["pivot_x", "pivot_y", "pivot_z"].map(|k| pv(b, p, k));
    let one = b.konst(1.0);
    let s = pv(b, p, "scale");
    let inv = b.div(one, s);
    // Inverse transform: q = R⁻¹((pos − t − pivot) / s) + pivot.
    let mut q = sub3(b, pos, t);
    q = sub3(b, q, pv3);
    q = q.map(|v| b.mul(v, inv));
    for (k, key) in ["rotate_z", "rotate_y", "rotate_x"].iter().enumerate() {
        let deg = pv(b, p, key);
        q = rot(b, q, 2 - k, deg);
    }
    let q = [0, 1, 2].map(|k| b.add(q[k], pv3[k]));
    emit_vec(b, q);
    Ok(())
}

// ---------------------------------------------------------------------------------------------

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &PLASMA_DESC,
            build: |q| {
                let c = (q.params.index("complexity"), palette_stops(q.params));
                ph(q, c, lower_plasma)
            },
            state: Some(phase_state(PLASMA)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &BARS_DESC,
            build: |q| {
                let p = q.params;
                let c = BarsCfg {
                    count: p.index("count").max(1),
                    dir: p.index("direction"),
                    motion: p.index("motion"),
                    stops: palette_stops(p),
                };
                ph(q, c, lower_bars)
            },
            state: Some(phase_state(BARS)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &STROBE_DESC,
            build: build_strobe,
            state: Some(phase_state(STROBE_GEN)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &WASH_DESC,
            build: |q| {
                let p = q.params;
                let o = |k: &str| p.offset(k).unwrap_or(0) as usize;
                let c = WashCfg {
                    cycle: o("cycle"),
                    sync: o("sync"),
                    offset: o("phase_offset"),
                    stops: palette_stops(p),
                    step: p.index("mode") == 1,
                };
                Ok(Kern::built_with(c, lower_wash, 1, prepare_wash))
            },
            state: Some(phase_state(COLOR_WASH)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SPHERE_DESC,
            build: |q| Ok(Kern::built(q.params.index("falloff"), lower_sphere)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PLANE_DESC,
            build: |q| ph(q, q.params.index("profile"), lower_plane),
            state: Some(phase_state(PLANE_WAVE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &RADIAL_DESC,
            build: |q| {
                let twist = q.params.scalar("twist") as i32;
                ph(q, (q.params.index("axis"), twist), lower_radial)
            },
            state: Some(phase_state(RADIAL)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &NOISE_DESC,
            build: |q| {
                let p = q.params;
                let c = NoiseCfg {
                    kind: p.index("type"),
                    octaves: p.index("octaves").clamp(1, 6),
                    speed: p.offset("speed").unwrap_or(0) as usize,
                    seed: p.offset("seed").unwrap_or(0) as usize,
                };
                Ok(Kern::built_with(c, lower_noise, 2, prepare_noise))
            },
            state: Some(phase_state(NOISE3D)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &BOX_DESC,
            build: |_| Ok(Kern::built((), lower_box)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CYL_DESC,
            build: |q| Ok(Kern::built(q.params.index("axis"), lower_cyl)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CONE_DESC,
            build: |q| Ok(Kern::built(q.params.index("axis"), lower_cone)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SDF_DESC,
            build: |q| Ok(Kern::built(q.params.index("op"), lower_sdf)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SWEEP_DESC,
            build: |q| ph(q, q.params.index("axis"), lower_sweep),
            state: Some(phase_state(SWEEP)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &DIST_DESC,
            build: build_dist,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &COORDS_DESC,
            build: |q| Ok(Kern::built(q.params.index("output"), lower_coords)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &XFORM_DESC,
            build: |_| Ok(Kern::built((), lower_xform)),
            state: None,
        }
    );
}
