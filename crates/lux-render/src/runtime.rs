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
    state_base: u32,
    pixels: usize,
    domain: PixelSet,
}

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
        Some(ValueRef::Frame(_)) | None => [0.0; 4],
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
        Self {
            derived: vec![0.0; program.derived_len as usize].into_boxed_slice(),
            uregs: vec![0.0; n_uregs].into_boxed_slice(),
            param_block,
            frames,
            controls,
            impls,
            faulted: vec![false; n_nodes].into_boxed_slice(),
            fault_pending: vec![false; n_nodes].into_boxed_slice(),
            state_base,
            pixels,
            domain: PixelSet::All {
                n: u32::try_from(pixels).unwrap_or(u32::MAX),
            },
            program,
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
        let big = self.pixels >= PAR_MIN;
        if big && pool.current_thread_index().is_none() {
            pool.install(|| self.run(fx, store, true));
        } else {
            let par = big && pool.current_thread_index().is_some();
            self.run(fx, store, par);
        }
        let out = usize::from(self.program.output?);
        self.frames.get(out).map(Frame::view)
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
    fn run(&mut self, fx: &FrameCtx<'_>, store: &mut StateStore, par: bool) {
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
            state_base,
            pixels,
            domain,
        } = self;
        let program: &GraphProgram = program;
        let base = *state_base;
        for step in &program.steps {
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
                    let ni = usize::from(*node);
                    let ok = match (
                        program.nodes.get(ni),
                        impls.get_mut(ni),
                        program.kernels.get(usize::from(*kernel)),
                    ) {
                        (Some(spec), Some(imp), Some(prog)) if !faulted[ni] => {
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
                            // Control part.
                            let state = custom_state(store, base, spec.custom_state);
                            let d = derived
                                .get_mut(spec.derived.0 as usize..spec.derived.1 as usize)
                                .unwrap_or(&mut []);
                            let prep = catch_unwind(AssertUnwindSafe(|| match imp {
                                NodeImpl::Kernel(k) => k.prepare(&cx, d, state),
                                _ => Ok(()),
                            }));
                            match prep {
                                Err(_) => {
                                    mark_fault(faulted, fault_pending, ni);
                                    false
                                }
                                Ok(Err(_)) => false,
                                Ok(Ok(())) => {
                                    // Uniform prelude.
                                    let block_all: &[f32] = param_block;
                                    vm::run_uniform(prog, uregs, block_all, derived, |p, c| {
                                        let r = inputs.get(p as usize).copied().flatten();
                                        match r {
                                            Some(
                                                ValueRef::Control(r) | ValueRef::ControlGray(r),
                                            ) => controls
                                                .get(usize::from(r))
                                                .and_then(|v| v.get(c as usize))
                                                .copied()
                                                .unwrap_or(0.0),
                                            _ => 0.0,
                                        }
                                    });
                                    // Varying body.
                                    let elems = spec.pixel_state_elems;
                                    let state: &mut [f32] = match spec
                                        .pixel_state
                                        .and_then(|i| base.checked_add(i))
                                        .and_then(|i| store.get_mut(i))
                                    {
                                        Some(StateObj::CpuBuf(b))
                                            if b.len() >= *pixels * elems as usize =>
                                        {
                                            b
                                        }
                                        _ => &mut [],
                                    };
                                    let elems = if state.is_empty() { 0 } else { elems };
                                    match split_frames(frames, usize::from(*output)) {
                                        Some((out_f, others)) => {
                                            let mut ins: [Option<FrameRef<'_>>; MAX_INPUTS] =
                                                [None; MAX_INPUTS];
                                            for (k, r) in inputs.iter().enumerate().take(MAX_INPUTS)
                                            {
                                                if let Some(ValueRef::Frame(f)) = r {
                                                    ins[k] = others.get(*f);
                                                }
                                            }
                                            let env = KernelEnv {
                                                prog,
                                                uregs,
                                                inputs: ins,
                                                table: &fx.stage.table,
                                                n: u32::try_from(*pixels).unwrap_or(u32::MAX),
                                                state_elems: elems,
                                            };
                                            let out = chunk(out_f.view_mut(), state);
                                            let r = catch_unwind(AssertUnwindSafe(|| {
                                                vm::run_varying(&env, out, par);
                                            }));
                                            if r.is_err() {
                                                mark_fault(faulted, fault_pending, ni);
                                            }
                                            r.is_ok()
                                        }
                                        None => false,
                                    }
                                }
                            }
                        }
                        _ => false,
                    };
                    if !ok && let Some(f) = frames.get_mut(usize::from(*output)) {
                        f.clear();
                    }
                }
                Step::Cpu {
                    node,
                    inputs,
                    frame_out,
                    controls_out,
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
                        let state = custom_state(store, base, spec.custom_state);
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
                _ => {}
            }
        }
    }
}
