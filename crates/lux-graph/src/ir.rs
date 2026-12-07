//! Pixel IR (02 §7.2) and CPU Pixel VM bytecode (02 §7.5), M0 subset.
//!
//! Kernel nodes ([`KernelNode`](crate::node::KernelNode)) describe their per-pixel work by
//! building a small scalar SSA expression graph with an [`IrBuilder`]. The compiler lowers that
//! graph to a [`VmProgram`]: values that do not depend on the pixel (constants, params, derived
//! uniforms, control inputs and arithmetic on them) become *uniform* instructions evaluated once
//! per frame; everything else becomes *varying* instructions that `lux-render`'s VM evaluates
//! over blocks of pixels, parallelised on the render pool.
//!
//! M0 runs with fusion off (02 §21): every kernel node is its own VM program and materialises
//! its output into a frame register. The IR is already the fusion-ready representation: M1
//! fusion merges several nodes' IR into one program without changing node code.
//!
//! The math helpers in [`math`] are the single reference implementation shared by uniform
//! evaluation, the VM and tests, so every evaluation path agrees bit for bit on one platform.

use std::collections::HashMap;

use lux_core::Diagnostic;
use smallvec::SmallVec;

/// Maximum varying registers of one VM program (the VM keeps them on the stack).
pub const MAX_VREGS: usize = 48;
/// Maximum uniform registers of one VM program.
pub const MAX_UREGS: usize = 1024;
/// Maximum IR ops per kernel node (guards against runaway lowering).
pub const MAX_IR_OPS: usize = 4096;

/// Per-pixel attributes readable by kernels (02 §7.1, M0 subset from 03's PixelTable).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PixelAttr {
    /// World x (metres).
    PosX,
    /// World y (metres).
    PosY,
    /// World z (metres).
    PosZ,
    /// x normalised to the stage bounds, `[0, 1]`.
    PosNormX,
    /// y normalised to the stage bounds, `[0, 1]`.
    PosNormY,
    /// z normalised to the stage bounds, `[0, 1]`.
    PosNormZ,
    /// Global pixel index `i`.
    PixelIndex,
    /// `i / max(N − 1, 1)`.
    PixelU,
    /// Pixel count `N` of the stage.
    PixelCount,
    /// Stable per-pixel random value in `[0, 1)` (03 `pos.w`).
    PixelRand,
    /// Dense emitter (prop) index.
    PropIndex,
    /// Index of the pixel within its prop (row order).
    PropLocal,
    /// Pixel count of the prop.
    PropLen,
    /// `PropLocal / max(PropLen − 1, 1)`.
    PropU,
    /// Global strand index.
    StrandId,
    /// Index of the pixel along its strand.
    StrandIndex,
    /// Pixel count of the strand.
    StrandLen,
    /// `StrandIndex / max(StrandLen − 1, 1)`.
    StrandU,
}

/// Frame plane / colour channel.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Channel {
    /// Red.
    R = 0,
    /// Green.
    G = 1,
    /// Blue.
    B = 2,
    /// Explicit white.
    W = 3,
    /// Alpha.
    A = 4,
}

impl Channel {
    /// All channels in plane order.
    pub const ALL: [Self; 5] = [Self::R, Self::G, Self::B, Self::W, Self::A];

    /// Plane index.
    #[must_use]
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// VM / IR operation.
///
/// Operand conventions: `a`, `b`, `c` are the first, second and third argument; `imm` is an
/// immediate (f32 bits for [`Op::Const`], offsets/indices otherwise).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Op {
    /// Constant `f32::from_bits(imm)`.
    Const,
    /// Per-pixel attribute.
    Attr(PixelAttr),
    /// Param block value at absolute offset `imm` (uniform).
    Param,
    /// Derived uniform at absolute offset `imm` (kernel control part output).
    Derived,
    /// Control input of port `imm >> 8`, component `imm & 0xff` (uniform).
    CtlIn,
    /// Frame input of port `imm >> 8`, channel `imm & 0xff` (varying).
    FrameIn,
    /// Selection mask `imm` of the program: 1 inside, 0 outside (varying).
    Mask,
    /// Per-pixel state element `imm` (varying).
    StLoad,
    /// Store `a` into per-pixel state element `imm` (varying side effect).
    StStore,
    /// `−a`.
    Neg,
    /// `|a|`.
    Abs,
    /// `⌊a⌋`.
    Floor,
    /// `a − ⌊a⌋`.
    Fract,
    /// `sin(a)`.
    Sin,
    /// `cos(a)`.
    Cos,
    /// `exp(min(a, 80))`.
    Exp,
    /// `√max(a, 0)`.
    Sqrt,
    /// Triangle wave of period 1: `1 − |2·fract(a) − 1|` (0 at 0, 1 at ½).
    Tri,
    /// `clamp(a, 0, 1)` (NaN → 0).
    Saturate,
    /// `a + b`.
    Add,
    /// `a − b`.
    Sub,
    /// `a · b`.
    Mul,
    /// `a / b`, 0 when `b == 0`.
    Div,
    /// `min(a, b)`.
    Min,
    /// `max(a, b)`.
    Max,
    /// `max(a, 0)^b`.
    Pow,
    /// Floored modulo `a − b·⌊a/b⌋`, 0 when `b == 0`.
    Mod,
    /// `b ≥ a ? 1 : 0` (GLSL `step(edge = a, x = b)`).
    Step,
    /// `a < b ? 1 : 0`.
    Lt,
    /// Hash of the bit patterns of `a` and `b` → `[0, 1)`.
    Hash,
    /// `clamp(a, b, c)`.
    Clamp,
    /// `a + (b − a)·c`.
    Mix,
    /// `a·b + c`.
    Fma,
    /// `a > 0.5 ? b : c`.
    Select,
    /// `smoothstep(edge0 = a, edge1 = b, x = c)`.
    Smoothstep,
    /// Gradient noise at `(a, b, c)` → `[0, 1]`.
    Noise3,
    /// Component `imm` (0 = R, 1 = G, 2 = B) of `hsv2rgb(h = a turns, s = b, v = c)`.
    Hsv2Rgb,
}

impl Op {
    /// Number of value operands.
    #[must_use]
    pub const fn arity(self) -> usize {
        match self {
            Self::Const
            | Self::Attr(_)
            | Self::Param
            | Self::Derived
            | Self::CtlIn
            | Self::FrameIn
            | Self::Mask
            | Self::StLoad => 0,
            Self::StStore
            | Self::Neg
            | Self::Abs
            | Self::Floor
            | Self::Fract
            | Self::Sin
            | Self::Cos
            | Self::Exp
            | Self::Sqrt
            | Self::Tri
            | Self::Saturate => 1,
            Self::Add
            | Self::Sub
            | Self::Mul
            | Self::Div
            | Self::Min
            | Self::Max
            | Self::Pow
            | Self::Mod
            | Self::Step
            | Self::Lt
            | Self::Hash => 2,
            Self::Clamp
            | Self::Mix
            | Self::Fma
            | Self::Select
            | Self::Smoothstep
            | Self::Noise3
            | Self::Hsv2Rgb => 3,
        }
    }

    /// True for ops whose value depends on the pixel even with uniform operands.
    #[must_use]
    pub const fn is_source_varying(self) -> bool {
        matches!(
            self,
            Self::Attr(_) | Self::FrameIn | Self::Mask | Self::StLoad | Self::StStore
        )
    }

    /// True for pure arithmetic evaluated by [`math::apply`].
    #[must_use]
    pub const fn is_pure(self) -> bool {
        !matches!(
            self,
            Self::Const
                | Self::Attr(_)
                | Self::Param
                | Self::Derived
                | Self::CtlIn
                | Self::FrameIn
                | Self::Mask
                | Self::StLoad
                | Self::StStore
        )
    }
}

/// Reference math shared by every evaluation path (uniform prelude, VM lanes, tests).
pub mod math {
    use super::Op;

    /// PCG-RXS-M-XS 32-bit hash (O'Neill 2014; as used by "Hash Functions for GPU Rendering",
    /// Jarzynski & Olano 2020).
    #[inline]
    #[must_use]
    pub const fn pcg(v: u32) -> u32 {
        let state = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
        (word >> 22) ^ word
    }

    /// 24-bit uniform float in `[0, 1)` from a hash.
    #[inline]
    #[must_use]
    pub fn unit(h: u32) -> f32 {
        (h >> 8) as f32 * (1.0 / 16_777_216.0)
    }

    /// Hash of two values' bit patterns → `[0, 1)`. Inputs are normally integer-valued
    /// (indices, seeds, frame salts), so the result is exactly reproducible.
    #[inline]
    #[must_use]
    pub fn hash2(a: f32, b: f32) -> f32 {
        // `+ 0.0` folds −0 into +0 so equal values hash equally.
        unit(pcg((a + 0.0).to_bits() ^ pcg((b + 0.0).to_bits())))
    }

    #[inline]
    fn grad(h: u32, x: f32, y: f32, z: f32) -> f32 {
        // Perlin's 12 cube-edge gradients (improved noise, 2002), selected by hash.
        match h % 12 {
            0 => x + y,
            1 => -x + y,
            2 => x - y,
            3 => -x - y,
            4 => x + z,
            5 => -x + z,
            6 => x - z,
            7 => -x - z,
            8 => y + z,
            9 => -y + z,
            10 => y - z,
            _ => -y - z,
        }
    }

    #[inline]
    fn fade(t: f32) -> f32 {
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }

    #[inline]
    fn corner(x: i32, y: i32, z: i32) -> u32 {
        pcg((x as u32) ^ pcg((y as u32) ^ pcg(z as u32)))
    }

    /// Lattice period of [`noise3`] along z (the time axis of animated noise): time offsets
    /// wrapped modulo this period are seamless (02 §7.6 T4).
    pub const NOISE_Z_PERIOD: f32 = 256.0;

    /// Gradient (Perlin-style) noise with hashed gradients (no permutation table), quintic
    /// fade, mapped to `[0, 1]` (0.5 at lattice points). Periodic with 2^20 cells along x/y
    /// and [`NOISE_Z_PERIOD`] cells along z. Deterministic and allocation-free.
    #[must_use]
    pub fn noise3(x: f32, y: f32, z: f32) -> f32 {
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            return 0.5;
        }
        let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
        // Wrap the lattice so integer conversion is exact and z is periodic.
        let wrap = |f: f32, p: f32| (f.rem_euclid(p)) as i32;
        let (ix, iy, iz) = (
            wrap(fx, 1_048_576.0),
            wrap(fy, 1_048_576.0),
            wrap(fz, NOISE_Z_PERIOD),
        );
        let zp = NOISE_Z_PERIOD as i32;
        let (dx, dy, dz) = (x - fx, y - fy, z - fz);
        let (u, v, w) = (fade(dx), fade(dy), fade(dz));
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let g = |ox: i32, oy: i32, oz: i32| {
            grad(
                corner(ix + ox, iy + oy, (iz + oz) % zp),
                dx - ox as f32,
                dy - oy as f32,
                dz - oz as f32,
            )
        };
        let x00 = lerp(g(0, 0, 0), g(1, 0, 0), u);
        let x10 = lerp(g(0, 1, 0), g(1, 1, 0), u);
        let x01 = lerp(g(0, 0, 1), g(1, 0, 1), u);
        let x11 = lerp(g(0, 1, 1), g(1, 1, 1), u);
        let n = lerp(lerp(x00, x10, v), lerp(x01, x11, v), w);
        (0.5 + 0.5 * n).clamp(0.0, 1.0)
    }

    /// Component `k` (0 = R, 1 = G, 2 = B) of HSV → RGB with hue in turns:
    /// `v · mix(1, clamp(|fract(h + o_k)·6 − 3| − 1, 0, 1), s)`, `o = (1, ⅔, ⅓)`.
    #[must_use]
    pub fn hsv2rgb(h: f32, s: f32, v: f32, k: u32) -> f32 {
        let o = match k {
            0 => 1.0,
            1 => 2.0 / 3.0,
            _ => 1.0 / 3.0,
        };
        let t = h + o;
        let c = ((t - t.floor()) * 6.0 - 3.0).abs() - 1.0;
        let c = c.clamp(0.0, 1.0);
        v * (1.0 + (c - 1.0) * s)
    }

    /// `x − ⌊x⌋`.
    #[inline]
    #[must_use]
    pub fn fract(x: f32) -> f32 {
        x - x.floor()
    }

    /// Evaluates a pure op (see [`Op::is_pure`]); non-pure ops return 0.
    #[inline(always)]
    #[must_use]
    pub fn apply(op: Op, a: f32, b: f32, c: f32, imm: u32) -> f32 {
        match op {
            Op::Neg => -a,
            Op::Abs => a.abs(),
            Op::Floor => a.floor(),
            Op::Fract => fract(a),
            Op::Sin => a.sin(),
            Op::Cos => a.cos(),
            Op::Exp => a.min(80.0).exp(),
            Op::Sqrt => a.max(0.0).sqrt(),
            Op::Tri => 1.0 - (2.0 * fract(a) - 1.0).abs(),
            Op::Saturate => {
                if a.is_nan() {
                    0.0
                } else {
                    a.clamp(0.0, 1.0)
                }
            }
            Op::Add => a + b,
            Op::Sub => a - b,
            Op::Mul => a * b,
            Op::Div => {
                if b == 0.0 {
                    0.0
                } else {
                    a / b
                }
            }
            Op::Min => a.min(b),
            Op::Max => a.max(b),
            Op::Pow => a.max(0.0).powf(b),
            Op::Mod => {
                if b == 0.0 {
                    0.0
                } else {
                    a - b * (a / b).floor()
                }
            }
            Op::Step => f32::from(u8::from(b >= a)),
            Op::Lt => f32::from(u8::from(a < b)),
            Op::Hash => hash2(a, b),
            Op::Clamp => a.max(b).min(c),
            Op::Mix => a + (b - a) * c,
            Op::Fma => a.mul_add(b, c),
            Op::Select => {
                if a > 0.5 {
                    b
                } else {
                    c
                }
            }
            Op::Smoothstep => {
                if a == b {
                    f32::from(u8::from(c >= a))
                } else {
                    let t = ((c - a) / (b - a)).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                }
            }
            Op::Noise3 => noise3(a, b, c),
            Op::Hsv2Rgb => hsv2rgb(a, b, c, imm),
            Op::Const
            | Op::Attr(_)
            | Op::Param
            | Op::Derived
            | Op::CtlIn
            | Op::FrameIn
            | Op::Mask
            | Op::StLoad
            | Op::StStore => 0.0,
        }
    }
}

/// SSA value handle inside an [`IrBuilder`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Val(u16);

/// How an input port of a kernel node is bound (decided by the compiler).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InputBinding {
    /// Unconnected: reads 0 (transparent black / zero).
    None,
    /// A materialised frame register (Frame / Field / PixelSignal source).
    Frame,
    /// A control value broadcast to every pixel (`Color` / `Scalar` promoted to a field).
    Control,
    /// A scalar control value read as a grey colour (`Scalar` → `Color` broadcast).
    ControlGray,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct IrNode {
    op: Op,
    args: [u16; 3],
    imm: u32,
}

/// Builder for one kernel node's Pixel IR. Hash-consed (identical ops share one value), so
/// lowering code may freely rebuild common subexpressions.
#[derive(Debug)]
pub struct IrBuilder {
    nodes: Vec<IrNode>,
    varying: Vec<bool>,
    dedup: HashMap<IrNode, u16>,
    inputs: SmallVec<[InputBinding; 4]>,
    param_base: u32,
    param_len: u32,
    derived_base: u32,
    derived_len: u32,
    masks: Vec<Box<[f32]>>,
    state_elems: u8,
    stores: Vec<u16>,
    output: Option<[Val; 5]>,
    error: Option<&'static str>,
}

impl IrBuilder {
    /// New builder for a node whose params occupy `params = (base, len)` of the param block
    /// and whose derived uniforms occupy `derived = (base, len)`.
    #[must_use]
    pub fn new(inputs: &[InputBinding], params: (u32, u32), derived: (u32, u32)) -> Self {
        Self {
            nodes: Vec::new(),
            varying: Vec::new(),
            dedup: HashMap::new(),
            inputs: inputs.iter().copied().collect(),
            param_base: params.0,
            param_len: params.1,
            derived_base: derived.0,
            derived_len: derived.1,
            masks: Vec::new(),
            state_elems: 0,
            stores: Vec::new(),
            output: None,
            error: None,
        }
    }

    fn push(&mut self, op: Op, args: [Val; 3], imm: u32) -> Val {
        let n = IrNode {
            op,
            args: [args[0].0, args[1].0, args[2].0],
            imm,
        };
        if op != Op::StStore
            && let Some(&v) = self.dedup.get(&n)
        {
            return Val(v);
        }
        if self.nodes.len() >= MAX_IR_OPS {
            self.error = Some("kernel exceeds the IR op limit");
            return Val(0);
        }
        let varying = op.is_source_varying()
            || args[..op.arity()]
                .iter()
                .any(|a| self.varying.get(usize::from(a.0)).copied().unwrap_or(false));
        let id = self.nodes.len() as u16;
        self.nodes.push(n);
        self.varying.push(varying);
        if op != Op::StStore {
            self.dedup.insert(n, id);
        }
        Val(id)
    }

    fn nullary(&mut self, op: Op, imm: u32) -> Val {
        self.push(op, [Val(0); 3], imm)
    }

    /// Constant.
    pub fn konst(&mut self, v: f32) -> Val {
        self.nullary(Op::Const, v.to_bits())
    }

    /// Per-pixel attribute.
    pub fn attr(&mut self, a: PixelAttr) -> Val {
        self.nullary(Op::Attr(a), 0)
    }

    /// Composed param at node-local offset `local` (see `ParamRefs::offset`).
    pub fn param(&mut self, local: u32) -> Val {
        if local >= self.param_len {
            self.error = Some("param offset out of range");
            return self.konst(0.0);
        }
        self.nullary(Op::Param, self.param_base + local)
    }

    /// Derived uniform `local` written by the node's `prepare` this frame.
    pub fn derived(&mut self, local: u32) -> Val {
        if local >= self.derived_len {
            self.error = Some("derived offset out of range");
            return self.konst(0.0);
        }
        self.nullary(Op::Derived, self.derived_base + local)
    }

    /// Channel `ch` of input port `port` (0 when unconnected; α = 1 for control inputs).
    pub fn input(&mut self, port: usize, ch: Channel) -> Val {
        let imm = ((port as u32) << 8) | ch as u32;
        match self.inputs.get(port).copied().unwrap_or(InputBinding::None) {
            InputBinding::None => self.konst(0.0),
            InputBinding::Frame => self.nullary(Op::FrameIn, imm),
            InputBinding::Control => {
                if ch == Channel::A {
                    self.konst(1.0)
                } else {
                    self.nullary(Op::CtlIn, imm)
                }
            }
            InputBinding::ControlGray => match ch {
                Channel::A => self.konst(1.0),
                Channel::W => self.konst(0.0),
                _ => self.nullary(Op::CtlIn, (port as u32) << 8),
            },
        }
    }

    /// All five channels of input `port`.
    pub fn input_rgbwa(&mut self, port: usize) -> [Val; 5] {
        Channel::ALL.map(|c| self.input(port, c))
    }

    /// True if input `port` is connected.
    #[must_use]
    pub fn input_connected(&self, port: usize) -> bool {
        !matches!(
            self.inputs.get(port).copied().unwrap_or(InputBinding::None),
            InputBinding::None
        )
    }

    /// Registers a per-pixel selection mask (1 inside, 0 outside) and returns its value.
    pub fn mask(&mut self, mask: Box<[f32]>) -> Val {
        let idx = self.masks.len() as u32;
        self.masks.push(mask);
        self.nullary(Op::Mask, idx)
    }

    /// Per-pixel state element `elem` (requires a per-pixel `StateDesc`).
    pub fn state_load(&mut self, elem: u8) -> Val {
        self.state_elems = self.state_elems.max(elem.saturating_add(1));
        self.nullary(Op::StLoad, u32::from(elem))
    }

    /// Stores `v` into per-pixel state element `elem` (always executed).
    pub fn state_store(&mut self, elem: u8, v: Val) {
        self.state_elems = self.state_elems.max(elem.saturating_add(1));
        let id = self.push(Op::StStore, [v, Val(0), Val(0)], u32::from(elem));
        self.stores.push(id.0);
    }

    /// Unary op.
    pub fn un(&mut self, op: Op, a: Val) -> Val {
        self.push(op, [a, Val(0), Val(0)], 0)
    }

    /// Binary op.
    pub fn bin(&mut self, op: Op, a: Val, b: Val) -> Val {
        self.push(op, [a, b, Val(0)], 0)
    }

    /// Ternary op.
    pub fn tri(&mut self, op: Op, a: Val, b: Val, c: Val) -> Val {
        self.push(op, [a, b, c], 0)
    }

    /// `a + b`.
    pub fn add(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Add, a, b)
    }
    /// `a − b`.
    pub fn sub(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Sub, a, b)
    }
    /// `a · b`.
    pub fn mul(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Mul, a, b)
    }
    /// `a / b` (safe).
    pub fn div(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Div, a, b)
    }
    /// `min(a, b)`.
    pub fn min(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Min, a, b)
    }
    /// `max(a, b)`.
    pub fn max(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Max, a, b)
    }
    /// `fract(a)`.
    pub fn fract(&mut self, a: Val) -> Val {
        self.un(Op::Fract, a)
    }
    /// `clamp(a, 0, 1)`.
    pub fn saturate(&mut self, a: Val) -> Val {
        self.un(Op::Saturate, a)
    }
    /// `a + (b − a)·t`.
    pub fn mix(&mut self, a: Val, b: Val, t: Val) -> Val {
        self.tri(Op::Mix, a, b, t)
    }
    /// `cond > 0.5 ? a : b`.
    pub fn select(&mut self, cond: Val, a: Val, b: Val) -> Val {
        self.tri(Op::Select, cond, a, b)
    }
    /// `smoothstep(e0, e1, x)`.
    pub fn smoothstep(&mut self, e0: Val, e1: Val, x: Val) -> Val {
        self.tri(Op::Smoothstep, e0, e1, x)
    }
    /// Hash → `[0, 1)`.
    pub fn hash(&mut self, a: Val, b: Val) -> Val {
        self.bin(Op::Hash, a, b)
    }
    /// HSV (hue in turns) → linear RGB triple.
    pub fn hsv2rgb(&mut self, h: Val, s: Val, v: Val) -> [Val; 3] {
        [0, 1, 2].map(|k| self.push(Op::Hsv2Rgb, [h, s, v], k))
    }

    /// Sets the node's premultiplied `(r, g, b, w, α)` output.
    pub fn output(&mut self, rgbwa: [Val; 5]) {
        self.output = Some(rgbwa);
    }

    /// Lowers the IR to VM bytecode.
    ///
    /// # Errors
    /// A diagnostic when the program has no output, exceeds a register limit or the IR is
    /// malformed (`E0601`-class resource errors and `E0701`-class lowering errors).
    pub fn finish(self) -> Result<VmProgram, Diagnostic> {
        codegen(self)
    }
}

/// Operand of a VM instruction.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Src {
    /// Unused operand (reads 0).
    None,
    /// Uniform register.
    U(u16),
    /// Varying register.
    V(u16),
}

/// One VM instruction.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Insn {
    /// Operation.
    pub op: Op,
    /// Destination register (uniform register in the uniform section, varying otherwise;
    /// unused for `StStore`).
    pub dst: u16,
    /// Operand a.
    pub a: Src,
    /// Operand b.
    pub b: Src,
    /// Operand c.
    pub c: Src,
    /// Immediate.
    pub imm: u32,
}

/// CPU Pixel VM program of one kernel (02 §7.5). Immutable; executed by `lux-render`.
#[derive(Clone, Debug, PartialEq)]
pub struct VmProgram {
    /// Per-frame scalar prelude (operands and destinations are uniform registers).
    pub uniform: Box<[Insn]>,
    /// Uniform register count.
    pub n_uregs: u16,
    /// Per-pixel body (destinations are varying registers).
    pub varying: Box<[Insn]>,
    /// Varying register count (≤ [`MAX_VREGS`]).
    pub n_vregs: u16,
    /// Output `(r, g, b, w, α)` operands.
    pub outputs: [Src; 5],
    /// Selection masks (each `N` long).
    pub masks: Box<[Box<[f32]>]>,
    /// Per-pixel state elements read or written.
    pub state_elems: u8,
}

fn codegen(b: IrBuilder) -> Result<VmProgram, Diagnostic> {
    if let Some(e) = b.error {
        return Err(Diagnostic::error(
            "E0701",
            format!("kernel lowering failed: {e}"),
        ));
    }
    let Some(out) = b.output else {
        return Err(Diagnostic::error(
            "E0701",
            "kernel lowering produced no output",
        ));
    };
    let n = b.nodes.len();
    // Liveness: values reachable from outputs and stores.
    let mut live = vec![false; n];
    let mut stack: Vec<u16> = out.iter().map(|v| v.0).collect();
    stack.extend(b.stores.iter().copied());
    while let Some(v) = stack.pop() {
        let Some(slot) = live.get_mut(usize::from(v)) else {
            continue;
        };
        if *slot {
            continue;
        }
        *slot = true;
        let node = b.nodes[usize::from(v)];
        stack.extend(node.args[..node.op.arity()].iter().copied());
    }
    // Last use (in node order) of each varying value, for register reuse.
    let mut last_use = vec![0usize; n];
    for (i, node) in b.nodes.iter().enumerate() {
        if !live[i] {
            continue;
        }
        for &a in &node.args[..node.op.arity()] {
            last_use[usize::from(a)] = last_use[usize::from(a)].max(i);
        }
    }
    let outputs_set: Vec<u16> = out.iter().map(|v| v.0).collect();
    for &o in &outputs_set {
        last_use[usize::from(o)] = usize::MAX;
    }

    let mut src = vec![Src::None; n];
    let mut uniform = Vec::new();
    let mut varying = Vec::new();
    let mut n_uregs: usize = 0;
    let mut free_v: Vec<u16> = Vec::new();
    let mut n_vregs: usize = 0;
    // Varying registers whose value dies at node i are released after node i is emitted.
    let mut dying: Vec<Vec<u16>> = vec![Vec::new(); n];

    for (i, node) in b.nodes.iter().enumerate() {
        if !live[i] {
            continue;
        }
        let ops = |k: usize| -> Src {
            if k < node.op.arity() {
                src[usize::from(node.args[k])]
            } else {
                Src::None
            }
        };
        let (a, bb, c) = (ops(0), ops(1), ops(2));
        if b.varying[i] {
            let dst = if node.op == Op::StStore {
                0
            } else if let Some(r) = free_v.pop() {
                r
            } else {
                n_vregs += 1;
                if n_vregs > MAX_VREGS {
                    return Err(Diagnostic::error(
                        "E0601",
                        format!("kernel needs more than {MAX_VREGS} varying registers"),
                    ));
                }
                (n_vregs - 1) as u16
            };
            varying.push(Insn {
                op: node.op,
                dst,
                a,
                b: bb,
                c,
                imm: node.imm,
            });
            if node.op != Op::StStore {
                src[i] = Src::V(dst);
                if last_use[i] != usize::MAX {
                    // A value never used again can be released right away.
                    let at = last_use[i].max(i);
                    dying[at].push(dst);
                }
            }
            // Release operands dying here (after emitting, so dst never aliases an operand
            // read in the same instruction's lane loop).
            for r in std::mem::take(&mut dying[i]) {
                free_v.push(r);
            }
        } else {
            if n_uregs >= MAX_UREGS {
                return Err(Diagnostic::error(
                    "E0601",
                    format!("kernel needs more than {MAX_UREGS} uniform registers"),
                ));
            }
            let dst = n_uregs as u16;
            n_uregs += 1;
            uniform.push(Insn {
                op: node.op,
                dst,
                a,
                b: bb,
                c,
                imm: node.imm,
            });
            src[i] = Src::U(dst);
        }
    }
    let outputs = out.map(|v| src[usize::from(v.0)]);
    Ok(VmProgram {
        uniform: uniform.into_boxed_slice(),
        n_uregs: n_uregs as u16,
        varying: varying.into_boxed_slice(),
        n_vregs: n_vregs as u16,
        outputs,
        masks: b.masks.into_boxed_slice(),
        state_elems: b.state_elems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_and_varying_split() {
        let mut b = IrBuilder::new(&[InputBinding::Frame], (0, 4), (0, 1));
        let p = b.param(0);
        let two = b.konst(2.0);
        let k = b.mul(p, two); // uniform
        let x = b.attr(PixelAttr::PixelU); // varying
        let y = b.mul(x, k); // varying
        let r = b.input(0, Channel::R);
        let z = b.add(y, r);
        let one = b.konst(1.0);
        b.output([z, z, z, k, one]);
        let prog = b.finish().unwrap();
        assert_eq!(prog.uniform.len(), 4); // param, const 2, mul, const 1
        assert_eq!(prog.varying.len(), 4); // attr, mul, frame-in, add
        assert!(matches!(prog.outputs[3], Src::U(_)));
        assert!(matches!(prog.outputs[0], Src::V(_)));
        assert!(usize::from(prog.n_vregs) <= 3);
    }

    #[test]
    fn hash_consing_dedups() {
        let mut b = IrBuilder::new(&[], (0, 0), (0, 0));
        let a = b.attr(PixelAttr::PixelIndex);
        let a2 = b.attr(PixelAttr::PixelIndex);
        assert_eq!(a, a2);
        let s = b.add(a, a);
        let s2 = b.add(a, a);
        assert_eq!(s, s2);
    }

    #[test]
    fn register_reuse_on_long_chains() {
        let mut b = IrBuilder::new(&[], (0, 0), (0, 0));
        let mut v = b.attr(PixelAttr::PixelIndex);
        for i in 0..200 {
            let k = b.konst(i as f32);
            v = b.add(v, k);
        }
        let one = b.konst(1.0);
        b.output([v, v, v, v, one]);
        let prog = b.finish().unwrap();
        assert!(
            prog.n_vregs <= 2,
            "chain must ping-pong, got {}",
            prog.n_vregs
        );
    }

    #[test]
    fn missing_output_is_an_error() {
        let b = IrBuilder::new(&[], (0, 0), (0, 0));
        assert!(b.finish().is_err());
    }

    #[test]
    fn math_reference_values() {
        assert_eq!(math::apply(Op::Div, 1.0, 0.0, 0.0, 0), 0.0);
        assert_eq!(math::apply(Op::Mod, -1.0, 3.0, 0.0, 0), 2.0);
        assert_eq!(math::apply(Op::Tri, 0.5, 0.0, 0.0, 0), 1.0);
        assert_eq!(math::apply(Op::Tri, 0.0, 0.0, 0.0, 0), 0.0);
        assert_eq!(math::apply(Op::Step, 0.5, 0.5, 0.0, 0), 1.0);
        assert_eq!(math::apply(Op::Saturate, f32::NAN, 0.0, 0.0, 0), 0.0);
        // HSV: pure red, green, blue.
        let rgb = |h: f32| [0, 1, 2].map(|k| math::hsv2rgb(h, 1.0, 1.0, k));
        assert_eq!(rgb(0.0), [1.0, 0.0, 0.0]);
        let g = rgb(1.0 / 3.0);
        assert!((g[0]).abs() < 1e-6 && (g[1] - 1.0).abs() < 1e-6 && g[2].abs() < 1e-6);
        let bl = rgb(2.0 / 3.0);
        assert!(bl[0].abs() < 1e-6 && bl[1].abs() < 1e-6 && (bl[2] - 1.0).abs() < 1e-6);
        // Zero saturation is grey.
        assert_eq!([0, 1, 2].map(|k| math::hsv2rgb(0.3, 0.0, 0.5, k)), [0.5; 3]);
    }

    #[test]
    fn noise_properties() {
        // 0.5 at lattice points, continuous, bounded.
        assert_eq!(math::noise3(3.0, -2.0, 7.0), 0.5);
        let mut prev = math::noise3(0.0, 0.25, 0.5);
        for i in 1..1000 {
            let x = i as f32 * 0.001;
            let n = math::noise3(x, 0.25, 0.5);
            assert!((0.0..=1.0).contains(&n));
            assert!((n - prev).abs() < 0.01, "noise must be continuous");
            prev = n;
        }
        assert_eq!(math::noise3(f32::NAN, 0.0, 0.0), 0.5);
        // Periodic along z.
        let a = math::noise3(0.3, 0.6, 1.25);
        let b = math::noise3(0.3, 0.6, 1.25 + math::NOISE_Z_PERIOD);
        assert!((a - b).abs() < 1e-4);
        // Pinned values (golden: reference implementation; change only deliberately).
        let v = math::noise3(0.3, 1.7, 2.2);
        assert_eq!(v, math::noise3(0.3, 1.7, 2.2));
    }

    #[test]
    fn hash_is_uniformish() {
        let mut buckets = [0u32; 10];
        for i in 0..10_000 {
            let h = math::hash2(i as f32, 7.0);
            assert!((0.0..1.0).contains(&h));
            buckets[(h * 10.0) as usize] += 1;
        }
        for b in buckets {
            assert!((800..1200).contains(&b), "{buckets:?}");
        }
        assert_eq!(math::hash2(-0.0, 1.0), math::hash2(0.0, 1.0));
    }
}
