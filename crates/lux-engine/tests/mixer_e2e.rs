//! Mixer completion end to end (05-6, 05-9, 05-14): insert effects are Effect-graph
//! instances on both backends, every clip slot has its own instance and launches through the
//! engine, and track scopes resolve through the engine's `StageScopes` provider. The CPU
//! backend is the reference; GPU runs need an adapter (`LUX_REQUIRE_GPU=1` in CI).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{TempDir, copy_dir, example_dir};
use gpu_parity::{assert_parity, prepared, render};
use lux_core::rt::{ControlEvent, SourceTag};
use lux_engine::Offline;
use lux_engine::gpu_show::GpuInstance;
use lux_graph::GraphOwner;
use lux_graph::caps::BackendKind;
use lux_model::ParamPath;
use lux_render::gpu::testenv::gpu_or_skip;
use serde_json::json;

const TR1: &str = "01JFG000000000000000TR0001";
const TR2: &str = "01JFG000000000000000TR0002";
const FX: &str = "01JFG000000000000000GR0003";

/// Frames per run; the clip launch happens at [`LAUNCH_AT`].
const FRAMES: usize = 32;
const LAUNCH_AT: usize = 12;

/// The demo with an Effect graph (`in → brightness ×0.5 → out`) inserted on track 1 (75 %
/// wet, scoped to the roofline with a feather) and on the master (50 % wet), and track 2
/// turned into two clip slots (sparkle autoplays, the rainbow chase launches later).
/// `bypass` bypasses every insert.
fn mixer_project(dir: &Path, name: &str, bypass: bool) -> PathBuf {
    let p = dir.join(name);
    copy_dir(&example_dir(), &p);
    let n = |k: &str| format!("01JFG000000000000000ND00{k}");
    let effect = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": FX,
        "name": "Half",
        "kind": "Effect",
        "nodes": {
            n("91"): { "id": n("91"), "ty": "lux.struct.graph_input@1",
                       "params": { "key": "in" }, "pos": [0, 0] },
            n("92"): { "id": n("92"), "ty": "lux.fx.brightness@1",
                       "params": { "amount": 0.5 }, "pos": [200, 0] },
            n("93"): { "id": n("93"), "ty": "lux.struct.graph_output@1", "pos": [400, 0] }
        },
        "edges": {
            "01JFG000000000000000ED0091": {
                "id": "01JFG000000000000000ED0091",
                "from": { "node": n("91"), "port": { "Out": "out" } },
                "to": { "node": n("92"), "port": { "In": "in" } }
            },
            "01JFG000000000000000ED0092": {
                "id": "01JFG000000000000000ED0092",
                "from": { "node": n("92"), "port": { "Out": "out" } },
                "to": { "node": n("93"), "port": { "In": "in" } }
            }
        },
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join(format!("content/graphs/{FX}.json")),
        serde_json::to_string_pretty(&effect).unwrap(),
    )
    .unwrap();
    let insert = |id: &str, mix: f32| {
        json!({ "id": id, "name": "half", "graph": FX, "bypass": bypass, "mix": mix })
    };
    let mixer = json!({
        "schema": "luxgraph/mixer@1.0.0",
        "tracks": {
            TR1: {
                "id": TR1,
                "name": "Rainbow chase",
                "mixer": { "opacity": 1.0, "intensity": 1.0, "blend": "Add" },
                "fixed_clip": { "clip": "01JFG000000000000000CP0001",
                                "graph": "01JFG000000000000000GR0001" },
                "inserts": [insert("01JFG000000000000000IN0001", 0.75)],
                "scope": { "selection": { "Tag": "roofline" }, "feather_m": 0.5 }
            },
            TR2: {
                "id": TR2,
                "name": "Slots",
                "mixer": { "opacity": 0.9, "intensity": 1.0, "blend": "Screen" },
                "clip_slots": [
                    { "clip": { "clip": "01JFG000000000000000CP0002",
                                "graph": "01JFG000000000000000GR0002" } },
                    { "clip": { "clip": "01JFG000000000000000CP0003",
                                "graph": "01JFG000000000000000GR0001" } }
                ],
                "autoplay": 0
            }
        },
        "track_order": [TR1, TR2],
        "master": {
            "intensity": 1.0,
            "inserts": [insert("01JFG000000000000000IN0002", 0.5)]
        }
    });
    std::fs::write(
        p.join("performance/mixer.json"),
        serde_json::to_string_pretty(&mixer).unwrap(),
    )
    .unwrap();
    p
}

/// Launches track 2's second slot at [`LAUNCH_AT`] (unquantized: the session default).
fn launch(off: &mut Offline, i: usize) {
    if i != LAUNCH_AT {
        return;
    }
    let show = Arc::clone(off.show());
    let path = ParamPath::new(&format!("/tracks/{TR2}/session/slot")).unwrap();
    off.send(ControlEvent::SetSlot {
        slot: show.params.slot(&path).unwrap(),
        value: [2.0, 0.0, 0.0, 0.0],
        smoothing_ms: 0.0,
        source: SourceTag::Ui,
        epoch: show.epoch,
    })
    .unwrap();
}

fn max_diff(a: &[Vec<[f32; 5]>], b: &[Vec<[f32; 5]>]) -> f32 {
    a.iter()
        .flatten()
        .zip(b.iter().flatten())
        .flat_map(|(x, y)| x.iter().zip(y).map(|(p, q)| (p - q).abs()))
        .fold(0.0, f32::max)
}

/// Every clip slot and every insert is a graph instance with its owner; inserts change the
/// picture (bypassing them does too), and the slot launch switches track 2's content.
#[test]
fn clip_slots_and_inserts_are_graph_instances_on_the_cpu() {
    let dir = TempDir::new("mixer-cpu");
    let project = mixer_project(dir.path(), "wet", false);
    let p = prepared(&project, None);
    let owners: Vec<GraphOwner> = p.show().instances.iter().map(|i| i.owner).collect();
    let clips = owners
        .iter()
        .filter(|o| matches!(o, GraphOwner::Clip { .. }))
        .count();
    let inserts = owners
        .iter()
        .filter(|o| matches!(o, GraphOwner::Insert { .. }))
        .count();
    assert_eq!((clips, inserts), (3, 2), "{owners:?}");
    let master_insert = p
        .show()
        .instances
        .iter()
        .find(|i| matches!(i.owner, GraphOwner::Insert { .. }) && i.track.is_none());
    assert!(master_insert.is_some(), "the master insert has no track");
    assert!(
        p.show()
            .diagnostics
            .iter()
            .all(|d| d.code != lux_mixer::compile::codes::INSERT_NO_INSTANCE
                && d.code != lux_mixer::compile::codes::SCOPE_UNRESOLVED),
        "{:?}",
        p.show().diagnostics
    );

    let wet = render(p, FRAMES, launch);
    let dry = render(
        prepared(&mixer_project(dir.path(), "dry", true), None),
        FRAMES,
        launch,
    );
    assert!(
        max_diff(&wet, &dry) > 0.05,
        "the inserts must change the picture"
    );
    // The launch switches track 2 (sparkle → rainbow chase): identical to an unlaunched run
    // before it, different after it.
    let held = render(prepared(&project, None), FRAMES, |_, _| {});
    assert_eq!(max_diff(&wet[..LAUNCH_AT], &held[..LAUNCH_AT]), 0.0);
    assert!(
        max_diff(&wet[LAUNCH_AT + 1..], &held[LAUNCH_AT + 1..]) > 0.05,
        "the launch must change track 2"
    );
}

/// Inserts, scopes and clip-slot launches render identically on both backends; insert effects
/// run their kernels on the GPU (recorded by the mixer at their chain position).
#[test]
fn inserts_scopes_and_slots_render_identically_on_cpu_and_gpu() {
    let Some(ctx) = gpu_or_skip("inserts_scopes_and_slots_render_identically_on_cpu_and_gpu")
    else {
        return;
    };
    let dir = TempDir::new("mixer-gpu");
    let project = mixer_project(dir.path(), "wet", false);
    let gpu = prepared(&project, Some(&ctx));
    assert_eq!(
        gpu.show().backend,
        BackendKind::Gpu,
        "{:?}",
        gpu.show().diagnostics
    );
    let g = gpu.swap.gpu.as_ref().expect("GPU half");
    for (inst, run) in gpu.show().instances.iter().zip(g.instances()) {
        if matches!(inst.owner, GraphOwner::Insert { .. }) {
            assert!(
                matches!(run, GpuInstance::Kernels(_)),
                "insert {:?} must run on the GPU",
                inst.owner
            );
        }
    }
    let cpu = render(prepared(&project, None), FRAMES, launch);
    let gpu = render(gpu, FRAMES, launch);
    assert_parity("inserts, scopes and slots", &cpu, &gpu);
}
