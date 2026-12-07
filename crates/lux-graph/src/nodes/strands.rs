//! M1 topology and frame effects (02 §15.3, §15.4): `topo.strand_gradient`, `topo.per_prop`,
//! `topo.prop_index_fx`, `topo.single_strand`, `topo.comet`, `topo.twinkle`,
//! `topo.bars_buffer`, `fx.strobe`, `fx.trails`, `fx.mirror`, `fx.pixelate`, `fx.blur`,
//! `fx.shift_strand`, `fx.vignette`, and the coordinate transforms `fx.rotate`, `fx.zoom`,
//! `fx.translate`, `fx.kaleidoscope`.
//!
//! **Lines.** Strand and prop effects address pixels along a *line* (a strand, or a prop in
//! row order) through build-time per-pixel tables: the line's first pixel, its stride (±1) and
//! length, and the pixel's position on it. Neighbour reads (`FrameLoadAt`) then use exact
//! integer arithmetic, so the CPU and GPU agree bit for bit on which pixel is read. Strands
//! stored as index lists (stride 0) are not contiguous: their pixels read themselves (the
//! effect leaves them unchanged; counted in [`Lines::listed`]).
//!
//! **Coordinate transforms** (`fx.rotate`, `fx.zoom`, `fx.translate`, `fx.kaleidoscope`)
//! output the transformed `Field(Vec3)` coordinates that a downstream field evaluates at (see
//! [`super::fields`]).

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, PortType, TypeClass};
use lux_stage::PixelTable;

use crate::context::EvalCtx;
use crate::ir::{Channel, IrBuilder, Op, PixelAttr, Val};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, StateDesc};

use super::common::{
    Def, INTENSITY, Kern, PAL_1, PAL_2, PAL_3, PAL_4, PAL_STOPS, PHASE_OFFSET, PhaseParams, SYNC,
    WHITE, boolean, color, desc, emit_opaque, enumeration, fingerprint, float, int, palette,
    palette_stops, pcolor, phase_kernel, phase_state, port, pv, seed, seed_f32, speed, var_port,
};
use super::fields::StrobeCfg;

/// `topo.strand_gradient` type ref.
pub const STRAND_GRADIENT: &str = "lux.topo.strand_gradient@1";
/// `topo.per_prop` type ref.
pub const PER_PROP: &str = "lux.topo.per_prop@1";
/// `topo.prop_index_fx` type ref.
pub const PROP_INDEX_FX: &str = "lux.topo.prop_index_fx@1";
/// `topo.single_strand` type ref.
pub const SINGLE_STRAND: &str = "lux.topo.single_strand@1";
/// `topo.comet` type ref.
pub const COMET: &str = "lux.topo.comet@1";
/// `topo.twinkle` type ref.
pub const TWINKLE: &str = "lux.topo.twinkle@1";
/// `topo.bars_buffer` type ref.
pub const BARS_BUFFER: &str = "lux.topo.bars_buffer@1";
/// `fx.strobe` type ref.
pub const STROBE: &str = "lux.fx.strobe@1";
/// `fx.trails` type ref.
pub const TRAILS: &str = "lux.fx.trails@1";
/// `fx.mirror` type ref.
pub const MIRROR: &str = "lux.fx.mirror@1";
/// `fx.pixelate` type ref.
pub const PIXELATE: &str = "lux.fx.pixelate@1";
/// `fx.blur` type ref.
pub const BLUR: &str = "lux.fx.blur@1";
/// `fx.shift_strand` type ref.
pub const SHIFT_STRAND: &str = "lux.fx.shift_strand@1";
/// `fx.vignette` type ref.
pub const VIGNETTE: &str = "lux.fx.vignette@1";
/// `fx.rotate` type ref.
pub const ROTATE: &str = "lux.fx.rotate@1";
/// `fx.zoom` type ref.
pub const ZOOM: &str = "lux.fx.zoom@1";
/// `fx.translate` type ref.
pub const TRANSLATE: &str = "lux.fx.translate@1";
/// `fx.kaleidoscope` type ref.
pub const KALEIDOSCOPE: &str = "lux.fx.kaleidoscope@1";

const SIGNAL_OUT: &[PortDescriptor] = &[port(
    "out",
    "Out",
    PortType::PixelSignal(Elem::Color),
    false,
)];
const FRAME_IN: &[PortDescriptor] = &[port("in", "In", PortType::Frame, true)];
const FRAME_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Frame, false)];
const PW_IN: &[PortDescriptor] = &[var_port("in", "In", TypeClass::Pointwise, true)];
const PW_OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Pointwise, false)];
const POS_IN: &[PortDescriptor] = &[port("pos", "Position", PortType::Field(Elem::Vec3), false)];
const VEC_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Vec3), false)];

const TAU: f32 = std::f32::consts::TAU;

const SCOPES: &[(&str, &str)] = &[("strand", "Strand"), ("prop", "Prop")];
const SCOPE: ParamDescriptor = enumeration(
    "scope",
    "Scope",
    SCOPES,
    0,
    false,
    "Line the effect runs along (structural).",
);

const fn topo(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Topology, label, doc, &[], SIGNAL_OUT, params)
}

const fn filter(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    inputs: &'static [PortDescriptor],
    outputs: &'static [PortDescriptor],
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Filter, label, doc, inputs, outputs, params)
}

// ---------------------------------------------------------------------------------------------
// Lines

/// Build-time per-pixel line tables (exact integers as `f32`, `< 2^24`). A pixel `i` sits at
/// position `k` of a line starting at `i − k·stride` (derived in the kernel from the pixel
/// index, which saves a storage buffer).
#[derive(Clone, Debug)]
pub(crate) struct Lines {
    stride: Box<[f32]>,
    len: Box<[f32]>,
    k: Box<[f32]>,
    /// Pixels on non-contiguous (index-list) strands.
    pub listed: u32,
}

impl Lines {
    /// Tables for `scope` (0 = strand, 1 = prop).
    pub(crate) fn of(t: &PixelTable, scope: u32) -> Self {
        let n = t.len as usize;
        let mut l = Self {
            stride: vec![0.0; n].into_boxed_slice(),
            len: vec![1.0; n].into_boxed_slice(),
            k: vec![0.0; n].into_boxed_slice(),
            listed: 0,
        };
        if scope == 1 {
            for e in &t.emitters {
                for j in 0..e.len {
                    let i = (e.first + j) as usize;
                    if i < n {
                        l.stride[i] = 1.0;
                        l.len[i] = e.len as f32;
                        l.k[i] = j as f32;
                    }
                }
            }
            return l;
        }
        for s in &t.strands {
            if s.stride == 0 {
                for j in 0..s.len {
                    if let Some(&i) = t.strand_list.get((s.list_offset + j) as usize)
                        && (i as usize) < n
                    {
                        l.listed += 1;
                    }
                }
                continue;
            }
            for j in 0..s.len {
                let i = i64::from(s.first) + i64::from(j) * i64::from(s.stride);
                if let Ok(i) = usize::try_from(i)
                    && i < n
                {
                    l.stride[i] = s.stride as f32;
                    l.len[i] = s.len as f32;
                    l.k[i] = j as f32;
                }
            }
        }
        l
    }
}

/// IR values of the line tables.
#[derive(Copy, Clone)]
struct LineVals {
    first: Val,
    stride: Val,
    len: Val,
    k: Val,
}

fn line_vals(b: &mut IrBuilder, l: &Lines) -> LineVals {
    let stride = b.mask(l.stride.clone());
    let len = b.mask(l.len.clone());
    let k = b.mask(l.k.clone());
    let idx = b.attr(PixelAttr::PixelIndex);
    let neg_k = b.un(Op::Neg, k);
    // Exact: every operand and the result are integers below 2^24.
    let first = b.tri(Op::Fma, neg_k, stride, idx);
    LineVals {
        first,
        stride,
        len,
        k,
    }
}

/// Global pixel index of line position `k` (an exact integer, clamped into the line).
fn line_index(b: &mut IrBuilder, l: LineVals, k: Val) -> Val {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let last = b.sub(l.len, one);
    let k = b.tri(Op::Clamp, k, zero, last);
    b.tri(Op::Fma, k, l.stride, l.first)
}

/// 1 when line position `k` lies on the line.
fn on_line(b: &mut IrBuilder, l: LineVals, k: Val) -> Val {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let last = b.sub(l.len, one);
    let lo = b.bin(Op::Step, zero, k);
    let hi = b.bin(Op::Step, k, last);
    b.mul(lo, hi)
}

/// Reads all channels of frame input `port` at line position `k`.
fn read_at(b: &mut IrBuilder, port: usize, l: LineVals, k: Val) -> [Val; 5] {
    let i = line_index(b, l, k);
    Channel::ALL.map(|c| b.input_at(port, c, i))
}

/// Interpolated read at fractional line position `x` (`wrap`: modulo the line, else
/// transparent outside it).
fn read_lerp(b: &mut IrBuilder, port: usize, l: LineVals, x: Val, wrap: bool) -> [Val; 5] {
    let one = b.konst(1.0);
    let x = if wrap { b.bin(Op::Mod, x, l.len) } else { x };
    let k0 = b.un(Op::Floor, x);
    let f = b.sub(x, k0);
    let k1 = b.add(k0, one);
    let k1 = if wrap { b.bin(Op::Mod, k1, l.len) } else { k1 };
    let c0 = read_at(b, port, l, k0);
    let c1 = read_at(b, port, l, k1);
    let mut w0 = b.sub(one, f);
    let mut w1 = f;
    if !wrap {
        let v0 = on_line(b, l, k0);
        let v1 = on_line(b, l, k1);
        w0 = b.mul(w0, v0);
        w1 = b.mul(w1, v1);
    }
    [0, 1, 2, 3, 4].map(|c| {
        let a = b.mul(c0[c], w0);
        b.tri(Op::Fma, c1[c], w1, a)
    })
}

// ---------------------------------------------------------------------------------------------
// topo.strand_gradient

const SG_PARAMS: &[ParamDescriptor] = &[
    SCOPE,
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    boolean(
        "reverse",
        "Reverse",
        false,
        false,
        "Run end to start (structural).",
    ),
    boolean(
        "mirror",
        "Mirror",
        false,
        false,
        "Mirror around the middle of the line (structural).",
    ),
    INTENSITY,
    WHITE,
];

static SG_DESC: NodeDescriptor = topo(
    STRAND_GRADIENT,
    "Strand gradient",
    "The palette laid along each strand (or each prop), optionally reversed or mirrored.",
    SG_PARAMS,
);

fn lower_sg(
    b: &mut IrBuilder,
    p: &ParamRefs,
    c: &(u32, u32, bool, bool),
) -> Result<(), Diagnostic> {
    let (scope, stops, reverse, mirror) = *c;
    let one = b.konst(1.0);
    let mut u = b.attr(if scope == 1 {
        PixelAttr::PropU
    } else {
        PixelAttr::StrandU
    });
    if reverse {
        u = b.sub(one, u);
    }
    if mirror {
        let two = b.konst(2.0);
        let neg1 = b.konst(-1.0);
        let d = b.tri(Op::Fma, u, two, neg1);
        let d = b.un(Op::Abs, d);
        u = b.sub(one, d);
    }
    let col = palette(b, p, stops, u, false);
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// topo.per_prop

const PP_MODES: &[(&str, &str)] = &[
    ("random", "Random palette position"),
    ("hue", "Random hue"),
    ("index", "Prop index modulo N"),
];

const PP_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "mode",
        "Mode",
        PP_MODES,
        0,
        false,
        "Per-prop value (structural).",
    ),
    int(
        "modulo",
        "N",
        1,
        64,
        4,
        "Modulus of the index mode (structural).",
    ),
    float(
        "spread",
        "Spread",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "Range of the per-prop offset (fraction of the palette / hue circle).",
    ),
    float(
        "offset",
        "Offset",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Common offset added to every prop.",
    ),
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    seed(),
    INTENSITY,
    WHITE,
];

static PP_DESC: NodeDescriptor = topo(
    PER_PROP,
    "Per prop",
    "One value per prop: a random palette colour, a random hue, or the prop index modulo N \
     through the palette.",
    PP_PARAMS,
);

fn lower_pp(b: &mut IrBuilder, p: &ParamRefs, c: &(u32, u32, u32)) -> Result<(), Diagnostic> {
    let (mode, n, stops) = *c;
    let idx = b.attr(PixelAttr::PropIndex);
    let sd = pv(b, p, "seed");
    let spread = pv(b, p, "spread");
    let off = pv(b, p, "offset");
    let t = match mode {
        2 => {
            let nf = b.konst(n.max(1) as f32);
            let m = b.bin(Op::Mod, idx, nf);
            let inv = b.konst(1.0 / n.max(1) as f32);
            b.mul(m, inv)
        }
        _ => b.hash(idx, sd),
    };
    let t = b.tri(Op::Fma, t, spread, off);
    let col = if mode == 1 {
        let one = b.konst(1.0);
        let zero = b.konst(0.0);
        let [r, g, bl] = b.hsv2rgb(t, one, one);
        [r, g, bl, zero]
    } else {
        palette(b, p, stops, t, true)
    };
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// topo.prop_index_fx

const ORDERS: &[(&str, &str)] = &[
    ("index", "Prop index"),
    ("random", "Random"),
    ("x", "Spatial X"),
    ("y", "Spatial Y"),
    ("z", "Spatial Z"),
];

const PIF_PARAMS: &[ParamDescriptor] = &[
    float(
        "stagger",
        "Stagger",
        -1.0,
        1.0,
        0.1,
        Unit::None,
        "Phase offset between consecutive props (turns of a strand cycle).",
    ),
    enumeration(
        "order",
        "Order",
        ORDERS,
        0,
        false,
        "Stagger order (structural).",
    ),
    seed(),
];

static PIF_DESC: NodeDescriptor = filter(
    PROP_INDEX_FX,
    "Prop stagger",
    "Staggers an along-strand pattern per prop: each prop's strands are offset by `stagger × \
     rank` of a strand cycle (rank by index, random, or position), i.e. a phase offset for \
     patterns periodic along strands (chases, comets, strand gradients).",
    FRAME_IN,
    FRAME_OUT,
    PIF_PARAMS,
);

struct PifCfg {
    lines: Lines,
    rank: Box<[f32]>,
}

fn lower_pif(b: &mut IrBuilder, p: &ParamRefs, c: &PifCfg) -> Result<(), Diagnostic> {
    let l = line_vals(b, &c.lines);
    let rank = b.mask(c.rank.clone());
    let st = pv(b, p, "stagger");
    let off = b.mul(rank, st);
    let shift = b.mul(off, l.len);
    let x = b.sub(l.k, shift);
    let out = read_lerp(b, 0, l, x, true);
    b.output(out);
    Ok(())
}

fn build_pif(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let t = req.stage.table();
    let order = req.params.index("order");
    let sd = seed_f32(req.seed, req.params.scalar("seed")) as u32;
    let props = t.emitters.len();
    // Rank of each prop in the chosen order.
    let key = |e: usize| -> f32 {
        let r = t.emitters[e];
        match order {
            1 => crate::ir::math::unit(crate::ir::math::pcg(sd ^ e as u32)),
            2..=4 => {
                let ax = (order - 2) as usize;
                let mut s = 0.0f64;
                for i in r.first..r.first + r.len {
                    s += t.pos.get(i as usize).map_or(0.0, |p| f64::from(p[ax]));
                }
                (s / f64::from(r.len.max(1))) as f32
            }
            _ => e as f32,
        }
    };
    let mut ids: Vec<usize> = (0..props).collect();
    let keys: Vec<f32> = (0..props).map(key).collect();
    ids.sort_by(|a, b| keys[*a].total_cmp(&keys[*b]).then(a.cmp(b)));
    let mut rank_of = vec![0.0f32; props];
    for (r, e) in ids.into_iter().enumerate() {
        rank_of[e] = r as f32;
    }
    let mut rank = vec![0.0f32; t.len as usize];
    for (e, r) in t.emitters.iter().enumerate() {
        for i in r.first..r.first + r.len {
            if let Some(x) = rank.get_mut(i as usize) {
                *x = rank_of[e];
            }
        }
    }
    let lines = Lines::of(t, 0);
    Ok(Kern::built(
        PifCfg {
            lines,
            rank: rank.into_boxed_slice(),
        },
        lower_pif,
    ))
}

// ---------------------------------------------------------------------------------------------
// topo.single_strand

const SS_PARAMS: &[ParamDescriptor] = &[
    float(
        "on",
        "On",
        1.0,
        1000.0,
        3.0,
        Unit::None,
        "Lit pixels per group.",
    ),
    float(
        "skip",
        "Skip",
        0.0,
        1000.0,
        3.0,
        Unit::None,
        "Dark pixels between groups.",
    ),
    float(
        "rate",
        "Step rate",
        0.0,
        240.0,
        8.0,
        Unit::Hz,
        "Steps (one pixel each) per second.",
    ),
    boolean(
        "bounce",
        "Bounce",
        false,
        false,
        "Reverse at the strand ends (structural).",
    ),
    SYNC,
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    INTENSITY,
    WHITE,
];

static SS_DESC: NodeDescriptor = topo(
    SINGLE_STRAND,
    "Single strand",
    "Chase with skips: groups of `on` pixels separated by `skip` dark pixels move along each \
     strand one pixel per step; successive groups cycle through the palette colours.",
    SS_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct SsCfg {
    rate: usize,
    sync: usize,
    stops: u32,
    bounce: bool,
}

/// Wrap of the integer step counter (exact in `f32`; the pattern restarts once per wrap).
const STEP_WRAP: f64 = 1_048_576.0;

fn lower_ss(b: &mut IrBuilder, p: &ParamRefs, c: &SsCfg) -> Result<(), Diagnostic> {
    let k = b.attr(PixelAttr::StrandIndex);
    let len = b.attr(PixelAttr::StrandLen);
    let steps = b.derived(0);
    let on = pv(b, p, "on");
    let on = b.un(Op::Round, on);
    let skip = pv(b, p, "skip");
    let skip = b.un(Op::Round, skip);
    let one = b.konst(1.0);
    let half = b.konst(0.5);
    let period = b.add(on, skip);
    let period = b.max(period, one);
    let off = if c.bounce {
        // Triangle over 2·len steps (exact integers).
        let two = b.konst(2.0);
        let l2 = b.mul(len, two);
        let s = b.bin(Op::Mod, steps, l2);
        let back = b.sub(l2, s);
        let fwd = b.bin(Op::Lt, s, len);
        b.select(fwd, s, back)
    } else {
        steps
    };
    let x = b.sub(k, off);
    let m = b.bin(Op::Mod, x, period);
    let lit = b.bin(Op::Lt, m, on);
    // Group index: exact integer quotient, rounded (never a last-bit floor).
    let inv = b.div(one, period);
    let g = b.sub(x, m);
    let g = b.tri(Op::Fma, g, inv, half);
    let g = b.un(Op::Floor, g);
    let n = b.konst(c.stops.clamp(2, 4) as f32);
    let gi = b.bin(Op::Mod, g, n);
    let invn = b.konst(1.0 / c.stops.clamp(2, 4) as f32);
    let t = b.mul(gi, invn);
    let col = palette(b, p, c.stops, t, true);
    let col = col.map(|v| b.mul(v, lit));
    emit_opaque(b, p, col);
    Ok(())
}

fn prepare_ss(c: &SsCfg, cx: &EvalCtx<'_>, d: &mut [f32], s: Option<&mut dyn NodeState>) {
    let p = cx.params;
    let rate = f64::from(p.f32(c.rate).max(0.0));
    let steps = if p.f32(c.sync) > 0.5 {
        (cx.fx.time.beat * rate).rem_euclid(STEP_WRAP)
    } else {
        // The phase accumulator counts steps / STEP_WRAP.
        let ph = match s.and_then(|s| s.as_any_mut().downcast_mut::<crate::state::PhaseState>()) {
            Some(ps) => ps.advance(rate / STEP_WRAP, f64::from(cx.fx.time.dt)),
            None => (cx.fx.time.clip_t * rate / STEP_WRAP).rem_euclid(1.0),
        };
        ph * STEP_WRAP
    };
    if let Some(d) = d.first_mut() {
        *d = if steps.is_finite() {
            steps.floor() as f32
        } else {
            0.0
        };
    }
}

// ---------------------------------------------------------------------------------------------
// topo.comet

const COMET_PARAMS: &[ParamDescriptor] = &[
    float(
        "length",
        "Length",
        1.0,
        1000.0,
        12.0,
        Unit::None,
        "Tail length in pixels.",
    ),
    float(
        "decay",
        "Decay",
        0.0,
        20.0,
        3.0,
        Unit::None,
        "Exponential fall-off along the tail (e-folds per tail length).",
    ),
    int(
        "count",
        "Count",
        1,
        16,
        1,
        "Comets per strand (structural).",
    ),
    speed(0.5),
    SYNC,
    PHASE_OFFSET,
    color("head", "Head", LinColor::WHITE, "Head colour."),
    color(
        "tail",
        "Tail",
        LinColor::rgb(0.0, 0.2, 1.0),
        "Colour at the end of the tail.",
    ),
    INTENSITY,
    WHITE,
];

static COMET_DESC: NodeDescriptor = topo(
    COMET,
    "Comet",
    "Bright heads with exponentially decaying tails running along each strand; speed in \
     laps per second.",
    COMET_PARAMS,
);

fn lower_comet(b: &mut IrBuilder, p: &ParamRefs, c: &(PhaseParams, u32)) -> Result<(), Diagnostic> {
    let k = b.attr(PixelAttr::StrandIndex);
    let len = b.attr(PixelAttr::StrandLen);
    let invc = b.konst(1.0 / c.1.max(1) as f32);
    let period = b.mul(len, invc);
    let phase = b.derived(0);
    let head = b.mul(phase, period);
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let neg1 = b.konst(-1.0);
    // Distance behind the head in [-1, period − 1): continuous through the head.
    let d = b.sub(head, k);
    let d = b.add(d, one);
    let d = b.bin(Op::Mod, d, period);
    let d = b.sub(d, one);
    let length = pv(b, p, "length");
    let decay = pv(b, p, "decay");
    let front = b.smoothstep(neg1, zero, d);
    let dp = b.max(d, zero);
    let inv_l = b.div(one, length);
    let t = b.mul(dp, inv_l);
    let e = b.mul(t, decay);
    let e = b.un(Op::Neg, e);
    let e = b.un(Op::Exp, e);
    let lm1 = b.sub(length, one);
    let end = b.smoothstep(lm1, length, d);
    let keep = b.sub(one, end);
    let k2 = b.mul(front, e);
    let k2 = b.mul(k2, keep);
    let hc = pcolor(b, p, "head");
    let tc = pcolor(b, p, "tail");
    let ts = b.saturate(t);
    let col: [Val; 4] = [0, 1, 2, 3].map(|i| {
        let m = b.mix(hc[i], tc[i], ts);
        b.mul(m, k2)
    });
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// topo.twinkle

const TWINKLE_PARAMS: &[ParamDescriptor] = &[
    float(
        "density",
        "Density",
        0.0,
        1.0,
        0.3,
        Unit::None,
        "Fraction of pixels that twinkle.",
    ),
    float(
        "fade",
        "Fade time",
        0.05,
        60.0,
        1.5,
        Unit::Seconds,
        "Base twinkle period (each pixel varies it by up to ×2).",
    ),
    float(
        "min",
        "Min level",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Level at the dimmest.",
    ),
    float(
        "max",
        "Max level",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Level at the brightest.",
    ),
    SYNC,
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    seed(),
    INTENSITY,
    WHITE,
];

static TWINKLE_DESC: NodeDescriptor = topo(
    TWINKLE,
    "Twinkle",
    "Random pixels fade in and out independently, each with its own phase and one of eight \
     periods between `fade` and 2 × `fade` (beats with sync); stateless.",
    TWINKLE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct TwCfg {
    fade: usize,
    sync: usize,
    stops: u32,
}

const TW_PERIODS: usize = 8;

fn lower_tw(b: &mut IrBuilder, p: &ParamRefs, c: &TwCfg) -> Result<(), Diagnostic> {
    let r = b.attr(PixelAttr::PixelRand);
    let idx = b.attr(PixelAttr::PixelIndex);
    let sd = pv(b, p, "seed");
    let nk = b.konst(TW_PERIODS as f32);
    let kk = b.mul(r, nk);
    let kk = b.un(Op::Floor, kk);
    let mut ph = b.derived(0);
    for k in 1..TW_PERIODS {
        let kf = b.konst(k as f32 - 0.5);
        let is = b.bin(Op::Lt, kf, kk);
        let dk = b.derived(k as u32);
        ph = b.select(is, dk, ph);
    }
    let h = b.hash(idx, sd);
    let ph = b.add(ph, h);
    let ph = b.fract(ph);
    let pi = b.konst(std::f32::consts::PI);
    let a = b.mul(ph, pi);
    let s = b.un(Op::Sin, a);
    let s = b.mul(s, s);
    let lo = pv(b, p, "min");
    let hi = pv(b, p, "max");
    let lvl = b.mix(lo, hi, s);
    let salt = b.konst(7919.0);
    let sd2 = b.add(sd, salt);
    let h2 = b.hash(idx, sd2);
    let dens = pv(b, p, "density");
    let active = b.bin(Op::Lt, h2, dens);
    let lvl = b.mul(lvl, active);
    let salt3 = b.konst(104_729.0);
    let sd3 = b.add(sd, salt3);
    let h3 = b.hash(idx, sd3);
    let col = palette(b, p, c.stops, h3, true);
    let col = col.map(|v| b.mul(v, lvl));
    emit_opaque(b, p, col);
    Ok(())
}

fn prepare_tw(c: &TwCfg, cx: &EvalCtx<'_>, d: &mut [f32], _: Option<&mut dyn NodeState>) {
    let p = cx.params;
    let fade = f64::from(p.f32(c.fade).max(0.05));
    let t = if p.f32(c.sync) > 0.5 {
        cx.fx.time.beat
    } else {
        cx.fx.time.clip_t
    };
    for (k, v) in d.iter_mut().take(TW_PERIODS).enumerate() {
        let period = fade * (1.0 + k as f64 / TW_PERIODS as f64);
        let x = t / period;
        *v = if x.is_finite() {
            (x - x.floor()) as f32
        } else {
            0.0
        };
    }
}

// ---------------------------------------------------------------------------------------------
// topo.bars_buffer

const BB_DIRS: &[(&str, &str)] = &[
    ("prop", "Along the prop buffer"),
    ("strand", "Along each strand"),
    ("x", "Horizontal (stage X)"),
    ("y", "Vertical (stage Y)"),
    ("diagonal", "Diagonal"),
    ("expand", "Expand from the centre"),
    ("compress", "Compress to the centre"),
];

const BB_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "direction",
        "Direction",
        BB_DIRS,
        0,
        false,
        "Bar direction (structural).",
    ),
    int("count", "Count", 1, 64, 6, "Bars per buffer (structural)."),
    float(
        "highlight",
        "Highlight",
        0.0,
        2.0,
        0.0,
        Unit::None,
        "Brightens the centre of each bar.",
    ),
    boolean(
        "shade_3d",
        "3D shading",
        false,
        false,
        "Cylindrical shading across each bar (structural).",
    ),
    float(
        "cycles",
        "Cycles",
        0.25,
        16.0,
        1.0,
        Unit::None,
        "Palette repeats across the bars.",
    ),
    float(
        "softness",
        "Softness",
        0.01,
        1.0,
        0.05,
        Unit::None,
        "Colour blend at bar boundaries (fraction of a bar).",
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

static BB_DESC: NodeDescriptor = topo(
    BARS_BUFFER,
    "Buffer bars",
    "Repeating colour bars across each prop buffer (along the buffer, along strands, \
     horizontal, vertical, diagonal, or expanding / compressing from the centre), with optional \
     highlight and 3D shading.",
    BB_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct BbCfg {
    dir: u32,
    count: u32,
    shade: bool,
    stops: u32,
}

fn lower_bb(b: &mut IrBuilder, p: &ParamRefs, c: &(PhaseParams, BbCfg)) -> Result<(), Diagnostic> {
    let c = c.1;
    let half = b.konst(0.5);
    let one = b.konst(1.0);
    let two = b.konst(2.0);
    let u = match c.dir {
        1 => b.attr(PixelAttr::StrandU),
        2 => b.attr(PixelAttr::PosNormX),
        3 => b.attr(PixelAttr::PosNormY),
        4 => {
            let x = b.attr(PixelAttr::PosNormX);
            let y = b.attr(PixelAttr::PosNormY);
            let s = b.add(x, y);
            b.mul(s, half)
        }
        5 | 6 => {
            let x = b.attr(PixelAttr::PropU);
            let d = b.sub(x, half);
            let d = b.un(Op::Abs, d);
            b.mul(d, two)
        }
        _ => b.attr(PixelAttr::PropU),
    };
    let n = b.konst(c.count as f32);
    let phase = b.derived(0);
    let x = b.mul(u, n);
    let x = if c.dir == 6 {
        b.add(x, phase)
    } else {
        b.sub(x, phase)
    };
    let f = b.fract(x);
    let k = b.un(Op::Floor, x);
    let soft = pv(b, p, "softness");
    let s1 = b.sub(one, soft);
    // Continuous bar index: blends into the next bar over the last `softness` of each bar.
    let blend = b.smoothstep(s1, one, f);
    let kc = b.add(k, blend);
    let cycles = pv(b, p, "cycles");
    let invn = b.konst(1.0 / c.count as f32);
    let t = b.mul(kc, invn);
    let t = b.mul(t, cycles);
    let mut col = palette(b, p, c.stops, t, true);
    let hl = pv(b, p, "highlight");
    let neg1 = b.konst(-1.0);
    let d = b.tri(Op::Fma, f, two, neg1);
    let d = b.un(Op::Abs, d);
    let centre = b.sub(one, d);
    let mut lvl = b.tri(Op::Fma, centre, hl, one);
    if c.shade {
        let pi = b.konst(std::f32::consts::PI);
        let a = b.mul(f, pi);
        let sh = b.un(Op::Sin, a);
        lvl = b.mul(lvl, sh);
    }
    col = col.map(|v| b.mul(v, lvl));
    emit_opaque(b, p, col);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.strobe

const STROBE_MODES: &[(&str, &str)] = &[
    ("black", "Gate (black between flashes)"),
    ("white", "White flash"),
    ("invert", "Invert flash"),
];

const STROBE_IN: &[PortDescriptor] = &[
    var_port("in", "In", TypeClass::Pointwise, true),
    port("trigger", "Trigger", PortType::Trigger, false),
];

const STROBE_PARAMS: &[ParamDescriptor] = &[
    float(
        "rate",
        "Rate",
        0.0,
        60.0,
        8.0,
        Unit::Hz,
        "Flashes per second, exact (no limiter or safe mode, 09 Part D).",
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
    enumeration(
        "mode",
        "Mode",
        STROBE_MODES,
        0,
        false,
        "Flash style (structural).",
    ),
    float(
        "rate_gate",
        "Free-run",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "1 = flash at the rate; 0 = flash only on triggers (one frame per event).",
    ),
    PHASE_OFFSET,
];

static STROBE_DESC: NodeDescriptor = filter(
    STROBE,
    "Strobe",
    "Strobes its input at an exact rate (Hz, or a beat period with sync) and/or on trigger \
     events: gate to black, flash white, or invert. No rate cap.",
    STROBE_IN,
    PW_OUT,
    STROBE_PARAMS,
);

fn lower_fx_strobe(
    b: &mut IrBuilder,
    p: &ParamRefs,
    c: &(StrobeCfg, u32),
) -> Result<(), Diagnostic> {
    let lit = b.derived(0);
    let gate = pv(b, p, "rate_gate");
    let lit = b.mul(lit, gate);
    let trig = b.input(1, Channel::R);
    let one = b.konst(1.0);
    let t = b.bin(Op::Step, one, trig);
    let flash = b.max(lit, t);
    let x = b.input_rgbwa(0);
    let out = match c.1 {
        1 => {
            let a = x[4];
            let w = b.mul(flash, a);
            let c: [Val; 4] = [0, 1, 2, 3].map(|k| b.add(x[k], w));
            [c[0], c[1], c[2], c[3], a]
        }
        2 => {
            let a = x[4];
            let zero = b.konst(0.0);
            let inv: [Val; 4] = [0, 1, 2, 3].map(|k| {
                let s = b.sub(a, x[k]);
                b.max(s, zero)
            });
            let mixed: [Val; 4] = [0, 1, 2, 3].map(|k| b.mix(x[k], inv[k], flash));
            [mixed[0], mixed[1], mixed[2], mixed[3], a]
        }
        _ => x.map(|v| b.mul(v, flash)),
    };
    b.output(out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.trails

const TRAIL_MODES: &[(&str, &str)] = &[
    ("max", "Max (peak hold with decay)"),
    ("add", "Additive"),
    ("average", "Average (exponential smoothing)"),
];

const TRAILS_PARAMS: &[ParamDescriptor] = &[
    float(
        "decay",
        "Decay",
        0.0,
        60.0,
        0.5,
        Unit::Seconds,
        "Time for the trail to fall to 1/e (beats with sync; 0 = no trail).",
    ),
    SYNC,
    enumeration(
        "mode",
        "Mode",
        TRAIL_MODES,
        0,
        false,
        "Accumulation (structural).",
    ),
];

static TRAILS_DESC: NodeDescriptor = filter(
    TRAILS,
    "Trails",
    "Per-pixel persistence: the previous output decays exponentially and is combined with the \
     input (max, add or average).",
    PW_IN,
    PW_OUT,
    TRAILS_PARAMS,
);

fn lower_trails(
    b: &mut IrBuilder,
    _: &ParamRefs,
    c: &(usize, usize, u32),
) -> Result<(), Diagnostic> {
    let k = b.derived(0);
    let x = b.input_rgbwa(0);
    let out: [Val; 5] = std::array::from_fn(|ch| {
        let prev = b.state_load(ch as u8);
        let pk = b.mul(prev, k);
        match c.2 {
            1 => b.add(x[ch], pk),
            2 => b.mix(x[ch], prev, k),
            _ => b.max(x[ch], pk),
        }
    });
    for (ch, v) in out.iter().enumerate() {
        b.state_store(ch as u8, *v);
    }
    b.output(out);
    Ok(())
}

fn prepare_trails(
    c: &(usize, usize, u32),
    cx: &EvalCtx<'_>,
    d: &mut [f32],
    _: Option<&mut dyn NodeState>,
) {
    let p = cx.params;
    let mut decay = f64::from(p.f32(c.0).max(0.0));
    if p.f32(c.1) > 0.5 {
        decay *= 60.0 / f64::from(cx.fx.time.bpm.max(1.0));
    }
    let dt = f64::from(cx.fx.time.dt.max(0.0));
    let k = if decay > 0.0 {
        (-dt / decay).exp()
    } else {
        0.0
    };
    if let Some(d) = d.first_mut() {
        *d = k as f32;
    }
}

// ---------------------------------------------------------------------------------------------
// fx.mirror / fx.pixelate / fx.blur / fx.shift_strand

const MIRROR_MODES: &[(&str, &str)] = &[
    ("mirror", "Mirror (second half reflects the first)"),
    ("flip", "Flip (reverse)"),
    ("fold", "Fold (average with the reflection)"),
];

const MIRROR_PARAMS: &[ParamDescriptor] = &[
    SCOPE,
    enumeration(
        "mode",
        "Mode",
        MIRROR_MODES,
        0,
        false,
        "Reflection (structural).",
    ),
];

static MIRROR_DESC: NodeDescriptor = filter(
    MIRROR,
    "Mirror",
    "Reflects its input along each strand (or prop): mirror the first half onto the second, \
     reverse, or fold.",
    FRAME_IN,
    FRAME_OUT,
    MIRROR_PARAMS,
);

struct LineCfg<T> {
    lines: Lines,
    c: T,
}

fn lower_mirror(b: &mut IrBuilder, _: &ParamRefs, c: &LineCfg<u32>) -> Result<(), Diagnostic> {
    let l = line_vals(b, &c.lines);
    let one = b.konst(1.0);
    let last = b.sub(l.len, one);
    let rk = b.sub(last, l.k);
    let out = match c.c {
        1 => read_at(b, 0, l, rk),
        2 => {
            let a = read_at(b, 0, l, l.k);
            let r = read_at(b, 0, l, rk);
            let half = b.konst(0.5);
            [0, 1, 2, 3, 4].map(|ch| b.mix(a[ch], r[ch], half))
        }
        _ => {
            let two = b.konst(2.0);
            let k2 = b.mul(l.k, two);
            let first_half = b.bin(Op::Lt, k2, l.len);
            let src = b.select(first_half, l.k, rk);
            read_at(b, 0, l, src)
        }
    };
    b.output(out);
    Ok(())
}

const PIX_PARAMS: &[ParamDescriptor] = &[
    SCOPE,
    int(
        "size",
        "Block size",
        1,
        32,
        4,
        "Pixels per block (structural).",
    ),
];

static PIX_DESC: NodeDescriptor = filter(
    PIXELATE,
    "Pixelate",
    "Averages its input over blocks of `size` pixels along each strand (or prop).",
    FRAME_IN,
    FRAME_OUT,
    PIX_PARAMS,
);

fn lower_pix(b: &mut IrBuilder, _: &ParamRefs, c: &LineCfg<u32>) -> Result<(), Diagnostic> {
    let l = line_vals(b, &c.lines);
    let n = c.c.clamp(1, 32);
    let nf = b.konst(n as f32);
    let m = b.bin(Op::Mod, l.k, nf);
    let start = b.sub(l.k, m);
    let zero = b.konst(0.0);
    let mut acc = [zero; 5];
    let mut cnt = zero;
    for j in 0..n {
        let jf = b.konst(j as f32);
        let kj = b.add(start, jf);
        let v = on_line(b, l, kj);
        let c5 = read_at(b, 0, l, kj);
        for ch in 0..5 {
            acc[ch] = b.tri(Op::Fma, c5[ch], v, acc[ch]);
        }
        cnt = b.add(cnt, v);
    }
    let one = b.konst(1.0);
    let cnt = b.max(cnt, one);
    let inv = b.div(one, cnt);
    let out = acc.map(|v| b.mul(v, inv));
    b.output(out);
    Ok(())
}

const BLUR_MODES: &[(&str, &str)] = &[("box", "Box"), ("gauss", "Gaussian")];

const BLUR_PARAMS: &[ParamDescriptor] = &[
    SCOPE,
    int(
        "radius",
        "Radius",
        1,
        8,
        2,
        "Taps on each side (structural).",
    ),
    enumeration(
        "mode",
        "Kernel",
        BLUR_MODES,
        1,
        false,
        "Weights (structural).",
    ),
];

static BLUR_DESC: NodeDescriptor = filter(
    BLUR,
    "Blur",
    "Blurs its input along each strand (or prop) with a box or Gaussian kernel (edges clamp).",
    FRAME_IN,
    FRAME_OUT,
    BLUR_PARAMS,
);

fn lower_blur(b: &mut IrBuilder, _: &ParamRefs, c: &LineCfg<(u32, u32)>) -> Result<(), Diagnostic> {
    let l = line_vals(b, &c.lines);
    let (r, mode) = c.c;
    let r = r.clamp(1, 8) as i32;
    let sigma = (r as f32 * 0.5).max(0.5);
    let weights: Vec<f32> = (-r..=r)
        .map(|j| {
            if mode == 1 {
                (-(j * j) as f32 / (2.0 * sigma * sigma)).exp()
            } else {
                1.0
            }
        })
        .collect();
    let total: f32 = weights.iter().sum();
    let zero = b.konst(0.0);
    let mut acc = [zero; 5];
    for (j, w) in (-r..=r).zip(&weights) {
        let jf = b.konst(j as f32);
        let kj = b.add(l.k, jf);
        let c5 = read_at(b, 0, l, kj);
        let wv = b.konst(w / total);
        for ch in 0..5 {
            acc[ch] = b.tri(Op::Fma, c5[ch], wv, acc[ch]);
        }
    }
    b.output(acc);
    Ok(())
}

const SHIFT_PARAMS: &[ParamDescriptor] = &[
    SCOPE,
    float(
        "offset",
        "Offset",
        -10_000.0,
        10_000.0,
        0.0,
        Unit::None,
        "Shift in pixels (fractional shifts interpolate).",
    ),
    boolean(
        "wrap",
        "Wrap",
        true,
        false,
        "Wrap around the line ends (structural).",
    ),
];

static SHIFT_DESC: NodeDescriptor = filter(
    SHIFT_STRAND,
    "Shift along strand",
    "Shifts its input along each strand (or prop) by a fractional number of pixels, wrapping \
     or fading in transparent black.",
    FRAME_IN,
    FRAME_OUT,
    SHIFT_PARAMS,
);

fn lower_shift(b: &mut IrBuilder, p: &ParamRefs, c: &LineCfg<bool>) -> Result<(), Diagnostic> {
    let l = line_vals(b, &c.lines);
    let off = pv(b, p, "offset");
    let x = b.sub(l.k, off);
    let out = read_lerp(b, 0, l, x, c.c);
    b.output(out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// fx.vignette

const VIG_PARAMS: &[ParamDescriptor] = &[
    float(
        "radius",
        "Radius",
        0.0,
        2.0,
        0.5,
        Unit::None,
        "Unvignetted radius (normalised).",
    ),
    float(
        "softness",
        "Softness",
        0.001,
        2.0,
        0.3,
        Unit::None,
        "Fall-off width.",
    ),
    float(
        "center_x",
        "Centre X",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Centre x (normalised).",
    ),
    float(
        "center_y",
        "Centre Y",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Centre y (normalised).",
    ),
    float(
        "amount",
        "Amount",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "Darkening at the rim.",
    ),
];

static VIG_DESC: NodeDescriptor = filter(
    VIGNETTE,
    "Vignette",
    "Darkens its input towards the rim of the stage (normalised XY distance from a centre).",
    PW_IN,
    PW_OUT,
    VIG_PARAMS,
);

fn lower_vig(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let x = b.attr(PixelAttr::PosNormX);
    let y = b.attr(PixelAttr::PosNormY);
    let cx = pv(b, p, "center_x");
    let cy = pv(b, p, "center_y");
    let dx = b.sub(x, cx);
    let dy = b.sub(y, cy);
    let d2 = b.mul(dx, dx);
    let d2 = b.tri(Op::Fma, dy, dy, d2);
    let d = b.un(Op::Sqrt, d2);
    let r = pv(b, p, "radius");
    let s = pv(b, p, "softness");
    let e = b.add(r, s);
    let v = b.smoothstep(r, e, d);
    let amt = pv(b, p, "amount");
    let one = b.konst(1.0);
    let v = b.mul(v, amt);
    let k = b.sub(one, v);
    let c = b.input_rgbwa(0);
    let o: [Val; 4] = [0, 1, 2, 3].map(|i| b.mul(c[i], k));
    b.output([o[0], o[1], o[2], o[3], c[4]]);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Coordinate transforms

const AXES: &[(&str, &str)] = &[("x", "X"), ("y", "Y"), ("z", "Z")];

const fn m(key: &'static str, label: &'static str, def: f32, doc: &'static str) -> ParamDescriptor {
    float(key, label, -1.0e4, 1.0e4, def, Unit::StageMeters, doc)
}

const ROT_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "axis",
        "Axis",
        AXES,
        2,
        false,
        "Rotation axis (structural).",
    ),
    float(
        "angle",
        "Angle",
        -360.0,
        360.0,
        0.0,
        Unit::Degrees,
        "Static angle.",
    ),
    speed(0.0),
    SYNC,
    PHASE_OFFSET,
    m("center_x", "Centre X", 0.0, "Pivot x."),
    m("center_y", "Centre Y", 0.0, "Pivot y."),
    m("center_z", "Centre Z", 0.0, "Pivot z."),
];

static ROT_DESC: NodeDescriptor = filter(
    ROTATE,
    "Rotate",
    "Rotates a field's domain about an axis through the centre (static angle plus turns per \
     second): outputs the coordinates to evaluate a downstream field at.",
    POS_IN,
    VEC_OUT,
    ROT_PARAMS,
);

const ZOOM_PARAMS: &[ParamDescriptor] = &[
    float(
        "zoom",
        "Zoom",
        0.001,
        1000.0,
        1.0,
        Unit::None,
        "Magnification (> 1 enlarges).",
    ),
    m("center_x", "Centre X", 0.0, "Zoom centre x."),
    m("center_y", "Centre Y", 0.0, "Zoom centre y."),
    m("center_z", "Centre Z", 0.0, "Zoom centre z."),
];

static ZOOM_DESC: NodeDescriptor = filter(
    ZOOM,
    "Zoom",
    "Scales a field's domain about a centre: outputs the coordinates to evaluate a downstream \
     field at.",
    POS_IN,
    VEC_OUT,
    ZOOM_PARAMS,
);

const TRANSLATE_PARAMS: &[ParamDescriptor] = &[
    m("offset_x", "Offset X", 0.0, "Static offset x."),
    m("offset_y", "Offset Y", 0.0, "Static offset y."),
    m("offset_z", "Offset Z", 0.0, "Static offset z."),
    m(
        "velocity_x",
        "Velocity X",
        0.0,
        "Drift x (metres per second).",
    ),
    m(
        "velocity_y",
        "Velocity Y",
        0.0,
        "Drift y (metres per second).",
    ),
    m(
        "velocity_z",
        "Velocity Z",
        0.0,
        "Drift z (metres per second).",
    ),
    float(
        "wrap",
        "Wrap",
        0.0,
        1.0e4,
        100.0,
        Unit::StageMeters,
        "The drift wraps after this distance (keeps precision; 0 = never).",
    ),
];

static TRANSLATE_DESC: NodeDescriptor = filter(
    TRANSLATE,
    "Translate",
    "Moves a field's domain by an offset plus a drift velocity: outputs the coordinates to \
     evaluate a downstream field at.",
    POS_IN,
    VEC_OUT,
    TRANSLATE_PARAMS,
);

const KAL_PARAMS: &[ParamDescriptor] = &[
    int(
        "segments",
        "Segments",
        1,
        32,
        6,
        "Mirror segments (structural).",
    ),
    float(
        "angle",
        "Angle",
        -360.0,
        360.0,
        0.0,
        Unit::Degrees,
        "Segment rotation.",
    ),
    enumeration(
        "axis",
        "Axis",
        AXES,
        2,
        false,
        "Symmetry axis (structural).",
    ),
    boolean(
        "mirror",
        "Mirror",
        true,
        false,
        "Reflect alternate segments (seamless) (structural).",
    ),
    m("center_x", "Centre X", 0.0, "Centre x."),
    m("center_y", "Centre Y", 0.0, "Centre y."),
    m("center_z", "Centre Z", 0.0, "Centre z."),
];

static KAL_DESC: NodeDescriptor = filter(
    KALEIDOSCOPE,
    "Kaleidoscope",
    "Folds a field's domain into `segments` angular wedges around an axis: outputs the \
     coordinates to evaluate a downstream field at.",
    POS_IN,
    VEC_OUT,
    KAL_PARAMS,
);

fn pos_or_stage(b: &mut IrBuilder) -> [Val; 3] {
    if b.input_connected(0) {
        [Channel::R, Channel::G, Channel::B].map(|c| b.input(0, c))
    } else {
        [PixelAttr::PosX, PixelAttr::PosY, PixelAttr::PosZ].map(|a| b.attr(a))
    }
}

fn emit3(b: &mut IrBuilder, v: [Val; 3]) {
    let z = b.konst(0.0);
    let o = b.konst(1.0);
    b.output([v[0], v[1], v[2], z, o]);
}

fn ctr(b: &mut IrBuilder, p: &ParamRefs) -> [Val; 3] {
    ["center_x", "center_y", "center_z"].map(|k| pv(b, p, k))
}

/// Indices of the two axes perpendicular to `axis`.
fn plane(axis: u32) -> (usize, usize) {
    match axis {
        0 => (1, 2),
        1 => (2, 0),
        _ => (0, 1),
    }
}

/// Rotates `v` about `axis` through `c` by `-a` radians (the domain's inverse rotation).
fn rotate_about(b: &mut IrBuilder, v: [Val; 3], c: [Val; 3], axis: u32, a: Val) -> [Val; 3] {
    let (i, j) = plane(axis);
    let na = b.un(Op::Neg, a);
    let s = b.un(Op::Sin, na);
    let co = b.un(Op::Cos, na);
    let di = b.sub(v[i], c[i]);
    let dj = b.sub(v[j], c[j]);
    let mut out = v;
    let t = b.mul(dj, s);
    let nt = b.un(Op::Neg, t);
    let ri = b.tri(Op::Fma, di, co, nt);
    out[i] = b.add(ri, c[i]);
    let t2 = b.mul(di, s);
    let rj = b.tri(Op::Fma, dj, co, t2);
    out[j] = b.add(rj, c[j]);
    out
}

fn lower_rot(b: &mut IrBuilder, p: &ParamRefs, c: &(PhaseParams, u32)) -> Result<(), Diagnostic> {
    let pos = pos_or_stage(b);
    let cc = ctr(b, p);
    let deg = pv(b, p, "angle");
    let kd = b.konst(std::f32::consts::PI / 180.0);
    let a = b.mul(deg, kd);
    let phase = b.derived(0);
    let tau = b.konst(TAU);
    let a = b.tri(Op::Fma, phase, tau, a);
    let out = rotate_about(b, pos, cc, c.1, a);
    emit3(b, out);
    Ok(())
}

fn lower_zoom(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let pos = pos_or_stage(b);
    let cc = ctr(b, p);
    let z = pv(b, p, "zoom");
    let one = b.konst(1.0);
    let inv = b.div(one, z);
    let out = [0, 1, 2].map(|k| {
        let d = b.sub(pos[k], cc[k]);
        b.tri(Op::Fma, d, inv, cc[k])
    });
    emit3(b, out);
    Ok(())
}

fn lower_translate(b: &mut IrBuilder, p: &ParamRefs, _: &[usize; 7]) -> Result<(), Diagnostic> {
    let pos = pos_or_stage(b);
    let off = ["offset_x", "offset_y", "offset_z"].map(|k| pv(b, p, k));
    let out = [0, 1, 2].map(|k| {
        let d = b.derived(k as u32);
        let s = b.add(off[k], d);
        b.sub(pos[k], s)
    });
    emit3(b, out);
    Ok(())
}

/// Translate drift: integrated `velocity · dt` per axis, wrapped by `wrap`.
#[derive(Debug, Default)]
pub struct DriftState {
    /// Accumulated drift (metres).
    pub drift: [f64; 3],
}

impl NodeState for DriftState {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn prepare_translate(
    c: &[usize; 7],
    cx: &EvalCtx<'_>,
    d: &mut [f32],
    s: Option<&mut dyn NodeState>,
) {
    let p = cx.params;
    let dt = f64::from(cx.fx.time.dt.max(0.0));
    let wrap = f64::from(p.f32(c[6]).max(0.0));
    let fold = |v: f64| {
        let v = if wrap > 0.0 { v.rem_euclid(wrap) } else { v };
        if v.is_finite() { v } else { 0.0 }
    };
    let vel = |k: usize| f64::from(p.f32(c[3 + k]));
    let drift: [f64; 3] = match s.and_then(|s| s.as_any_mut().downcast_mut::<DriftState>()) {
        Some(st) => {
            for (k, v) in st.drift.iter_mut().enumerate() {
                *v = fold(*v + vel(k) * dt);
            }
            st.drift
        }
        None => std::array::from_fn(|k| fold(vel(k) * cx.fx.time.clip_t)),
    };
    for (x, v) in d.iter_mut().zip(drift) {
        *x = v as f32;
    }
}

fn lower_kal(b: &mut IrBuilder, p: &ParamRefs, c: &(u32, u32, bool)) -> Result<(), Diagnostic> {
    let (segs, axis, mirror) = *c;
    let pos = pos_or_stage(b);
    let cc = ctr(b, p);
    let (i, j) = plane(axis);
    let du = b.sub(pos[i], cc[i]);
    let dv = b.sub(pos[j], cc[j]);
    let r = b.mul(du, du);
    let r = b.tri(Op::Fma, dv, dv, r);
    let r = b.un(Op::Sqrt, r);
    let a = b.bin(Op::Atan2, dv, du);
    let deg = pv(b, p, "angle");
    let kd = b.konst(std::f32::consts::PI / 180.0);
    let rot = b.mul(deg, kd);
    let a = b.sub(a, rot);
    let seg = b.konst(TAU / segs.max(1) as f32);
    let m = b.bin(Op::Mod, a, seg);
    let m = if mirror {
        let o = b.sub(seg, m);
        b.min(m, o)
    } else {
        m
    };
    let a2 = b.add(m, rot);
    let s = b.un(Op::Sin, a2);
    let co = b.un(Op::Cos, a2);
    let mut out = pos;
    let ui = b.mul(r, co);
    out[i] = b.add(ui, cc[i]);
    let vj = b.mul(r, s);
    out[j] = b.add(vj, cc[j]);
    emit3(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------

fn line_kernel<T: Send + 'static>(
    req: &BuildRequest<'_>,
    c: T,
    lower: super::common::LowerFn<LineCfg<T>>,
) -> Result<BuiltNode, Diagnostic> {
    let lines = Lines::of(req.stage.table(), req.params.index("scope"));
    Ok(Kern::built(LineCfg { lines, c }, lower))
}

fn ph<T: Send + Copy + 'static>(
    req: &BuildRequest<'_>,
    c: T,
    lower: super::common::LowerFn<(PhaseParams, T)>,
) -> Result<BuiltNode, Diagnostic> {
    Ok(phase_kernel((PhaseParams::of(req.params), c), lower))
}

impl<T> AsRef<PhaseParams> for (PhaseParams, T) {
    fn as_ref(&self) -> &PhaseParams {
        &self.0
    }
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &SG_DESC,
            build: |q| {
                let p = q.params;
                let c = (
                    p.index("scope"),
                    palette_stops(p),
                    p.index("reverse") == 1,
                    p.index("mirror") == 1,
                );
                Ok(Kern::built(c, lower_sg))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PP_DESC,
            build: |q| {
                let p = q.params;
                let c = (p.index("mode"), p.index("modulo").max(1), palette_stops(p));
                Ok(Kern::built(c, lower_pp))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PIF_DESC,
            build: build_pif,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SS_DESC,
            build: |q| {
                let p = q.params;
                let c = SsCfg {
                    rate: p.offset("rate").unwrap_or(0) as usize,
                    sync: p.offset("sync").unwrap_or(0) as usize,
                    stops: palette_stops(p),
                    bounce: p.index("bounce") == 1,
                };
                Ok(Kern::built_with(c, lower_ss, 1, prepare_ss))
            },
            state: Some(phase_state(SINGLE_STRAND)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &COMET_DESC,
            build: |q| ph(q, q.params.index("count").max(1), lower_comet),
            state: Some(phase_state(COMET)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TWINKLE_DESC,
            build: |q| {
                let p = q.params;
                let c = TwCfg {
                    fade: p.offset("fade").unwrap_or(0) as usize,
                    sync: p.offset("sync").unwrap_or(0) as usize,
                    stops: palette_stops(p),
                };
                Ok(Kern::built_with(c, lower_tw, TW_PERIODS as u32, prepare_tw))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &BB_DESC,
            build: |q| {
                let p = q.params;
                let c = BbCfg {
                    dir: p.index("direction"),
                    count: p.index("count").max(1),
                    shade: p.index("shade_3d") == 1,
                    stops: palette_stops(p),
                };
                ph(q, c, lower_bb)
            },
            state: Some(phase_state(BARS_BUFFER)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &STROBE_DESC,
            build: |q| {
                let c = (StrobeCfg::of(q.params), q.params.index("mode"));
                Ok(Kern::built_with(c, lower_fx_strobe, 1, |c, cx, d, s| {
                    if let Some(d) = d.first_mut() {
                        *d = c.0.lit(cx, s);
                    }
                }))
            },
            state: Some(phase_state(STROBE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TRAILS_DESC,
            build: |q| {
                let p = q.params;
                let c = (
                    p.offset("decay").unwrap_or(0) as usize,
                    p.offset("sync").unwrap_or(0) as usize,
                    p.index("mode"),
                );
                Ok(Kern::built_with(c, lower_trails, 1, prepare_trails))
            },
            state: Some(StateDesc {
                fingerprint: fingerprint(TRAILS, 1),
                cpu: None,
                per_pixel_elems: 5,
                reset_on_launch: true,
            }),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &MIRROR_DESC,
            build: |q| line_kernel(q, q.params.index("mode"), lower_mirror),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PIX_DESC,
            build: |q| line_kernel(q, q.params.index("size"), lower_pix),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &BLUR_DESC,
            build: |q| {
                let c = (q.params.index("radius"), q.params.index("mode"));
                line_kernel(q, c, lower_blur)
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SHIFT_DESC,
            build: |q| line_kernel(q, q.params.index("wrap") == 1, lower_shift),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &VIG_DESC,
            build: |_| Ok(Kern::built((), lower_vig)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &ROT_DESC,
            build: |q| ph(q, q.params.index("axis"), lower_rot),
            state: Some(phase_state(ROTATE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &ZOOM_DESC,
            build: |_| Ok(Kern::built((), lower_zoom)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TRANSLATE_DESC,
            build: |q| {
                let p = q.params;
                let o = |k: &str| p.offset(k).unwrap_or(0) as usize;
                let c = [
                    o("offset_x"),
                    o("offset_y"),
                    o("offset_z"),
                    o("velocity_x"),
                    o("velocity_y"),
                    o("velocity_z"),
                    o("wrap"),
                ];
                Ok(Kern::built_with(c, lower_translate, 3, prepare_translate))
            },
            state: Some(StateDesc {
                fingerprint: fingerprint(TRANSLATE, 1),
                cpu: Some(|| Box::new(DriftState::default())),
                per_pixel_elems: 0,
                reset_on_launch: true,
            }),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &KAL_DESC,
            build: |q| {
                let p = q.params;
                let c = (
                    p.index("segments").max(1),
                    p.index("axis"),
                    p.index("mirror") == 1,
                );
                Ok(Kern::built(c, lower_kal))
            },
            state: None,
        }
    );
}
