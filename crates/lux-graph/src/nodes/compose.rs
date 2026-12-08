//! Compositing and selections (02 §15.5, M1): `comp.over`, `comp.crossfade`, `comp.switch`,
//! `comp.mask`, `comp.route`, `comp.alpha`, `comp.layer_stack`, `sel.by_group`,
//! `sel.by_region`, `sel.query`, `sel.union`, `sel.intersect`, `sel.subtract`, `sel.invert`.
//!
//! The compositing nodes are fusible Pixel-IR kernels over `Pointwise` values, so they run on
//! both backends from one lowering. [`blend_ir`] is the IR twin of
//! `lux_render::blend::blend_pixel` (05 §5.3; same formulas, premultiplied, HDR split), used by
//! `comp.layer_stack`. Selections are compile-rate values (folded, 02 §6.6).
//!
//! **Variadic nodes.** `comp.switch` (8 inputs), `comp.route` (4 input/selection pairs) and
//! `comp.layer_stack` (4 layers) have a fixed port capacity: unconnected ports are inert
//! (transparent black / disabled). Document-level dynamic ports (`NodeInstance.dynamic_ports`,
//! M1d-interfaces §3.5) are not in the document model yet; the fixed capacity keeps port keys
//! stable when they arrive (`in_1` … `in_8` stay the first keys).

use std::any::Any;

use lux_core::Diagnostic;
use lux_model::doc::graph::{BlendMode, PortType, PortTypeSpec, TypeClass, VarId};
use lux_stage::doc::SelectionExpr;
use lux_stage::{PixelSet, Range32};

use crate::context::EvalCtx;
use crate::ir::{IrBuilder, Op, Val};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor, ParamKind,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, StateDesc};

use super::common::{
    Def, Kern, boolean, desc, enumeration, fingerprint, float, luma, port, pv, text, var_port,
};

/// `comp.over` type ref.
pub const OVER: &str = "lux.comp.over@1";
/// `comp.crossfade` type ref.
pub const CROSSFADE: &str = "lux.comp.crossfade@1";
/// `comp.switch` type ref.
pub const SWITCH: &str = "lux.comp.switch@1";
/// `comp.mask` type ref.
pub const MASK: &str = "lux.comp.mask@1";
/// `comp.route` type ref.
pub const ROUTE: &str = "lux.comp.route@1";
/// `comp.alpha` type ref.
pub const ALPHA: &str = "lux.comp.alpha@1";
/// `comp.layer_stack` type ref.
pub const LAYER_STACK: &str = "lux.comp.layer_stack@1";
/// `sel.by_group` type ref.
pub const BY_GROUP: &str = "lux.sel.by_group@1";
/// `sel.by_region` type ref.
pub const BY_REGION: &str = "lux.sel.by_region@1";
/// `sel.query` type ref.
pub const QUERY: &str = "lux.sel.query@1";
/// `sel.union` type ref.
pub const UNION: &str = "lux.sel.union@1";
/// `sel.intersect` type ref.
pub const INTERSECT: &str = "lux.sel.intersect@1";
/// `sel.subtract` type ref.
pub const SUBTRACT: &str = "lux.sel.subtract@1";
/// `sel.invert` type ref.
pub const INVERT: &str = "lux.sel.invert@1";

/// Every blend mode in `BlendMode::index()` order (05 §5.3, V14).
pub const ALL_BLEND_MODES: &[(&str, &str)] = &[
    ("normal", "Normal"),
    ("add", "Add"),
    ("multiply", "Multiply"),
    ("screen", "Screen"),
    ("max", "Max (lighten)"),
    ("min", "Min (darken)"),
    ("subtract", "Subtract"),
    ("difference", "Difference"),
    ("overlay", "Overlay"),
    ("soft_light", "Soft light"),
    ("hard_light", "Hard light"),
    ("exclusion", "Exclusion"),
    ("mask", "Mask (luma)"),
    ("inverse_mask", "Inverse mask"),
    ("alpha_mask", "Alpha mask"),
    ("htp", "HTP"),
    ("ltp", "LTP"),
];

const OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Pointwise, false)];

// ---------------------------------------------------------------------------------------------
// Blend modes in IR (twin of lux_render::blend::blend_pixel with gain 1).

fn hdr_split(
    b: &mut IrBuilder,
    s: Val,
    d: Val,
    f: impl Fn(&mut IrBuilder, Val, Val) -> Val,
) -> Val {
    let one = b.konst(1.0);
    let s1 = b.min(s, one);
    let d1 = b.min(d, one);
    let core = f(b, s1, d1);
    let es = b.sub(s, s1);
    let ed = b.sub(d, d1);
    let e = b.max(es, ed);
    b.add(core, e)
}

/// `s ≤ ½ ? 2sd : 1 − 2(1 − s)(1 − d)` (continuous at `s = ½`).
fn hard_light(b: &mut IrBuilder, s: Val, d: Val) -> Val {
    let one = b.konst(1.0);
    let two = b.konst(2.0);
    let half = b.konst(0.5);
    let lo = b.mul(s, d);
    let lo = b.mul(lo, two);
    let x = b.sub(one, s);
    let y = b.sub(one, d);
    let hi = b.mul(x, y);
    let hi = b.mul(hi, two);
    let hi = b.sub(one, hi);
    let is_lo = b.bin(Op::Step, s, half);
    b.select(is_lo, lo, hi)
}

/// W3C soft light (continuous at `s = ½` and `d = ¼`).
fn soft_light(b: &mut IrBuilder, s: Val, d: Val) -> Val {
    let one = b.konst(1.0);
    let two = b.konst(2.0);
    let half = b.konst(0.5);
    let quarter = b.konst(0.25);
    let k16 = b.konst(16.0);
    let k12 = b.konst(12.0);
    let k4 = b.konst(4.0);
    let s2 = b.mul(s, two);
    let a = b.sub(one, s2);
    let dd = b.sub(one, d);
    let lo = b.mul(a, d);
    let lo = b.mul(lo, dd);
    let lo = b.sub(d, lo);
    let p = b.mul(k16, d);
    let p = b.sub(p, k12);
    let p = b.tri(Op::Fma, p, d, k4);
    let poly = b.mul(p, d);
    let sq = b.un(Op::Sqrt, d);
    let small = b.bin(Op::Step, d, quarter);
    let e = b.select(small, poly, sq);
    let s21 = b.sub(s2, one);
    let ed = b.sub(e, d);
    let hi = b.tri(Op::Fma, s21, ed, d);
    let is_lo = b.bin(Op::Step, s, half);
    b.select(is_lo, lo, hi)
}

fn separable(b: &mut IrBuilder, mode: BlendMode, s: Val, d: Val) -> Option<Val> {
    Some(match mode {
        BlendMode::Multiply => b.mul(s, d),
        BlendMode::Screen => hdr_split(b, s, d, |b, s, d| {
            let sd = b.mul(s, d);
            let sum = b.add(s, d);
            b.sub(sum, sd)
        }),
        BlendMode::Max => b.max(s, d),
        BlendMode::Min => b.min(s, d),
        BlendMode::Difference => {
            let x = b.sub(s, d);
            b.un(Op::Abs, x)
        }
        BlendMode::Overlay => hdr_split(b, s, d, |b, s, d| hard_light(b, d, s)),
        BlendMode::SoftLight => hdr_split(b, s, d, soft_light),
        BlendMode::HardLight => hdr_split(b, s, d, hard_light),
        BlendMode::Exclusion => hdr_split(b, s, d, |b, s, d| {
            let sum = b.add(s, d);
            let sd = b.mul(s, d);
            let two = b.konst(2.0);
            let sd2 = b.mul(sd, two);
            b.sub(sum, sd2)
        }),
        _ => return None,
    })
}

/// Blends premultiplied source `s` (pre-opacity) over destination `d` with opacity `o`
/// (05 §5.3, gain 1). Exactly the formulas of `lux_render::blend::blend_pixel`.
pub(crate) fn blend_ir(
    b: &mut IrBuilder,
    mode: BlendMode,
    d: [Val; 5],
    s: [Val; 5],
    o: Val,
) -> [Val; 5] {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let o = b.saturate(o);
    let sa = b.mul(s[4], o);
    let da = d[4];
    let sc: [Val; 4] = [0, 1, 2, 3].map(|c| b.mul(s[c], o));
    let inv_sa = b.sub(one, sa);
    let union = b.tri(Op::Fma, da, inv_sa, sa);
    let over = |b: &mut IrBuilder| -> [Val; 4] {
        [0, 1, 2, 3].map(|c| b.tri(Op::Fma, d[c], inv_sa, sc[c]))
    };
    match mode {
        BlendMode::Add => {
            let c = [0, 1, 2, 3].map(|c| b.add(d[c], sc[c]));
            [c[0], c[1], c[2], c[3], union]
        }
        BlendMode::Subtract => {
            let c = [0, 1, 2, 3].map(|c| {
                let x = b.sub(d[c], sc[c]);
                b.max(x, zero)
            });
            [c[0], c[1], c[2], c[3], da]
        }
        BlendMode::Htp => {
            let c = [0, 1, 2, 3].map(|c| b.max(d[c], sc[c]));
            let a = b.max(da, sa);
            [c[0], c[1], c[2], c[3], a]
        }
        BlendMode::Ltp => {
            let c = over(b);
            let has = b.bin(Op::Lt, zero, sa);
            let mut out = [zero; 5];
            for k in 0..4 {
                out[k] = b.select(has, c[k], d[k]);
            }
            out[4] = b.select(has, union, da);
            out
        }
        BlendMode::Mask | BlendMode::InverseMask | BlendMode::AlphaMask => {
            let m = match mode {
                BlendMode::AlphaMask => b.saturate(s[4]),
                _ => {
                    let l = luma(b, [s[0], s[1], s[2], s[3]]);
                    let l = b.saturate(l);
                    if mode == BlendMode::InverseMask {
                        b.sub(one, l)
                    } else {
                        l
                    }
                }
            };
            let inv_o = b.sub(one, o);
            let f = b.tri(Op::Fma, o, m, inv_o);
            d.map(|v| b.mul(v, f))
        }
        _ => {
            let eps = b.konst(1.0e-6);
            let sa_safe = b.max(sa, eps);
            let da_safe = b.max(da, eps);
            let inv_da = b.sub(one, da);
            let sada = b.mul(sa, da);
            let mut out = [zero; 5];
            for c in 0..4 {
                let ss = b.div(sc[c], sa_safe);
                let ds = b.div(d[c], da_safe);
                out[c] = match separable(b, mode, ss, ds) {
                    Some(bv) => {
                        let t = b.mul(sc[c], inv_da);
                        let t = b.tri(Op::Fma, d[c], inv_sa, t);
                        b.tri(Op::Fma, sada, bv, t)
                    }
                    None => b.tri(Op::Fma, d[c], inv_sa, sc[c]),
                };
            }
            out[4] = union;
            out
        }
    }
}

// ---------------------------------------------------------------------------------------------
// comp.over

const OVER_IN: &[PortDescriptor] = &[
    var_port("fg", "Foreground", TypeClass::Pointwise, true),
    var_port("bg", "Background", TypeClass::Pointwise, false),
];

static OVER_DESC: NodeDescriptor = desc(
    OVER,
    Category::Composite,
    "Over",
    "Porter-Duff `fg over bg` on premultiplied values: `fg + bg · (1 − α_fg)`.",
    OVER_IN,
    OUT,
    &[],
);

fn lower_over(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let fg = b.input_rgbwa(0);
    let bg = b.input_rgbwa(1);
    let one = b.konst(1.0);
    let inv = b.sub(one, fg[4]);
    let out = [0, 1, 2, 3, 4].map(|k| b.tri(Op::Fma, bg[k], inv, fg[k]));
    b.output(out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// comp.crossfade

const CURVES: &[(&str, &str)] = &[
    ("linear", "Linear"),
    ("equal_power", "Equal power"),
    ("cut", "Cut"),
];

const XFADE_IN: &[PortDescriptor] = &[
    var_port("a", "A", TypeClass::Pointwise, true),
    var_port("b", "B", TypeClass::Pointwise, false),
];

const XFADE_PARAMS: &[ParamDescriptor] = &[
    float("mix", "Mix", 0.0, 1.0, 0.5, Unit::None, "0 = A, 1 = B."),
    enumeration(
        "curve",
        "Curve",
        CURVES,
        0,
        false,
        "Linear (constant sum), equal power (constant energy: `cos`/`sin` weights) or cut \
         (switches at 0.5) (structural).",
    ),
];

static XFADE_DESC: NodeDescriptor = desc(
    CROSSFADE,
    Category::Composite,
    "Crossfade",
    "Crossfades between A and B with a linear, equal-power or cut curve.",
    XFADE_IN,
    OUT,
    XFADE_PARAMS,
);

fn lower_crossfade(b: &mut IrBuilder, p: &ParamRefs, curve: &u32) -> Result<(), Diagnostic> {
    let x = b.input_rgbwa(0);
    let y = b.input_rgbwa(1);
    let m = pv(b, p, "mix");
    let m = b.saturate(m);
    let one = b.konst(1.0);
    // Weights are uniform (no per-pixel discontinuity even for `cut`).
    let (wa, wb) = match *curve {
        1 => {
            let q = b.konst(std::f32::consts::FRAC_PI_2);
            let ang = b.mul(m, q);
            (b.un(Op::Cos, ang), b.un(Op::Sin, ang))
        }
        2 => {
            let half = b.konst(0.5);
            let wb = b.bin(Op::Step, half, m);
            (b.sub(one, wb), wb)
        }
        _ => (b.sub(one, m), m),
    };
    let out = [0, 1, 2, 3, 4].map(|k| {
        let t = b.mul(x[k], wa);
        b.tri(Op::Fma, y[k], wb, t)
    });
    b.output(out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// comp.switch

/// Inputs of `comp.switch`.
pub const SWITCH_INPUTS: usize = 8;

const SWITCH_IN: &[PortDescriptor] = &[
    var_port("in_1", "In 1", TypeClass::Pointwise, true),
    var_port("in_2", "In 2", TypeClass::Pointwise, false),
    var_port("in_3", "In 3", TypeClass::Pointwise, false),
    var_port("in_4", "In 4", TypeClass::Pointwise, false),
    var_port("in_5", "In 5", TypeClass::Pointwise, false),
    var_port("in_6", "In 6", TypeClass::Pointwise, false),
    var_port("in_7", "In 7", TypeClass::Pointwise, false),
    var_port("in_8", "In 8", TypeClass::Pointwise, false),
];

const SWITCH_PARAMS: &[ParamDescriptor] = &[
    ParamDescriptor {
        ui: crate::registry::ParamUi::DEFAULT,
        key: "index",
        label: "Index",
        kind: ParamKind::Int {
            min: 0,
            max: (SWITCH_INPUTS - 1) as i32,
            default: 0,
        },
        modulatable: true,
        doc: "Selected input (0 = `in_1`).",
    },
    float(
        "fade",
        "Fade time",
        0.0,
        60.0,
        0.0,
        Unit::Seconds,
        "Crossfade time when the index changes (0 = cut).",
    ),
];

static SWITCH_DESC: NodeDescriptor = desc(
    SWITCH,
    Category::Composite,
    "Switch",
    "Outputs one of up to eight inputs, crossfading over `fade` seconds when the index \
     changes. A change during a fade starts a new fade from the current mix.",
    SWITCH_IN,
    OUT,
    SWITCH_PARAMS,
);

/// Crossfade state of `comp.switch`: per-input weights moving towards the selected input.
#[derive(Debug, Default)]
pub struct SwitchState {
    /// Current weight per input (sums to 1 once initialised).
    pub weights: [f32; SWITCH_INPUTS],
    /// False until the first frame (which cuts straight to the selected input).
    pub init: bool,
}

impl NodeState for SwitchState {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn new_switch_state() -> Box<dyn NodeState> {
    Box::new(SwitchState::default())
}

#[derive(Copy, Clone, Debug)]
struct SwitchCfg {
    index: usize,
    fade: usize,
}

fn lower_switch(b: &mut IrBuilder, _: &ParamRefs, _: &SwitchCfg) -> Result<(), Diagnostic> {
    let zero = b.konst(0.0);
    let mut acc = [zero; 5];
    for k in 0..SWITCH_INPUTS {
        if !b.input_connected(k) {
            continue;
        }
        let w = b.derived(k as u32);
        let x = b.input_rgbwa(k);
        for c in 0..5 {
            acc[c] = b.tri(Op::Fma, x[c], w, acc[c]);
        }
    }
    b.output(acc);
    Ok(())
}

/// Moves `w` towards the one-hot vector of `target` by `step` of total weight (L1), keeping
/// the sum at 1. Returns the new weights.
fn switch_step(w: &mut [f32; SWITCH_INPUTS], target: usize, step: f32) {
    let others: f32 = w
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != target)
        .map(|(_, v)| *v)
        .sum();
    if others <= step || others <= 0.0 {
        *w = [0.0; SWITCH_INPUTS];
        w[target] = 1.0;
        return;
    }
    let k = (others - step) / others;
    for (i, v) in w.iter_mut().enumerate() {
        if i != target {
            *v *= k;
        }
    }
    w[target] = 1.0 - (others - step);
}

fn prepare_switch(
    c: &SwitchCfg,
    cx: &EvalCtx<'_>,
    d: &mut [f32],
    state: Option<&mut dyn NodeState>,
) {
    let idx = cx.params.f32(c.index);
    let target = if idx.is_finite() {
        (idx.round().max(0.0) as usize).min(SWITCH_INPUTS - 1)
    } else {
        0
    };
    let fade = cx.params.f32(c.fade);
    let mut one_hot = [0.0f32; SWITCH_INPUTS];
    one_hot[target] = 1.0;
    let w = match state.and_then(|s| s.as_any_mut().downcast_mut::<SwitchState>()) {
        Some(st) => {
            if !st.init || fade.is_nan() || fade <= 0.0 {
                st.weights = one_hot;
                st.init = true;
            } else {
                let step = (cx.fx.time.dt.max(0.0) / fade).min(1.0);
                switch_step(&mut st.weights, target, step);
            }
            st.weights
        }
        None => one_hot,
    };
    for (o, v) in d.iter_mut().zip(w) {
        *o = v;
    }
}

fn build_switch(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let p = req.params;
    let cfg = SwitchCfg {
        index: p.offset("index").unwrap_or(0) as usize,
        fade: p.offset("fade").unwrap_or(0) as usize,
    };
    Ok(Kern::built_with(
        cfg,
        lower_switch,
        SWITCH_INPUTS as u32,
        prepare_switch,
    ))
}

// ---------------------------------------------------------------------------------------------
// comp.mask

const MASK_SOURCES: &[(&str, &str)] = &[("luma", "Luma"), ("alpha", "Alpha")];
const MASK_MODES: &[(&str, &str)] = &[
    ("alpha", "Multiply alpha (premultiplied)"),
    ("color", "Multiply colour only"),
];

const MASK_IN: &[PortDescriptor] = &[
    var_port("in", "In", TypeClass::Pointwise, true),
    PortDescriptor {
        key: "mask",
        label: "Mask",
        ty: PortTypeSpec::Var {
            id: VarId(1),
            class: TypeClass::Pointwise,
        },
        required: true,
    },
];

const MASK_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "source",
        "Source",
        MASK_SOURCES,
        0,
        false,
        "Mask value of a colour mask: its luma or its alpha. A scalar mask is used as is \
         (structural).",
    ),
    enumeration(
        "mode",
        "Mode",
        MASK_MODES,
        0,
        false,
        "Scale the whole premultiplied pixel (fades to transparent), or only the colour \
         (fades to opaque black) (structural).",
    ),
    boolean("invert", "Invert", false, true, "Use `1 − mask`."),
];

static MASK_DESC: NodeDescriptor = desc(
    MASK,
    Category::Composite,
    "Mask",
    "Masks the input by a per-pixel mask: a scalar field, or the luma or alpha of a colour \
     field/frame (clamped to [0, 1]).",
    MASK_IN,
    OUT,
    MASK_PARAMS,
);

#[derive(Copy, Clone, Debug)]
struct MaskCfg {
    scalar: bool,
    source: u32,
    mode: u32,
}

fn lower_mask(b: &mut IrBuilder, p: &ParamRefs, c: &MaskCfg) -> Result<(), Diagnostic> {
    let x = b.input_rgbwa(0);
    let m = b.input_rgbwa(1);
    let raw = if c.scalar {
        m[0]
    } else if c.source == 1 {
        m[4]
    } else {
        luma(b, [m[0], m[1], m[2], m[3]])
    };
    let k = b.saturate(raw);
    let one = b.konst(1.0);
    let inv = pv(b, p, "invert");
    let nk = b.sub(one, k);
    let k = b.mix(k, nk, inv);
    let out = if c.mode == 1 {
        let c4 = [0, 1, 2, 3].map(|i| b.mul(x[i], k));
        [c4[0], c4[1], c4[2], c4[3], x[4]]
    } else {
        x.map(|v| b.mul(v, k))
    };
    b.output(out);
    Ok(())
}

fn build_mask(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let scalar = matches!(
        req.inputs.get(1).copied().flatten(),
        Some(
            PortType::Field(lux_model::doc::graph::Elem::Scalar)
                | PortType::PixelSignal(lux_model::doc::graph::Elem::Scalar)
                | PortType::Scalar
        )
    );
    Ok(Kern::built(
        MaskCfg {
            scalar,
            source: req.params.index("source"),
            mode: req.params.index("mode"),
        },
        lower_mask,
    ))
}

// ---------------------------------------------------------------------------------------------
// comp.route

/// Input/selection pairs of `comp.route`.
pub const ROUTE_PAIRS: usize = 4;

const ROUTE_IN: &[PortDescriptor] = &[
    var_port("in_1", "In 1", TypeClass::Pointwise, true),
    port("sel_1", "Selection 1", PortType::Selection, false),
    var_port("in_2", "In 2", TypeClass::Pointwise, false),
    port("sel_2", "Selection 2", PortType::Selection, false),
    var_port("in_3", "In 3", TypeClass::Pointwise, false),
    port("sel_3", "Selection 3", PortType::Selection, false),
    var_port("in_4", "In 4", TypeClass::Pointwise, false),
    port("sel_4", "Selection 4", PortType::Selection, false),
];

const ROUTE_MODES: &[(&str, &str)] = &[("first", "First match"), ("blend", "Blend overlaps")];

const ROUTE_PARAMS: &[ParamDescriptor] = &[enumeration(
    "mode",
    "Overlaps",
    ROUTE_MODES,
    0,
    false,
    "Where selections overlap: the first matching pair wins, or the matching inputs are \
     averaged (structural).",
)];

static ROUTE_DESC: NodeDescriptor = desc(
    ROUTE,
    Category::Composite,
    "Route",
    "Routes up to four inputs to their selections: each pixel shows the input whose \
     selection contains it (an unconnected selection matches every pixel). Pixels in no \
     selection are transparent black.",
    ROUTE_IN,
    OUT,
    ROUTE_PARAMS,
);

struct RouteCfg {
    masks: [Option<Box<[f32]>>; ROUTE_PAIRS],
    blend: bool,
}

fn lower_route(b: &mut IrBuilder, _: &ParamRefs, c: &RouteCfg) -> Result<(), Diagnostic> {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let mut acc = [zero; 5];
    let mut free = one; // first-match: weight not yet claimed
    let mut count = zero; // blend: number of matches
    let mut ms: [Option<Val>; ROUTE_PAIRS] = [None; ROUTE_PAIRS];
    for (k, mask) in c.masks.iter().enumerate() {
        let port = 2 * k;
        if !b.input_connected(port) {
            continue;
        }
        let m = match mask {
            Some(m) => b.mask_keyed(k, || m.clone()),
            None => one,
        };
        ms[k] = Some(m);
        count = b.add(count, m);
    }
    for (k, m) in ms.iter().enumerate() {
        let Some(m) = *m else { continue };
        let w = if c.blend {
            let n = b.max(count, one);
            b.div(m, n)
        } else {
            let w = b.mul(m, free);
            let nm = b.sub(one, m);
            free = b.mul(free, nm);
            w
        };
        let x = b.input_rgbwa(2 * k);
        for ch in 0..5 {
            acc[ch] = b.tri(Op::Fma, x[ch], w, acc[ch]);
        }
    }
    b.output(acc);
    Ok(())
}

fn build_route(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let n = req.stage.table().len;
    let masks = std::array::from_fn(|k| {
        req.selections
            .get(2 * k + 1)
            .copied()
            .flatten()
            .map(|s| super::comp::mask_of(s, n))
    });
    Ok(Kern::built(
        RouteCfg {
            masks,
            blend: req.params.index("mode") == 1,
        },
        lower_route,
    ))
}

// ---------------------------------------------------------------------------------------------
// comp.alpha

const ALPHA_OPS: &[(&str, &str)] = &[
    ("set", "Set alpha"),
    ("luma_to_alpha", "Luma → alpha"),
    ("premultiply", "Premultiply"),
    ("unpremultiply", "Unpremultiply"),
    ("threshold", "Alpha threshold"),
];

const ALPHA_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "op",
        "Operation",
        ALPHA_OPS,
        0,
        false,
        "Alpha operation (structural).",
    ),
    float(
        "alpha",
        "Alpha",
        0.0,
        1.0,
        1.0,
        Unit::None,
        "Alpha written by `set`.",
    ),
    float(
        "level",
        "Level",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Threshold of `threshold`.",
    ),
    float(
        "softness",
        "Softness",
        0.001,
        1.0,
        0.05,
        Unit::None,
        "Transition width of `threshold` (never a hard edge).",
    ),
];

static ALPHA_DESC: NodeDescriptor = desc(
    ALPHA,
    Category::Composite,
    "Alpha",
    "Alpha operations on premultiplied values: set α (keeping the straight colour), luma → α \
     (straight luma becomes coverage, colour kept), premultiply (treat the input as straight \
     colour), unpremultiply (outputs straight colour; α unchanged) and a soft α threshold.",
    super::color::PW_IN,
    OUT,
    ALPHA_PARAMS,
);

fn lower_alpha(b: &mut IrBuilder, p: &ParamRefs, op: &u32) -> Result<(), Diagnostic> {
    let x = b.input_rgbwa(0);
    let a = x[4];
    let c = [x[0], x[1], x[2], x[3]];
    let out = match *op {
        0 | 1 | 4 => {
            let s = c.map(|v| b.div(v, a));
            let na = match *op {
                0 => {
                    let v = pv(b, p, "alpha");
                    b.saturate(v)
                }
                1 => {
                    let l = luma(b, s);
                    b.saturate(l)
                }
                _ => {
                    let level = pv(b, p, "level");
                    let soft = pv(b, p, "softness");
                    let half = b.konst(0.5);
                    let hs = b.mul(soft, half);
                    let lo = b.sub(level, hs);
                    let hi = b.add(level, hs);
                    let t = b.smoothstep(lo, hi, a);
                    b.mul(t, a)
                }
            };
            let o = s.map(|v| b.mul(v, na));
            [o[0], o[1], o[2], o[3], na]
        }
        2 => {
            let o = c.map(|v| b.mul(v, a));
            [o[0], o[1], o[2], o[3], a]
        }
        _ => {
            let o = c.map(|v| b.div(v, a));
            [o[0], o[1], o[2], o[3], a]
        }
    };
    b.output(out);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// comp.layer_stack

/// Layers of `comp.layer_stack`.
pub const STACK_LAYERS: usize = 4;

const STACK_IN: &[PortDescriptor] = &[
    var_port("layer_1", "Layer 1 (bottom)", TypeClass::Pointwise, true),
    var_port("layer_2", "Layer 2", TypeClass::Pointwise, false),
    var_port("layer_3", "Layer 3", TypeClass::Pointwise, false),
    var_port("layer_4", "Layer 4 (top)", TypeClass::Pointwise, false),
];

macro_rules! layer_params {
    ($($k:literal: $mode:literal, $op:literal, $en:literal;)*) => {
        &[$(
            enumeration($mode, concat!("Layer ", $k, " mode"), ALL_BLEND_MODES, 0, false,
                concat!("Blend mode of layer ", $k, " onto the layers below (structural).")),
            float($op, concat!("Layer ", $k, " opacity"), 0.0, 1.0, 1.0, Unit::None,
                concat!("Opacity of layer ", $k, ".")),
            boolean($en, concat!("Layer ", $k, " enabled"), true, true,
                concat!("Layer ", $k, " contributes (live).")),
        )*]
    };
}

const STACK_PARAMS: &[ParamDescriptor] = layer_params! {
    "1": "mode_1", "opacity_1", "enable_1";
    "2": "mode_2", "opacity_2", "enable_2";
    "3": "mode_3", "opacity_3", "enable_3";
    "4": "mode_4", "opacity_4", "enable_4";
};

static STACK_DESC: NodeDescriptor = desc(
    LAYER_STACK,
    Category::Composite,
    "Layer stack",
    "Composites up to four layers bottom to top onto transparent black, each with its own \
     blend mode (every mixer mode, 05 §5.3), opacity and enable.",
    STACK_IN,
    OUT,
    STACK_PARAMS,
);

fn lower_stack(
    b: &mut IrBuilder,
    p: &ParamRefs,
    modes: &[BlendMode; STACK_LAYERS],
) -> Result<(), Diagnostic> {
    let zero = b.konst(0.0);
    let mut acc = [zero; 5];
    let keys = [
        ("opacity_1", "enable_1"),
        ("opacity_2", "enable_2"),
        ("opacity_3", "enable_3"),
        ("opacity_4", "enable_4"),
    ];
    for (k, (op_key, en_key)) in keys.iter().enumerate() {
        if !b.input_connected(k) {
            continue;
        }
        let s = b.input_rgbwa(k);
        let o = pv(b, p, op_key);
        let en = pv(b, p, en_key);
        let o = b.mul(o, en);
        acc = blend_ir(b, modes[k], acc, s, o);
    }
    b.output(acc);
    Ok(())
}

fn build_stack(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let keys = ["mode_1", "mode_2", "mode_3", "mode_4"];
    let modes = keys.map(|k| {
        BlendMode::from_index(u16::try_from(req.params.index(k)).unwrap_or(0)).unwrap_or_default()
    });
    Ok(Kern::built(modes, lower_stack))
}

// ---------------------------------------------------------------------------------------------
// Selections

const SEL_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Selection, false)];
const SEL_AB: &[PortDescriptor] = &[
    port("a", "A", PortType::Selection, true),
    port("b", "B", PortType::Selection, true),
];
const SEL_A: &[PortDescriptor] = &[port("in", "In", PortType::Selection, true)];

static GROUP_DESC: NodeDescriptor = desc(
    BY_GROUP,
    Category::Selection,
    "Select group",
    "The pixels of a saved stage selection (a named group), resolved at compile time.",
    &[],
    SEL_OUT,
    &[text(
        "group",
        "Group",
        "",
        "Name of the saved selection (structural).",
    )],
);

const REGION_SHAPES: &[(&str, &str)] = &[("box", "Box"), ("sphere", "Sphere")];

const REGION_PARAMS: &[ParamDescriptor] = &[
    enumeration(
        "shape",
        "Shape",
        REGION_SHAPES,
        0,
        false,
        "Region shape (structural).",
    ),
    ParamDescriptor {
        ui: crate::registry::ParamUi::DEFAULT,
        key: "center",
        label: "Centre",
        kind: ParamKind::Vec {
            n: 3,
            default: [0.5, 0.5, 0.5, 0.0],
            unit: Unit::None,
        },
        modulatable: false,
        doc: "Centre in normalised stage coordinates (0..1 per axis; structural).",
    },
    ParamDescriptor {
        ui: crate::registry::ParamUi::DEFAULT,
        key: "size",
        label: "Size",
        kind: ParamKind::Vec {
            n: 3,
            default: [0.5, 0.5, 2.0, 0.0],
            unit: Unit::None,
        },
        modulatable: false,
        doc: "Box extent per axis, or the sphere diameter in x (normalised; structural).",
    },
];

static REGION_DESC: NodeDescriptor = desc(
    BY_REGION,
    Category::Selection,
    "Select region",
    "Pixels inside a box or sphere in normalised stage coordinates (compile time).",
    &[],
    SEL_OUT,
    REGION_PARAMS,
);

static QUERY_DESC: NodeDescriptor = desc(
    QUERY,
    Category::Selection,
    "Select query",
    "Pixels matching a selection query in the 03 query language (`tag:roof & !prop:\"Arch*\"`), \
     resolved at compile time. A parse error disables the node with diagnostic S0204.",
    &[],
    SEL_OUT,
    &[text("query", "Query", "", "Selection query (structural).")],
);

static UNION_DESC: NodeDescriptor = desc(
    UNION,
    Category::Selection,
    "Union",
    "Pixels in A or B.",
    SEL_AB,
    SEL_OUT,
    &[],
);
static INTERSECT_DESC: NodeDescriptor = desc(
    INTERSECT,
    Category::Selection,
    "Intersect",
    "Pixels in both A and B.",
    SEL_AB,
    SEL_OUT,
    &[],
);
static SUBTRACT_DESC: NodeDescriptor = desc(
    SUBTRACT,
    Category::Selection,
    "Subtract",
    "Pixels in A but not in B.",
    SEL_AB,
    SEL_OUT,
    &[],
);
static INVERT_DESC: NodeDescriptor = desc(
    INVERT,
    Category::Selection,
    "Invert selection",
    "Every pixel not in the input.",
    SEL_A,
    SEL_OUT,
    &[],
);

/// Dense membership of `set` over `n` pixels.
fn members(set: Option<&PixelSet>, n: u32) -> Vec<bool> {
    let mut m = vec![false; n as usize];
    if let Some(set) = set {
        for r in set.iter_ranges() {
            let s = (r.start as usize).min(m.len());
            let e = (r.start as usize + r.len as usize).min(m.len());
            m[s..e].fill(true);
        }
    }
    m
}

/// The set of indices where `m` is true.
fn from_members(m: &[bool]) -> PixelSet {
    let n = u32::try_from(m.len()).unwrap_or(u32::MAX);
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < m.len() {
        if m[i] {
            let s = i;
            while i < m.len() && m[i] {
                i += 1;
            }
            ranges.push(Range32 {
                start: s as u32,
                len: (i - s) as u32,
            });
        } else {
            i += 1;
        }
    }
    PixelSet::from_ranges(ranges, n)
}

/// Set operation of the `sel.*` combinators.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SetOp {
    Union,
    Intersect,
    Subtract,
    Invert,
}

fn build_set_op(req: &BuildRequest<'_>, op: SetOp) -> Result<BuiltNode, Diagnostic> {
    let n = req.stage.table().len;
    let a = members(req.selections.first().copied().flatten(), n);
    let b = members(req.selections.get(1).copied().flatten(), n);
    let out: Vec<bool> = a
        .iter()
        .zip(b.iter().chain(std::iter::repeat(&false)))
        .map(|(&x, &y)| match op {
            SetOp::Union => x || y,
            SetOp::Intersect => x && y,
            SetOp::Subtract => x && !y,
            SetOp::Invert => !x,
        })
        .collect();
    Ok(BuiltNode::Selection(from_members(&out)))
}

fn build_group(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let name = req.params.text("group").unwrap_or("").trim();
    if name.is_empty() {
        return Ok(BuiltNode::Selection(PixelSet::Empty));
    }
    let Some(sel) = req.doc_stage.selections.values().find(|s| s.name == name) else {
        return Err(Diagnostic::error(
            "E0206",
            format!("no saved selection named {name:?}"),
        ));
    };
    Ok(BuiltNode::Selection(lux_stage::resolve(
        &sel.expr,
        req.doc_stage,
        req.stage.table(),
    )))
}

fn build_query(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let q = req.params.text("query").unwrap_or("").trim();
    if q.is_empty() {
        return Ok(BuiltNode::Selection(PixelSet::Empty));
    }
    let expr: SelectionExpr = lux_stage::parse_selection(q, req.doc_stage).map_err(|e| {
        Diagnostic::error(
            "S0204",
            format!("selection query {q:?}: {} (at {})", e.message, e.pos),
        )
    })?;
    Ok(BuiltNode::Selection(lux_stage::resolve(
        &expr,
        req.doc_stage,
        req.stage.table(),
    )))
}

fn build_region(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let table = req.stage.table();
    let c = req.params.num("center");
    let s = req.params.num("size");
    let sphere = req.params.index("shape") == 1;
    let span = |k: usize| {
        let ext = table.bounds.max[k] - table.bounds.min[k];
        (
            table.bounds.min[k],
            if ext > 1.0e-6 { 1.0 / ext } else { 0.0 },
        )
    };
    let spans = [span(0), span(1), span(2)];
    let m: Vec<bool> = (0..table.len as usize)
        .map(|i| {
            let p = table.pos.get(i).copied().unwrap_or([0.0; 4]);
            let n = [0, 1, 2].map(|k| {
                let (min, inv) = spans[k];
                if inv == 0.0 { 0.5 } else { (p[k] - min) * inv }
            });
            if sphere {
                let r = 0.5 * s[0].abs();
                let d2: f32 = (0..3).map(|k| (n[k] - c[k]).powi(2)).sum();
                d2 <= r * r
            } else {
                (0..3).all(|k| (n[k] - c[k]).abs() <= 0.5 * s[k].abs())
            }
        })
        .collect();
    Ok(BuiltNode::Selection(from_members(&m)))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &OVER_DESC,
            build: |_| Ok(Kern::built((), lower_over)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &XFADE_DESC,
            build: |q| Ok(Kern::built(q.params.index("curve"), lower_crossfade)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SWITCH_DESC,
            build: build_switch,
            state: Some(StateDesc {
                fingerprint: fingerprint(SWITCH, 1),
                cpu: Some(new_switch_state),
                per_pixel_elems: 0,
                reset_on_launch: true,
            }),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &MASK_DESC,
            build: build_mask,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &ROUTE_DESC,
            build: build_route,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &ALPHA_DESC,
            build: |q| Ok(Kern::built(q.params.index("op"), lower_alpha)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &STACK_DESC,
            build: build_stack,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &GROUP_DESC,
            build: build_group,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &REGION_DESC,
            build: build_region,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &QUERY_DESC,
            build: build_query,
            state: None,
        }
    );
    for (d, op) in [
        (&UNION_DESC, SetOp::Union),
        (&INTERSECT_DESC, SetOp::Intersect),
        (&SUBTRACT_DESC, SetOp::Subtract),
        (&INVERT_DESC, SetOp::Invert),
    ] {
        r.register(std::sync::Arc::new(SetNode { desc: d, op }));
    }
}

/// `sel.union` / `sel.intersect` / `sel.subtract` / `sel.invert`.
struct SetNode {
    desc: &'static NodeDescriptor,
    op: SetOp,
}

impl crate::registry::NodeType for SetNode {
    fn descriptor(&self) -> &NodeDescriptor {
        self.desc
    }
    fn build(&self, req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
        build_set_op(req, self.op)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_step_keeps_unit_sum_and_converges() {
        let mut w = [0.0; SWITCH_INPUTS];
        w[0] = 1.0;
        switch_step(&mut w, 3, 0.25);
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert!((w[3] - 0.25).abs() < 1e-6 && (w[0] - 0.75).abs() < 1e-6);
        for _ in 0..3 {
            switch_step(&mut w, 3, 0.25);
        }
        assert_eq!(w[3], 1.0);
        assert_eq!(w[0], 0.0);
    }

    #[test]
    fn set_members_roundtrip() {
        let m = [true, true, false, true, false, false, true];
        let s = from_members(&m);
        assert_eq!(members(Some(&s), 7), m.to_vec());
        assert_eq!(s.len(), 4);
    }
}
