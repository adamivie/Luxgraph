//! A2 deviation 14 over a real WebSocket: a live value set while a structural edit
//! recompiles is not lost. Render discards events of another epoch; the engine re-sends the
//! values sent around a swap once Render runs the new epoch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::ids::TRACK2;
use common::ws::{Client, Pixels, Served, backend_options, srgb};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use serde_json::json;

const G2: &str = "01JGD0000000000000000GR002";
const WARM: [f32; 3] = [0.4, 0.2, 0.0];
const LEN: usize = GOLDEN_LINE_PX + GOLDEN_MATRIX_PX;

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
}

/// The master with the Blue track (added on the matrix) at `opacity`.
fn master_at(opacity: f32) -> impl Fn(&Pixels) -> bool {
    let line = srgb(WARM);
    let matrix = srgb([WARM[0], WARM[1], WARM[2] + opacity]);
    move |p: &Pixels| {
        p.rgb.len() == LEN
            && p.rgb[..GOLDEN_LINE_PX].iter().all(|px| close(*px, line))
            && p.rgb[GOLDEN_LINE_PX..].iter().all(|px| close(*px, matrix))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_during_recompile_lands() {
    let home = TempDir::new("live-race");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("stream.open", json!({"kind": "pixels", "rate_hz": 60}))
        .await;
    let list = c.ok("params.list", json!({})).await;
    let opacity = list["params"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["path"].as_str())
        .find(|p| p.contains(TRACK2) && p.ends_with("/opacity"))
        .unwrap()
        .to_owned();
    let mut epoch = c.pixels_until(master_at(0.6)).await.epoch;

    // Each round: a structural edit (a recompile and a swap), the live set right behind it
    // (resolved against the old epoch, reaching Render around the swap), then the picture must
    // show the value on the new epoch.
    for (round, value) in [0.0f32, 1.0, 0.0, 1.0, 0.0, 1.0].into_iter().enumerate() {
        let node = format!("01JGD0000000000000000NX{round:03}");
        let add = json!({"seq": round + 1, "commands": [{"kind": "graph", "args": {
            "op": "add_node", "graph": G2,
            "node": {"id": node, "ty": "lux.gen.solid@1", "pos": [0.0, 0.0]}
        }}]});
        c.send("cmd.apply", add).await;
        c.ok("live.set", json!({"path": opacity, "value": value}))
            .await;
        let want = master_at(value);
        let before = epoch;
        epoch = c.pixels_until(|p| p.epoch > before && want(p)).await.epoch;
    }

    drop(c);
    let report = served.stop();
    drop(cap);
    assert_eq!(report.render_rt_violations, 0, "render thread allocated");
}
