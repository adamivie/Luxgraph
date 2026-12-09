//! `lux-engine bench --adapter-profile`: what the GPU adapter charges per dispatch, per compute
//! pass, per submit and per byte (docs/dev/PERF.md). Diagnostic only, never a gate.
//!
//! Some adapters (the macOS runner's paravirtual Apple GPU) expose no timestamp queries, so
//! the engine bench cannot split a GPU frame into per-pass fixed cost and bandwidth. This mode
//! measures the adapter directly, with host clocks: every case is one submit (or a burst of
//! them), timed from just before `queue.submit` to the `on_submitted_work_done` callback, and
//! reported as the median of many rounds after a warm-up.
//!
//! - **Fixed costs.** An empty kernel (one workgroup) recorded N = 1, 8, 32, 64 times: as N
//!   dispatches in one compute pass, as N one-dispatch passes in one command buffer, and as N
//!   one-dispatch submits. The slope over N is the cost per dispatch, per pass and per submit;
//!   the N = 1 time is the empty round trip.
//! - **Bandwidth.** A buffer copy and a read + write kernel (`dst[i] = src[i] + 1`) at 3, 12,
//!   24 and 48 MB (the 1 M-pixel planes: 4 MB alpha, 8 MB packed colour, 12 MB a frame). Bytes
//!   moved count the read and the write; the effective GB/s is the slope over sizes (fixed
//!   cost excluded), each size's raw time is listed too.
//! - **Backpressure.** The host time to create and record a one-dispatch command buffer with
//!   k = 0, 1, 2, 4, 8 large (48 MB read + write) kernels submitted and in flight: whether
//!   opening an encoder waits on the queue (the engine tick's `encoder` section).

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lux_render::gpu::GpuContext;
use serde::Serialize;

/// Dispatch / pass / submit counts measured.
pub const COUNTS: [u32; 4] = [1, 8, 32, 64];
/// Transfer sizes measured, in MB (10^6 bytes).
pub const SIZES_MB: [u32; 4] = [3, 12, 24, 48];
/// Large kernels in flight while an encoder is created and recorded.
pub const BACKLOG: [u32; 5] = [0, 1, 2, 4, 8];
/// Timed rounds per case (the median is reported).
pub const ROUNDS: usize = 41;
/// Untimed warm-up rounds per case.
pub const WARMUP: usize = 5;

const EMPTY_WGSL: &str = "@compute @workgroup_size(64) fn main() {}";
const RW_WGSL: &str = "
@group(0) @binding(0) var<storage, read> src: array<u32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;
struct P { n: u32, row: u32 }
@group(0) @binding(2) var<uniform> p: P;
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) g: vec3<u32>) {
    let i = g.x + g.y * p.row;
    if (i < p.n) { dst[i] = src[i] + 1u; }
}
";

/// One measured case: the median and spread of its rounds, in ms.
#[derive(Debug, Clone, Serialize)]
pub struct Timing {
    /// Count (dispatches, passes, submits) or size (MB) of the case.
    pub x: u32,
    /// Median round, ms.
    pub median_ms: f64,
    /// 10th / 90th percentile rounds, ms.
    pub p10_ms: f64,
    /// 90th percentile round, ms.
    pub p90_ms: f64,
}

/// A family of cases and its least-squares slope over `x`.
#[derive(Debug, Clone, Serialize)]
pub struct Series {
    /// What varies.
    pub name: &'static str,
    /// The cases.
    pub points: Vec<Timing>,
    /// Slope of the medians over `x`, ms per unit (per dispatch, per pass, per submit, per MB).
    pub slope_ms: f64,
    /// Intercept of the fit, ms.
    pub intercept_ms: f64,
}

/// The report (`--json`).
#[derive(Debug, Clone, Serialize)]
pub struct AdapterProfile {
    /// Schema tag.
    pub schema: &'static str,
    /// Adapter description.
    pub adapter: String,
    /// Timed rounds per case.
    pub rounds: usize,
    /// Empty submit round trip (one empty dispatch), median ms.
    pub round_trip_ms: f64,
    /// Fixed cost per dispatch inside one pass, µs.
    pub per_dispatch_us: f64,
    /// Fixed cost per compute pass (one dispatch each), µs.
    pub per_pass_us: f64,
    /// Fixed cost per submit (one pass, one dispatch each), µs.
    pub per_submit_us: f64,
    /// Effective bandwidth of `copy_buffer_to_buffer` (read + write bytes over the size slope).
    pub copy_gb_s: f64,
    /// Effective bandwidth of the read + write kernel.
    pub kernel_gb_s: f64,
    /// Host time of `create_command_encoder` + `finish` with the queue idle, median µs.
    pub encoder_create_us: f64,
    /// All series.
    pub series: Vec<Series>,
}

/// Runs the profile on `ctx` (blocking; seconds).
#[must_use]
pub fn run(ctx: &Arc<GpuContext>) -> AdapterProfile {
    let dev = &ctx.device;
    let empty = pipeline(dev, EMPTY_WGSL, "lux.profile.empty");
    let rw = pipeline(dev, RW_WGSL, "lux.profile.rw");

    let mut series = Vec::new();
    let dispatches = measure_counts(ctx, "dispatches in one pass", |enc, n| {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&empty);
        for _ in 0..n {
            pass.dispatch_workgroups(1, 1, 1);
        }
    });
    let passes = measure_counts(ctx, "one-dispatch passes in one submit", |enc, n| {
        for _ in 0..n {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&empty);
            pass.dispatch_workgroups(1, 1, 1);
        }
    });
    let submits = measure_submits(ctx, &empty);
    let round_trip_ms = dispatches.points.first().map_or(0.0, |t| t.median_ms);

    let max_bytes = u64::from(SIZES_MB[SIZES_MB.len() - 1]) * 1_000_000;
    let usage =
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    let src = buffer(dev, max_bytes, usage, "lux.profile.src");
    let dst = buffer(dev, max_bytes, usage, "lux.profile.dst");
    let copy = measure_sizes(ctx, "buffer copy (MB)", |enc, bytes| {
        enc.copy_buffer_to_buffer(&src, 0, &dst, 0, bytes);
    });
    // Per-size bind groups and parameters, uploaded before any timing.
    let rw_layout = rw.get_bind_group_layout(0);
    let per_size: Vec<(u64, wgpu::BindGroup, u32, u32)> = SIZES_MB
        .iter()
        .map(|&mb| {
            let bytes = u64::from(mb) * 1_000_000;
            let n = u32::try_from(bytes / 4).unwrap_or(u32::MAX);
            let groups = n.div_ceil(256);
            let (gx, gy) = if groups <= 65_535 {
                (groups, 1)
            } else {
                (65_535, groups.div_ceil(65_535))
            };
            let ub = buffer(
                dev,
                8,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                "lux.profile.p",
            );
            ctx.queue.write_buffer(&ub, 0, &as_bytes(&[n, gx * 256]));
            let bg = dev.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("lux.profile.rw"),
                layout: &rw_layout,
                entries: &[
                    entry(0, &src, bytes),
                    entry(1, &dst, bytes),
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: ub.as_entire_binding(),
                    },
                ],
            });
            (bytes, bg, gx, gy)
        })
        .collect();
    let _ = time_submits(ctx, Vec::new());
    let kernel = measure_sizes(ctx, "read + write kernel (MB)", |enc, bytes| {
        let Some((_, bg, gx, gy)) = per_size.iter().find(|(b, ..)| *b == bytes) else {
            return;
        };
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&rw);
        pass.set_bind_group(0, bg, &[]);
        pass.dispatch_workgroups(*gx, *gy, 1);
    });

    let encoder_create_us = {
        let mut v: Vec<f64> = (0..ROUNDS * 4)
            .map(|_| {
                let t = Instant::now();
                let enc = dev.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
                drop(enc.finish());
                t.elapsed().as_secs_f64() * 1e6
            })
            .collect();
        quantile(&mut v, 0.5)
    };

    // Host cost of opening and recording a small command buffer while k large kernels are in
    // flight (does creating an encoder wait on queue backpressure?).
    let big = per_size.last().map(|(_, bg, gx, gy)| (bg, *gx, *gy));
    let backlog = {
        let points = BACKLOG
            .iter()
            .map(|&k| {
                let mut v: Vec<f64> = (0..WARMUP + ROUNDS)
                    .map(|_| {
                        if let Some((bg, gx, gy)) = big {
                            for _ in 0..k {
                                let cb = one_buffer(ctx, |e| {
                                    let mut pass =
                                        e.begin_compute_pass(
                                            &wgpu::ComputePassDescriptor::default(),
                                        );
                                    pass.set_pipeline(&rw);
                                    pass.set_bind_group(0, bg, &[]);
                                    pass.dispatch_workgroups(gx, gy, 1);
                                });
                                ctx.queue.submit(cb);
                            }
                        }
                        let t = Instant::now();
                        let cb = one_buffer(ctx, |e| {
                            let mut pass =
                                e.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                            pass.set_pipeline(&empty);
                            pass.dispatch_workgroups(1, 1, 1);
                        });
                        let dt = t.elapsed().as_secs_f64() * 1e3;
                        let _ = time_submits(ctx, cb);
                        dt
                    })
                    .skip(WARMUP)
                    .collect();
                Timing {
                    x: k,
                    median_ms: quantile(&mut v, 0.5),
                    p10_ms: quantile(&mut v, 0.1),
                    p90_ms: quantile(&mut v, 0.9),
                }
            })
            .collect();
        fit(
            "encoder create + record (host) with k 48 MB kernels in flight",
            points,
        )
    };

    // Bytes moved per MB of size: one read + one write.
    let gb_s = |s: &Series| {
        if s.slope_ms > 0.0 {
            2.0 * 1e6 / (s.slope_ms * 1e-3) / 1e9
        } else {
            f64::NAN
        }
    };
    let profile = AdapterProfile {
        schema: "luxgraph/adapter-profile@1",
        adapter: ctx.describe(),
        rounds: ROUNDS,
        round_trip_ms,
        per_dispatch_us: dispatches.slope_ms * 1e3,
        per_pass_us: passes.slope_ms * 1e3,
        per_submit_us: submits.slope_ms * 1e3,
        copy_gb_s: gb_s(&copy),
        kernel_gb_s: gb_s(&kernel),
        encoder_create_us,
        series: Vec::new(),
    };
    series.extend([dispatches, passes, submits, copy, kernel, backlog]);
    AdapterProfile { series, ..profile }
}

/// The Markdown summary.
#[must_use]
pub fn markdown(p: &AdapterProfile) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(s, "### Adapter profile (diagnostic, not a gate)\n");
    let _ = writeln!(
        s,
        "Adapter: {}. Median of {} rounds per case, host-timed from submit to `on_submitted_work_done`.\n",
        p.adapter, p.rounds
    );
    let _ = writeln!(
        s,
        "| Empty round trip | Per dispatch | Per pass | Per submit | Copy GB/s | Kernel GB/s | Encoder create |"
    );
    let _ = writeln!(s, "|---|---|---|---|---|---|---|");
    let _ = writeln!(
        s,
        "| {:.3} ms | {:.2} µs | {:.2} µs | {:.2} µs | {:.1} | {:.1} | {:.1} µs |\n",
        p.round_trip_ms,
        p.per_dispatch_us,
        p.per_pass_us,
        p.per_submit_us,
        p.copy_gb_s,
        p.kernel_gb_s,
        p.encoder_create_us
    );
    let _ = writeln!(s, "| Series | x | median ms | p10 ms | p90 ms |");
    let _ = writeln!(s, "|---|---|---|---|---|");
    for se in &p.series {
        for t in &se.points {
            let _ = writeln!(
                s,
                "| {} | {} | {:.3} | {:.3} | {:.3} |",
                se.name, t.x, t.median_ms, t.p10_ms, t.p90_ms
            );
        }
    }
    s
}

fn pipeline(dev: &wgpu::Device, src: &str, label: &str) -> wgpu::ComputePipeline {
    let module = dev.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    dev.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    })
}

fn buffer(dev: &wgpu::Device, size: u64, usage: wgpu::BufferUsages, label: &str) -> wgpu::Buffer {
    dev.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn entry(binding: u32, b: &wgpu::Buffer, bytes: u64) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry {
        binding,
        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
            buffer: b,
            offset: 0,
            size: wgpu::BufferSize::new(bytes),
        }),
    }
}

fn as_bytes(v: &[u32; 2]) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[..4].copy_from_slice(&v[0].to_le_bytes());
    out[4..].copy_from_slice(&v[1].to_le_bytes());
    out
}

/// Submits `cbs` and returns the host time until the queue reports them done.
fn time_submits(ctx: &GpuContext, cbs: Vec<wgpu::CommandBuffer>) -> Duration {
    let (tx, rx) = mpsc::channel();
    let t0 = Instant::now();
    for cb in cbs {
        ctx.queue.submit([cb]);
    }
    ctx.queue.on_submitted_work_done(move || {
        let _ = tx.send(Instant::now());
    });
    let _ = ctx.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv_timeout(Duration::from_secs(30))
        .map_or(Duration::MAX, |t1| t1.saturating_duration_since(t0))
}

/// Median-of-rounds timing of one case built by `build` (fresh command buffers each round).
fn time_case(
    ctx: &GpuContext,
    x: u32,
    mut build: impl FnMut() -> Vec<wgpu::CommandBuffer>,
) -> Timing {
    for _ in 0..WARMUP {
        let _ = time_submits(ctx, build());
    }
    let mut v: Vec<f64> = (0..ROUNDS)
        .map(|_| time_submits(ctx, build()).as_secs_f64() * 1e3)
        .collect();
    Timing {
        x,
        median_ms: quantile(&mut v, 0.5),
        p10_ms: quantile(&mut v, 0.1),
        p90_ms: quantile(&mut v, 0.9),
    }
}

fn one_buffer(
    ctx: &GpuContext,
    record: impl FnOnce(&mut wgpu::CommandEncoder),
) -> Vec<wgpu::CommandBuffer> {
    let mut enc = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    record(&mut enc);
    vec![enc.finish()]
}

fn measure_counts(
    ctx: &GpuContext,
    name: &'static str,
    record: impl Fn(&mut wgpu::CommandEncoder, u32),
) -> Series {
    let points = COUNTS
        .iter()
        .map(|&n| time_case(ctx, n, || one_buffer(ctx, |e| record(e, n))))
        .collect();
    fit(name, points)
}

fn measure_submits(ctx: &GpuContext, empty: &wgpu::ComputePipeline) -> Series {
    let points = COUNTS
        .iter()
        .map(|&n| {
            time_case(ctx, n, || {
                (0..n)
                    .flat_map(|_| {
                        one_buffer(ctx, |e| {
                            let mut pass =
                                e.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                            pass.set_pipeline(empty);
                            pass.dispatch_workgroups(1, 1, 1);
                        })
                    })
                    .collect()
            })
        })
        .collect();
    fit("one-dispatch submits", points)
}

fn measure_sizes(
    ctx: &GpuContext,
    name: &'static str,
    record: impl Fn(&mut wgpu::CommandEncoder, u64),
) -> Series {
    let points = SIZES_MB
        .iter()
        .map(|&mb| {
            time_case(ctx, mb, || {
                one_buffer(ctx, |e| record(e, u64::from(mb) * 1_000_000))
            })
        })
        .collect();
    fit(name, points)
}

/// Least-squares line through the medians.
fn fit(name: &'static str, points: Vec<Timing>) -> Series {
    let n = points.len() as f64;
    let (sx, sy) = points.iter().fold((0.0, 0.0), |(a, b), t| {
        (a + f64::from(t.x), b + t.median_ms)
    });
    let (mx, my) = (sx / n, sy / n);
    let (sxy, sxx) = points.iter().fold((0.0, 0.0), |(a, b), t| {
        let dx = f64::from(t.x) - mx;
        (a + dx * (t.median_ms - my), b + dx * dx)
    });
    let slope_ms = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    Series {
        name,
        points,
        slope_ms,
        intercept_ms: my - slope_ms * mx,
    }
}

fn quantile(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let i = ((v.len() - 1) as f64 * q).round() as usize;
    v[i.min(v.len() - 1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_recovers_a_line() {
        let pts = COUNTS
            .iter()
            .map(|&x| Timing {
                x,
                median_ms: 0.5 + 0.01 * f64::from(x),
                p10_ms: 0.0,
                p90_ms: 0.0,
            })
            .collect();
        let s = fit("t", pts);
        assert!((s.slope_ms - 0.01).abs() < 1e-12);
        assert!((s.intercept_ms - 0.5).abs() < 1e-12);
    }

    #[test]
    fn quantiles() {
        let mut v = vec![5.0, 1.0, 3.0, 2.0, 4.0];
        assert!((quantile(&mut v, 0.5) - 3.0).abs() < 1e-12);
        assert!((quantile(&mut v, 0.0) - 1.0).abs() < 1e-12);
    }
}
