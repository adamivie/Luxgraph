//! Converter nodes (02 §3.6, §15.8): `conv.fill`, `conv.gray`, `conv.vec_to_color`,
//! `conv.rasterize`, `conv.edge`, `conv.pulse`, `conv.selection_mask`,
//! `conv.selection_field`. The texture converters (`conv.project`, `conv.field_to_tex`,
//! `field.tex_as_field`) live in [`super::texture`].
//!
//! Every converter is an ordinary node a patch may place explicitly; the compiler inserts the
//! same nodes, hidden, on edges whose [`crate::convert::plan_conversion`] chain needs them
//! ([`crate::autoconv`]). A converter that is only a register binding (control `Scalar →
//! Color` grey, control `Vec3 → Color`, `Field(Color) → Frame` rasterize, every free promotion)
//! is not inserted: the compiler binds it directly.

use lux_core::Diagnostic;
use lux_model::doc::graph::{Elem, PortType};

use crate::context::EvalCtx;
use crate::ir::{Channel, IrBuilder};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, PortDescriptor,
};

use super::common::{Def, Kern, desc, port};
use super::comp::mask_of;
use super::math::{CtlState, ctl_state, input, schmitt, set_out, stateful};

/// `conv.fill` type ref.
pub const FILL: &str = "lux.conv.fill@1";
/// `conv.gray` type ref.
pub const GRAY: &str = "lux.conv.gray@1";
/// `conv.vec_to_color` type ref.
pub const VEC_TO_COLOR: &str = "lux.conv.vec_to_color@1";
/// `conv.rasterize` type ref.
pub const RASTERIZE: &str = "lux.conv.rasterize@1";
/// `conv.edge` type ref.
pub const EDGE: &str = "lux.conv.edge@1";
/// `conv.pulse` type ref.
pub const PULSE: &str = "lux.conv.pulse@1";
/// `conv.selection_mask` type ref.
pub const SELECTION_MASK: &str = "lux.conv.selection_mask@1";
/// `conv.selection_field` type ref.
pub const SELECTION_FIELD: &str = "lux.conv.selection_field@1";

const fn conv(
    ty: &'static str,
    label: &'static str,
    doc: &'static str,
    inputs: &'static [PortDescriptor],
    outputs: &'static [PortDescriptor],
) -> NodeDescriptor {
    desc(ty, Category::Conversion, label, doc, inputs, outputs, &[])
}

const FIELD_COLOR_OUT: &[PortDescriptor] =
    &[port("out", "Out", PortType::Field(Elem::Color), false)];

// conv.fill -----------------------------------------------------------------------------------

const FILL_IN: &[PortDescriptor] = &[port("in", "In", PortType::Field(Elem::Color), true)];

static FILL_DESC: NodeDescriptor = conv(
    FILL,
    "Fill",
    "Fills every pixel with a control colour (a Scalar fills grey, W = 0). Inserted on \
     `Scalar | Color → Frame` edges.",
    FILL_IN,
    FIELD_COLOR_OUT,
);

fn lower_pass(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let c = b.input_rgbwa(0);
    b.output(c);
    Ok(())
}

// conv.rasterize ---------------------------------------------------------------------------------

const RASTER_IN: &[PortDescriptor] = &[port("in", "In", PortType::Field(Elem::Color), true)];
const FRAME_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Frame, false)];

static RASTER_DESC: NodeDescriptor = conv(
    RASTERIZE,
    "Rasterize",
    "Evaluates a lazy colour field at every pixel (`Field | PixelSignal → Frame`). The compiler \
     performs this conversion directly on edges; the node makes the materialisation point \
     explicit.",
    RASTER_IN,
    FRAME_OUT,
);

// conv.gray ------------------------------------------------------------------------------------

const GRAY_IN: &[PortDescriptor] = &[port("in", "In", PortType::Field(Elem::Scalar), true)];

static GRAY_DESC: NodeDescriptor = conv(
    GRAY,
    "Grey",
    "Scalar field → grey colour field `[v, v, v, 0]` (α kept). Inserted on `Field(Scalar) → \
     Field(Color) / Frame` edges.",
    GRAY_IN,
    FIELD_COLOR_OUT,
);

fn lower_gray(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let v = b.input(0, Channel::R);
    let a = b.input(0, Channel::A);
    let zero = b.konst(0.0);
    b.output([v, v, v, zero, a]);
    Ok(())
}

// conv.vec_to_color ------------------------------------------------------------------------------

const VEC_IN: &[PortDescriptor] = &[port("in", "In", PortType::Field(Elem::Vec3), true)];

static VEC_DESC: NodeDescriptor = conv(
    VEC_TO_COLOR,
    "Vector to colour",
    "Vec3 field → colour field `[x, y, z, 0]` (α kept). Inserted on `Field(Vec3) → \
     Field(Color) / Frame` edges.",
    VEC_IN,
    FIELD_COLOR_OUT,
);

fn lower_vec(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let [r, g, bl] = [Channel::R, Channel::G, Channel::B].map(|c| b.input(0, c));
    let a = b.input(0, Channel::A);
    let zero = b.konst(0.0);
    b.output([r, g, bl, zero, a]);
    Ok(())
}

// conv.edge ------------------------------------------------------------------------------------

const EDGE_IN: &[PortDescriptor] = &[port("in", "In", PortType::Scalar, true)];
const TRIGGER_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Trigger, false)];

static EDGE_DESC: NodeDescriptor = conv(
    EDGE,
    "Edge detect",
    "Fires a trigger when the input rises through 0.5 (hysteresis 0.45 / 0.55). Inserted on \
     `Scalar | Int | Bool → Trigger` edges.",
    EDGE_IN,
    TRIGGER_OUT,
);

fn eval_edge(_: &(), i: &[[f32; 4]], _: &EvalCtx<'_>, st: &mut CtlState, o: &mut [[f32; 4]]) {
    let x = input(i, 0)[0];
    let x = if x.is_finite() { x } else { 0.0 };
    if !st.init {
        st.counter = u64::from(x >= 0.5);
        st.init = true;
        set_out(o, 0, [0.0; 4]);
        return;
    }
    let (high, rise, _) = schmitt(st.counter == 1, x, 0.5, 0.1);
    st.counter = u64::from(high);
    let v = f32::from(u8::from(rise));
    set_out(o, 0, [v, 0.0, v, 0.0]);
}

// conv.pulse -----------------------------------------------------------------------------------

const PULSE_IN: &[PortDescriptor] = &[port("in", "In", PortType::Trigger, true)];
const SCALAR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Scalar, false)];

static PULSE_DESC: NodeDescriptor = conv(
    PULSE,
    "Pulse",
    "1 on frames with at least one trigger event, else 0. Inserted on `Trigger → Scalar | Bool \
     | Int` edges.",
    PULSE_IN,
    SCALAR_OUT,
);

fn eval_pulse(_: &(), i: &[[f32; 4]], _: &EvalCtx<'_>, o: &mut [[f32; 4]]) {
    let v = f32::from(u8::from(input(i, 0)[0] >= 1.0));
    set_out(o, 0, [v, 0.0, 0.0, 0.0]);
}

// conv.selection_mask / conv.selection_field ------------------------------------------------------

const SEL_IN: &[PortDescriptor] = &[port("in", "Selection", PortType::Selection, true)];
const SIGNAL_OUT: &[PortDescriptor] = &[port(
    "out",
    "Out",
    PortType::PixelSignal(Elem::Scalar),
    false,
)];

static SEL_MASK_DESC: NodeDescriptor = conv(
    SELECTION_MASK,
    "Selection mask",
    "White with α = 1 inside the selection, transparent black outside (`Selection → Frame`).",
    SEL_IN,
    FRAME_OUT,
);

static SEL_FIELD_DESC: NodeDescriptor = conv(
    SELECTION_FIELD,
    "Selection field",
    "1 inside the selection, 0 outside (`Selection → PixelSignal(Scalar)`).",
    SEL_IN,
    SIGNAL_OUT,
);

/// Build-time selection mask and whether the output is a colour (mask) or a scalar (field).
struct SelCfg {
    mask: Box<[f32]>,
    color: bool,
}

fn lower_sel(b: &mut IrBuilder, _: &ParamRefs, c: &SelCfg) -> Result<(), Diagnostic> {
    let m = b.mask(c.mask.clone());
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    if c.color {
        b.output([m, m, m, zero, m]);
    } else {
        b.output([m, zero, zero, zero, one]);
    }
    Ok(())
}

fn build_sel(req: &BuildRequest<'_>, color: bool) -> BuiltNode {
    let n = req.stage.table().len;
    let mask = match req.selections.first().copied().flatten() {
        Some(set) => mask_of(set, n),
        None => vec![0.0; n as usize].into_boxed_slice(),
    };
    Kern::built(SelCfg { mask, color }, lower_sel)
}

// ---------------------------------------------------------------------------------------------

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &FILL_DESC,
            build: |_| Ok(Kern::built((), lower_pass)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &RASTER_DESC,
            build: |_| Ok(Kern::built((), lower_pass)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &GRAY_DESC,
            build: |_| Ok(Kern::built((), lower_gray)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &VEC_DESC,
            build: |_| Ok(Kern::built((), lower_vec)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &EDGE_DESC,
            build: |_| Ok(stateful((), eval_edge)),
            state: Some(ctl_state(EDGE)),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PULSE_DESC,
            build: |_| Ok(super::math::fn4((), eval_pulse)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SEL_MASK_DESC,
            build: |q| Ok(build_sel(q, true)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SEL_FIELD_DESC,
            build: |q| Ok(build_sel(q, false)),
            state: None,
        }
    );
}
