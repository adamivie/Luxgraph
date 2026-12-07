//! Control-rate nodes (02 §15.5, M0 subset): `ctl.lfo`, `ctl.time`.

use std::any::Any;
use std::borrow::Cow;

use lux_model::doc::graph::{ErrorPolicy, PortType};

use crate::context::EvalCtx;
use crate::ir::math;
use crate::node::{ControlIo, ControlNode, NodeError};
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor,
    PortDescriptor, Unit,
};
use crate::state::{NodeState, StateDesc};

use super::common::{Def, PHASE_OFFSET, SYNC, enumeration, fingerprint, float, port, seed, speed};

/// `ctl.lfo` type ref.
pub const LFO: &str = "lux.ctl.lfo@1";
/// `ctl.time` type ref.
pub const TIME: &str = "lux.ctl.time@1";

/// LFO shapes.
pub const LFO_SHAPES: &[(&str, &str)] = &[
    ("sine", "Sine"),
    ("triangle", "Triangle"),
    ("saw_up", "Saw up"),
    ("saw_down", "Saw down"),
    ("square", "Square"),
    ("random_step", "Random step"),
    ("smooth_random", "Smooth random"),
];

const LFO_PARAMS: &[ParamDescriptor] = &[
    enumeration("shape", "Shape", LFO_SHAPES, 0, true, "Waveform."),
    speed(1.0),
    SYNC,
    PHASE_OFFSET,
    float(
        "duty",
        "Duty",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "High fraction of the square wave.",
    ),
    float(
        "min",
        "Min",
        -1.0e6,
        1.0e6,
        0.0,
        Unit::None,
        "Output at the wave minimum.",
    ),
    float(
        "max",
        "Max",
        -1.0e6,
        1.0e6,
        1.0,
        Unit::None,
        "Output at the wave maximum.",
    ),
    seed(),
];

const SCALAR_OUT: &[PortDescriptor] = &[port("out", "Out", PortType::Scalar, false)];

static LFO_DESC: NodeDescriptor = NodeDescriptor {
    ty: LFO,
    category: Category::Control,
    label: "LFO",
    doc: "Low-frequency oscillator (free-running or beat-synced), output mapped to [min, max].",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(SCALAR_OUT),
    params: Cow::Borrowed(LFO_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

/// LFO state: phase accumulator and completed cycle count (random shapes).
#[derive(Debug, Default)]
pub struct LfoState {
    /// Phase in turns `[0, 1)`.
    pub phase: f64,
    /// Completed cycles.
    pub cycle: u64,
}

impl NodeState for LfoState {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn new_lfo_state() -> Box<dyn NodeState> {
    Box::new(LfoState::default())
}

/// Param offsets of an LFO.
#[derive(Copy, Clone, Debug)]
struct Lfo {
    shape: usize,
    speed: usize,
    sync: usize,
    offset: usize,
    duty: usize,
    min: usize,
    max: usize,
    seed: usize,
}

/// Unit-range value of `shape` at `phase` in cycle `cycle` (seeded random shapes).
#[must_use]
pub fn lfo_wave(shape: u32, phase: f64, duty: f32, cycle: u64, seed: u32) -> f32 {
    let p = phase as f32;
    let rnd = |c: u64| math::unit(math::pcg((c as u32) ^ math::pcg(seed ^ (c >> 32) as u32)));
    match shape {
        0 => 0.5 - 0.5 * (std::f32::consts::TAU * p).cos(),
        1 => 1.0 - (2.0 * p - 1.0).abs(),
        2 => p,
        3 => 1.0 - p,
        4 => f32::from(u8::from(p < duty)),
        5 => rnd(cycle),
        _ => {
            let t = p * p * (3.0 - 2.0 * p);
            let (a, b) = (rnd(cycle), rnd(cycle.wrapping_add(1)));
            a + (b - a) * t
        }
    }
}

impl ControlNode for Lfo {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let pr = cx.params;
        let speed = f64::from(pr.f32(self.speed));
        let offset = f64::from(pr.f32(self.offset));
        let (base, cycle) = if pr.f32(self.sync) > 0.5 {
            let b = cx.fx.time.beat * speed;
            if b.is_finite() {
                (b - b.floor(), b.floor() as i64 as u64)
            } else {
                (0.0, 0)
            }
        } else {
            match state.and_then(|s| s.as_any_mut().downcast_mut::<LfoState>()) {
                Some(st) => {
                    let p = st.phase + speed * f64::from(cx.fx.time.dt);
                    if p.is_finite() {
                        let w = p.floor();
                        st.cycle = st.cycle.wrapping_add(w as i64 as u64);
                        st.phase = p - w;
                    } else {
                        st.phase = 0.0;
                    }
                    (st.phase, st.cycle)
                }
                None => {
                    let t = cx.fx.time.clip_t * speed;
                    if t.is_finite() {
                        (t - t.floor(), t.floor() as i64 as u64)
                    } else {
                        (0.0, 0)
                    }
                }
            }
        };
        let ph = base + offset;
        let (ph, cycle) = (
            ph - ph.floor(),
            cycle.wrapping_add(ph.floor() as i64 as u64),
        );
        let seed = super::common::seed_f32(cx.seed, pr.f32(self.seed)) as u32;
        let u = lfo_wave(
            pr.f32(self.shape) as u32,
            ph,
            pr.f32(self.duty),
            cycle,
            seed,
        );
        let (lo, hi) = (pr.f32(self.min), pr.f32(self.max));
        if let Some(o) = io.outputs.first_mut() {
            *o = [lo + (hi - lo) * u, 0.0, 0.0, 0.0];
        }
        Ok(())
    }
}

fn build_lfo(req: &BuildRequest<'_>) -> Result<BuiltNode, lux_core::Diagnostic> {
    let p = req.params;
    let o = |k: &str| p.offset(k).unwrap_or(0) as usize;
    Ok(BuiltNode::Control(Box::new(Lfo {
        shape: o("shape"),
        speed: o("speed"),
        sync: o("sync"),
        offset: o("phase_offset"),
        duty: o("duty"),
        min: o("min"),
        max: o("max"),
        seed: o("seed"),
    })))
}

const CLOCKS: &[(&str, &str)] = &[("clip", "Clip time"), ("show", "Show time")];

const TIME_PARAMS: &[ParamDescriptor] = &[
    enumeration("clock", "Clock", CLOCKS, 0, true, "Seconds source for `t`."),
    float(
        "wrap",
        "Wrap",
        0.0,
        86_400.0,
        0.0,
        Unit::Seconds,
        "Wrap `t` modulo this many seconds (0 = no wrap).",
    ),
];

const TIME_OUT: &[PortDescriptor] = &[
    port("t", "Seconds", PortType::Scalar, false),
    port("beat", "Beat", PortType::Scalar, false),
    port("beat_phase", "Beat phase", PortType::Scalar, false),
    port("bar_phase", "Bar phase", PortType::Scalar, false),
];

static TIME_DESC: NodeDescriptor = NodeDescriptor {
    ty: TIME,
    category: Category::Control,
    label: "Time",
    doc: "Clock and transport values: seconds, beats, beat phase and bar phase.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(TIME_OUT),
    params: Cow::Borrowed(TIME_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

struct Time;

impl ControlNode for Time {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let ti = &cx.fx.time;
        let mut t = if cx.params.f32(0) > 0.5 {
            ti.show_t
        } else {
            ti.clip_t
        };
        let wrap = f64::from(cx.params.f32(1));
        if wrap > 0.0 && t.is_finite() {
            t = t.rem_euclid(wrap);
        }
        // Beats lose sub-frame precision in f32 after ~4M beats; wrap to 2^20 beats.
        let beat = ti.beat.rem_euclid(1_048_576.0);
        let vals = [t as f32, beat as f32, ti.beat_phase, ti.bar_phase];
        for (o, v) in io.outputs.iter_mut().zip(vals) {
            *o = [if v.is_finite() { v } else { 0.0 }, 0.0, 0.0, 0.0];
        }
        Ok(())
    }
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &LFO_DESC,
            build: build_lfo,
            state: Some(StateDesc {
                fingerprint: fingerprint(LFO, 1),
                cpu: Some(new_lfo_state),
                per_pixel_elems: 0,
                reset_on_launch: true,
            }),
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &TIME_DESC,
            build: |_| Ok(BuiltNode::Control(Box::new(Time))),
            state: None,
        }
    );
}
