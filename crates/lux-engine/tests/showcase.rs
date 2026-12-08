//! The M1d showcase project (`examples/neon-garden`) end to end.
//!
//! The running engine exercises every M1d completion on the same document:
//!
//! * M1 catalogue nodes (fields, generators, strand and line effects, Fire2012, converters and
//!   the Texture path with `conv.field_to_tex` → `conv.project` plus an implicit
//!   `field.tex_as_field`);
//! * the mixer runtime: an insert effect on a track and on a return bus, clip slots launched
//!   live, feathered track scopes, a post-fader send, and meters on the `meters` topic;
//! * `node_tap` streams of nodes in the played graphs;
//! * a linked subgraph with an exposed param (mapped through its curve into the expanded
//!   inner node), graph presets recalled as one undoable edit, and a WGSL shader node whose
//!   source is hot-reloaded from a file relative to the project.
//!
//! The WebSocket sessions run on the CPU backend and on the GPU backend (`GpuMode::Require`,
//! lavapipe in CI; skipped with a banner without an adapter unless `LUX_REQUIRE_GPU=1`). The
//! offline test checks that both backends render the project identically through the real
//! Render tick, with each instance on the backend it is expected to use.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::ws::{Client, NodeFrame, Served, backend_options};
use common::{Capture, Ports, TempDir, copy_dir, retarget};
use gpu_parity::{assert_parity, prepared, render};
use lux_core::id::NodeId;
use lux_core::rt::{ControlEvent, RtGuardAlloc, SourceTag};
use lux_engine::gpu_show::GpuInstance;
use lux_engine::{GpuMode, Offline};
use lux_graph::GraphOwner;
use lux_graph::caps::BackendKind;
use lux_model::ParamPath;
use lux_model::doc::graph::derived_node_id;
use lux_render::gpu::testenv::gpu_or_skip;

use serde_json::{Value, json};

/// Counts allocations inside real-time sections, so the engine's `rt_violations` (asserted 0
/// after the API run) are measured here and not vacuously zero.
#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

/// Ids of `examples/neon-garden`.
mod ids {
    pub(crate) const T_PLASMA: &str = "01JNG000000000000000TR0001";
    pub(crate) const T_PROJECTOR: &str = "01JNG000000000000000TR0002";
    pub(crate) const T_FIRE: &str = "01JNG000000000000000TR0003";
    /// The track playing the WGSL "Pulse" shader graph (GR0008).
    pub(crate) const T_PULSE: &str = "01JNG000000000000000TR0004";
    /// The track playing the "Shader projector" graph (GR0009, an Image shader).
    pub(crate) const T_KALEIDO: &str = "01JNG000000000000000TR0005";
    pub(crate) const BUS: &str = "01JNG000000000000000BS0001";
    pub(crate) const G_PLASMA: &str = "01JNG000000000000000GR0001";
    pub(crate) const G_PROJECTOR: &str = "01JNG000000000000000GR0002";
    pub(crate) const G_FIRE: &str = "01JNG000000000000000GR0003";
    pub(crate) const G_STROBE: &str = "01JNG000000000000000GR0004";
    pub(crate) const G_TRAILS: &str = "01JNG000000000000000GR0005";
    pub(crate) const G_RINGS: &str = "01JNG000000000000000GR0006";
    pub(crate) const G_GLOW: &str = "01JNG000000000000000GR0007";
    pub(crate) const G_SHADER: &str = "01JNG000000000000000GR0008";
    pub(crate) const G_KALEIDO: &str = "01JNG000000000000000GR0009";
    /// `gen.plasma` of the plasma graph.
    pub(crate) const PLASMA: &str = "01JNG000000000000000ND0101";
    /// The linked "Rings" subgraph node (exposed param `size`).
    pub(crate) const RINGS_HOST: &str = "01JNG000000000000000ND0104";
    /// `comp.over` of the rings over the plasma.
    pub(crate) const OVER: &str = "01JNG000000000000000ND0105";
    /// `field.sphere` inside the Rings library graph (`size` drives its radius).
    pub(crate) const SPHERE: &str = "01JNG000000000000000ND0601";
    /// `fx.posterize` after `conv.project` in the projector graph.
    pub(crate) const POSTERIZE: &str = "01JNG000000000000000ND0205";
    /// The WGSL shader node (Pixel flavour).
    pub(crate) const SHADER: &str = "01JNG000000000000000ND0801";
    /// The Image shader node of the shader projector (`shaders/kaleido.wgsl`).
    pub(crate) const KALEIDO: &str = "01JNG000000000000000ND0905";
    /// `conv.field_to_tex` feeding it, and the `conv.project` it feeds.
    pub(crate) const KALEIDO_TEX: &str = "01JNG000000000000000ND0904";
    pub(crate) const KALEIDO_PROJECT: &str = "01JNG000000000000000ND0906";
    /// Preset "Hot" of the plasma graph (plasma speed 0.4).
    pub(crate) const PRESET_HOT: &str = "01JNG000000000000000PS0002";
}
use ids::*;

/// Pixels of the roofline (the first prop in stage order) and of the matrix.
const ROOF_PX: usize = 300;
const MATRIX_PX: usize = 512;

/// `examples/neon-garden`.
fn showcase_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/neon-garden")
}

/// A copy of the showcase in `dir`, sending to `ports` when given.
fn showcase(dir: &Path, ports: Option<Ports>) -> PathBuf {
    let p = dir.join("neon-garden");
    copy_dir(&showcase_dir(), &p);
    if let Some(ports) = ports {
        retarget(&p, ports);
    }
    p
}

// ---------------------------------------------------------------------------------------------
// Offline: CPU == GPU through the Render tick

/// Frames per offline run; track 2's second clip slot launches at [`LAUNCH_AT`].
const FRAMES: usize = 48;
const LAUNCH_AT: usize = 20;

/// The graph an instance of the showcase plays (its clip or insert).
fn graph_of(owner: &GraphOwner) -> &'static str {
    let id = match owner {
        GraphOwner::Clip { clip, .. } => clip.to_string(),
        GraphOwner::Insert { insert } => insert.to_string(),
        other => panic!("unexpected instance {other:?}"),
    };
    match &id[20..] {
        "CP0001" => G_PLASMA,
        "CP0002" => G_PROJECTOR,
        "CP0003" => G_STROBE,
        "CP0004" => G_FIRE,
        "CP0005" => G_SHADER,
        "CP0006" => G_KALEIDO,
        "FX0001" => G_TRAILS,
        "FX0002" => G_GLOW,
        other => panic!("unknown owner {other}"),
    }
}

fn launch_strobe(off: &mut Offline, i: usize) {
    if i != LAUNCH_AT {
        return;
    }
    let show = Arc::clone(off.show());
    let path = ParamPath::new(&format!("/tracks/{T_PROJECTOR}/session/slot")).unwrap();
    off.send(ControlEvent::SetSlot {
        slot: show.params.slot(&path).unwrap(),
        value: [2.0, 0.0, 0.0, 0.0],
        smoothing_ms: 0.0,
        source: SourceTag::Ui,
        epoch: show.epoch,
    })
    .unwrap();
}

/// A copy of the showcase without the shader tracks (`T_PULSE`, `T_KALEIDO`): shaders are
/// GPU-only (E0501 on the CPU backend), so CPU/GPU show parity is checked without them and the
/// shader tracks separately ([`shader_tracks`]).
fn without_shaders(project: &Path) -> PathBuf {
    edit_mixer(project, |m| {
        let tracks = m["tracks"].as_object_mut().unwrap();
        tracks.remove(T_PULSE);
        tracks.remove(T_KALEIDO);
        m["track_order"]
            .as_array_mut()
            .unwrap()
            .retain(|t| t != T_PULSE && t != T_KALEIDO);
    });
    project.to_path_buf()
}

/// Keeps only `track` in the mixer of `project` (every other track and the bus removed).
fn only_track(project: &Path, track: &str) {
    edit_mixer(project, |m| {
        m["tracks"]
            .as_object_mut()
            .unwrap()
            .retain(|k, _| k == track);
        m["track_order"] = json!([track]);
        m["buses"] = json!({});
        m["master"]["bus_order"] = json!([]);
    });
}

/// Rewrites graph `graph` of `project` through `f`.
fn edit_graph(project: &Path, graph: &str, f: impl FnOnce(&mut Value)) {
    let path = project.join(format!("content/graphs/{graph}.json"));
    let mut g: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    f(&mut g);
    std::fs::write(&path, serde_json::to_string_pretty(&g).unwrap()).unwrap();
}

/// Rewrites `performance/mixer.json` of `project` through `f`.
fn edit_mixer(project: &Path, f: impl FnOnce(&mut Value)) {
    let path = project.join("performance/mixer.json");
    let mut m: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    f(&mut m);
    std::fs::write(&path, serde_json::to_string_pretty(&m).unwrap()).unwrap();
}

/// The showcase (shader tracks removed, see [`without_shaders`]) compiles without errors, has one
/// instance per played graph (two fixed clips,
/// two clip slots, two inserts), and renders identically on both backends: the plasma clip,
/// the strobe clip and both insert effects run as GPU kernels, and so do the texture graph
/// (texel kernel, mip chain, sampling, blend pass) and the fire graph (its CPU node in the CPU
/// partition, uploaded in the same tick and reported per node; M1c-B1 §4).
#[test]
fn showcase_renders_identically_on_cpu_and_gpu() {
    let dir = TempDir::new("showcase-offline");
    let project = without_shaders(&showcase(dir.path(), None));
    let cpu = prepared(&project, None);
    let owners: Vec<(GraphOwner, &str)> = cpu
        .show()
        .instances
        .iter()
        .map(|i| (i.owner, graph_of(&i.owner)))
        .collect();
    let count = |want: &str| owners.iter().filter(|(_, g)| *g == want).count();
    for g in [G_PLASMA, G_PROJECTOR, G_STROBE, G_FIRE, G_TRAILS, G_GLOW] {
        assert_eq!(count(g), 1, "{g}: {owners:?}");
    }
    assert_eq!(
        count(G_SHADER) + count(G_KALEIDO),
        0,
        "the shader tracks are removed from this copy"
    );
    assert_eq!(
        count(G_RINGS),
        0,
        "the library graph is expanded into its host"
    );
    let inserts = owners
        .iter()
        .filter(|(o, _)| matches!(o, GraphOwner::Insert { .. }))
        .count();
    assert_eq!(inserts, 2, "{owners:?}");
    let cpu_frames = render(cpu, FRAMES, launch_strobe);

    let Some(ctx) = gpu_or_skip("showcase_renders_identically_on_cpu_and_gpu") else {
        return;
    };
    let gpu = prepared(&project, Some(&ctx));
    let show = Arc::clone(gpu.show());
    assert_eq!(show.backend, BackendKind::Gpu, "{:?}", show.diagnostics);
    let half = gpu.swap.gpu.as_ref().expect("GPU half");
    for (inst, run) in show.instances.iter().zip(half.instances()) {
        let graph = graph_of(&inst.owner);
        let on_gpu = matches!(run, GpuInstance::Kernels(_));
        assert!(
            on_gpu,
            "graph {graph} ({:?}) should run on the GPU: {:?}",
            inst.owner, show.diagnostics
        );
    }
    assert!(
        !show.diagnostics.iter().any(|d| d.code == "I01-GPU-FALLBACK"
            && d.target.as_deref().is_some_and(|t| !t.contains("/nodes/"))),
        "no graph falls back to the CPU: {:?}",
        show.diagnostics
    );
    assert!(
        show.diagnostics.iter().any(|d| d.code == "I01-GPU-FALLBACK"
            && d.target
                .as_deref()
                .is_some_and(|t| t.starts_with(&*format!("/graphs/{G_FIRE}/nodes/")))),
        "the CPU node of {G_FIRE} is reported: {:?}",
        show.diagnostics
    );
    let gpu_frames = render(gpu, FRAMES, launch_strobe);
    assert_parity("neon-garden", &cpu_frames, &gpu_frames);
}

/// Prepares `project` (playing) on `ctx` with frame-exact downloads: error-free, no graph
/// falls back to the CPU (node-level `I01-GPU-FALLBACK` of CPU nodes such as `gen.fire` are
/// per-step partitions of a GPU instance), every instance on the GPU.
fn gpu_prepared(
    tag: &str,
    project: &Path,
    ctx: &Arc<lux_render::gpu::GpuContext>,
) -> lux_engine::Prepared {
    let mut opts = lux_engine::EngineOptions::new(project);
    opts.play = true;
    let mut pr = lux_engine::prepare(&opts).unwrap();
    pr.compiler.reset();
    pr.compiler.set_gpu(
        Some(Arc::clone(ctx)),
        lux_engine::gpu_show::Latency::Synchronous,
    );
    pr.swap = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    assert_eq!(pr.show().backend, BackendKind::Gpu);
    let errors: Vec<_> = pr
        .show()
        .diagnostics
        .iter()
        .filter(|d| {
            d.is_error()
                || (d.code == "I01-GPU-FALLBACK"
                    && !d.target.as_deref().is_some_and(|t| t.contains("/nodes/")))
        })
        .collect();
    assert!(errors.is_empty(), "{tag}: {errors:?}");
    let half = pr.swap.gpu.as_ref().unwrap();
    assert!(
        half.instances()
            .iter()
            .all(|i| matches!(i, GpuInstance::Kernels(_))),
        "{tag}: an instance left the GPU"
    );
    pr
}

/// The shader tracks (M1c-B1 §10.3): the pulse (a Pixel shader, `T_PULSE`) and the shader
/// projector (an Image shader inside a texture chain, `T_KALEIDO`).
///
/// On the CPU backend each shader node is black with E0501 and the show adds W0503 for its
/// instance; with Add blends the tracks then add nothing, so the master equals the show
/// without them bit for bit. On the GPU both run as kernels and passes:
///
/// * the pulse, alone in the mixer, matches the Rust twin of `pulse.wgsl` and moves;
/// * the shader projector with `twist = 0` passes its source through (texel-centre samples
///   of a same-size power-of-two texture are exact), so alone in the mixer it matches the CPU
///   render of the same graph without the Image node (`field_to_tex → project`) within
///   `tex_tolerance`; at its document twist it differs from that, is lit and moves.
#[test]
fn shader_tracks() {
    use gpu_parity::tex_tol::{ulp16, ulp32};
    let dir = TempDir::new("showcase-shaders");
    let full = showcase(&dir.path().join("full"), None);
    let mut opts = lux_engine::EngineOptions::new(&full);
    opts.play = true;
    let cpu = lux_engine::prepare(&opts).unwrap();
    for g in [G_SHADER, G_KALEIDO] {
        let n = cpu
            .show()
            .instances
            .iter()
            .filter(|i| graph_of(&i.owner) == g)
            .count();
        assert_eq!(n, 1, "graph {g} is on a track");
    }
    for node in [
        format!("/graphs/{G_SHADER}/nodes/{SHADER}"),
        format!("/graphs/{G_KALEIDO}/nodes/{KALEIDO}"),
    ] {
        let at_node = |code: &str| {
            cpu.show()
                .diagnostics
                .iter()
                .filter(|d| d.code == code && d.target.as_deref() == Some(&*node))
                .count()
        };
        assert_eq!(at_node("E0501"), 1, "{node}: {:?}", cpu.show().diagnostics);
        assert_eq!(at_node("W0503"), 1, "{node}: {:?}", cpu.show().diagnostics);
    }
    let errors: Vec<_> = cpu
        .show()
        .diagnostics
        .iter()
        .filter(|d| d.is_error() && d.code != "E0501")
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let with = render(cpu, FRAMES, launch_strobe);
    let without = render(
        prepared(
            &without_shaders(&showcase(&dir.path().join("muted"), None)),
            None,
        ),
        FRAMES,
        launch_strobe,
    );
    assert_eq!(with, without, "the CPU shader tracks are black");

    let Some(ctx) = gpu_or_skip("shader_tracks") else {
        return;
    };
    // The full show on the GPU: every instance, the shader tracks included, on the device.
    drop(gpu_prepared("full", &full, &ctx));

    // The pulse alone, at speed 0 (a still image whose twin needs no clock) and at its
    // document speed (it moves).
    let pulse = |tag: &str, speed: Option<f64>| {
        let p = showcase(&dir.path().join(tag), None);
        only_track(&p, T_PULSE);
        if let Some(speed) = speed {
            edit_graph(&p, G_SHADER, |g| {
                g["nodes"][SHADER]["params"]["speed"] = json!(speed);
            });
        }
        gpu_prepared(tag, &p, &ctx)
    };
    let still = pulse("still", Some(0.0));
    let table = still.show().stage.table().clone();
    let frames = render(still, 2, |_, _| {});
    // Twin: w = 0.5 − 0.5·sin(2π·fract(u) − π); the track adds 0.6·w·(1, 0.3, 0.1).
    // Bound: `sin` is within 2⁻¹¹ absolute on [−π, π] (WGSL accuracy table); its argument's
    // two roundings (the product and the difference, each ≤ ulp32(2π) of a value below 2π)
    // move it by at most 2·ulp32(2π) (|sin'| ≤ 1); `0.5·s` is exact, `0.5 − ·` one rounding;
    // the channel products, the opacity product and the f16 materializations (3·ulp16).
    let e_w = 0.5 * (2f32.powi(-11) + 2.0 * ulp32(std::f32::consts::TAU)) + ulp32(1.0);
    let mut lit = 0;
    for f in &frames {
        for (i, px) in f.iter().enumerate() {
            let u = table.lens(i)[3];
            let ph = u - u.floor();
            let w = 0.5 - 0.5 * (6.283_185_5 * ph - std::f32::consts::PI).sin();
            for (c, k) in [1.0f32, 0.3, 0.1].into_iter().enumerate() {
                let want = 0.6 * (w * k);
                let tol = 0.6 * k * e_w + 2.0 * ulp32(want) + 3.0 * ulp16(want);
                assert!(
                    (px[c] - want).abs() <= tol,
                    "pixel {i} channel {c}: want {want} got {} (tol {tol})",
                    px[c]
                );
            }
            assert_eq!(px[3], 0.0, "pixel {i}: white channel");
            if px[0] > 0.05 {
                lit += 1;
            }
        }
    }
    assert!(
        lit > frames[0].len() / 4,
        "the pulse is visible ({lit} lit)"
    );
    let moving = render(pulse("moving", None), 8, |_, _| {});
    assert_ne!(moving[0], moving[7], "the pulse moves");

    // The shader projector alone.
    let kaleido = |tag: &str, edit: &dyn Fn(&mut Value)| {
        let p = showcase(&dir.path().join(tag), None);
        only_track(&p, T_KALEIDO);
        edit_graph(&p, G_KALEIDO, edit);
        p
    };
    // Reference: the same chain without the Image node, on the CPU.
    let reference = kaleido("reference", &|g| {
        let edges = g["edges"].as_object_mut().unwrap();
        edges.retain(|_, e| e["from"]["node"] != KALEIDO && e["to"]["node"] != KALEIDO);
        edges.insert(
            "01JNG000000000000000ED0999".into(),
            json!({ "id": "01JNG000000000000000ED0999",
                    "from": { "node": KALEIDO_TEX, "port": { "Out": "out" } },
                    "to": { "node": KALEIDO_PROJECT, "port": { "In": "in" } } }),
        );
        g["nodes"].as_object_mut().unwrap().remove(KALEIDO);
    });
    let cpu_ref = render(prepared(&reference, None), FRAMES, |_, _| {});
    let through = kaleido("through", &|g| {
        g["nodes"][KALEIDO]["params"]["twist"] = json!(0.0);
    });
    let pr = gpu_prepared("through", &through, &ctx);
    assert_eq!(pr.show().graphs[0].shaders.len(), 1);
    let gpu_through = render(pr, FRAMES, |_, _| {});
    // The 64 × 32 palette texture (texels ≤ 1), sampled through its mip chain at LOD 0.5.
    let tol = |v: f32| gpu_parity::tex_tolerance(v, 1.0, 64, 0.5);
    gpu_parity::assert_parity_with("kaleido twist 0", &cpu_ref, &gpu_through, &tol);
    let gpu_folded = render(
        gpu_prepared("folded", &kaleido("folded", &|_| {}), &ctx),
        FRAMES,
        |_, _| {},
    );
    let lit = gpu_folded[0]
        .iter()
        .filter(|px| px[..3].iter().any(|v| *v > 0.05))
        .count();
    assert!(
        lit > MATRIX_PX / 4,
        "the kaleidoscope is visible ({lit} lit)"
    );
    assert_ne!(gpu_folded, gpu_through, "the Image shader folds its source");
    assert_ne!(
        gpu_folded[0],
        gpu_folded[FRAMES - 1],
        "the kaleidoscope moves"
    );
}

// ---------------------------------------------------------------------------------------------
// Over the WebSocket API

/// `cmd.apply` of one graph command.
fn graph_cmd(seq: u64, args: Value) -> Value {
    json!({"seq": seq, "commands": [{"kind": "graph", "args": args}]})
}

/// A clip param's live path in the plasma track.
fn plasma_param(node: &str, key: &str) -> String {
    format!("/tracks/{T_PLASMA}/clips/01JNG000000000000000CP0001/graph/nodes/{node}/params/{key}")
}

/// A param of the installed show (`params.list`): its compiled document value and its slot.
async fn compiled_param(c: &mut Client, path: &str) -> (Value, u32) {
    let r = c.ok("params.list", json!({"prefix": path})).await;
    let item = r["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["path"] == path)
        .unwrap_or_else(|| panic!("{path} not in {r}"))
        .clone();
    let slot = u32::try_from(item["slot"].as_u64().unwrap()).unwrap();
    (item["value"].clone(), slot)
}

/// Polls `params.list` until `path` compiles to `want` (± 1e-4), within 30 s.
async fn wait_compiled(c: &mut Client, path: &str, want: f64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let (v, _) = compiled_param(c, path).await;
        let got = v.as_f64().or_else(|| v[0].as_f64()).unwrap_or(f64::NAN);
        if (got - want).abs() < 1e-4 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{path} never compiled to {want}; last {v}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn doc_value(c: &mut Client, path: &str) -> Value {
    c.ok("doc.get", json!({ "path": path })).await["value"].clone()
}

/// Diagnostics of `graph.diagnostics`, as `(severity, code)`.
async fn graph_diagnostics(c: &mut Client, graph: &str) -> Vec<(String, String)> {
    let r = c.ok("graph.diagnostics", json!({ "graph": graph })).await;
    r["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["diagnostic"]["severity"].as_str().unwrap().to_owned(),
                d["diagnostic"]["code"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// Peaks of each strip (`path → peak`) in one `meters` message.
fn peaks(m: &Value) -> Vec<(String, f64)> {
    m["strips"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["path"].as_str().unwrap().to_owned(),
                s["levels"]["peak"].as_f64().unwrap(),
            )
        })
        .collect()
}

fn peak_of(m: &Value, path: &str) -> Option<f64> {
    peaks(m)
        .into_iter()
        .find(|(p, _)| p == path)
        .map(|(_, v)| v)
}

/// The strip peaks of `path` seen over `window`.
async fn peaks_over(c: &mut Client, path: &str, window: Duration) -> Vec<f64> {
    let deadline = tokio::time::Instant::now() + window;
    let mut out = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let m = c.note("meters").await;
        if let Some(p) = peak_of(&m["params"], path) {
            out.push(p);
        }
    }
    out
}

fn lit_texels(f: &NodeFrame) -> usize {
    f.data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|t| t[3] == 255 && t[..3].iter().any(|v| *v > 8))
        .count()
}

async fn open_tap(c: &mut Client, graph: &str, node: &str) -> u16 {
    let r = c
        .ok(
            "stream.open",
            json!({"kind": "node_tap", "rate_hz": 30, "params": {
                "graph": graph, "node": node, "port": "out", "preview": {"thumb": [16, 8]}
            }}),
        )
        .await;
    u16::try_from(r["stream_id"].as_u64().unwrap()).unwrap()
}

/// One full session against the served showcase on `gpu`.
async fn showcase_session(gpu: GpuMode, name: &str) {
    let cap = Capture::start();
    let home = TempDir::new(name);
    let project = showcase(home.path(), Some(cap.ports));
    let shader_file = project.join("shaders/pulse.wgsl");
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = gpu;
    opts.engine.play = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;

    // The backend in use is reported.
    let status = c.ok("sys.status", json!({})).await;
    let kind = if gpu == GpuMode::Off { "cpu" } else { "gpu" };
    assert_eq!(status["backend"]["kind"], kind, "{status}");

    // Every graph of the project is free of errors; the shader node reflects (no E0701).
    for g in [
        G_PLASMA,
        G_PROJECTOR,
        G_FIRE,
        G_STROBE,
        G_TRAILS,
        G_RINGS,
        G_GLOW,
        G_SHADER,
        G_KALEIDO,
    ] {
        let d = graph_diagnostics(&mut c, g).await;
        // WGSL shader nodes are GPU-only: E0501 (black) on the CPU backend, and nothing
        // else; every other graph is error-free on both backends.
        let cpu_shader = (g == G_SHADER || g == G_KALEIDO) && gpu == GpuMode::Off;
        assert!(
            d.iter()
                .all(|(s, code)| s != "Error" || (cpu_shader && code == "E0501")),
            "graph {g} has errors: {d:?}"
        );
        if cpu_shader {
            assert!(d.iter().any(|(_, code)| code == "E0501"), "{d:?}");
        }
    }

    // The texture path is typed end to end (`graph.types` of the played instance).
    let types = c.ok("graph.types", json!({"graph": G_PROJECTOR})).await;
    assert!(
        types.to_string().contains("\"Texture\""),
        "no Texture port in {types}"
    );

    // Meters: every track, the bus (fed by the fire's post-fader send through its insert)
    // and the master are lit.
    c.ok("sub.add", json!({"topic": "meters"})).await;
    let strips = [
        format!("/tracks/{T_PLASMA}"),
        format!("/tracks/{T_PROJECTOR}"),
        format!("/tracks/{T_FIRE}"),
        format!("/buses/{BUS}"),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let m = c.note("meters").await["params"].clone();
        let all_lit = strips
            .iter()
            .all(|s| peak_of(&m, s).is_some_and(|p| p > 0.01))
            && m["master_post"]["peak"].as_f64().unwrap() > 0.01;
        if all_lit {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "strips never all lit: {m}"
        );
    }
    // The shader tracks: lit on the GPU; on the CPU their shader nodes are black (E0501), so
    // their strips stay dark.
    let shader_strips = [format!("/tracks/{T_PULSE}"), format!("/tracks/{T_KALEIDO}")];
    if gpu == GpuMode::Off {
        for _ in 0..10 {
            let m = c.note("meters").await["params"].clone();
            for s in &shader_strips {
                assert_eq!(peak_of(&m, s), Some(0.0), "{s} on the CPU: {m}");
            }
        }
    } else {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let m = c.note("meters").await["params"].clone();
            if shader_strips
                .iter()
                .all(|s| peak_of(&m, s).is_some_and(|p| p > 0.01))
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the shader strips never lit on the GPU: {m}"
            );
        }
    }

    // The master output: the fire (scoped to the roofline) and the plasma light the roof,
    // the matrix carries the plasma, the rings and the projector.
    c.ok(
        "stream.open",
        json!({"kind": "pixels", "rate_hz": 30, "params": {"format": "rgb8"}}),
    )
    .await;
    let px = c
        .pixels_until(|p| {
            let lit = |s: &[[u8; 3]]| s.iter().filter(|c| c.iter().any(|v| *v > 8)).count();
            p.rgb.len() == ROOF_PX + MATRIX_PX
                && lit(&p.rgb[..ROOF_PX]) > ROOF_PX * 9 / 10
                && lit(&p.rgb[ROOF_PX..]) > MATRIX_PX * 9 / 10
        })
        .await;
    assert_eq!(px.rgb.len(), ROOF_PX + MATRIX_PX);

    // node_tap streams of a texture-projected node and of the subgraph composite; on the GPU
    // also of both shader nodes (their tapped outputs are read back from the device: the
    // instances stay on the GPU and the previews are lit).
    let mut taps = vec![
        open_tap(&mut c, G_PROJECTOR, POSTERIZE).await,
        open_tap(&mut c, G_PLASMA, OVER).await,
    ];
    if gpu != GpuMode::Off {
        taps.push(open_tap(&mut c, G_SHADER, SHADER).await);
        taps.push(open_tap(&mut c, G_KALEIDO, KALEIDO_PROJECT).await);
    }
    for tap in taps {
        let f = c
            .node_frame_until(|f| f.stream_id == tap && lit_texels(f) > 16)
            .await;
        assert_eq!((f.image.w, f.image.h), (16, 8));
    }

    // Clip slots: the projector track never goes dark; after launching slot 2 (the 4 Hz
    // strobe, no limiter) its strip alternates between dark and lit.
    let projector = format!("/tracks/{T_PROJECTOR}");
    let before = peaks_over(&mut c, &projector, Duration::from_millis(1500)).await;
    assert!(
        !before.is_empty() && before.iter().all(|p| *p > 0.02),
        "{before:?}"
    );
    c.ok(
        "live.set",
        json!({"path": format!("/tracks/{T_PROJECTOR}/session/slot"), "value": 2}),
    )
    .await;
    let mut strobe = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !(strobe.iter().any(|p: &f64| *p < 0.005) && strobe.iter().any(|p| *p > 0.05)) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the strobe clip never flashed: {strobe:?}"
        );
        strobe.extend(peaks_over(&mut c, &projector, Duration::from_millis(500)).await);
    }
    c.ok(
        "live.set",
        json!({"path": format!("/tracks/{T_PROJECTOR}/session/slot"), "value": 1}),
    )
    .await;

    // Insert bypass and mix are live params of the running mixer.
    let insert = format!("/tracks/{T_PLASMA}/inserts/01JNG000000000000000FX0001");
    c.ok(
        "live.set",
        json!({"path": format!("{insert}/bypass"), "value": true}),
    )
    .await;
    c.ok(
        "live.set",
        json!({"path": format!("{insert}/bypass"), "value": false}),
    )
    .await;

    // Exposed param of the linked subgraph: `size` maps through Linear(0.2, 1.6) onto the
    // expanded inner sphere's radius (0.35 → 0.69), and an edit recompiles it (1.0 → 1.6).
    let inner = derived_node_id(
        RINGS_HOST.parse().unwrap(),
        SPHERE.parse::<NodeId>().unwrap(),
    );
    let radius = plasma_param(&inner.to_string(), "radius");
    wait_compiled(&mut c, &radius, 0.69).await;
    c.ok(
        "cmd.apply",
        graph_cmd(
            1,
            json!({"op": "set_param", "graph": G_PLASMA, "node": RINGS_HOST,
                   "param": "size", "value": 1.0}),
        ),
    )
    .await;
    wait_compiled(&mut c, &radius, 1.6).await;

    // Preset recall writes the preset's values as one undoable edit; the live param takes the
    // value-only path into the running instance's slot (no recompile), and undo restores it.
    let speed_doc = format!("/graphs/{G_PLASMA}/nodes/{PLASMA}/params/speed");
    let (_, speed_slot) = compiled_param(&mut c, &plasma_param(PLASMA, "speed")).await;
    c.ok(
        "stream.open",
        json!({"kind": "values", "rate_hz": 30, "params": {"slots": [speed_slot]}}),
    )
    .await;
    let near = |want: f32| move |v: [f32; 4]| (v[0] - want).abs() < 1e-6;
    c.value_until(speed_slot, near(0.06)).await;
    c.ok(
        "cmd.apply",
        graph_cmd(
            2,
            json!({"op": "recall_preset", "graph": G_PLASMA, "preset": PRESET_HOT}),
        ),
    )
    .await;
    assert_eq!(doc_value(&mut c, &speed_doc).await, json!(0.4));
    let color = doc_value(
        &mut c,
        &format!("/graphs/{G_PLASMA}/nodes/{PLASMA}/params/color_2"),
    )
    .await;
    assert_eq!(color, json!([1.0, 0.15, 0.0, 0.0]));
    c.value_until(speed_slot, near(0.4)).await;
    c.ok("undo", json!({})).await;
    assert_eq!(doc_value(&mut c, &speed_doc).await, json!(0.06));
    c.value_until(speed_slot, near(0.06)).await;

    // Shader hot reload: editing the WGSL file next to the project (the node's `file` param
    // is relative to the project) replaces the node's source through an undoable system
    // command; an invalid edit is rejected, reported at the node, and the last good source
    // stays.
    let source_path = format!("/graphs/{G_SHADER}/nodes/{SHADER}/params/source");
    let original = doc_value(&mut c, &source_path).await;
    let edited = original
        .as_str()
        .unwrap()
        .replace("w * 0.3, w * 0.1", "w * 0.5, w * 0.2");
    assert_ne!(edited, original.as_str().unwrap());
    std::fs::write(&shader_file, &edited).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while doc_value(&mut c, &source_path).await != json!(edited) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the shader edit was never reloaded"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ty = doc_value(&mut c, &format!("/graphs/{G_SHADER}/nodes/{SHADER}/ty")).await;
    assert_eq!(
        ty,
        json!(lux_graph::shader_node::shader_type_ref(&edited)),
        "the node type follows the source hash"
    );
    std::fs::write(&shader_file, "//! @kind pixel\nfn pixel( {").unwrap();
    // The bad file is read within a few polls and rejected; the good source stays, and the node
    // reports the rejected edit (02 §18 F3) next to the backend's own diagnostics.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let d = loop {
        let d = graph_diagnostics(&mut c, G_SHADER).await;
        if d.iter().any(|(s, code)| s == "Error" && code == "E0701") {
            break d;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the rejected edit was never reported: {d:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(doc_value(&mut c, &source_path).await, json!(edited));
    assert!(
        d.iter().all(|(s, code)| s != "Error"
            || code == "E0701"
            || (gpu == GpuMode::Off && code == "E0501")),
        "unexpected errors: {d:?}"
    );
    // Restoring the running source clears the report.
    std::fs::write(&shader_file, &edited).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while graph_diagnostics(&mut c, G_SHADER)
        .await
        .iter()
        .any(|(_, code)| code == "E0701")
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the report was never cleared"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    drop(c);
    let report = served.stop();
    drop(cap);
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn showcase_runs_over_the_api_on_the_cpu() {
    showcase_session(GpuMode::Off, "showcase-ws-cpu").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn showcase_runs_over_the_api_on_the_gpu() {
    if gpu_or_skip("showcase_runs_over_the_api_on_the_gpu").is_none() {
        return;
    }
    showcase_session(GpuMode::Require, "showcase-ws-gpu").await;
}
