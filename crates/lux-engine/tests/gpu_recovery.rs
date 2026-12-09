//! GPU device re-creation after a loss (01 §8.4, ERRATA E9; M1c-B1 §7.2 "Re-init"): the engine
//! falls back to the CPU when the device is lost and returns to the GPU on its own once a new
//! device initialises, without the real-time threads allocating.
//!
//! * Engine-owned compiler (`lux-engine run`): a simulated loss (the device is destroyed)
//!   recompiles the show for the CPU, the background worker re-creates the device, and the
//!   show is rebuilt for the new device.
//! * Served engine (Compiler thread): the same over the WebSocket API, with the master output
//!   going black on the CPU (the GPU-only shader node) and lit again on the GPU; a failed
//!   re-creation leaves the engine on the CPU with the reason in `sys.status` until the
//!   operator retries (`engine.gpu_retry`); a shader introduced just before the loss is
//!   suspect after the re-creation (black, `W0704`) until `shader.enable`.
//!
//! Device creation is gated by the test (an injected factory) so every intermediate state is
//! observed deterministically. Needs an adapter: CI runs it on lavapipe with
//! `LUX_REQUIRE_GPU=1`; elsewhere it skips loudly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use common::ws::{Client, Pixels, backend_options};
use common::{TempDir, copy_dir, example_dir};
use lux_core::SystemClock;
use lux_core::rt::RtGuardAlloc;
use lux_engine::backend::{Backend, BackendOptions};
use lux_engine::engine::RunReport;
use lux_engine::gpu_backend::BackendState;
use lux_engine::gpu_recovery::{DeviceFactory, RecoveryPolicy, RecoveryState, default_factory};
use lux_engine::{Engine, EngineOptions, GpuMode, prepare};
use lux_graph::caps::BackendKind;
use lux_graph::shader_node::shader_type_ref;
use lux_render::gpu::GpuContext;
use lux_render::gpu::testenv::fresh_gpu_or_skip;
use serde_json::{Value, json};

/// Counts allocations inside real-time sections (the engine's `rt_violations`, asserted 0).
#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

const G_PLAYED: &str = "01JFG000000000000000GR0001";
const N_PLAYED: &str = "01JSV000000000000000ND0001";

/// A Field shader painting every pixel `(r, g, b)`.
fn solid(r: f32, g: f32, b: f32) -> String {
    format!(
        "//! lux.node name=\"Live\"
fn field(ctx: LuxCtx) -> vec4<f32> {{
    return vec4<f32>({r:?}, {g:?}, {b:?}, 0.0);
}}
"
    )
}

/// First-light whose only track plays `G_PLAYED` = the shader of `shaders/live.wgsl` → output.
fn live_project(dir: &Path, source: &str) -> PathBuf {
    let p = dir.join("first-light");
    copy_dir(&example_dir(), &p);
    std::fs::create_dir_all(p.join("shaders")).unwrap();
    std::fs::write(p.join("shaders/live.wgsl"), source).unwrap();
    let out = "01JSV000000000000000ND0009";
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": G_PLAYED,
        "name": "Live shader",
        "nodes": {
            N_PLAYED: { "id": N_PLAYED, "ty": shader_type_ref(source),
                        "params": { "source": source, "file": "shaders/live.wgsl" },
                        "pos": [0.0, 0.0] },
            out: { "id": out, "ty": "lux.struct.graph_output@1", "pos": [200.0, 0.0] }
        },
        "edges": { "01JSV000000000000000ED0001": {
            "id": "01JSV000000000000000ED0001",
            "from": { "node": N_PLAYED, "port": { "Out": "out" } },
            "to": { "node": out, "port": { "In": "in" } } } },
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join(format!("content/graphs/{G_PLAYED}.json")),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    let mixer = json!({
        "schema": "luxgraph/mixer@1.0.0",
        "tracks": {
            "01JFG000000000000000TR0001": {
                "id": "01JFG000000000000000TR0001",
                "name": "Live shader",
                "color": [255, 140, 0],
                "mixer": { "opacity": 1.0, "intensity": 1.0, "blend": "Add" },
                "fixed_clip": { "clip": "01JFG000000000000000CP0001", "graph": G_PLAYED }
            }
        },
        "track_order": ["01JFG000000000000000TR0001"],
        "master": { "intensity": 1.0 }
    });
    std::fs::write(
        p.join("performance/mixer.json"),
        serde_json::to_string_pretty(&mixer).unwrap(),
    )
    .unwrap();
    p
}

/// Re-creation attempts right after the loss, never treated as flapping (the tests lose the
/// device several times in a row on purpose).
fn fast_policy() -> RecoveryPolicy {
    RecoveryPolicy {
        delays: vec![Duration::from_millis(50)],
        flap_window: Duration::ZERO,
        max_flaps: 2,
    }
}

/// A device factory that waits for the test's verdict on each attempt: `true` creates a real
/// device, `false` fails the attempt. Returns the factory and the verdict sender.
fn gated_factory() -> (DeviceFactory, crossbeam_channel::Sender<bool>) {
    let (tx, rx) = crossbeam_channel::unbounded::<bool>();
    let real = default_factory();
    let factory: DeviceFactory =
        Arc::new(move |opts| match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(true) => real(opts),
            Ok(false) => Err("injected device creation failure".to_owned()),
            Err(_) => Err("test gate closed".to_owned()),
        });
    (factory, tx)
}

/// Every pixel of `p` is `(r, g, b)`-ish: channels marked `true` are lit (> 32), the others
/// dark (< 8).
fn all_pixels(p: &Pixels, lit: [bool; 3]) -> bool {
    !p.rgb.is_empty()
        && p.rgb.iter().all(|c| {
            c.iter()
                .zip(lit)
                .all(|(v, on)| if on { *v > 32 } else { *v < 8 })
        })
}

/// Polls `engine` until `done` holds (or panics after 60 s with `what`).
fn poll_until(engine: &mut Engine, what: &str, mut done: impl FnMut(&Engine) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(engine) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        engine.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn show_backend(engine: &Engine) -> Option<BackendKind> {
    engine.show().map(|s| s.backend)
}

/// Engine-owned compiler: loss → CPU epoch → automatic re-creation → GPU epoch on the new
/// device; then a failed re-creation leaves the CPU until `retry_gpu`.
#[test]
fn engine_recreates_the_device_and_returns_to_the_gpu() {
    if fresh_gpu_or_skip("engine_recreates_the_device_and_returns_to_the_gpu").is_none() {
        return;
    }
    let home = TempDir::new("gpu-recover-engine");
    let project = live_project(home.path(), &solid(0.5, 0.0, 0.0));
    let mut opts = EngineOptions::new(&project);
    opts.play = true;
    opts.threads = 2;
    opts.gpu = GpuMode::Require;
    opts.gpu_recovery = fast_policy();
    let prepared = prepare(&opts).unwrap();
    assert_eq!(prepared.show().backend, BackendKind::Gpu);
    let epoch = prepared.show().epoch;
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(epoch, Duration::from_secs(10)));
    let (factory, gate) = gated_factory();
    engine.set_gpu_factory(factory);
    let first = engine.backend().gpu().cloned().expect("GPU backend");

    // Loss: the same poll recompiles for the CPU; the worker waits for the gate.
    first.simulate_loss();
    poll_until(&mut engine, "the CPU fallback", |e| {
        matches!(e.backend(), BackendState::Cpu { .. }) && show_backend(e) == Some(BackendKind::Cpu)
    });
    let BackendState::Cpu { reason } = engine.backend() else {
        unreachable!()
    };
    assert!(reason.contains("re-creating the GPU device"), "{reason}");
    assert!(matches!(
        engine.recovery().state(),
        RecoveryState::Retrying { .. }
    ));

    // The re-created device becomes the backend and the show is rebuilt for it.
    gate.send(true).unwrap();
    poll_until(&mut engine, "the GPU epoch on a new device", |e| {
        show_backend(e) == Some(BackendKind::Gpu)
    });
    let second = engine.backend().gpu().cloned().expect("GPU backend again");
    assert!(!Arc::ptr_eq(&first, &second), "a new device");
    assert!(!second.is_lost());
    assert_eq!(engine.recovery().recoveries(), 1);
    assert_eq!(*engine.recovery().state(), RecoveryState::Idle);
    assert!(engine.retry_gpu().is_err(), "nothing to retry on the GPU");

    // A failed re-creation: the CPU with the reason, until the operator retries.
    second.simulate_loss();
    poll_until(&mut engine, "the second CPU fallback", |e| {
        show_backend(e) == Some(BackendKind::Cpu)
    });
    gate.send(false).unwrap();
    poll_until(&mut engine, "exhausted re-creation", |e| {
        matches!(e.recovery().state(), RecoveryState::Exhausted { .. })
    });
    let BackendState::Cpu { reason } = engine.backend() else {
        panic!("still the CPU backend")
    };
    assert!(reason.contains("GPU re-creation failed"), "{reason}");
    assert!(reason.contains("engine.gpu_retry"), "{reason}");
    assert_eq!(show_backend(&engine), Some(BackendKind::Cpu));
    engine.retry_gpu().unwrap();
    gate.send(true).unwrap();
    poll_until(&mut engine, "the GPU after the operator retry", |e| {
        show_backend(e) == Some(BackendKind::Gpu)
    });
    assert_eq!(engine.recovery().recoveries(), 2);

    let report = engine.shutdown().unwrap();
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}

/// A served engine on a thread that publishes its current GPU device after every short run
/// slice, so the test can destroy the device in use (also after a re-creation).
struct Live {
    addr: SocketAddr,
    token: String,
    stop: Arc<AtomicBool>,
    device: Arc<Mutex<Option<Arc<GpuContext>>>>,
    join: Option<JoinHandle<RunReport>>,
}

impl Live {
    fn start(opts: BackendOptions, factory: DeviceFactory) -> Self {
        let device = Arc::new(Mutex::new(None));
        let published = Arc::clone(&device);
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("test-control".into())
            .spawn(move || {
                let b = Backend::start(&opts).expect("backend boots");
                b.set_gpu_factory(factory);
                *published.lock().unwrap() = b.gpu_context();
                let stop = b.stop_flag();
                tx.send((b.addr().unwrap(), b.token().unwrap(), Arc::clone(&stop)))
                    .unwrap();
                let mut b = b;
                while !stop.load(Ordering::Acquire) {
                    b.run(Some(Duration::from_millis(20)));
                    *published.lock().unwrap() = b.gpu_context();
                }
                b.shutdown().expect("clean shutdown")
            })
            .unwrap();
        let (addr, token, stop) = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("backend started");
        Self {
            addr,
            token,
            stop,
            device,
            join: Some(join),
        }
    }

    /// The GPU device in use (`None` on the CPU backend).
    fn device(&self) -> Option<Arc<GpuContext>> {
        self.device.lock().unwrap().clone()
    }

    fn stop(mut self) -> RunReport {
        self.stop.store(true, Ordering::Release);
        self.join.take().unwrap().join().expect("control thread")
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

async fn backend_status(c: &mut Client) -> Value {
    c.ok("sys.status", json!({})).await["backend"].clone()
}

/// Waits until `sys.status` reports a backend for which `want` holds.
async fn backend_until(c: &mut Client, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let b = backend_status(c).await;
        if want(&b) {
            return b;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}: {b}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn diagnostics_of(c: &mut Client, graph: &str) -> Vec<Value> {
    let r = c.ok("graph.diagnostics", json!({ "graph": graph })).await;
    r["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["diagnostic"].clone())
        .collect()
}

/// Destroys the device in use and waits for the CPU fallback (master black: the shader node
/// is GPU-only).
async fn lose_device(live: &Live, c: &mut Client) {
    let ctx = live.device().expect("a GPU device to lose");
    ctx.simulate_loss();
    backend_until(c, "the CPU fallback", |b| b["kind"] == "cpu").await;
    c.pixels_until(|p| all_pixels(p, [false, false, false]))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn served_engine_returns_to_the_gpu_after_a_device_loss() {
    if fresh_gpu_or_skip("served_engine_returns_to_the_gpu_after_a_device_loss").is_none() {
        return;
    }
    let home = TempDir::new("gpu-recover-served");
    let red = solid(0.5, 0.0, 0.0);
    let project = live_project(home.path(), &red);
    let file = project.join("shaders/live.wgsl");
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = GpuMode::Require;
    opts.engine.play = true;
    opts.engine.gpu_recovery = fast_policy();
    let (factory, gate) = gated_factory();
    let live = Live::start(opts, factory);
    let mut c = Client::connect(live.addr, &live.token).await;
    assert_eq!(backend_status(&mut c).await["kind"], "gpu");
    c.ok(
        "stream.open",
        json!({"kind": "pixels", "rate_hz": 30, "params": {"format": "rgb8"}}),
    )
    .await;
    c.pixels_until(|p| all_pixels(p, [true, false, false]))
        .await;

    // 1. Loss → CPU (black) → automatic re-creation → GPU on a new device (lit again).
    let first = live.device().unwrap();
    lose_device(&live, &mut c).await;
    let cpu = backend_status(&mut c).await;
    assert!(
        cpu["reason"]
            .as_str()
            .unwrap()
            .contains("re-creating the GPU device"),
        "{cpu}"
    );
    gate.send(true).unwrap();
    backend_until(&mut c, "the GPU again", |b| b["kind"] == "gpu").await;
    c.pixels_until(|p| all_pixels(p, [true, false, false]))
        .await;
    let second = live.device().unwrap();
    assert!(!Arc::ptr_eq(&first, &second), "a new device");
    assert!(
        !diagnostics_of(&mut c, G_PLAYED)
            .await
            .iter()
            .any(|d| d["code"] == "W0704"),
        "no shader was armed on the lost device"
    );
    // The new device's epoch arms the shader (the boot epoch is installed before the shader
    // guard runs); it is trusted once it ran long enough on the GPU (M1c-B1 §7.2), so the next
    // loss does not make it suspect.
    tokio::time::sleep(lux_engine::shader_guard::TRUST_AFTER + Duration::from_millis(1500)).await;

    // 2. A failed re-creation stays on the CPU with the reason until `engine.gpu_retry`.
    lose_device(&live, &mut c).await;
    gate.send(false).unwrap();
    let failed = backend_until(&mut c, "the failure reason", |b| {
        b["reason"]
            .as_str()
            .is_some_and(|r| r.contains("GPU re-creation failed"))
    })
    .await;
    assert_eq!(failed["kind"], "cpu", "{failed}");
    let r = c.ok("engine.gpu_retry", json!({})).await;
    assert_eq!(r["started"], true, "{r}");
    gate.send(true).unwrap();
    backend_until(&mut c, "the GPU after the retry", |b| b["kind"] == "gpu").await;
    c.pixels_until(|p| all_pixels(p, [true, false, false]))
        .await;
    let r = c.ok("engine.gpu_retry", json!({})).await;
    assert_eq!(r["started"], false, "already on the GPU: {r}");

    // 3. A shader introduced just before the loss is suspect after the re-creation: black with
    //    W0704 at its node until `shader.enable`.
    let magenta = solid(0.5, 0.0, 0.5);
    std::fs::write(&file, &magenta).unwrap();
    c.pixels_until(|p| all_pixels(p, [true, false, true])).await;
    lose_device(&live, &mut c).await;
    gate.send(true).unwrap();
    backend_until(&mut c, "the GPU after the suspect loss", |b| {
        b["kind"] == "gpu"
    })
    .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let suspect = loop {
        let d = diagnostics_of(&mut c, G_PLAYED).await;
        if let Some(w) = d.into_iter().find(|d| d["code"] == "W0704") {
            break w;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "suspect never reported"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(
        suspect["target"],
        format!("/graphs/{G_PLAYED}/nodes/{N_PLAYED}"),
        "{suspect}"
    );
    c.pixels_until(|p| all_pixels(p, [false, false, false]))
        .await;
    let r = c
        .ok("shader.enable", json!({ "ty": shader_type_ref(&magenta) }))
        .await;
    assert_eq!(r["was_suspect"], true, "{r}");
    c.pixels_until(|p| all_pixels(p, [true, false, true])).await;

    drop(c);
    drop(gate);
    let report = live.stop();
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}

/// [`live_project`] with `gen.fire → output` as the played graph: the fire pass's per-pixel
/// heat lives on the device.
fn fire_project(dir: &Path) -> PathBuf {
    let p = live_project(dir, &solid(0.0, 0.0, 0.0));
    let (fire, out) = ("01JSV000000000000000ND0008", "01JSV000000000000000ND0009");
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": G_PLAYED,
        "name": "Fire",
        "nodes": {
            fire: { "id": fire, "ty": "lux.gen.fire@1",
                    "params": { "sparking": 0.9, "rate": 150.0, "wind": 0.3 },
                    "pos": [0.0, 0.0] },
            out: { "id": out, "ty": "lux.struct.graph_output@1", "pos": [200.0, 0.0] }
        },
        "edges": { "01JSV000000000000000ED0001": {
            "id": "01JSV000000000000000ED0001",
            "from": { "node": fire, "port": { "Out": "out" } },
            "to": { "node": out, "port": { "In": "in" } } } },
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join(format!("content/graphs/{G_PLAYED}.json")),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    p
}

/// A played `gen.fire` graph (a node pass over per-pixel heat on the device, master readback
/// every tick) survives repeated device losses taken while Render runs: each loss falls back to
/// the CPU and the re-created device runs the fire on the GPU again. `simulate_loss` destroys
/// the device from this thread while Render copies mapped readback views, so this also pins
/// the mapped-view gate (`destroy` must never meet an open view).
#[test]
fn fire_show_recovers_from_repeated_device_loss() {
    if fresh_gpu_or_skip("fire_show_recovers_from_repeated_device_loss").is_none() {
        return;
    }
    let home = TempDir::new("gpu-recover-fire");
    let project = fire_project(home.path());
    let mut opts = EngineOptions::new(&project);
    opts.play = true;
    opts.threads = 2;
    opts.gpu = GpuMode::Require;
    opts.gpu_recovery = fast_policy();
    let prepared = prepare(&opts).unwrap();
    assert_eq!(prepared.show().backend, BackendKind::Gpu);
    assert!(
        !prepared
            .show()
            .diagnostics
            .iter()
            .any(|d| d.code.contains("GPU-FALLBACK")),
        "fire runs on the GPU: {:?}",
        prepared.show().diagnostics
    );
    let epoch = prepared.show().epoch;
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(epoch, Duration::from_secs(10)));
    let (factory, gate) = gated_factory();
    engine.set_gpu_factory(factory);

    let mut device = engine.backend().gpu().cloned().expect("GPU backend");
    for round in 1..=3 {
        // Let Render run (and read back) on this device for a while first.
        std::thread::sleep(Duration::from_millis(150));
        device.simulate_loss();
        poll_until(&mut engine, "the CPU fallback", |e| {
            show_backend(e) == Some(BackendKind::Cpu)
        });
        gate.send(true).unwrap();
        poll_until(&mut engine, "the fire on a new device", |e| {
            show_backend(e) == Some(BackendKind::Gpu)
        });
        let next = engine.backend().gpu().cloned().expect("GPU backend again");
        assert!(!Arc::ptr_eq(&device, &next), "round {round}: a new device");
        assert!(!next.is_lost());
        assert_eq!(engine.recovery().recoveries(), round);
        device = next;
    }

    let report = engine.shutdown().unwrap();
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}
