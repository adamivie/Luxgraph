//! `node_tap` streams end to end over a real WebSocket (M1d 01-10, 07 R14): `stream.open`
//! validates the target and allocates a tap slot, the next compile materializes the tapped
//! output, Render copies it into the preview bus and the Preview thread encodes kind-3 LXB1
//! thumbnails whose texels match the CPU reference of that node output; edits keep the tap
//! live, and `stream.close` frees the slot (a reopened tap streams again).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::ws::{Client, NodeFrame, Served, backend_options};
use common::{Capture, TempDir, golden_project};
use lux_api::stream::image::ImageCodec;
use lux_engine::node_tap::{ThumbGeometry, Thumbnailer};
use lux_engine::{EngineOptions, GpuMode, prepare};
use serde_json::{Value, json};

const G2: &str = "01JGD0000000000000000GR002";
/// Solid blue generator of graph 2.
const SOLID: &str = "01JGD0000000000000000ND011";
/// Selection mask (blue on the matrix only) of graph 2.
const MASK: &str = "01JGD0000000000000000ND013";
const W: u16 = 16;
const H: u16 = 8;
const LINE_PX: usize = common::GOLDEN_LINE_PX;
const PIXELS: usize = common::GOLDEN_LINE_PX + common::GOLDEN_MATRIX_PX;

/// The CPU reference thumbnail of a node output frame (linear RGBW per pixel, stage order).
struct Reference {
    geom: Arc<ThumbGeometry>,
    thumbs: Thumbnailer,
}

impl Reference {
    fn new(project: &std::path::Path) -> Self {
        let mut p = prepare(&EngineOptions::new(project)).unwrap();
        let swap = p.compiler.compile(&p.document, 50.0).unwrap();
        let table = swap.show.stage.table();
        assert_eq!(table.len as usize, PIXELS);
        Self {
            geom: Arc::new(ThumbGeometry::new(swap.show.epoch, table)),
            thumbs: Thumbnailer::default(),
        }
    }

    fn thumb(&mut self, frame: &[[f32; 4]]) -> Vec<u8> {
        let mut out = Vec::new();
        self.thumbs.rasterize(&self.geom, W, H, frame, &mut out);
        out
    }

    /// `lux.gen.solid` of `rgb` on every pixel.
    fn solid(&mut self, rgb: [f32; 3]) -> Vec<u8> {
        let px = [rgb[0], rgb[1], rgb[2], 0.0];
        self.thumb(&[px; PIXELS])
    }

    /// `rgb` masked to the matrix (the line pixels are black).
    fn masked(&mut self, rgb: [f32; 3]) -> Vec<u8> {
        let mut frame = [[0.0; 4]; PIXELS];
        for px in &mut frame[LINE_PX..] {
            *px = [rgb[0], rgb[1], rgb[2], 0.0];
        }
        self.thumb(&frame)
    }
}

fn tap_params(node: &str, port: &str) -> Value {
    json!({
        "kind": "node_tap",
        "rate_hz": 30,
        "params": {"graph": G2, "node": node, "port": port, "preview": {"thumb": [W, H]}}
    })
}

async fn open_tap(c: &mut Client, node: &str) -> u16 {
    let r = c.ok("stream.open", tap_params(node, "out")).await;
    u16::try_from(r["stream_id"].as_u64().expect("stream id")).unwrap()
}

fn is(stream: u16, want: &[u8]) -> impl FnMut(&NodeFrame) -> bool + '_ {
    move |f| f.stream_id == stream && f.data == want
}

fn set_color(seq: u64, node: &str, rgb: [f32; 3]) -> Value {
    json!({"seq": seq, "commands": [{"kind": "graph", "args": {
        "op": "set_param", "graph": G2, "node": node, "param": "color", "value": rgb
    }}]})
}

async fn tap_session(gpu: GpuMode, name: &str) {
    let cap = Capture::start();
    let home = TempDir::new(name);
    let project = golden_project(home.path(), cap.ports, false);
    let mut reference = Reference::new(&project);
    let mut opts = backend_options(&project, home.path());
    opts.engine.gpu = gpu;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;

    // Control validates the target before the stream exists.
    let missing = c
        .call(
            "stream.open",
            tap_params("01JGD0000000000000000ND099", "out"),
        )
        .await;
    assert!(missing.get("error").is_some(), "unknown node: {missing}");
    let bad_port = c.call("stream.open", tap_params(MASK, "nope")).await;
    assert!(bad_port.get("error").is_some(), "unknown port: {bad_port}");

    // Two taps on graph 2: the mask (blue on the matrix) and its solid input (blue
    // everywhere); both thumbnails match the CPU reference texel for texel.
    let mask = open_tap(&mut c, MASK).await;
    let solid = open_tap(&mut c, SOLID).await;
    assert_ne!(mask, solid);
    let blue_masked = reference.masked([0.0, 0.0, 1.0]);
    let f = c.node_frame_until(is(mask, &blue_masked)).await;
    assert_eq!((f.image.w, f.image.h), (W, H));
    assert_eq!(f.image.codec, ImageCodec::Rgba8);
    assert_eq!(f.data.len(), usize::from(W) * usize::from(H) * 4);
    let blue = reference.solid([0.0, 0.0, 1.0]);
    let f = c.node_frame_until(is(solid, &blue)).await;
    let lit: Vec<_> = f
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|t| t[3] == 255)
        .collect();
    assert!(!lit.is_empty() && lit.iter().all(|t| **t == [0, 0, 255, 255]));

    // An edit of the tapped graph keeps both taps live and follows the new value.
    c.ok("cmd.apply", set_color(1, SOLID, [1.0, 0.0, 0.0]))
        .await;
    let red_masked = reference.masked([1.0, 0.0, 0.0]);
    let red = reference.solid([1.0, 0.0, 0.0]);
    c.node_frame_until(is(mask, &red_masked)).await;
    c.node_frame_until(is(solid, &red)).await;

    // Closing frees the slot: no more frames of that stream (after the in-flight ones),
    // the other tap keeps streaming.
    c.ok("stream.close", json!({"stream_id": mask})).await;
    while c
        .node_frame_within(Duration::from_millis(300))
        .await
        .is_some_and(|f| f.stream_id == mask)
    {}
    let mut others = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while let Some(f) = c
        .node_frame_within(deadline.saturating_duration_since(tokio::time::Instant::now()))
        .await
    {
        assert_ne!(f.stream_id, mask, "a closed tap stopped streaming");
        others += 1;
    }
    assert!(others > 0, "the remaining tap keeps streaming");

    // A reopened tap reuses the freed slot and streams the current value again.
    let again = open_tap(&mut c, MASK).await;
    c.node_frame_until(is(again, &red_masked)).await;
    c.ok("stream.close", json!({"stream_id": again})).await;
    c.ok("stream.close", json!({"stream_id": solid})).await;
    let closed = c.call("stream.close", json!({"stream_id": solid})).await;
    assert!(closed.get("error").is_some(), "closed twice: {closed}");
    drop(c);
    let report = served.stop();
    drop(cap);
    assert_eq!(report.render_rt_violations, 0, "render thread allocated");
}

#[tokio::test(flavor = "multi_thread")]
async fn node_tap_thumbnails_match_the_cpu_reference() {
    tap_session(GpuMode::Off, "tap-ws-cpu").await;
}

/// On the GPU backend (lavapipe in CI) a tapped instance falls back to the CPU
/// (`I01-GPU-FALLBACK`); its thumbnails are the same.
#[tokio::test(flavor = "multi_thread")]
async fn node_tap_thumbnails_match_on_the_gpu_backend() {
    tap_session(GpuMode::Auto, "tap-ws-gpu").await;
}

/// M1c-C1 X1: a node inside an inline subgraph is tapped by its document id plus the host
/// chain (`at`), edits addressed with `at` show up in its thumbnails, and removing the host
/// ends the stream with `stream.closed` naming the node and its subgraph (A2 deviation 12).
#[tokio::test(flavor = "multi_thread")]
async fn inline_subgraph_node_tap_streams_and_closes_with_its_host() {
    const HOST: &str = "01JGD0000000000000000ND0H1";
    let cap = Capture::start();
    let home = TempDir::new("tap-ws-inline");
    let project = golden_project(home.path(), cap.ports, false);
    let mut reference = Reference::new(&project);
    let served = Served::start(backend_options(&project, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;

    let group = json!({"seq": 1, "commands": [{"kind": "graph", "args": {
        "op": "group_into_subgraph", "graph": G2, "nodes": [SOLID], "host": HOST, "name": "Fill"
    }}]});
    c.ok("cmd.apply", group).await;

    // The document id alone no longer names a node of the graph; with the host chain it does.
    let flat = c.call("stream.open", tap_params(SOLID, "out")).await;
    assert!(
        flat.get("error").is_some(),
        "grouped node at the root: {flat}"
    );
    let mut params = tap_params(SOLID, "out");
    params["params"]["at"] = json!([HOST]);
    let r = c.ok("stream.open", params).await;
    let inner = u16::try_from(r["stream_id"].as_u64().unwrap()).unwrap();
    let blue = reference.solid([0.0, 0.0, 1.0]);
    c.node_frame_until(is(inner, &blue)).await;

    let red = json!({"seq": 2, "commands": [{"kind": "graph", "args": {
        "op": "set_param", "graph": G2, "at": [HOST], "node": SOLID, "param": "color",
        "value": [1.0, 0.0, 0.0]
    }}]});
    c.ok("cmd.apply", red).await;
    let red = reference.solid([1.0, 0.0, 0.0]);
    c.node_frame_until(is(inner, &red)).await;

    let remove = json!({"seq": 3, "commands": [{"kind": "graph", "args": {
        "op": "remove_nodes", "graph": G2, "nodes": [HOST]
    }}]});
    c.ok("cmd.apply", remove).await;
    let note = c.note("stream.closed").await["params"].clone();
    assert_eq!(note["stream_id"].as_u64(), Some(u64::from(inner)), "{note}");
    assert_eq!(note["kind"], "node_tap", "{note}");
    assert_eq!(note["reason"], "target_removed", "{note}");
    let msg = note["message"].as_str().unwrap();
    assert!(
        msg.contains("in subgraph \"Fill\"") && msg.ends_with("was removed"),
        "{msg}"
    );
    assert!(!msg.contains("01JGD"), "ids in {msg}");
    let closed = c.call("stream.close", json!({"stream_id": inner})).await;
    assert!(closed.get("error").is_some(), "closed twice: {closed}");

    drop(c);
    let report = served.stop();
    drop(cap);
    assert_eq!(report.render_rt_violations, 0, "render thread allocated");
}
