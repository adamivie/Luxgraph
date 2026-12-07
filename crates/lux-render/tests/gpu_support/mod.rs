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
    out_rgbw[i] = vec2<u32>(pack2x16float(c.xy), pack2x16float(c.zw));
    out_a[i] = a;
}
";

fn kernel(body: &str, io: &[IoBinding], tag: &str) -> WgslKernel {
    let source = format!("// kernel {tag}\n{HEADER}{body}");
    let lines = u32::try_from(source.lines().count()).unwrap_or(u32::MAX);
    WgslKernel {
        source,
        entry: ENTRY_POINT,
        io: io.into(),
        workgroup: [WORKGROUP_PIXELS, 1, 1],
        source_map: vec![(0..lines + 1, lux_core::id::NodeId::from_u128(0x5eed))].into(),
    }
}

/// `plasma`: Pixels domain, reads the position column, writes one frame.
/// `c = (s, 1 - s, P[0].y, P[0].w)`, `s = sin(pos.x · P[0].x + F.t) · 0.5 + 0.5`, α = 1.
#[must_use]
pub fn plasma_kernel(salt: u32) -> WgslKernel {
    let body = format!(
        r"
@group(1) @binding(0) var<storage, read> px_pos: array<vec4<f32>>;
@group(2) @binding(0) var<storage, read_write> out_rgbw: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read_write> out_a: array<f32>;
{STORE}
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {{
    if (gid.x >= F.n_domain) {{ return; }}
    let i = domain_idx[gid.x];
    let s = sin(px_pos[i].x * P.v[0].x + F.t) * 0.5 + 0.5 + f32({salt}u) * 0.0;
    store(i, vec4<f32>(s, 1.0 - s, P.v[0].y, P.v[0].w), 1.0);
}}
"
    );
    kernel(&body, &[IoBinding::FrameOut], &format!("plasma{salt}"))
}

/// CPU reference of [`plasma_kernel`] for pixel position `x`.
#[must_use]
pub fn plasma_ref(x: f32, p0: [f32; 4], t: f32) -> [f32; 5] {
    let s = (x * p0[0] + t).sin() * 0.5 + 0.5;
    [s, 1.0 - s, p0[1], p0[3], 1.0]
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

/// Shared columns with the position column at binding 0.
#[must_use]
pub fn columns(gpu: &GpuContext, n: u32) -> PixelColumns {
    let pos = positions(n);
    PixelColumns::from_columns(&gpu.device, &gpu.queue, &[bytemuck::cast_slice(&pos)])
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
        .get_or_create(&gpu.device, k, &caps(gpu))
        .unwrap_or_else(|e| panic!("pipeline: {e}"))
}

/// Binding of `k` with plan resources `slots`.
#[must_use]
pub fn bind(kernel: Arc<CompiledKernel>, src: &WgslKernel, refs: &[IoRef]) -> KernelBinding {
    KernelBinding {
        kernel,
        io: src.io.clone(),
        refs: refs.into(),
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
