//! M1d end-to-end GPU tests (M1d-interfaces §9, M1-plan §3.4 exit criteria): a project renders
//! identically (to f16 precision) on the CPU and the GPU backend through the engine's real
//! Render tick, and the GPU path survives recompiles and a device loss.
//!
//! The CPU backend is the reference. GPU tests need an adapter: CI installs lavapipe
//! (`mesa-vulkan-drivers`) and sets `LUX_REQUIRE_GPU=1`, so they run on ubuntu; elsewhere they
//! skip with a loud `GPU TEST SKIPPED` banner (never a silent pass).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Capture, TempDir, copy_dir, demo_project, example_dir, golden_project};
use lux_core::rt::{ControlEvent, SourceTag};
use lux_engine::gpu_show::{GpuInstance, Latency};
use lux_engine::{EngineOptions, Offline, Prepared, prepare};
use lux_graph::caps::BackendKind;
use lux_model::ParamPath;
use lux_render::gpu::GpuContext;
use lux_render::gpu::testenv::{fresh_gpu_or_skip, gpu_or_skip};
use serde_json::json;

/// Frames compared per project.
const FRAMES: usize = 48;

/// GPU frames are stored as f16 (relative precision 2⁻¹¹ per materialization; a kernel output,
/// the mixer accumulator and the epilogue each round once): 2e-3 relative per stage plus an
/// absolute floor for values near zero.
fn tolerance(cpu: f32) -> f32 {
    4.0e-3 * cpu.abs().max(1.0)
}

/// Prepares `project` (playing) on the CPU, or on `gpu` with frame-exact (synchronous)
/// downloads.
fn prepared(project: &Path, gpu: Option<&Arc<GpuContext>>) -> Prepared {
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    let mut p = prepare(&opts).unwrap();
    assert_eq!(p.counts().0, 0, "project has errors");
    if let Some(ctx) = gpu {
        // Recompile the same document for the GPU from a clean mirror (nothing was published).
        p.compiler.reset();
        p.compiler
            .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
        p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    }
    p
}

/// Renders `frames` frames and returns every master frame as RGBWA rows.
fn render(
    p: Prepared,
    frames: usize,
    mut each: impl FnMut(&mut Offline, usize),
) -> Vec<Vec<[f32; 5]>> {
    let (mut off, _reader) = Offline::new(p, 2).unwrap();
    let mut out = Vec::with_capacity(frames);
    for i in 0..frames {
        each(&mut off, i);
        off.step();
        let m = off.master().expect("master frame");
        out.push(
            (0..m.r.len())
                .map(|k| [m.r[k], m.g[k], m.b[k], m.w[k], m.a[k]])
                .collect(),
        );
    }
    assert_eq!(off.node_faults(), 0);
    out
}

/// Asserts GPU == CPU within [`tolerance`] on every pixel and plane of every frame; returns
/// the largest difference seen.
fn assert_parity(name: &str, cpu: &[Vec<[f32; 5]>], gpu: &[Vec<[f32; 5]>]) -> f32 {
    assert_eq!(cpu.len(), gpu.len());
    let mut worst = 0.0f32;
    let mut lit = 0usize;
    for (f, (c, g)) in cpu.iter().zip(gpu).enumerate() {
        assert_eq!(c.len(), g.len(), "{name}: frame {f} pixel count");
        for (p, (a, b)) in c.iter().zip(g).enumerate() {
            for k in 0..5 {
                let d = (a[k] - b[k]).abs();
                worst = worst.max(d);
                assert!(
                    d <= tolerance(a[k]),
                    "{name}: frame {f} pixel {p} plane {k}: cpu {} gpu {} (|Δ| = {d})",
                    a[k],
                    b[k]
                );
            }
            if a[..4].iter().any(|v| *v > 1.0e-3) {
                lit += 1;
            }
        }
    }
    assert!(lit > 0, "{name}: the comparison is vacuous (all black)");
    eprintln!(
        "{name}: GPU == CPU over {} frames, worst |Δ| = {worst:e}",
        cpu.len()
    );
    worst
}

/// Rewrites graph 1 of the demo copy as a pure kernel chain (noise → brightness, gradient
/// unused output removed by DCE) so every instance runs its pixel work on the GPU.
fn kernel_project(dir: &Path) -> PathBuf {
    let p = dir.join("kernels");
    copy_dir(&example_dir(), &p);
    let g = |n: &str| format!("01JFG000000000000000ND000{n}");
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": "GPU kernels",
        "nodes": {
            g("1"): { "id": g("1"), "ty": "lux.gen.rainbow@1",
                      "params": { "mode": "x", "spread": 1.0, "speed": 0.25, "intensity": 0.9 },
                      "pos": [0, 0] },
            g("2"): { "id": g("2"), "ty": "lux.fx.brightness@1", "params": {}, "pos": [200, 0] },
            g("4"): { "id": g("4"), "ty": "lux.struct.graph_output@1", "pos": [400, 0] }
        },
        "edges": {
            "01JFG000000000000000ED0001": {
                "id": "01JFG000000000000000ED0001",
                "from": { "node": g("1"), "port": { "Out": "out" } },
                "to": { "node": g("2"), "port": { "In": "in" } }
            },
            "01JFG000000000000000ED0002": {
                "id": "01JFG000000000000000ED0002",
                "from": { "node": g("2"), "port": { "Out": "out" } },
                "to": { "node": g("4"), "port": { "In": "in" } }
            }
        },
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    p
}

/// A project whose graphs are all kernels renders identically on both backends, frame by
/// frame, through the engine's Render tick (graphs → mixer → epilogue on the GPU, one submit).
#[test]
fn kernel_project_renders_identically_on_cpu_and_gpu() {
    let Some(ctx) = gpu_or_skip("kernel_project_renders_identically_on_cpu_and_gpu") else {
        return;
    };
    let dir = TempDir::new("gpu-kernels");
    let project = kernel_project(dir.path());
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(
        gpu.show().backend,
        BackendKind::Gpu,
        "{:?}",
        gpu.show().diagnostics
    );
    let g = gpu.swap.gpu.as_ref().expect("GPU half");
    assert_eq!(
        g.gpu_instances(),
        g.instances().len(),
        "every instance must run its kernels on the GPU: {:?}",
        gpu.show().diagnostics
    );
    let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
    let gpu = render(gpu, FRAMES, |_, _| {});
    assert_parity("kernel project", &cpu, &gpu);
}

/// The shipped demo (rainbow/chase blend, sparkle with a selection mask): kernels on the GPU,
/// the built-in blend graph through CPU evaluation + upload, mixed on the GPU.
#[test]
fn demo_project_renders_identically_on_cpu_and_gpu() {
    let Some(ctx) = gpu_or_skip("demo_project_renders_identically_on_cpu_and_gpu") else {
        return;
    };
    let cap = Capture::start();
    let dir = TempDir::new("gpu-demo");
    let project = demo_project(dir.path(), cap.ports);
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(
        gpu.show().backend,
        BackendKind::Gpu,
        "{:?}",
        gpu.show().diagnostics
    );
    let g = gpu.swap.gpu.as_ref().expect("GPU half");
    assert!(g.gpu_instances() >= 1, "{:?}", gpu.show().diagnostics);
    // Every CPU fallback is reported, never silent.
    let fallbacks = gpu
        .show()
        .diagnostics
        .iter()
        .filter(|d| d.code == lux_engine::gpu_show::codes::GPU_FALLBACK)
        .count();
    let uploads = g
        .instances()
        .iter()
        .filter(|i| matches!(i, GpuInstance::Upload))
        .count();
    assert_eq!(fallbacks, uploads);
    let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
    let gpu = render(gpu, FRAMES, |_, _| {});
    drop(cap);
    assert_parity("demo project", &cpu, &gpu);
}

/// The M0 two-track golden project (solid colours, selection) on the GPU.
#[test]
fn golden_project_renders_identically_on_cpu_and_gpu() {
    let Some(ctx) = gpu_or_skip("golden_project_renders_identically_on_cpu_and_gpu") else {
        return;
    };
    let cap = Capture::start();
    let dir = TempDir::new("gpu-golden");
    let project = golden_project(dir.path(), cap.ports, false);
    let cpu = render(prepared(&project, None), 8, |_, _| {});
    let gpu = render(prepared(&project, Some(&ctx)), 8, |_, _| {});
    drop(cap);
    assert_parity("golden project", &cpu, &gpu);
}

/// Live values (master intensity, track opacity) reach the GPU uniforms through the same
/// slots as on the CPU, every frame, without a recompile.
#[test]
fn live_values_match_on_cpu_and_gpu() {
    let Some(ctx) = gpu_or_skip("live_values_match_on_cpu_and_gpu") else {
        return;
    };
    let dir = TempDir::new("gpu-live");
    let project = kernel_project(dir.path());
    let drive = |off: &mut Offline, i: usize| {
        let show = Arc::clone(off.show());
        let slot = |p: &str| show.params.slot(&ParamPath::new(p).unwrap()).unwrap();
        let v = (i % 12) as f32 / 11.0;
        off.send(ControlEvent::SetSlot {
            slot: slot("/master/intensity"),
            value: [0.3 + 0.7 * v, 0.0, 0.0, 0.0],
            smoothing_ms: 0.0,
            source: SourceTag::Script,
            epoch: show.epoch,
        })
        .unwrap();
        for inst in show.instances.iter() {
            off.send(ControlEvent::SetSlot {
                slot: slot(&format!("/tracks/{}/mixer/opacity", inst.track)),
                value: [1.0 - 0.5 * v, 0.0, 0.0, 0.0],
                smoothing_ms: 0.0,
                source: SourceTag::Ui,
                epoch: show.epoch,
            })
            .unwrap();
        }
    };
    let cpu = render(prepared(&project, None), 24, drive);
    let gpu = render(prepared(&project, Some(&ctx)), 24, drive);
    assert_parity("live values", &cpu, &gpu);
}

/// A device loss on Render: the GPU half holds its last good frame and records nothing (no
/// stall, no panic); the compiler then targets the CPU for good.
#[test]
fn device_loss_holds_the_last_frame_and_recompiles_for_the_cpu() {
    let Some(ctx) =
        fresh_gpu_or_skip("device_loss_holds_the_last_frame_and_recompiles_for_the_cpu")
    else {
        return;
    };
    let dir = TempDir::new("gpu-loss");
    let project = kernel_project(dir.path());
    let mut p = prepared(&project, Some(&ctx));
    assert_eq!(p.show().backend, BackendKind::Gpu);
    let compiler_doc = p.document.clone();
    let hz = p.render_hz;
    let mut compiler = std::mem::replace(
        &mut p.compiler,
        lux_engine::compile::ShowCompiler::new(
            lux_graph::NodeRegistry::builtin(),
            lux_ic::IcDb::builtin().unwrap(),
        ),
    );
    let (mut off, _reader) = Offline::new(p, 2).unwrap();
    for _ in 0..4 {
        off.step();
    }
    let before: Vec<f32> = off.master().unwrap().r.to_vec();
    assert!(before.iter().any(|v| *v > 1.0e-3));
    ctx.simulate_loss();
    for _ in 0..4 {
        off.step();
    }
    let stats = off.gpu_stats().expect("still the GPU epoch");
    assert!(stats.lost >= 4, "{stats:?}");
    assert_eq!(off.master().unwrap().r, &before[..], "held frame");
    // Control's recompile after the loss targets the CPU.
    let swap = compiler.compile(&compiler_doc, hz).unwrap();
    assert_eq!(swap.show.backend, BackendKind::Cpu);
    assert!(swap.gpu.is_none());
    assert_eq!(compiler.backend(), BackendKind::Cpu);
    off.send_swap(swap).unwrap();
    off.step();
    assert!(off.gpu_stats().is_none(), "the CPU epoch is live");
    assert!(off.master().unwrap().r.iter().any(|v| *v > 1.0e-3));
}
