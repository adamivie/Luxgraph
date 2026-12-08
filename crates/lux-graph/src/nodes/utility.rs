//! Utility and debug nodes (02 §15.8): `struct.reroute`, `debug.probe_view`,
//! `debug.index_view`, `debug.timer`.
//!
//! `struct.reroute` and `debug.probe_view` are typed pass-throughs: a per-pixel value fuses
//! into its consumer (no materialisation, so the node costs nothing on the pixel path), a
//! control value is copied, a selection folds. A probe is the anchor of a UI tap: the editor
//! subscribes to its output through `compile_with_taps`.

use lux_core::Diagnostic;
use lux_model::doc::graph::{Elem, PortType, TypeClass};

use crate::context::EvalCtx;
use crate::ir::{IrBuilder, PixelAttr};
use crate::node::{ControlIo, ControlNode, NodeError};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, PortDescriptor,
};
use crate::state::NodeState;

use super::common::{Def, Kern, desc, enumeration, port, var_port};

/// `struct.reroute` type ref.
pub const REROUTE: &str = "lux.struct.reroute@1";
/// `debug.probe_view` type ref.
pub const PROBE_VIEW: &str = "lux.debug.probe_view@1";
/// `debug.index_view` type ref.
pub const INDEX_VIEW: &str = "lux.debug.index_view@1";
/// `debug.timer` type ref.
pub const TIMER: &str = "lux.debug.timer@1";

const ANY_IN: &[PortDescriptor] = &[var_port("in", "In", TypeClass::Any, true)];
const ANY_OUT: &[PortDescriptor] = &[var_port("out", "Out", TypeClass::Any, false)];

static REROUTE_DESC: NodeDescriptor = desc(
    REROUTE,
    Category::Structure,
    "Reroute",
    "Wire organisation: passes its input through unchanged (fused away on the pixel path).",
    ANY_IN,
    ANY_OUT,
    &[],
);

static PROBE_DESC: NodeDescriptor = desc(
    PROBE_VIEW,
    Category::Debug,
    "Probe",
    "Shows the value flowing through it in the editor (a UI tap); passes its input through.",
    ANY_IN,
    ANY_OUT,
    &[],
);

/// Control copy of input 0.
struct Copy0;

impl ControlNode for Copy0 {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        _: &EvalCtx<'_>,
        _: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let v = io.inputs.first().copied().unwrap_or([0.0; 4]);
        if let Some(o) = io.outputs.first_mut() {
            *o = v;
        }
        Ok(())
    }
}

fn lower_pass(b: &mut IrBuilder, _: &ParamRefs, _: &()) -> Result<(), Diagnostic> {
    let c = b.input_rgbwa(0);
    b.output(c);
    Ok(())
}

fn build_pass(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    match req.outputs.first() {
        Some(PortType::Selection) => Ok(BuiltNode::Selection(
            req.selections
                .first()
                .copied()
                .flatten()
                .cloned()
                .unwrap_or(lux_stage::PixelSet::Empty),
        )),
        Some(PortType::Texture) => Err(Diagnostic::error(
            "E0202",
            "textures cannot pass through a reroute in M1d; wire the texture directly",
        )),
        Some(t) if crate::types::is_pointwise(*t) => Ok(Kern::built((), lower_pass)),
        _ => Ok(BuiltNode::Control(Box::new(Copy0))),
    }
}

// debug.index_view ----------------------------------------------------------------------------

const INDEX_MODES: &[(&str, &str)] = &[
    ("pixel", "Pixel index"),
    ("strand", "Strand id"),
    ("prop", "Prop index"),
    ("direction", "Strand direction (red → blue)"),
];

static INDEX_DESC: NodeDescriptor = desc(
    INDEX_VIEW,
    Category::Debug,
    "Index view",
    "Colours pixels by index, strand or prop (distinct golden-ratio hues), or by direction \
     along each strand, for mapping checks.",
    &[],
    &[port("out", "Out", PortType::Field(Elem::Color), false)],
    &[enumeration(
        "mode",
        "Mode",
        INDEX_MODES,
        0,
        false,
        "What to visualise (structural).",
    )],
);

fn lower_index(b: &mut IrBuilder, _: &ParamRefs, mode: &u32) -> Result<(), Diagnostic> {
    let one = b.konst(1.0);
    let zero = b.konst(0.0);
    let (r, g, bl) = if *mode == 3 {
        let u = b.attr(PixelAttr::StrandU);
        let r = b.sub(one, u);
        (r, zero, u)
    } else {
        let id = b.attr(match *mode {
            1 => PixelAttr::StrandId,
            2 => PixelAttr::PropIndex,
            _ => PixelAttr::PixelIndex,
        });
        let k = b.konst(0.618_034);
        let h = b.mul(id, k);
        let h = b.fract(h);
        let [r, g, bl] = b.hsv2rgb(h, one, one);
        (r, g, bl)
    };
    b.output([r, g, bl, zero, one]);
    Ok(())
}

// debug.timer ---------------------------------------------------------------------------------

static TIMER_DESC: NodeDescriptor = desc(
    TIMER,
    Category::Debug,
    "Timer",
    "Frame timing for on-graph overlays: outputs the last frame interval in milliseconds. \
     Per-node timings are shown by the editor from the engine's profile taps.",
    &[],
    &[port("ms", "Frame ms", PortType::Scalar, false)],
    &[],
);

struct Timer;

impl ControlNode for Timer {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        _: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let ms = cx.fx.time.raw_dt * 1000.0;
        if let Some(o) = io.outputs.first_mut() {
            *o = [if ms.is_finite() { ms } else { 0.0 }, 0.0, 0.0, 0.0];
        }
        Ok(())
    }
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &REROUTE_DESC,
            build: build_pass,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &PROBE_DESC,
            build: build_pass,
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &INDEX_DESC,
            build: |q| Ok(Kern::built(q.params.index("mode"), lower_index)),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TIMER_DESC,
            build: |_| Ok(BuiltNode::Control(Box::new(Timer))),
            state: None,
        }
    );
}
