//! Per-instance graph runtime (02 §8.1 `GraphRuntime`), owned by the Render thread.
//!
//! Executes a [`GraphProgram`]'s steps over preallocated frame and control registers:
//! control nodes, Pixel-VM kernels ([`crate::vm`]), CPU nodes, the built-in blend, and the
//! compiler's converter/housekeeping steps. Each node runs under `catch_unwind`; a panic
//! quarantines the node for the rest of the epoch with the Black policy (its outputs become
//! transparent black / zero) and is reported through [`GraphRuntime::drain_faults`].
//!
//! **Parallelism.** Kernels and blends over at least [`PAR_MIN`] pixels are split across the
//! render pool with `rayon::join`. When `eval` is called from a thread of that pool (the
//! recommended setup: the engine runs its render loop inside `pool.install` once), no
//! allocation happens; otherwise `eval` enters the pool once per call with `pool.install`
//! (which may allocate inside rayon's injector), and small frames run inline.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use lux_core::AlignedBuf;
use lux_core::rt::SlotState;
use lux_graph::compile::NodeImpl;
use lux_graph::node::{ControlIo, ControlValue, CpuIo};
use lux_graph::program::{NodeSpec, Step, ValueRef};
use lux_graph::registry::BuiltinOp;
use lux_graph::{
    EvalCtx, FrameCtx, FrameMut, FrameRef, GraphProgram, NodeEvent, NodeState, ParamView, StateObj,
};
use lux_model::doc::graph::BlendMode;
use lux_stage::PixelSet;

use crate::blend::{self, Frame};
use crate::state_store::StateStore;
use crate::texture::CpuImage;
use crate::vm::{self, KernelEnv, MAX_INPUTS, OutChunk};

/// Frames with at least this many pixels are evaluated in parallel.
pub const PAR_MIN: usize = 2 * vm::TASK;

/// Maximum control inputs/outputs of one control or CPU node.
const MAX_CTL: usize = 8;

/// Mutable runtime of one live graph instance. Built (allocated) on the compile thread, moved
/// to Render in the `ShowSwap`, then evaluated allocation-free every tick.
pub struct GraphRuntime {
    program: Arc<GraphProgram>,
    param_block: AlignedBuf<f32>,
    derived: Box<[f32]>,
    uregs: Box<[f32]>,
    frames: Box<[Frame]>,
    controls: Box<[[f32; 4]]>,
    impls: Box<[NodeImpl]>,
    faulted: Box<[bool]>,
    fault_pending: Box<[bool]>,
    /// Per kernel: whether its control part succeeded in the last control-only evaluation.
    kernel_ok: Box<[bool]>,
    state_base: u32,
    pixels: usize,
    domain: PixelSet,
    /// Texture registers (`program.textures`), mip chains preallocated.
    textures: Box<[CpuImage]>,
    /// Per texture register: the texel-domain frame a `TexelKernel` evaluates into.
    texel_frames: Box<[Frame]>,
    /// Per-step timing (M1c-C1 X5, 01 §17.1): on while a `telemetry_frames` subscriber wants
    /// node timings ([`set_step_timing`](Self::set_step_timing)).
    timing: bool,
    /// The last evaluation was timed and [`drain_step_timings`](Self::drain_step_timings) has
    /// not reported it yet.
    timed: bool,
    /// Wall time of each program step in the last timed evaluation (ns, saturating).
    step_ns: Box<[u32]>,
}

/// Where the time of one program step goes in the per-node telemetry (01 §17.1 `NodeTiming`):
/// a node slot, a fused kernel (`KERNEL_BIT | kernel`), or nothing (housekeeping steps such as
/// clears, converter copies and feedback copies, which stay in the graphs phase).
#[must_use]
pub fn step_owner(step: &Step) -> Option<u32> {
    match step {
        Step::Control { node, .. }
        | Step::Kernel { node, .. }
        | Step::Cpu { node, .. }
        | Step::Builtin { node, .. }
        | Step::ShaderImage { node, .. } => Some(u32::from(*node)),
        Step::FusedKernel { kernel, .. } | Step::TexelKernel { kernel, .. } => {
            Some(KERNEL_BIT | u32::from(*kernel))
        }
        _ => None,
    }
}

/// Bit of a node-timing `node` value naming a fused kernel (`telemetry.layout`
/// `kernels[].id`) instead of a node slot (the `telemetry_frames` payload's `KERNEL_BIT`).
pub const KERNEL_BIT: u32 = 0x8000_0000;

impl std::fmt::Debug for GraphRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphRuntime")
            .field("graph", &self.program.graph)
            .field("frames", &self.frames.len())
            .field("state_base", &self.state_base)
            .finish_non_exhaustive()
    }
}

/// Shared access to every frame register except one (see [`split_frames`]).
#[derive(Copy, Clone)]
struct Others<'a> {
    lo: &'a [Frame],
    hi: &'a [Frame],
    idx: usize,
}

impl<'a> Others<'a> {
    fn get(self, f: u16) -> Option<FrameRef<'a>> {
        let f = usize::from(f);
        if f < self.idx {
            self.lo.get(f).map(Frame::view)
        } else if f > self.idx {
            self.hi.get(f - self.idx - 1).map(Frame::view)
        } else {
            None
        }
    }
}

/// Disjoint access to frame register `idx` (mutable) and all others (shared).
fn split_frames(frames: &mut [Frame], idx: usize) -> Option<(&mut Frame, Others<'_>)> {
    let (lo, rest) = frames.split_at_mut(idx.min(frames.len()));
    let (out, hi) = rest.split_first_mut()?;
    Some((out, Others { lo, hi, idx }))
}

fn read_ctl(controls: &[[f32; 4]], r: Option<ValueRef>) -> [f32; 4] {
    match r {
        Some(ValueRef::Control(c)) => controls.get(usize::from(c)).copied().unwrap_or([0.0; 4]),
        Some(ValueRef::ControlGray(c)) => {
            let g = controls.get(usize::from(c)).map_or(0.0, |v| v[0]);
            [g, g, g, 0.0]
        }
        Some(ValueRef::Frame(_) | ValueRef::Texture(_)) | None => [0.0; 4],
    }
}

fn custom_state(store: &mut StateStore, base: u32, idx: Option<u32>) -> Option<&mut dyn NodeState> {
    let i = base.checked_add(idx?)?;
    match store.get_mut(i) {
        Some(StateObj::Custom(b)) => Some(b.as_mut()),
        _ => None,
    }
}

/// Composes the params of `node` into the block (02 §3.7, errata E5): document default →
/// `slots[id].smoothed` → in-graph wire → clamp.
fn compose(
    program: &GraphProgram,
    block: &mut [f32],
    controls: &[[f32; 4]],
    slots: &[SlotState],
    node: &NodeSpec,
) {
    let layout = &program.params;
    for i in node.params.0..node.params.1 {
        let i = i as usize;
        let Some(info) = layout.slots.get(i) else {
            continue;
        };
        let off = info.offset as usize;
        let len = (info.len as usize).min(4);
        let mut v = [0.0f32; 4];
        if let Some(d) = layout.defaults.get(off..off + len) {
            v[..len].copy_from_slice(d);
        }
        if let Some(Some(id)) = layout.slot_ids.get(i)
            && let Some(s) = slots.get(id.index())
        {
            v = s.smoothed;
        }
        if info.wired_from.is_some() {
            v = read_ctl(controls, info.wired_from);
        }
        let v = info.kind.clamp(v);
        if let Some(dst) = block.get_mut(off..off + len) {
            dst.copy_from_slice(&v[..len]);
        }
    }
}

/// Param value `key` of `node` from the composed block.
fn block_param(program: &GraphProgram, block: &[f32], node: &NodeSpec, key: &str) -> Option<f32> {
    let s = program
        .params
        .slots
        .get(node.params.0 as usize..node.params.1 as usize)?
        .iter()
        .find(|s| s.key == key)?;
    block.get(s.offset as usize).copied()
}

/// Mutable runtime parts a kernel step needs (split borrows of [`GraphRuntime`]).
struct KernelRun<'r, 'f> {
    program: &'r GraphProgram,
    param_block: &'r mut AlignedBuf<f32>,
    derived: &'r mut [f32],
    uregs: &'r mut [f32],
    frames: &'r mut [Frame],
    controls: &'r [[f32; 4]],
    impls: &'r mut [NodeImpl],
    faulted: &'r mut [bool],
    fault_pending: &'r mut [bool],
    store: &'r mut StateStore,
    base: u32,
    pixels: usize,
    domain: &'r PixelSet,
    fx: &'r FrameCtx<'f>,
    par: bool,
    textures: &'r [CpuImage],
}

/// What [`GraphRuntime`] evaluates in one call.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RunMode<'m> {
    /// Every step, pixels included (CPU backend).
    Full,
    /// GPU backend: control nodes, param composition and kernel `prepare` for every step, and
    /// the full evaluation of the steps flagged in the mask (index = program step; the CPU
    /// partition of `RenderPlan::cpu_steps`, M1c-B1 §4.6). Everything else runs on the GPU
    /// from the composed block, the derived values and the control registers.
    Gpu(&'m [bool]),
}

/// Composes and prepares every node of `prepare` (the control part of a kernel). Returns
/// `false` when the kernel must not run (faulted member, failed `prepare`).
fn prepare_kernel(k: &mut KernelRun<'_, '_>, prepare: &[u16]) -> bool {
    for &node in prepare {
        let ni = usize::from(node);
        let (Some(spec), Some(imp)) = (k.program.nodes.get(ni), k.impls.get_mut(ni)) else {
            return false;
        };
        if k.faulted.get(ni).copied().unwrap_or(true) {
            return false;
        }
        compose(k.program, k.param_block, k.controls, k.fx.slots, spec);
        let block = k
            .param_block
            .get(spec.block.0 as usize..spec.block.1 as usize)
            .unwrap_or(&[]);
        let cx = EvalCtx {
            fx: k.fx,
            params: ParamView::new(block),
            seed: spec.seed,
            domain: k.domain,
        };
        let state = custom_state(k.store, k.base, spec.custom_state);
        let d = k
            .derived
            .get_mut(spec.derived.0 as usize..spec.derived.1 as usize)
            .unwrap_or(&mut []);
        let prep = catch_unwind(AssertUnwindSafe(|| match imp {
            NodeImpl::Kernel(kn) => kn.prepare(&cx, d, state),
            _ => Ok(()),
        }));
        match prep {
            Err(_) => {
                mark_fault(k.faulted, k.fault_pending, ni);
                return false;
            }
            Ok(Err(_)) => return false,
            Ok(Ok(())) => {}
        }
    }
    true
}

/// Runs one (single-node or fused) kernel: composes and prepares every node of `prepare`,
/// runs the uniform prelude, then the varying body into frame `output`. The per-pixel state of
/// `state_node` (if any) is bound. Returns `false` when the output must be cleared.
fn run_kernel(
    k: &mut KernelRun<'_, '_>,
    prepare: &[u16],
    state_node: Option<u16>,
    kernel: u16,
    inputs: &[Option<ValueRef>],
    output: u16,
) -> bool {
    let Some(prog) = k.program.kernels.get(usize::from(kernel)) else {
        return false;
    };
    if !prepare_kernel(k, prepare) {
        return false;
    }
    let controls = k.controls;
    let block_all: &[f32] = k.param_block;
    vm::run_uniform(prog, k.uregs, block_all, k.derived, |p, c| {
        match inputs.get(p as usize).copied().flatten() {
            Some(ValueRef::Control(r) | ValueRef::ControlGray(r)) => controls
                .get(usize::from(r))
                .and_then(|v| v.get(c as usize))
                .copied()
                .unwrap_or(0.0),
            _ => 0.0,
        }
    });
    let spec = state_node.and_then(|n| k.program.nodes.get(usize::from(n)));
    let elems = spec.map_or(0, |s| s.pixel_state_elems);
    let pixels = k.pixels;
    let state: &mut [f32] = match spec
        .and_then(|s| s.pixel_state)
        .and_then(|i| k.base.checked_add(i))
        .and_then(|i| k.store.get_mut(i))
    {
        Some(StateObj::CpuBuf(b)) if b.len() >= pixels * elems as usize => b,
        _ => &mut [],
    };
    let elems = if state.is_empty() { 0 } else { elems };
    let Some((out_f, others)) = split_frames(k.frames, usize::from(output)) else {
        return false;
    };
    let mut ins: [Option<FrameRef<'_>>; MAX_INPUTS] = [None; MAX_INPUTS];
    let mut texs: [Option<&CpuImage>; MAX_INPUTS] = [None; MAX_INPUTS];
    for (i, r) in inputs.iter().enumerate().take(MAX_INPUTS) {
        match r {
            Some(ValueRef::Frame(f)) => ins[i] = others.get(*f),
            Some(ValueRef::Texture(t)) => texs[i] = k.textures.get(usize::from(*t)),
            _ => {}
        }
    }
    let env = KernelEnv {
        prog,
        uregs: k.uregs,
        inputs: ins,
        textures: texs,
        table: &k.fx.stage.table,
        n: u32::try_from(pixels).unwrap_or(u32::MAX),
        state_elems: elems,
    };
    let out = chunk(out_f.view_mut(), state);
    let par = k.par;
    let r = catch_unwind(AssertUnwindSafe(|| {
        vm::run_varying(&env, out, par);
    }));
    if r.is_err() {
        let root = state_node.or_else(|| prepare.last().copied());
        if let Some(n) = root {
            mark_fault(k.faulted, k.fault_pending, usize::from(n));
        }
    }
    r.is_ok()
}

/// Runs a Texels-domain kernel (`Step::TexelKernel`): prepares its members, runs the uniform
/// prelude, then the varying body over `table` (one entry per texel) into `out`. Texture
/// inputs are sampled like in [`run_kernel`]; there are no frame inputs or per-pixel state.
fn run_texel(
    k: &mut KernelRun<'_, '_>,
    prepare: &[u16],
    kernel: u16,
    inputs: &[Option<ValueRef>],
    table: &lux_stage::PixelTable,
    out: &mut Frame,
) -> bool {
    let Some(prog) = k.program.kernels.get(usize::from(kernel)) else {
        return false;
    };
    if !prepare_kernel(k, prepare) {
        return false;
    }
    let controls = k.controls;
    vm::run_uniform(prog, k.uregs, k.param_block, k.derived, |p, c| match inputs
        .get(p as usize)
        .copied()
        .flatten()
    {
        Some(ValueRef::Control(r) | ValueRef::ControlGray(r)) => controls
            .get(usize::from(r))
            .and_then(|v| v.get(c as usize))
            .copied()
            .unwrap_or(0.0),
        _ => 0.0,
    });
    let mut texs: [Option<&CpuImage>; MAX_INPUTS] = [None; MAX_INPUTS];
    for (i, r) in inputs.iter().enumerate().take(MAX_INPUTS) {
        if let Some(ValueRef::Texture(t)) = r {
            texs[i] = k.textures.get(usize::from(*t));
        }
    }
    let env = KernelEnv {
        prog,
        uregs: k.uregs,
        inputs: [None; MAX_INPUTS],
        textures: texs,
        table,
        n: table.len,
        state_elems: 0,
    };
    let o = chunk(out.view_mut(), &mut []);
    let par = k.par;
    let r = catch_unwind(AssertUnwindSafe(|| {
        vm::run_varying(&env, o, par);
    }));
    if r.is_err()
        && let Some(n) = prepare.last()
    {
        mark_fault(k.faulted, k.fault_pending, usize::from(*n));
    }
    r.is_ok()
}

fn mark_fault(faulted: &mut [bool], pending: &mut [bool], i: usize) {
    if let Some(f) = faulted.get_mut(i) {
        *f = true;
    }
    if let Some(f) = pending.get_mut(i) {
        *f = true;
    }
}

fn sanitize(f: &mut Frame) {
    let v = f.view_mut();
    for p in [v.r, v.g, v.b, v.w] {
        for x in p.iter_mut() {
            *x = if x.is_finite() {
                x.clamp(0.0, lux_graph::params::FRAME_MAX)
            } else {
                0.0
            };
        }
    }
    for x in v.a.iter_mut() {
        *x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
}

fn fill(f: &mut Frame, v: [f32; 4]) {
    let m = f.view_mut();
    m.r.fill(v[0]);
    m.g.fill(v[1]);
    m.b.fill(v[2]);
    m.w.fill(v[3]);
    m.a.fill(1.0);
}

fn chunk<'a>(m: FrameMut<'a>, state: &'a mut [f32]) -> OutChunk<'a> {
    OutChunk {
        start: 0,
        r: m.r,
        g: m.g,
        b: m.b,
        w: m.w,
        a: m.a,
        state,
    }
}

impl GraphRuntime {
    /// Preallocates registers and the param block for `program` over `pixels` pixels
    /// (compile thread). `state_base` is the instance's first index in the `StateStore`.
    ///
    /// `impls` must be the implementations built with the program (one per node slot); a
    /// mismatched length is tolerated (missing nodes render black).
    #[must_use]
    pub fn new(
        program: Arc<GraphProgram>,
        impls: Box<[NodeImpl]>,
        pixels: usize,
        state_base: u32,
    ) -> Self {
        let mut param_block = AlignedBuf::filled(program.params.defaults.len().max(1), 0.0f32);
        param_block[..program.params.defaults.len()].copy_from_slice(&program.params.defaults);
        let n_uregs = program
            .kernels
            .iter()
            .map(|k| usize::from(k.n_uregs))
            .max()
            .unwrap_or(0)
            .max(1);
        let frames = (0..program.frame_regs)
            .map(|_| Frame::new(pixels))
            .collect();
        let controls = vec![[0.0f32; 4]; usize::from(program.control_regs)].into_boxed_slice();
        let n_nodes = program.nodes.len();
        let textures = program
            .textures
            .iter()
            .map(|t| {
                let mut img = CpuImage::new(t.w, t.h);
                if t.mips {
                    img.build_mips();
                }
                img
            })
            .collect();
        let texel_frames = program
            .textures
            .iter()
            .map(|t| Frame::new((t.w as usize) * (t.h as usize)))
            .collect();
        Self {
            derived: vec![0.0; program.derived_len as usize].into_boxed_slice(),
            uregs: vec![0.0; n_uregs].into_boxed_slice(),
            param_block,
            frames,
            controls,
            impls,
            faulted: vec![false; n_nodes].into_boxed_slice(),
            fault_pending: vec![false; n_nodes].into_boxed_slice(),
            kernel_ok: vec![true; program.kernels.len()].into_boxed_slice(),
            state_base,
            pixels,
            domain: PixelSet::All {
                n: u32::try_from(pixels).unwrap_or(u32::MAX),
            },
            textures,
            texel_frames,
            timing: false,
            timed: false,
            step_ns: vec![0; program.steps.len()].into_boxed_slice(),
            program,
        }
    }

    /// Turns per-step timing on or off (M1c-C1 X5). Off by default: then an evaluation reads
    /// no clock per step. RT-safe.
    pub fn set_step_timing(&mut self, on: bool) {
        self.timing = on;
        if !on {
            self.timed = false;
        }
    }

    /// Reports the step times of the last timed evaluation once, as `f(owner, ns)` per step
    /// with an owner ([`step_owner`]): a node slot, or `KERNEL_BIT | kernel` for a fused
    /// kernel. Nothing when the instance was not evaluated (or not timed) since the last call.
    /// RT-safe.
    pub fn drain_step_timings(&mut self, mut f: impl FnMut(u32, u32)) {
        if !std::mem::take(&mut self.timed) {
            return;
        }
        for (step, ns) in self.program.steps.iter().zip(self.step_ns.iter_mut()) {
            let t = std::mem::take(ns);
            if let Some(owner) = step_owner(step) {
                f(owner, t);
            }
        }
    }

    /// The program.
    #[must_use]
    pub fn program(&self) -> &Arc<GraphProgram> {
        &self.program
    }

    /// Instance's first index in the `StateStore`.
    #[must_use]
    pub fn state_base(&self) -> u32 {
        self.state_base
    }

    /// Evaluates one frame: composes the param block from `fx.slots`, runs steps (nodes under
    /// `catch_unwind`; a panic quarantines the node with the Black policy and queues a fault
    /// for [`drain_faults`](Self::drain_faults)), and returns the `out` frame (None → black).
    /// RT-safe (see the module docs for the parallel setup).
    pub fn eval(
        &mut self,
        fx: &FrameCtx<'_>,
        store: &mut StateStore,
        pool: &rayon::ThreadPool,
    ) -> Option<FrameRef<'_>> {
        self.eval_with_inputs(fx, store, pool, &[])
    }

    /// [`eval`](Self::eval) for an Effect graph (insert FX, 05 §6.2): `inputs[i]` feeds the
    /// program's `Step::InputFrame { index: i }` (interface input `program.inputs[i]`). A
    /// missing input, or one whose length differs from the instance's pixel count, reads as
    /// transparent black. RT-safe (bounded copies into preallocated registers).
    pub fn eval_with_inputs(
        &mut self,
        fx: &FrameCtx<'_>,
        store: &mut StateStore,
        pool: &rayon::ThreadPool,
        inputs: &[FrameRef<'_>],
    ) -> Option<FrameRef<'_>> {
        let big = self.pixels >= PAR_MIN;
        if big && pool.current_thread_index().is_none() {
            pool.install(|| self.run(fx, store, true, RunMode::Full, inputs));
        } else {
            let par = big && pool.current_thread_index().is_some();
            self.run(fx, store, par, RunMode::Full, inputs);
        }
        let out = usize::from(self.program.output?);
        self.frames.get(out).map(Frame::view)
    }

    /// The control part of one frame for a program whose pixel work runs on the GPU
    /// (`GpuGraphRuntime`): runs the control nodes, composes the param block and runs every
    /// kernel's `prepare` and the `prepare` of every GPU-lowered CPU node (derived values),
    /// with the same fault isolation as [`eval`]. Pixel steps (kernel bodies, CPU nodes, fills,
    /// clears, sanitize) are skipped; read the results
    /// with [`param_block`](Self::param_block), [`derived`](Self::derived),
    /// [`controls`](Self::controls) and [`kernel_ok`](Self::kernel_ok). RT-safe.
    ///
    /// [`eval`]: Self::eval
    pub fn eval_controls(&mut self, fx: &FrameCtx<'_>, store: &mut StateStore) {
        self.run(fx, store, false, RunMode::Gpu(&[]), &[]);
    }

    /// [`eval_controls`](Self::eval_controls) plus the CPU partition of a program whose other
    /// pixel work runs on the GPU (M1c-B1 §4.6): every program step `i` with `cpu[i]` set
    /// (CPU nodes without a GPU lowering, CPU-closed kernels; `RenderPlan::cpu_steps`) runs in
    /// full over the CPU frame registers. Their frame inputs produced on the GPU are what the
    /// last [`frame_mut`](Self::frame_mut) writes left there (the executor's
    /// `ReadbackFrameConsume`); their outputs are read with [`frame`](Self::frame) and uploaded.
    /// RT-safe (the parallel setup of [`eval`](Self::eval) applies).
    pub fn eval_partition(
        &mut self,
        fx: &FrameCtx<'_>,
        store: &mut StateStore,
        pool: &rayon::ThreadPool,
        cpu: &[bool],
    ) {
        let big = self.pixels >= PAR_MIN && cpu.iter().any(|&c| c);
        if big && pool.current_thread_index().is_none() {
            pool.install(|| self.run(fx, store, true, RunMode::Gpu(cpu), &[]));
        } else {
            let par = big && pool.current_thread_index().is_some();
            self.run(fx, store, par, RunMode::Gpu(cpu), &[]);
        }
    }

    /// Frame register `reg` (CPU partition outputs, taps). RT-safe.
    #[must_use]
    pub fn frame(&self, reg: u16) -> Option<FrameRef<'_>> {
        self.frames.get(usize::from(reg)).map(Frame::view)
    }

    /// Mutable frame register `reg` (GPU → CPU readbacks land here before
    /// [`eval_partition`](Self::eval_partition)). RT-safe.
    pub fn frame_mut(&mut self, reg: u16) -> Option<FrameMut<'_>> {
        self.frames.get_mut(usize::from(reg)).map(Frame::view_mut)
    }

    /// The composed param block of the last evaluation (index = `ParamLayout` offset).
    #[must_use]
    pub fn param_block(&self) -> &[f32] {
        &self.param_block
    }

    /// Derived values written by the kernels' `prepare` in the last evaluation.
    #[must_use]
    pub fn derived(&self) -> &[f32] {
        &self.derived
    }

    /// Control registers after the last evaluation.
    #[must_use]
    pub fn controls(&self) -> &[[f32; 4]] {
        &self.controls
    }

    /// Whether kernel `kernel`'s control part succeeded in the last
    /// [`eval_controls`](Self::eval_controls) (`false`: its output must be black).
    #[must_use]
    pub fn kernel_ok(&self, kernel: u16) -> bool {
        self.kernel_ok
            .get(usize::from(kernel))
            .copied()
            .unwrap_or(false)
    }

    /// A compiled-in `node_tap` value after the last [`GraphRuntime::eval`] (01-10): the
    /// frame of `(node, port)` if the program was compiled with that tap and it is per-pixel.
    #[must_use]
    pub fn tap_frame(&self, node: lux_core::id::NodeId, port: &str) -> Option<FrameRef<'_>> {
        match self.program.tap(node, port)?.value {
            ValueRef::Frame(f) => self.frames.get(usize::from(f)).map(Frame::view),
            _ => None,
        }
    }

    /// A compiled-in control-rate tap value (`[f32; 4]`).
    #[must_use]
    pub fn tap_control(&self, node: lux_core::id::NodeId, port: &str) -> Option<[f32; 4]> {
        match self.program.tap(node, port)?.value {
            ValueRef::Control(c) | ValueRef::ControlGray(c) => {
                self.controls.get(usize::from(c)).copied()
            }
            _ => None,
        }
    }

    /// Number of nodes quarantined in this epoch.
    #[must_use]
    pub fn faulted_count(&self) -> usize {
        self.faulted.iter().filter(|&&f| f).count()
    }

    /// Calls `f(node_slot)` for every node that faulted since the last drain (the engine turns
    /// these into `RtEvent::NodeFault { instance, node }`). RT-safe.
    pub fn drain_faults(&mut self, mut f: impl FnMut(u32)) {
        for (i, p) in self.fault_pending.iter_mut().enumerate() {
            if std::mem::take(p) {
                f(i as u32);
            }
        }
    }

    /// Delivers a lifecycle event to every node (under `catch_unwind`). RT-safe.
    pub fn notify(&mut self, ev: NodeEvent, store: &mut StateStore) {
        for (i, imp) in self.impls.iter_mut().enumerate() {
            if self.faulted.get(i).copied().unwrap_or(true) {
                continue;
            }
            let idx = self.program.nodes.get(i).and_then(|n| n.custom_state);
            let state = custom_state(store, self.state_base, idx);
            let r = catch_unwind(AssertUnwindSafe(|| match imp {
                NodeImpl::Kernel(k) => k.on_event(ev, state),
                NodeImpl::Cpu(c) => c.on_event(ev, state),
                NodeImpl::Control(c) => c.on_event(ev, state),
                _ => {}
            }));
            if r.is_err() {
                self.faulted[i] = true;
                self.fault_pending[i] = true;
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    fn run(
        &mut self,
        fx: &FrameCtx<'_>,
        store: &mut StateStore,
        par: bool,
        mode: RunMode<'_>,
        inputs: &[FrameRef<'_>],
    ) {
        let Self {
            program,
            param_block,
            derived,
            uregs,
            frames,
            controls,
            impls,
            faulted,
            fault_pending,
            kernel_ok,
            state_base,
            pixels,
            domain,
            textures,
            texel_frames,
            timing,
            timed,
            step_ns,
        } = self;
        let program: &GraphProgram = program;
        let base = *state_base;
        // Per-step timing: each step's time runs from its start to the next step's start (or
        // the end of the loop), so steps that `continue` early are timed too.
        let timing = *timing;
        let mut open: Option<(usize, Instant)> = None;
        let mut close = |open: Option<(usize, Instant)>, now: Instant| {
            if let Some((i, t0)) = open
                && let Some(ns) = step_ns.get_mut(i)
            {
                let d =
                    u32::try_from(now.saturating_duration_since(t0).as_nanos()).unwrap_or(u32::MAX);
                *ns = ns.saturating_add(d);
            }
        };
        if timing {
            *timed = true;
        }
        for (si, step) in program.steps.iter().enumerate() {
            if timing {
                let now = Instant::now();
                close(open, now);
                open = Some((si, now));
            }
            // GPU backend: only the CPU partition's steps run in full.
            let control_only = match mode {
                RunMode::Full => false,
                RunMode::Gpu(cpu) => !cpu.get(si).copied().unwrap_or(false),
            };
            // A GPU-lowered CPU node (`gen.fire`): its control part writes the derived
            // values its GPU pass reads; a failed or quarantined control part zeroes them (the
            // pass then renders transparent black, like the cleared CPU output).
            if control_only
                && let Step::Cpu {
                    node, gpu: Some(_), ..
                } = step
            {
                let ni = usize::from(*node);
                if let (Some(spec), Some(imp)) = (program.nodes.get(ni), impls.get_mut(ni)) {
                    compose(program, param_block, controls, fx.slots, spec);
                    let block = param_block
                        .get(spec.block.0 as usize..spec.block.1 as usize)
                        .unwrap_or(&[]);
                    let cx = EvalCtx {
                        fx,
                        params: ParamView::new(block),
                        seed: spec.seed,
                        domain,
                    };
                    let state = custom_state(store, base, spec.custom_state);
                    let d = derived
                        .get_mut(spec.derived.0 as usize..spec.derived.1 as usize)
                        .unwrap_or(&mut []);
                    let ok = !faulted[ni]
                        && match catch_unwind(AssertUnwindSafe(|| match imp {
                            NodeImpl::Cpu(c) => c.prepare(&cx, d, state),
                            _ => Ok(()),
                        })) {
                            Ok(r) => r.is_ok(),
                            Err(_) => {
                                mark_fault(faulted, fault_pending, ni);
                                false
                            }
                        };
                    if !ok
                        && let Some(d) =
                            derived.get_mut(spec.derived.0 as usize..spec.derived.1 as usize)
                    {
                        d.fill(0.0);
                    }
                }
                continue;
            }
            if control_only
                && !matches!(
                    step,
                    Step::Control { .. }
                        | Step::Kernel { .. }
                        | Step::FusedKernel { .. }
                        | Step::TexelKernel { .. }
                        | Step::ShaderImage { .. }
                )
            {
                // Node-encoded GPU passes still need their composed params (the executor
                // stages the whole block).
                let node = match step {
                    Step::Builtin { node, .. } | Step::ShaderImage { node, .. } => Some(*node),
                    _ => None,
                };
                if let Some(spec) = node.and_then(|n| program.nodes.get(usize::from(n))) {
                    compose(program, param_block, controls, fx.slots, spec);
                }
                // Pixel work: done by the GPU executor.
                continue;
            }
            match step {
                Step::Control {
                    node,
                    inputs,
                    outputs,
                } => {
                    let ni = usize::from(*node);
                    let mut outs = [[0.0f32; 4]; MAX_CTL];
                    let n_out = outputs.len().min(MAX_CTL);
                    if let (Some(spec), Some(imp), false) =
                        (program.nodes.get(ni), impls.get_mut(ni), faulted[ni])
                    {
                        compose(program, param_block, controls, fx.slots, spec);
                        let mut ins = [[0.0f32; 4]; MAX_CTL];
                        for (k, r) in inputs.iter().enumerate().take(MAX_CTL) {
                            ins[k] = read_ctl(controls, *r);
                        }
                        let n_in = inputs.len().min(MAX_CTL);
                        let block = param_block
                            .get(spec.block.0 as usize..spec.block.1 as usize)
                            .unwrap_or(&[]);
                        let cx = EvalCtx {
                            fx,
                            params: ParamView::new(block),
                            seed: spec.seed,
                            domain,
                        };
                        let state = custom_state(store, base, spec.custom_state);
                        let r = catch_unwind(AssertUnwindSafe(|| match imp {
                            NodeImpl::Control(c) => c.eval(
                                &mut ControlIo {
                                    inputs: &ins[..n_in],
                                    outputs: &mut outs[..n_out],
                                },
                                &cx,
                                state,
                            ),
                            _ => Ok(()),
                        }));
                        match r {
                            Ok(Ok(())) => {}
                            Ok(Err(_)) => outs = [[0.0; 4]; MAX_CTL],
                            Err(_) => {
                                outs = [[0.0; 4]; MAX_CTL];
                                mark_fault(faulted, fault_pending, ni);
                            }
                        }
                    }
                    for (k, &r) in outputs.iter().enumerate().take(n_out) {
                        if let Some(c) = controls.get_mut(usize::from(r)) {
                            *c = if outs[k].iter().all(|x| x.is_finite()) {
                                outs[k]
                            } else {
                                [0.0; 4]
                            };
                        }
                    }
                }
                Step::Kernel {
                    node,
                    kernel,
                    inputs,
                    output,
                } => {
                    let mut run = KernelRun {
                        program,
                        param_block,
                        derived,
                        uregs,
                        frames,
                        controls,
                        impls,
                        faulted,
                        fault_pending,
                        store,
                        base,
                        pixels: *pixels,
                        domain,
                        fx,
                        par,
                        textures,
                    };
                    if control_only {
                        let ok = prepare_kernel(&mut run, std::slice::from_ref(node));
                        if let Some(k) = kernel_ok.get_mut(usize::from(*kernel)) {
                            *k = ok;
                        }
                        continue;
                    }
                    let ok = run_kernel(
                        &mut KernelRun {
                            program,
                            param_block,
                            derived,
                            uregs,
                            frames,
                            controls,
                            impls,
                            faulted,
                            fault_pending,
                            store,
                            base,
                            pixels: *pixels,
                            domain,
                            fx,
                            par,
                            textures,
                        },
                        std::slice::from_ref(node),
                        Some(*node),
                        *kernel,
                        inputs,
                        *output,
                    );
                    if !ok && let Some(f) = frames.get_mut(usize::from(*output)) {
                        f.clear();
                    }
                }
                Step::FusedKernel {
                    kernel,
                    members,
                    prepare,
                    inputs,
                    output,
                    state_node,
                } => {
                    if control_only {
                        let ok = members.iter().all(|m| !faulted[usize::from(*m)])
                            && prepare_kernel(
                                &mut KernelRun {
                                    program,
                                    param_block,
                                    derived,
                                    uregs,
                                    frames,
                                    controls,
                                    impls,
                                    faulted,
                                    fault_pending,
                                    store,
                                    base,
                                    pixels: *pixels,
                                    domain,
                                    fx,
                                    par,
                                    textures,
                                },
                                prepare,
                            );
                        if let Some(k) = kernel_ok.get_mut(usize::from(*kernel)) {
                            *k = ok;
                        }
                        continue;
                    }
                    let ok = members.iter().all(|m| !faulted[usize::from(*m)])
                        && run_kernel(
                            &mut KernelRun {
                                program,
                                param_block,
                                derived,
                                uregs,
                                frames,
                                controls,
                                impls,
                                faulted,
                                fault_pending,
                                store,
                                base,
                                pixels: *pixels,
                                domain,
                                fx,
                                par,
                                textures,
                            },
                            prepare,
                            *state_node,
                            *kernel,
                            inputs,
                            *output,
                        );
                    if !ok && let Some(f) = frames.get_mut(usize::from(*output)) {
                        f.clear();
                    }
                }
                Step::TexelKernel {
                    kernel,
                    members,
                    prepare,
                    inputs,
                    texture,
                } => {
                    let t = usize::from(*texture);
                    if control_only {
                        // The GPU runs the body; its members' control part runs here.
                        let ok = members.iter().all(|m| !faulted[usize::from(*m)])
                            && prepare_kernel(
                                &mut KernelRun {
                                    program,
                                    param_block,
                                    derived,
                                    uregs,
                                    frames,
                                    controls,
                                    impls,
                                    faulted,
                                    fault_pending,
                                    store,
                                    base,
                                    pixels: *pixels,
                                    domain,
                                    fx,
                                    par,
                                    textures,
                                },
                                prepare,
                            );
                        if let Some(k) = kernel_ok.get_mut(usize::from(*kernel)) {
                            *k = ok;
                        }
                        continue;
                    }
                    let ok = members.iter().all(|m| !faulted[usize::from(*m)])
                        && match (texel_frames.get_mut(t), program.texel_tables.get(t)) {
                            (Some(out), Some(table)) => run_texel(
                                &mut KernelRun {
                                    program,
                                    param_block,
                                    derived,
                                    uregs,
                                    frames,
                                    controls,
                                    impls,
                                    faulted,
                                    fault_pending,
                                    store,
                                    base,
                                    pixels: *pixels,
                                    domain,
                                    fx,
                                    par,
                                    textures,
                                },
                                prepare,
                                *kernel,
                                inputs,
                                table,
                                out,
                            ),
                            _ => false,
                        };
                    if let Some(img) = textures.get_mut(t) {
                        match texel_frames.get(t) {
                            Some(f) if ok => {
                                let v = f.view();
                                for (dst, src) in img.planes.iter_mut().zip([v.r, v.g, v.b, v.a]) {
                                    let n = dst.len().min(src.len());
                                    dst[..n].copy_from_slice(&src[..n]);
                                }
                                img.update_mips();
                            }
                            _ => img.clear(),
                        }
                    }
                }
                Step::Cpu {
                    node,
                    inputs,
                    frame_out,
                    controls_out,
                    ..
                } => {
                    let ni = usize::from(*node);
                    let n_out = controls_out.len().min(MAX_CTL);
                    let mut outs = [[0.0f32; 4]; MAX_CTL];
                    let mut ok = false;
                    if let (Some(spec), Some(imp), false) =
                        (program.nodes.get(ni), impls.get_mut(ni), faulted[ni])
                    {
                        compose(program, param_block, controls, fx.slots, spec);
                        let block = param_block
                            .get(spec.block.0 as usize..spec.block.1 as usize)
                            .unwrap_or(&[]);
                        let cx = EvalCtx {
                            fx,
                            params: ParamView::new(block),
                            seed: spec.seed,
                            domain,
                        };
                        // Custom state and per-pixel buffer (carried, remapped like kernel
                        // state, 02 §8.5).
                        let (custom, pix) = store.pair_mut(
                            spec.custom_state.and_then(|i| base.checked_add(i)),
                            spec.pixel_state.and_then(|i| base.checked_add(i)),
                        );
                        let state = match custom {
                            Some(StateObj::Custom(b)) => Some(b.as_mut() as &mut dyn NodeState),
                            _ => None,
                        };
                        let want = *pixels * spec.pixel_state_elems as usize;
                        let pixel_state = match pix {
                            Some(StateObj::CpuBuf(b)) if want > 0 && b.len() >= want => {
                                Some(&mut b[..want])
                            }
                            _ => None,
                        };
                        let mut ctl_in = [[0.0f32; 4]; MAX_CTL];
                        for (k, r) in inputs.iter().enumerate().take(MAX_CTL) {
                            ctl_in[k] = read_ctl(controls, *r);
                        }
                        let n_in = inputs.len().min(MAX_CTL);
                        let call = |frames_in: &[Option<FrameRef<'_>>],
                                    frame_out: Option<FrameMut<'_>>,
                                    outs: &mut [ControlValue]| {
                            catch_unwind(AssertUnwindSafe(|| match imp {
                                NodeImpl::Cpu(c) => c.process(
                                    &mut CpuIo {
                                        frames_in,
                                        controls_in: &ctl_in[..n_in],
                                        frame_out,
                                        controls_out: outs,
                                        pixel_state,
                                    },
                                    &cx,
                                    state,
                                ),
                                _ => Ok(()),
                            }))
                        };
                        let r = match frame_out.and_then(|f| split_frames(frames, usize::from(f))) {
                            Some((out_f, others)) => {
                                let mut fin: [Option<FrameRef<'_>>; MAX_INPUTS] =
                                    [None; MAX_INPUTS];
                                for (k, r) in inputs.iter().enumerate().take(MAX_INPUTS) {
                                    if let Some(ValueRef::Frame(f)) = r {
                                        fin[k] = others.get(*f);
                                    }
                                }
                                let n = inputs.len().min(MAX_INPUTS);
                                call(&fin[..n], Some(out_f.view_mut()), &mut outs[..n_out])
                            }
                            None => {
                                let mut fin: [Option<FrameRef<'_>>; MAX_INPUTS] =
                                    [None; MAX_INPUTS];
                                for (k, r) in inputs.iter().enumerate().take(MAX_INPUTS) {
                                    if let Some(ValueRef::Frame(f)) = r {
                                        fin[k] = frames.get(usize::from(*f)).map(Frame::view);
                                    }
                                }
                                let n = inputs.len().min(MAX_INPUTS);
                                call(&fin[..n], None, &mut outs[..n_out])
                            }
                        };
                        match r {
                            Ok(Ok(())) => ok = true,
                            Ok(Err(_)) => {}
                            Err(_) => mark_fault(faulted, fault_pending, ni),
                        }
                    }
                    if !ok {
                        outs = [[0.0; 4]; MAX_CTL];
                        if let Some(f) = frame_out.and_then(|f| frames.get_mut(usize::from(f))) {
                            f.clear();
                        }
                    }
                    for (k, &r) in controls_out.iter().enumerate().take(n_out) {
                        if let Some(c) = controls.get_mut(usize::from(r)) {
                            *c = outs[k];
                        }
                    }
                }
                Step::Builtin {
                    node,
                    op,
                    inputs,
                    output,
                } => {
                    let ni = usize::from(*node);
                    let Some((out_f, others)) = split_frames(frames, usize::from(*output)) else {
                        continue;
                    };
                    let spec = match program.nodes.get(ni) {
                        Some(s) if !faulted[ni] => s,
                        _ => {
                            out_f.clear();
                            continue;
                        }
                    };
                    compose(program, param_block, controls, fx.slots, spec);
                    match op {
                        BuiltinOp::Blend => {
                            let mode = block_param(program, param_block, spec, "mode")
                                .and_then(|m| BlendMode::from_index(m as u16))
                                .unwrap_or_default();
                            let opacity =
                                block_param(program, param_block, spec, "opacity").unwrap_or(1.0);
                            let mut dst = out_f.view_mut();
                            match inputs
                                .first()
                                .copied()
                                .flatten()
                                .and_then(|a| others.get(a))
                            {
                                Some(a) => blend::copy(&mut dst, a),
                                None => dst.clear(),
                            }
                            if let Some(b) =
                                inputs.get(1).copied().flatten().and_then(|b| others.get(b))
                            {
                                blend::blend(mode, &mut dst, b, opacity, 1.0);
                            }
                            let _ = par;
                        }
                        _ => out_f.clear(),
                    }
                }
                Step::Rasterize { src, dst } => {
                    if let Some((out_f, others)) = split_frames(frames, usize::from(*dst)) {
                        match others.get(*src) {
                            Some(s) => blend::copy(&mut out_f.view_mut(), s),
                            None => out_f.clear(),
                        }
                    }
                }
                Step::Fill { src, dst } => {
                    let v = read_ctl(controls, Some(*src));
                    if let Some(f) = frames.get_mut(usize::from(*dst)) {
                        fill(f, v);
                    }
                }
                Step::Clear { frame } => {
                    if let Some(f) = frames.get_mut(usize::from(*frame)) {
                        f.clear();
                    }
                }
                Step::Sanitize { frame } => {
                    if let Some(f) = frames.get_mut(usize::from(*frame)) {
                        sanitize(f);
                    }
                }
                Step::FeedbackRead { state, dst } => {
                    let buf = match base.checked_add(*state).and_then(|i| store.get_mut(i)) {
                        Some(StateObj::CpuBuf(b)) if b.len() >= 5 * *pixels => Some(&b[..]),
                        _ => None,
                    };
                    if let Some(f) = frames.get_mut(usize::from(*dst)) {
                        match buf {
                            Some(b) => {
                                let m = f.view_mut();
                                let n = *pixels;
                                for (k, plane) in [m.r, m.g, m.b, m.w, m.a].into_iter().enumerate()
                                {
                                    let len = plane.len().min(n);
                                    plane[..len].copy_from_slice(&b[k * n..k * n + len]);
                                }
                            }
                            None => f.clear(),
                        }
                    }
                }
                Step::InputFrame { index, dst } => {
                    if let Some(f) = frames.get_mut(usize::from(*dst)) {
                        match inputs.get(usize::from(*index)) {
                            Some(src) if src.len() == f.len() => {
                                blend::copy(&mut f.view_mut(), *src);
                            }
                            _ => f.clear(),
                        }
                    }
                }
                Step::FeedbackWrite { state, src } => {
                    let n = *pixels;
                    if let Some(StateObj::CpuBuf(b)) =
                        base.checked_add(*state).and_then(|i| store.get_mut(i))
                        && b.len() >= 5 * n
                    {
                        match src.and_then(|f| frames.get(usize::from(f))) {
                            Some(f) => {
                                let v = f.view();
                                for (k, plane) in [v.r, v.g, v.b, v.w, v.a].into_iter().enumerate()
                                {
                                    let len = plane.len().min(n);
                                    b[k * n..k * n + len].copy_from_slice(&plane[..len]);
                                }
                            }
                            None => b[..5 * n].fill(0.0),
                        }
                    }
                }
                // Image-flavour shaders are GPU passes (02 §10.1); the CPU backend never
                // compiles them (E0501), so a program carrying one renders it transparent.
                // Its clock (`time`, `beat`, `dt`) is a kernel-node `prepare` into the derived
                // values the GPU pass reads; the node's params are composed with it.
                Step::ShaderImage { node, texture, .. } => {
                    let mut run = KernelRun {
                        program,
                        param_block,
                        derived,
                        uregs,
                        frames,
                        controls,
                        impls,
                        faulted,
                        fault_pending,
                        store,
                        base,
                        pixels: *pixels,
                        domain,
                        fx,
                        par,
                        textures,
                    };
                    let _ = prepare_kernel(&mut run, std::slice::from_ref(node));
                    if !control_only && let Some(img) = textures.get_mut(usize::from(*texture)) {
                        img.clear();
                    }
                }
                _ => {}
            }
        }
        if timing {
            close(open, Instant::now());
        }
    }
}
