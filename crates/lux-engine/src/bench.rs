//! `lux-engine bench`: sustained real-time rendering measured on the live engine
//! (docs/dev/PERF.md).
//!
//! Every scenario starts the real engine — Control, the Render thread paced by the absolute
//! [`GridPacer`](lux_core::GridPacer) with RT promotion, Output and the Supervisor — exactly
//! as `lux-engine run` does, on a project or on a generated show-scale rig, and keeps the
//! per-frame [`FrameStats`] Render publishes (01 §17.1). After a warm-up the steady state is
//! measured for a fixed time and judged against the budget of the adapter's class
//! ([`AdapterClass`], [`Budget`]). The report (JSON and Markdown) carries the adapter, its
//! limits, the show, every distribution and every verdict; the command exits with status 1
//! when a budget is missed.
//!
//! # What is measured, per frame
//!
//! * **Render tick** (`cpu_render_ns`): the whole tick on the Render thread — swap, events,
//!   controls, the GPU encoder recording and submit (or the CPU graphs), the colour pass and
//!   output encode, publish. This is the CPU-side Render time.
//! * **Wake lateness**: how late the pacer woke the thread after the frame's deadline.
//! * **Missed deadline**: frame `k` is due by the next grid deadline, so it is missed when
//!   `lateness + tick > period`; deadlines the pacer skipped by a resync (gaps in the frame
//!   index) are missed too. Each miss is attributed to its cause: a slow tick (`tick >
//!   period`) or a late wake-up (the OS).
//! * **GPU frame time** (`gpu_frame_ns`): the timestamp-query span of a whole GPU frame,
//!   where the device supports `TIMESTAMP_QUERY` and node timing is on (the default). It
//!   belongs to a frame a few ticks back (pipelined readback).
//! * **Held GPU frames** ([`FrameFlags::GPU_HELD`]): ticks whose master download had not
//!   completed, so the previous frame was presented. This is what proves the *GPU* keeps up
//!   with 60 Hz, not only the Render thread: Render never waits for the GPU (01 §8.4), so a GPU
//!   slower than the grid shows up here and nowhere else.
//! * RT-section allocations on Render and Output, node faults, device loss.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lux_core::rt::stats::GPU_NONE;
use lux_core::rt::{FrameFlags, FrameStats};
use lux_core::{Severity, SystemClock};
use lux_graph::caps::BackendKind;
use serde::Serialize;

use lux_core::Diagnostic;
use lux_persist::StoreConfig;

use crate::backend::{Backend, BackendOptions};
use crate::cli::BenchArgs;
use crate::engine::{Engine, EngineError, EngineOptions, RunReport, prepare};
use crate::gpu_show::codes::{GPU_BUILD, GPU_FALLBACK};
use crate::preview_bus::PreviewTap;
use crate::serve::ServeOptions;
use crate::show::CompiledShow;
use crate::studio::{NO_STUDIO_HINT, discover_studio};
use crate::tokens::TokenStore;

/// How long the first epoch may take to reach Render.
const FIRST_EPOCH_TIMEOUT: Duration = Duration::from_secs(60);

/// Pixels per generated matrix prop (128 × 128).
const RIG_MATRIX_PIXELS: u32 = 64 * 256;
/// Pixels per generated roofline prop.
const RIG_LINE_PIXELS: u32 = 1000;

/// What kind of adapter rendered: the budget follows from it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum AdapterClass {
    /// A dedicated (integrated or discrete) GPU the engine has to itself.
    Hardware,
    /// A virtualised GPU whose queue is shared with a host (`GpuContext::is_virtual`: the
    /// "Apple Paravirtual device" of macOS VMs, virgl, VMware SVGA, `VirtualGpu` adapters).
    /// Real silicon behind a hypervisor: driver latency is not under the engine's control.
    Virtual,
    /// A software rasteriser (lavapipe, llvmpipe, SwiftShader, WARP): the "GPU" work runs on
    /// the CPU cores the engine also uses.
    Software,
    /// No GPU: the CPU backend rendered (only with `--gpu auto` / `off`).
    CpuBackend,
}

/// The budget of one adapter class (docs/dev/PERF.md "Budgets"). Fractions are of the
/// measured deadlines; times are fractions of the frame period.
#[derive(Copy, Clone, Debug, PartialEq, Serialize)]
pub struct Budget {
    /// Whether timing is judged at all (not for software adapters or the CPU backend).
    pub timing: bool,
    /// Largest share of missed deadlines.
    pub max_missed_fraction: f64,
    /// Largest share of ticks that presented a held GPU frame.
    pub max_held_fraction: f64,
    /// Render tick p99, as a fraction of the period.
    pub tick_p99_period_fraction: f64,
    /// Longest Render tick, as a fraction of the period.
    pub tick_max_period_fraction: f64,
    /// GPU frame time p99 (when measured), as a fraction of the period.
    pub gpu_p99_period_fraction: f64,
}

/// Shared-queue allowance of a virtualised adapter: the same 2 % of ticks the `gpu_rt` edit
/// storm allows (`SHARED_ADAPTER_STALL_FRACTION`, M1d-VERIFICATION §5 item 6).
pub const VIRTUAL_MISSED_FRACTION: f64 = 0.02;

impl Budget {
    /// The budget of `class`.
    #[must_use]
    pub fn of(class: AdapterClass) -> Self {
        // Every class: a tick must leave half the period to the rest of the machine (Output,
        // Control, the OS) at p99 and must never take a whole period; a GPU frame must leave a
        // quarter period for the download and the next frame's submit.
        let base = Self {
            timing: true,
            max_missed_fraction: 0.0,
            max_held_fraction: 0.0,
            tick_p99_period_fraction: 0.5,
            tick_max_period_fraction: 1.0,
            gpu_p99_period_fraction: 0.75,
        };
        match class {
            // Dedicated hardware: every deadline, every frame fresh.
            AdapterClass::Hardware => base,
            // Shared queue: up to 2 % of deadlines / frames may slip; the percentiles and the
            // worst tick stay those of hardware.
            AdapterClass::Virtual => Self {
                max_missed_fraction: VIRTUAL_MISSED_FRACTION,
                max_held_fraction: VIRTUAL_MISSED_FRACTION,
                ..base
            },
            // A software rasteriser runs the frame's GPU work on the CPU cores the engine
            // also uses (lavapipe: inside `vkQueueSubmit` on the Render thread), so its timing
            // measures the host CPU, not a GPU: reported only, as in the `gpu_rt` edit storm
            // policy (M1d-VERIFICATION §5 item 6). The structural checks still apply.
            AdapterClass::Software => Self {
                timing: false,
                ..base
            },
            // The CPU backend has no GPU: this benchmark is about the GPU path, so a CPU run
            // is reported only (and fails `--require-adapter`).
            AdapterClass::CpuBackend => Self {
                timing: false,
                ..base
            },
        }
    }
}

/// The adapter as wgpu reports it.
#[derive(Clone, Debug, Serialize)]
pub struct AdapterReport {
    /// Budget class.
    pub class: AdapterClass,
    /// `AdapterInfo::name`.
    pub name: String,
    /// wgpu backend (`Metal`, `Vulkan`, `Dx12`, `Gl`).
    pub backend: String,
    /// `AdapterInfo::device_type`.
    pub device_type: String,
    /// PCI vendor id (or backend-specific).
    pub vendor: u32,
    /// PCI device id (or backend-specific).
    pub device: u32,
    /// Driver name.
    pub driver: String,
    /// Driver version / info.
    pub driver_info: String,
    /// The whole `AdapterInfo` (`Debug`), for fields not listed here.
    pub info_debug: String,
    /// `GpuContext::describe`.
    pub describe: String,
    /// Kernel times measured with timestamp queries.
    pub timestamp_query: bool,
    /// `SHADER_F16` enabled.
    pub shader_f16: bool,
    /// Device limits the engine depends on.
    pub limits: LimitsReport,
}

/// Device limits.
#[derive(Clone, Debug, Serialize)]
pub struct LimitsReport {
    /// `max_buffer_size`.
    pub max_buffer_size: u64,
    /// `max_storage_buffer_binding_size`.
    pub max_storage_buffer_binding_size: u64,
    /// `max_storage_buffers_per_shader_stage`.
    pub max_storage_buffers_per_shader_stage: u32,
    /// `max_compute_workgroups_per_dimension`.
    pub max_compute_workgroups_per_dimension: u32,
    /// `max_compute_invocations_per_workgroup`.
    pub max_compute_invocations_per_workgroup: u32,
    /// `max_compute_workgroup_size_x`.
    pub max_compute_workgroup_size_x: u32,
    /// `max_texture_dimension_2d`.
    pub max_texture_dimension_2d: u32,
}

/// The show a scenario ran.
#[derive(Clone, Debug, Serialize)]
pub struct ShowReport {
    /// Pixels in the stage.
    pub pixels: usize,
    /// Backend the show compiled for (`gpu` / `cpu`).
    pub backend: String,
    /// Graph instances.
    pub instances: usize,
    /// Instances with GPU kernels (the rest upload a CPU frame; `None`: not known, `--serve`).
    pub gpu_instances: Option<usize>,
    /// Output devices in the plan (rendered and encoded every tick; sent only when armed).
    pub output_devices: usize,
    /// Encoded output bytes per frame.
    pub output_bytes: u64,
    /// GPU fallback / build diagnostics (`I01-GPU-FALLBACK`, `W01-GPU-BUILD`), verbatim.
    pub gpu_diagnostics: Vec<String>,
    /// Compile errors (a scenario with errors fails).
    pub errors: Vec<String>,
}

/// A distribution in milliseconds (nearest-rank percentiles).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Dist {
    /// Samples.
    pub n: usize,
    /// Mean.
    pub mean: f64,
    /// Median.
    pub p50: f64,
    /// 95th percentile.
    pub p95: f64,
    /// 99th percentile.
    pub p99: f64,
    /// Maximum.
    pub max: f64,
}

impl Dist {
    fn of(mut ms: Vec<f64>) -> Self {
        if ms.is_empty() {
            return Self::default();
        }
        ms.sort_by(f64::total_cmp);
        let n = ms.len();
        let rank = |p: f64| {
            // Nearest rank: the smallest sample with at least p of the samples at or below it.
            let r = ((p * n as f64).ceil() as usize).clamp(1, n);
            ms[r - 1]
        };
        Self {
            n,
            mean: ms.iter().sum::<f64>() / n as f64,
            p50: rank(0.50),
            p95: rank(0.95),
            p99: rank(0.99),
            max: ms[n - 1],
        }
    }
}

/// Frame accounting of a window (warm-up or measurement).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Window {
    /// Grid deadlines in the window (ticks + skipped).
    pub deadlines: u64,
    /// Ticks rendered.
    pub ticks: u64,
    /// Deadlines skipped by a pacer resync (gaps in the frame index).
    pub skipped: u64,
    /// Ticks that finished after the next deadline because the tick itself took longer than
    /// a period.
    pub missed_slow_tick: u64,
    /// Ticks that finished after the next deadline because the thread woke late.
    pub missed_late_wake: u64,
    /// All missed deadlines: skipped + slow ticks + late wakes.
    pub missed: u64,
    /// `missed / deadlines`.
    pub missed_fraction: f64,
    /// Ticks that presented a held GPU frame ([`FrameFlags::GPU_HELD`]).
    pub held: u64,
    /// `held / ticks`.
    pub held_fraction: f64,
    /// Ticks whose GPU work was not submitted because the GPU was behind
    /// ([`FrameFlags::GPU_BEHIND`]: every download still in flight).
    pub gpu_behind: u64,
    /// Ticks flagged degraded (a quarantined node, an unencoded frame).
    pub degraded: u64,
    /// Effective rate of fresh frames: `(ticks − held) / seconds`.
    pub fresh_fps: f64,
    /// Render tick time, ms.
    pub tick_ms: Dist,
    /// Wake lateness (positive part), ms.
    pub wake_late_ms: Dist,
    /// GPU frame time from timestamp queries, ms (empty when not measured).
    pub gpu_ms: Dist,
    /// Graph phase of the tick (controls, encoder recording and submit on the GPU backend),
    /// ms.
    pub graphs_ms: Dist,
    /// Colour pass and output encode, ms.
    pub color_ms: Dist,
    /// GPU backend: host wall time of each section of the GPU tick, ms, keyed by section
    /// (`controls`, `encoder`, `record`, `submit`, `consume`, and consume's parts
    /// `consume.copy`, `consume.unmap`, `consume.unpack`; empty on the CPU backend).
    pub gpu_section_ms: std::collections::BTreeMap<String, Dist>,
    /// GPU backend: compute dispatches per tick.
    pub gpu_dispatches: Dist,
    /// GPU backend: compute passes per tick.
    pub gpu_passes: Dist,
    /// GPU backend: ticks presenting at 2 frames of readback latency (the rest at 1).
    pub gpu_latency_2: u64,
    /// GPU backend, pipelined: master downloads by the ticks between their submit and the
    /// first poll that saw them complete (`[1, 2, 3, ≥4]`): how far behind the GPU runs.
    pub gpu_done_age: [u64; 4],
    /// Seconds covered (deadlines × period).
    pub seconds: f64,
    /// GPU time per node from timestamp queries (every timed pass of a node summed per frame:
    /// a node pass such as `gen.fire`'s, a fused kernel under its owner), the
    /// [`GPU_NODES`] costliest by p99, costliest first (empty without timestamps or node
    /// timing). Filled by the judge, which knows the show's node types.
    pub gpu_nodes: Vec<NodeGpu>,
    /// The window's slowest ticks (by tick time, slowest first, at most
    /// [`SLOWEST_TICKS`]), each with where its time went: whether a stall sits in one
    /// section (a wait) or spreads over every section of the tick (the thread descheduled).
    pub slowest: Vec<SlowTick>,
}

/// Nodes kept in [`Window::gpu_nodes`].
pub const GPU_NODES: usize = 8;

/// GPU time of one node of the show over a window.
#[derive(Clone, Debug, Default, Serialize)]
pub struct NodeGpu {
    /// Graph instance index in the show.
    pub instance: u32,
    /// Node index in the instance's program.
    pub node: u32,
    /// Node type (`lux.gen.fire@1`), or a kernel owner's label.
    pub label: String,
    /// GPU time per frame, ms (frames with a measured time for this node).
    pub ms: Dist,
}

/// Ticks kept in [`Window::slowest`].
pub const SLOWEST_TICKS: usize = 5;

/// One slow tick of a window, broken down.
#[derive(Clone, Debug, Default, Serialize)]
pub struct SlowTick {
    /// Frame index.
    pub frame: u64,
    /// Render tick time, ms.
    pub tick_ms: f64,
    /// Wake lateness (positive part) before this tick, ms.
    pub wake_late_ms: f64,
    /// Graph phase, ms.
    pub graphs_ms: f64,
    /// Colour pass and output encode, ms.
    pub color_ms: f64,
    /// GPU backend: host wall time of each section of the GPU tick, ms (empty on the CPU
    /// backend).
    pub gpu_section_ms: std::collections::BTreeMap<String, f64>,
    /// The tick presented a held frame.
    pub held: bool,
    /// The GPU was behind: nothing recorded or submitted.
    pub behind: bool,
}

/// One budget check.
#[derive(Clone, Debug, Serialize)]
pub struct Check {
    /// What is checked.
    pub name: String,
    /// The measured value, formatted.
    pub value: String,
    /// The limit, formatted.
    pub limit: String,
    /// Passed.
    pub pass: bool,
}

/// One scenario's result.
#[derive(Clone, Debug, Serialize)]
pub struct ScenarioReport {
    /// Scenario name (`project:first-light`, `rig:1000000`).
    pub name: String,
    /// Project path (the generated project for a rig; deleted afterwards).
    pub project: String,
    /// Render rate.
    pub hz: f32,
    /// Frame period, ms.
    pub period_ms: f64,
    /// Adapter (`None`: the CPU backend rendered).
    pub adapter: Option<AdapterReport>,
    /// Budget class used.
    pub class: AdapterClass,
    /// The budget.
    pub budget: Budget,
    /// The show.
    pub show: ShowReport,
    /// Node timing (per-node CPU timing and GPU timestamp queries) was on.
    pub node_timing: bool,
    /// Warm-up window (not judged).
    pub warmup: Window,
    /// Measured steady state.
    pub measured: Window,
    /// Allocations inside RT sections (Render + Output).
    pub rt_violations: u64,
    /// Node faults reported.
    pub node_faults: u64,
    /// Frames Render reported over the whole run (including those after the last drain).
    pub frames_reported: u64,
    /// Frame stats dropped from the engine's frame log before they were collected.
    pub frame_log_dropped: u64,
    /// Frames collected.
    pub frames_collected: u64,
    /// The GPU device was lost during the run.
    pub device_lost: bool,
    /// `--serve`: the Studio preview attached during the run.
    pub viewer: Option<ViewerReport>,
    /// Every check, timing ones only when the budget judges timing.
    pub checks: Vec<Check>,
    /// All checks passed.
    pub pass: bool,
}

/// Host facts.
#[derive(Clone, Debug, Serialize)]
pub struct HostReport {
    /// `std::env::consts::OS`.
    pub os: String,
    /// `std::env::consts::ARCH`.
    pub arch: String,
    /// Available parallelism.
    pub cpus: usize,
    /// `lux-engine` version.
    pub engine_version: String,
    /// Release build (`false`: debug, timings are not meaningful).
    pub release: bool,
    /// Process RT setup outcome.
    pub rt_setup: String,
}

/// The whole report.
#[derive(Clone, Debug, Serialize)]
pub struct BenchReport {
    /// Report format.
    pub schema: &'static str,
    /// Host.
    pub host: HostReport,
    /// Scenarios in order.
    pub scenarios: Vec<ScenarioReport>,
    /// Required adapter classes (`--require-adapter`), and whether the requirement held.
    pub require_adapter: Vec<AdapterClass>,
    /// All scenarios passed (and the adapter requirement held).
    pub pass: bool,
}

/// A scenario to run.
#[derive(Clone, Debug)]
enum Scenario {
    Project(PathBuf),
    Rig(u32),
}

impl Scenario {
    fn name(&self) -> String {
        match self {
            Self::Project(p) => format!(
                "project:{}",
                p.file_name()
                    .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
            ),
            Self::Rig(n) => format!("rig:{n}"),
        }
    }
}

/// `lux-engine bench`.
///
/// # Errors
/// [`EngineError::BenchBudget`] when a budget is missed or the adapter is not of a required
/// class; other [`EngineError`]s when a scenario cannot be loaded or started.
pub fn bench(args: &BenchArgs, rt_setup: String) -> Result<(), EngineError> {
    if args.adapter_profile {
        return adapter_profile(args);
    }
    let mut scenarios: Vec<Scenario> = args
        .project
        .iter()
        .cloned()
        .map(Scenario::Project)
        .collect();
    scenarios.extend(args.rig.iter().map(|&n| Scenario::Rig(n)));
    if scenarios.is_empty() {
        return Err(EngineError::Usage(
            "nothing to run: give --project DIR and/or --rig PIXELS".into(),
        ));
    }
    if !(args.seconds > 0.0 && args.seconds.is_finite() && args.warmup >= 0.0) {
        return Err(EngineError::Usage(
            "--seconds must be > 0 and --warmup ≥ 0".into(),
        ));
    }
    let drainer = lux_core::rt::log::spawn_drainer(Duration::from_millis(20))
        .map_err(|e| EngineError::io("spawning the rt-log drainer", e))?;
    let mut reports = Vec::with_capacity(scenarios.len());
    for sc in &scenarios {
        tracing::info!(scenario = %sc.name(), "bench: starting");
        let r = match sc {
            Scenario::Project(p) => run_scenario(args, sc.name(), p),
            Scenario::Rig(n) => {
                let dir = generate_rig(&args.rig_content, *n)?;
                let r = run_scenario(args, sc.name(), &dir);
                if args.keep_rigs {
                    tracing::info!(dir = %dir.display(), "bench: generated rig kept");
                } else if let Err(e) = std::fs::remove_dir_all(&dir) {
                    tracing::warn!(dir = %dir.display(), error = %e, "bench: rig not removed");
                }
                r
            }
        }?;
        tracing::info!(
            scenario = %r.name,
            pass = r.pass,
            "bench: {}",
            one_line(&r)
        );
        reports.push(r);
    }
    lux_core::rt::log::drain_to_tracing();
    drainer.stop();

    let require = args.require_adapter.clone();
    let mut pass = reports.iter().all(|r| r.pass);
    if !require.is_empty() {
        for r in &reports {
            if !require.contains(&r.class) {
                tracing::error!(
                    scenario = %r.name,
                    class = ?r.class,
                    required = ?require,
                    "bench: the adapter is not of a required class"
                );
                pass = false;
            }
        }
    }
    let report = BenchReport {
        schema: "luxgraph/bench@1",
        host: HostReport {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            cpus: std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
            engine_version: env!("CARGO_PKG_VERSION").into(),
            release: !cfg!(debug_assertions),
            rt_setup,
        },
        scenarios: reports,
        require_adapter: require,
        pass,
    };
    let md = markdown(&report);
    if let Some(path) = &args.json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|e| EngineError::io("serialising the report", std::io::Error::other(e)))?;
        write_file(path, &text)?;
    }
    if let Some(path) = &args.markdown {
        write_file(path, &md)?;
    }
    println!("{md}");
    if pass {
        Ok(())
    } else {
        let failed = report.scenarios.iter().filter(|r| !r.pass).count();
        Err(EngineError::BenchBudget {
            failed,
            total: report.scenarios.len(),
        })
    }
}

fn write_file(path: &Path, text: &str) -> Result<(), EngineError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| EngineError::io(format!("creating {}", parent.display()), e))?;
    }
    std::fs::write(path, text)
        .map_err(|e| EngineError::io(format!("writing {}", path.display()), e))
}

fn adapter_report(ctx: &lux_render::gpu::GpuContext) -> AdapterReport {
    let class = if ctx.is_software() {
        AdapterClass::Software
    } else if ctx.is_virtual() {
        AdapterClass::Virtual
    } else {
        AdapterClass::Hardware
    };
    let l = ctx.device.limits();
    let f = ctx.device.features();
    AdapterReport {
        class,
        name: ctx.info.name.clone(),
        backend: format!("{:?}", ctx.info.backend),
        device_type: format!("{:?}", ctx.info.device_type),
        vendor: ctx.info.vendor,
        device: ctx.info.device,
        driver: ctx.info.driver.clone(),
        driver_info: ctx.info.driver_info.clone(),
        info_debug: format!("{:?}", ctx.info),
        describe: ctx.describe(),
        timestamp_query: f.contains(wgpu::Features::TIMESTAMP_QUERY),
        shader_f16: f.contains(wgpu::Features::SHADER_F16),
        limits: LimitsReport {
            max_buffer_size: l.max_buffer_size,
            max_storage_buffer_binding_size: l.max_storage_buffer_binding_size,
            max_storage_buffers_per_shader_stage: l.max_storage_buffers_per_shader_stage,
            max_compute_workgroups_per_dimension: l.max_compute_workgroups_per_dimension,
            max_compute_invocations_per_workgroup: l.max_compute_invocations_per_workgroup,
            max_compute_workgroup_size_x: l.max_compute_workgroup_size_x,
            max_texture_dimension_2d: l.max_texture_dimension_2d,
        },
    }
}

#[allow(clippy::too_many_lines)]
fn run_scenario(
    args: &BenchArgs,
    name: String,
    project: &Path,
) -> Result<ScenarioReport, EngineError> {
    if args.serve {
        return run_served(args, name, project);
    }
    let mut opts = EngineOptions::new(project);
    opts.hz = Some(args.hz);
    opts.play = true;
    opts.arm = args.arm;
    opts.threads = args.threads;
    opts.gpu = args.gpu;
    let prepared = prepare(&opts)?;
    let show = Arc::clone(prepared.show());
    let diagnostics: Vec<Diagnostic> = prepared.diagnostics().cloned().collect();
    let gpu_instances = prepared.swap.gpu.as_ref().map(|g| g.gpu_instances());
    let ctx = prepared.backend.gpu().cloned();
    let epoch = show.epoch;
    let setup = Setup::new(&show, &diagnostics, gpu_instances, ctx);

    let clock = Arc::new(SystemClock::new());
    let mut engine = Engine::start(prepared, &opts, clock)?;
    engine.set_frame_log(true, !args.no_node_timing);
    if !engine.wait_for_epoch(epoch, FIRST_EPOCH_TIMEOUT) {
        tracing::warn!("render has not acknowledged the first show yet");
    }
    let mut frames: Vec<FrameStats> = Vec::with_capacity(frame_capacity(args, show.render_hz));
    let started = Instant::now();
    let total = Duration::from_secs_f64(args.warmup + args.seconds);
    let mut warm_split: Option<usize> = None;
    let warm = Duration::from_secs_f64(args.warmup);
    let mut lost = false;
    engine.run_until_stopped_with(Some(total), |e| {
        e.drain_frame_stats(&mut frames);
        if warm_split.is_none() && started.elapsed() >= warm {
            warm_split = Some(frames.len());
        }
        if e.backend().gpu().is_some_and(|g| g.is_lost()) {
            lost = true;
        }
    });
    engine.drain_frame_stats(&mut frames);
    let log_dropped = engine.frame_log_dropped();
    let lost = lost || setup.ctx.as_ref().is_some_and(|g| g.is_lost());
    let report = engine.shutdown()?;
    Ok(judge(
        args,
        name,
        project,
        &show,
        setup,
        Collected {
            frames,
            warm_split,
            lost,
            log_dropped,
            report,
            viewer: None,
        },
    ))
}

/// Frames to reserve for a scenario.
fn frame_capacity(args: &BenchArgs, hz: f32) -> usize {
    ((args.warmup + args.seconds + 2.0) * f64::from(hz)).ceil() as usize
}

/// What a scenario's show is, before it runs.
struct Setup {
    show_report: ShowReport,
    adapter: Option<AdapterReport>,
    class: AdapterClass,
    ctx: Option<Arc<lux_render::gpu::GpuContext>>,
}

impl Setup {
    fn new(
        show: &CompiledShow,
        diagnostics: &[Diagnostic],
        gpu_instances: Option<usize>,
        ctx: Option<Arc<lux_render::gpu::GpuContext>>,
    ) -> Self {
        let mut gpu_diagnostics = Vec::new();
        let mut errors = Vec::new();
        for d in diagnostics {
            let code: &str = &d.code;
            if code == GPU_FALLBACK || code == GPU_BUILD {
                gpu_diagnostics.push(format!("{code}: {}", d.message));
            }
            if d.severity == Severity::Error {
                errors.push(format!("{code}: {}", d.message));
            }
        }
        let adapter = ctx.as_deref().map(adapter_report);
        let show_report = ShowReport {
            pixels: show.pixel_count(),
            backend: format!("{:?}", show.backend).to_ascii_lowercase(),
            instances: show.instances.len(),
            gpu_instances,
            output_devices: show.output_plan.devices.len(),
            output_bytes: u64::from(show.output_plan.arena_bytes),
            gpu_diagnostics,
            errors,
        };
        let class = match (&adapter, show.backend) {
            (Some(a), BackendKind::Gpu) => a.class,
            _ => AdapterClass::CpuBackend,
        };
        Self {
            show_report,
            adapter,
            class,
            ctx,
        }
    }
}

/// What a run collected.
struct Collected {
    /// Frame stats from the start of the warm-up, oldest first.
    frames: Vec<FrameStats>,
    /// Index of the first measured frame.
    warm_split: Option<usize>,
    lost: bool,
    log_dropped: u64,
    report: RunReport,
    viewer: Option<ViewerReport>,
}

/// `--serve`: the Studio's 3D preview attached to the engine during the run.
#[derive(Clone, Debug, Serialize)]
pub struct ViewerReport {
    /// Seconds from serving until a client streamed the master `pixels` tap (`None`: never).
    pub connected_after_s: Option<f64>,
    /// Control polls in the measured window.
    pub window_polls: u64,
    /// Of those, polls without a client streaming the master tap.
    pub polls_without_viewer: u64,
}

/// One `LUX-BENCH {json}` line on stdout (`--serve`), flushed at once.
fn announce(event: &serde_json::Value) {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "LUX-BENCH {event}");
    let _ = out.flush();
}

/// `--serve`: the scenario on the serving engine (API + Studio on loopback), measured while a
/// client streams the master preview (docs/dev/PERF.md §4).
fn run_served(
    args: &BenchArgs,
    name: String,
    project: &Path,
) -> Result<ScenarioReport, EngineError> {
    let tmp = std::env::temp_dir().join(format!("lux-bench-serve-{}", std::process::id()));
    let io = |what: &'static str| move |e: std::io::Error| EngineError::io(what, e);
    for sub in ["run", "data", "cache"] {
        std::fs::create_dir_all(tmp.join(sub)).map_err(io("creating the bench directories"))?;
    }
    let result = serve_in(args, name, project, &tmp);
    if let Err(e) = std::fs::remove_dir_all(&tmp) {
        tracing::warn!(dir = %tmp.display(), error = %e, "bench: serve directory not removed");
    }
    result
}

fn serve_in(
    args: &BenchArgs,
    name: String,
    project: &Path,
    tmp: &Path,
) -> Result<ScenarioReport, EngineError> {
    // A viewer token in a token file of our own: the page authenticates like a paired device
    // and the user's token file is never touched.
    let tokens = tmp.join("tokens.json");
    let token_err = |e: crate::tokens::TokenError| {
        EngineError::io("bench token file", std::io::Error::other(e))
    };
    let mut store = TokenStore::load(&tokens).map_err(token_err)?;
    let secret = store
        .create("bench-viewer", "viewer", Some(1))
        .map_err(token_err)?;
    store.store(&tokens).map_err(token_err)?;
    let (studio, _) = discover_studio(args.studio_dir.as_deref())?
        .ok_or_else(|| EngineError::Usage(NO_STUDIO_HINT.into()))?;

    let mut engine = EngineOptions::new(project);
    engine.hz = Some(args.hz);
    engine.play = true;
    engine.arm = args.arm;
    engine.threads = args.threads;
    engine.gpu = args.gpu;
    let mut serve = ServeOptions::loopback(args.port);
    serve.tokens = Some(tokens);
    serve.runtime_dir = Some(tmp.join("run"));
    serve.studio = Some(studio);
    let mut opts = BackendOptions::new(engine, serve);
    opts.store = StoreConfig {
        data_dir: tmp.join("data"),
        cache_dir: tmp.join("cache"),
        ..StoreConfig::default()
    };
    let mut backend = Backend::start(&opts)?;
    let show = backend.show().ok_or_else(|| {
        EngineError::io("bench --serve", std::io::Error::other("no show installed"))
    })?;
    let setup = Setup::new(&show, &show.diagnostics, None, backend.gpu_context());
    let taps = backend.preview_taps();
    let streaming = || taps.as_ref().is_some_and(|t| t.wants(PreviewTap::Master));
    let addr = backend
        .addr()
        .ok_or_else(|| EngineError::io("bench --serve", std::io::Error::other("not serving")))?;
    announce(&serde_json::json!({
        "event": "serving",
        "scenario": name,
        "pixels": show.pixel_count(),
        "url": format!("http://{addr}/"),
        "ws": format!("ws://{addr}/ws"),
        "token": secret,
    }));
    backend.with_engine(|e| e.set_frame_log(true, !args.no_node_timing));

    // Until the preview streams: Control serves, frames are discarded.
    let serving_at = Instant::now();
    let viewer_timeout = Duration::from_secs_f64(args.viewer_timeout.max(0.0));
    let mut frames: Vec<FrameStats> = Vec::with_capacity(frame_capacity(args, show.render_hz));
    let mut lost = false;
    while !streaming() && serving_at.elapsed() < viewer_timeout {
        backend.run_with(Some(Duration::from_millis(50)), |e| {
            e.drain_frame_stats(&mut frames);
            frames.clear();
        });
        if backend
            .stop_flag()
            .load(std::sync::atomic::Ordering::Acquire)
        {
            break;
        }
    }
    let connected_after_s = streaming().then(|| serving_at.elapsed().as_secs_f64());
    if connected_after_s.is_none() {
        tracing::error!(
            timeout_s = args.viewer_timeout,
            "bench --serve: no client streamed the master preview"
        );
    }

    // Warm-up, then the measured window (announced so the viewer measures the same seconds).
    let dropped_before = backend.with_engine(|e| {
        e.drain_frame_stats(&mut frames);
        e.frame_log_dropped()
    });
    frames.clear();
    let started = Instant::now();
    let warm = Duration::from_secs_f64(args.warmup);
    let total = Duration::from_secs_f64(args.warmup + args.seconds);
    let mut warm_split: Option<usize> = None;
    let (mut window_polls, mut polls_without_viewer) = (0u64, 0u64);
    backend.run_with(Some(total), |e| {
        e.drain_frame_stats(&mut frames);
        if warm_split.is_none() && started.elapsed() >= warm {
            warm_split = Some(frames.len());
            announce(&serde_json::json!({"event": "measuring", "seconds": args.seconds}));
        }
        if warm_split.is_some() {
            window_polls += 1;
            if !streaming() {
                polls_without_viewer += 1;
            }
        }
        if e.backend().gpu().is_some_and(|g| g.is_lost()) {
            lost = true;
        }
    });
    let log_dropped = backend.with_engine(|e| {
        e.drain_frame_stats(&mut frames);
        e.frame_log_dropped() - dropped_before
    });
    announce(&serde_json::json!({"event": "done"}));
    let lost = lost || setup.ctx.as_ref().is_some_and(|g| g.is_lost());
    let report = backend.shutdown()?;
    Ok(judge(
        args,
        name,
        project,
        &show,
        setup,
        Collected {
            frames,
            warm_split,
            lost,
            log_dropped,
            report,
            viewer: Some(ViewerReport {
                connected_after_s,
                window_polls,
                polls_without_viewer,
            }),
        },
    ))
}

/// Judges a run against the budget of its adapter class.
fn judge(
    args: &BenchArgs,
    name: String,
    project: &Path,
    show: &CompiledShow,
    setup: Setup,
    run: Collected,
) -> ScenarioReport {
    let Setup {
        show_report,
        adapter,
        class,
        ..
    } = setup;
    let Collected {
        frames,
        warm_split,
        lost,
        log_dropped,
        report,
        viewer,
    } = run;
    let hz = show.render_hz;
    let period_ms = 1000.0 / f64::from(hz);
    let budget = Budget::of(class);
    let split = warm_split.unwrap_or(frames.len()).min(frames.len());
    let (warm_frames, measured_frames) = frames.split_at(split);
    let warmup = window(warm_frames, period_ms);
    let mut measured = window(measured_frames, period_ms);
    measured.gpu_nodes = gpu_nodes(measured_frames, show);
    let rt_violations = report.render_rt_violations + report.output_rt_violations;

    let mut checks = Vec::new();
    let mut check = |name: &str, value: String, limit: String, pass: bool| {
        checks.push(Check {
            name: name.into(),
            value,
            limit,
            pass,
        });
    };
    check(
        "compile errors",
        show_report.errors.len().to_string(),
        "0".into(),
        show_report.errors.is_empty(),
    );
    check(
        "frames measured",
        measured.ticks.to_string(),
        format!(
            "≥ {:.0} (90 % of the window)",
            0.9 * args.seconds * f64::from(hz)
        ),
        measured.deadlines as f64 >= 0.9 * args.seconds * f64::from(hz),
    );
    check(
        "frame stats lost from the log",
        log_dropped.to_string(),
        "0 (a lost frame would read as a skipped deadline)".into(),
        log_dropped == 0,
    );
    check(
        "RT-section allocations",
        rt_violations.to_string(),
        "0".into(),
        rt_violations == 0,
    );
    check(
        "node faults",
        report.totals.node_faults.to_string(),
        "0".into(),
        report.totals.node_faults == 0,
    );
    if class != AdapterClass::CpuBackend {
        check("GPU device lost", lost.to_string(), "false".into(), !lost);
        check(
            "whole show on the GPU backend",
            show_report.backend.clone(),
            "gpu, no W01-GPU-BUILD".into(),
            show.backend == BackendKind::Gpu
                && !show_report
                    .gpu_diagnostics
                    .iter()
                    .any(|d| d.starts_with(GPU_BUILD)),
        );
    }
    if budget.timing {
        check(
            "missed deadlines",
            format!(
                "{} of {} ({:.3} %)",
                measured.missed,
                measured.deadlines,
                100.0 * measured.missed_fraction
            ),
            format!("≤ {:.3} %", 100.0 * budget.max_missed_fraction),
            measured.missed_fraction <= budget.max_missed_fraction,
        );
        if class != AdapterClass::CpuBackend {
            check(
                "held GPU frames",
                format!(
                    "{} of {} ({:.3} %)",
                    measured.held,
                    measured.ticks,
                    100.0 * measured.held_fraction
                ),
                format!("≤ {:.3} %", 100.0 * budget.max_held_fraction),
                measured.held_fraction <= budget.max_held_fraction,
            );
        }
        let p99_lim = budget.tick_p99_period_fraction * period_ms;
        check(
            "Render tick p99",
            format!("{:.3} ms", measured.tick_ms.p99),
            format!("≤ {p99_lim:.3} ms"),
            measured.tick_ms.p99 <= p99_lim,
        );
        let max_lim = budget.tick_max_period_fraction * period_ms;
        check(
            "Render tick max",
            format!("{:.3} ms", measured.tick_ms.max),
            format!("≤ {max_lim:.3} ms"),
            measured.tick_ms.max <= max_lim,
        );
        if measured.gpu_ms.n > 0 {
            let lim = budget.gpu_p99_period_fraction * period_ms;
            check(
                "GPU frame p99 (timestamps)",
                format!("{:.3} ms", measured.gpu_ms.p99),
                format!("≤ {lim:.3} ms"),
                measured.gpu_ms.p99 <= lim,
            );
        }
    }
    if let Some(v) = &viewer {
        check(
            "Studio preview attached",
            v.connected_after_s
                .map_or_else(|| "never".to_owned(), |s| format!("after {s:.1} s")),
            format!("within {:.0} s of serving", args.viewer_timeout),
            v.connected_after_s.is_some(),
        );
        check(
            "Studio preview streaming through the window",
            format!(
                "{} of {} Control polls without it",
                v.polls_without_viewer, v.window_polls
            ),
            "0".into(),
            v.window_polls > 0 && v.polls_without_viewer == 0,
        );
    }
    let pass = checks.iter().all(|c| c.pass);
    ScenarioReport {
        name,
        project: project.display().to_string(),
        hz,
        period_ms,
        adapter,
        class,
        budget,
        show: show_report,
        node_timing: !args.no_node_timing,
        warmup,
        measured,
        rt_violations,
        node_faults: report.totals.node_faults,
        frames_reported: report.totals.frames,
        frame_log_dropped: log_dropped,
        frames_collected: frames.len() as u64,
        device_lost: lost,
        viewer,
        checks,
        pass,
    }
}

/// Frame accounting of `frames` (consecutive, oldest first) at `period_ms`.
fn window(frames: &[FrameStats], period_ms: f64) -> Window {
    let mut w = Window::default();
    let period_ns = period_ms * 1.0e6;
    let (mut tick, mut late, mut gpu, mut graphs, mut color) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut sections: [Vec<f64>; lux_core::rt::stats::GPU_SECTIONS] = Default::default();
    let mut dispatches = Vec::new();
    let mut passes = Vec::new();
    let mut prev: Option<u64> = None;
    for s in frames {
        let k = s.frame.0;
        if let Some(p) = prev {
            // A gap is a resync skip (the frame log is checked complete separately).
            w.skipped += k.saturating_sub(p + 1);
        }
        prev = Some(k);
        w.ticks += 1;
        let lateness = f64::from(s.wake_lateness_ns.max(0));
        let body = f64::from(s.cpu_render_ns);
        if lateness + body > period_ns {
            if body > period_ns {
                w.missed_slow_tick += 1;
            } else {
                w.missed_late_wake += 1;
            }
        }
        if s.flags.contains(FrameFlags::GPU_HELD) {
            w.held += 1;
        }
        if s.flags.contains(FrameFlags::GPU_BEHIND) {
            w.gpu_behind += 1;
        }
        if s.gpu_latency_frames >= 2 {
            w.gpu_latency_2 += 1;
        }
        for (acc, n) in w.gpu_done_age.iter_mut().zip(s.gpu_done_age) {
            *acc += u64::from(n);
        }
        if s.flags.contains(FrameFlags::DEGRADED) {
            w.degraded += 1;
        }
        tick.push(body / 1.0e6);
        late.push(lateness / 1.0e6);
        if s.gpu_frame_ns != GPU_NONE {
            gpu.push(f64::from(s.gpu_frame_ns) / 1.0e6);
        }
        graphs.push(f64::from(s.phase_ns[lux_core::rt::stats::Phase::Graphs as usize]) / 1.0e6);
        color.push(f64::from(s.phase_ns[lux_core::rt::stats::Phase::Color as usize]) / 1.0e6);
        if s.gpu_dispatches > 0 && !s.flags.contains(FrameFlags::GPU_BEHIND) {
            for (v, ns) in sections.iter_mut().zip(s.gpu_section_ns) {
                v.push(f64::from(ns) / 1.0e6);
            }
            dispatches.push(f64::from(s.gpu_dispatches));
            passes.push(f64::from(s.gpu_passes));
        }
    }
    w.deadlines = w.ticks + w.skipped;
    w.missed = w.skipped + w.missed_slow_tick + w.missed_late_wake;
    w.seconds = w.deadlines as f64 * period_ms / 1000.0;
    if w.deadlines > 0 {
        w.missed_fraction = w.missed as f64 / w.deadlines as f64;
    }
    if w.ticks > 0 {
        w.held_fraction = w.held as f64 / w.ticks as f64;
    }
    if w.seconds > 0.0 {
        w.fresh_fps = (w.ticks - w.held) as f64 / w.seconds;
    }
    w.tick_ms = Dist::of(tick);
    w.wake_late_ms = Dist::of(late);
    w.gpu_ms = Dist::of(gpu);
    w.graphs_ms = Dist::of(graphs);
    w.color_ms = Dist::of(color);
    if !dispatches.is_empty() {
        for (name, v) in crate::gpu_show::GpuTickTiming::SECTIONS
            .iter()
            .zip(sections)
        {
            w.gpu_section_ms.insert((*name).to_owned(), Dist::of(v));
        }
    }
    w.gpu_dispatches = Dist::of(dispatches);
    w.gpu_passes = Dist::of(passes);
    w.slowest = slowest(frames);
    w
}

/// Per-node GPU time of `frames` (timestamp queries, [`FrameStats::nodes`]), the
/// [`GPU_NODES`] costliest by p99, labelled with the node types of `show`.
fn gpu_nodes(frames: &[FrameStats], show: &CompiledShow) -> Vec<NodeGpu> {
    let mut per: std::collections::BTreeMap<(u32, u32), Vec<f64>> =
        std::collections::BTreeMap::new();
    for s in frames {
        for t in s.nodes() {
            if t.gpu_ns != GPU_NONE && t.gpu_ns > 0 {
                per.entry((t.instance, t.node))
                    .or_default()
                    .push(f64::from(t.gpu_ns) / 1.0e6);
            }
        }
    }
    let mut out: Vec<NodeGpu> = per
        .into_iter()
        .map(|((instance, node), ms)| NodeGpu {
            instance,
            node,
            label: node_label(show, instance, node),
            ms: Dist::of(ms),
        })
        .collect();
    out.sort_by(|a, b| b.ms.p99.total_cmp(&a.ms.p99));
    out.truncate(GPU_NODES);
    out
}

/// `type@version` of node `node` of instance `instance` (a kernel owner beyond the program's
/// nodes reads `kernel …`).
fn node_label(show: &CompiledShow, instance: u32, node: u32) -> String {
    if node & lux_render::runtime::KERNEL_BIT != 0 {
        return format!("kernel {}", node & !lux_render::runtime::KERNEL_BIT);
    }
    show.instances
        .get(instance as usize)
        .and_then(|i| show.graphs.get(i.program as usize))
        .and_then(|g| g.nodes.get(node as usize))
        .map_or_else(|| format!("node {node}"), |n| n.ty.0.to_string())
}

/// The [`SLOWEST_TICKS`] slowest of `frames`, slowest first.
fn slowest(frames: &[FrameStats]) -> Vec<SlowTick> {
    let mut idx: Vec<usize> = (0..frames.len()).collect();
    idx.sort_by_key(|&i| std::cmp::Reverse(frames[i].cpu_render_ns));
    idx.truncate(SLOWEST_TICKS);
    let ms = |ns: u32| f64::from(ns) / 1.0e6;
    idx.into_iter()
        .map(|i| {
            let s = &frames[i];
            let gpu_section_ms = if s.gpu_dispatches > 0 || s.gpu_section_ns.iter().any(|&n| n > 0)
            {
                crate::gpu_show::GpuTickTiming::SECTIONS
                    .iter()
                    .zip(s.gpu_section_ns)
                    .map(|(n, ns)| ((*n).to_owned(), ms(ns)))
                    .collect()
            } else {
                std::collections::BTreeMap::new()
            };
            SlowTick {
                frame: s.frame.0,
                tick_ms: ms(s.cpu_render_ns),
                wake_late_ms: f64::from(s.wake_lateness_ns.max(0)) / 1.0e6,
                graphs_ms: ms(s.phase_ns[lux_core::rt::stats::Phase::Graphs as usize]),
                color_ms: ms(s.phase_ns[lux_core::rt::stats::Phase::Color as usize]),
                gpu_section_ms,
                held: s.flags.contains(FrameFlags::GPU_HELD),
                behind: s.flags.contains(FrameFlags::GPU_BEHIND),
            }
        })
        .collect()
}

fn one_line(r: &ScenarioReport) -> String {
    let m = &r.measured;
    format!(
        "{} px, {:?}: {} deadlines, missed {} ({} skipped, {} slow, {} late wake), held {}, \
         tick p50/p99/max {:.2}/{:.2}/{:.2} ms, gpu p50/p99 {}",
        r.show.pixels,
        r.class,
        m.deadlines,
        m.missed,
        m.skipped,
        m.missed_slow_tick,
        m.missed_late_wake,
        m.held,
        m.tick_ms.p50,
        m.tick_ms.p99,
        m.tick_ms.max,
        if m.gpu_ms.n > 0 {
            format!("{:.2}/{:.2} ms", m.gpu_ms.p50, m.gpu_ms.p99)
        } else {
            "not measured".into()
        }
    )
}

/// The Markdown summary (CI job summary, docs).
#[must_use]
pub fn markdown(r: &BenchReport) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "## lux-engine bench: {}\n",
        if r.pass { "PASS" } else { "FAIL" }
    );
    let _ = writeln!(
        s,
        "Host: {} {}, {} CPUs, engine {} ({}), RT setup: {}\n",
        r.host.os,
        r.host.arch,
        r.host.cpus,
        r.host.engine_version,
        if r.host.release {
            "release"
        } else {
            "DEBUG build: timings not meaningful"
        },
        r.host.rt_setup
    );
    let mut adapters: Vec<&AdapterReport> = Vec::new();
    for sc in &r.scenarios {
        if let Some(a) = &sc.adapter
            && !adapters.iter().any(|b| b.describe == a.describe)
        {
            adapters.push(a);
        }
    }
    for a in &adapters {
        let _ = writeln!(
            s,
            "Adapter: **{}** — class `{:?}`, backend {}, type {}, vendor 0x{:04x} device 0x{:04x}, \
             driver \"{}\" \"{}\", timestamp queries {}, max buffer {} MiB, max storage binding {} MiB\n",
            a.name,
            a.class,
            a.backend,
            a.device_type,
            a.vendor,
            a.device,
            a.driver,
            a.driver_info,
            if a.timestamp_query { "yes" } else { "no" },
            a.limits.max_buffer_size >> 20,
            a.limits.max_storage_buffer_binding_size >> 20,
        );
    }
    if !r.require_adapter.is_empty() {
        let _ = writeln!(s, "Required adapter class: {:?}\n", r.require_adapter);
    }
    let _ = writeln!(
        s,
        "| Scenario | Pixels | GPU inst. | Class | Deadlines | Missed | Held | GPU behind | Fresh fps | Tick p50 / p95 / p99 / max (ms) | GPU p50 / p99 / max (ms) | Result |"
    );
    let _ = writeln!(
        s,
        "|---|---:|---:|---|---:|---:|---:|---:|---:|---|---|---|"
    );
    for sc in &r.scenarios {
        let m = &sc.measured;
        let gpu = if m.gpu_ms.n > 0 {
            format!(
                "{:.2} / {:.2} / {:.2}",
                m.gpu_ms.p50, m.gpu_ms.p99, m.gpu_ms.max
            )
        } else {
            "n/a".into()
        };
        let _ = writeln!(
            s,
            "| {} | {} | {}/{} | {:?}{} | {} | {} | {} | {} | {:.1} | {:.2} / {:.2} / {:.2} / {:.2} | {} | {} |",
            sc.name,
            sc.show.pixels,
            sc.show
                .gpu_instances
                .map_or_else(|| "?".to_owned(), |n| n.to_string()),
            sc.show.instances,
            sc.class,
            if sc.budget.timing {
                ""
            } else {
                " (timing reported only)"
            },
            m.deadlines,
            m.missed,
            m.held,
            m.gpu_behind,
            m.fresh_fps,
            m.tick_ms.p50,
            m.tick_ms.p95,
            m.tick_ms.p99,
            m.tick_ms.max,
            gpu,
            if sc.pass { "PASS" } else { "**FAIL**" }
        );
    }
    let _ = writeln!(s);
    if r.scenarios
        .iter()
        .any(|sc| sc.measured.gpu_dispatches.n > 0)
    {
        let names = crate::gpu_show::GpuTickTiming::SECTIONS;
        let _ = writeln!(
            s,
            "Where the tick goes (p50 / p99 ms; host wall time of the GPU tick's sections, then \
             the colour pass):\n"
        );
        let mut head = String::from(
            "| Scenario | Dispatches | Passes | 2-frame latency ticks | Done after 1 / 2 / 3 / ≥4 ticks |",
        );
        for n in names {
            let _ = write!(head, " {n} |");
        }
        let _ = writeln!(s, "{head} colour |");
        let _ = writeln!(
            s,
            "|---|---:|---:|---:|---|{}---:|",
            "---:|".repeat(names.len())
        );
        for sc in &r.scenarios {
            let m = &sc.measured;
            if m.gpu_dispatches.n == 0 {
                continue;
            }
            let a = m.gpu_done_age;
            let mut row = format!(
                "| {} | {:.0} | {:.0} | {} | {} / {} / {} / {} |",
                sc.name,
                m.gpu_dispatches.p50,
                m.gpu_passes.p50,
                m.gpu_latency_2,
                a[0],
                a[1],
                a[2],
                a[3]
            );
            for n in names {
                if let Some(d) = m.gpu_section_ms.get(n) {
                    let _ = write!(row, " {:.2} / {:.2} |", d.p50, d.p99);
                }
            }
            let _ = writeln!(s, "{row} {:.2} / {:.2} |", m.color_ms.p50, m.color_ms.p99);
        }
        let _ = writeln!(s);
        if r.scenarios
            .iter()
            .any(|sc| !sc.measured.gpu_nodes.is_empty())
        {
            let _ = writeln!(
                s,
                "GPU time by node (timestamp queries, every pass of a node summed per frame; \
                 p50 / p99 / max ms, costliest {GPU_NODES} by p99):\n"
            );
            let _ = writeln!(
                s,
                "| Scenario | Instance | Node | Type | Frames | p50 | p99 | max |"
            );
            let _ = writeln!(s, "|---|---:|---:|---|---:|---:|---:|---:|");
            for sc in &r.scenarios {
                for g in &sc.measured.gpu_nodes {
                    let node = if g.node & lux_render::runtime::KERNEL_BIT == 0 {
                        g.node.to_string()
                    } else {
                        "–".to_owned()
                    };
                    let _ = writeln!(
                        s,
                        "| {} | {} | {} | {} | {} | {:.3} | {:.3} | {:.3} |",
                        sc.name, g.instance, node, g.label, g.ms.n, g.ms.p50, g.ms.p99, g.ms.max
                    );
                }
            }
            let _ = writeln!(s);
        }
        let over: Vec<&ScenarioReport> = r
            .scenarios
            .iter()
            .filter(|sc| sc.measured.gpu_dispatches.n > 0 && sc.measured.tick_ms.max > sc.period_ms)
            .collect();
        if !over.is_empty() {
            let _ = writeln!(
                s,
                "Slowest ticks of scenarios whose tick exceeded the period (ms; held / behind \
                 flags):\n"
            );
            let mut head =
                String::from("| Scenario | Frame | Tick | Wake late | Graphs | Colour |");
            for n in names {
                let _ = write!(head, " {n} |");
            }
            let _ = writeln!(s, "{head} Flags |");
            let _ = writeln!(
                s,
                "|---|---:|---:|---:|---:|---:|{}---|",
                "---:|".repeat(names.len())
            );
            for sc in over {
                for t in &sc.measured.slowest {
                    let mut row = format!(
                        "| {} | {} | {:.2} | {:.2} | {:.2} | {:.2} |",
                        sc.name, t.frame, t.tick_ms, t.wake_late_ms, t.graphs_ms, t.color_ms
                    );
                    for n in names {
                        let _ = write!(
                            row,
                            " {:.2} |",
                            t.gpu_section_ms.get(n).copied().unwrap_or(0.0)
                        );
                    }
                    let flags = match (t.held, t.behind) {
                        (true, true) => "held, behind",
                        (true, false) => "held",
                        (false, true) => "behind",
                        (false, false) => "",
                    };
                    let _ = writeln!(s, "{row} {flags} |");
                }
            }
            let _ = writeln!(s);
        }
    }
    for sc in &r.scenarios {
        let failed: Vec<&Check> = sc.checks.iter().filter(|c| !c.pass).collect();
        if !failed.is_empty() {
            let _ = writeln!(s, "**{}** failed:", sc.name);
            for c in failed {
                let _ = writeln!(s, "- {}: {} (limit {})", c.name, c.value, c.limit);
            }
            let _ = writeln!(s);
        }
        if !sc.show.gpu_diagnostics.is_empty() {
            let _ = writeln!(s, "{} GPU diagnostics:", sc.name);
            for d in &sc.show.gpu_diagnostics {
                let _ = writeln!(s, "- {d}");
            }
            let _ = writeln!(s);
        }
    }
    let _ = writeln!(
        s,
        "Missed = deadlines skipped by a pacer resync + ticks finishing after the next deadline \
         (slow tick or late wake-up). Held = ticks presenting the previous GPU frame because no \
         newer download had completed. GPU behind = ticks that submitted no GPU work because every \
         download was still in flight (backpressure). Tick = whole Render tick on the CPU (incl. GPU encode + \
         submit, colour pass, output encode). GPU = timestamp-query span of a GPU frame. \
         Budgets: docs/dev/PERF.md."
    );
    s
}

/// Writes a project for a `pixels`-pixel rig: `content`'s graphs, mixer, shaders and project
/// settings on a generated stage of 128 × 128 matrices (tag `matrix`) and 1 000-pixel lines
/// (tag `roofline`, about 1/16 of the pixels), every pixel patched to DDP on loopback (one
/// controller per prop; encoded every tick, sent only when armed). Returns the directory.
///
/// # Errors
/// [`EngineError::Io`] when the content cannot be copied or the stage written.
pub fn generate_rig(content: &Path, pixels: u32) -> Result<PathBuf, EngineError> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = std::env::temp_dir().join(format!(
        "lux-bench-rig-{pixels}-{}-{nanos}",
        std::process::id()
    ));
    copy_dir(content, &dir)?;
    let stage_dir = dir.join("stage");
    std::fs::create_dir_all(&stage_dir)
        .map_err(|e| EngineError::io(format!("creating {}", stage_dir.display()), e))?;
    let (props, controllers, stage) = rig_stage(pixels);
    for (name, value) in [
        ("props.json", props),
        ("controllers.json", controllers),
        ("stage.json", stage),
    ] {
        let text = serde_json::to_string_pretty(&value)
            .map_err(|e| EngineError::io("serialising the rig", std::io::Error::other(e)))?;
        write_file(&stage_dir.join(name), &text)?;
    }
    Ok(dir)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), EngineError> {
    std::fs::create_dir_all(to)
        .map_err(|e| EngineError::io(format!("creating {}", to.display()), e))?;
    let entries = std::fs::read_dir(from)
        .map_err(|e| EngineError::io(format!("reading {}", from.display()), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| EngineError::io(format!("reading {}", from.display()), e))?;
        let path = entry.path();
        let target = to.join(entry.file_name());
        let ty = entry
            .file_type()
            .map_err(|e| EngineError::io(format!("reading {}", path.display()), e))?;
        if ty.is_dir() {
            copy_dir(&path, &target)?;
        } else if ty.is_file() {
            std::fs::copy(&path, &target)
                .map_err(|e| EngineError::io(format!("copying {}", path.display()), e))?;
        }
    }
    Ok(())
}

/// `(props.json, controllers.json, stage.json)` of a `pixels`-pixel rig.
fn rig_stage(pixels: u32) -> (serde_json::Value, serde_json::Value, serde_json::Value) {
    use serde_json::json;
    let pixels = pixels.max(1);
    // About 1/16 of the pixels on rooflines (at least one line), the rest on matrices; the last
    // prop of each kind takes the remainder.
    let line_px = (pixels / 16).max(1).min(pixels);
    let matrix_px = pixels - line_px;
    let mut props = Vec::new();
    let mut controllers = Vec::new();
    let mut emitters = Vec::new();
    let mut controller_ids = Vec::new();
    let mut n = 0u32;
    let mut add = |model: serde_json::Value, translation: [f64; 3], tags: &[&str], strings: u32| {
        n += 1;
        let prop = format!("01JBENCH0000000000PR{n:06}");
        let ctl = format!("01JBENCH0000000000CT{n:06}");
        props.push(json!({
            "id": prop,
            "name": format!("Bench {n}"),
            "model": model,
            "transform": { "translation": translation },
            "color_model": "Rgb",
            "tags": tags,
        }));
        let runs: Vec<serde_json::Value> = (0..strings)
            .map(|s| json!({ "String": { "emitter": { "Prop": prop }, "string": s } }))
            .collect();
        controllers.push(json!({
            "id": ctl,
            "name": format!("Bench {n} DDP"),
            "transport": { "Udp": { "ip": "127.0.0.1" } },
            "output": { "protocol": { "type": "Ddp" } },
            "ports": [{ "index": 0, "addressing": "PortNative", "ic": "ws2812b", "runs": runs }],
        }));
        emitters.push(json!({ "Prop": prop }));
        controller_ids.push(json!(ctl));
    };
    // Matrices: 64 strings × 256 nodes, 2 strands per string = 128 × 128, 6.4 m square, on a
    // grid of walls.
    let mut left = matrix_px;
    let mut i = 0u32;
    while left > 0 {
        let take = left.min(RIG_MATRIX_PIXELS);
        // A partial last matrix: whole strings of 256 (2 strands of 128) where possible.
        let (strings, nps, sps) = if take == RIG_MATRIX_PIXELS {
            (64, 256, 2)
        } else if take.is_multiple_of(256) {
            (take / 256, 256, 2)
        } else {
            (1, take, 1)
        };
        let col = f64::from(i % 8);
        let row = f64::from(i / 8);
        add(
            json!({
                "type": "Matrix",
                "layout": { "strings": strings, "nodes_per_string": nps, "strands_per_string": sps },
                "orientation": "Horizontal",
                "start": "BottomLeft",
                "zigzag": true,
                "size_m": [6.4, 6.4 * f64::from(strings * sps) / 128.0],
            }),
            [col * 7.0 - 28.0, 1.0, -row * 7.0],
            &["matrix"],
            strings,
        );
        left -= take;
        i += 1;
    }
    // Rooflines: 1 000-pixel lines of 30 m, stacked.
    let mut left = line_px;
    let mut j = 0u32;
    while left > 0 {
        let take = left.min(RIG_LINE_PIXELS);
        add(
            json!({ "type": "Line", "nodes": take, "length_m": 30.0 * f64::from(take) / f64::from(RIG_LINE_PIXELS) }),
            [
                -15.0,
                8.0 + 0.25 * f64::from(j % 32),
                2.0 + f64::from(j / 32),
            ],
            &["roofline", "line"],
            1,
        );
        left -= take;
        j += 1;
    }
    let props = json!({ "schema": "luxgraph/props@1.0.0", "props": props });
    let controllers = json!({ "schema": "luxgraph/controllers@1.0.0", "controllers": controllers });
    let stage = json!({
        "schema": "luxgraph/stage@1.0.0",
        "settings": { "max_pixels": pixels, "floor_y": 0.0 },
        "emitter_order": emitters,
        "controller_order": controller_ids,
    });
    (props, controllers, stage)
}

/// `bench --adapter-profile`: profiles the adapter `--gpu` selects (see
/// [`crate::adapter_profile`]). Fails only without a GPU.
fn adapter_profile(args: &BenchArgs) -> Result<(), EngineError> {
    let Some(opts) = crate::engine::gpu_options(args.gpu) else {
        return Err(EngineError::Usage(
            "--adapter-profile needs a GPU (not --gpu off)".into(),
        ));
    };
    let ctx = lux_render::gpu::GpuContext::new(&opts)
        .map_err(|e| EngineError::Usage(format!("--adapter-profile: no GPU adapter: {e}")))?;
    tracing::info!(adapter = %ctx.describe(), "bench: adapter profile");
    let p = crate::adapter_profile::run(&ctx);
    let md = crate::adapter_profile::markdown(&p);
    if let Some(path) = &args.json {
        let text = serde_json::to_string_pretty(&p)
            .map_err(|e| EngineError::io("serialising the report", std::io::Error::other(e)))?;
        write_file(path, &text)?;
    }
    if let Some(path) = &args.markdown {
        write_file(path, &md)?;
    }
    println!("{md}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lux_core::time::{Epoch, FrameIndex};

    fn frame(k: u64, late_ms: f64, tick_ms: f64, flags: FrameFlags) -> FrameStats {
        let mut s = FrameStats::new(FrameIndex(k), Epoch(1));
        s.wake_lateness_ns = (late_ms * 1.0e6) as i32;
        s.cpu_render_ns = (tick_ms * 1.0e6) as u32;
        s.gpu_frame_ns = GPU_NONE;
        s.flags = flags;
        s
    }

    #[test]
    fn window_counts_every_kind_of_miss() {
        let p = 1000.0 / 60.0;
        let frames = [
            frame(10, 0.1, 2.0, FrameFlags::empty()),
            // Slow tick.
            frame(11, 0.0, 17.0, FrameFlags::empty()),
            // Late wake: lateness + tick > period, tick < period.
            frame(12, 15.0, 2.0, FrameFlags::GPU_HELD),
            // Three deadlines skipped by a resync.
            frame(16, 0.2, 2.0, FrameFlags::empty()),
        ];
        let w = window(&frames, p);
        assert_eq!(w.ticks, 4);
        assert_eq!(w.skipped, 3);
        assert_eq!(w.deadlines, 7);
        assert_eq!(w.missed_slow_tick, 1);
        assert_eq!(w.missed_late_wake, 1);
        assert_eq!(w.missed, 5);
        assert_eq!(w.held, 1);
        assert_eq!(w.gpu_ms.n, 0);
        assert!((w.tick_ms.max - 17.0).abs() < 1e-6);
    }

    #[test]
    fn nearest_rank_percentiles() {
        let d = Dist::of((1..=100).map(f64::from).collect());
        assert_eq!((d.p50, d.p95, d.p99, d.max), (50.0, 95.0, 99.0, 100.0));
        let one = Dist::of(vec![3.0]);
        assert_eq!((one.p50, one.p99, one.max), (3.0, 3.0, 3.0));
    }

    #[test]
    fn hardware_budget_is_never_looser_than_the_others() {
        let h = Budget::of(AdapterClass::Hardware);
        for c in [AdapterClass::Virtual, AdapterClass::Software] {
            let b = Budget::of(c);
            assert!(h.max_missed_fraction <= b.max_missed_fraction);
            assert!(h.max_held_fraction <= b.max_held_fraction);
            assert!(h.tick_p99_period_fraction <= b.tick_p99_period_fraction);
            assert!(h.gpu_p99_period_fraction <= b.gpu_p99_period_fraction);
        }
        assert_eq!(h.max_missed_fraction, 0.0);
        assert_eq!(h.max_held_fraction, 0.0);
        assert!(h.timing);
        assert!(Budget::of(AdapterClass::Virtual).timing);
        assert!(!Budget::of(AdapterClass::Software).timing);
        assert!(!Budget::of(AdapterClass::CpuBackend).timing);
    }

    #[test]
    fn rig_has_exactly_the_requested_pixels() {
        for px in [1u32, 999, 16_384, 100_000, 250_000, 1_000_000] {
            let (props, controllers, _) = rig_stage(px);
            let mut total = 0u64;
            for p in props["props"].as_array().unwrap() {
                let m = &p["model"];
                total += match m["type"].as_str().unwrap() {
                    "Line" => m["nodes"].as_u64().unwrap(),
                    _ => {
                        let l = &m["layout"];
                        l["strings"].as_u64().unwrap() * l["nodes_per_string"].as_u64().unwrap()
                    }
                };
            }
            assert_eq!(total, u64::from(px), "{px}");
            assert_eq!(
                props["props"].as_array().unwrap().len(),
                controllers["controllers"].as_array().unwrap().len()
            );
        }
    }
}
