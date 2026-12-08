//! M1c A2 E7: track preview taps (07 §12.3) over a real WebSocket. A `pixels` stream with
//! `tap: "track"` shows one mixer track's output (after opacity and intensity, before it is
//! blended into the master), follows its track across reorders, and at most 8 distinct
//! tracks are tapped at a time. The taps stream on the CPU backend and on the GPU backend
//! (readback lanes of the GPU mixer's strip outputs, `GpuMode::Require`; skipped without an
//! adapter, lavapipe in CI).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::ids::{TRACK1, TRACK2};
use common::ws::{Client, Pixels, Served, backend_options, srgb};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use lux_engine::GpuMode;
use lux_render::gpu::testenv::gpu_or_skip;
use serde_json::{Value, json};

const WARM: [f32; 3] = [0.4, 0.2, 0.0];
const MIXED: [f32; 3] = [0.4, 0.2, 0.6];
/// The "Blue" track at its 0.6 opacity.
const BLUE: [f32; 3] = [0.0, 0.0, 0.6];
const BLACK: [u8; 3] = [0, 0, 0];
const BUSY: i64 = -32011;

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
}

fn all_close(px: &[[u8; 3]], want: [u8; 3]) -> bool {
    px.iter().all(|p| close(*p, want))
}

const LEN: usize = GOLDEN_LINE_PX + GOLDEN_MATRIX_PX;

/// The Blue track alone: black line, blue matrix.
fn blue_only(p: &Pixels) -> bool {
    p.rgb.len() == LEN
        && all_close(&p.rgb[..GOLDEN_LINE_PX], BLACK)
        && all_close(&p.rgb[GOLDEN_LINE_PX..], srgb(BLUE))
}

/// The Warm track alone: warm everywhere.
fn warm_only(p: &Pixels) -> bool {
    p.rgb.len() == LEN && all_close(&p.rgb, srgb(WARM))
}

/// The master: warm line, warm + blue matrix.
fn master(p: &Pixels) -> bool {
    p.rgb.len() == LEN
        && all_close(&p.rgb[..GOLDEN_LINE_PX], srgb(WARM))
        && all_close(&p.rgb[GOLDEN_LINE_PX..], srgb(MIXED))
}

fn track_tap(params: Value) -> Value {
    let mut p = json!({"tap": "track", "format": "rgb8"});
    if let (Some(o), Some(extra)) = (p.as_object_mut(), params.as_object()) {
        o.extend(extra.clone());
    }
    json!({"kind": "pixels", "rate_hz": 60, "params": p})
}

#[tokio::test(flavor = "multi_thread")]
async fn track_tap_streams_one_tracks_output() {
    tap_session(GpuMode::Off, "track-tap").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn track_tap_streams_one_tracks_output_on_the_gpu() {
    if gpu_or_skip("track_tap_streams_one_tracks_output_on_the_gpu").is_none() {
        return;
    }
    tap_session(GpuMode::Require, "track-tap-gpu").await;
}

async fn tap_session(gpu: GpuMode, name: &str) {
    let home = TempDir::new(name);
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let mut opts = backend_options(&proj, home.path());
    opts.engine.gpu = gpu;
    let served = Served::start(opts);

    // One stream per client (each client decodes one pixels stream).
    let mut blue = Client::connect(served.addr, &served.token).await;
    let status = blue.ok("sys.status", json!({})).await;
    let kind = if gpu == GpuMode::Off { "cpu" } else { "gpu" };
    assert_eq!(status["backend"]["kind"], kind, "{status}");
    blue.ok("stream.open", track_tap(json!({"track_id": TRACK2})))
        .await;
    blue.pixels_until(blue_only).await;

    // The legacy index names the content track at that position in document order.
    let mut warm = Client::connect(served.addr, &served.token).await;
    warm.ok("stream.open", track_tap(json!({"track": 0}))).await;
    warm.pixels_until(warm_only).await;

    // The master is unaffected and differs from both taps.
    let mut m = Client::connect(served.addr, &served.token).await;
    m.ok("stream.open", json!({"kind": "pixels", "rate_hz": 60}))
        .await;
    m.pixels_until(master).await;

    // Taps scale by the track's live opacity, like the master blend.
    let list = m.ok("params.list", json!({})).await;
    let opacity = list["params"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["path"].as_str())
        .find(|p| p.contains(TRACK2) && p.ends_with("/opacity"))
        .unwrap()
        .to_owned();
    m.ok("live.set", json!({"path": opacity, "value": 0.0}))
        .await;
    blue.pixels_until(|p| p.rgb.len() == LEN && all_close(&p.rgb, BLACK))
        .await;
    m.ok("live.release", json!({"path": opacity})).await;
    blue.pixels_until(blue_only).await;

    // A muted track shows black, and its picture again when unmuted.
    let mute = opacity.replace("/opacity", "/mute");
    m.ok("live.set", json!({"path": mute, "value": true})).await;
    blue.pixels_until(|p| p.rgb.len() == LEN && all_close(&p.rgb, BLACK))
        .await;
    m.ok("live.release", json!({"path": mute})).await;
    blue.pixels_until(blue_only).await;
    warm.pixels_until(warm_only).await;

    // Errors: unknown id, malformed id, index past the content tracks.
    let e = m
        .call(
            "stream.open",
            track_tap(json!({"track_id": "01JGD0000000000000000TR0ZZ"})),
        )
        .await;
    assert_eq!(e["error"]["code"], -32004, "{e}");
    let e = m
        .call("stream.open", track_tap(json!({"track_id": "nope"})))
        .await;
    assert_eq!(e["error"]["data"]["path"], "track_id", "{e}");
    let e = m.call("stream.open", track_tap(json!({"track": 5}))).await;
    assert_eq!(e["error"]["data"]["path"], "track", "{e}");
    let msg = e["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("track 6") && msg.contains("2 content track"),
        "{msg}"
    );

    drop((blue, warm, m));
    let report = served.stop();
    drop(cap);
    assert_eq!(report.render_rt_violations, 0, "render thread allocated");
}

#[tokio::test(flavor = "multi_thread")]
async fn track_tap_follows_reorder() {
    let home = TempDir::new("track-tap-reorder");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));

    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("stream.open", track_tap(json!({"track_id": TRACK2})))
        .await;
    let before = c.pixels_until(blue_only).await;

    // Move Blue below Warm: a new epoch with other strip indices; the tap keeps showing Blue.
    let mv = json!({"seq": 1, "commands": [
        {"kind": "mixer", "args": {"op": "move_track", "track": TRACK2, "to": 0}}]});
    c.ok("cmd.apply", mv).await;
    let after = c
        .pixels_until(|p| p.epoch > before.epoch && blue_only(p))
        .await;
    assert!(after.epoch > before.epoch);

    // The legacy index now resolves to Blue (first in document order).
    let mut first = Client::connect(served.addr, &served.token).await;
    first
        .ok("stream.open", track_tap(json!({"track": 0})))
        .await;
    first.pixels_until(blue_only).await;
    let mut second = Client::connect(served.addr, &served.token).await;
    second
        .ok("stream.open", track_tap(json!({"track_id": TRACK1})))
        .await;
    second.pixels_until(warm_only).await;

    drop((c, first, second));
    served.stop();
    drop(cap);
}

#[tokio::test(flavor = "multi_thread")]
async fn ninth_track_tap_is_busy() {
    let home = TempDir::new("track-tap-busy");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;

    // Seven more content tracks: nine in all.
    let ids: Vec<String> = (3..=9)
        .map(|n| format!("01JGD0000000000000000TR00{n}"))
        .collect();
    let commands: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({"kind": "mixer", "args": {"op": "add_track",
                "track": {"id": id, "name": format!("T{}", &id[id.len() - 1..])}}})
        })
        .collect();
    c.ok("cmd.apply", json!({"seq": 1, "commands": commands}))
        .await;

    let mut all: Vec<String> = vec![TRACK1.to_owned(), TRACK2.to_owned()];
    all.extend(ids);
    let mut streams = Vec::new();
    for (i, id) in all.iter().take(8).enumerate() {
        let r = c
            .call("stream.open", track_tap(json!({"track_id": id})))
            .await;
        assert!(r["error"].is_null(), "tap {i}: {r}");
        streams.push(r["result"]["stream_id"].as_u64().unwrap());
    }
    // A second stream of an already tapped track shares its buffer.
    let r = c
        .call("stream.open", track_tap(json!({"track_id": TRACK1})))
        .await;
    assert!(r["error"].is_null(), "{r}");
    // A ninth distinct track is refused.
    let e = c
        .call("stream.open", track_tap(json!({"track_id": all[8]})))
        .await;
    assert_eq!(e["error"]["code"], BUSY, "{e}");
    // The refusal names what holds the buffers (A2 deviation 11).
    let msg = e["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("track preview buffers") && msg.contains("\"Blue\""),
        "{msg}"
    );

    // Closing the only stream of one track frees a buffer for the ninth.
    // (Blue's stream is its track's only reader.)
    c.ok("stream.close", json!({"stream_id": streams[1]})).await;
    let r = c
        .call("stream.open", track_tap(json!({"track_id": all[8]})))
        .await;
    assert!(r["error"].is_null(), "{r}");

    drop(c);
    served.stop();
    drop(cap);
}

/// A2 deviation 12: removing a tapped track ends its stream with `stream.closed` naming the
/// track; the id is then free and an undo lets the track be tapped again.
#[tokio::test(flavor = "multi_thread")]
async fn removed_track_closes_its_stream() {
    let home = TempDir::new("track-tap-removed");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));

    let mut tap = Client::connect(served.addr, &served.token).await;
    let opened = tap
        .ok("stream.open", track_tap(json!({"track_id": TRACK2})))
        .await;
    let stream_id = opened["stream_id"].as_u64().unwrap();
    tap.pixels_until(blue_only).await;

    let mut editor = Client::connect(served.addr, &served.token).await;
    let rm = json!({"seq": 1, "commands": [
        {"kind": "mixer", "args": {"op": "remove_track", "track": TRACK2}}]});
    editor.ok("cmd.apply", rm).await;

    let note = tap.note("stream.closed").await["params"].clone();
    assert_eq!(note["stream_id"].as_u64(), Some(stream_id), "{note}");
    assert_eq!(note["kind"], "pixels", "{note}");
    assert_eq!(note["reason"], "target_removed", "{note}");
    assert_eq!(note["message"], "Track \"Blue\" was removed", "{note}");
    // The id is free: closing it again is NotFound.
    let e = tap
        .call("stream.close", json!({"stream_id": stream_id}))
        .await;
    assert_eq!(e["error"]["code"], -32004, "{e}");
    // The editor did not get the notification (only the stream's owner does).
    assert!(
        editor
            .note_within("stream.closed", std::time::Duration::from_millis(300))
            .await
            .is_none()
    );

    // Undo brings the track back; it can be tapped again.
    editor.ok("undo", json!({})).await;
    tap.ok("stream.open", track_tap(json!({"track_id": TRACK2})))
        .await;
    tap.pixels_until(blue_only).await;

    drop((tap, editor));
    served.stop();
    drop(cap);
}
