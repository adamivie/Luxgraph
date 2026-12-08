//! Mixer completion over the WebSocket API (05-11, tap tempo / BPM, `engine.status`): meters
//! arrive as the latest-wins `meters` topic, `engine.status` names the render backend, and
//! `transport.set_bpm` / `transport.tap_tempo` write the document tempo, which drives the
//! transport (and undoes like any edit).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::ws::{Client, Served, backend_options};
use common::{Capture, TempDir, golden_project};
use serde_json::{Value, json};

/// Waits for a `live.state` whose transport tempo is `bpm` (± 0.01).
async fn live_bpm(c: &mut Client, bpm: f64) -> Value {
    loop {
        let n = c.note("live.state").await;
        let got = n["params"]["transport"]["bpm"].as_f64().unwrap();
        if (got - bpm).abs() < 0.01 {
            return n;
        }
    }
}

async fn doc_bpm(c: &mut Client) -> f64 {
    let r = c
        .ok("doc.get", json!({"path": "/project/settings/bpm"}))
        .await;
    r["value"].as_f64().unwrap_or_else(|| panic!("{r}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn meters_backend_and_tempo_over_the_api() {
    let home = TempDir::new("mixer-ws");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;

    // engine.status reports the backend (the library default is the CPU).
    let status = c.ok("sys.status", json!({})).await;
    assert_eq!(status["backend"]["kind"], "cpu", "{status}");

    // Meters: one entry per strip, named by document path; the golden show is lit.
    c.ok("sub.add", json!({"topic": "meters"})).await;
    let m = loop {
        let n = c.note("meters").await;
        if n["params"]["master_post"]["mean"].as_f64().unwrap() > 0.0 {
            break n["params"].clone();
        }
    };
    let strips = m["strips"].as_array().unwrap();
    assert!(!strips.is_empty(), "{m}");
    assert!(
        strips
            .iter()
            .all(|s| s["path"].as_str().unwrap().starts_with('/')),
        "{m}"
    );
    assert!(
        strips
            .iter()
            .any(|s| s["levels"]["peak"].as_f64().unwrap() > 0.0),
        "{m}"
    );

    // transport.set_bpm → the document tempo (doc.patch) → the transport.
    c.ok("sub.add", json!({"topic": "doc.patch"})).await;
    c.ok("sub.add", json!({"topic": "live.state"})).await;
    c.ok("transport.set_bpm", json!({"bpm": 128.0})).await;
    let patch = c.note("doc.patch").await;
    assert!(patch.to_string().contains("bpm"), "{patch}");
    assert_eq!(doc_bpm(&mut c).await, 128.0);
    live_bpm(&mut c, 128.0).await;

    // Tap tempo: eight taps about 300 ms apart, written to the document too. The expected
    // tempo comes from the measured tap times (calls take time under load).
    let entries_before = history(&mut c).await.len();
    let tapped = tap_run(&mut c, 8).await;
    live_bpm(&mut c, tapped).await;
    // One run of taps is one history entry "Tap tempo" (M1c-C1 §3.9).
    let h = history(&mut c).await;
    assert_eq!(h.len(), entries_before + 1, "{h:?}");
    assert_eq!(
        h.iter().filter(|e| e["label"] == "Tap tempo").count(),
        1,
        "{h:?}"
    );

    // A pause restarts the run: four more taps make a second entry.
    tokio::time::sleep(Duration::from_millis(2300)).await;
    let second = tap_run(&mut c, 4).await;
    let h = history(&mut c).await;
    assert_eq!(h.len(), entries_before + 2, "{h:?}");
    assert_eq!(doc_bpm(&mut c).await, second);

    // Each undo takes back one run: the first run's tempo, then 128 in the document and the
    // transport.
    c.ok("undo", json!({})).await;
    assert_eq!(doc_bpm(&mut c).await, tapped);
    c.ok("undo", json!({})).await;
    assert_eq!(doc_bpm(&mut c).await, 128.0);
    live_bpm(&mut c, 128.0).await;

    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
    drop(cap);
}

/// The history entries (`history.list`).
async fn history(c: &mut Client) -> Vec<Value> {
    c.ok("history.list", json!({"limit": 100}))
        .await
        .as_array()
        .cloned()
        .unwrap_or_else(|| panic!("history.list is not an array"))
}

/// Taps `n` times about 300 ms apart and returns the document tempo, checked against the
/// measured tap times.
async fn tap_run(c: &mut Client, n: usize) -> f64 {
    let mut at = Vec::new();
    for _ in 0..n {
        at.push(std::time::Instant::now());
        c.ok("transport.tap_tempo", json!({})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let intervals = at
        .windows(2)
        .map(|w| w[1].duration_since(w[0]).as_secs_f64());
    let mut sorted: Vec<f64> = intervals.collect();
    sorted.sort_by(f64::total_cmp);
    let want = 60.0 / sorted[sorted.len() / 2];
    let tapped = doc_bpm(c).await;
    assert!(
        (tapped - want).abs() < 0.1 * want,
        "tap tempo wrote {tapped} BPM, taps say {want}"
    );
    tapped
}
