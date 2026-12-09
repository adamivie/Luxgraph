//! `gen.fire` (02 §15.1): per-strand heat diffusion ("upward along strand", the Fire2012
//! model) producing a `PixelSignal(Color)`, on both backends (`G/C`).
//!
//! # Model
//!
//! The simulation advances in fixed steps at `rate` Hz (frame-rate independent, at most 8
//! steps per frame). One step runs sequentially along every strand: each cell cools by a random
//! amount scaled by `cooling / height`, heat drifts up the strand, a random spark may ignite
//! near the base; then `wind` blends each strand with its neighbouring strand of the same prop.
//! Heat maps through a black → palette ramp (fire colours by default).
//!
//! # State
//!
//! * The heat is a **per-pixel** state buffer (slot `SLOT_PIXELS`, one `f32` per pixel, at the
//!   pixel's index): like kernel state and feedback history it is carried across recompiles
//!   (a param or graph edit keeps the fire burning) and follows its pixels through a stage
//!   `PixelRemap` (02 §8.5), on the CPU (`StateStore` + remap job) and on the GPU (the
//!   executor's state pool + gather) alike.
//! * The step clock ([`FireClock`]: step accumulator, step counter, pending clear) is node
//!   state (slot `SLOT_CUSTOM`), carried the same way. A reset (clip launch, panic) zeroes the
//!   clock and marks the heat for clearing on the next frame.
//!
//! # Random numbers
//!
//! A counter-based hash (PCG, [`crate::ir::math::pcg`]) of the node seed, the step counter,
//! the strand (its emitter's document id and ordinal, [`FireStrand::salt`]) and the cell
//! index: [`strand_key`] and the per-cell hashes below. No
//! generator state is carried, so the CPU arm and the GPU kernel ([`FIRE_WGSL`]) draw the
//! same numbers for the same seed and step, and integer-only decisions (spark or not, spark
//! cell) are bit-identical. The float arithmetic is the same sequence of operations on the
//! same inputs: every per-frame scalar is computed once on the CPU ([`CpuNode::prepare`]) and
//! read by both arms, and per-strand constants are precomputed at build.
//!
//! # GPU lowering
//!
//! [`CpuNode::gpu_lowering`] returns the build-time strand layout ([`FireGpu`]); the engine's
//! fire pass runs [`FIRE_WGSL`]: per step one invocation per strand advances it into a scratch
//! row (`sim`) and one per strand applies the wind and stores the heat (`wind`); then one
//! invocation per pixel maps heat to colour (`colour`). The control part
//! ([`CpuNode::prepare`]) runs on the CPU every frame and writes the [`derived`] values the
//! kernel reads (step count, step counter, seed, the composed params).

use std::any::Any;
use std::sync::Arc;

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, PortType};

use crate::context::EvalCtx;
use crate::ir::math::{pcg, unit};
use crate::node::{CpuIo, CpuNode, GpuLowering, NodeError, NodeEvent};
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor, Unit,
};
use crate::state::{NodeState, StateDesc};

use super::common::{Def, color, desc, fingerprint, float, int, port, seed, seed_f32};

/// `gen.fire` type ref.
pub const FIRE: &str = "lux.gen.fire@1";

/// Maximum simulation steps per frame (a long stall does not stall the Render thread).
pub const MAX_STEPS: u32 = 8;

/// "No neighbour" in [`FireStrand::prev`] / [`FireStrand::next`].
pub const NONE: u32 = u32::MAX;

/// Layout of the derived values the control part writes each frame (offsets from the node's
/// derived range start; read by the CPU arm and [`FIRE_WGSL`]).
pub mod derived {
    /// Steps to run this frame (`0..=MAX_STEPS`).
    pub const STEPS: usize = 0;
    /// Step counter of the first step, low 16 bits.
    pub const STEP_LO: usize = 1;
    /// Step counter of the first step, high 16 bits.
    pub const STEP_HI: usize = 2;
    /// Seed, low 16 bits.
    pub const SEED_LO: usize = 3;
    /// Seed, high 16 bits.
    pub const SEED_HI: usize = 4;
    /// `cooling / height`.
    pub const COOLING: usize = 5;
    /// Spark probability per step.
    pub const SPARKING: usize = 6;
    /// Wind in `[-1, 1]`.
    pub const WIND: usize = 7;
    /// Output gain (`intensity`).
    pub const GAIN: usize = 8;
    /// `white`.
    pub const WHITE: usize = 9;
    /// 1 when the heat must be zeroed before this frame's steps (after a reset).
    pub const CLEAR: usize = 10;
    /// 1 when the node runs; 0 (a failed control part: the runtime zeroes the range) renders
    /// transparent black, like the CPU's cleared output.
    pub const ENABLED: usize = 11;
    /// Palette colours 1..4, RGBW each.
    pub const COLORS: usize = 12;
    /// Number of derived values.
    pub const LEN: usize = 28;
}

const FIRE_PARAMS: &[ParamDescriptor] = &[
    float(
        "cooling",
        "Cooling",
        0.0,
        1.0,
        0.35,
        Unit::None,
        "How fast heat fades as it rises.",
    ),
    float(
        "sparking",
        "Sparking",
        0.0,
        1.0,
        0.5,
        Unit::None,
        "Probability of a new spark per step.",
    ),
    float(
        "height",
        "Height",
        0.05,
        4.0,
        1.0,
        Unit::None,
        "Flame height relative to the strand (divides the cooling).",
    ),
    float(
        "wind",
        "Wind",
        -1.0,
        1.0,
        0.0,
        Unit::None,
        "Blows heat towards the next (+) or previous (−) strand of the same prop.",
    ),
    float(
        "rate",
        "Step rate",
        1.0,
        240.0,
        60.0,
        Unit::Hz,
        "Simulation steps per second.",
    ),
    int(
        "stops",
        "Stops",
        2,
        4,
        4,
        "Palette colours above black (structural).",
    ),
    color(
        "color_1",
        "Colour 1",
        LinColor::rgb(0.5, 0.0, 0.0),
        "Coolest flame colour.",
    ),
    color(
        "color_2",
        "Colour 2",
        LinColor::rgb(1.0, 0.25, 0.0),
        "Second flame colour.",
    ),
    color(
        "color_3",
        "Colour 3",
        LinColor::rgb(1.0, 0.8, 0.1),
        "Third flame colour.",
    ),
    color(
        "color_4",
        "Colour 4",
        LinColor::rgb(1.0, 1.0, 0.8),
        "Hottest flame colour.",
    ),
    seed(),
    float(
        "intensity",
        "Intensity",
        0.0,
        4.0,
        1.0,
        Unit::None,
        "Output scale.",
    ),
    float(
        "white",
        "White",
        0.0,
        1.0,
        0.0,
        Unit::None,
        "Added to the W channel of lit pixels.",
    ),
];

static FIRE_DESC: NodeDescriptor = desc(
    FIRE,
    Category::Generator,
    "Fire",
    "Flames rising along every strand: per-strand heat diffusion with cooling, sparks at the \
     base and wind between neighbouring strands. Runs on both backends; the heat is kept per \
     pixel across edits.",
    &[],
    &[port(
        "out",
        "Out",
        PortType::PixelSignal(Elem::Color),
        false,
    )],
    FIRE_PARAMS,
);

/// One strand of the fire layout.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct FireStrand {
    /// First entry of the strand in [`FireLayout::list`] (also its scratch row).
    pub off: u32,
    /// Pixels on the strand.
    pub len: u32,
    /// Previous strand of the same emitter (wind > 0 blows from it), or [`NONE`].
    pub prev: u32,
    /// Next strand of the same emitter (wind < 0 blows from it), or [`NONE`].
    pub next: u32,
    /// `10 / len`: the strand's cooling scale (per-step max cooling is
    /// `cooling · cool_k + 0.008`).
    pub cool_k: f32,
    /// RNG salt of the strand: a hash of its emitter's document id and its ordinal within
    /// the emitter, so a strand keeps its random stream when other emitters are added,
    /// removed or reordered (its heat follows its pixels through the remap, and so does the
    /// rest of its simulation).
    pub salt: u32,
}

/// The strands of the stage in fire order, built once per compile from the `PixelTable`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FireLayout {
    /// Strands.
    pub strands: Box<[FireStrand]>,
    /// Pixel indices of every strand, base first, strand after strand.
    pub list: Box<[u32]>,
    /// One bit per stage pixel: set when the pixel is on a strand (bit `i & 31` of word
    /// `i >> 5`). Other pixels render black.
    pub mask: Box<[u32]>,
    /// Stage pixel count.
    pub pixels: u32,
}

impl FireLayout {
    /// Builds the layout from the stage table: every strand with pixels (contiguous or index
    /// list), each pixel at most once (a pixel already claimed by an earlier strand is
    /// skipped, so strands never share heat cells).
    #[must_use]
    pub fn from_table(t: &lux_stage::PixelTable) -> Self {
        let pixels = t.len;
        let mut mask = vec![0u32; (pixels as usize).div_ceil(32)];
        let mut list: Vec<u32> = Vec::new();
        let mut strands: Vec<FireStrand> = Vec::new();
        let mut emitters: Vec<u32> = Vec::new();
        // Strand ordinal within its emitter (table order, empty strands included).
        let mut ordinal = 0u32;
        let mut last_emitter = None;
        for s in &t.strands {
            if last_emitter == Some(s.emitter) {
                ordinal += 1;
            } else {
                ordinal = 0;
                last_emitter = Some(s.emitter);
            }
            if s.len == 0 {
                continue;
            }
            let off = list.len() as u32;
            for k in 0..s.len {
                let i = if s.stride == 0 {
                    t.strand_list
                        .get((s.list_offset + k) as usize)
                        .copied()
                        .map(i64::from)
                } else {
                    Some(i64::from(s.first) + i64::from(k) * i64::from(s.stride))
                };
                let Some(i) = i
                    .and_then(|i| u32::try_from(i).ok())
                    .filter(|&i| i < pixels)
                else {
                    continue;
                };
                let (w, b) = ((i >> 5) as usize, 1u32 << (i & 31));
                if mask[w] & b != 0 {
                    continue;
                }
                mask[w] |= b;
                list.push(i);
            }
            let len = list.len() as u32 - off;
            if len == 0 {
                continue;
            }
            strands.push(FireStrand {
                off,
                len,
                prev: NONE,
                next: NONE,
                cool_k: 10.0 / len as f32,
                salt: pcg(emitter_salt(t, s.emitter) ^ pcg(ordinal)),
            });
            emitters.push(s.emitter);
        }
        for i in 1..strands.len() {
            if emitters[i] == emitters[i - 1] {
                strands[i].prev = (i - 1) as u32;
                strands[i - 1].next = i as u32;
            }
        }
        Self {
            strands: strands.into_boxed_slice(),
            list: list.into_boxed_slice(),
            mask: mask.into_boxed_slice(),
            pixels,
        }
    }

    /// True if pixel `i` is on a strand.
    #[inline]
    #[must_use]
    pub fn lit(&self, i: usize) -> bool {
        self.mask
            .get(i >> 5)
            .is_some_and(|w| (w >> (i & 31)) & 1 != 0)
    }
}

/// Hash of the document id of emitter `e` (its dense index when the table carries no ids).
fn emitter_salt(t: &lux_stage::PixelTable, e: u32) -> u32 {
    use lux_model::doc::stage::EmitterId;
    let (tag, id) = match t.emitter_ids.get(e as usize) {
        Some(EmitterId::Prop(p)) => (1u32, p.to_u128()),
        Some(EmitterId::Fixture(f)) => (2, f.to_u128()),
        None => (3, u128::from(e)),
    };
    (0..4).fold(pcg(tag), |h, w| pcg(h ^ (id >> (32 * w)) as u32))
}

/// The GPU lowering of `gen.fire` ([`GpuLowering::Fire`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FireGpu {
    /// Strand layout (shared with the CPU arm).
    pub layout: Arc<FireLayout>,
    /// Palette stops above black (2..=4, structural).
    pub stops: u32,
}

/// The per-step hash of a strand with RNG salt `salt` ([`FireStrand::salt`]) at step counter
/// `counter` (counter-based RNG; the WGSL `strand_key` is the same).
#[inline]
#[must_use]
pub const fn strand_key(seed: u32, counter: u32, salt: u32) -> u32 {
    pcg(pcg(seed ^ pcg(counter)) ^ salt)
}

/// Salt of the spark hashes of a strand key.
const SPARK_SALT: u32 = 0x5a5a_5a5a;

/// Param offsets.
#[derive(Copy, Clone, Debug)]
struct Offs {
    cooling: usize,
    sparking: usize,
    height: usize,
    wind: usize,
    rate: usize,
    colors: [usize; 4],
    seed: usize,
    intensity: usize,
    white: usize,
}

/// The step clock of a fire node (node state, slot `SLOT_CUSTOM`; carried across recompiles).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FireClock {
    /// Fractional steps accumulated (`[0, 1)` after a frame).
    pub acc: f64,
    /// Steps run since the start (the RNG counter; wraps at 2³²).
    pub step: u32,
    /// The heat must be zeroed before the next steps (set by a reset).
    pub clear: bool,
}

impl FireClock {
    fn boxed() -> Box<dyn NodeState> {
        Box::new(Self::default())
    }
}

impl NodeState for FireClock {
    fn reset(&mut self) {
        *self = Self {
            clear: true,
            ..Self::default()
        };
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn migrate_into(&mut self, fresh: &mut dyn NodeState) -> bool {
        match fresh.as_any_mut().downcast_mut::<Self>() {
            Some(f) => {
                f.clone_from(self);
                true
            }
            None => false,
        }
    }
}

/// One frame's scalars (the derived values, [`derived`]).
#[derive(Copy, Clone, Debug)]
struct FrameVals {
    steps: u32,
    step: u32,
    seed: u32,
    cooling: f32,
    sparking: f32,
    wind: f32,
    gain: f32,
    white: f32,
    clear: bool,
    colors: [[f32; 4]; 4],
}

struct Fire {
    layout: Arc<FireLayout>,
    /// One value per list entry (the scratch row of each strand).
    scratch: Box<[f32]>,
    offs: Offs,
    stops: usize,
}

impl Fire {
    /// Advances the clock by this frame's `dt` and composes the frame's scalars.
    fn frame(&self, cx: &EvalCtx<'_>, clock: &mut FireClock) -> FrameVals {
        let p = cx.params;
        let rate = f64::from(p.f32(self.offs.rate).clamp(1.0, 240.0));
        clock.acc += f64::from(cx.fx.time.dt.max(0.0)) * rate;
        let steps = (clock.acc.floor().max(0.0) as u32).min(MAX_STEPS);
        clock.acc = (clock.acc - f64::from(steps)).clamp(0.0, 1.0);
        let step = clock.step;
        clock.step = clock.step.wrapping_add(steps);
        FrameVals {
            steps,
            step,
            seed: seed_f32(cx.seed, p.f32(self.offs.seed)) as u32,
            cooling: p.f32(self.offs.cooling).max(0.0) / p.f32(self.offs.height).max(0.05),
            sparking: p.f32(self.offs.sparking).clamp(0.0, 1.0),
            wind: p.f32(self.offs.wind).clamp(-1.0, 1.0),
            gain: p.f32(self.offs.intensity),
            white: p.f32(self.offs.white),
            clear: std::mem::take(&mut clock.clear),
            colors: self.offs.colors.map(|o| p.vec4(o)),
        }
    }

    /// One simulation step at RNG counter `counter` (CPU arm of `sim` + `wind`).
    fn advance(&mut self, heat: &mut [f32], f: &FrameVals, counter: u32) {
        let layout = &*self.layout;
        let list = &layout.list;
        let scratch = &mut self.scratch;
        // Cool, drift up, spark: each strand into its scratch row.
        for s in &*layout.strands {
            let (o, n) = (s.off as usize, s.len as usize);
            let key = strand_key(f.seed, counter, s.salt);
            let max_cool = f.cooling * s.cool_k + 0.008;
            let (mut c1, mut c2) = (0.0f32, 0.0f32);
            for k in 0..n {
                let r = unit(pcg(key.wrapping_add(k as u32)));
                let h = heat.get(list[o + k] as usize).copied().unwrap_or(0.0);
                let c = (h - r * max_cool).max(0.0);
                scratch[o + k] = if k >= 2 {
                    (c1 + 2.0 * c2) * (1.0 / 3.0)
                } else {
                    c
                };
                c2 = c1;
                c1 = c;
            }
            let sk = pcg(key ^ SPARK_SALT);
            if unit(pcg(sk)) < f.sparking {
                let y = ((((pcg(sk.wrapping_add(1)) >> 8) * 7) >> 24) as usize).min(n - 1);
                let add = 0.63 + 0.37 * unit(pcg(sk.wrapping_add(2)));
                scratch[o + y] = (scratch[o + y] + add).min(1.0);
            }
        }
        // Wind: blend each strand with its neighbour in the same prop, store the heat.
        let w = f.wind.abs() * 0.5;
        for s in &*layout.strands {
            let nb = if f.wind > 0.0 {
                s.prev
            } else if f.wind < 0.0 {
                s.next
            } else {
                NONE
            };
            let (m, t_off) = match layout.strands.get(nb as usize) {
                Some(t) => (s.len.min(t.len) as usize, t.off as usize),
                None => (0, 0),
            };
            let o = s.off as usize;
            for k in 0..s.len as usize {
                let mut v = scratch[o + k];
                if k < m {
                    let b = scratch[t_off + k];
                    v += (b - v) * w;
                }
                if let Some(h) = heat.get_mut(list[o + k] as usize) {
                    *h = v;
                }
            }
        }
    }
}

/// Heat → colour (black, then the palette stops): the CPU arm of the WGSL `colour`.
fn ramp(stops: usize, colors: &[[f32; 4]; 4], h: f32) -> [f32; 4] {
    let n = stops.clamp(2, 4);
    let x = h.clamp(0.0, 1.0) * n as f32;
    let k = (x.floor() as usize).min(n);
    let f = x - k as f32;
    let col = |i: usize| -> [f32; 4] {
        if i == 0 {
            [0.0; 4]
        } else {
            colors[(i - 1).min(3)]
        }
    };
    let (a, b) = (col(k), col((k + 1).min(n)));
    std::array::from_fn(|c| a[c] + (b[c] - a[c]) * f)
}

fn clock_of(state: Option<&mut dyn NodeState>) -> Option<&mut FireClock> {
    state.and_then(|s| s.as_any_mut().downcast_mut::<FireClock>())
}

impl CpuNode for Fire {
    fn process(
        &mut self,
        io: &mut CpuIo<'_>,
        cx: &EvalCtx<'_>,
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let clock = clock_of(state).ok_or(NodeError::ResourceUnavailable)?;
        let f = self.frame(cx, clock);
        let heat = io
            .pixel_state
            .as_deref_mut()
            .ok_or(NodeError::ResourceUnavailable)?;
        if f.clear {
            heat.fill(0.0);
        }
        for j in 0..f.steps {
            self.advance(heat, &f, f.step.wrapping_add(j));
        }
        let Some(out) = io.frame_out.as_mut() else {
            return Ok(());
        };
        let layout = &*self.layout;
        for i in 0..out.r.len() {
            let (h, lit) = (heat.get(i).copied().unwrap_or(0.0), layout.lit(i));
            let c = if lit {
                let c = ramp(self.stops, &f.colors, h);
                [
                    c[0] * f.gain,
                    c[1] * f.gain,
                    c[2] * f.gain,
                    (c[3] + f.white * h.min(1.0)) * f.gain,
                ]
            } else {
                [0.0; 4]
            };
            out.r[i] = c[0];
            out.g[i] = c[1];
            out.b[i] = c[2];
            out.w[i] = c[3];
            out.a[i] = 1.0;
        }
        Ok(())
    }

    fn on_event(&mut self, ev: NodeEvent, state: Option<&mut dyn NodeState>) {
        if matches!(ev, NodeEvent::ClipLaunch | NodeEvent::ClipRetrigger)
            && let Some(c) = clock_of(state)
        {
            c.reset();
        }
    }

    fn gpu_lowering(&self) -> Option<GpuLowering> {
        Some(GpuLowering::Fire(FireGpu {
            layout: Arc::clone(&self.layout),
            stops: self.stops as u32,
        }))
    }

    fn derived_len(&self) -> u32 {
        derived::LEN as u32
    }

    fn prepare(
        &mut self,
        cx: &EvalCtx<'_>,
        out: &mut [f32],
        state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let clock = clock_of(state).ok_or(NodeError::ResourceUnavailable)?;
        let f = self.frame(cx, clock);
        let d = out
            .get_mut(..derived::LEN)
            .ok_or(NodeError::ResourceUnavailable)?;
        let lo = |v: u32| (v & 0xffff) as f32;
        let hi = |v: u32| (v >> 16) as f32;
        d[derived::STEPS] = f.steps as f32;
        d[derived::STEP_LO] = lo(f.step);
        d[derived::STEP_HI] = hi(f.step);
        d[derived::SEED_LO] = lo(f.seed);
        d[derived::SEED_HI] = hi(f.seed);
        d[derived::COOLING] = f.cooling;
        d[derived::SPARKING] = f.sparking;
        d[derived::WIND] = f.wind;
        d[derived::GAIN] = f.gain;
        d[derived::WHITE] = f.white;
        d[derived::CLEAR] = if f.clear { 1.0 } else { 0.0 };
        d[derived::ENABLED] = 1.0;
        for (k, c) in f.colors.iter().enumerate() {
            d[derived::COLORS + 4 * k..derived::COLORS + 4 * k + 4].copy_from_slice(c);
        }
        Ok(())
    }
}

fn build_fire(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let layout = Arc::new(FireLayout::from_table(req.stage.table()));
    let p = req.params;
    let o = |k: &str| p.offset(k).unwrap_or(0) as usize;
    let offs = Offs {
        cooling: o("cooling"),
        sparking: o("sparking"),
        height: o("height"),
        wind: o("wind"),
        rate: o("rate"),
        colors: [o("color_1"), o("color_2"), o("color_3"), o("color_4")],
        seed: o("seed"),
        intensity: o("intensity"),
        white: o("white"),
    };
    Ok(BuiltNode::Cpu(Box::new(Fire {
        scratch: vec![0.0; layout.list.len()].into_boxed_slice(),
        layout,
        offs,
        stops: p.index("stops").clamp(2, 4) as usize,
    })))
}

/// WGSL of the fire kernel (entry points `sim`, `wind`, `colour`; bindings documented in the
/// engine's fire pass). Mirrors [`Fire::advance`] and the colour loop of `process` operation
/// for operation.
pub fn fire_wgsl() -> String {
    format!(
        "const D_STEP_LO: u32 = {}u;\nconst D_STEP_HI: u32 = {}u;\nconst D_SEED_LO: u32 = {}u;\n\
         const D_SEED_HI: u32 = {}u;\nconst D_COOLING: u32 = {}u;\nconst D_SPARKING: u32 = {}u;\n\
         const D_WIND: u32 = {}u;\nconst D_GAIN: u32 = {}u;\nconst D_WHITE: u32 = {}u;\n\
         const D_ENABLED: u32 = {}u;\nconst D_COLORS: u32 = {}u;\nconst SPARK_SALT: u32 = {}u;\n{}\n{}",
        derived::STEP_LO,
        derived::STEP_HI,
        derived::SEED_LO,
        derived::SEED_HI,
        derived::COOLING,
        derived::SPARKING,
        derived::WIND,
        derived::GAIN,
        derived::WHITE,
        derived::ENABLED,
        derived::COLORS,
        SPARK_SALT,
        crate::wgsl::pack::PACK_WGSL,
        FIRE_WGSL
    )
}

/// The kernel body ([`fire_wgsl`] prepends the derived-layout constants).
pub const FIRE_WGSL: &str = r"
struct Cfg { n_strands: u32, n_pixels: u32, d_off: u32, stops: u32 }
struct Strand { off: u32, len: u32, prev: u32, next: u32, cool_k: f32, salt: u32, p1: u32, p2: u32 }
struct StepIx { index: u32, p0: u32, p1: u32, p2: u32 }

@group(0) @binding(0) var<storage, read> derived: array<f32>;
@group(0) @binding(1) var<uniform> cfg: Cfg;
@group(0) @binding(2) var<storage, read> strands: array<Strand>;
@group(0) @binding(3) var<storage, read> list: array<u32>;
@group(0) @binding(4) var<storage, read> mask: array<u32>;
@group(1) @binding(0) var<storage, read_write> heat: array<f32>;
@group(1) @binding(1) var<storage, read_write> scratch: array<f32>;
@group(1) @binding(2) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(1) @binding(3) var<storage, read_write> out_a: array<f32>;
@group(2) @binding(0) var<uniform> stepix: StepIx;

const NONE: u32 = 0xffffffffu;

fn dv(i: u32) -> f32 { return derived[cfg.d_off + i]; }

fn pcg(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn unit(h: u32) -> f32 { return f32(h >> 8u) * (1.0 / 16777216.0); }

fn halves(lo: u32, hi: u32) -> u32 { return u32(dv(lo)) | (u32(dv(hi)) << 16u); }

fn strand_key(seed: u32, counter: u32, salt: u32) -> u32 {
    return pcg(pcg(seed ^ pcg(counter)) ^ salt);
}

/// The strand holding entry `e` of the strand-ordered pixel list, or NONE past the end.
/// Strands are stored in list order (`off` ascending, empty ones included): the last strand
/// whose `off` is at most `e`.
fn strand_of(e: u32) -> u32 {
    let n = cfg.n_strands;
    if (n == 0u) { return NONE; }
    let last = strands[n - 1u];
    if (e >= last.off + last.len) { return NONE; }
    var lo = 0u;
    var hi = n - 1u;
    while (lo < hi) {
        let mid = (lo + hi + 1u) / 2u;
        if (strands[mid].off <= e) { lo = mid; } else { hi = mid - 1u; }
    }
    return lo;
}

/// Pixel `k` of strand `st` after this step's cooling.
fn cooled(st: Strand, key: u32, max_cool: f32, k: u32) -> f32 {
    let r = unit(pcg(key + k));
    return max(heat[list[st.off + k]] - r * max_cool, 0.0);
}

// One invocation per strand pixel (the strand's serial loop of the CPU arm, element by
// element: each pixel's drift reads its two predecessors' cooled heat, recomputed here).
@compute @workgroup_size(256)
fn sim(@builtin(global_invocation_id) gid: vec3<u32>) {
    let e = gid.x;
    let s = strand_of(e);
    if (s == NONE) { return; }
    let st = strands[s];
    let n = st.len;
    if (e >= st.off + n) { return; }
    let k = e - st.off;
    let key = strand_key(halves(D_SEED_LO, D_SEED_HI), halves(D_STEP_LO, D_STEP_HI) + stepix.index, st.salt);
    let max_cool = dv(D_COOLING) * st.cool_k + 0.008;
    var v = cooled(st, key, max_cool, k);
    if (k >= 2u) {
        let c1 = cooled(st, key, max_cool, k - 1u);
        let c2 = cooled(st, key, max_cool, k - 2u);
        v = (c1 + 2.0 * c2) * (1.0 / 3.0);
    }
    let sk = pcg(key ^ SPARK_SALT);
    if (unit(pcg(sk)) < dv(D_SPARKING)) {
        let y = min(((pcg(sk + 1u) >> 8u) * 7u) >> 24u, n - 1u);
        if (k == y) {
            let add = 0.63 + 0.37 * unit(pcg(sk + 2u));
            v = min(v + add, 1.0);
        }
    }
    scratch[e] = v;
}

// One invocation per strand pixel: blend with the neighbouring strand, store into the heat.
@compute @workgroup_size(256)
fn wind(@builtin(global_invocation_id) gid: vec3<u32>) {
    let e = gid.x;
    let s = strand_of(e);
    if (s == NONE) { return; }
    let st = strands[s];
    if (e >= st.off + st.len) { return; }
    let k = e - st.off;
    let wnd = dv(D_WIND);
    var nb = NONE;
    if (wnd > 0.0) { nb = st.prev; } else if (wnd < 0.0) { nb = st.next; }
    let w = abs(wnd) * 0.5;
    var v = scratch[e];
    if (nb < cfg.n_strands) {
        let t = strands[nb];
        if (k < min(st.len, t.len)) {
            let b = scratch[t.off + k];
            v = v + (b - v) * w;
        }
    }
    heat[list[e]] = v;
}

fn col(i: u32) -> vec4<f32> {
    if (i == 0u) { return vec4<f32>(0.0); }
    let o = D_COLORS + 4u * (min(i, 4u) - 1u);
    return vec4<f32>(dv(o), dv(o + 1u), dv(o + 2u), dv(o + 3u));
}

@compute @workgroup_size(256)
fn colour(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= cfg.n_pixels) { return; }
    if (dv(D_ENABLED) == 0.0) {
        out_rgbw[i] = vec2<u32>(0u, 0u);
        out_a[i] = 0.0;
        return;
    }
    var c = vec4<f32>(0.0);
    if (((mask[i >> 5u] >> (i & 31u)) & 1u) != 0u) {
        let h = heat[i];
        let n = cfg.stops;
        let x = clamp(h, 0.0, 1.0) * f32(n);
        let k = min(u32(floor(x)), n);
        let f = x - f32(k);
        let a = col(k);
        let b = col(min(k + 1u, n));
        let r = a + (b - a) * f;
        let g = dv(D_GAIN);
        c = vec4<f32>(r.x * g, r.y * g, r.z * g, (r.w + dv(D_WHITE) * min(h, 1.0)) * g);
    }
    out_rgbw[i] = lux_pack4(c);
    out_a[i] = 1.0;
}
";

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &FIRE_DESC,
            build: build_fire,
            state: Some(StateDesc {
                fingerprint: fingerprint(FIRE, 2),
                cpu: Some(FireClock::boxed),
                per_pixel_elems: 1,
                reset_on_launch: true,
            }),
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fire_wgsl_validates() {
        let src = fire_wgsl();
        let module = naga::front::wgsl::parse_str(&src).unwrap_or_else(|e| {
            panic!("{}", e.emit_to_string(&src));
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{e:?}"));
        for entry in ["sim", "wind", "colour"] {
            assert!(
                module.entry_points.iter().any(|e| e.name == entry),
                "{entry}"
            );
        }
    }

    /// The RNG is counter-based: the same `(seed, step, strand)` always gives the same key,
    /// and neighbouring counters, strands and seeds give different ones.
    #[test]
    fn strand_keys_are_counter_based() {
        assert_eq!(strand_key(7, 100, 3), strand_key(7, 100, 3));
        assert_ne!(strand_key(7, 100, 3), strand_key(7, 101, 3));
        assert_ne!(strand_key(7, 100, 3), strand_key(7, 100, 4));
        assert_ne!(strand_key(7, 100, 3), strand_key(8, 100, 3));
    }

    #[test]
    fn ramp_is_black_at_zero_and_the_last_stop_at_one() {
        let colors = [
            [0.1, 0.2, 0.3, 0.0],
            [0.4, 0.5, 0.6, 0.0],
            [0.7; 4],
            [1.0; 4],
        ];
        assert_eq!(ramp(4, &colors, 0.0), [0.0; 4]);
        assert_eq!(ramp(4, &colors, 1.0), [1.0; 4]);
        assert_eq!(ramp(2, &colors, 1.0), colors[1]);
        assert_eq!(ramp(4, &colors, 0.25), colors[0]);
    }
}
