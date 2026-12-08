//! Control and math nodes (02 §15.6, M1): `ctl.math`, `ctl.map_range`, `ctl.clamp`, `ctl.mix`,
//! `ctl.curve`, `ctl.compare`, `ctl.select`, `ctl.quantize` (lifted: control rate *or* per
//! pixel from one lowering), and the control-rate `ctl.logic`, `ctl.color_compose`,
//! `ctl.color_split`, `ctl.palette`, `ctl.vec_compose`, `ctl.vec_split`, `ctl.slew`,
//! `ctl.random`, `ctl.noise1d`, `ctl.edge`.
//!
//! **Lifted nodes** (`Ctl / K`): every input is `Lifted` over the element class (02 §3.4). With
//! only control inputs the node is a control node running the kernel's IR once per frame
//! ([`super::common::ControlIr`]); with any per-pixel input it is a fusible kernel and control
//! inputs broadcast. Values are component-wise over the element (`Scalar` in component 0,
//! `Vec2`/`Vec3` in 0..2, `Color` as RGBW).
//!
//! **Control-register encodings** (shared with the compiler and the runtime): `Scalar`, `Int`
//! and `Bool` in component 0 (`Bool` is 0/1, `Int` an integer-valued float), `Vec*` in
//! components 0..n, `Color` as RGBW, and `Trigger` as `[count, first_offset, value, 0]`: the
//! number of events this frame (0 = none), the sub-frame offset of the first event and the
//! largest event value (02 §3.9).

use std::any::Any;

use lux_core::Diagnostic;
use lux_model::doc::graph::{Elem, PortType, TypeClass};

use crate::context::EvalCtx;
use crate::ir::{Channel, IrBuilder, Op, Val, math};
use crate::node::{ControlIo, ControlNode, NodeError};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor, ParamKind,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, StateDesc};

use super::common::{
    Def, LowerFn, PAL_1, PAL_2, PAL_3, PAL_4, PAL_STOPS, boolean, desc, enumeration, fingerprint,
    float, lifted, lifted_port, port, pv, seed, seed_f32,
};

/// `ctl.math` type ref.
pub const MATH: &str = "lux.ctl.math@1";
/// `ctl.map_range` type ref.
pub const MAP_RANGE: &str = "lux.ctl.map_range@1";
/// `ctl.clamp` type ref.
pub const CLAMP: &str = "lux.ctl.clamp@1";
/// `ctl.mix` type ref.
pub const MIX: &str = "lux.ctl.mix@1";
/// `ctl.curve` type ref.
pub const CURVE: &str = "lux.ctl.curve@1";
/// `ctl.compare` type ref.
pub const COMPARE: &str = "lux.ctl.compare@1";
/// `ctl.logic` type ref.
pub const LOGIC: &str = "lux.ctl.logic@1";
/// `ctl.select` type ref.
pub const SELECT: &str = "lux.ctl.select@1";
/// `ctl.quantize` type ref.
pub const QUANTIZE: &str = "lux.ctl.quantize@1";
/// `ctl.color_compose` type ref.
pub const COLOR_COMPOSE: &str = "lux.ctl.color_compose@1";
/// `ctl.color_split` type ref.
pub const COLOR_SPLIT: &str = "lux.ctl.color_split@1";
/// `ctl.palette` type ref.
pub const PALETTE: &str = "lux.ctl.palette@1";
/// `ctl.vec_compose` type ref.
pub const VEC_COMPOSE: &str = "lux.ctl.vec_compose@1";
/// `ctl.vec_split` type ref.
pub const VEC_SPLIT: &str = "lux.ctl.vec_split@1";
/// `ctl.slew` type ref.
pub const SLEW: &str = "lux.ctl.slew@1";
/// `ctl.random` type ref.
pub const RANDOM: &str = "lux.ctl.random@1";
/// `ctl.noise1d` type ref.
pub const NOISE1D: &str = "lux.ctl.noise1d@1";
/// `ctl.edge` type ref.
pub const EDGE: &str = "lux.ctl.edge@1";

const LIFTED_OUT: &[PortDescriptor] = &[lifted_port("out", "Out", TypeClass::Elem, false)];

const fn ctl(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    inputs: &'static [PortDescriptor],
    outputs: &'static [PortDescriptor],
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Control, label, doc, inputs, outputs, params)
}

/// Build-time config of a lifted node: the node's own config and the inputs whose element is
/// `Scalar` (broadcast over every component, 02 §3.4).
struct L<C> {
    cfg: C,
    scalar: u8,
}

/// Bit `k` set when input `k` carries a `Scalar` element.
fn scalar_mask(req: &BuildRequest<'_>) -> u8 {
    req.inputs
        .iter()
        .take(8)
        .enumerate()
        .fold(0u8, |m, (k, t)| {
            let scalar = matches!(
                t,
                Some(
                    PortType::Scalar
                        | PortType::Int
                        | PortType::Bool
                        | PortType::Field(Elem::Scalar)
                        | PortType::PixelSignal(Elem::Scalar)
                )
            );
            if scalar { m | (1 << k) } else { m }
        })
}

/// Builds a lifted node of this module.
fn lift<C: Send + 'static>(
    req: &BuildRequest<'_>,
    cfg: C,
    lower: LowerFn<L<C>>,
) -> Result<BuiltNode, Diagnostic> {
    let l = L {
        cfg,
        scalar: scalar_mask(req),
    };
    lifted(req, l, lower)
}

/// The four value components of input `port` (α is not a value component); a `Scalar` input
/// broadcasts.
fn comps<C>(b: &mut IrBuilder, l: &L<C>, port: usize) -> [Val; 4] {
    if l.scalar & (1 << port) != 0 {
        let v = b.input(port, Channel::R);
        return [v; 4];
    }
    [Channel::R, Channel::G, Channel::B, Channel::W].map(|c| b.input(port, c))
}

/// Input `port`, or the broadcast param `key` when the port is unconnected.
fn comps_or<C>(b: &mut IrBuilder, l: &L<C>, p: &ParamRefs, port: usize, key: &str) -> [Val; 4] {
    if b.input_connected(port) {
        comps(b, l, port)
    } else {
        let v = pv(b, p, key);
        [v; 4]
    }
}

/// Emits a value (α = 1).
fn emit_value(b: &mut IrBuilder, v: [Val; 4]) {
    let one = b.konst(1.0);
    b.output([v[0], v[1], v[2], v[3], one]);
}

const fn vparam(
    key: &'static str,
    label: &'static str,
    default: f32,
    doc: &'static str,
) -> ParamDescriptor {
    float(key, label, -1.0e6, 1.0e6, default, Unit::None, doc)
}

// ---------------------------------------------------------------------------------------------
// ctl.math

/// `ctl.math` operations (`op` param order).
pub const MATH_OPS: &[(&str, &str)] = &[
    ("add", "a + b"),
    ("sub", "a − b"),
    ("mul", "a · b"),
    ("div", "a / b (0 when b = 0)"),
    ("mod", "floored a mod b"),
    ("pow", "max(a, 0)^b"),
    ("min", "min(a, b)"),
    ("max", "max(a, b)"),
    ("atan2", "atan2(a, b) (turns)"),
    ("abs", "|a|"),
    ("neg", "−a"),
    ("sign", "sign(a)"),
    ("floor", "⌊a⌋"),
    ("ceil", "⌈a⌉"),
    ("round", "round(a)"),
    ("fract", "a − ⌊a⌋"),
    ("sqrt", "√max(a, 0)"),
    ("exp", "e^a"),
    ("log", "ln a (0 for a ≤ 0)"),
    ("sin", "sin(a · 2π)"),
    ("cos", "cos(a · 2π)"),
    ("tan", "tan(a · 2π)"),
    ("step", "a ≥ b ? 1 : 0"),
    ("smoothstep", "smoothstep(0, b, a)"),
];

const AB_IN: &[PortDescriptor] = &[
    lifted_port("a", "A", TypeClass::Elem, false),
    lifted_port("b", "B", TypeClass::Elem, false),
];

const MATH_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "op",
        "Operation",
        MATH_OPS,
        0,
        false,
        "Operation (structural). Trigonometric functions take turns (1 = 2π).",
    ),
    vparam("a", "A", 0.0, "Value of A when its input is not connected."),
    vparam("b", "B", 0.0, "Value of B when its input is not connected."),
];

static MATH_DESC: NodeDescriptor = ctl(
    MATH,
    "Math",
    "Component-wise math on scalars, vectors or colours, at control rate or per pixel. \
     Unconnected inputs use the `a`/`b` params. Division, sqrt and log are safe (0 instead of \
     NaN/∞); modulo is floored and exact for integers.",
    AB_IN,
    LIFTED_OUT,
    MATH_PARAMS,
);

fn math_op(b: &mut IrBuilder, op: u32, x: Val, y: Val) -> Val {
    let tau = b.konst(std::f32::consts::TAU);
    let inv_tau = b.konst(1.0 / std::f32::consts::TAU);
    match op {
        0 => b.add(x, y),
        1 => b.sub(x, y),
        2 => b.mul(x, y),
        3 => b.div(x, y),
        4 => b.bin(Op::Mod, x, y),
        5 => b.bin(Op::Pow, x, y),
        6 => b.min(x, y),
        7 => b.max(x, y),
        8 => {
            let a = b.bin(Op::Atan2, x, y);
            b.mul(a, inv_tau)
        }
        9 => b.un(Op::Abs, x),
        10 => b.un(Op::Neg, x),
        11 => b.un(Op::Sign, x),
        12 => b.un(Op::Floor, x),
        13 => b.un(Op::Ceil, x),
        14 => b.un(Op::Round, x),
        15 => b.fract(x),
        16 => b.un(Op::Sqrt, x),
        17 => b.un(Op::Exp, x),
        18 => b.un(Op::Log, x),
        19..=21 => {
            let a = b.mul(x, tau);
            b.un(
                match op {
                    19 => Op::Sin,
                    20 => Op::Cos,
                    _ => Op::Tan,
                },
                a,
            )
        }
        22 => b.bin(Op::Step, y, x),
        _ => {
            let zero = b.konst(0.0);
            b.smoothstep(zero, y, x)
        }
    }
}

fn lower_math(b: &mut IrBuilder, p: &ParamRefs, l: &L<u32>) -> Result<(), Diagnostic> {
    let x = comps_or(b, l, p, 0, "a");
    let y = comps_or(b, l, p, 1, "b");
    let out = [0, 1, 2, 3].map(|k| math_op(b, l.cfg, x[k], y[k]));
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.map_range

const MAP_CURVES: &[(&str, &str)] = &[
    ("linear", "Linear"),
    ("smooth", "Smooth (smoothstep)"),
    ("ease_in", "Ease in (quadratic)"),
    ("ease_out", "Ease out (quadratic)"),
];

const IN_ONLY: &[PortDescriptor] = &[lifted_port("in", "In", TypeClass::Elem, true)];

const MAP_PARAMS: &[ParamDescriptor] = &[
    vparam("in_min", "In min", 0.0, "Input value mapped to `out_min`."),
    vparam("in_max", "In max", 1.0, "Input value mapped to `out_max`."),
    vparam("out_min", "Out min", 0.0, "Output at `in_min`."),
    vparam("out_max", "Out max", 1.0, "Output at `in_max`."),
    boolean(
        "clamp",
        "Clamp",
        true,
        true,
        "Clamp to the output range (curves always clamp).",
    ),
    enumeration(
        "curve",
        "Curve",
        MAP_CURVES,
        0,
        false,
        "Shape of the mapping between the ranges (structural).",
    ),
];

static MAP_DESC: NodeDescriptor = ctl(
    MAP_RANGE,
    "Map range",
    "Maps `[in_min, in_max]` onto `[out_min, out_max]` with an optional curve and clamp.",
    IN_ONLY,
    LIFTED_OUT,
    MAP_PARAMS,
);

fn lower_map(b: &mut IrBuilder, p: &ParamRefs, l: &L<u32>) -> Result<(), Diagnostic> {
    let x = comps(b, l, 0);
    let i0 = pv(b, p, "in_min");
    let i1 = pv(b, p, "in_max");
    let o0 = pv(b, p, "out_min");
    let o1 = pv(b, p, "out_max");
    let clamp = pv(b, p, "clamp");
    // Uniform reciprocal: the per-pixel work is a multiply.
    let span = b.sub(i1, i0);
    let one = b.konst(1.0);
    let inv = b.div(one, span);
    let orange = b.sub(o1, o0);
    let out = x.map(|v| {
        let t = b.sub(v, i0);
        let t = b.mul(t, inv);
        let t = match l.cfg {
            0 => {
                let c = b.saturate(t);
                b.mix(t, c, clamp)
            }
            1 => {
                let zero = b.konst(0.0);
                b.smoothstep(zero, one, t)
            }
            2 => {
                let c = b.saturate(t);
                b.mul(c, c)
            }
            _ => {
                let c = b.saturate(t);
                let u = b.sub(one, c);
                let u = b.mul(u, u);
                b.sub(one, u)
            }
        };
        b.tri(Op::Fma, t, orange, o0)
    });
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.clamp

const CLAMP_PARAMS: &[ParamDescriptor] = &[
    vparam("min", "Min", 0.0, "Lower bound."),
    vparam("max", "Max", 1.0, "Upper bound."),
];

static CLAMP_DESC: NodeDescriptor = ctl(
    CLAMP,
    "Clamp",
    "Clamps each component to `[min, max]`.",
    IN_ONLY,
    LIFTED_OUT,
    CLAMP_PARAMS,
);

fn lower_clamp(b: &mut IrBuilder, p: &ParamRefs, l: &L<()>) -> Result<(), Diagnostic> {
    let x = comps(b, l, 0);
    let lo = pv(b, p, "min");
    let hi = pv(b, p, "max");
    let out = x.map(|v| b.tri(Op::Clamp, v, lo, hi));
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.mix

const MIX_IN: &[PortDescriptor] = &[
    lifted_port("a", "A", TypeClass::Elem, false),
    lifted_port("b", "B", TypeClass::Elem, false),
    lifted_port("t", "T", TypeClass::Elem, false),
];

const MIX_PARAMS: &[ParamDescriptor] = &[
    vparam("a", "A", 0.0, "Value of A when its input is not connected."),
    vparam("b", "B", 1.0, "Value of B when its input is not connected."),
    float(
        "t",
        "T",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Mix amount when T is not connected (0 = A, 1 = B).",
    ),
];

static MIX_DESC: NodeDescriptor = ctl(
    MIX,
    "Mix",
    "Linear interpolation `a + (b − a)·t`, component-wise.",
    MIX_IN,
    LIFTED_OUT,
    MIX_PARAMS,
);

fn lower_mix(b: &mut IrBuilder, p: &ParamRefs, l: &L<()>) -> Result<(), Diagnostic> {
    let x = comps_or(b, l, p, 0, "a");
    let y = comps_or(b, l, p, 1, "b");
    let t = comps_or(b, l, p, 2, "t");
    let out = [0, 1, 2, 3].map(|k| b.mix(x[k], y[k], t[k]));
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.curve

const CURVE_SHAPES: &[(&str, &str)] = &[
    ("custom", "Custom (5 points)"),
    ("ease_in", "Ease in"),
    ("ease_out", "Ease out"),
    ("s_curve", "S-curve"),
    ("gamma", "Gamma"),
];

const CURVE_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "shape",
        "Shape",
        CURVE_SHAPES,
        0,
        false,
        "Curve shape (structural).",
    ),
    float(
        "y0",
        "y(0)",
        -4.0,
        4.0,
        0.0,
        Unit::None,
        "Custom curve at x = 0.",
    ),
    float(
        "y1",
        "y(¼)",
        -4.0,
        4.0,
        0.25,
        Unit::None,
        "Custom curve at x = ¼.",
    ),
    float(
        "y2",
        "y(½)",
        -4.0,
        4.0,
        0.5,
        Unit::None,
        "Custom curve at x = ½.",
    ),
    float(
        "y3",
        "y(¾)",
        -4.0,
        4.0,
        0.75,
        Unit::None,
        "Custom curve at x = ¾.",
    ),
    float(
        "y4",
        "y(1)",
        -4.0,
        4.0,
        1.0,
        Unit::None,
        "Custom curve at x = 1.",
    ),
    float(
        "gamma",
        "Gamma",
        0.05,
        20.0,
        2.2,
        Unit::None,
        "Exponent of the gamma shape.",
    ),
];

static CURVE_DESC: NodeDescriptor = ctl(
    CURVE,
    "Curve",
    "Transfer curve over `[0, 1]` (input clamped): a custom five-point piecewise-linear curve \
     or a preset (ease in/out, S-curve, gamma).",
    IN_ONLY,
    LIFTED_OUT,
    CURVE_PARAMS,
);

fn lower_curve(b: &mut IrBuilder, p: &ParamRefs, l: &L<u32>) -> Result<(), Diagnostic> {
    let x = comps(b, l, 0);
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let ys = ["y0", "y1", "y2", "y3", "y4"].map(|k| pv(b, p, k));
    let gamma = pv(b, p, "gamma");
    let out = x.map(|v| {
        let t = b.saturate(v);
        match l.cfg {
            0 => {
                // Tent weights over 5 knots at x = k/4 (continuous, no select).
                let four = b.konst(4.0);
                let s = b.mul(t, four);
                let mut acc = zero;
                for (k, y) in ys.iter().enumerate() {
                    let kf = b.konst(k as f32);
                    let d = b.sub(s, kf);
                    let d = b.un(Op::Abs, d);
                    let w = b.sub(one, d);
                    let w = b.max(w, zero);
                    acc = b.tri(Op::Fma, *y, w, acc);
                }
                acc
            }
            1 => b.mul(t, t),
            2 => {
                let u = b.sub(one, t);
                let u = b.mul(u, u);
                b.sub(one, u)
            }
            3 => b.smoothstep(zero, one, t),
            _ => b.bin(Op::Pow, t, gamma),
        }
    });
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.compare

const COMPARE_OPS: &[(&str, &str)] = &[
    ("lt", "a < b"),
    ("le", "a ≤ b"),
    ("eq", "|a − b| ≤ ε"),
    ("ge", "a ≥ b"),
    ("gt", "a > b"),
    ("ne", "|a − b| > ε"),
];

const COMPARE_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "op",
        "Operation",
        COMPARE_OPS,
        0,
        false,
        "Comparison (structural).",
    ),
    float(
        "epsilon",
        "Epsilon",
        0.0,
        1.0,
        1.0e-4,
        Unit::None,
        "Tolerance of `eq` / `ne`.",
    ),
    vparam("a", "A", 0.0, "Value of A when its input is not connected."),
    vparam("b", "B", 0.5, "Value of B when its input is not connected."),
];

static COMPARE_DESC: NodeDescriptor = ctl(
    COMPARE,
    "Compare",
    "Component-wise comparison, 1 when true and 0 when false (a Bool at control rate, a 0/1 \
     field per pixel).",
    AB_IN,
    LIFTED_OUT,
    COMPARE_PARAMS,
);

fn lower_compare(b: &mut IrBuilder, p: &ParamRefs, l: &L<u32>) -> Result<(), Diagnostic> {
    let x = comps_or(b, l, p, 0, "a");
    let y = comps_or(b, l, p, 1, "b");
    let eps = pv(b, p, "epsilon");
    let one = b.konst(1.0);
    let out = [0, 1, 2, 3].map(|k| match l.cfg {
        0 => b.bin(Op::Lt, x[k], y[k]),
        1 => b.bin(Op::Step, x[k], y[k]),
        3 => b.bin(Op::Step, y[k], x[k]),
        4 => b.bin(Op::Lt, y[k], x[k]),
        _ => {
            let d = b.sub(x[k], y[k]);
            let d = b.un(Op::Abs, d);
            let eq = b.bin(Op::Step, d, eps);
            if l.cfg == 2 { eq } else { b.sub(one, eq) }
        }
    });
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.select

const SELECT_IN: &[PortDescriptor] = &[
    lifted_port("cond", "Condition", TypeClass::Elem, false),
    lifted_port("a", "If true", TypeClass::Elem, false),
    lifted_port("b", "If false", TypeClass::Elem, false),
];

const SELECT_PARAMS: &[ParamDescriptor] = &[
    vparam(
        "cond",
        "Condition",
        0.0,
        "Condition when its input is not connected (true above 0.5).",
    ),
    vparam(
        "a",
        "If true",
        1.0,
        "Value when true and A is not connected.",
    ),
    vparam(
        "b",
        "If false",
        0.0,
        "Value when false and B is not connected.",
    ),
];

static SELECT_DESC: NodeDescriptor = ctl(
    SELECT,
    "Select",
    "Component-wise `cond > 0.5 ? a : b`.",
    SELECT_IN,
    LIFTED_OUT,
    SELECT_PARAMS,
);

fn lower_select(b: &mut IrBuilder, p: &ParamRefs, l: &L<()>) -> Result<(), Diagnostic> {
    let c = comps_or(b, l, p, 0, "cond");
    let x = comps_or(b, l, p, 1, "a");
    let y = comps_or(b, l, p, 2, "b");
    let out = [0, 1, 2, 3].map(|k| b.select(c[k], x[k], y[k]));
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// ctl.quantize

const QUANT_MODES: &[(&str, &str)] = &[("round", "Round"), ("floor", "Floor"), ("ceil", "Ceil")];

const QUANT_PARAMS: &[ParamDescriptor] = &[
    float(
        "step",
        "Step",
        0.0,
        1.0e6,
        0.25,
        Unit::None,
        "Quantisation step (0 = pass through).",
    ),
    enumeration(
        "mode",
        "Mode",
        QUANT_MODES,
        0,
        false,
        "Rounding direction (structural).",
    ),
];

static QUANT_DESC: NodeDescriptor = ctl(
    QUANTIZE,
    "Quantize",
    "Snaps each component to a multiple of `step` (round, floor or ceil).",
    IN_ONLY,
    LIFTED_OUT,
    QUANT_PARAMS,
);

fn lower_quantize(b: &mut IrBuilder, p: &ParamRefs, l: &L<u32>) -> Result<(), Diagnostic> {
    let x = comps(b, l, 0);
    let step = pv(b, p, "step");
    let zero = b.konst(0.0);
    let half = b.konst(0.5);
    let h = b.mul(step, half);
    let pass = b.bin(Op::Step, step, zero);
    // Precision contract: the snap is a discontinuity, so it is taken from the exact `Mod`
    // (canonical remainder, independent of how a backend rounds `v / step`), never from
    // `floor(v · (1 / step))`: a GPU reciprocal 2 ULP off would move values that sit exactly
    // on a multiple to the neighbouring one.
    let out = x.map(|v| {
        let q = match l.cfg {
            // floor: v − (v mod step).
            1 => {
                let r = b.bin(Op::Mod, v, step);
                b.sub(v, r)
            }
            // ceil: v + (−v mod step).
            2 => {
                let nv = b.un(Op::Neg, v);
                let r = b.bin(Op::Mod, nv, step);
                b.add(v, r)
            }
            // round half away from zero: sign(v) · floor_step(|v| + step / 2).
            _ => {
                let a = b.un(Op::Abs, v);
                let a = b.add(a, h);
                let r = b.bin(Op::Mod, a, step);
                let m = b.sub(a, r);
                let s = b.un(Op::Sign, v);
                b.mul(m, s)
            }
        };
        b.select(pass, v, q)
    });
    emit_value(b, out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Control-only nodes (plain Rust control parts).

/// A control node evaluated by a plain function of its inputs and params.
pub(crate) struct Fn4<C: Send + 'static> {
    cfg: C,
    f: fn(&C, &[[f32; 4]], &EvalCtx<'_>, &mut [[f32; 4]]),
}

impl<C: Send + 'static> ControlNode for Fn4<C> {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        (self.f)(&self.cfg, io.inputs, cx, io.outputs);
        for o in io.outputs.iter_mut() {
            *o = o.map(|v| if v.is_finite() { v } else { 0.0 });
        }
        Ok(())
    }
}

pub(crate) fn fn4<C: Send + 'static>(
    cfg: C,
    f: fn(&C, &[[f32; 4]], &EvalCtx<'_>, &mut [[f32; 4]]),
) -> BuiltNode {
    BuiltNode::Control(Box::new(Fn4 { cfg, f }))
}

pub(crate) fn input(inputs: &[[f32; 4]], k: usize) -> [f32; 4] {
    inputs.get(k).copied().unwrap_or([0.0; 4])
}

pub(crate) fn set_out(out: &mut [[f32; 4]], k: usize, v: [f32; 4]) {
    if let Some(o) = out.get_mut(k) {
        *o = v;
    }
}

/// Param offset by key (0 if absent; the compiler guarantees the layout).
fn off(p: &ParamRefs, key: &str) -> usize {
    p.offset(key).unwrap_or(0) as usize
}

// ctl.logic ------------------------------------------------------------------------------------

const LOGIC_OPS: &[(&str, &str)] = &[
    ("and", "a and b"),
    ("or", "a or b"),
    ("xor", "a xor b"),
    ("not", "not a"),
    ("nand", "not (a and b)"),
];

const LOGIC_IN: &[PortDescriptor] = &[
    port("a", "A", PortType::Bool, false),
    port("b", "B", PortType::Bool, false),
];
const BOOL_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Bool, false)];

static LOGIC_DESC: NodeDescriptor = ctl(
    LOGIC,
    "Logic",
    "Boolean logic on control values (true above 0.5; unconnected inputs are false).",
    LOGIC_IN,
    BOOL_OUT,
    &[enumeration(
        "op",
        "Operation",
        LOGIC_OPS,
        0,
        true,
        "Logic operation.",
    )],
);

fn eval_logic(op: &usize, i: &[[f32; 4]], cx: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let a = input(i, 0)[0] > 0.5;
    let b = input(i, 1)[0] > 0.5;
    let r = match cx.params.f32(*op) as u32 {
        0 => a && b,
        1 => a || b,
        2 => a ^ b,
        3 => !a,
        _ => !(a && b),
    };
    set_out(o, 0, [f32::from(u8::from(r)), 0.0, 0.0, 0.0]);
}

// ctl.color_compose / ctl.color_split ------------------------------------------------------------

const SPACES: &[(&str, &str)] = &[
    ("hsv", "HSV (hue in turns)"),
    ("oklch", "OKLCh (L, chroma, hue in turns)"),
    ("rgbw", "RGBW"),
    ("kelvin", "Kelvin (temperature, intensity)"),
];

const COMPOSE_IN: &[PortDescriptor] = &[
    port("c1", "H / L / R / Kelvin", PortType::Scalar, false),
    port("c2", "S / C / G / Intensity", PortType::Scalar, false),
    port("c3", "V / H / B", PortType::Scalar, false),
    port("c4", "W", PortType::Scalar, false),
];
const COLOR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Color, false)];

const COMPOSE_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "space",
        "Space",
        SPACES,
        0,
        true,
        "Colour space of the inputs.",
    ),
    vparam("c1", "Component 1", 0.0, "Component 1 when not connected."),
    vparam("c2", "Component 2", 1.0, "Component 2 when not connected."),
    vparam("c3", "Component 3", 1.0, "Component 3 when not connected."),
    vparam("c4", "Component 4", 0.0, "W when not connected."),
];

static COMPOSE_DESC: NodeDescriptor = ctl(
    COLOR_COMPOSE,
    "Colour compose",
    "Builds a colour from components: HSV, OKLCh, RGBW or a black-body temperature in kelvin \
     (component 1, 1000–40 000 K) at an intensity (component 2). Component 4 is W.",
    COMPOSE_IN,
    COLOR_OUT,
    COMPOSE_PARAMS,
);

/// Linear-sRGB colour of a black body at `kelvin` (Tanner Helland's fit, linearised), with
/// luma normalised to 1.
#[must_use]
pub fn kelvin_rgb(kelvin: f32) -> [f32; 3] {
    let t = (kelvin.clamp(1000.0, 40_000.0)) / 100.0;
    let r = if t <= 66.0 {
        255.0
    } else {
        329.698_73 * (t - 60.0).powf(-0.133_204_76)
    };
    let g = if t <= 66.0 {
        99.470_8 * t.ln() - 161.119_57
    } else {
        288.122_16 * (t - 60.0).powf(-0.075_514_85)
    };
    let b = if t >= 66.0 {
        255.0
    } else if t <= 19.0 {
        0.0
    } else {
        138.517_73 * (t - 10.0).ln() - 305.044_8
    };
    let lin = |v: f32| {
        let s = (v / 255.0).clamp(0.0, 1.0);
        if s <= 0.040_45 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let c = [lin(r), lin(g), lin(b)];
    let y = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if y > 0.0 { c.map(|v| v / y) } else { c }
}

/// OKLCh (hue in turns) → linear sRGB.
#[must_use]
pub fn oklch_rgb(l: f32, c: f32, h: f32) -> [f32; 3] {
    let (s, co) = (std::f32::consts::TAU * h).sin_cos();
    let (a, bb) = (c * co, c * s);
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * bb;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * bb;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * bb;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

/// Linear sRGB → OKLCh (hue in turns, `[0, 1)`).
#[must_use]
pub fn rgb_oklch(c: [f32; 3]) -> [f32; 3] {
    let l = 0.412_221_46 * c[0] + 0.536_332_55 * c[1] + 0.051_445_995 * c[2];
    let m = 0.211_903_5 * c[0] + 0.680_699_5 * c[1] + 0.107_396_96 * c[2];
    let s = 0.088_302_46 * c[0] + 0.281_718_85 * c[1] + 0.629_978_7 * c[2];
    let (l, m, s) = (l.max(0.0).cbrt(), m.max(0.0).cbrt(), s.max(0.0).cbrt());
    let ll = 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s;
    let a = 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s;
    let bb = 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s;
    let h = bb.atan2(a) / std::f32::consts::TAU;
    [ll, a.hypot(bb), h - h.floor()]
}

/// Linear RGB → HSV (hue in turns).
#[must_use]
pub fn rgb_hsv(c: [f32; 3]) -> [f32; 3] {
    let v = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    let ch = v - mn;
    let s = if v > 0.0 { ch / v } else { 0.0 };
    if ch <= 0.0 {
        return [0.0, s, v];
    }
    let h6 = if v == c[0] {
        (c[1] - c[2]) / ch
    } else if v == c[1] {
        2.0 + (c[2] - c[0]) / ch
    } else {
        4.0 + (c[0] - c[1]) / ch
    };
    let h = h6 / 6.0;
    [h - h.floor(), s, v]
}

fn compose_inputs(c: &[usize; 5], i: &[[f32; 4]], cx: &EvalCtx<'_>, connected: u8) -> [f32; 4] {
    std::array::from_fn(|k| {
        if connected & (1 << k) != 0 {
            input(i, k)[0]
        } else {
            cx.params.f32(c[k + 1])
        }
    })
}

#[derive(Copy, Clone, Debug)]
struct ComposeCfg {
    offs: [usize; 5],
    connected: u8,
}

fn eval_compose(c: &ComposeCfg, i: &[[f32; 4]], cx: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let v = compose_inputs(&c.offs, i, cx, c.connected);
    let rgb = match cx.params.f32(c.offs[0]) as u32 {
        0 => [0, 1, 2].map(|k| math::hsv2rgb(v[0], v[1], v[2], k)),
        1 => oklch_rgb(v[0], v[1], v[2]),
        2 => [v[0], v[1], v[2]],
        _ => kelvin_rgb(v[0]).map(|x| x * v[1]),
    };
    set_out(o, 0, [rgb[0], rgb[1], rgb[2], v[3]]);
}

fn connected_mask(req: &BuildRequest<'_>) -> u8 {
    req.inputs
        .iter()
        .enumerate()
        .take(8)
        .fold(0u8, |m, (k, t)| if t.is_some() { m | (1 << k) } else { m })
}

const SPLIT_IN: &[PortDescriptor] = &[port("in", "In", PortType::Color, true)];
const SPLIT_OUT: &[PortDescriptor] = &[
    port("c1", "H / L / R", PortType::Scalar, false),
    port("c2", "S / C / G", PortType::Scalar, false),
    port("c3", "V / H / B", PortType::Scalar, false),
    port("c4", "W", PortType::Scalar, false),
];

static SPLIT_DESC: NodeDescriptor = ctl(
    COLOR_SPLIT,
    "Colour split",
    "Splits a colour into HSV, OKLCh or RGBW components (kelvin space outputs RGBW).",
    SPLIT_IN,
    SPLIT_OUT,
    &[enumeration(
        "space",
        "Space",
        SPACES,
        0,
        true,
        "Colour space of the outputs.",
    )],
);

fn eval_split(space: &usize, i: &[[f32; 4]], cx: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let c = input(i, 0);
    let rgb = [c[0], c[1], c[2]];
    let v = match cx.params.f32(*space) as u32 {
        0 => rgb_hsv(rgb),
        1 => rgb_oklch(rgb),
        _ => rgb,
    };
    for (k, x) in [v[0], v[1], v[2], c[3]].into_iter().enumerate() {
        set_out(o, k, [x, 0.0, 0.0, 0.0]);
    }
}

// ctl.palette ----------------------------------------------------------------------------------

const PAL_MODES: &[(&str, &str)] = &[
    ("linear", "Linear"),
    ("step", "Step"),
    ("oklab", "OKLab (perceptual)"),
];

const PAL_IN: &[PortDescriptor] = &[port("t", "Position", PortType::Scalar, false)];

const PALETTE_PARAMS: &[ParamDescriptor] = &[
    PAL_STOPS,
    PAL_1,
    PAL_2,
    PAL_3,
    PAL_4,
    float(
        "t",
        "Position",
        -1.0e6,
        1.0e6,
        0.0,
        Unit::None,
        "Position when the input is not connected.",
    ),
    enumeration(
        "interpolation",
        "Interpolation",
        PAL_MODES,
        0,
        true,
        "Between stops: linear RGB, hard steps, or perceptual OKLab.",
    ),
    boolean(
        "cyclic",
        "Cyclic",
        true,
        true,
        "Wrap from the last colour back to the first.",
    ),
];

static PALETTE_DESC: NodeDescriptor = ctl(
    PALETTE,
    "Palette",
    "Looks up a colour in the palette at position `t` (cyclic: one cycle per unit).",
    PAL_IN,
    COLOR_OUT,
    PALETTE_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct PaletteCfg {
    stops: usize,
    colors: [usize; 4],
    t: usize,
    interp: usize,
    cyclic: usize,
    connected: bool,
}

fn eval_palette(c: &PaletteCfg, i: &[[f32; 4]], cx: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let n = c.stops.clamp(2, 4);
    let t = if c.connected {
        input(i, 0)[0]
    } else {
        cx.params.f32(c.t)
    };
    let t = if t.is_finite() { t } else { 0.0 };
    let cyclic = cx.params.f32(c.cyclic) > 0.5;
    let x = if cyclic {
        (t - t.floor()) * n as f32
    } else {
        t.clamp(0.0, 1.0) * (n - 1) as f32
    };
    let k0 = (x.floor() as usize).min(n - 1);
    let k1 = if cyclic {
        (k0 + 1) % n
    } else {
        (k0 + 1).min(n - 1)
    };
    let f = x - x.floor();
    let col = |k: usize| cx.params.vec4(c.colors[k]);
    let (a, b) = (col(k0), col(k1));
    let out = match cx.params.f32(c.interp) as u32 {
        1 => a,
        2 => {
            let la = rgb_oklab(a);
            let lb = rgb_oklab(b);
            let l: [f32; 3] = std::array::from_fn(|k| la[k] + (lb[k] - la[k]) * f);
            let rgb = oklch_from_lab(l);
            [rgb[0], rgb[1], rgb[2], a[3] + (b[3] - a[3]) * f]
        }
        _ => std::array::from_fn(|k| a[k] + (b[k] - a[k]) * f),
    };
    set_out(o, 0, out);
}

fn rgb_oklab(c: [f32; 4]) -> [f32; 3] {
    let [l, ch, h] = rgb_oklch([c[0], c[1], c[2]]);
    let (s, co) = (std::f32::consts::TAU * h).sin_cos();
    [l, ch * co, ch * s]
}

fn oklch_from_lab(l: [f32; 3]) -> [f32; 3] {
    let c = l[1].hypot(l[2]);
    let h = l[2].atan2(l[1]) / std::f32::consts::TAU;
    oklch_rgb(l[0], c, h - h.floor())
}

// ctl.vec_compose / ctl.vec_split ---------------------------------------------------------------

const VEC_IN: &[PortDescriptor] = &[
    port("x", "X", PortType::Scalar, false),
    port("y", "Y", PortType::Scalar, false),
    port("z", "Z", PortType::Scalar, false),
];
const VEC_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Vec3, false)];

const VEC_PARAMS: &[ParamDescriptor] = &[
    vparam("x", "X", 0.0, "X when not connected."),
    vparam("y", "Y", 0.0, "Y when not connected."),
    vparam("z", "Z", 0.0, "Z when not connected."),
];

static VEC_COMPOSE_DESC: NodeDescriptor = ctl(
    VEC_COMPOSE,
    "Vector compose",
    "Builds a Vec3 from three scalars.",
    VEC_IN,
    VEC_OUT,
    VEC_PARAMS,
);

fn eval_vec_compose(c: &([usize; 3], u8), i: &[[f32; 4]], cx: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let v: [f32; 3] = std::array::from_fn(|k| {
        if c.1 & (1 << k) != 0 {
            input(i, k)[0]
        } else {
            cx.params.f32(c.0[k])
        }
    });
    set_out(o, 0, [v[0], v[1], v[2], 0.0]);
}

const VSPLIT_IN: &[PortDescriptor] = &[port("in", "In", PortType::Vec3, true)];
const VSPLIT_OUT: &[PortDescriptor] = &[
    port("x", "X", PortType::Scalar, false),
    port("y", "Y", PortType::Scalar, false),
    port("z", "Z", PortType::Scalar, false),
];

static VEC_SPLIT_DESC: NodeDescriptor = ctl(
    VEC_SPLIT,
    "Vector split",
    "Splits a Vec3 into scalars.",
    VSPLIT_IN,
    VSPLIT_OUT,
    &[],
);

fn eval_vec_split(_: &(), i: &[[f32; 4]], _: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let v = input(i, 0);
    for (k, x) in v.iter().take(3).enumerate() {
        set_out(o, k, [*x, 0.0, 0.0, 0.0]);
    }
}

// ---------------------------------------------------------------------------------------------
// Stateful control nodes.

/// State of the stateful control nodes of this module.
#[derive(Debug, Default)]
pub struct CtlState {
    /// Current value (slew output, random value, edge detector level).
    pub value: [f32; 4],
    /// Phase / time accumulator (noise time, random draws).
    pub time: f64,
    /// Draw counter (random) or hysteresis state (edge).
    pub counter: u64,
    /// False until the first evaluation.
    pub init: bool,
}

impl NodeState for CtlState {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn new_ctl_state() -> Box<dyn NodeState> {
    Box::new(CtlState::default())
}

pub(crate) fn ctl_state(ty: &str) -> StateDesc {
    StateDesc {
        fingerprint: fingerprint(ty, 1),
        cpu: Some(new_ctl_state),
        per_pixel_elems: 0,
        reset_on_launch: true,
    }
}

/// A control node with [`CtlState`].
pub(crate) struct Stateful<C: Send + 'static> {
    cfg: C,
    f: fn(&C, &[[f32; 4]], &EvalCtx<'_>, &mut CtlState, &mut [[f32; 4]]),
}

impl<C: Send + 'static> ControlNode for Stateful<C> {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let mut scratch = CtlState::default();
        let st = match state.and_then(|s| s.as_any_mut().downcast_mut::<CtlState>()) {
            Some(s) => s,
            None => &mut scratch,
        };
        (self.f)(&self.cfg, io.inputs, cx, st, io.outputs);
        for o in io.outputs.iter_mut() {
            *o = o.map(|v| if v.is_finite() { v } else { 0.0 });
        }
        Ok(())
    }
}

pub(crate) fn stateful<C: Send + 'static>(
    cfg: C,
    f: fn(&C, &[[f32; 4]], &EvalCtx<'_>, &mut CtlState, &mut [[f32; 4]]),
) -> BuiltNode {
    BuiltNode::Control(Box::new(Stateful { cfg, f }))
}

// ctl.slew ---------------------------------------------------------------------------------------

const SLEW_MODES: &[(&str, &str)] = &[
    ("linear", "Linear (units per second)"),
    ("exp", "Exponential (time constant)"),
];

const SLEW_IN: &[PortDescriptor] = &[port("in", "In", PortType::Scalar, true)];
const SCALAR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Scalar, false)];

const SLEW_PARAMS: &[ParamDescriptor] = &[
    float(
        "rise",
        "Rise",
        0.0,
        60.0,
        0.1,
        Unit::Seconds,
        "Linear: seconds per unit of increase. Exponential: time constant of increases.",
    ),
    float(
        "fall",
        "Fall",
        0.0,
        60.0,
        0.1,
        Unit::Seconds,
        "Linear: seconds per unit of decrease. Exponential: time constant of decreases.",
    ),
    enumeration("mode", "Mode", SLEW_MODES, 0, true, "Slew law."),
];

static SLEW_DESC: NodeDescriptor = ctl(
    SLEW,
    "Slew",
    "Limits how fast a value moves, with separate rise and fall times (0 = instant).",
    SLEW_IN,
    SCALAR_OUT,
    SLEW_PARAMS,
);

/// One slew step from `cur` towards `target` over `dt` seconds.
#[must_use]
pub fn slew_step(cur: f32, target: f32, dt: f32, rise: f32, fall: f32, exp: bool) -> f32 {
    let up = target > cur;
    let tc = if up { rise } else { fall };
    if tc.is_nan() || tc <= 0.0 || dt <= 0.0 {
        return if tc > 0.0 { cur } else { target };
    }
    if exp {
        cur + (target - cur) * (1.0 - (-dt / tc).exp())
    } else {
        let max = dt / tc;
        cur + (target - cur).clamp(-max, max)
    }
}

fn eval_slew(
    c: &[usize; 3],
    i: &[[f32; 4]],
    cx: &EvalCtx<'_>,
    st: &mut CtlState,
    o: &mut [[f32; 4]],
) {
    let target = input(i, 0)[0];
    let target = if target.is_finite() { target } else { 0.0 };
    if !st.init {
        st.value[0] = target;
        st.init = true;
    } else {
        st.value[0] = slew_step(
            st.value[0],
            target,
            cx.fx.time.dt,
            cx.params.f32(c[0]),
            cx.params.f32(c[1]),
            cx.params.f32(c[2]) > 0.5,
        );
    }
    set_out(o, 0, [st.value[0], 0.0, 0.0, 0.0]);
}

// ctl.random -------------------------------------------------------------------------------------

const DISTS: &[(&str, &str)] = &[("uniform", "Uniform"), ("gauss", "Gaussian")];

const RANDOM_IN: &[PortDescriptor] = &[port("trigger", "Trigger", PortType::Trigger, false)];

const RANDOM_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "distribution",
        "Distribution",
        DISTS,
        0,
        true,
        "Distribution of draws.",
    ),
    vparam(
        "min",
        "Min",
        0.0,
        "Uniform: lower bound. Gaussian: mean − 3σ.",
    ),
    vparam(
        "max",
        "Max",
        1.0,
        "Uniform: upper bound. Gaussian: mean + 3σ (clamped).",
    ),
    float(
        "rate",
        "Rate",
        0.0,
        1000.0,
        0.0,
        Unit::Hz,
        "Draws per second when no trigger is connected (0 = once per launch).",
    ),
    seed(),
];

static RANDOM_DESC: NodeDescriptor = ctl(
    RANDOM,
    "Random",
    "A new random value on every trigger (or at a fixed rate), deterministic per seed and \
     draw count.",
    RANDOM_IN,
    SCALAR_OUT,
    RANDOM_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct RandomCfg {
    dist: usize,
    min: usize,
    max: usize,
    rate: usize,
    seed: usize,
    triggered: bool,
}

/// Deterministic draw `n` of `seed`: uniform in `[0, 1)` or a clamped standard normal
/// mapped to `[0, 1]` (±3σ).
#[must_use]
pub fn draw(seed: u32, n: u64, gauss: bool) -> f32 {
    let h1 = math::pcg(seed ^ math::pcg(n as u32 ^ math::pcg((n >> 32) as u32)));
    let u1 = math::unit(h1);
    if !gauss {
        return u1;
    }
    let u2 = math::unit(math::pcg(h1 ^ 0x68e3_1da4));
    let r = (-2.0 * (1.0 - u1).max(1.0e-12).ln()).sqrt();
    let z = r * (std::f32::consts::TAU * u2).cos();
    (z / 6.0 + 0.5).clamp(0.0, 1.0)
}

fn eval_random(
    c: &RandomCfg,
    i: &[[f32; 4]],
    cx: &EvalCtx<'_>,
    st: &mut CtlState,
    o: &mut [[f32; 4]],
) {
    let p = cx.params;
    let seed = seed_f32(cx.seed, p.f32(c.seed)) as u32;
    let gauss = p.f32(c.dist) > 0.5;
    let fire = if c.triggered {
        input(i, 0)[0] >= 1.0
    } else {
        let rate = f64::from(p.f32(c.rate).max(0.0));
        let before = st.time.floor();
        st.time += rate * f64::from(cx.fx.time.dt.max(0.0));
        if !st.time.is_finite() {
            st.time = 0.0;
        }
        st.time.floor() > before
    };
    if !st.init || fire {
        st.value[0] = draw(seed, st.counter, gauss);
        st.counter = st.counter.wrapping_add(1);
        st.init = true;
    }
    let (lo, hi) = (p.f32(c.min), p.f32(c.max));
    set_out(o, 0, [lo + (hi - lo) * st.value[0], 0.0, 0.0, 0.0]);
}

// ctl.noise1d ------------------------------------------------------------------------------------

const NOISE_PARAMS: &[ParamDescriptor] = &[
    float(
        "rate",
        "Rate",
        0.0,
        100.0,
        1.0,
        Unit::Hz,
        "Noise features per second.",
    ),
    ParamDescriptor {
        ui: crate::registry::ParamUi::DEFAULT,
        key: "octaves",
        label: "Octaves",
        kind: ParamKind::Int {
            min: 1,
            max: 6,
            default: 2,
        },
        modulatable: true,
        doc: "fBm octaves (each doubles the rate at half the amplitude).",
    },
    vparam("min", "Min", 0.0, "Output at noise 0."),
    vparam("max", "Max", 1.0, "Output at noise 1."),
    seed(),
];

static NOISE_DESC: NodeDescriptor = ctl(
    NOISE1D,
    "Noise 1D",
    "Smooth random motion: fractal gradient noise over time, mapped to [min, max].",
    &[],
    SCALAR_OUT,
    NOISE_PARAMS,
);

/// Period (in noise features) after which the time axis wraps (keeps f32 precision).
const NOISE_WRAP: f64 = math::NOISE_Z_PERIOD as f64;

fn eval_noise(
    c: &[usize; 5],
    _: &[[f32; 4]],
    cx: &EvalCtx<'_>,
    st: &mut CtlState,
    o: &mut [[f32; 4]],
) {
    let p = cx.params;
    let rate = f64::from(p.f32(c[0]).max(0.0));
    st.time = (st.time + rate * f64::from(cx.fx.time.dt.max(0.0))).rem_euclid(NOISE_WRAP);
    if !st.time.is_finite() {
        st.time = 0.0;
    }
    let octaves = (p.f32(c[1]).round() as u32).clamp(1, 6);
    let seed = seed_f32(cx.seed, p.f32(c[4])) as u32;
    let y = ((seed >> 8) & 0xff) as f32 + 0.5;
    let (mut sum, mut norm, mut amp, mut f) = (0.0f32, 0.0f32, 1.0f32, 1.0f32);
    for k in 0..octaves {
        let z = (st.time as f32) * f;
        sum += amp * math::noise3(z, y + 17.0 * k as f32, 0.5);
        norm += amp;
        amp *= 0.5;
        f *= 2.0;
    }
    let n = if norm > 0.0 { sum / norm } else { 0.0 };
    let (lo, hi) = (p.f32(c[2]), p.f32(c[3]));
    set_out(o, 0, [lo + (hi - lo) * n.clamp(0.0, 1.0), 0.0, 0.0, 0.0]);
}

// ctl.edge ---------------------------------------------------------------------------------------

const EDGE_MODES: &[(&str, &str)] = &[
    ("rising", "Rising"),
    ("falling", "Falling"),
    ("both", "Both"),
];

const EDGE_IN: &[PortDescriptor] = &[port("in", "In", PortType::Scalar, true)];
const TRIGGER_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Trigger, false)];

const EDGE_PARAMS: &[ParamDescriptor] = &[
    enumeration("mode", "Edge", EDGE_MODES, 0, true, "Which crossings fire."),
    float(
        "threshold",
        "Threshold",
        -1.0e6,
        1.0e6,
        0.5,
        Unit::None,
        "Crossing level.",
    ),
    float(
        "hysteresis",
        "Hysteresis",
        0.0,
        1.0e6,
        0.05,
        Unit::None,
        "The level must move this far past the threshold to re-arm (total band width).",
    ),
];

static EDGE_DESC: NodeDescriptor = ctl(
    EDGE,
    "Edge",
    "Fires a trigger when the input crosses the threshold (with hysteresis).",
    EDGE_IN,
    TRIGGER_OUT,
    EDGE_PARAMS,
);

/// Schmitt-trigger step: returns `(new_high, rising, falling)`.
#[must_use]
pub fn schmitt(high: bool, x: f32, threshold: f32, hysteresis: f32) -> (bool, bool, bool) {
    let h = 0.5 * hysteresis.max(0.0);
    if !high && x >= threshold + h {
        (true, true, false)
    } else if high && x < threshold - h {
        (false, false, true)
    } else {
        (high, false, false)
    }
}

fn eval_edge(
    c: &[usize; 3],
    i: &[[f32; 4]],
    cx: &EvalCtx<'_>,
    st: &mut CtlState,
    o: &mut [[f32; 4]],
) {
    let p = cx.params;
    let x = input(i, 0)[0];
    let x = if x.is_finite() { x } else { 0.0 };
    let (thr, hys) = (p.f32(c[1]), p.f32(c[2]));
    if !st.init {
        // The first frame establishes the level without firing.
        st.counter = u64::from(x >= thr);
        st.init = true;
        set_out(o, 0, [0.0; 4]);
        return;
    }
    let (high, rise, fall) = schmitt(st.counter == 1, x, thr, hys);
    st.counter = u64::from(high);
    let fire = match p.f32(c[0]) as u32 {
        0 => rise,
        1 => fall,
        _ => rise || fall,
    };
    let v = f32::from(u8::from(fire));
    set_out(o, 0, [v, 0.0, v, 0.0]);
}

// ---------------------------------------------------------------------------------------------

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &MATH_DESC,
            build: |q| lift(q, q.params.index("op"), lower_math),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &MAP_DESC,
            build: |q| lift(q, q.params.index("curve"), lower_map),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CLAMP_DESC,
            build: |q| lift(q, (), lower_clamp),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &MIX_DESC,
            build: |q| lift(q, (), lower_mix),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CURVE_DESC,
            build: |q| lift(q, q.params.index("shape"), lower_curve),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &COMPARE_DESC,
            build: |q| lift(q, q.params.index("op"), lower_compare),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SELECT_DESC,
            build: |q| lift(q, (), lower_select),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &QUANT_DESC,
            build: |q| lift(q, q.params.index("mode"), lower_quantize),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &LOGIC_DESC,
            build: |q| Ok(fn4(off(q.params, "op"), eval_logic)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &COMPOSE_DESC,
            build: |q| {
                let p = q.params;
                let cfg = ComposeCfg {
                    offs: [
                        off(p, "space"),
                        off(p, "c1"),
                        off(p, "c2"),
                        off(p, "c3"),
                        off(p, "c4"),
                    ],
                    connected: connected_mask(q),
                };
                Ok(fn4(cfg, eval_compose))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SPLIT_DESC,
            build: |q| Ok(fn4(off(q.params, "space"), eval_split)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PALETTE_DESC,
            build: |q| {
                let p = q.params;
                let cfg = PaletteCfg {
                    stops: super::common::palette_stops(p) as usize,
                    colors: [
                        off(p, "color_1"),
                        off(p, "color_2"),
                        off(p, "color_3"),
                        off(p, "color_4"),
                    ],
                    t: off(p, "t"),
                    interp: off(p, "interpolation"),
                    cyclic: off(p, "cyclic"),
                    connected: q.inputs.first().copied().flatten().is_some(),
                };
                Ok(fn4(cfg, eval_palette))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &VEC_COMPOSE_DESC,
            build: |q| {
                let p = q.params;
                let offs = [off(p, "x"), off(p, "y"), off(p, "z")];
                Ok(fn4((offs, connected_mask(q)), eval_vec_compose))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &VEC_SPLIT_DESC,
            build: |_| Ok(fn4((), eval_vec_split)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SLEW_DESC,
            build: |q| {
                let p = q.params;
                Ok(stateful(
                    [off(p, "rise"), off(p, "fall"), off(p, "mode")],
                    eval_slew,
                ))
            },
            state: Some(ctl_state(SLEW)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &RANDOM_DESC,
            build: |q| {
                let p = q.params;
                let cfg = RandomCfg {
                    dist: off(p, "distribution"),
                    min: off(p, "min"),
                    max: off(p, "max"),
                    rate: off(p, "rate"),
                    seed: off(p, "seed"),
                    triggered: q.inputs.first().copied().flatten().is_some(),
                };
                Ok(stateful(cfg, eval_random))
            },
            state: Some(ctl_state(RANDOM)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &NOISE_DESC,
            build: |q| {
                let p = q.params;
                Ok(stateful(
                    [
                        off(p, "rate"),
                        off(p, "octaves"),
                        off(p, "min"),
                        off(p, "max"),
                        off(p, "seed"),
                    ],
                    eval_noise,
                ))
            },
            state: Some(ctl_state(NOISE1D)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &EDGE_DESC,
            build: |q| {
                let p = q.params;
                Ok(stateful(
                    [off(p, "mode"), off(p, "threshold"), off(p, "hysteresis")],
                    eval_edge,
                ))
            },
            state: Some(ctl_state(EDGE)),
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slew_linear_and_exponential() {
        assert_eq!(slew_step(0.0, 1.0, 0.1, 1.0, 1.0, false), 0.1);
        assert_eq!(slew_step(1.0, 0.0, 0.1, 1.0, 0.5, false), 0.8);
        assert_eq!(slew_step(0.0, 1.0, 0.1, 0.0, 1.0, false), 1.0);
        let e = slew_step(0.0, 1.0, 0.1, 0.1, 0.1, true);
        assert!((e - (1.0 - (-1.0f32).exp())).abs() < 1e-6);
    }

    #[test]
    fn schmitt_needs_the_band() {
        let (h, r, _) = schmitt(false, 0.52, 0.5, 0.1);
        assert!(!h && !r);
        let (h, r, _) = schmitt(false, 0.56, 0.5, 0.1);
        assert!(h && r);
        let (h, _, f) = schmitt(true, 0.47, 0.5, 0.1);
        assert!(h && !f);
        let (h, _, f) = schmitt(true, 0.44, 0.5, 0.1);
        assert!(!h && f);
    }

    #[test]
    fn draws_are_deterministic_and_bounded() {
        for n in 0..1000 {
            let u = draw(7, n, false);
            let g = draw(7, n, true);
            assert!((0.0..1.0).contains(&u) && (0.0..=1.0).contains(&g));
            assert_eq!(u, draw(7, n, false));
        }
        assert_ne!(draw(7, 0, false), draw(8, 0, false));
    }

    #[test]
    fn colour_space_roundtrips() {
        for c in [[1.0, 0.0, 0.0], [0.2, 0.5, 0.9], [0.7, 0.7, 0.1]] {
            let h = rgb_hsv(c);
            for (k, ck) in c.iter().enumerate() {
                assert!((math::hsv2rgb(h[0], h[1], h[2], k as u32) - ck).abs() < 1e-5);
            }
            let l = rgb_oklch(c);
            let back = oklch_rgb(l[0], l[1], l[2]);
            for (b, ck) in back.iter().zip(c) {
                assert!((b - ck).abs() < 1e-3, "{c:?} {back:?}");
            }
        }
        let w = kelvin_rgb(6500.0);
        assert!(w.iter().all(|v| (v - 1.0).abs() < 0.1), "{w:?}");
        let warm = kelvin_rgb(2700.0);
        assert!(warm[0] > warm[2]);
    }
}
