//! GPU-vs-CPU parity of canvas projection (M1e canvas WGSL through M1d codegen, 03 §10.2–§10.6,
//! row 03-10), under the M1d **Precision contract**.
//!
//! For every projection kind the kernels of `lux_graph::wgsl::canvas::emit_projection_kernel`
//! (the M1e WGSL text from `lux_stage::canvas_wgsl`, declared the way codegen declares it) run
//! on the device over a few thousand points, and `project_cpu` / `unproject_cpu` run on the same
//! f32 inputs. Neither backend is the oracle: both are compared against the *exact* value of the
//! formula on those f32 inputs (evaluated in f64), each within a bound **derived** from the
//! accuracy each backend promises for every operation of the formula — never fitted to
//! observations. `u = 2^-24`, `γ_n = n·u / (1 − n·u)`, ULP(x) ≤ 2u·|x|:
//!
//! | operation | GPU (WGSL §17.7, f32) | CPU (Rust f32) |
//! |---|---|---|
//! | `+ − *` | correctly rounded: u·\|r\| | same |
//! | mat-vec / dot of n terms (any order, FMA contraction allowed) | γ_n · Σ\|terms\| | same |
//! | `x / y` | 2.5 ULP | 0.5 ULP (IEEE) |
//! | `sqrt`, `length` | inherited from `1/inverseSqrt` (2 ULP, then 2.5 ULP): 10u relative | 0.5 ULP |
//! | `atan2` | 4096 ULP | 4 ULP (**assumed** for the platform libm `atan2f`) |
//! | `acos` | inherited from `atan2(sqrt(1 − x²), x)` | 4 ULP (**assumed**, libm `acosf`) |
//! | `sin`, `cos` on `[−π, π]` | absolute 2^-11 | 4 ULP (**assumed**, libm) |
//!
//! Input errors propagate through each operation with its derivative (first order plus the
//! product term, so the bounds are rigorous for the small errors involved). `fract` makes the
//! periodic coordinate (`u` of cylindrical, spherical and polar) discontinuous, so it is compared
//! circularly. Points where the formula itself is ill-conditioned are skipped, and the count of
//! skipped points is bounded so the test cannot pass vacuously:
//!
//! - perspective: `|L.z|` within the error of `L.z` (validity may legitimately flip there);
//! - `atan2`: points within a few errors of the axis (the angle is undefined at `r = 0`);
//! - `acos`: `|x| > 0.999` (the derivative `1/√(1−x²)` diverges at the poles).
//!
//! Device tests start with `gpu_or_skip` (a loud skip, or a failure under `LUX_REQUIRE_GPU=1`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::f32::consts::TAU;
use std::f64::consts::PI as PI64;

use lux_graph::wgsl::abi::{CANVAS_PARAMS_BINDING, GROUP_IO, GROUP_UNIFORMS};
use lux_graph::wgsl::canvas::{CanvasSlots, ProjectionDir, emit_projection_kernel};
use lux_graph::wgsl::{CanvasEmitter, EmitCx, WgslKernel};
use lux_model::doc::canvas::{CanvasProjection, SphereMapping, ViewBasis};
use lux_render::gpu::GpuContext;
use lux_render::gpu::pipeline::reflect;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_stage::canvas_wgsl::{CanvasParams, INV_PI, INV_TAU, ProjKind, project_cpu, unproject_cpu};

// ---------------------------------------------------------------------------------------------
// Error model

const U: f64 = 1.0 / 16_777_216.0;

fn gamma(n: f64) -> f64 {
    n * U / (1.0 - n * U)
}

/// Accuracy of one backend (see the module table).
#[derive(Copy, Clone, Debug)]
struct Acc {
    /// Division, in ULP.
    div_ulp: f64,
    /// `sqrt` / `length`, relative.
    sqrt_rel: f64,
    /// `atan2`, in ULP.
    atan2_ulp: f64,
    /// `acos`: `None` = inherited from `atan2(sqrt(1 − x²), x)` (WGSL), else ULP.
    acos_ulp: Option<f64>,
    /// `sin` / `cos` on `[−π, π]`: (absolute, ULP).
    sincos: (f64, f64),
}

const GPU: Acc = Acc {
    div_ulp: 2.5,
    sqrt_rel: 10.0 * U,
    atan2_ulp: 4096.0,
    acos_ulp: None,
    sincos: (1.0 / 2048.0, 0.0),
};

const CPU: Acc = Acc {
    div_ulp: 0.5,
    sqrt_rel: U,
    atan2_ulp: 4.0,
    acos_ulp: Some(4.0),
    sincos: (0.0, 4.0),
};

/// A value of the formula: `v` exact (f64 on the f32 inputs), `e` a bound on how far one
/// backend's f32 result may be from `v`. `ok = false` marks an ill-conditioned point (skipped).
#[derive(Copy, Clone, Debug)]
struct V {
    v: f64,
    e: f64,
    ok: bool,
}

fn ulp_err(ulps: f64, v: f64, prop: f64) -> f64 {
    ulps * 2.0 * U * (v.abs() + prop) + f64::from(f32::from_bits(1)) * ulps
}

impl V {
    fn exact(x: f32) -> Self {
        Self {
            v: f64::from(x),
            e: 0.0,
            ok: true,
        }
    }
    fn with(self, v: f64, e: f64, ok: bool) -> Self {
        Self {
            v,
            e,
            ok: self.ok && ok,
        }
    }
    fn add(self, o: Self) -> Self {
        let v = self.v + o.v;
        let e = self.e + o.e;
        Self {
            v,
            e: e + U * (v.abs() + e),
            ok: self.ok && o.ok,
        }
    }
    fn sub(self, o: Self) -> Self {
        self.add(Self { v: -o.v, ..o })
    }
    fn mul(self, o: Self) -> Self {
        let v = self.v * o.v;
        let e = self.v.abs() * o.e + o.v.abs() * self.e + self.e * o.e;
        Self {
            v,
            e: e + U * (v.abs() + e),
            ok: self.ok && o.ok,
        }
    }
    fn div(self, o: Self, acc: Acc) -> Self {
        let den = o.v.abs() - o.e;
        let ok = den > 0.0 && o.v.abs() > 4.0 * o.e;
        let q = self.v / o.v;
        let prop = (self.e + q.abs() * o.e) / den.max(f64::MIN_POSITIVE);
        Self {
            v: q,
            e: prop + ulp_err(acc.div_ulp, q, prop),
            ok: self.ok && o.ok && ok,
        }
    }
    fn sqrt(self, acc: Acc) -> Self {
        let v = self.v.max(0.0).sqrt();
        let prop = if self.v > 4.0 * self.e {
            self.e / (2.0 * (self.v - self.e).sqrt())
        } else {
            self.e.sqrt()
        };
        self.with(v, prop + acc.sqrt_rel * (v + prop), true)
    }
    fn fract(self) -> Self {
        // `x − floor(x)`: one rounding of a result in [0, 1) (exact for x ≥ 0).
        self.with(self.v - self.v.floor(), self.e + U, true)
    }
}

/// Mat-vec / dot of `terms` (exact inputs `a`, inputs with errors `b`): γ_n · Σ|a·b| plus the
/// propagated `Σ|a|·e_b`, inflated by (1 + γ_n).
fn dot(a: &[f64], b: &[V]) -> V {
    let n = a.len() as f64;
    let v: f64 = a.iter().zip(b).map(|(x, y)| x * y.v).sum();
    let mag: f64 = a.iter().zip(b).map(|(x, y)| (x * y.v).abs()).sum();
    let prop: f64 = a.iter().zip(b).map(|(x, y)| x.abs() * y.e).sum();
    let ok = b.iter().all(|y| y.ok);
    V {
        v,
        e: gamma(n) * mag + prop * (1.0 + gamma(n)),
        ok,
    }
}

fn atan2(y: V, x: V, acc: Acc) -> V {
    let r = x.v.hypot(y.v);
    let d = x.e + y.e;
    let ok = r > 16.0 * d && r > 1e-6;
    let v = y.v.atan2(x.v);
    // |Δθ| ≤ |Δp| / (r − |Δp|) with |Δp| ≤ e_x + e_y.
    let prop = d / (r - d).max(f64::MIN_POSITIVE);
    y.with(v, prop + ulp_err(acc.atan2_ulp, v, prop), ok && x.ok)
}

fn acos(x: V, acc: Acc) -> V {
    let a = x.v.abs();
    let ok = a + x.e < 0.999;
    let v = x.v.clamp(-1.0, 1.0).acos();
    let prop = x.e / (1.0 - (a + x.e).min(0.999).powi(2)).sqrt();
    let intrinsic = match acc.acos_ulp {
        Some(ulps) => ulp_err(ulps, v, prop),
        None => {
            // WGSL: inherited from atan2(sqrt(1 − x²), x) on the (f32) input x.
            let xin = V {
                v: x.v,
                e: 0.0,
                ok: true,
            };
            let s = V::exact(1.0).sub(xin.mul(xin)).sqrt(acc);
            atan2(s, xin, acc).e
        }
    };
    x.with(v, prop + intrinsic, ok)
}

fn sincos(theta: V, acc: Acc) -> (V, V) {
    let (s, c) = theta.v.sin_cos();
    let es = theta.e + acc.sincos.0 + ulp_err(acc.sincos.1, s, theta.e);
    let ec = theta.e + acc.sincos.0 + ulp_err(acc.sincos.1, c, theta.e);
    (theta.with(s, es, true), theta.with(c, ec, true))
}

/// `L = m · (p, 1)`.
fn local(p: &CanvasParams, x: [f32; 3]) -> [V; 3] {
    let pv = [
        V::exact(x[0]),
        V::exact(x[1]),
        V::exact(x[2]),
        V::exact(1.0),
    ];
    std::array::from_fn(|r| {
        let row: Vec<f64> = (0..4).map(|c| f64::from(p.m[c][r])).collect();
        dot(&row, &pv)
    })
}

/// Model of `project_cpu` / `canvas_k_project` for one backend: `(u, v, valid)`.
fn project_model(p: &CanvasParams, x: [f32; 3], acc: Acc) -> (V, V, bool) {
    let l = local(p, x);
    let b = |i: usize| V::exact(p.bounds[i]);
    let it = V::exact(INV_TAU);
    let (s, t, valid) = match p.kind() {
        ProjKind::Planar | ProjKind::Custom => (l[0], l[1], true),
        ProjKind::Perspective => {
            let f = V::exact(p.a[0]);
            let nz = V { v: -l[2].v, ..l[2] };
            let valid = l[2].v < 0.0;
            // Validity itself is a comparison of L.z with 0: skip where it may flip.
            let ok = l[2].v.abs() > 4.0 * l[2].e;
            if valid {
                let s = l[0].mul(f).div(nz, acc);
                let t = l[1].mul(f).div(nz, acc);
                (
                    V {
                        ok: s.ok && ok,
                        ..s
                    },
                    V {
                        ok: t.ok && ok,
                        ..t
                    },
                    true,
                )
            } else {
                let z = V { v: 0.0, e: 0.0, ok };
                (z, z, false)
            }
        }
        ProjKind::Cylindrical => (atan2(l[2], l[0], acc).mul(it).fract(), l[1], true),
        ProjKind::SphericalEquirect => {
            let sq = l;
            // length(l) = sqrt(dot(l, l)): dot of three squares, any order.
            let r2 = {
                let v: f64 = sq.iter().map(|q| q.v * q.v).sum();
                let prop: f64 = sq.iter().map(|q| 2.0 * q.v.abs() * q.e + q.e * q.e).sum();
                V {
                    v,
                    e: gamma(3.0) * v + prop * (1.0 + gamma(3.0)),
                    ok: sq.iter().all(|q| q.ok),
                }
            };
            let r = r2.sqrt(acc);
            let q = l[1].div(r, acc);
            let t = acos(q, acc).mul(V::exact(INV_PI));
            (atan2(l[2], l[0], acc).mul(it).fract(), t, true)
        }
        ProjKind::Polar => {
            let r2 = {
                let v = l[0].v * l[0].v + l[1].v * l[1].v;
                let prop = 2.0 * (l[0].v.abs() * l[0].e + l[1].v.abs() * l[1].e)
                    + l[0].e * l[0].e
                    + l[1].e * l[1].e;
                V {
                    v,
                    e: gamma(2.0) * v + prop * (1.0 + gamma(2.0)),
                    ok: l[0].ok && l[1].ok,
                }
            };
            (atan2(l[1], l[0], acc).mul(it).fract(), r2.sqrt(acc), true)
        }
    };
    (s.sub(b(0)).mul(b(2)), t.sub(b(1)).mul(b(3)), valid)
}

/// Model of `unproject_cpu` / `canvas_k_unproject` for one backend (planar, polar).
fn unproject_model(p: &CanvasParams, uv: [f32; 2], acc: Acc) -> [V; 3] {
    let s = V::exact(uv[0])
        .div(V::exact(p.bounds[2]), acc)
        .add(V::exact(p.bounds[0]));
    let t = V::exact(uv[1])
        .div(V::exact(p.bounds[3]), acc)
        .add(V::exact(p.bounds[1]));
    let loc = match p.kind() {
        ProjKind::Planar => [s, t, V::exact(0.0)],
        ProjKind::Polar => {
            // turn_angle(s) = (s − ⌊s + ½⌋) · τ_f32. The two roundings (|r| ≤ ½ + ε, then
            // |θ| ≤ π), the input error scaled by τ, and — because a backend may pick the other
            // integer near a half-turn — |τ_f32 − 2π| (a shift by τ_f32 is a full turn only up to
            // that difference).
            let tau = f64::from(TAU);
            let r = s.v - (s.v + 0.5).floor();
            let theta = r * tau;
            let e = tau * (s.e + U * (r.abs() + s.e))
                + U * (theta.abs() + 1e-30)
                + (tau - 2.0 * PI64).abs();
            let th = s.with(theta, e, true);
            let (sn, cs) = sincos(th, acc);
            [t.mul(cs), t.mul(sn), V::exact(0.0)]
        }
        _ => unreachable!("no inverse"),
    };
    // R^T (L − m[3]).
    let d: Vec<V> = (0..3).map(|r| loc[r].sub(V::exact(p.m[3][r]))).collect();
    std::array::from_fn(|c| {
        let col: Vec<f64> = (0..3).map(|r| f64::from(p.m[c][r])).collect();
        dot(&col, &d)
    })
}

// ---------------------------------------------------------------------------------------------
// Fixtures

fn projections() -> Vec<(CanvasProjection, [f32; 2], [f32; 2])> {
    // Bounds of the periodic coordinate are [0, 1] (period 1 in uv, exact scale).
    vec![
        (
            CanvasProjection::Planar {
                basis: ViewBasis {
                    origin: [0.3, -0.2, 0.1],
                    u: [0.8, 0.1, -0.3],
                    v: [0.2, 0.9, 0.4],
                },
            },
            [-2.5, -1.5],
            [3.0, 2.0],
        ),
        (
            CanvasProjection::Perspective {
                // Close to the point cloud: some points lie behind the eye (invalid branch).
                eye: [0.5, 1.5, 3.0],
                target: [0.0, 0.2, 0.0],
                up: [0.1, 1.0, 0.0],
                fov_deg: 55.0,
            },
            [-1.0, -1.0],
            [1.0, 1.0],
        ),
        (
            CanvasProjection::Cylindrical {
                origin: [0.1, 0.0, -0.2],
                axis: [0.1, 1.0, 0.05],
                zero: [1.0, 0.0, 0.2],
            },
            [0.0, -3.0],
            [1.0, 3.0],
        ),
        (
            CanvasProjection::Spherical {
                center: [0.2, 0.4, -0.1],
                mapping: SphereMapping::Equirect,
            },
            [0.0, 0.0],
            [1.0, 1.0],
        ),
        (
            CanvasProjection::Polar {
                basis: ViewBasis {
                    origin: [0.0, 0.5, 0.0],
                    u: [1.0, 0.1, 0.0],
                    v: [0.0, 0.2, 1.0],
                },
            },
            [0.0, 0.0],
            [1.0, 5.0],
        ),
    ]
}

fn slots() -> CanvasSlots {
    CanvasSlots {
        params: projections()
            .iter()
            .map(|(p, mn, mx)| CanvasParams::new(p, *mn, *mx).unwrap())
            .collect(),
    }
}

/// Deterministic points in `[-lo, hi)` (xorshift).
fn points(n: usize, seed: u64, lo: f32, hi: f32) -> Vec<[f32; 4]> {
    let mut s = seed | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        #[allow(clippy::cast_precision_loss)]
        let x = (s >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * x
    };
    (0..n).map(|_| [next(), next(), next(), 0.0]).collect()
}

// ---------------------------------------------------------------------------------------------
// Device runner (the kernel's own bindings: group 0 binding 5, group 2 bindings 0 and 1)

fn run(gpu: &GpuContext, kernel: &WgslKernel, params: &[u8], pts: &[[f32; 4]]) -> Vec<[f32; 4]> {
    use wgpu::util::DeviceExt as _;
    let dev = &gpu.device;
    let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("test.canvas"),
        source: wgpu::ShaderSource::Wgsl(kernel.source.as_str().into()),
    });
    let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let bgl0 = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[entry(
            CANVAS_PARAMS_BINDING,
            wgpu::BufferBindingType::Uniform,
        )],
    });
    let bgl1 = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[],
    });
    let bgl2 = dev.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            entry(0, wgpu::BufferBindingType::Storage { read_only: true }),
            entry(1, wgpu::BufferBindingType::Storage { read_only: false }),
        ],
    });
    assert_eq!((GROUP_UNIFORMS, GROUP_IO), (0, 2));
    let layout = dev.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl0), Some(&bgl1), Some(&bgl2)],
        immediate_size: 0,
    });
    let pipeline = dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("test.canvas"),
        layout: Some(&layout),
        module: &module,
        entry_point: Some(kernel.entry),
        compilation_options: Default::default(),
        cache: None,
    });
    let ubuf = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: params,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let inb = dev.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(pts),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let size = (pts.len() * 16) as u64;
    let outb = dev.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readb = dev.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = |layout: &wgpu::BindGroupLayout, entries: &[(u32, &wgpu::Buffer)]| {
        let entries: Vec<_> = entries
            .iter()
            .map(|(b, buf)| wgpu::BindGroupEntry {
                binding: *b,
                resource: buf.as_entire_binding(),
            })
            .collect();
        dev.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &entries,
        })
    };
    let g0 = bind(&bgl0, &[(CANVAS_PARAMS_BINDING, &ubuf)]);
    let g1 = bind(&bgl1, &[]);
    let g2 = bind(&bgl2, &[(0, &inb), (1, &outb)]);
    let mut enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &g0, &[]);
        pass.set_bind_group(1, &g1, &[]);
        pass.set_bind_group(2, &g2, &[]);
        let groups = u32::try_from(pts.len())
            .unwrap()
            .div_ceil(kernel.workgroup[0]);
        pass.dispatch_workgroups(groups, 1, 1);
    }
    enc.copy_buffer_to_buffer(&outb, 0, &readb, 0, size);
    gpu.queue.submit(Some(enc.finish()));
    let slice = readb.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    dev.poll(wgpu::PollType::Wait {
        submission_index: None,
        timeout: Some(std::time::Duration::from_secs(30)),
    })
    .expect("poll");
    rx.recv().expect("map callback").expect("map");
    let out: Vec<[f32; 4]> =
        bytemuck::cast_slice(&slice.get_mapped_range().expect("mapped range")).to_vec();
    readb.unmap();
    out
}

/// `|got − v|`, circularly with period `period` when given.
fn dist(got: f32, v: f64, period: Option<f64>) -> f64 {
    let d = f64::from(got) - v;
    match period {
        Some(p) => (d - p * (d / p).round()).abs(),
        None => d.abs(),
    }
}

/// Slack for evaluating the reference itself in f64.
fn slack(v: f64) -> f64 {
    1e-12 * (1.0 + v.abs())
}

#[derive(Default)]
struct Tally {
    checked: usize,
    skipped: usize,
    worst_gpu: f64,
}

/// Checks one coordinate of one point for both backends; returns `false` when skipped.
fn check(
    what: &str,
    gpu_v: f32,
    cpu_v: f32,
    g: V,
    c: V,
    period: Option<f64>,
    tally: &mut Tally,
) -> Result<(), String> {
    if !(g.ok && c.ok) {
        return Ok(());
    }
    let dg = dist(gpu_v, g.v, period);
    let dc = dist(cpu_v, c.v, period);
    if dg > g.e + slack(g.v) {
        return Err(format!(
            "{what}: GPU {gpu_v} vs exact {} differs by {dg:e} > derived bound {:e}",
            g.v, g.e
        ));
    }
    if dc > c.e + slack(c.v) {
        return Err(format!(
            "{what}: CPU {cpu_v} vs exact {} differs by {dc:e} > derived bound {:e}",
            c.v, c.e
        ));
    }
    if g.e > 0.0 {
        tally.worst_gpu = tally.worst_gpu.max(dg / g.e);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Tests

fn emit(gpu: &GpuContext, slots: &CanvasSlots, k: u32, dir: ProjectionDir) -> WgslKernel {
    let cx = EmitCx {
        domain: lux_graph::wgsl::EmitDomain::Pixels,
        caps: &gpu.caps,
        canvas: Some(slots),
        sanitize_out: false,
    };
    let kernel = emit_projection_kernel(&cx, k, dir).unwrap();
    // The M1d pipeline ABI (naga reflection) accepts the canvas uniform and the io group.
    reflect(&kernel, None, false).unwrap_or_else(|e| panic!("slot {k} {dir:?}: {e}"));
    kernel
}

#[test]
fn canvas_project_gpu_matches_cpu_within_precision_contract() {
    let Some(gpu) = gpu_or_skip("canvas_project_gpu_matches_cpu_within_precision_contract") else {
        return;
    };
    let slots = slots();
    let params = slots.params_bytes();
    let pts = points(4096, 0x5eed_c0de, -4.0, 4.0);
    for (k, p) in slots.params.iter().enumerate() {
        let k32 = u32::try_from(k).unwrap();
        let kernel = emit(&gpu, &slots, k32, ProjectionDir::Project);
        let out = run(&gpu, &kernel, &params, &pts);
        let periodic = matches!(
            p.kind(),
            ProjKind::Cylindrical | ProjKind::SphericalEquirect | ProjKind::Polar
        );
        let period_u = periodic.then(|| f64::from(p.bounds[2]).abs());
        let mut tally = Tally::default();
        let mut invalid = 0usize;
        for (i, (x, g)) in pts.iter().zip(&out).enumerate() {
            let xyz = [x[0], x[1], x[2]];
            let cpu = project_cpu(p, xyz);
            let (gu, gv, valid) = project_model(p, xyz, GPU);
            let (cu, cv, _) = project_model(p, xyz, CPU);
            if !(gu.ok && gv.ok && cu.ok && cv.ok) {
                tally.skipped += 1;
                continue;
            }
            tally.checked += 1;
            let flag = if valid { 1.0 } else { 0.0 };
            assert_eq!(g[2], flag, "{:?} point {i}: GPU validity", p.kind());
            assert_eq!(cpu[2], flag, "{:?} point {i}: CPU validity", p.kind());
            if !valid {
                invalid += 1;
                continue;
            }
            let tag = format!("{:?} point {i} {xyz:?}", p.kind());
            check(
                &format!("{tag} u"),
                g[0],
                cpu[0],
                gu,
                cu,
                period_u,
                &mut tally,
            )
            .unwrap_or_else(|e| panic!("{e}"));
            check(&format!("{tag} v"), g[1], cpu[1], gv, cv, None, &mut tally)
                .unwrap_or_else(|e| panic!("{e}"));
        }
        if p.kind() == ProjKind::Perspective {
            assert!(
                invalid > 100,
                "the behind-the-eye branch is exercised ({invalid})"
            );
        }
        assert!(
            tally.skipped * 50 <= pts.len(),
            "{:?}: {} of {} points skipped as ill-conditioned (≤ 2% expected)",
            p.kind(),
            tally.skipped,
            pts.len()
        );
        eprintln!(
            "canvas project {:?}: {} points checked, {} skipped, worst GPU error {:.3} of its bound",
            p.kind(),
            tally.checked,
            tally.skipped,
            tally.worst_gpu
        );
    }
}

#[test]
fn canvas_unproject_gpu_matches_cpu_within_precision_contract() {
    let Some(gpu) = gpu_or_skip("canvas_unproject_gpu_matches_cpu_within_precision_contract")
    else {
        return;
    };
    let slots = slots();
    let params = slots.params_bytes();
    let uvs = points(4096, 0x0dd_ba11, -0.25, 1.25);
    let mut tested = 0;
    for (k, p) in slots.params.iter().enumerate() {
        let k32 = u32::try_from(k).unwrap();
        if !slots.has_unproject(k32) {
            // No surface inverse: codegen refuses the kernel.
            let cx = EmitCx {
                domain: lux_graph::wgsl::EmitDomain::Pixels,
                caps: &gpu.caps,
                canvas: Some(&slots),
                sanitize_out: false,
            };
            assert!(emit_projection_kernel(&cx, k32, ProjectionDir::Unproject).is_err());
            assert!(unproject_cpu(p, [0.5, 0.5]).is_none());
            continue;
        }
        tested += 1;
        let kernel = emit(&gpu, &slots, k32, ProjectionDir::Unproject);
        let out = run(&gpu, &kernel, &params, &uvs);
        let mut tally = Tally::default();
        for (i, (uv, g)) in uvs.iter().zip(&out).enumerate() {
            let uv = [uv[0], uv[1]];
            let cpu = unproject_cpu(p, uv).unwrap();
            let gm = unproject_model(p, uv, GPU);
            let cm = unproject_model(p, uv, CPU);
            tally.checked += 1;
            assert_eq!(g[3], 1.0);
            for c in 0..3 {
                let tag = format!("{:?} uv {i} {uv:?} [{c}]", p.kind());
                check(&tag, g[c], cpu[c], gm[c], cm[c], None, &mut tally)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
        }
        eprintln!(
            "canvas unproject {:?}: {} points checked, worst GPU error {:.3} of its bound",
            p.kind(),
            tally.checked,
            tally.worst_gpu
        );
    }
    assert_eq!(tested, 2, "planar and polar have surface inverses");
}

#[test]
fn error_model_bounds_are_not_vacuous() {
    // The derived GPU bounds stay small enough to catch real errors: a mis-scaled constant or
    // a dropped term would be orders of magnitude outside them.
    let slots = slots();
    let p = &slots.params[0];
    let (u, v, _) = project_model(p, [1.0, 2.0, -0.5], GPU);
    assert!(u.e < 1e-5 && v.e < 1e-5, "planar bound {u:?} {v:?}");
    let p = &slots.params[4];
    let w = unproject_model(p, [0.3, 0.4], GPU);
    // Polar inverse: dominated by sin/cos (2^-11) times the radius (≤ 5).
    assert!(
        w.iter().all(|c| c.e < 5.0 * 2.0 / 2048.0),
        "polar bound {w:?}"
    );
}
