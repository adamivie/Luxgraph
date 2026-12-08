//! M1e end-to-end over the real WebSocket API with output armed to loopback receivers:
//! geometry edits take the fast path (same epoch, no output-plan rebuild, values continue),
//! topology edits install a new epoch, start-address edits move the line's bytes to the
//! pinned universe on the wire, the patch queries and one-click guardrail fixes, and test
//! patterns / identify cleared by panic.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::ids::{C_SACN, LINE, MATRIX};
use common::ws::{Client, Pixels, Served, backend_options, srgb};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use lux_output::decode::{Decoded, Protocol, decode};
use serde_json::{Value, json};

const WARM: [f32; 3] = [0.4, 0.2, 0.0];
/// The line's sACN bytes (linear encode, RGB): 0.4 → 102, 0.2 → 51.
const LINE_BYTES: [u8; 3] = [102, 51, 0];

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
}

fn line_warm(p: &Pixels) -> bool {
    p.rgb.len() >= GOLDEN_LINE_PX
        && p.rgb[..GOLDEN_LINE_PX]
            .iter()
            .all(|c| close(*c, srgb(WARM)))
}

/// True if `data` starts with `n` line pixels of `px`.
fn starts_with_px(data: &[u8], n: usize, px: [u8; 3]) -> bool {
    data.len() >= n * 3 && data[..n * 3].as_chunks::<3>().0.iter().all(|c| *c == px)
}

/// Waits (up to 10 s) for an sACN data packet satisfying `want(universe, data)`.
fn wait_sacn(cap: &Capture, what: &str, mut want: impl FnMut(u16, &[u8]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut last = None;
    while Instant::now() < deadline {
        let Some((p, b)) = cap.next(Duration::from_millis(50)) else {
            continue;
        };
        if p != Protocol::Sacn {
            continue;
        }
        if let Ok(Decoded::SacnData { universe, data, .. }) = decode(p, &b) {
            if want(universe, data) {
                return;
            }
            last = Some((universe, data.iter().take(12).copied().collect::<Vec<_>>()));
        }
    }
    panic!("no sACN packet {what}; last {last:?}");
}

/// Waits (up to 10 s) for `stage.layout` to satisfy `want`.
async fn wait_layout(c: &mut Client, mut want: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let l = c.ok("stage.layout", json!({})).await;
        if want(&l) {
            return l;
        }
        assert!(Instant::now() < deadline, "layout never matched: {l}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits (up to 10 s) for `engine.status` to satisfy `want`.
async fn wait_status(c: &mut Client, mut want: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = c.ok("engine.status", json!({})).await;
        if want(&s) {
            return s;
        }
        assert!(Instant::now() < deadline, "status never matched: {s}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits (up to 10 s) for the newest compiled patch to satisfy `want` (`patch.lookup` of
/// pixel 0).
async fn wait_lookup(c: &mut Client, mut want: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let r = c.ok("patch.lookup", json!({"pixel": 0})).await;
        if want(&r) {
            return r;
        }
        assert!(Instant::now() < deadline, "lookup never matched: {r}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn stage_cmd(seq: u64, args: Value) -> Value {
    json!({"seq": seq, "commands": [{"kind": "stage", "args": args}]})
}

fn line_run() -> Value {
    json!({"controller": C_SACN, "port": 0, "index": 0})
}

async fn boot(tag: &str) -> (TempDir, Capture, Served, Client) {
    let home = TempDir::new(tag);
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let mut opts = backend_options(&proj, home.path());
    opts.engine.arm = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok(
        "stream.open",
        json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
    )
    .await;
    c.pixels_until(line_warm).await;
    wait_sacn(&cap, "with the warm line on universe 7", |u, d| {
        u == 7 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES)
    });
    (home, cap, served, c)
}

#[tokio::test(flavor = "multi_thread")]
async fn stage_edits_while_outputting() {
    let (_home, cap, served, mut c) = boot("m1e-api-stage").await;
    let before = c.ok("stage.layout", json!({})).await;
    let first = c.pixels().await;

    // Geometry: positions move, nothing else is rebuilt (same epoch, same topology), and the
    // values keep flowing to the wire.
    c.ok(
        "cmd.apply",
        stage_cmd(
            1,
            json!({"op": "nudge_transform", "props": [LINE], "delta": [0.25, 0.0, 0.0]}),
        ),
    )
    .await;
    let moved = wait_layout(&mut c, |l| l["geom_version"] != before["geom_version"]).await;
    assert_eq!(
        moved["epoch"], before["epoch"],
        "geometry never rebuilds: {moved}"
    );
    assert_eq!(moved["topo_version"], before["topo_version"]);
    let px = c.pixels_until(line_warm).await;
    assert_eq!(px.epoch, first.epoch, "the same epoch keeps rendering");
    cap.drain();
    wait_sacn(&cap, "after the geometry edit", |u, d| {
        u == 7 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES)
    });

    // Topology: hiding two line nodes installs a new epoch with fewer pixels (per-pixel state
    // follows via PixelRemap: `stage_m1e.rs`); the remaining pixels keep their content.
    c.ok(
        "cmd.apply",
        stage_cmd(
            2,
            json!({"op": "set_hidden_nodes", "prop": LINE, "hidden": [{"start": 0, "end": 2}]}),
        ),
    )
    .await;
    let hidden = wait_layout(&mut c, |l| l["topo_version"] != before["topo_version"]).await;
    let total = GOLDEN_LINE_PX + GOLDEN_MATRIX_PX - 2;
    assert_eq!(hidden["len"].as_u64(), Some(total as u64), "{hidden}");
    assert_ne!(
        hidden["epoch"], before["epoch"],
        "a topology edit recompiles"
    );
    let px = c
        .pixels_until(|p| {
            p.rgb.len() == total
                && p.rgb[..GOLDEN_LINE_PX - 2]
                    .iter()
                    .all(|c| close(*c, srgb(WARM)))
        })
        .await;
    assert!(px.epoch > first.epoch);
    c.ok("undo", json!({})).await;
    wait_layout(&mut c, |l| {
        l["len"].as_u64() == Some((GOLDEN_LINE_PX + GOLDEN_MATRIX_PX) as u64)
    })
    .await;

    // Start address: pinning the line's run to universe 9 moves its bytes there on the wire.
    c.ok(
        "cmd.apply",
        stage_cmd(
            3,
            json!({
                "op": "set_start_address",
                "run": line_run(),
                "start": {"kind": "pin", "universe": 9, "channel": 1}
            }),
        ),
    )
    .await;
    let r = wait_lookup(&mut c, |r| r["addr"]["parts"][0]["universe"] == 9).await;
    assert_eq!(r["addr"]["controller"], C_SACN, "{r}");
    assert_eq!(r["addr"]["parts"][0]["channel"], 1, "{r}");
    cap.drain();
    wait_sacn(&cap, "with the line on universe 9", |u, d| {
        u == 9 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES)
    });
    // Channel alignment: start at channel 4 shifts the line one pixel into the universe.
    c.ok(
        "cmd.apply",
        stage_cmd(
            4,
            json!({
                "op": "set_start_address",
                "run": line_run(),
                "start": {"kind": "pin", "universe": 9, "channel": 4}
            }),
        ),
    )
    .await;
    wait_lookup(&mut c, |r| r["addr"]["parts"][0]["channel"] == 4).await;
    let found = c
        .ok("patch.find", json!({"universe": 9, "channel": 4}))
        .await;
    assert_eq!(found["pixel"], 0, "{found}");
    assert_eq!(found["controller"], C_SACN, "{found}");
    cap.drain();
    wait_sacn(&cap, "with the line at channel 4 of universe 9", |u, d| {
        u == 9
            && d.len() >= 3 + GOLDEN_LINE_PX * 3
            && starts_with_px(&d[3..], GOLDEN_LINE_PX, LINE_BYTES)
    });
    let summary = c.ok("patch.summary", json!({"controller": C_SACN})).await;
    assert_eq!(
        summary["controllers"][0]["pixels"], GOLDEN_LINE_PX as u64,
        "{summary}"
    );

    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn guardrail_fix_over_the_api() {
    let (_home, cap, served, mut c) = boot("m1e-api-fix").await;
    let none = c.ok("patch.guardrails", json!({})).await;
    assert_eq!(
        none["guardrails"].as_array().map(Vec::len),
        Some(0),
        "{none}"
    );

    // A mirror run of the matrix pinned onto the line's universe 7 / channel 1: S0806.
    c.ok(
        "cmd.apply",
        stage_cmd(
            1,
            json!({
                "op": "patch_run",
                "controller": C_SACN,
                "port": 0,
                "index": 1,
                "run": {"String": {
                    "emitter": {"Prop": MATRIX}, "string": 0, "mirror": true,
                    "start": {"kind": "pin", "universe": 7, "channel": 1}
                }}
            }),
        ),
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let g = loop {
        let g = c.ok("patch.guardrails", json!({})).await;
        if g["guardrails"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x["diagnostic"]["code"] == "S0806"))
        {
            break g;
        }
        assert!(Instant::now() < deadline, "no S0806: {g}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let overlap = g["guardrails"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["diagnostic"]["code"] == "S0806")
        .unwrap()
        .clone();
    let fixes = overlap["fixes"].as_array().unwrap();
    assert!(!fixes.is_empty(), "{overlap}");
    let fix = fixes
        .iter()
        .position(|f| f["label"].as_str().is_some_and(|l| l.contains("universe")))
        .unwrap_or(0);
    let applied = c
        .ok(
            "patch.fix",
            json!({
                "code": "S0806",
                "target": overlap["diagnostic"]["target"],
                "fix": fix,
                "seq": 2
            }),
        )
        .await;
    assert!(applied["rev"].as_u64().is_some(), "{applied}");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let g = c.ok("patch.guardrails", json!({})).await;
        if g["guardrails"]
            .as_array()
            .is_some_and(|a| a.iter().all(|x| x["diagnostic"]["code"] != "S0806"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "S0806 not fixed: {g}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The line keeps its universe.
    cap.drain();
    wait_sacn(
        &cap,
        "with the warm line on universe 7 after the fix",
        |u, d| u == 7 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES),
    );
    // The fix is one undo step.
    let h = c.ok("history.list", json!({})).await;
    assert!(h.to_string().contains("S0806"), "{h}");

    drop(c);
    served.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn identify_and_test_pattern_are_cleared_by_panic() {
    let (_home, cap, served, mut c) = boot("m1e-api-identify").await;

    // Test pattern (solid blue on every port) on the Render path.
    c.ok(
        "output.test_pattern",
        json!({"pattern": {"kind": "solid_b"}, "on": true}),
    )
    .await;
    wait_sacn(&cap, "with the blue test pattern", |u, d| {
        u == 7 && starts_with_px(d, GOLDEN_LINE_PX, [0, 0, 255])
    });
    let s = wait_status(&mut c, |s| {
        s["overlays"].as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
    assert_eq!(s["overlays"][0]["kind"], "test_pattern", "{s}");
    c.ok("panic", json!({})).await;
    wait_status(&mut c, |s| {
        s["overlays"].as_array().is_none_or(Vec::is_empty)
    })
    .await;
    c.ok("output.unblackout", json!({})).await;
    wait_sacn(&cap, "with the content after panic", |u, d| {
        u == 7 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES)
    });

    // Emergency identify of the line controller on Output: the wire stops carrying content.
    c.ok("output.identify", json!({"controller": C_SACN, "on": true}))
        .await;
    wait_sacn(&cap, "with the identify blink", |u, d| {
        u == 7 && !starts_with_px(d, 1, LINE_BYTES)
    });
    let s = wait_status(&mut c, |s| {
        s["overlays"]
            .as_array()
            .is_some_and(|a| a.iter().any(|o| o["kind"] == "identify"))
    })
    .await;
    assert_eq!(s["overlays"][0]["controller"], C_SACN, "{s}");
    c.ok("panic", json!({})).await;
    wait_status(&mut c, |s| {
        s["overlays"].as_array().is_none_or(Vec::is_empty)
    })
    .await;
    c.ok("output.unblackout", json!({})).await;
    cap.drain();
    wait_sacn(&cap, "with the content after the identify panic", |u, d| {
        u == 7 && starts_with_px(d, GOLDEN_LINE_PX, LINE_BYTES)
    });
    // And it stays content (no blink) for a while.
    let until = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < until {
        if let Some((p, b)) = cap.next(Duration::from_millis(50))
            && let Ok(Decoded::SacnData {
                universe: 7, data, ..
            }) = decode(p, &b)
        {
            assert!(
                starts_with_px(data, GOLDEN_LINE_PX, LINE_BYTES),
                "identify came back"
            );
        }
    }

    // Prop identify on Render (white on the prop's pixels only).
    c.ok(
        "output.identify",
        json!({"target": {"prop": LINE}, "on": true}),
    )
    .await;
    wait_sacn(&cap, "with the line identified", |u, d| {
        u == 7 && !starts_with_px(d, 1, LINE_BYTES)
    });
    c.ok("panic", json!({})).await;
    wait_status(&mut c, |s| {
        s["overlays"].as_array().is_none_or(Vec::is_empty)
    })
    .await;

    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
}
