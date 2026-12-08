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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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
        ui: crate::registry::ParamUi::DEFAULT,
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

// ---------------------------------------------------------------------------------------------
// M1 catalogue helpers.

/// Descriptor shorthand for the table-driven M1 catalogue (deterministic, Black on error).
#[allow(clippy::too_many_arguments)]
pub(crate) const fn desc(
    ty: &'static str,
    category: crate::registry::Category,
    label: &'static str,
    doc: &'static str,
    inputs: &'static [PortDescriptor],
    outputs: &'static [PortDescriptor],
    params: &'static [ParamDescriptor],
) -> NodeDescriptor {
    NodeDescriptor {
        ty,
        category,
        label,
        doc,
        inputs: std::borrow::Cow::Borrowed(inputs),
        outputs: std::borrow::Cow::Borrowed(outputs),
        params: std::borrow::Cow::Borrowed(params),
        default_on_error: lux_model::doc::graph::ErrorPolicy::Black,
        deterministic: true,
    }
}

/// Port typed by `Lifted` variable 0 over element class `class` (02 §3.4): the element is the
/// join of the connected inputs' elements, and the value is a field as soon as any input is
/// per-pixel (control inputs broadcast).
pub(crate) const fn lifted_port(
    key: &'static str,
    label: &'static str,
    class: TypeClass,
    required: bool,
) -> PortDescriptor {
    PortDescriptor {
        key,
        label,
        ty: PortTypeSpec::Lifted {
            id: VarId(0),
            elem_class: class,
        },
        required,
    }
}

/// Rec. 709 luma of linear RGB plus the explicit white channel (white is achromatic light).
pub(crate) fn luma(b: &mut IrBuilder, c: [Val; 4]) -> Val {
    let kr = b.konst(0.2126);
    let kg = b.konst(0.7152);
    let kb = b.konst(0.0722);
    let y = b.mul(c[0], kr);
    let y = b.tri(Op::Fma, c[1], kg, y);
    let y = b.tri(Op::Fma, c[2], kb, y);
    b.add(y, c[3])
}

/// Straight (un-premultiplied) colour of input `port` and its α. Safe at α = 0 (the colour is
/// 0 there, as is every premultiplied colour of a transparent pixel).
pub(crate) fn straight(b: &mut IrBuilder, port: usize) -> ([Val; 4], Val) {
    let [r, g, bl, w, a] = b.input_rgbwa(port);
    ([r, g, bl, w].map(|c| b.div(c, a)), a)
}

/// Emits straight colour `c` with α `a` premultiplied.
pub(crate) fn emit_premul(b: &mut IrBuilder, c: [Val; 4], a: Val) {
    let o = c.map(|v| b.mul(v, a));
    b.output([o[0], o[1], o[2], o[3], a]);
}

/// `mix(a, b, t)` per channel of an RGBWA value.
pub(crate) fn mix5(b: &mut IrBuilder, x: [Val; 5], y: [Val; 5], t: Val) -> [Val; 5] {
    [0, 1, 2, 3, 4].map(|k| b.mix(x[k], y[k], t))
}

/// Palette stop count (structural, 2..=4); with [`PAL_1`] … [`PAL_4`] the palette params
/// read by [`palette`] (02 §15.0 palettes).
pub(crate) const PAL_STOPS: ParamDescriptor = int(
    "stops",
    "Palette stops",
    2,
    4,
    3,
    "Number of palette colours used (structural).",
);
/// Palette colour 1.
pub(crate) const PAL_1: ParamDescriptor = color(
    "color_1",
    "Colour 1",
    LinColor::rgb(1.0, 0.0, 0.0),
    "Palette colour 1.",
);
/// Palette colour 2.
pub(crate) const PAL_2: ParamDescriptor = color(
    "color_2",
    "Colour 2",
    LinColor::rgb(0.0, 1.0, 0.0),
    "Palette colour 2.",
);
/// Palette colour 3.
pub(crate) const PAL_3: ParamDescriptor = color(
    "color_3",
    "Colour 3",
    LinColor::rgb(0.0, 0.0, 1.0),
    "Palette colour 3.",
);
/// Palette colour 4.
pub(crate) const PAL_4: ParamDescriptor =
    color("color_4", "Colour 4", LinColor::WHITE, "Palette colour 4.");

/// Number of palette stops of a node built with [`PAL_STOPS`] (2..=4).
pub(crate) fn palette_stops(p: &ParamRefs) -> u32 {
    (p.scalar("stops") as u32).clamp(2, 4)
}

/// Palette lookup at `t` (turns): the stops are evenly spaced; `cyclic` wraps from the last
/// stop back to the first (period 1), otherwise `t` clamps to `[0, 1]` across the stops.
///
/// The lookup is a sum of tent weights `max(0, 1 − dist(x, k))`, so it is continuous in `t`
/// everywhere (no select or wrap feeds an edge; conditioning rule of `Op::Div`).
pub(crate) fn palette(
    b: &mut IrBuilder,
    p: &ParamRefs,
    stops: u32,
    t: Val,
    cyclic: bool,
) -> [Val; 4] {
    let keys = ["color_1", "color_2", "color_3", "color_4"];
    let n = stops.clamp(2, 4);
    let zero = b.konst(0.0);
    let one = b.konst(1.0);
    let x = if cyclic {
        let nf = b.konst(n as f32);
        let f = b.fract(t);
        b.mul(f, nf)
    } else {
        let last = b.konst((n - 1) as f32);
        let s = b.saturate(t);
        b.mul(s, last)
    };
    let mut acc = [zero; 4];
    for (k, key) in keys.iter().enumerate().take(n as usize) {
        let kf = b.konst(k as f32);
        let d = b.sub(x, kf);
        let mut d = b.un(Op::Abs, d);
        if cyclic {
            let nf = b.konst(n as f32);
            let wrap = b.sub(nf, d);
            d = b.min(d, wrap);
        }
        let wgt = b.sub(one, d);
        let wgt = b.max(wgt, zero);
        let c = pcolor(b, p, key);
        for ch in 0..4 {
            acc[ch] = b.tri(Op::Fma, c[ch], wgt, acc[ch]);
        }
    }
    acc
}

/// Writes the node phase (turns) into `derived[0]` (generic control part of phase nodes).
pub(crate) fn prepare_phase(
    p: &PhaseParams,
    cx: &EvalCtx<'_>,
    derived: &mut [f32],
    state: Option<&mut dyn NodeState>,
) {
    let ph = p.phase(cx, state, 1.0);
    if let Some(d) = derived.first_mut() {
        *d = ph as f32;
    }
}

/// Builds a phase-driven kernel whose lowering reads the phase as `derived(0)`.
pub(crate) fn phase_kernel<C>(cfg: C, lower: LowerFn<C>) -> BuiltNode
where
    C: AsRef<PhaseParams> + Send + 'static,
{
    Kern::built_with(cfg, lower, 1, |c, cx, d, s| {
        prepare_phase(c.as_ref(), cx, d, s);
    })
}

impl AsRef<Self> for PhaseParams {
    fn as_ref(&self) -> &Self {
        self
    }
}

/// Control-rate evaluation of a kernel lowering (02 §15.6 "Ctl / K"): when every input of a
/// lifted node is a control value, the same IR the kernel would run per pixel is lowered with
/// control bindings and interpreted once per frame. Both rates therefore share one semantics
/// ([`crate::ir::math::apply`]), exactly as the CPU VM's uniform prelude does.
pub(crate) struct ControlIr {
    prog: crate::ir::VmProgram,
    uregs: Box<[f32]>,
}

impl ControlIr {
    /// Lowers `lower` with every connected input bound to its control register.
    ///
    /// # Errors
    /// The lowering's diagnostic, or `E0701` when the lowering reads per-pixel values (a
    /// node with pixel attributes cannot run at control rate).
    pub(crate) fn build<C>(
        req: &BuildRequest<'_>,
        cfg: &C,
        lower: LowerFn<C>,
    ) -> Result<Self, Diagnostic> {
        use crate::ir::InputBinding;
        let bindings: smallvec::SmallVec<[InputBinding; 4]> = req
            .inputs
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                Some(_) => InputBinding::Control(u16::try_from(i).unwrap_or(u16::MAX)),
                None => InputBinding::None,
            })
            .collect();
        let mut b = IrBuilder::new(&bindings, (0, req.params.block_len()), (0, 0));
        lower(&mut b, req.params, cfg)?;
        let prog = b.finish()?;
        if !prog.varying.is_empty() {
            return Err(Diagnostic::error(
                "E0701",
                "control-rate lowering reads per-pixel values",
            ));
        }
        let uregs = vec![0.0; usize::from(prog.n_uregs).max(1)].into_boxed_slice();
        Ok(Self { prog, uregs })
    }
}

impl crate::node::ControlNode for ControlIr {
    fn eval(
        &mut self,
        io: &mut crate::node::ControlIo<'_>,
        cx: &EvalCtx<'_>,
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        use crate::ir::{Src, math};
        let fetch = |u: &[f32], s: Src| match s {
            Src::U(r) => u.get(usize::from(r)).copied().unwrap_or(0.0),
            Src::V(_) | Src::None => 0.0,
        };
        for insn in &self.prog.uniform {
            let v = match insn.op {
                Op::Const => f32::from_bits(insn.imm),
                Op::Param => cx.params.f32(insn.imm as usize),
                Op::Derived => 0.0,
                Op::CtlIn => io
                    .inputs
                    .get((insn.imm >> 8) as usize)
                    .and_then(|v| v.get((insn.imm & 0xff) as usize))
                    .copied()
                    .unwrap_or(0.0),
                op => math::apply(
                    op,
                    fetch(&self.uregs, insn.a),
                    fetch(&self.uregs, insn.b),
                    fetch(&self.uregs, insn.c),
                    insn.imm,
                ),
            };
            if let Some(d) = self.uregs.get_mut(usize::from(insn.dst)) {
                *d = v;
            }
        }
        let o = self.prog.outputs;
        let v = [0, 1, 2, 3].map(|k| fetch(&self.uregs, o[k]));
        if let Some(out) = io.outputs.first_mut() {
            *out = v.map(|x| if x.is_finite() { x } else { 0.0 });
        }
        Ok(())
    }
}

/// Builds a lifted node: a kernel when the resolved output is per-pixel, otherwise a
/// [`ControlIr`] running the same lowering at control rate.
///
/// # Errors
/// See [`ControlIr::build`].
pub(crate) fn lifted<C: Send + 'static>(
    req: &BuildRequest<'_>,
    cfg: C,
    lower: LowerFn<C>,
) -> Result<BuiltNode, Diagnostic> {
    let per_pixel = req
        .outputs
        .first()
        .is_some_and(|t| crate::types::is_pointwise(*t));
    if per_pixel {
        Ok(Kern::built(cfg, lower))
    } else {
        Ok(BuiltNode::Control(Box::new(ControlIr::build(
            req, &cfg, lower,
        )?)))
    }
}
