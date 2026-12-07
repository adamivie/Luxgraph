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
        "Pulse width as a fraction of the pulse spacing (edges anti-aliased over one pixel).",
    ),
    float(
        "softness",
        "Softness",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Tail length as a fraction of the pulse width (at least one pixel).",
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

/// Lowers the strand chase.
///
/// The cyclic coordinate is `t = x·count/len − phase` (turns of the pulse train; `x` the
/// directed strand index, `len` the strand length, `phase` the animated phase minus
/// `strand_id · strand_offset`). Instead of `fract(t)` the kernel works in *count units*,
/// `M = mod(x·count − phase·len, len) = fract(t)·len`, in which one pixel spans `count`
/// units and the pulse head sits at `M = width·len`:
///
/// * no division feeds an edge (conditioning rule, see [`Op::Div`]): `x`, `len` and (in
///   practice) `count` are integers, so `x·count` and the wrap ([`Op::Mod`]) are exact on every
///   backend, where the former `x / len` was only accurate to 2.5 ULP on the GPU;
/// * both edges are anti-aliased over one pixel: the head ramps linearly to 0 over the last
///   pixel before it, the tail rises by `smoothstep` over `softness · width` but never over
///   less than one pixel. The output is therefore continuous in `M`, including across the wrap
///   (0 at `M = 0` and as `M → len`), so a last-bit difference between backends moves a value
///   by ~1e-6 instead of switching a pixel fully on or off, and a pulse moving by a fraction of
///   a pixel moves smoothly instead of stepping.
fn lower(b: &mut IrBuilder, p: &ParamRefs, c: &Cfg) -> Result<(), Diagnostic> {
    let i = b.attr(PixelAttr::StrandIndex);
    let n = b.attr(PixelAttr::StrandLen);
    let x = super::generators::directed(b, i, n, c.direction);
    let one = b.konst(1.0);
    let len = b.max(n, one);
    let count = pv(b, p, "count");
    let sid = b.attr(PixelAttr::StrandId);
    let so = pv(b, p, "strand_offset");
    let ph = b.derived(0);
    // Phase of this strand in turns, then the position in count units.
    let lag = b.mul(sid, so);
    let phase = b.sub(ph, lag);
    let pos = b.mul(x, count);
    let shift = b.mul(phase, len);
    let pos = b.sub(pos, shift);
    let m = b.bin(Op::Mod, pos, len);
    // One pixel in count units (count ≥ 1 by its range; guarded against 0).
    let tiny = b.konst(1.0e-3);
    let px = b.max(count, tiny);
    let per_px = b.div(one, px);
    let width = pv(b, p, "width");
    let head_at = b.mul(width, len);
    // Head: 1 up to one pixel before the head, linear to 0 at the head.
    let ahead = b.sub(head_at, m);
    let ahead = b.mul(ahead, per_px);
    let head = b.saturate(ahead);
    // Tail: smoothstep over softness·width, at least one pixel.
    let soft = pv(b, p, "softness");
    let tail = b.mul(head_at, soft);
    let tail = b.max(tail, px);
    let zero = b.konst(0.0);
    let rise = b.smoothstep(zero, tail, m);
    let k = b.mul(rise, head);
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
