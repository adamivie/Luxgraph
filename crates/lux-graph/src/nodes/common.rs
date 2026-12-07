//! Shared building blocks of the built-in nodes: descriptor constructors, the common
//! generator params (02 §15.0: `intensity`, `white`, `speed`, `sync`, `phase_offset`), phase
//! drivers for kernel control parts and small IR helpers.

use lux_core::LinColor;
use lux_model::doc::graph::{PortType, PortTypeSpec, TypeClass, VarId};

use lux_core::Diagnostic;

use crate::context::EvalCtx;
use crate::ir::{IrBuilder, Op, PixelAttr, Val};
use crate::node::{KernelNode, NodeError};
use crate::params::ParamRefs;
use crate::registry::{
    BuildRequest, BuiltNode, NodeDescriptor, NodeType, ParamDescriptor, ParamKind, PortDescriptor,
    Unit,
};
use crate::state::{NodeState, PhaseState, StateDesc};

/// Table-driven node type: a static descriptor, a build function and an optional state
/// declaration.
pub(crate) struct Def {
    /// Descriptor.
    pub desc: &'static NodeDescriptor,
    /// Builder.
    pub build: fn(&BuildRequest<'_>) -> Result<BuiltNode, Diagnostic>,
    /// State.
    pub state: Option<StateDesc>,
}

impl NodeType for Def {
    fn descriptor(&self) -> &NodeDescriptor {
        self.desc
    }
    fn build(&self, req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
        (self.build)(req)
    }
    fn state_desc(&self) -> Option<StateDesc> {
        self.state
    }
}

/// Lowering function of a [`Kern`].
pub(crate) type LowerFn<C> = fn(&mut IrBuilder, &ParamRefs, &C) -> Result<(), Diagnostic>;
/// Control-part function of a [`Kern`].
pub(crate) type PrepareFn<C> = fn(&C, &EvalCtx<'_>, &mut [f32], Option<&mut dyn NodeState>);

/// Generic kernel node: build-time config `C`, a lowering function and an optional per-frame
/// control part.
pub(crate) struct Kern<C: Send + 'static> {
    /// Build-time config.
    pub cfg: C,
    /// Lowering.
    pub lower: LowerFn<C>,
    /// Derived uniform count.
    pub derived: u32,
    /// Control part.
    pub prepare: Option<PrepareFn<C>>,
}

impl<C: Send + 'static> Kern<C> {
    /// Boxed as a [`BuiltNode`].
    pub(crate) fn built(cfg: C, lower: LowerFn<C>) -> BuiltNode {
        BuiltNode::Kernel(Box::new(Self {
            cfg,
            lower,
            derived: 0,
            prepare: None,
        }))
    }

    /// Boxed as a [`BuiltNode`] with a control part.
    pub(crate) fn built_with(
        cfg: C,
        lower: LowerFn<C>,
        derived: u32,
        prepare: PrepareFn<C>,
    ) -> BuiltNode {
        BuiltNode::Kernel(Box::new(Self {
            cfg,
            lower,
            derived,
            prepare: Some(prepare),
        }))
    }
}

impl<C: Send + 'static> KernelNode for Kern<C> {
    fn derived_len(&self) -> u32 {
        self.derived
    }
    fn lower(&self, b: &mut IrBuilder, params: &ParamRefs) -> Result<(), Diagnostic> {
        (self.lower)(b, params, &self.cfg)
    }
    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        derived: &mut [f32],
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        if let Some(f) = self.prepare {
            f(&self.cfg, cx, derived, state);
        }
        Ok(())
    }
}

/// State declaration of nodes with a phase accumulator.
pub(crate) const fn phase_state(ty: &str) -> StateDesc {
    StateDesc {
        fingerprint: fingerprint(ty, 1),
        cpu: Some(PhaseState::boxed),
        per_pixel_elems: 0,
        reset_on_launch: true,
    }
}

/// Port with a fixed type.
pub(crate) const fn port(
    key: &'static str,
    label: &'static str,
    ty: PortType,
    required: bool,
) -> PortDescriptor {
    PortDescriptor {
        key,
        label,
        ty: PortTypeSpec::Exact(ty),
        required,
    }
}

/// Port typed by variable 0 of class `class`.
pub(crate) const fn var_port(
    key: &'static str,
    label: &'static str,
    class: TypeClass,
    required: bool,
) -> PortDescriptor {
    PortDescriptor {
        key,
        label,
        ty: PortTypeSpec::Var {
            id: VarId(0),
            class,
        },
        required,
    }
}

/// Live float param.
pub(crate) const fn float(
    key: &'static str,
    label: &'static str,
    min: f32,
    max: f32,
    default: f32,
    unit: Unit,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Float {
            min,
            max,
            default,
            unit,
        },
        modulatable: true,
        doc,
    }
}

/// Live colour param.
pub(crate) const fn color(
    key: &'static str,
    label: &'static str,
    default: LinColor,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Color { default },
        modulatable: true,
        doc,
    }
}

/// Bool param.
pub(crate) const fn boolean(
    key: &'static str,
    label: &'static str,
    default: bool,
    modulatable: bool,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Bool { default },
        modulatable,
        doc,
    }
}

/// Enum param; `modulatable = false` makes it structural (read at lowering time).
pub(crate) const fn enumeration(
    key: &'static str,
    label: &'static str,
    options: &'static [(&'static str, &'static str)],
    default: u32,
    modulatable: bool,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Enum { options, default },
        modulatable,
        doc,
    }
}

/// Structural integer param.
pub(crate) const fn int(
    key: &'static str,
    label: &'static str,
    min: i32,
    max: i32,
    default: i32,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Int { min, max, default },
        modulatable: false,
        doc,
    }
}

/// Structural text param.
pub(crate) const fn text(
    key: &'static str,
    label: &'static str,
    default: &'static str,
    doc: &'static str,
) -> ParamDescriptor {
    ParamDescriptor {
        key,
        label,
        kind: ParamKind::Text { default },
        modulatable: false,
        doc,
    }
}

/// Seed param (live; integer-valued).
pub(crate) const fn seed() -> ParamDescriptor {
    ParamDescriptor {
        key: "seed",
        label: "Seed",
        kind: ParamKind::Seed,
        modulatable: true,
        doc: "Random seed, mixed with the graph seed and node id.",
    }
}

/// `intensity` (02 §15.0).
pub(crate) const INTENSITY: ParamDescriptor = float(
    "intensity",
    "Intensity",
    0.0,
    4.0,
    1.0,
    Unit::None,
    "Colour gain (values above 1 use HDR headroom).",
);
/// `white` (02 §15.0).
pub(crate) const WHITE: ParamDescriptor = float(
    "white",
    "White",
    0.0,
    1.0,
    0.0,
    Unit::None,
    "Explicit white request written to the W channel (02 §22.4).",
);
/// `phase_offset` (02 §15.0).
pub(crate) const PHASE_OFFSET: ParamDescriptor = float(
    "phase_offset",
    "Phase offset",
    0.0,
    1.0,
    0.0,
    Unit::None,
    "Phase offset in turns.",
);
/// `sync`: speed counts cycles per beat instead of cycles per second.
pub(crate) const SYNC: ParamDescriptor = boolean(
    "sync",
    "Beat sync",
    false,
    true,
    "When on, speed is in cycles per beat and the phase locks to the transport beat.",
);

/// Speed param in cycles per second (or per beat with `sync`).
pub(crate) const fn speed(default: f32) -> ParamDescriptor {
    float(
        "speed",
        "Speed",
        -100.0,
        100.0,
        default,
        Unit::Hz,
        "Cycles per second (per beat when sync is on).",
    )
}

/// Coordinate modes shared by spatial generators.
pub(crate) const COORD_MODES: &[(&str, &str)] = &[
    ("x", "Stage X"),
    ("y", "Stage Y"),
    ("z", "Stage Z"),
    ("strand", "Along strand"),
    ("prop", "Along prop"),
    ("pixel", "Pixel index"),
];

/// Normalised coordinate for [`COORD_MODES`] index `mode`.
pub(crate) fn coord(b: &mut IrBuilder, mode: u32) -> Val {
    b.attr(match mode {
        0 => PixelAttr::PosNormX,
        1 => PixelAttr::PosNormY,
        2 => PixelAttr::PosNormZ,
        3 => PixelAttr::StrandU,
        4 => PixelAttr::PropU,
        _ => PixelAttr::PixelU,
    })
}

/// Param value (or 0 if the node has no such param).
pub(crate) fn pv(b: &mut IrBuilder, p: &ParamRefs, key: &str) -> Val {
    match p.offset(key) {
        Some(o) => b.param(o),
        None => b.konst(0.0),
    }
}

/// Colour param as `[r, g, b, w]`.
pub(crate) fn pcolor(b: &mut IrBuilder, p: &ParamRefs, key: &str) -> [Val; 4] {
    match p.offset(key) {
        Some(o) => [0, 1, 2, 3].map(|k| b.param(o + k)),
        None => {
            let z = b.konst(0.0);
            [z; 4]
        }
    }
}

/// Emits an opaque generator output: `rgb · intensity`, `W = (w + white) · intensity`, α = 1.
pub(crate) fn emit_opaque(b: &mut IrBuilder, p: &ParamRefs, rgbw: [Val; 4]) {
    let i = pv(b, p, "intensity");
    let white = pv(b, p, "white");
    let w = b.add(rgbw[3], white);
    let r = b.mul(rgbw[0], i);
    let g = b.mul(rgbw[1], i);
    let bl = b.mul(rgbw[2], i);
    let w = b.mul(w, i);
    let one = b.konst(1.0);
    b.output([r, g, bl, w, one]);
}

/// Mixes two colours.
pub(crate) fn mix4(b: &mut IrBuilder, a: [Val; 4], c: [Val; 4], t: Val) -> [Val; 4] {
    [0, 1, 2, 3].map(|k| b.mix(a[k], c[k], t))
}

/// Anti-aliased periodic pulse, the shared profile of the chase nodes.
///
/// `m ∈ [0, period)` is the position behind the start of the current pulse and `px` the size of
/// one pixel, both in the same unit. The pulse occupies `[0, width)`; its rising edge ramps up
/// over `rise` and its falling edge down over `fall` (smoothstep), and **every edge ramps over
/// at least one pixel**: the rising ramp spans `[min(0, rise − px), rise]`, the falling ramp
/// `[min(width − fall, width − px), width]`. With ramps of a pixel or more this is exactly the
/// former soft profile; a hard edge (ramp 0) becomes the one-pixel box-filter coverage of the
/// edge (a pixel `[m, m + 1)` fully inside is 1, one fully outside 0), so a pulse aligned to
/// whole pixels still renders crisply while a moving pulse moves smoothly. The next pulse's
/// rising edge, which reaches back over the wrap by up to one pixel, is added, so the result
/// is continuous in `m` everywhere, wrap included (for `width ≤ period`).
///
/// This is the conditioning rule of `Op::Div`: the pulse changes by at most ~1.5 per pixel of
/// `m`, so a last-bit difference in `m` between the CPU and a GPU moves the output by
/// ~1e-6 instead of switching a pixel fully on or off. A zero (or negative) width renders 0.
pub(crate) fn aa_pulse(
    b: &mut IrBuilder,
    m: Val,
    period: Val,
    width: Val,
    rise: Val,
    fall: Val,
    px: Val,
) -> Val {
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let r_lo = b.sub(rise, px);
    let r_lo = b.min(r_lo, zero);
    let f_soft = b.sub(width, fall);
    let f_px = b.sub(width, px);
    let f_lo = b.min(f_soft, f_px);
    let shape = |b: &mut IrBuilder, y: Val| {
        let up = b.smoothstep(r_lo, rise, y);
        let down = b.smoothstep(f_lo, width, y);
        let keep = b.sub(one, down);
        b.mul(up, keep)
    };
    let here = shape(b, m);
    let ahead = b.sub(m, period);
    let next = shape(b, ahead);
    let k = b.add(here, next);
    let has = b.bin(Op::Lt, zero, width);
    b.mul(k, has)
}

/// Scales a colour.
pub(crate) fn scale4(b: &mut IrBuilder, a: [Val; 4], t: Val) -> [Val; 4] {
    a.map(|x| b.mul(x, t))
}

/// Param-block offsets of the phase params of a node.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct PhaseParams {
    speed: Option<u32>,
    sync: Option<u32>,
    offset: Option<u32>,
}

impl PhaseParams {
    /// Looks up `speed`, `sync` and `phase_offset`.
    pub(crate) fn of(p: &ParamRefs) -> Self {
        Self {
            speed: p.offset("speed"),
            sync: p.offset("sync"),
            offset: p.offset("phase_offset"),
        }
    }

    /// Current phase in turns, `[0, 1)`: free-running integration of `speed · dt` (02 §7.6
    /// T3), or `fract(beat · speed)` when `sync` is on (re-locks instantly, F13).
    /// `scale` multiplies the speed (e.g. `1 / period` for speeds given in pixels).
    pub(crate) fn phase(
        &self,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
        scale: f64,
    ) -> f64 {
        let get = |o: Option<u32>| o.map_or(0.0, |o| cx.params.f32(o as usize));
        let speed = f64::from(get(self.speed)) * scale;
        let offset = f64::from(get(self.offset));
        let base = if get(self.sync) > 0.5 {
            let b = cx.fx.time.beat * speed;
            if b.is_finite() { b - b.floor() } else { 0.0 }
        } else {
            match state.and_then(|s| s.as_any_mut().downcast_mut::<PhaseState>()) {
                Some(ps) => ps.advance(speed, f64::from(cx.fx.time.dt)),
                None => {
                    let t = cx.fx.time.clip_t * speed;
                    if t.is_finite() { t - t.floor() } else { 0.0 }
                }
            }
        };
        let p = base + offset;
        p - p.floor()
    }
}

/// FNV-1a fingerprint of a state layout (type ref + layout version).
pub(crate) const fn fingerprint(ty: &str, version: u64) -> u64 {
    let bytes = ty.as_bytes();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ version;
    let mut i = 0;
    while i < bytes.len() {
        h ^= bytes[i] as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
        i += 1;
    }
    h
}

/// A node seed reduced to an exact `f32` integer (`< 2^24`).
pub(crate) fn seed_f32(seed: u64, param: f32) -> f32 {
    let s = (seed ^ (seed >> 24) ^ (seed >> 48)) as u32 ^ (param.max(0.0) as u32);
    (crate::ir::math::pcg(s) >> 8) as f32
}
