//! Topology nodes (02 §15.2, M0 subset): `topo.chase_strand`.

use std::borrow::Cow;

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, ErrorPolicy, PortType};

use crate::ir::{IrBuilder, Op, PixelAttr};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};

use super::common::{
    Def, INTENSITY, Kern, PHASE_OFFSET, PhaseParams, SYNC, WHITE, color, emit_opaque, enumeration,
    float, mix4, pcolor, phase_state, port, pv, speed,
};
use super::generators::DIRECTIONS;

/// `topo.chase_strand` type ref.
pub const CHASE_STRAND: &str = "lux.topo.chase_strand@1";

const PARAMS: &[ParamDescriptor] = &[
    float(
        "count",
        "Count",
        1.0,
        64.0,
        1.0,
        Unit::None,
        "Pulses per strand.",
    ),
    float(
        "width",
        "Width",
        0.0,
        1.0,
        0.1,
        Unit::None,
        "Pulse width as a fraction of the pulse spacing.",
    ),
    float(
        "softness",
        "Softness",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Tail length as a fraction of the pulse width.",
    ),
    enumeration(
        "direction",
        "Direction",
        DIRECTIONS,
        0,
        false,
        "Travel direction along each strand (structural).",
    ),
    float(
        "strand_offset",
        "Strand offset",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Phase offset per strand index (turns).",
    ),
    speed(0.5),
    SYNC,
    PHASE_OFFSET,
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

const OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Field(Elem::Color), false)];

static DESC: NodeDescriptor = NodeDescriptor {
    ty: CHASE_STRAND,
    category: Category::Topology,
    label: "Strand chase",
    doc: "Pulses running along every strand in wiring order, scaled to each strand's length.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(OUT),
    params: Cow::Borrowed(PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

#[derive(Copy, Clone, Debug)]
struct Cfg {
    direction: u32,
    phase: PhaseParams,
}

fn lower(b: &mut IrBuilder, p: &ParamRefs, c: &Cfg) -> Result<(), Diagnostic> {
    let i = b.attr(PixelAttr::StrandIndex);
    let n = b.attr(PixelAttr::StrandLen);
    let x = super::generators::directed(b, i, n, c.direction);
    // Cyclic coordinate i / len, so the pulse train wraps seamlessly at the strand end.
    let one = b.konst(1.0);
    let len = b.max(n, one);
    let u = b.div(x, len);
    let count = pv(b, p, "count");
    let sid = b.attr(PixelAttr::StrandId);
    let so = pv(b, p, "strand_offset");
    let ph = b.derived(0);
    let t = b.mul(u, count);
    let t = b.sub(t, ph);
    let t = b.tri(Op::Fma, sid, so, t);
    // Head at fract == width, tail fading toward 0: f measures distance behind the head.
    let f = b.fract(t);
    let width = pv(b, p, "width");
    let soft = pv(b, p, "softness");
    let e0 = b.mul(width, soft);
    let zero = b.konst(0.0);
    let rise = b.smoothstep(zero, e0, f);
    let inside = b.bin(Op::Lt, f, width);
    let k = b.mul(rise, inside);
    let fg = pcolor(b, p, "color");
    let bg = pcolor(b, p, "background");
    let col = mix4(b, bg, fg, k);
    emit_opaque(b, p, col);
    Ok(())
}

fn build(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let cfg = Cfg {
        direction: req.params.index("direction"),
        phase: PhaseParams::of(req.params),
    };
    Ok(Kern::built_with(cfg, lower, 1, |c, cx, d, s| {
        let ph = c.phase.phase(cx, s, 1.0);
        if let Some(d) = d.first_mut() {
            *d = ph as f32;
        }
    }))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &DESC,
            build,
            state: Some(phase_state(CHASE_STRAND)),
        }
    );
}
