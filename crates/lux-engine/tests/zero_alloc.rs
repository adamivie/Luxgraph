//! Blocking CI gate (01 §4, errata M0 tests): the steady state of render, mixer, colour pass
//! and output encode/send performs **zero heap allocations**.
//!
//! The test binary installs [`RtGuardAlloc`] as its global allocator. Two checks:
//!
//! 1. **Single-threaded, exact:** the engine's Render tick (graphs, mixer, colour pass into the
//!    frame bus) and the Output scheduler (header patching, sequence numbers, sends, sync) run
//!    frame by frame on this thread inside an `RtSection`, with live parameter changes every
//!    frame, for the demo project and for the two-track golden project with RGBW extraction and
//!    `ReceiverGamma` encode.
//! 2. **Live threads:** the full engine (Render inside the rayon pool, Output, Supervisor) runs
//!    on the system clock; the RT sections of the Render and Output threads must count no
//!    allocation.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{Capture, TempDir, demo_project, golden_project};
use lux_core::rt::{ControlEvent, OutputOverrides, RtGuardAlloc, RtSection, SlotId, SourceTag};
use lux_core::time::MonoNs;
use lux_core::{SystemClock, VirtualClock};
use lux_engine::cli::SetArg;
use lux_engine::{Engine, EngineOptions, Offline, prepare};
use lux_model::ParamPath;
use lux_output::scheduler::OutputCounters;
use lux_output::{OutputRtPackage, OutputScheduler};

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

/// Frames run before measuring (first touch, swap, package activation).
const WARMUP: usize = 32;
/// Measured frames.
const FRAMES: usize = 600;

/// Keeps a backtrace of every Render / Output allocation (the Trace policy, process-wide), so
/// a rare one names its call site in the failure instead of only a count.
fn trace_rt() {
    lux_core::rt::alloc::set_violation_policy(lux_core::rt::alloc::ViolationPolicy::Trace);
}

/// Render and Output did not allocate inside their RT sections. Otherwise the message carries
/// where they did (engine threads only: other tests of this binary run alongside).
fn assert_rt_clean(report: &lux_engine::RunReport) {
    if report.render_rt_violations + report.output_rt_violations == 0 {
        return;
    }
    let traces: Vec<String> = lux_core::rt::alloc::take_violation_traces()
        .into_iter()
        .filter(|t| t.thread.starts_with("lux-"))
        .map(|t| format!("--- on {}:\n{}", t.thread, t.backtrace))
        .collect();
    panic!(
        "render thread allocated {} times, output thread {} times; where:\n{}",
        report.render_rt_violations,
        report.output_rt_violations,
        traces.join("\n")
    );
}

fn slot(show: &lux_engine::CompiledShow, path: &str) -> SlotId {
    show.params
        .slot(&ParamPath::new(path).unwrap())
        .unwrap_or_else(|| panic!("no slot {path}"))
}

/// Runs the Render tick and the Output scheduler on this thread and returns the allocation
/// count of the measured frames.
fn steady_state(project: &Path) -> u64 {
    steady_state_on(project, None, Vec::new(), false)
}

/// [`steady_state`] with the show compiled for `gpu` (pipelined downloads, like the live
/// engine) when given; graph instance 0 must then run on the GPU (kernels, texture passes,
/// blend passes, shader passes, CPU partition), never through the CPU fallback, and the show
/// must be error-free. `taps` are compile-only `node_tap`s (01-10) on every instance: their
/// values are read back from the device each tick on the GPU. With `power`, the document gets
/// the power model of [`with_power`] (limiter and power meters).
fn steady_state_on(
    project: &Path,
    gpu: Option<&Arc<lux_render::gpu::GpuContext>>,
    taps: Vec<(lux_core::id::GraphId, lux_core::id::NodeId, String)>,
    power: bool,
) -> u64 {
    assert!(lux_core::rt::alloc::guard_is_installed());
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    opts.arm = true;
    let mut prepared = prepare(&opts).unwrap();
    if gpu.is_none() {
        let errors: Vec<_> = prepared
            .diagnostics()
            .filter(|d| d.severity == lux_core::Severity::Error)
            .collect();
        assert!(errors.is_empty(), "project has errors: {errors:?}");
    }
    if power {
        with_power(&mut prepared.document);
    }
    if !taps.is_empty() || power {
        prepared.compiler.set_taps(taps);
        prepared.swap = prepared
            .compiler
            .compile(&prepared.document, prepared.render_hz)
            .unwrap();
    }
    if let Some(ctx) = gpu {
        prepared.compiler.reset();
        prepared.compiler.set_gpu(
            Some(Arc::clone(ctx)),
            lux_engine::gpu_show::Latency::Pipelined,
        );
        prepared.swap = prepared
            .compiler
            .compile(&prepared.document, prepared.render_hz)
            .unwrap();
        let errors: Vec<_> = prepared
            .show()
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        let half = prepared.swap.gpu.as_ref().expect("GPU half");
        assert!(
            matches!(
                half.instances().first(),
                Some(lux_engine::gpu_show::GpuInstance::Kernels(_))
            ),
            "graph 1 must run on the GPU: {:?}",
            prepared.show().diagnostics
        );
    }
    let show = Arc::clone(prepared.show());
    let devices = show.output_plan.devices.len() as u64;
    assert!(devices > 0);

    // Live-changing parameters: master intensity and every track's opacity.
    let master = slot(&show, "/master/intensity");
    let opacities: Vec<SlotId> = show
        .instances
        .iter()
        .filter_map(|i| i.track)
        .map(|t| slot(&show, &format!("/tracks/{t}/mixer/opacity")))
        .collect();

    let clock = Arc::new(VirtualClock::auto_advancing(MonoNs(1_000_000_000)));
    let (mut off, reader) = Offline::with_clock(prepared, 2, Arc::clone(&clock)).unwrap();
    let overrides = Arc::new(OutputOverrides::new(true));
    let counters = Arc::new(OutputCounters::default());
    let mut sched = OutputScheduler::new(reader, overrides, Arc::clone(&counters))
        .with_frame_grid(*off.grid())
        .with_spin_window(Duration::ZERO);
    let pkg = OutputRtPackage::build(Arc::clone(&show.output_plan));
    assert!(pkg.diagnostics().is_empty(), "{:?}", pkg.diagnostics());
    sched.install(Box::new(pkg));

    // Per-node timing on (M1c-C1 X5: what a `telemetry_frames` subscriber turns on): graph
    // steps are timed on the CPU and, with timestamp queries, kernels on the GPU.
    off.set_node_timing(true);
    let gpu_timed = gpu.is_some_and(|c| c.timestamps() == lux_render::gpu::GpuTimestamps::Measured);
    let mut node_frames = 0u32;
    let mut gpu_frames = 0u32;
    let mut violations = 0u64;
    for i in 0..WARMUP + FRAMES {
        let measured = i >= WARMUP;
        let section = measured.then(RtSection::enter);
        let v = (i % 100) as f32 / 100.0;
        off.send(ControlEvent::SetSlot {
            slot: master,
            value: [0.5 + 0.5 * v, 0.0, 0.0, 0.0],
            smoothing_ms: 20.0,
            source: SourceTag::Script,
            epoch: show.epoch,
        })
        .unwrap();
        for &s in &opacities {
            off.send(ControlEvent::SetSlot {
                slot: s,
                value: [1.0 - v, 0.0, 0.0, 0.0],
                smoothing_ms: 0.0,
                source: SourceTag::Ui,
                epoch: show.epoch,
            })
            .unwrap();
        }
        off.tick();
        // Output: run jobs until this frame went out on every device.
        let target = counters.device_frames.load(Ordering::Relaxed) + devices;
        for _ in 0..256 {
            assert!(sched.run_once(&*clock));
            if counters.device_frames.load(Ordering::Relaxed) >= target {
                break;
            }
        }
        if let Some(s) = section {
            violations += s.violations();
        }
        // Control-side housekeeping (drops retired parts) stays outside the RT section.
        off.housekeeping();
        if let Some(st) = off.last_stats() {
            node_frames += u32::from(st.node_count > 0);
            gpu_frames += u32::from(
                st.nodes()
                    .iter()
                    .any(|n| n.gpu_ns != lux_core::rt::GPU_NONE),
            );
        }
    }
    assert!(node_frames > 0, "per-node timings were recorded");
    if gpu_timed {
        assert!(gpu_frames > 0, "GPU kernel timings came back");
    }
    let snap = counters.snapshot_full();
    assert!(
        snap.device_frames >= devices * FRAMES as u64,
        "output did not keep up: {snap:?}"
    );
    assert!(snap.packets > 0 && snap.bytes > 0);
    assert_eq!(off.node_faults(), 0);
    assert_eq!(off.counters().events_discarded, 0);
    sched.shutdown(&*clock);
    violations
}

/// M1c-B1: steady state with GPU texture steps installed — a texel kernel, its GPU mip chain,
/// trilinear sampling and a `comp.blend` `BlendPass` (`gradient → field_to_tex → project(mip)
/// → blend`) — and with `gen.fire` in a GPU instance (`gen.fire → brightness`: the fire pass,
/// its control part on the CPU) is allocation free on Render and Output.
#[test]
fn gpu_texture_blend_and_fire_pass_steady_state_is_allocation_free() {
    let Some(ctx) = lux_render::gpu::testenv::gpu_or_skip(
        "gpu_texture_blend_and_fire_pass_steady_state_is_allocation_free",
    ) else {
        return;
    };
    let cap = Capture::start();
    let dir = TempDir::new("za-gpu-tex");
    let params = |ty: &str| {
        if ty == "lux.conv.project@1" {
            serde_json::json!({"filter": "mip", "lod": 1.5})
        } else {
            serde_json::json!({})
        }
    };
    for (tag, chain) in [
        (
            "tex",
            vec![
                "lux.gen.gradient@1",
                "lux.conv.field_to_tex@1",
                "lux.conv.project@1",
                "lux.comp.blend@1",
            ],
        ),
        ("fire", vec!["lux.gen.fire@1", "lux.fx.brightness@1"]),
    ] {
        let project = gpu_parity::chain_project(dir.path(), tag, &chain, &params);
        // Send to local capture sockets like the other steady-state tests: the demo's
        // controllers source Art-Net from 127.0.0.2, which only Linux has on loopback.
        common::retarget(&project, cap.ports);
        assert_eq!(
            steady_state_on(&project, Some(&ctx), Vec::new(), tag == "fire"),
            0,
            "{chain:?}"
        );
    }
}

/// M1c-B1 §9: steady state with WGSL shader nodes of every executable flavour on the GPU — a
/// Field shader evaluated per texel into a mipped texture, an Image shader pass reading it
/// (then its own mip chain), the projection, and an opaque Pixel shader with neighbour loads —
/// with `node_tap` values of the projection and of the Pixel shader read back from the device
/// every tick (01-10) is allocation free on Render and Output.
#[test]
fn gpu_shader_and_tap_steady_state_is_allocation_free() {
    use lux_graph::shader_node::shader_type_ref;
    use serde_json::json;
    let Some(ctx) =
        lux_render::gpu::testenv::gpu_or_skip("gpu_shader_and_tap_steady_state_is_allocation_free")
    else {
        return;
    };
    const FIELD: &str = "//! lux.param gain : f32 = 1.0
struct Params { gain: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(ctx.uv.x, ctx.uv.y, 0.25, 0.0) * params.gain;
}
";
    const IMAGE: &str = "//! lux.output out : texture size(64, 32)
//! lux.input src : texture
@group(1) @binding(0) var src: texture_2d<f32>;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    return lux_sample(src, vec2<f32>(1.0) - uv) * (0.5 + 0.5 * sin(lux_frame.time));
}
";
    const PIXEL: &str = "//! lux.input src : frame
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    return 0.5 * (lux_load(src, i - 1u) + lux_load(src, i + 1u));
}
";
    let cap = Capture::start();
    let dir = TempDir::new("za-gpu-shader");
    let project = dir.path().join("shaders");
    common::copy_dir(&common::example_dir(), &project);
    // Local capture sockets, like the other steady-state tests (no 127.0.0.2 source).
    common::retarget(&project, cap.ports);
    let id = |i: usize| format!("01JZA00000000000000ND{i:05}");
    let nodes: Vec<(usize, String, serde_json::Value)> = vec![
        (1, shader_type_ref(FIELD), json!({ "source": FIELD })),
        (
            2,
            "lux.conv.field_to_tex@1".into(),
            json!({ "width": 64, "height": 32 }),
        ),
        (3, shader_type_ref(IMAGE), json!({ "source": IMAGE })),
        (
            4,
            "lux.conv.project@1".into(),
            json!({ "filter": "mip", "lod": 1.5 }),
        ),
        (5, shader_type_ref(PIXEL), json!({ "source": PIXEL })),
        (6, "lux.struct.graph_output@1".into(), json!({})),
    ];
    let edges = [
        (1, "out", 2, "in"),
        (2, "out", 3, "src"),
        (3, "out", 4, "in"),
        (4, "out", 5, "src"),
        (5, "out", 6, "in"),
    ];
    let mut nm = serde_json::Map::new();
    for (i, ty, params) in &nodes {
        nm.insert(id(*i), json!({ "id": id(*i), "ty": ty, "params": params }));
    }
    let mut em = serde_json::Map::new();
    for (k, (from, out, to, inp)) in edges.iter().enumerate() {
        let eid = format!("01JZA00000000000000ED{k:05}");
        em.insert(
            eid.clone(),
            json!({ "id": eid,
                    "from": { "node": id(*from), "port": { "Out": out } },
                    "to": { "node": id(*to), "port": { "In": inp } } }),
        );
    }
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": "shaders",
        "nodes": nm,
        "edges": em
    });
    std::fs::write(
        project.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    let g: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let taps = vec![
        (g, id(4).parse().unwrap(), "out".to_owned()),
        (g, id(5).parse().unwrap(), "out".to_owned()),
    ];
    assert_eq!(steady_state_on(&project, Some(&ctx), taps, false), 0);
}

/// Adds a power model to `doc` (04 §6; the M0 project loader does not read
/// `stage/power.json`): an enabled PSU that limits, an estimate-only PSU (advisory gains with
/// a linear attack), a zone on each, port fuses under the zones and on unzoned ports, and the
/// global cap. Every pixel port gets a zone or a fuse (or both), so the limiter, its smoothing
/// and the power meters run every frame.
fn with_power(doc: &mut lux_model::Document) {
    use lux_core::id::Id;
    use lux_model::doc::output::{InjectionZone, PowerModel, Psu};
    let psu = |n: u128, voltage_v: f32, rated_a: f32, enabled: bool| Psu {
        id: Id::from_u128(5_000 + n),
        name: format!("psu{n}"),
        voltage_v,
        rated_a,
        derate: 0.8,
        policy: None,
        enabled,
    };
    let zone = |n: u128, max_a: Option<f32>| InjectionZone {
        id: Id::from_u128(6_000 + n),
        name: format!("zone{n}"),
        psu: Id::from_u128(5_000 + n),
        max_a,
    };
    doc.stage.power = PowerModel {
        psus: vec![psu(1, 5.0, 0.6, true), psu(2, 12.0, 0.5, false)],
        zones: vec![zone(1, Some(0.4)), zone(2, None)],
        global_cap_a: Some(2.0),
        attack_ms: 150.0,
        release_ms: 200.0,
        ..PowerModel::default()
    };
    let mut n = 0u8;
    let ids: Vec<_> = doc.stage.controllers.keys().copied().collect();
    for id in ids {
        let Some(c) = doc.stage.controllers.get_mut(&id) else {
            continue;
        };
        for p in &mut c.ports {
            if p.ic.is_none() {
                continue;
            }
            p.output.zone = match n % 3 {
                0 => Some(Id::from_u128(6_001)),
                1 => Some(Id::from_u128(6_002)),
                _ => None,
            };
            if n.is_multiple_of(2) || n % 3 == 2 {
                p.output.max_current_a = Some(0.2);
            }
            p.output.priority_class = n % 8;
            n = n.wrapping_add(1);
        }
    }
    assert!(n > 0, "no pixel port to power");
}

#[test]
fn powered_project_steady_state_is_allocation_free() {
    // Port fuses, zones, PSUs (one estimate-only, with attack), the global cap and the meters.
    let cap = Capture::start();
    let dir = TempDir::new("za-power");
    let project = golden_project(dir.path(), cap.ports, true);
    assert_eq!(steady_state_on(&project, None, Vec::new(), true), 0);
}

#[test]
fn demo_project_steady_state_is_allocation_free() {
    let cap = Capture::start();
    let dir = TempDir::new("za-demo");
    let project = demo_project(dir.path(), cap.ports);
    assert_eq!(steady_state(&project), 0);
}

#[test]
fn golden_rgbw_gamma_steady_state_is_allocation_free() {
    let cap = Capture::start();
    let dir = TempDir::new("za-golden");
    let project = golden_project(dir.path(), cap.ports, true);
    assert_eq!(steady_state(&project), 0);
}

#[test]
fn live_engine_threads_are_allocation_free() {
    trace_rt();
    let cap = Capture::start();
    let dir = TempDir::new("za-live");
    let project = demo_project(dir.path(), cap.ports);
    let mut opts = EngineOptions::new(&project);
    opts.arm = true;
    opts.play = true;
    opts.threads = 2;
    opts.sets = vec![SetArg {
        path: "/master/intensity".into(),
        value: serde_json::json!(0.8),
    }];
    let mut prepared = prepare(&opts).unwrap();
    // With a power model: the limiter and the power meters (filled into the readback by
    // Render every frame) are covered on the live threads too.
    with_power(&mut prepared.document);
    prepared.swap = prepared
        .compiler
        .compile(&prepared.document, prepared.render_hz)
        .unwrap();
    let epoch = prepared.show().epoch;
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(epoch, Duration::from_secs(5)));
    // Live changes from Control while running.
    for i in 0..60 {
        let v = f64::from(i % 10) / 10.0;
        engine
            .set(&SetArg {
                path: "/master/intensity".into(),
                value: serde_json::json!(v),
            })
            .unwrap();
        engine.poll();
        std::thread::sleep(Duration::from_millis(20));
    }
    let rb = engine.latest_readback().expect("readback");
    let power = rb.meters.power();
    assert_eq!(power.len(), 2, "power meters of both PSUs: {power:?}");
    assert!(power.iter().any(|m| m.est_a > 0.0), "{power:?}");
    let report = engine.shutdown().unwrap();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert!(report.output.packets > 0, "{report:?}");
    assert_rt_clean(&report);
}

/// The measurement is not vacuous: an allocation inside a section is counted.
#[test]
fn guard_counts_allocations_in_sections() {
    let section = RtSection::enter();
    let v = std::hint::black_box(vec![1u8; 64]);
    let n = section.violations();
    drop(section);
    drop(v);
    assert!(n > 0, "the allocation guard did not see an allocation");
}

/// The serving engine at steady state with the API thread connected: a client holds a
/// `pixels` stream open (Render writes the preview bus every frame) and drives live values
/// (`live.set` → C3), the readback is republished, autosave and the journal run. Render and
/// Output must still not allocate.
#[test]
fn serving_engine_with_api_client_and_pixels_stream_is_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    let cap = Capture::start();
    let home = TempDir::new("za-serve");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok("sub.add", serde_json::json!({"topic": "doc.patch"}))
            .await;
        c.ok(
            "stream.open",
            serde_json::json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        let first = c.pixels().await;
        assert_eq!(first.rgb.len(), 18);
        for i in 0..60 {
            let v = f64::from(i % 10) / 10.0;
            c.ok(
                "live.set",
                serde_json::json!({"path": "/master/intensity", "value": v}),
            )
            .await;
            let p = c.pixels().await;
            assert_eq!(p.epoch, first.epoch, "steady state: no recompile");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let report = served.stop();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert!(report.output.packets > 0, "{report:?}");
    assert_rt_clean(&report);
}

/// The master preview packed on the GPU (`preview_pack`): Render records the pack pass on
/// due ticks, takes the completed download and copies its wire bytes into the bus; the
/// Preview thread forwards them as is. Render and Output stay allocation free, and the
/// stream is served by the packer only (never converted from an f32 master).
#[test]
fn serving_engine_with_a_gpu_packed_preview_is_allocation_free() {
    if lux_render::gpu::testenv::gpu_or_skip(
        "serving_engine_with_a_gpu_packed_preview_is_allocation_free",
    )
    .is_none()
    {
        return;
    }
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    let cap = Capture::start();
    let home = TempDir::new("za-pack");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = lux_engine::GpuMode::Require;
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            serde_json::json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        let first = c.pixels().await;
        assert_eq!(first.rgb.len(), 18);
        for i in 0..60 {
            let v = f64::from(i % 10) / 10.0;
            c.ok(
                "live.set",
                serde_json::json!({"path": "/master/intensity", "value": v}),
            )
            .await;
            let p = c.pixels().await;
            assert_eq!(p.epoch, first.epoch, "steady state: no recompile");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let report = served.stop();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert!(report.preview.master_packed > 20, "{:?}", report.preview);
    assert_eq!(report.preview.master_converted, 0, "{:?}", report.preview);
    assert_rt_clean(&report);
}

/// M1c-C1 X5: a `telemetry_frames` subscriber turns per-node timing on (graph steps on the
/// CPU, kernels with timestamp queries on the GPU) and Control streams the frame stats; Render
/// and Output still do not allocate, and the records carry node timings.
#[test]
fn serving_engine_with_telemetry_frames_is_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    use lux_api::stream::telemetry::decode;
    let cap = Capture::start();
    let home = TempDir::new("za-tele");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        let r = c
            .ok(
                "stream.open",
                serde_json::json!({"kind": "telemetry_frames", "rate_hz": 20, "params": {"max_nodes": 16}}),
            )
            .await;
        let id = u16::try_from(r["stream_id"].as_u64().unwrap()).unwrap();
        let mut records = 0usize;
        let mut with_nodes = 0usize;
        for i in 0..40 {
            let v = f64::from(i % 10) / 10.0;
            c.ok(
                "live.set",
                serde_json::json!({"path": "/master/intensity", "value": v}),
            )
            .await;
            if let Some((sid, payload)) = c.telemetry_within(Duration::from_millis(200)).await {
                assert_eq!(sid, id);
                let (_, recs) = decode(&payload).unwrap();
                records += recs.len();
                with_nodes += recs.iter().filter(|r| !r.nodes.is_empty()).count();
                assert!(recs.iter().all(|r| r.nodes.len() <= 16));
            }
        }
        assert!(records > 20, "telemetry records keep flowing ({records})");
        assert!(with_nodes > 10, "records carry node timings ({with_nodes})");
        c.ok("stream.close", serde_json::json!({"stream_id": id}))
            .await;
    });
    let report = served.stop();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert_rt_clean(&report);
}

/// M1d edit storm: while the API serves a `pixels` stream, a client interleaves **structural**
/// graph edits (`graph.set_bypass`, which recompiles the graph and installs a new epoch) with
/// **value** edits (`graph.set_param` on a live colour, the slot fast path, and `live.set`).
/// Every edit is acknowledged, the epoch advances, and Render / Output still count zero
/// allocations across all the swaps. Runs on the GPU backend when an adapter exists (driver
/// calls are excluded by `DriverScope`; our code around them is measured).
#[test]
fn edit_storm_structural_and_value_edits_are_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    const G1: &str = "01JGD0000000000000000GR001";
    const G2: &str = "01JGD0000000000000000GR002";
    const SOLID: &str = "01JGD0000000000000000ND001";
    const MASK: &str = "01JGD0000000000000000ND013";
    let cap = Capture::start();
    let home = TempDir::new("za-storm");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    // The GPU backend when an adapter exists (lavapipe in CI), else the CPU: both must hold.
    opts.engine.gpu = lux_engine::GpuMode::Auto;
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (first_epoch, last_epoch) = rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            serde_json::json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        let first = c.pixels().await;
        let mut seq = 0u64;
        for i in 0..40u32 {
            seq += 1;
            let cmd = if i % 2 == 0 {
                serde_json::json!({"kind": "graph", "args": {
                    "op": "set_bypass", "graph": G2, "node": MASK, "bypass": i % 4 == 0
                }})
            } else {
                let v = f64::from(i % 10) / 10.0;
                serde_json::json!({"kind": "graph", "args": {
                    "op": "set_param", "graph": G1, "node": SOLID, "param": "color",
                    "value": [v, 0.2, 0.0]
                }})
            };
            c.ok("cmd.apply", serde_json::json!({"seq": seq, "commands": [cmd]}))
                .await;
            c.ok(
                "live.set",
                serde_json::json!({"path": "/master/intensity", "value": 0.5 + f64::from(i % 5) / 10.0}),
            )
            .await;
            let _ = c.pixels().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        // Let the last compile land and the stream follow it.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut last = c.pixels().await;
        for _ in 0..5 {
            last = c.pixels().await;
        }
        (first.epoch, last.epoch)
    });
    let report = served.stop();
    drop(cap);
    assert!(
        last_epoch > first_epoch,
        "structural edits installed new epochs"
    );
    assert!(report.totals.frames > 20, "{report:?}");
    assert!(report.output.packets > 0, "{report:?}");
    assert_eq!(
        report.output.leaked_retirements, 0,
        "retired output packages must reach the Graveyard, never leak: {report:?}"
    );
    assert_rt_clean(&report);
}

/// Opens `node_tap` thumbnails on the mask of graph 2 and the solid of graph 1 and waits for
/// the first frame of each (01-10).
async fn open_node_taps(c: &mut common::ws::Client) -> [u16; 2] {
    const G1: &str = "01JGD0000000000000000GR001";
    const G2: &str = "01JGD0000000000000000GR002";
    const SOLID: &str = "01JGD0000000000000000ND001";
    const MASK: &str = "01JGD0000000000000000ND013";
    let mut ids = [0u16; 2];
    for (id, (graph, node)) in ids.iter_mut().zip([(G2, MASK), (G1, SOLID)]) {
        let r = c
            .ok(
                "stream.open",
                serde_json::json!({"kind": "node_tap", "rate_hz": 60, "params": {
                    "graph": graph, "node": node, "port": "out", "preview": {"thumb": [16, 8]}
                }}),
            )
            .await;
        *id = u16::try_from(r["stream_id"].as_u64().unwrap()).unwrap();
    }
    for id in ids {
        c.node_frame_until(|f| f.stream_id == id).await;
    }
    ids
}

/// 01-10: with `node_tap` streams open (Render copies the tapped outputs into the preview
/// bus every frame, the Preview thread encodes thumbnails), the steady state of Render and
/// Output is still allocation free.
#[test]
fn serving_engine_with_node_taps_open_is_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    let cap = Capture::start();
    let home = TempDir::new("za-taps");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    // Tap frames per stream at the start and the end of 60 live edits (counted by the
    // client whatever it was waiting for: a tap frame that arrives while it waits for a pixels
    // frame is not lost to the count). The engine guarantees that open taps keep streaming,
    // not when a frame lands relative to a pixels frame: a fixed window after each pixels
    // frame measured the host's scheduling (it failed once on a loaded macOS runner).
    let (taps, counts, pixel_waits) = rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            serde_json::json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        let taps = open_node_taps(&mut c).await;
        let first = c.pixels().await;
        let mut counts = vec![c.node_frames.clone()];
        let mut pixel_waits = Vec::with_capacity(60);
        for i in 0..60 {
            let v = f64::from(i % 10) / 10.0;
            c.ok(
                "live.set",
                serde_json::json!({"path": "/master/intensity", "value": v}),
            )
            .await;
            let t = std::time::Instant::now();
            let p = c.pixels().await;
            pixel_waits.push(t.elapsed().as_millis());
            assert_eq!(p.epoch, first.epoch, "steady state: no recompile");
        }
        counts.push(c.node_frames.clone());
        // Still streaming after them: one more frame of each tap (up to 30 s).
        for id in taps {
            c.node_frame_until(|f| f.stream_id == id).await;
        }
        (taps, counts, pixel_waits)
    });
    let report = served.stop();
    drop(cap);
    // Every tap sent frames during the edits (and, above, after them).
    let n = |at: usize, id: u16| counts[at].get(&id).copied().unwrap_or(0);
    for id in taps {
        assert!(
            n(1, id) > n(0, id),
            "node_tap stream {id} sent nothing during the edits: frames per stream at start / \
             end {counts:?}; pixels waits (ms) {pixel_waits:?}; {report:?}"
        );
    }
    assert!(report.totals.frames > 20, "{report:?}");
    // No tap frame was lost on the way: no empty copy on Render, no drop on Preview.
    assert_eq!(report.preview.faults(), 0, "{:?}", report.preview);
    assert_rt_clean(&report);
}

/// 01-10 edit storm: structural and value edits of the tapped graphs while two `node_tap`
/// streams are open recompile with the taps in the cache key and rebind the preview slots on
/// every swap; Render / Output stay allocation free and the taps keep streaming (GPU backend
/// when an adapter exists: tapped values are read back from the device, the instances stay on
/// the GPU).
#[test]
fn edit_storm_with_node_taps_open_is_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    const G1: &str = "01JGD0000000000000000GR001";
    const G2: &str = "01JGD0000000000000000GR002";
    const SOLID: &str = "01JGD0000000000000000ND001";
    const MASK: &str = "01JGD0000000000000000ND013";
    let cap = Capture::start();
    let home = TempDir::new("za-tap-storm");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = lux_engine::GpuMode::Auto;
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (first_epoch, last_epoch) = rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            serde_json::json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        let taps = open_node_taps(&mut c).await;
        let first = c.pixels().await;
        for i in 0..40u32 {
            let cmd = if i % 2 == 0 {
                serde_json::json!({"kind": "graph", "args": {
                    "op": "set_bypass", "graph": G2, "node": MASK, "bypass": i % 4 == 0
                }})
            } else {
                let v = f64::from(i % 10) / 10.0;
                serde_json::json!({"kind": "graph", "args": {
                    "op": "set_param", "graph": G1, "node": SOLID, "param": "color",
                    "value": [v, 0.2, 0.0]
                }})
            };
            c.ok(
                "cmd.apply",
                serde_json::json!({"seq": u64::from(i) + 1, "commands": [cmd]}),
            )
            .await;
            let _ = c.pixels().await;
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut last = c.pixels().await;
        for _ in 0..5 {
            last = c.pixels().await;
        }
        // Both taps survived every swap: each sends frames of the newest epoch the pixels
        // stream showed, or of a later one. `last` is read from frames queued on the socket
        // while the client slept, so the engine may already have installed the next epoch:
        // waiting for exactly `last.epoch` then never matches although both taps are live
        // (seen locally: pixels at 21, both taps sending 22). (Printed for a failure's report.)
        println!(
            "tap streams {taps:?}, pixels epochs first {} last {}",
            first.epoch, last.epoch
        );
        for id in taps {
            c.node_frame_until(|f| f.stream_id == id && f.epoch >= last.epoch)
                .await;
        }
        (first.epoch, last.epoch)
    });
    let report = served.stop();
    drop(cap);
    assert!(
        last_epoch > first_epoch,
        "structural edits installed new epochs"
    );
    assert!(report.totals.frames > 20, "{report:?}");
    assert_eq!(report.output.leaked_retirements, 0, "{report:?}");
    // No tap frame was lost on the way through any swap (01-10).
    assert_eq!(report.preview.faults(), 0, "{:?}", report.preview);
    assert_rt_clean(&report);
}

/// M1e stage edit storm on the serving engine: geometry nudges (geometry swaps: same epoch,
/// show `Arc` exchange only), hidden-node toggles (topology: new epoch, PixelRemap) and
/// start-address pins (output-plan rebuild, new package) while a pixels stream is open and
/// output is armed. Render and Output must still not allocate.
#[test]
fn serving_engine_stage_edit_storm_is_allocation_free() {
    trace_rt();
    use common::ids::{C_SACN, LINE, MATRIX};
    use common::ws::{Client, Served, backend_options};
    use serde_json::json;
    let cap = Capture::start();
    let home = TempDir::new("za-storm");
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    // The GPU backend when an adapter exists (lavapipe in CI): geometry nudges then go
    // through `StageGpu` in place and topology edits remap the GPU per-pixel state too.
    opts.engine.gpu = lux_engine::GpuMode::Auto;
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        c.pixels().await;
        for seq in 1..=90_u64 {
            // Render overlays (09 C.6 / 04 §10.8.1) interleaved with the edits: they must
            // install, follow recompiles and clear without Render allocating.
            match seq % 10 {
                5 => {
                    c.ok(
                        "output.test_pattern",
                        json!({"pattern": {"kind": "solid_b"}, "on": seq % 20 == 5}),
                    )
                    .await;
                }
                9 => {
                    c.ok(
                        "output.identify",
                        json!({"target": {"prop": LINE}, "on": seq % 20 == 9}),
                    )
                    .await;
                }
                _ => {}
            }
            let args = match seq % 10 {
                3 => json!({"op": "set_hidden_nodes", "prop": LINE,
                            "hidden": if seq % 20 == 3 { json!([{"start": 0, "end": 2}]) } else { json!([]) }}),
                7 => json!({"op": "set_start_address",
                            "run": {"controller": C_SACN, "port": 0, "index": 0},
                            "start": {"kind": "pin", "universe": 7 + (seq % 3), "channel": 1}}),
                _ => json!({"op": "nudge_transform",
                            "props": if seq % 2 == 0 { json!([LINE]) } else { json!([MATRIX]) },
                            "delta": [0.01, 0.0, 0.0]}),
            };
            c.ok(
                "cmd.apply",
                json!({"seq": seq, "commands": [{"kind": "stage", "args": args}]}),
            )
            .await;
            c.pixels().await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Let the last compile install and run.
        for _ in 0..20 {
            c.pixels().await;
        }
        // An overlay cleared by panic: the old overlay goes back through the Graveyard.
        c.ok(
            "output.test_pattern",
            json!({"pattern": {"kind": "solid_b"}, "on": true}),
        )
        .await;
        for _ in 0..5 {
            c.pixels().await;
        }
        c.ok("panic", json!({})).await;
        for _ in 0..5 {
            c.pixels().await;
        }
    });
    let report = served.stop();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert!(report.output.packets > 0, "{report:?}");
    assert_eq!(
        report.output.leaked_retirements, 0,
        "retired output packages must reach the Graveyard, never leak: {report:?}"
    );
    assert_rt_clean(&report);
}

/// M1c A2 (E5, E7): `examples/neon-garden` playing, a track preview tap open on the projector
/// track (Render copies its strip output into the preview bus every frame) and clip launches,
/// quantized relaunches and stops issued while the tap streams. Render and Output must still
/// not allocate.
#[test]
fn clip_launches_with_a_track_tap_open_are_allocation_free() {
    trace_rt();
    use common::ws::{Client, Served, backend_options};
    use serde_json::json;
    const PROJECTOR: &str = "01JNG000000000000000TR0002";
    let cap = Capture::start();
    let home = TempDir::new("za-clips");
    let project = home.path().join("neon-garden");
    common::copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/neon-garden"),
        &project,
    );
    common::retarget(&project, cap.ports);
    let mut opts = backend_options(&project, home.path());
    opts.engine.arm = true;
    opts.engine.play = true;
    opts.engine.threads = 2;
    let served = Served::start(opts);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(served.addr, &served.token).await;
        c.ok(
            "stream.open",
            json!({"kind": "pixels", "rate_hz": 60, "params": {
                "tap": "track", "track_id": PROJECTOR, "format": "rgb8"}}),
        )
        .await;
        let first = c.pixels().await;
        assert!(!first.rgb.is_empty());
        for i in 0..40u32 {
            let r = match i % 4 {
                3 => c.call("clip.stop", json!({"track": PROJECTOR})).await,
                n => {
                    c.call("clip.launch", json!({"track": PROJECTOR, "slot": n % 2}))
                        .await
                }
            };
            assert!(r["error"].is_null(), "{r}");
            let p = c.pixels().await;
            assert_eq!(p.epoch, first.epoch, "launches never recompile");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let report = served.stop();
    drop(cap);
    assert!(report.totals.frames > 20, "{report:?}");
    assert_rt_clean(&report);
}
