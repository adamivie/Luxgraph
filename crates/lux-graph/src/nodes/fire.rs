//! `gen.fire` (02 §15.1): per-strand heat diffusion ("upward along strand", the Fire2012
//! model) as an explicit CPU node producing a `PixelSignal(Color)`.
//!
//! Each strand keeps a heat array (preallocated at build from the PixelTable, so the Render
//! thread never allocates). The simulation advances in fixed steps at `rate` Hz (frame-rate
//! independent): every cell cools by a random amount scaled by `cooling / height`, heat drifts
//! up the strand, random sparks ignite near the base, and `wind` couples neighbouring strands
//! of the same prop. Heat maps through a black → palette ramp (fire colours by default). The
//! random stream is a deterministic hash of the node seed and the step counter. A recompile
//! restarts the fire from cold (it re-ignites within a second).

use lux_core::{Diagnostic, LinColor};
use lux_model::doc::graph::{Elem, PortType};

use crate::context::EvalCtx;
use crate::ir::math::{pcg, unit};
use crate::node::{CpuIo, CpuNode, NodeError, NodeEvent};
use crate::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor, Unit,
};
use crate::state::NodeState;

use super::common::{Def, color, desc, float, int, port, seed, seed_f32};

/// `gen.fire` type ref.
pub const FIRE: &str = "lux.gen.fire@1";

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
     base and wind between neighbouring strands (explicit CPU node).",
    &[],
    &[port(
        "out",
        "Out",
        PortType::PixelSignal(Elem::Color),
        false,
    )],
    FIRE_PARAMS,
);

/// One contiguous strand of the stage.
#[derive(Copy, Clone, Debug)]
struct Strand {
    first: u32,
    stride: i32,
    len: u32,
    heat: u32,
    emitter: u32,
}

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

struct Fire {
    strands: Box<[Strand]>,
    heat: Box<[f32]>,
    scratch: Box<[f32]>,
    offs: Offs,
    stops: usize,
    acc: f64,
    step: u64,
}

impl Fire {
    fn rand(&self, seed: u32, salt: u32) -> f32 {
        unit(pcg(seed ^ pcg((self.step as u32) ^ pcg(salt))))
    }

    fn advance(&mut self, cx: &EvalCtx<'_>, seed: u32) {
        let p = cx.params;
        let cooling = p.f32(self.offs.cooling).max(0.0) / p.f32(self.offs.height).max(0.05);
        let sparking = p.f32(self.offs.sparking).clamp(0.0, 1.0);
        let wind = p.f32(self.offs.wind).clamp(-1.0, 1.0);
        for si in 0..self.strands.len() {
            let s = self.strands[si];
            let (o, n) = (s.heat as usize, s.len as usize);
            if n == 0 {
                continue;
            }
            // Cool.
            let max_cool = cooling * 10.0 / n as f32 + 0.008;
            for k in 0..n {
                let r = self.rand(seed, (si as u32) << 12 ^ k as u32);
                let h = &mut self.heat[o + k];
                *h = (*h - r * max_cool).max(0.0);
            }
            // Drift up.
            for k in (2..n).rev() {
                self.heat[o + k] =
                    (self.heat[o + k - 1] + 2.0 * self.heat[o + k - 2]) * (1.0 / 3.0);
            }
            // Spark near the base.
            if self.rand(seed, 0x5a5a_0000 ^ si as u32) < sparking {
                let y = ((self.rand(seed, 0x0f0f_0000 ^ si as u32) * 7.0) as usize).min(n - 1);
                let add = 0.63 + 0.37 * self.rand(seed, 0x3c3c_0000 ^ si as u32);
                self.heat[o + y] = (self.heat[o + y] + add).min(1.0);
            }
        }
        // Wind: blend each strand with its neighbour in the same prop.
        if wind != 0.0 {
            self.scratch.copy_from_slice(&self.heat);
            let w = wind.abs() * 0.5;
            for si in 0..self.strands.len() {
                let nb = if wind > 0.0 {
                    si.checked_sub(1)
                } else {
                    Some(si + 1)
                };
                let (Some(nb), s) = (nb, self.strands[si]) else {
                    continue;
                };
                let Some(t) = self.strands.get(nb).copied() else {
                    continue;
                };
                if t.emitter != s.emitter {
                    continue;
                }
                for k in 0..s.len.min(t.len) as usize {
                    let a = self.scratch[s.heat as usize + k];
                    let b = self.scratch[t.heat as usize + k];
                    self.heat[s.heat as usize + k] = a + (b - a) * w;
                }
            }
        }
        self.step = self.step.wrapping_add(1);
    }

    /// Heat → colour: black, then the palette stops.
    fn ramp(&self, cx: &EvalCtx<'_>, h: f32) -> [f32; 4] {
        let n = self.stops.clamp(2, 4);
        let x = h.clamp(0.0, 1.0) * n as f32;
        let k = (x.floor() as usize).min(n);
        let f = x - k as f32;
        let col = |i: usize| -> [f32; 4] {
            if i == 0 {
                [0.0; 4]
            } else {
                cx.params.vec4(self.offs.colors[(i - 1).min(3)])
            }
        };
        let (a, b) = (col(k), col((k + 1).min(n)));
        std::array::from_fn(|c| a[c] + (b[c] - a[c]) * f)
    }
}

impl CpuNode for Fire {
    fn process(
        &mut self,
        io: &mut CpuIo<'_>,
        cx: &EvalCtx<'_>,
        _: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let p = cx.params;
        let seed = seed_f32(cx.seed, p.f32(self.offs.seed)) as u32;
        let rate = f64::from(p.f32(self.offs.rate).clamp(1.0, 240.0));
        self.acc += f64::from(cx.fx.time.dt.max(0.0)) * rate;
        // At most 8 steps per frame (a long stall does not stall the Render thread).
        let steps = (self.acc.floor() as u32).min(8);
        self.acc = (self.acc - f64::from(steps)).clamp(0.0, 1.0);
        for _ in 0..steps {
            self.advance(cx, seed);
        }
        let Some(out) = io.frame_out.as_mut() else {
            return Ok(());
        };
        let gain = p.f32(self.offs.intensity);
        let white = p.f32(self.offs.white);
        for x in [
            &mut *out.r,
            &mut *out.g,
            &mut *out.b,
            &mut *out.w,
            &mut *out.a,
        ] {
            x.fill(0.0);
        }
        out.a.fill(1.0);
        for s in &self.strands {
            for k in 0..s.len {
                let i = i64::from(s.first) + i64::from(k) * i64::from(s.stride);
                let Ok(i) = usize::try_from(i) else { continue };
                if i >= out.r.len() {
                    continue;
                }
                let h = self.heat[(s.heat + k) as usize];
                let c = self.ramp(cx, h);
                out.r[i] = c[0] * gain;
                out.g[i] = c[1] * gain;
                out.b[i] = c[2] * gain;
                out.w[i] = (c[3] + white * h.min(1.0)) * gain;
            }
        }
        Ok(())
    }

    fn on_event(&mut self, ev: NodeEvent, _: Option<&mut dyn NodeState>) {
        if matches!(ev, NodeEvent::ClipLaunch | NodeEvent::ClipRetrigger) {
            self.heat.fill(0.0);
            self.acc = 0.0;
            self.step = 0;
        }
    }
}

fn build_fire(req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
    let t = req.stage.table();
    let mut strands = Vec::new();
    let mut total = 0u32;
    for s in t.strands.iter().filter(|s| s.stride != 0 && s.len > 0) {
        strands.push(Strand {
            first: s.first,
            stride: s.stride,
            len: s.len,
            heat: total,
            emitter: s.emitter,
        });
        total = total.saturating_add(s.len);
    }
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
        strands: strands.into_boxed_slice(),
        heat: vec![0.0; total as usize].into_boxed_slice(),
        scratch: vec![0.0; total as usize].into_boxed_slice(),
        offs,
        stops: p.index("stops").clamp(2, 4) as usize,
        acc: 0.0,
        step: 0,
    })))
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &FIRE_DESC,
            build: build_fire,
            state: None,
        }
    );
}
