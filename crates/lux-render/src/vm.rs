//! CPU Pixel VM (02 §7.5, fusion off): executes one kernel's [`VmProgram`] over the stage.
//!
//! The uniform prelude runs once per frame into a preallocated uniform register file; the
//! varying body runs over blocks of [`LANES`] pixels with stack-allocated varying registers.
//! Large frames are split into tasks of [`TASK`] pixels with `rayon::join` when the caller is
//! running inside the render pool. No heap allocation anywhere.

use lux_graph::FrameRef;
use lux_graph::ir::{Insn, MAX_VREGS, Op, PixelAttr, Src, VmProgram, math};
use lux_stage::PixelTable;

use crate::texture::CpuImage;

/// Pixels per varying block.
pub const LANES: usize = 64;
/// Minimum pixels per parallel task.
pub const TASK: usize = 4096;
/// Maximum input ports readable by a kernel.
pub const MAX_INPUTS: usize = 8;

type Lane = [f32; LANES];

/// Per-frame read-only context of one kernel run.
#[derive(Copy, Clone, Debug)]
pub struct KernelEnv<'a> {
    /// Program.
    pub prog: &'a VmProgram,
    /// Uniform registers (evaluated by [`run_uniform`]).
    pub uregs: &'a [f32],
    /// Frame inputs by port.
    pub inputs: [Option<FrameRef<'a>>; MAX_INPUTS],
    /// Texture inputs by port (`SampleTex`).
    pub textures: [Option<&'a CpuImage>; MAX_INPUTS],
    /// Pixel table.
    pub table: &'a PixelTable,
    /// Pixel count `N` of the frame.
    pub n: u32,
    /// Per-pixel state elements of the state buffer (0 = no state).
    pub state_elems: u32,
}

/// Uniform operand fetch.
#[inline(always)]
fn u(uregs: &[f32], s: Src) -> f32 {
    match s {
        Src::U(r) => uregs.get(usize::from(r)).copied().unwrap_or(0.0),
        Src::V(_) | Src::None => 0.0,
    }
}

/// Runs the uniform prelude. `ctl(port, comp)` reads a control input; `block` is the instance
/// param block and `derived` the derived-uniform buffer (absolute offsets).
pub fn run_uniform(
    prog: &VmProgram,
    uregs: &mut [f32],
    block: &[f32],
    derived: &[f32],
    ctl: impl Fn(u32, u32) -> f32,
) {
    for insn in &prog.uniform {
        let v = match insn.op {
            Op::Const => f32::from_bits(insn.imm),
            Op::Param => block.get(insn.imm as usize).copied().unwrap_or(0.0),
            Op::Derived => derived.get(insn.imm as usize).copied().unwrap_or(0.0),
            Op::CtlIn => ctl(insn.imm >> 8, insn.imm & 0xff),
            op => math::apply(
                op,
                u(uregs, insn.a),
                u(uregs, insn.b),
                u(uregs, insn.c),
                insn.imm,
            ),
        };
        if let Some(d) = uregs.get_mut(usize::from(insn.dst)) {
            *d = v;
        }
    }
}

/// Mutable output view of a pixel range.
#[derive(Debug)]
pub struct OutChunk<'a> {
    /// First pixel.
    pub start: usize,
    /// R plane.
    pub r: &'a mut [f32],
    /// G plane.
    pub g: &'a mut [f32],
    /// B plane.
    pub b: &'a mut [f32],
    /// W plane.
    pub w: &'a mut [f32],
    /// α plane.
    pub a: &'a mut [f32],
    /// Per-pixel state of the range (`len · state_elems`, or empty).
    pub state: &'a mut [f32],
}

impl<'a> OutChunk<'a> {
    fn len(&self) -> usize {
        self.r.len()
    }

    fn split_at(self, mid: usize, elems: usize) -> (OutChunk<'a>, OutChunk<'a>) {
        let (r0, r1) = self.r.split_at_mut(mid);
        let (g0, g1) = self.g.split_at_mut(mid);
        let (b0, b1) = self.b.split_at_mut(mid);
        let (w0, w1) = self.w.split_at_mut(mid);
        let (a0, a1) = self.a.split_at_mut(mid);
        let smid = (mid * elems).min(self.state.len());
        let (s0, s1) = self.state.split_at_mut(smid);
        (
            OutChunk {
                start: self.start,
                r: r0,
                g: g0,
                b: b0,
                w: w0,
                a: a0,
                state: s0,
            },
            OutChunk {
                start: self.start + mid,
                r: r1,
                g: g1,
                b: b1,
                w: w1,
                a: a1,
                state: s1,
            },
        )
    }
}

/// Runs the varying body over `out`, splitting into parallel tasks when `par` is set (the
/// caller must then be on a rayon pool thread).
pub fn run_varying(env: &KernelEnv<'_>, out: OutChunk<'_>, par: bool) {
    let n = out.len();
    if par && n >= 2 * TASK {
        let mid = (n / 2).div_ceil(LANES) * LANES;
        let (l, r) = out.split_at(mid, env.state_elems as usize);
        rayon::join(|| run_varying(env, l, par), || run_varying(env, r, par));
        return;
    }
    let mut regs: [Lane; MAX_VREGS] = [[0.0; LANES]; MAX_VREGS];
    let mut start = 0;
    let mut out = out;
    while start < n {
        let len = (n - start).min(LANES);
        run_block(env, &mut regs, &mut out, start, len);
        start += len;
    }
}

#[inline(always)]
fn fetch(regs: &[Lane; MAX_VREGS], uregs: &[f32], s: Src, dst: &mut Lane, len: usize) {
    match s {
        Src::V(r) => match regs.get(usize::from(r)) {
            Some(l) => dst[..len].copy_from_slice(&l[..len]),
            None => dst[..len].fill(0.0),
        },
        Src::U(r) => dst[..len].fill(uregs.get(usize::from(r)).copied().unwrap_or(0.0)),
        Src::None => dst[..len].fill(0.0),
    }
}

#[inline(always)]
fn map2(d: &mut Lane, a: &Lane, b: &Lane, len: usize, f: impl Fn(f32, f32) -> f32) {
    for i in 0..len {
        d[i] = f(a[i], b[i]);
    }
}

fn attr(env: &KernelEnv<'_>, at: PixelAttr, base: usize, d: &mut Lane, len: usize) {
    let t = env.table;
    let n = env.n;
    let span = |k: usize| {
        let ext = t.bounds.max[k] - t.bounds.min[k];
        if ext > 1.0e-6 {
            (t.bounds.min[k], 1.0 / ext)
        } else {
            (t.bounds.min[k], 0.0)
        }
    };
    let pos = |p: usize| t.pos.get(p).copied().unwrap_or([0.0; 4]);
    let topo = |p: usize| t.topo.get(p).copied().unwrap_or([0; 4]);
    let plen = |p: usize| t.emitters.get(topo(p)[0] as usize).map_or(1, |e| e.len);
    let slen = |p: usize| t.strands.get(topo(p)[2] as usize).map_or(1, |s| s.len);
    let unit = |i: u32, len: u32| i as f32 / len.saturating_sub(1).max(1) as f32;
    for (l, out) in d.iter_mut().enumerate().take(len) {
        let p = base + l;
        *out = match at {
            PixelAttr::PosX => pos(p)[0],
            PixelAttr::PosY => pos(p)[1],
            PixelAttr::PosZ => pos(p)[2],
            PixelAttr::PosNormX | PixelAttr::PosNormY | PixelAttr::PosNormZ => {
                let k = match at {
                    PixelAttr::PosNormX => 0,
                    PixelAttr::PosNormY => 1,
                    _ => 2,
                };
                let (min, inv) = span(k);
                if inv == 0.0 {
                    0.5
                } else {
                    (pos(p)[k] - min) * inv
                }
            }
            PixelAttr::PixelIndex => p as f32,
            PixelAttr::PixelU => unit(p as u32, n),
            PixelAttr::PixelCount => n as f32,
            PixelAttr::PixelRand => pos(p)[3],
            PixelAttr::PropIndex => topo(p)[0] as f32,
            PixelAttr::PropLocal => topo(p)[1] as f32,
            PixelAttr::PropLen => plen(p) as f32,
            PixelAttr::PropU => unit(topo(p)[1], plen(p)),
            PixelAttr::StrandId => topo(p)[2] as f32,
            PixelAttr::StrandIndex => topo(p)[3] as f32,
            PixelAttr::StrandLen => slen(p) as f32,
            PixelAttr::StrandU => unit(topo(p)[3], slen(p)),
        };
    }
}

fn run_block(
    env: &KernelEnv<'_>,
    regs: &mut [Lane; MAX_VREGS],
    out: &mut OutChunk<'_>,
    start: usize,
    len: usize,
) {
    let base = out.start + start;
    let elems = env.state_elems as usize;
    let mut a: Lane = [0.0; LANES];
    let mut b: Lane = [0.0; LANES];
    let mut c: Lane = [0.0; LANES];
    let mut d: Lane = [0.0; LANES];
    for insn in &env.prog.varying {
        let Insn { op, imm, .. } = *insn;
        match op {
            Op::Attr(at) => attr(env, at, base, &mut d, len),
            Op::FrameIn => {
                let port = (imm >> 8) as usize;
                let plane = env
                    .inputs
                    .get(port)
                    .copied()
                    .flatten()
                    .map(|f| match imm & 0xff {
                        0 => f.r,
                        1 => f.g,
                        2 => f.b,
                        3 => f.w,
                        _ => f.a,
                    });
                for (l, x) in d.iter_mut().enumerate().take(len) {
                    *x = plane.and_then(|p| p.get(base + l)).copied().unwrap_or(0.0);
                }
            }
            Op::FrameLoadAt => {
                // Neighbour read: input `port` at pixel index `a` (clamped to the frame).
                fetch(regs, env.uregs, insn.a, &mut a, len);
                let port = (imm >> 8) as usize;
                let plane = env
                    .inputs
                    .get(port)
                    .copied()
                    .flatten()
                    .map(|f| match imm & 0xff {
                        0 => f.r,
                        1 => f.g,
                        2 => f.b,
                        3 => f.w,
                        _ => f.a,
                    });
                let last = (env.n as usize).saturating_sub(1);
                for (l, x) in d.iter_mut().enumerate().take(len) {
                    let idx = if a[l].is_finite() && a[l] > 0.0 {
                        (a[l] as usize).min(last)
                    } else {
                        0
                    };
                    *x = plane.and_then(|p| p.get(idx)).copied().unwrap_or(0.0);
                }
            }
            Op::SampleTex => {
                // Texture `port` at UV (a, b), mip level c; channel W reads 0.
                fetch(regs, env.uregs, insn.a, &mut a, len);
                fetch(regs, env.uregs, insn.b, &mut b, len);
                fetch(regs, env.uregs, insn.c, &mut c, len);
                let tex = env.textures.get((imm >> 8) as usize).copied().flatten();
                let plane = match imm & 0xff {
                    0 => Some(0),
                    1 => Some(1),
                    2 => Some(2),
                    4 => Some(3),
                    _ => None,
                };
                for (l, x) in d.iter_mut().enumerate().take(len) {
                    *x = match (tex, plane) {
                        (Some(t), Some(k)) => t.sample_level(a[l], b[l], c[l])[k],
                        _ => 0.0,
                    };
                }
            }
            Op::Mask => {
                let m = env.prog.masks.get(imm as usize);
                for (l, x) in d.iter_mut().enumerate().take(len) {
                    *x = m.and_then(|m| m.get(base + l)).copied().unwrap_or(0.0);
                }
            }
            Op::StLoad => {
                for (l, x) in d.iter_mut().enumerate().take(len) {
                    *x = out
                        .state
                        .get((start + l) * elems + imm as usize)
                        .copied()
                        .unwrap_or(0.0);
                }
            }
            Op::StStore => {
                fetch(regs, env.uregs, insn.a, &mut a, len);
                if elems > 0 {
                    for (l, &v) in a.iter().enumerate().take(len) {
                        if let Some(s) = out.state.get_mut((start + l) * elems + imm as usize) {
                            *s = v;
                        }
                    }
                }
                continue;
            }
            _ => {
                fetch(regs, env.uregs, insn.a, &mut a, len);
                let arity = op.arity();
                if arity > 1 {
                    fetch(regs, env.uregs, insn.b, &mut b, len);
                }
                if arity > 2 {
                    fetch(regs, env.uregs, insn.c, &mut c, len);
                }
                match op {
                    Op::Add => map2(&mut d, &a, &b, len, |x, y| x + y),
                    Op::Sub => map2(&mut d, &a, &b, len, |x, y| x - y),
                    Op::Mul => map2(&mut d, &a, &b, len, |x, y| x * y),
                    Op::Min => map2(&mut d, &a, &b, len, f32::min),
                    Op::Max => map2(&mut d, &a, &b, len, f32::max),
                    Op::Mix => {
                        for i in 0..len {
                            d[i] = a[i] + (b[i] - a[i]) * c[i];
                        }
                    }
                    _ => {
                        for i in 0..len {
                            d[i] = math::apply(op, a[i], b[i], c[i], imm);
                        }
                    }
                }
            }
        }
        if let Some(r) = regs.get_mut(usize::from(insn.dst)) {
            r[..len].copy_from_slice(&d[..len]);
        }
    }
    // Outputs.
    let outs = env.prog.outputs;
    for (ch, plane) in [
        &mut *out.r,
        &mut *out.g,
        &mut *out.b,
        &mut *out.w,
        &mut *out.a,
    ]
    .into_iter()
    .enumerate()
    {
        fetch(regs, env.uregs, outs[ch], &mut d, len);
        plane[start..start + len].copy_from_slice(&d[..len]);
    }
}
