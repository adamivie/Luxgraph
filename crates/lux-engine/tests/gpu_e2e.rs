//! M1d end-to-end GPU tests (M1d-interfaces §9, M1-plan §3.4 exit criteria): a project renders
//! identically (to f16 precision) on the CPU and the GPU backend through the engine's real
//! Render tick, and the GPU path survives recompiles and a device loss.
//!
//! The CPU backend is the reference. GPU tests need an adapter: CI installs lavapipe
//! (`mesa-vulkan-drivers`) and sets `LUX_REQUIRE_GPU=1`, so they run on ubuntu; elsewhere they
//! skip with a loud `GPU TEST SKIPPED` banner (never a silent pass).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Capture, TempDir, copy_dir, demo_project, example_dir, golden_project};
use gpu_parity::{assert_parity, catalogue_types, chain_project, parity_case, prepared, render};
use lux_core::rt::{ControlEvent, SourceTag};
use lux_engine::Offline;
use lux_engine::gpu_show::GpuInstance;
use lux_graph::caps::BackendKind;
use lux_model::ParamPath;
use lux_render::gpu::testenv::{fresh_gpu_or_skip, gpu_or_skip};
use serde_json::json;

/// Frames compared per project.
const FRAMES: usize = 48;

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

/// Graph 1 of the demo copy as a kernel feedback loop (02 §6.7): `rainbow → crossfade(a)`,
/// `feedback → crossfade(b)`, `crossfade → feedback`, `crossfade → output` (trails).
fn feedback_project(dir: &Path) -> PathBuf {
    let p = dir.join("feedback");
    copy_dir(&example_dir(), &p);
    let g = |n: &str| format!("01JFG000000000000000ND000{n}");
    let e = |n: &str| format!("01JFG000000000000000ED000{n}");
    let edge = |id: &str, from: &str, fp: &str, to: &str, tp: &str| {
        (
            e(id),
            json!({"id": e(id), "from": {"node": g(from), "port": {"Out": fp}},
                   "to": {"node": g(to), "port": {"In": tp}}}),
        )
    };
    let edges: serde_json::Map<String, serde_json::Value> = [
        edge("1", "1", "out", "2", "a"),
        edge("2", "3", "out", "2", "b"),
        edge("3", "2", "out", "3", "in"),
        edge("4", "2", "out", "4", "in"),
    ]
    .into_iter()
    .collect();
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": "GPU feedback",
        "nodes": {
            g("1"): { "id": g("1"), "ty": "lux.gen.rainbow@1",
                      "params": { "mode": "x", "spread": 1.0, "speed": 0.5, "intensity": 0.9 },
                      "pos": [0, 0] },
            g("2"): { "id": g("2"), "ty": "lux.comp.crossfade@1",
                      "params": { "mix": 0.75 }, "pos": [200, 0] },
            g("3"): { "id": g("3"), "ty": "lux.struct.feedback@1", "pos": [200, 100] },
            g("4"): { "id": g("4"), "ty": "lux.struct.graph_output@1", "pos": [400, 0] }
        },
        "edges": edges,
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    p
}

/// Id of the extra prop of [`feedback_remap_project`]: a short line inside the rig's bounds, so
/// adding or removing it changes the pixel count without moving any normalised position.
const EXTRA_PROP: &str = "01JFG000000000000000PR0003";

/// The extra prop as a document value.
fn extra_prop() -> lux_model::doc::stage::Prop {
    serde_json::from_value(json!({
        "id": EXTRA_PROP,
        "name": "Strip",
        "model": { "type": "Line", "nodes": 40, "length_m": 1.0 },
        "transform": { "translation": [1.0, 2.0, 0.0] },
        "color_model": "Rgb"
    }))
    .unwrap()
}

/// [`feedback_project`] with only the feedback track in the mixer (the master frame is the
/// feedback loop through the mixer epilogue, nothing else), and with `extra` the
/// [`extra_prop`] first in the emitter order (so every other pixel sits behind it).
fn feedback_remap_project(dir: &Path, extra: bool) -> PathBuf {
    let p = feedback_project(dir);
    let mixer = json!({
        "schema": "luxgraph/mixer@1.0.0",
        "tracks": {
            "01JFG000000000000000TR0001": {
                "id": "01JFG000000000000000TR0001",
                "name": "Feedback trails",
                "color": [255, 140, 0],
                "mixer": { "opacity": 1.0, "intensity": 1.0, "blend": "Add" },
                "fixed_clip": { "clip": "01JFG000000000000000CP0001",
                                "graph": "01JFG000000000000000GR0001" }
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
    if extra {
        let props_path = p.join("stage/props.json");
        let mut props: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&props_path).unwrap()).unwrap();
        props["props"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(extra_prop()).unwrap());
        std::fs::write(&props_path, serde_json::to_string_pretty(&props).unwrap()).unwrap();
        let stage_path = p.join("stage/stage.json");
        let mut stage: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&stage_path).unwrap()).unwrap();
        stage["emitter_order"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!({ "Prop": EXTRA_PROP }));
        std::fs::write(&stage_path, serde_json::to_string_pretty(&stage).unwrap()).unwrap();
    }
    p
}

/// M1c-C1 §10.3 / 02 §8.5: a stage topology change (pixel remap) carries per-pixel history (a
/// feedback loop's, `gen.fire`'s heat) to the pixels' new indices on both backends. Renders `project` unedited on the CPU
/// (the reference), and with `edit` applied before frame `FRAMES / 2` on the CPU and on the
/// GPU. Every pixel that survives the edit must continue its *own* history: from the swap on
/// it equals the reference at its old index (positions are unchanged, so its input is too).
/// Pixels the edit added start from the initial value (transparent black) on both backends,
/// and the GPU matches the CPU frame by frame. Returns `(survivors, new pixels)`.
fn assert_history_follows_remap(
    name: &str,
    ctx: &Arc<lux_render::gpu::GpuContext>,
    project: &Path,
    edit: &dyn Fn(&mut lux_model::Document),
) -> (usize, usize) {
    use std::cell::RefCell;
    let gpu = prepared(project, Some(ctx));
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
        "the instance must run on the GPU: {:?}",
        gpu.show().diagnostics
    );
    let remap: RefCell<Option<Arc<lux_stage::PixelRemap>>> = RefCell::new(None);
    let at = FRAMES / 2;
    let reference = render(prepared(project, None), FRAMES, |_, _| {});
    let cpu = render_with_edit(prepared(project, None), FRAMES, at, edit, None, &|s| {
        let r = s
            .pixel_remap
            .as_ref()
            .expect("a topology change remaps the per-pixel history");
        *remap.borrow_mut() = Some(Arc::clone(&r.remap));
    });
    let gpu = render_with_edit(gpu, FRAMES, at, edit, None, &|s| {
        assert!(s.pixel_remap.is_some(), "a topology change remaps");
        let g = s.gpu.as_ref().expect("GPU half");
        let (gathers, pending) = g.gathers();
        assert!(gathers > 0, "the GPU per-pixel history must be gathered");
        assert!(pending);
    });
    let remap = remap.into_inner().expect("remap seen");
    let n = remap.new_to_old.len();
    let survivors = remap
        .new_to_old
        .iter()
        .filter(|&&o| o != lux_stage::NO_SOURCE)
        .count();
    for k in at..FRAMES {
        assert_eq!(cpu[k].len(), n, "{name}: frame {k} pixel count");
        for (i, &o) in remap.new_to_old.iter().enumerate() {
            if o == lux_stage::NO_SOURCE {
                continue;
            }
            for p in 0..5 {
                let (got, want) = (cpu[k][i][p], reference[k][o as usize][p]);
                assert!(
                    (got - want).abs() <= 1.0e-6,
                    "{name}: CPU frame {k} pixel {i} (was {o}) plane {p}: {got} != {want}: \
                     the per-pixel history did not follow its pixel"
                );
            }
        }
    }
    // The history at the swap is far from a cold start (the comparison above is not vacuous).
    let lit = |f: &[[f32; 5]]| f.iter().map(|p| p[0] + p[1] + p[2]).sum::<f32>();
    assert!(lit(&cpu[at]) > 0.0);
    assert_parity(name, &cpu, &gpu);
    (survivors, n - survivors)
}

/// An emitter reorder moves every pixel (same count): the feedback history follows.
#[test]
fn feedback_history_follows_an_emitter_reorder() {
    let Some(ctx) = gpu_or_skip("feedback_history_follows_an_emitter_reorder") else {
        return;
    };
    let dir = TempDir::new("gpu-feedback-reorder");
    let project = feedback_remap_project(dir.path(), false);
    let edit = |doc: &mut lux_model::Document| {
        let mut order = lux_stage::effective_emitter_order(&doc.stage);
        order.reverse();
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let (kept, added) = assert_history_follows_remap("feedback reorder", &ctx, &project, &edit);
    assert!(kept > 0);
    assert_eq!(added, 0);
}

/// A prop added in front of the others: the pixel count grows, every surviving pixel moves
/// back, the new pixels start black.
#[test]
fn feedback_history_follows_a_prop_added_in_front() {
    use lux_model::doc::stage::EmitterId;
    let Some(ctx) = gpu_or_skip("feedback_history_follows_a_prop_added_in_front") else {
        return;
    };
    let dir = TempDir::new("gpu-feedback-add");
    let project = feedback_remap_project(dir.path(), false);
    let edit = |doc: &mut lux_model::Document| {
        let prop = extra_prop();
        let id = prop.id;
        doc.stage.props.insert(id, prop);
        let mut order = lux_stage::effective_emitter_order(&doc.stage);
        order.retain(|e| *e != EmitterId::Prop(id));
        order.insert(0, EmitterId::Prop(id));
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let (kept, added) = assert_history_follows_remap("feedback add", &ctx, &project, &edit);
    assert!(kept > 0);
    assert_eq!(added, 40);
}

/// The first prop removed: the pixel count shrinks and every surviving pixel moves forward.
#[test]
fn feedback_history_follows_a_prop_removal() {
    use lux_model::doc::stage::EmitterId;
    let Some(ctx) = gpu_or_skip("feedback_history_follows_a_prop_removal") else {
        return;
    };
    let dir = TempDir::new("gpu-feedback-remove");
    let project = feedback_remap_project(dir.path(), true);
    let edit = |doc: &mut lux_model::Document| {
        let id: lux_core::id::PropId = EXTRA_PROP.parse().unwrap();
        doc.stage.props.remove(&id);
        let order: Vec<EmitterId> = doc
            .stage
            .emitter_order
            .iter()
            .copied()
            .filter(|e| *e != EmitterId::Prop(id))
            .collect();
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let (kept, added) = assert_history_follows_remap("feedback remove", &ctx, &project, &edit);
    assert!(kept > 0);
    assert_eq!(added, 0);
}

/// Feedback instances run on the GPU (02-16), not through the CPU fallback, and match the CPU
/// frame by frame (the loop accumulates over many ticks, so a one-tick slip would show).
#[test]
fn feedback_runs_on_the_gpu_identically_to_the_cpu() {
    let Some(ctx) = gpu_or_skip("feedback_runs_on_the_gpu_identically_to_the_cpu") else {
        return;
    };
    let dir = TempDir::new("gpu-feedback");
    let project = feedback_project(dir.path());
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
        "the feedback instance must run on the GPU: {:?}",
        gpu.show().diagnostics
    );
    let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
    let gpu = render(gpu, FRAMES, |_, _| {});
    assert_parity("feedback project", &cpu, &gpu);
}

/// A project whose graphs are all kernels renders identically on both backends, frame by
/// frame, through the engine's Render tick (graphs → mixer → epilogue on the GPU, one submit).
/// M1c-C1 §3.8: a recompile that keeps the feedback pair's state key (here a param edit
/// compiled as a full recompile, so the GPU half is rebuilt) keeps the GPU loop's history,
/// exactly as the CPU `StateStore` keeps it: the GPU matches the CPU frame by frame across
/// the swap. Before the carry-over the new GPU half started its trails from black.
#[test]
fn feedback_history_survives_a_param_recompile() {
    let Some(ctx) = gpu_or_skip("feedback_history_survives_a_param_recompile") else {
        return;
    };
    let dir = TempDir::new("gpu-feedback-recompile");
    let project = feedback_project(dir.path());
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(gpu.show().backend, BackendKind::Gpu);
    let graph: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let node: lux_core::id::NodeId = "01JFG000000000000000ND0002".parse().unwrap();
    let edit = move |doc: &mut lux_model::Document| {
        let g = Arc::make_mut(doc.graphs.get_mut(&graph).unwrap());
        let n = g.nodes.get_mut(&node).unwrap();
        n.params.insert(
            lux_model::doc::graph::ParamKey("mix".into()),
            lux_model::doc::graph::ParamValue(json!(0.7)),
        );
    };
    let check = |s: &lux_engine::show::ShowSwap| {
        assert!(s.gpu.is_some(), "the recompile rebuilds the GPU half");
        assert!(s.pixel_remap.is_none());
    };
    let at = FRAMES / 2;
    let cpu = render_with_edit(prepared(&project, None), FRAMES, at, &edit, None, &|_| {});
    let gpu = render_with_edit(gpu, FRAMES, at, &edit, None, &check);
    // The loop holds history at the swap: the first frame after it is far from a cold start.
    let lit = |f: &[[f32; 5]]| f.iter().map(|p| p[0] + p[1] + p[2]).sum::<f32>();
    assert!(lit(&gpu[at]) > 0.0);
    assert_parity("feedback across a recompile", &cpu, &gpu);
}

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
/// the built-in blend as a GPU `BlendPass` (M1c-B1 §4.6), mixed on the GPU: no graph falls
/// back to the CPU.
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
    assert_eq!(uploads, 0, "{:?}", gpu.show().diagnostics);
    let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
    let gpu = render(gpu, FRAMES, |_, _| {});
    drop(cap);
    assert_parity("demo project", &cpu, &gpu);
}

/// GPU/CPU parity over the node catalogue (02-24): every built-in node type whose first
/// output is a pixel value renders the same on both backends through the engine, alone
/// (unfused, one kernel per node) and inside a fused chain `rainbow → T → brightness`. Kernel
/// nodes must actually run on the GPU (a silent CPU fallback would make parity vacuous); the
/// types that fall back must say so with `I01-GPU-FALLBACK`.
#[test]
fn catalogue_nodes_render_identically_on_cpu_and_gpu_fused_and_unfused() {
    use lux_graph::fusion::FusionMode;
    let Some(ctx) = gpu_or_skip("catalogue_nodes_render_identically_on_cpu_and_gpu") else {
        return;
    };
    let types = catalogue_types();
    let dir = TempDir::new("gpu-catalogue");
    let mut on_gpu = Vec::new();
    let mut fell_back = Vec::new();
    for (k, ty) in types.iter().enumerate() {
        let cases = [
            (FusionMode::Off, vec![*ty]),
            (FusionMode::On, vec![*ty]),
            (
                FusionMode::On,
                vec!["lux.gen.rainbow@1", *ty, "lux.fx.brightness@1"],
            ),
        ];
        for (c, (fusion, chain)) in cases.iter().enumerate() {
            let name = format!("{ty} {fusion:?} {chain:?}");
            let project = chain_project(dir.path(), &format!("t{k}c{c}"), chain, &|_| json!({}));
            if parity_case(&ctx, &name, &project, *fusion, 12) {
                on_gpu.push(name);
            } else {
                fell_back.push(name);
            }
        }
    }
    eprintln!(
        "catalogue parity: {} cases with graph 1 on GPU kernels, {} via CPU fallback: {fell_back:?}",
        on_gpu.len(),
        fell_back.len()
    );
    assert!(
        on_gpu.len() >= fell_back.len(),
        "most catalogue cases must run kernels on the GPU; fell back: {fell_back:?}"
    );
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
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(
        gpu.show().backend,
        BackendKind::Gpu,
        "{:?}",
        gpu.show().diagnostics
    );
    assert!(
        gpu.swap
            .gpu
            .as_ref()
            .is_some_and(|g| g.gpu_instances() >= 1),
        "golden project must run kernels on the GPU: {:?}",
        gpu.show().diagnostics
    );
    let gpu = render(gpu, 8, |_, _| {});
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
        for track in show.instances.iter().filter_map(|i| i.track) {
            off.send(ControlEvent::SetSlot {
                slot: slot(&format!("/tracks/{track}/mixer/opacity")),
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
    // Every synchronous tick presents its own download: no held frame is flagged.
    let held = |off: &Offline| {
        off.last_stats()
            .expect("frame stats")
            .flags
            .contains(lux_core::rt::FrameFlags::GPU_HELD)
    };
    assert!(!held(&off), "a fresh GPU frame is not flagged held");
    ctx.simulate_loss();
    for _ in 0..4 {
        off.step();
    }
    let stats = off.gpu_stats().expect("still the GPU epoch");
    assert!(stats.lost >= 4, "{stats:?}");
    // The held frame is flagged (`lux-engine bench` counts these).
    assert!(held(&off), "a held GPU frame is flagged GPU_HELD");
    assert_eq!(off.master().unwrap().r, &before[..], "held frame");
    // Control's recompile after the loss targets the CPU.
    let swap = compiler.compile(&compiler_doc, hz).unwrap();
    assert_eq!(swap.show.backend, BackendKind::Cpu);
    assert!(swap.gpu.is_none());
    assert_eq!(compiler.backend(), BackendKind::Cpu);
    off.send_swap(swap).unwrap();
    off.step();
    assert!(off.gpu_stats().is_none(), "the CPU epoch is live");
    assert!(!held(&off), "CPU frames are never flagged GPU_HELD");
    assert!(off.master().unwrap().r.iter().any(|v| *v > 1.0e-3));
}

/// Takes the compiler out of `p` (Offline consumes the rest) so the test can compile edits
/// while it renders, the way the Compiler thread does.
fn split(p: &mut lux_engine::Prepared) -> lux_engine::compile::ShowCompiler {
    let spare = lux_engine::compile::ShowCompiler::new(
        lux_graph::registry::NodeRegistry::builtin(),
        lux_ic::IcDb::builtin().unwrap(),
    );
    std::mem::replace(&mut p.compiler, spare)
}

/// Renders `frames` frames; before frame `at` the document is edited by `edit` and compiled
/// with `dirty` (the geometry fast path when it qualifies), and the swap is sent to Render.
/// `check` sees the swap before it is sent.
fn render_with_edit(
    mut p: lux_engine::Prepared,
    frames: usize,
    at: usize,
    edit: &dyn Fn(&mut lux_model::Document),
    dirty: Option<&lux_model::DirtySet>,
    check: &dyn Fn(&lux_engine::show::ShowSwap),
) -> Vec<Vec<[f32; 5]>> {
    let mut compiler = split(&mut p);
    let mut doc = p.document.clone();
    let hz = p.render_hz;
    let mut swap = None;
    let out = render(p, frames, |off, i| {
        if i == at {
            edit(&mut doc);
            let cancel = std::sync::atomic::AtomicBool::new(false);
            let s = compiler
                .compile_dirty(&doc, hz, None, dirty, &cancel)
                .unwrap();
            check(&s);
            off.send_swap(s).unwrap();
            swap = Some(());
        }
    });
    assert!(swap.is_some());
    out
}

/// M1e geometry fast path on the GPU backend (row 03-10): a geometry-only stage edit keeps the
/// epoch and its GPU half; StageGpu rewrites header/positions/emitter ranges in place, so the
/// position-dependent kernels (rainbow along x) render the moved rig exactly like the CPU.
#[test]
fn geometry_edit_on_gpu_keeps_the_gpu_half_and_matches_cpu() {
    use lux_model::doc::stage::EmitterId;
    use lux_model::{DirtyClass, DirtySet};
    let Some(ctx) = gpu_or_skip("geometry_edit_on_gpu_keeps_the_gpu_half_and_matches_cpu") else {
        return;
    };
    let dir = TempDir::new("gpu-geom");
    let project = kernel_project(dir.path());
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(gpu.show().backend, BackendKind::Gpu);
    let id = *gpu.document.stage.props.keys().next().unwrap();
    let edit = move |doc: &mut lux_model::Document| {
        let t = &mut doc.stage.props.get_mut(&id).unwrap().transform.translation;
        t[0] += 1.5;
        t[1] -= 0.5;
    };
    let mut dirty = DirtySet::new();
    dirty.classes = DirtyClass::STAGE;
    dirty.props.insert(id);
    dirty.stage.geometry.insert(EmitterId::Prop(id));
    let check = |s: &lux_engine::show::ShowSwap| {
        assert!(
            s.geometry_only,
            "the geometry fast path must hold on the GPU backend"
        );
        assert!(s.gpu.is_none(), "the running GPU half is kept");
        assert_eq!(s.show.backend, BackendKind::Gpu);
    };
    let at = FRAMES / 2;
    let cpu = render_with_edit(
        prepared(&project, None),
        FRAMES,
        at,
        &edit,
        Some(&dirty),
        &|s| {
            assert!(s.geometry_only);
        },
    );
    let gpu = render_with_edit(gpu, FRAMES, at, &edit, Some(&dirty), &check);
    // The edit is visible (positions feed the effect), and the GPU follows it frame-exactly.
    let moved = (0..cpu[at].len()).any(|p| (cpu[at][p][0] - cpu[at - 1][p][0]).abs() > 1e-2);
    assert!(moved, "the geometry edit must change the rendered frame");
    assert_parity("geometry edit", &cpu, &gpu);
}

/// M1e PixelRemap on the GPU backend: an emitter reorder changes the topology, so per-pixel
/// kernel state (sparkle) must follow its pixels. The GPU half gathers its state buffers from
/// the previous epoch's on its first tick (`StateGather`), exactly when the CPU gathers.
#[test]
fn emitter_reorder_on_gpu_remaps_per_pixel_state_like_cpu() {
    let Some(ctx) = gpu_or_skip("emitter_reorder_on_gpu_remaps_per_pixel_state_like_cpu") else {
        return;
    };
    let cap = Capture::start();
    let dir = TempDir::new("gpu-remap");
    let project = demo_project(dir.path(), cap.ports);
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(gpu.show().backend, BackendKind::Gpu);
    let edit = |doc: &mut lux_model::Document| {
        let mut order = lux_stage::effective_emitter_order(&doc.stage);
        order.reverse();
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let check = |s: &lux_engine::show::ShowSwap| {
        assert!(s.pixel_remap.is_some(), "a topology change remaps");
        let g = s.gpu.as_ref().expect("GPU half");
        let (gathers, pending) = g.gathers();
        assert!(gathers > 0, "per-pixel GPU state must be gathered");
        assert!(pending);
    };
    let at = FRAMES / 2;
    let cpu = render_with_edit(prepared(&project, None), FRAMES, at, &edit, None, &|s| {
        assert!(s.pixel_remap.is_some());
    });
    let gpu = render_with_edit(gpu, FRAMES, at, &edit, None, &check);
    drop(cap);
    assert_parity("emitter reorder", &cpu, &gpu);
}

// ---------------------------------------------------------------------------------------------
// `gen.fire` on the GPU (its GPU lowering: a node pass over the per-pixel heat state).

/// Nodes the matrix of [`fire_project`] hides at the start of its first string: its first
/// strand is shorter than the strand next to it, so the wind couples strands of uneven length.
const FIRE_HIDDEN: u32 = 5;

/// Graph 1 of the demo copy as `gen.fire → output` with `params` (stage: the 300-pixel roofline
/// and the 16-strand matrix, its first strand `FIRE_HIDDEN` pixels short), the only track of
/// the mixer, and with `extra` the [`extra_prop`] first in the emitter order.
fn fire_project(dir: &Path, name: &str, params: &serde_json::Value, extra: bool) -> PathBuf {
    let p = feedback_remap_project(&dir.join(name), extra);
    let g = |n: &str| format!("01JFG000000000000000ND000{n}");
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": "GPU fire",
        "nodes": {
            g("1"): { "id": g("1"), "ty": "lux.gen.fire@1", "params": params, "pos": [0, 0] },
            g("4"): { "id": g("4"), "ty": "lux.struct.graph_output@1", "pos": [400, 0] }
        },
        "edges": {
            "01JFG000000000000000ED0001": {
                "id": "01JFG000000000000000ED0001",
                "from": { "node": g("1"), "port": { "Out": "out" } },
                "to": { "node": g("4"), "port": { "In": "in" } }
            }
        },
        "settings": { "seed": 5 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    let props_path = p.join("stage/props.json");
    let mut props: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&props_path).unwrap()).unwrap();
    for prop in props["props"].as_array_mut().unwrap() {
        if prop["model"]["type"] == "Matrix" {
            prop["hidden_nodes"] = json!([{ "start": 0, "end": FIRE_HIDDEN }]);
        }
    }
    std::fs::write(&props_path, serde_json::to_string_pretty(&props).unwrap()).unwrap();
    p
}

/// Fire params with a high step rate (2–3 steps per 60 Hz frame), frequent sparks and `wind`.
fn fire_params(wind: f32) -> serde_json::Value {
    json!({ "cooling": 0.3, "sparking": 0.9, "rate": 150.0, "wind": wind, "white": 0.2 })
}

/// The plan of graph 1's GPU instance: the fire node is a GPU pass (no CPU-partition step, no
/// upload) and the show reports no `I01-GPU-FALLBACK` at all.
fn assert_fire_on_gpu(name: &str, p: &lux_engine::Prepared) {
    assert_eq!(p.show().backend, BackendKind::Gpu, "{name}");
    let diags = &p.show().diagnostics;
    assert!(
        !diags
            .iter()
            .any(|d| d.code == lux_engine::gpu_show::codes::GPU_FALLBACK),
        "{name}: gen.fire must not fall back to the CPU: {diags:?}"
    );
    let g = p.swap.gpu.as_ref().expect("GPU half");
    assert_eq!(g.gpu_instances(), g.instances().len(), "{name}: {diags:?}");
    let Some(GpuInstance::Kernels(rt)) = g.instances().first() else {
        panic!("{name}: graph 1 is not a GPU instance: {diags:?}");
    };
    let plan = &rt.plan;
    assert!(
        plan.cpu_steps.iter().all(|c| !c),
        "{name}: {:?}",
        plan.steps
    );
    assert!(
        plan.steps
            .iter()
            .any(|s| matches!(s, lux_graph::plan::PlanStep::GpuPass { .. })),
        "{name}: {:?}",
        plan.steps
    );
    assert!(
        !plan.steps.iter().any(|s| matches!(
            s,
            lux_graph::plan::PlanStep::Upload { .. } | lux_graph::plan::PlanStep::Cpu { .. }
        )),
        "{name}: {:?}",
        plan.steps
    );
}

/// Sum of RGB over a frame.
fn lit(f: &[[f32; 5]]) -> f32 {
    f.iter().map(|p| p[0] + p[1] + p[2]).sum()
}

/// `gen.fire` runs on the GPU (no `I01-GPU-FALLBACK`, no CPU partition, no upload) and renders
/// like the CPU frame by frame over 17 strands of uneven length on two emitters, with the wind
/// blowing either way and calm: the counter-based RNG draws the same sparks on both backends.
#[test]
fn fire_runs_on_the_gpu_without_fallback_like_the_cpu() {
    let Some(ctx) = gpu_or_skip("fire_runs_on_the_gpu_without_fallback_like_the_cpu") else {
        return;
    };
    let dir = TempDir::new("gpu-fire");
    for (k, wind) in [0.45f32, -0.45, 0.0].into_iter().enumerate() {
        let name = format!("fire wind {wind}");
        let project = fire_project(dir.path(), &format!("f{k}"), &fire_params(wind), false);
        let gpu = prepared(&project, Some(&ctx));
        assert_fire_on_gpu(&name, &gpu);
        let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
        let gpu = render(gpu, FRAMES, |_, _| {});
        assert!(lit(&cpu[FRAMES - 1]) > 1.0, "{name}: the fire burns");
        assert_parity(&name, &cpu, &gpu);
    }
}

/// A fire whose colours exceed the f16 range (palette × intensity ≈ 8·10⁴) renders like the
/// CPU: every GPU pack saturates such a value to 65504 (`lux_graph::wgsl::pack`) and the
/// sanitize then clamps it to `FRAME_MAX`, where the CPU's f32 frame lands too. Without the
/// saturation WGSL's pack is indeterminate there (lavapipe: ∞, sanitized to 0).
#[test]
fn fire_beyond_the_f16_range_matches_the_cpu() {
    let Some(ctx) = gpu_or_skip("fire_beyond_the_f16_range_matches_the_cpu") else {
        return;
    };
    let dir = TempDir::new("gpu-fire-hot");
    let hot = json!([20000.0, 20000.0, 20000.0]);
    let mut params = fire_params(0.2);
    for k in ["color_1", "color_2", "color_3", "color_4"] {
        params[k] = hot.clone();
    }
    params["intensity"] = json!(4.0);
    let project = fire_project(dir.path(), "hot", &params, false);
    let gpu = prepared(&project, Some(&ctx));
    assert_fire_on_gpu("hot fire", &gpu);
    let cpu = render(prepared(&project, None), FRAMES, |_, _| {});
    let gpu = render(gpu, FRAMES, |_, _| {});
    let clamped = cpu[FRAMES - 1]
        .iter()
        .filter(|p| p[0] >= lux_graph::params::FRAME_MAX)
        .count();
    assert!(
        clamped > 0,
        "the hot fire never reaches FRAME_MAX on the CPU"
    );
    assert_parity("hot fire", &cpu, &gpu);
}

/// A recompile keeps the fire burning on both backends (02 §8.5): the heat (per-pixel state)
/// and the step clock (node state) keep their keys, so they are carried — the GPU keeps its
/// heat buffer. An edit that leaves the node's behaviour unchanged continues the unedited run
/// exactly; a structural param edit (`stops`) continues the same heat with the new palette, the
/// GPU matching the CPU frame by frame across the swap.
#[test]
fn fire_heat_survives_a_recompile() {
    let Some(ctx) = gpu_or_skip("fire_heat_survives_a_recompile") else {
        return;
    };
    let dir = TempDir::new("gpu-fire-recompile");
    let project = fire_project(dir.path(), "f", &fire_params(0.45), false);
    let graph: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let node: lux_core::id::NodeId = "01JFG000000000000000ND0001".parse().unwrap();
    let set = move |key: &'static str, v: serde_json::Value| {
        move |doc: &mut lux_model::Document| {
            let g = Arc::make_mut(doc.graphs.get_mut(&graph).unwrap());
            g.nodes.get_mut(&node).unwrap().params.insert(
                lux_model::doc::graph::ParamKey(key.into()),
                lux_model::doc::graph::ParamValue(v.clone()),
            );
        }
    };
    let check = |s: &lux_engine::show::ShowSwap| {
        assert!(s.pixel_remap.is_none());
    };
    let check_gpu = |s: &lux_engine::show::ShowSwap| {
        assert!(s.gpu.is_some(), "the recompile rebuilds the GPU half");
        assert!(s.pixel_remap.is_none());
    };
    let at = FRAMES / 2;
    let reference = render(prepared(&project, None), FRAMES, |_, _| {});
    // The same value written again: a full recompile that changes nothing about the fire.
    let same = set("cooling", json!(0.3));
    let cpu = render_with_edit(prepared(&project, None), FRAMES, at, &same, None, &check);
    let gpu = render_with_edit(
        prepared(&project, Some(&ctx)),
        FRAMES,
        at,
        &same,
        None,
        &check_gpu,
    );
    assert!(lit(&reference[at]) > 1.0);
    for k in 0..FRAMES {
        for (i, (a, b)) in cpu[k].iter().zip(&reference[k]).enumerate() {
            for p in 0..5 {
                assert!(
                    (a[p] - b[p]).abs() <= 1.0e-6,
                    "frame {k} pixel {i} plane {p}: {} != {}: the fire restarted",
                    a[p],
                    b[p]
                );
            }
        }
    }
    assert_parity("fire across a recompile", &cpu, &gpu);
    // A structural edit: same heat, three palette stops.
    let stops = set("stops", json!(3));
    let cpu = render_with_edit(prepared(&project, None), FRAMES, at, &stops, None, &check);
    let gpu = render_with_edit(
        prepared(&project, Some(&ctx)),
        FRAMES,
        at,
        &stops,
        None,
        &check_gpu,
    );
    assert!(
        lit(&gpu[at]) > 1.0,
        "the first frame after the swap is not a cold start"
    );
    assert_parity("fire across a stops edit", &cpu, &gpu);
}

/// The fire's heat follows its pixels through a stage topology change on both backends: an
/// emitter reorder, a prop added in front (its strands start cold) and a prop removed. Every
/// surviving strand keeps its random stream (the RNG is salted by its emitter's document id),
/// so a surviving pixel continues the unedited run exactly at its new index, and the GPU
/// (heat buffer gathered through the remap) matches the CPU frame by frame.
#[test]
fn fire_heat_follows_a_remap() {
    use lux_model::doc::stage::EmitterId;
    let Some(ctx) = gpu_or_skip("fire_heat_follows_a_remap") else {
        return;
    };
    let dir = TempDir::new("gpu-fire-remap");
    let reorder = |doc: &mut lux_model::Document| {
        let mut order = lux_stage::effective_emitter_order(&doc.stage);
        order.reverse();
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let project = fire_project(dir.path(), "reorder", &fire_params(0.45), false);
    let (kept, added) = assert_history_follows_remap("fire reorder", &ctx, &project, &reorder);
    assert!(kept > 0);
    assert_eq!(added, 0);

    let add = |doc: &mut lux_model::Document| {
        let prop = extra_prop();
        let id = prop.id;
        doc.stage.props.insert(id, prop);
        let mut order = lux_stage::effective_emitter_order(&doc.stage);
        order.retain(|e| *e != EmitterId::Prop(id));
        order.insert(0, EmitterId::Prop(id));
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let project = fire_project(dir.path(), "add", &fire_params(-0.45), false);
    let (kept, added) = assert_history_follows_remap("fire add", &ctx, &project, &add);
    assert!(kept > 0);
    assert_eq!(added, 40);

    let remove = |doc: &mut lux_model::Document| {
        let id: lux_core::id::PropId = EXTRA_PROP.parse().unwrap();
        doc.stage.props.remove(&id);
        let order: Vec<EmitterId> = doc
            .stage
            .emitter_order
            .iter()
            .copied()
            .filter(|e| *e != EmitterId::Prop(id))
            .collect();
        doc.stage.emitter_order = order.into_iter().collect();
    };
    let project = fire_project(dir.path(), "remove", &fire_params(0.45), true);
    let (kept, added) = assert_history_follows_remap("fire remove", &ctx, &project, &remove);
    assert!(kept > 0);
    assert_eq!(added, 0);
}
