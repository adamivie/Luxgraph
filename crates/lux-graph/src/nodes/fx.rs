//! Filters (02 §15.3, M0 subset): `fx.brightness`.

use std::borrow::Cow;

use lux_core::Diagnostic;
use lux_model::doc::graph::{ErrorPolicy, TypeClass};

use crate::ir::{IrBuilder, Op};
use crate::params::ParamRefs;
use crate::registry::{
    Category, NodeDescriptor, NodeRegistry, ParamDescriptor, PortDescriptor, Unit,
};

use super::common::{Def, Kern, float, pv, var_port};

/// `fx.brightness` type ref.
pub const BRIGHTNESS: &str = "lux.fx.brightness@1";

const PARAMS: &[ParamDescriptor] = &[
    float(
        "amount",
        "Amount",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Colour gain (alpha unchanged).",
    ),
    float(
        "gamma",
        "Gamma",
        0.1,
        4.0,
        1.0,
        Unit::None,
        "Exponent applied to the straight (un-premultiplied) colour before the gain.",
    ),
];

const INPUTS: &[PortDescriptor] = &[var_port("in", "In", TypeClass::Pointwise, true)];
const OUTPUTS: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Pointwise, false)];

static DESC: NodeDescriptor = NodeDescriptor {
    ty: BRIGHTNESS,
    category: Category::Filter,
    label: "Brightness",
    doc: "Scales colour (RGBW) by `amount` after an optional gamma curve.",
    inputs: Cow::Borrowed(INPUTS),
    outputs: Cow::Borrowed(OUTPUTS),
    params: Cow::Borrowed(PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

fn lower(b: &mut IrBuilder, p: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let [r, g, bl, w, a] = b.input_rgbwa(0);
    let amount = pv(b, p, "amount");
    let gamma = pv(b, p, "gamma");
    let one = b.konst(1.0);
    // gamma == 1 → identity (Select keeps the exact input when no curve is requested).
    let is_lin = b.bin(Op::Step, one, gamma);
    let is_lin2 = b.bin(Op::Step, gamma, one);
    let is_lin = b.mul(is_lin, is_lin2);
    let out = [r, g, bl, w].map(|c| {
        let s = b.div(c, a);
        let s = b.bin(Op::Pow, s, gamma);
        let curved = b.mul(s, a);
        let c2 = b.select(is_lin, c, curved);
        b.mul(c2, amount)
    });
    b.output([out[0], out[1], out[2], out[3], a]);
    Ok(())
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &DESC,
            build: |_| Ok(Kern::built((), lower)),
            state: None,
        }
    );
}
