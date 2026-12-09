//! Shared fixtures of the GPU integration tests (gpu owner): hand-written kernels that follow
//! the 02 §7.4 binding ABI exactly as codegen emits it, their CPU references, and helpers to
//! build plans and runtimes without a graph compile. The CPU side is always the oracle.
#![allow(dead_code, unreachable_pub, clippy::panic)]

use std::sync::Arc;

use lux_core::Epoch;
use lux_graph::caps::EngineCaps;
use lux_graph::plan::{Lifetime, PlanStep, PlannedResource, RenderPlan, ResourceDesc};
use lux_graph::wgsl::WgslKernel;
use lux_graph::wgsl::abi::{ENTRY_POINT, IoBinding, WORKGROUP_PIXELS};
use lux_render::Frame;
use lux_render::gpu::{
    CompiledKernel, GpuContext, GpuFrame, GpuGraphDesc, GpuGraphRuntime, IoRef, KernelBinding,
    PipelineCache, PixelColumns, TransientArena,
};

/// Per-element bounds of the texture path (`tex_tol`, M1c-B1 §4.4), shared with the engine
/// parity suite.
#[path = "../../../lux-engine/tests/gpu_parity/tex_tol.rs"]
pub mod tex_tol;

/// f16 storage tolerance of the parity suite (02 §20.2).
pub const F16_TOL: f32 = 2e-3;

const HEADER: &str = r"
struct Params { v: array<vec4<f32>, 4> };
struct Frame { t: f32, dt: f32, beat: f32, frame_idx: u32, n_domain: u32, _pad: vec3<u32> };
@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<uniform> F: Frame;
@group(0) @binding(2) var<storage, read> domain_idx: array<u32>;
";

const STORE: &str = r"
fn store(i: u32, c: vec4<f32>, a: f32) {
    out_rgbw[i] = lux_pack4(c);
    out_a[i] = a;
}
";

fn kernel(body: &str, io: &[IoBinding], tag: &str) -> WgslKernel {
    let source = format!(
        "// kernel {tag}\n{HEADER}{}{body}",
        lux_graph::wgsl::pack::PACK_WGSL
    );
    let lines = u32::try_from(source.lines().count()).unwrap_or(u32::MAX);
    WgslKernel {
        source,
        entry: ENTRY_POINT,
        io: io.into(),
        io_ports: vec![u16::MAX; io.len()].into(),
        workgroup: [WORKGROUP_PIXELS, 1, 1],
        source_map: vec![(0..lines + 1, lux_core::id::NodeId::from_u128(0x5eed))].into(),
        sanitizes_output: false,
    }
}

/// `plasma`: Pixels domain, reads the position column, writes one frame.
/// `c = (s, 1 - s, P[0].y, P[0].w)`, `s = sin(pos.x · P[0].x + F.t) · 0.5 + 0.5`, α = 1.
///
/// The argument is range-reduced to `[-π, π]` (by a multiply, never a division) before `sin`:
/// WGSL only bounds `sin` there (absolute error ≤ 2^-11), outside it a conforming driver
/// (WARP, Metal fast math) may return anything. See [`plasma_tol`].
#[must_use]
pub fn plasma_kernel(salt: u32) -> WgslKernel {
    let body = format!(
        r"
@group(1) @binding(1) var<storage, read> px_pos: array<vec4<f32>>;
@group(2) @binding(0) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read_write> out_a: array<f32>;
{STORE}
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= F.n_domain) {{ return; }}
    let i = domain_idx[gid.x];
    let a = px_pos[i].x * P.v[0].x + F.t;
    let r = a - 6.2831855 * floor(a * 0.15915494 + 0.5);
    let s = sin(r) * 0.5 + 0.5 + f32({salt}u) * 0.0;
    store(i, vec4<f32>(s, 1.0 - s, P.v[0].y, P.v[0].w), 1.0);
}}
"
    );
    kernel(&body, &[IoBinding::FrameOut], &format!("plasma{salt}"))
}

/// CPU reference of [`plasma_kernel`] for pixel position `x`.
#[must_use]
pub fn plasma_ref(x: f32, p0: [f32; 4], t: f32) -> [f32; 5] {
    let s = plasma_arg(x, p0, t).sin() * 0.5 + 0.5;
    [s, 1.0 - s, p0[1], p0[3], 1.0]
}

/// The range-reduced `sin` argument of [`plasma_kernel`], with the same f32 operations.
fn plasma_arg(x: f32, p0: [f32; 4], t: f32) -> f32 {
    let a = x * p0[0] + t;
    a - 6.283_185_5 * (a * 0.159_154_94 + 0.5).floor()
}

/// Absolute error bound, per plane, of the *pre-storage* values of [`plasma_kernel`] against
/// [`plasma_ref`], from the WGSL accuracy table (WGSL §17.7, f32):
///
/// - `sin` on `[-π, π]`: absolute error ≤ 2^-11, halved by `· 0.5` → 2^-12 on `s` and `1 - s`;
/// - the argument: `*` and `+` are correctly rounded, but a driver may or may not contract them
///   into an `fma`, so `a` (hence `r`, and `s` with slope ≤ ½) may differ by ~1 f32 ULP of
///   `|a|`; budgeted as `ε·|a|` (`|sin'| ≤ 1`, so this is ≥ twice the true effect);
/// - a 2^-20 floor for the final `· 0.5 + 0.5` roundings (each ≤ 2^-24 near 1).
///
/// Constant planes (`P[0].y`, `P[0].w`) and α are exact before storage.
#[must_use]
pub fn plasma_err(x: f32, p0: [f32; 4], t: f32) -> [f32; 5] {
    let a = x * p0[0] + t;
    let e = WGSL_SIN_ABS_ERR * 0.5 + f32::EPSILON * a.abs() + F32_FLOOR;
    [e, e, 0.0, 0.0, 0.0]
}

/// WGSL accuracy of `sin`/`cos` (f32) on `[-π, π]`: absolute error ≤ 2^-11.
pub const WGSL_SIN_ABS_ERR: f32 = 1.0 / 2048.0;

/// Floor for f32 rounding of a few correctly rounded ops on values ≤ 1.
const F32_FLOOR: f32 = 1.0 / 1_048_576.0;

/// One f16 ULP at magnitude `v` (the spacing of f16 values in `|v|`'s binade; 2^-24 below the
/// normal range). Saturates at the top binade; values above 65504 are not representable.
#[must_use]
pub fn f16_ulp(v: f32) -> f32 {
    let a = v.abs();
    if a < 1.0 / 16_384.0 {
        return 1.0 / 16_777_216.0;
    }
    let e = i32::try_from((a.to_bits() >> 23) & 0xff).unwrap_or(0) - 127;
    2f32.powi(e.min(15) - 10)
}

/// Bound on `|gpu − cpu|` for one plane value of the chain
/// `pre (± pre_err) → f16 store → · gain → clamp → f16 store`, where `want` is the CPU result
/// of that chain in f32 (no f16 quantisation) and `pre` the CPU value before the first store.
///
/// Every term comes from the WGSL accuracy table, propagated through the chain:
///
/// 1. `pre_err`: the kernel's own error before storage (e.g. [`plasma_err`]);
/// 2. f32→f16 store (`pack2x16float`): WGSL lets the conversion round to *either* neighbour,
///    so ≤ 1 f16 ULP at the stored magnitude — not the ½ ULP of round-to-nearest;
/// 3. `· gain` is correctly rounded, so steps 1–2 scale by `|gain|` (plus 2^-20 relative slack
///    for the multiply and the unpack);
/// 4. `clamp` is non-expansive (it never increases the difference);
/// 5. the second f16 store adds ≤ 1 f16 ULP at the output magnitude.
///
/// So with `gain = 100`, values in `[0.5, 1)` carry `100 · (2^-12 + 2^-11) ≈ 0.073` before the
/// final store, plus 2^-5 at `[32, 64)`: a bound of ≈ 0.105 where a fixed `64·10^-3` assumed
/// the intermediate quantisation and the `sin` error vanish under amplification.
#[must_use]
pub fn chain_tol(pre: f32, pre_err: f32, gain: f32, want: f32) -> f32 {
    let g = gain.abs();
    let stored = pre_err + f16_ulp(pre.abs() + pre_err);
    let amplified = g * stored + (g * pre.abs() + want.abs()) * F32_FLOOR;
    amplified + f16_ulp(want.abs() + amplified)
}

/// Checks `got` against `want` element-wise within the per-element bound `tol`; the error
/// names the first violation (plane, pixel, values, bound) and the worst excess ratio.
///
/// # Errors
/// The description of the worst violation.
pub fn check_within(want: &Frame, got: &Frame, tol: &Frame) -> Result<(), String> {
    let (w, g, t) = (want.view(), got.view(), tol.view());
    if want.len() != got.len() || want.len() != tol.len() {
        return Err(format!(
            "length mismatch: want {} got {} tol {}",
            want.len(),
            got.len(),
            tol.len()
        ));
    }
    let planes = [
        (w.r, g.r, t.r),
        (w.g, g.g, t.g),
        (w.b, g.b, t.b),
        (w.w, g.w, t.w),
        (w.a, g.a, t.a),
    ];
    let mut worst: Option<(f32, String)> = None;
    for (plane, (w, g, t)) in planes.into_iter().enumerate() {
        for (i, ((&w, &g), &t)) in w.iter().zip(g).zip(t).enumerate() {
            let d = (w - g).abs();
            // NaN-safe: a NaN difference is a violation.
            if d.is_nan() || d > t {
                let ratio = d / t.max(f32::MIN_POSITIVE);
                if worst.as_ref().is_none_or(|(r, _)| ratio > *r) {
                    worst = Some((
                        ratio,
                        format!("plane {plane} pixel {i}: cpu {w} gpu {g} |d| {d} > bound {t}"),
                    ));
                }
            }
        }
    }
    worst.map_or(Ok(()), |(_, msg)| Err(msg))
}

/// CPU reference and derived per-element bound of `plasma → gain → sanitize` (the executor
/// fixture chain) for `n` pixels: `(want, tol)`. See [`chain_tol`].
#[must_use]
pub fn plasma_gain_ref(n: u32, p0: [f32; 4], gain: f32, t: f32) -> (Frame, Frame) {
    let mut want = Frame::new(n as usize);
    let mut tol = Frame::new(n as usize);
    {
        let (mut m, mut b) = (want.view_mut(), tol.view_mut());
        for (i, p) in positions(n).iter().enumerate() {
            let c = plasma_ref(p[0], p0, t);
            let e = plasma_err(p[0], p0, t);
            let s = |v: f32| (v * gain).clamp(0.0, lux_graph::params::FRAME_MAX);
            let out = [s(c[0]), s(c[1]), s(c[2]), s(c[3]), c[4].clamp(0.0, 1.0)];
            // α (k = 4) is stored as f32 and copied: exact.
            let bound: [f32; 5] = std::array::from_fn(|k| {
                if k < 4 {
                    chain_tol(c[k], e[k], gain, out[k])
                } else {
                    0.0
                }
            });
            m.set(i, out);
            b.set(i, bound);
        }
    }
    (want, tol)
}

/// `gain`: `out = in · P[0].z` (colour), α copied. One FrameIn, one FrameOut.
#[must_use]
pub fn gain_kernel() -> WgslKernel {
    let body = format!(
        r"
@group(2) @binding(0) var<storage, read> in_rgbw: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read> in_a: array<f32>;
@group(2) @binding(2) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(2) @binding(3) var<storage, read_write> out_a: array<f32>;
{STORE}
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= F.n_domain) {{ return; }}
    let i = domain_idx[gid.x];
    let p = in_rgbw[i];
    let c = vec4<f32>(unpack2x16float(p.x), unpack2x16float(p.y)) * P.v[0].z;
    store(i, c, in_a[i]);
}}
"
    );
    kernel(&body, &[IoBinding::FrameIn, IoBinding::FrameOut], "gain")
}

/// `trail`: `out = max(cur, prev · P[1].x)` per channel, α = max. Inputs: current, previous.
#[must_use]
pub fn trail_kernel() -> WgslKernel {
    let body = format!(
        r"
@group(2) @binding(0) var<storage, read> cur_rgbw: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read> cur_a: array<f32>;
@group(2) @binding(2) var<storage, read> prev_rgbw: array<vec2<u32>>;
@group(2) @binding(3) var<storage, read> prev_a: array<f32>;
@group(2) @binding(4) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(2) @binding(5) var<storage, read_write> out_a: array<f32>;
{STORE}
fn ld(p: vec2<u32>) -> vec4<f32> {{ return vec4<f32>(unpack2x16float(p.x), unpack2x16float(p.y)); }}
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= F.n_domain) {{ return; }}
    let i = domain_idx[gid.x];
    let k = P.v[1].x;
    store(i, max(ld(cur_rgbw[i]), ld(prev_rgbw[i]) * k), max(cur_a[i], prev_a[i] * k));
}}
"
    );
    kernel(
        &body,
        &[IoBinding::FrameIn, IoBinding::FrameIn, IoBinding::FrameOut],
        "trail",
    )
}

/// `state counter`: per-pixel state `s += 1` each frame, output grey `s / 100`.
#[must_use]
pub fn counter_kernel() -> WgslKernel {
    let body = format!(
        r"
@group(2) @binding(0) var<storage, read_write> st: array<f32>;
@group(2) @binding(1) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(2) @binding(2) var<storage, read_write> out_a: array<f32>;
{STORE}
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= F.n_domain) {{ return; }}
    let i = domain_idx[gid.x];
    let s = st[i] + 1.0;
    st[i] = s;
    let g = s / 100.0;
    store(i, vec4<f32>(g, g, g, 0.0), 1.0);
}}
"
    );
    kernel(&body, &[IoBinding::State, IoBinding::FrameOut], "counter")
}

/// Position column: pixel `i` at `x = i / n`.
#[must_use]
pub fn positions(n: u32) -> Vec<[f32; 4]> {
    (0..n)
        .map(|i| [i as f32 / n.max(1) as f32, 0.0, 0.0, 1.0])
        .collect()
}

/// Shared columns with the position column at its StageGpu binding (`px_pos`, binding 1).
/// Binding 0 (the stage header uniform) is a zeroed placeholder: these kernels never read it,
/// so it is never bound.
#[must_use]
pub fn columns(gpu: &GpuContext, n: u32) -> PixelColumns {
    let pos = positions(n);
    let header = [0u8; lux_stage::gpu::HEADER_SIZE];
    PixelColumns::from_columns(
        &gpu.device,
        &gpu.queue,
        &[&header, bytemuck::cast_slice(&pos)],
    )
}

/// GPU engine caps of `gpu`.
#[must_use]
pub fn caps(gpu: &GpuContext) -> EngineCaps {
    gpu.engine_caps(2, 1 << 30)
}

/// Compiled pipeline of `k` through `cache`.
#[must_use]
pub fn compile(gpu: &GpuContext, cache: &PipelineCache, k: &WgslKernel) -> Arc<CompiledKernel> {
    cache
        .get_or_create(gpu, k, &caps(gpu))
        .unwrap_or_else(|e| panic!("pipeline: {e}"))
}

/// Binding of `k` with plan resources `slots`.
#[must_use]
pub fn bind(kernel: Arc<CompiledKernel>, src: &WgslKernel, refs: &[IoRef]) -> KernelBinding {
    KernelBinding {
        kernel,
        io: src.io.clone(),
        refs: refs.into(),
        columns: None,
        sanitizes_output: src.sanitizes_output,
    }
}

/// A frame resource.
#[must_use]
pub fn frame_res(lifetime: Lifetime, slot: u32) -> PlannedResource {
    PlannedResource {
        desc: ResourceDesc::FrameBuf { alpha: true },
        lifetime,
        slot,
    }
}

/// A plan from steps and resources (no fusion groups: every kernel is Pixels domain).
#[must_use]
pub fn plan(steps: Vec<PlanStep>, resources: Vec<PlannedResource>) -> Arc<RenderPlan> {
    let mut resources = resources;
    let transient = lux_graph::plan::allocate(&mut resources);
    Arc::new(RenderPlan {
        steps: steps.into(),
        resources: resources.into(),
        transient,
        ..RenderPlan::default()
    })
}

/// Runtime build description with defaults for the common fields.
pub struct Build<'a> {
    pub gpu: &'a GpuContext,
    pub plan: Arc<RenderPlan>,
    pub kernels: Vec<KernelBinding>,
    pub pixels: u32,
    pub columns: &'a PixelColumns,
    pub arena: &'a TransientArena,
    pub exported: u32,
    pub control_regs: u16,
    pub epoch: Epoch,
}

impl Build<'_> {
    /// Builds the runtime (panics with the build error).
    #[must_use]
    pub fn run(self) -> GpuGraphRuntime {
        let system = self
            .gpu
            .system_kernels()
            .unwrap_or_else(|e| panic!("system kernels: {e}"));
        GpuGraphRuntime::build(
            self.gpu,
            GpuGraphDesc {
                program: None,
                plan: self.plan,
                kernels: self.kernels,
                exported: self.exported,
                pixels: self.pixels,
                domain: None,
                columns: self.columns,
                arena: self.arena,
                swap_pairs: &[],
                inputs: &[],
                buffers: Vec::new(),
                passes: Vec::new(),
                pass_builders: Vec::new(),
                carried: Vec::new(),
                uniform_floats: 16,
                control_regs: self.control_regs,
                system: &system,
                epoch: self.epoch,
            },
        )
        .unwrap_or_else(|e| panic!("build: {e}"))
    }
}

/// Blocking download of `f` (tests only).
#[must_use]
pub fn download(gpu: &GpuContext, f: &GpuFrame) -> Frame {
    let mut out = Frame::new(f.len as usize);
    f.download_blocking(&gpu.device, &gpu.queue, &mut out)
        .unwrap_or_else(|e| panic!("download: {e}"));
    out
}

/// Max abs difference between `a` and `b` over every plane.
#[must_use]
pub fn max_abs_diff(a: &Frame, b: &Frame) -> f32 {
    let (a, b) = (a.view(), b.view());
    let mut m = 0.0f32;
    for (x, y) in [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.w, b.w), (a.a, b.a)] {
        for (p, q) in x.iter().zip(y) {
            m = m.max((p - q).abs());
        }
    }
    m
}

/// `max_abs` tolerance scaled for f16 storage of values up to `scale`.
#[must_use]
pub fn f16_tol(scale: f32) -> f32 {
    F16_TOL.max(scale.abs() * 1e-3)
}
