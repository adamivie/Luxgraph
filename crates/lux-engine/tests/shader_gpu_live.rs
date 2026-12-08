//! WGSL shader nodes live on the GPU backend over the WebSocket API (02 §10.4, 01-10; M1c-B1
//! §6, §10.3): a served engine plays a shader graph whose source lives in a project-relative
//! file.
//!
//! * The master output carries the shader's colour (the shader runs on the device).
//! * `node_tap` previews read the shader's output without moving its instance off the GPU (the
//!   tapped register is read back): the master stays lit while the tap is open. A shader graph
//!   that no track plays previews through its preview instance, also on the GPU.
//! * Hot reload while playing: editing the file swaps the running program (the master and the
//!   tap follow the new colour); a directive-only edit keeps the output; an invalid edit is
//!   rejected, the last good program keeps running and `graph.diagnostics` reports the edit's
//!   error with its span until the file is reverted; an edit storm settles on the last save.
//!
//! Needs an adapter: CI runs it on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere it skips loudly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::ws::{Client, NodeFrame, Pixels, Served, backend_options};
use common::{TempDir, copy_dir, example_dir};
use lux_core::rt::RtGuardAlloc;
use lux_engine::GpuMode;
use lux_graph::shader_node::shader_type_ref;
use lux_render::gpu::testenv::gpu_or_skip;
use serde_json::{Value, json};

/// Counts allocations inside real-time sections (the engine's `rt_violations`, asserted 0).
#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

const G_PLAYED: &str = "01JFG000000000000000GR0001";
const G_FREE: &str = "01JSV000000000000000GR0002";
const N_PLAYED: &str = "01JSV000000000000000ND0001";
const N_FREE: &str = "01JSV000000000000000ND0002";

/// A Field shader painting every pixel `(r, g, b)` · `gain`.
fn solid(r: f32, g: f32, b: f32) -> String {
    format!(
        "//! lux.node name=\"Live\"
//! lux.param gain : f32 = 1.0 range(0, 4) label(\"Gain\")
struct Params {{ gain: f32 }}
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {{
    return vec4<f32>({r:?}, {g:?}, {b:?}, 0.0) * params.gain;
}}
"
    )
}

/// First-light whose only track plays `G_PLAYED` = the shader of `shaders/live.wgsl` → output.
fn live_project(dir: &Path, source: &str) -> std::path::PathBuf {
    let p = dir.join("first-light");
    copy_dir(&example_dir(), &p);
    std::fs::create_dir_all(p.join("shaders")).unwrap();
    std::fs::write(p.join("shaders/live.wgsl"), source).unwrap();
    std::fs::write(p.join("shaders/free.wgsl"), solid(0.0, 0.0, 0.5)).unwrap();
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

/// Opaque texels of a tap thumbnail with channels `lit` as in [`all_pixels`].
fn tap_texels(f: &NodeFrame, lit: [bool; 3]) -> usize {
    f.data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|t| {
            t[3] == 255
                && t[..3]
                    .iter()
                    .zip(lit)
                    .all(|(v, on)| if on { *v > 32 } else { *v < 8 })
        })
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

async fn doc_value(c: &mut Client, path: &str) -> Value {
    c.ok("doc.get", json!({ "path": path })).await["value"].clone()
}

async fn errors_of(c: &mut Client, graph: &str) -> Vec<Value> {
    let r = c.ok("graph.diagnostics", json!({ "graph": graph })).await;
    r["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["diagnostic"]["severity"] == "Error")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn shaders_play_preview_and_hot_reload_on_the_gpu() {
    if gpu_or_skip("shaders_play_preview_and_hot_reload_on_the_gpu").is_none() {
        return;
    }
    let home = TempDir::new("shader-gpu-live");
    let red = solid(0.5, 0.0, 0.0);
    let project = live_project(home.path(), &red);
    let file = project.join("shaders/live.wgsl");
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = GpuMode::Require;
    opts.engine.play = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;
    let status = c.ok("sys.status", json!({})).await;
    assert_eq!(status["backend"]["kind"], "gpu", "{status}");
    assert!(errors_of(&mut c, G_PLAYED).await.is_empty());

    // The master carries the shader's colour.
    c.ok(
        "stream.open",
        json!({"kind": "pixels", "rate_hz": 30, "params": {"format": "rgb8"}}),
    )
    .await;
    c.pixels_until(|p| all_pixels(p, [true, false, false]))
        .await;

    // A tap on the played shader node: its preview is lit, and the instance stays on the GPU
    // (a CPU fallback would render the GPU-only node black and darken the master).
    let tap = open_tap(&mut c, G_PLAYED, N_PLAYED).await;
    let tapped = c
        .node_frame_until(|f| f.stream_id == tap && tap_texels(f, [true, false, false]) > 16)
        .await;
    // Frames of the epoch compiled with the tap (or later) are still lit.
    c.pixels_until(|p| p.epoch >= tapped.epoch && all_pixels(p, [true, false, false]))
        .await;

    // A shader graph that no track plays previews through its preview instance, on the GPU.
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [{"kind": "graph", "args": {
            "op": "add_graph",
            "graph": { "schema": "luxgraph/graph@1.0.0", "id": G_FREE, "name": "Free",
                       "nodes": {}, "edges": {} }
        }}]}),
    )
    .await;
    c.ok(
        "cmd.apply",
        json!({"seq": 2, "commands": [{"kind": "graph", "args": {
            "op": "add_shader_node", "graph": G_FREE, "id": N_FREE,
            "file": "shaders/free.wgsl", "pos": [0.0, 0.0]
        }}]}),
    )
    .await;
    let free_out = "01JSV000000000000000ND0008";
    for (seq, args) in [
        (
            3,
            json!({"op": "add_node", "graph": G_FREE, "node": {
                "id": free_out, "ty": "lux.struct.graph_output@1", "pos": [200.0, 0.0] }}),
        ),
        (
            4,
            json!({"op": "connect", "graph": G_FREE, "edge": {
                "id": "01JSV000000000000000ED0002",
                "from": {"node": N_FREE, "port": {"Out": "out"}},
                "to": {"node": free_out, "port": {"In": "in"}} }}),
        ),
    ] {
        c.ok(
            "cmd.apply",
            json!({"seq": seq, "commands": [{"kind": "graph", "args": args}]}),
        )
        .await;
    }
    let free_tap = open_tap(&mut c, G_FREE, N_FREE).await;
    c.node_frame_until(|f| f.stream_id == free_tap && tap_texels(f, [false, false, true]) > 16)
        .await;

    // Hot reload while playing: the file's new colour reaches the master and the tap.
    let green = solid(0.0, 0.5, 0.0);
    std::fs::write(&file, &green).unwrap();
    c.pixels_until(|p| all_pixels(p, [false, true, false]))
        .await;
    c.node_frame_until(|f| f.stream_id == tap && tap_texels(f, [false, true, false]) > 16)
        .await;
    let ty_path = format!("/graphs/{G_PLAYED}/nodes/{N_PLAYED}/ty");
    assert_eq!(
        doc_value(&mut c, &ty_path).await,
        json!(shader_type_ref(&green))
    );

    // A directive-only edit (another range and label) reloads without changing the output.
    let relabelled = green.replace(
        "range(0, 4) label(\"Gain\")",
        "range(0, 8) label(\"Level\")",
    );
    std::fs::write(&file, &relabelled).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while doc_value(&mut c, &ty_path).await != json!(shader_type_ref(&relabelled)) {
        assert!(tokio::time::Instant::now() < deadline, "never reloaded");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    c.pixels_until(|p| all_pixels(p, [false, true, false]))
        .await;

    // An invalid edit is rejected: the last good program keeps running, and the node reports
    // the edit's error with its line / column (02 §10.4, §18 F3) until the file is fixed.
    std::fs::write(
        &file,
        "fn field(ctx: LuxCtx) -> vec4<f32> { return nope; }\n",
    )
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let errors = loop {
        let e = errors_of(&mut c, G_PLAYED).await;
        if !e.is_empty() {
            break e;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "rejected edit never reported"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(errors.len(), 1, "{errors:?}");
    let d = &errors[0]["diagnostic"];
    assert_eq!(d["code"], "E0701", "{d}");
    assert_eq!(
        d["target"],
        format!("/graphs/{G_PLAYED}/nodes/{N_PLAYED}"),
        "{d}"
    );
    assert!(
        d["message"]
            .as_str()
            .unwrap()
            .contains("last good version running"),
        "{d}"
    );
    assert_eq!(d["span"]["line"], 1, "{d}");
    assert_eq!(d["span"]["col"], 45, "{d}");
    assert_eq!(
        doc_value(&mut c, &ty_path).await,
        json!(shader_type_ref(&relabelled))
    );
    c.pixels_until(|p| all_pixels(p, [false, true, false]))
        .await;
    // Reverting the file to the running source clears the report.
    std::fs::write(&file, &relabelled).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !errors_of(&mut c, G_PLAYED).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "report never cleared"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Edit storm while playing: many saves in quick succession, valid and invalid mixed,
    // faster than the watcher polls. The engine settles on the last version, reports nothing
    // stale, and the RT threads never allocate (checked at the end).
    let last = solid(0.0, 0.0, 0.5);
    for k in 0..40 {
        let text = match k % 4 {
            0 => solid(0.5, 0.0, 0.0),
            1 => "fn field(ctx: LuxCtx) -> vec4<f32> { return ; }\n".to_owned(),
            2 => solid(0.0, 0.5, 0.0).replace("range(0, 4)", &format!("range(0, {})", k + 4)),
            _ => solid(0.5, 0.5, 0.0),
        };
        std::fs::write(&file, text).unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    std::fs::write(&file, &last).unwrap();
    c.pixels_until(|p| all_pixels(p, [false, false, true]))
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while doc_value(&mut c, &ty_path).await != json!(shader_type_ref(&last)) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "storm never settled"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(errors_of(&mut c, G_PLAYED).await.is_empty());

    drop(c);
    let report = served.stop();
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}

/// An Image shader (02 §10.4) painting its whole `width`×`height` texture `(r, g, b)`.
fn image(width: u32, height: u32, r: f32, g: f32, b: f32) -> String {
    format!(
        "//! lux.node name=\"Picture\"
//! lux.output out : texture size({width}, {height})
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {{
    return vec4<f32>({r:?}, {g:?}, {b:?}, 1.0);
}}
"
    )
}

/// `live_project` with the played graph = the Image shader of `shaders/live.wgsl` →
/// `lux.conv.project@1` → output.
fn image_project(dir: &Path, source: &str) -> std::path::PathBuf {
    let p = live_project(dir, source);
    let project_node = "01JSV000000000000000ND0007";
    let out = "01JSV000000000000000ND0009";
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": G_PLAYED,
        "name": "Live image shader",
        "nodes": {
            N_PLAYED: { "id": N_PLAYED, "ty": shader_type_ref(source),
                        "params": { "source": source, "file": "shaders/live.wgsl" },
                        "pos": [0.0, 0.0] },
            project_node: { "id": project_node, "ty": "lux.conv.project@1", "pos": [100.0, 0.0] },
            out: { "id": out, "ty": "lux.struct.graph_output@1", "pos": [200.0, 0.0] }
        },
        "edges": {
            "01JSV000000000000000ED0001": {
                "id": "01JSV000000000000000ED0001",
                "from": { "node": N_PLAYED, "port": { "Out": "out" } },
                "to": { "node": project_node, "port": { "In": "in" } } },
            "01JSV000000000000000ED0003": {
                "id": "01JSV000000000000000ED0003",
                "from": { "node": project_node, "port": { "Out": "out" } },
                "to": { "node": out, "port": { "In": "in" } } }
        },
        "settings": { "seed": 1 }
    });
    std::fs::write(
        p.join(format!("content/graphs/{G_PLAYED}.json")),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    p
}

/// 02 §10.4, "the previous pipeline stays live until the new one validates", served: a hot
/// reload to a source naga accepts but the device rejects (an Image output wider than the
/// adapter's `max_texture_dimension_2d`) keeps the last good program on the master, and
/// `graph.diagnostics` reports the rejection (E0707) at the node until the file is reverted; a
/// valid edit then replaces the program.
#[tokio::test(flavor = "multi_thread")]
async fn gpu_rejected_hot_reload_keeps_the_last_good_program_live() {
    let Some(ctx) = gpu_or_skip("gpu_rejected_hot_reload_keeps_the_last_good_program_live") else {
        return;
    };
    let too_wide = ctx.device.limits().max_texture_dimension_2d + 1;
    let home = TempDir::new("shader-gpu-rejected");
    let red = image(64, 32, 0.5, 0.0, 0.0);
    let project = image_project(home.path(), &red);
    let file = project.join("shaders/live.wgsl");
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = GpuMode::Require;
    opts.engine.play = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;
    assert_eq!(
        c.ok("sys.status", json!({})).await["backend"]["kind"],
        "gpu"
    );
    assert!(errors_of(&mut c, G_PLAYED).await.is_empty());
    c.ok(
        "stream.open",
        json!({"kind": "pixels", "rate_hz": 30, "params": {"format": "rgb8"}}),
    )
    .await;
    c.pixels_until(|p| all_pixels(p, [true, false, false]))
        .await;

    // naga accepts the edit; the device rejects its pipeline. The document takes the new
    // source, the master keeps the last good program, and the node reports the rejection.
    let rejected = image(too_wide, 1, 0.0, 0.5, 0.0);
    std::fs::write(&file, &rejected).unwrap();
    let ty_path = format!("/graphs/{G_PLAYED}/nodes/{N_PLAYED}/ty");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let errors = loop {
        let e = errors_of(&mut c, G_PLAYED).await;
        if !e.is_empty() {
            break e;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "rejected build never reported"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(errors.len(), 1, "{errors:?}");
    let d = &errors[0]["diagnostic"];
    assert_eq!(d["code"], "E0707", "{d}");
    assert_eq!(
        d["target"],
        format!("/graphs/{G_PLAYED}/nodes/{N_PLAYED}"),
        "{d}"
    );
    let message = d["message"].as_str().unwrap();
    assert!(message.contains("GPU pipeline rejected shader"), "{d}");
    assert!(message.contains("max_texture_dimension_2d"), "{d}");
    assert!(
        message.contains("the last good version keeps running"),
        "{d}"
    );
    assert_eq!(
        doc_value(&mut c, &ty_path).await,
        json!(shader_type_ref(&rejected))
    );
    let status = c.ok("sys.status", json!({})).await;
    assert_eq!(
        status["backend"]["kind"], "gpu",
        "no CPU fallback: {status}"
    );
    // Frames rendered after the report still carry the last good program (never black).
    let reported = c.pixels().await.epoch;
    for _ in 0..10 {
        let p = c.pixels().await;
        assert!(p.epoch >= reported);
        assert!(all_pixels(&p, [true, false, false]), "{p:?}");
    }

    // Reverting the file clears the report; a valid edit replaces the program.
    std::fs::write(&file, &red).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !errors_of(&mut c, G_PLAYED).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "report never cleared"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    std::fs::write(&file, image(32, 16, 0.0, 0.0, 0.5)).unwrap();
    c.pixels_until(|p| all_pixels(p, [false, false, true]))
        .await;
    assert!(errors_of(&mut c, G_PLAYED).await.is_empty());

    drop(c);
    let report = served.stop();
    assert_eq!(
        report.render_rt_violations + report.output_rt_violations,
        0,
        "RT threads allocated"
    );
}
