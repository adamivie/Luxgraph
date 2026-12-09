//! `lux-engine bench --serve` (docs/dev/PERF.md §4): the bench serves the API and the Studio
//! build, announces itself on stdout, waits for a client to stream the master preview, and
//! judges the measured window with the viewer attached. Without a viewer the scenario fails.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead as _, BufReader};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::TempDir;
use common::ws::{Client, hello_params};
use serde_json::{Value, json};

fn fake_dist(home: &Path) -> std::path::PathBuf {
    let dist = home.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>LuxGraph</title>",
    )
    .unwrap();
    dist
}

/// Starts `bench --serve` on a copy of first-light (CPU backend: no adapter needed) and returns
/// the child and its `LUX-BENCH` events as they arrive.
fn launch(home: &Path, viewer_timeout: &str) -> (Child, mpsc::Receiver<Value>) {
    let project = home.join("first-light");
    common::copy_dir(&common::example_dir(), &project);
    let dist = fake_dist(home);
    let tmp = home.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lux-engine"))
        .env("TMPDIR", &tmp)
        .env("LUXGRAPH_CONFIG_DIR", home.join("config"))
        .env("LUXGRAPH_DATA_DIR", home.join("data"))
        .env("LUXGRAPH_CACHE_DIR", home.join("cache"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("LUX_NO_RTKIT", "1")
        .env("LUX_LOG", "warn")
        .args(["bench", "--project"])
        .arg(&project)
        .args([
            "--gpu",
            "off",
            "--seconds",
            "1",
            "--warmup",
            "0.5",
            "--serve",
        ])
        .args(["--viewer-timeout", viewer_timeout, "--studio-dir"])
        .arg(&dist)
        .arg("--json")
        .arg(home.join("bench.json"))
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let out = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines() {
            let Ok(line) = line else { break };
            if let Some(ev) = line.strip_prefix("LUX-BENCH ") {
                let _ = tx.send(serde_json::from_str::<Value>(ev).unwrap());
            }
        }
    });
    (child, rx)
}

fn next(rx: &mpsc::Receiver<Value>, event: &str) -> Value {
    let ev = rx.recv_timeout(Duration::from_secs(120)).unwrap();
    assert_eq!(ev["event"], event, "{ev}");
    ev
}

fn scenario(home: &Path) -> Value {
    let text = std::fs::read_to_string(home.join("bench.json")).unwrap();
    let r: Value = serde_json::from_str(&text).unwrap();
    r["scenarios"][0].clone()
}

fn check<'a>(sc: &'a Value, name: &str) -> &'a Value {
    sc["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no check {name:?} in {sc}"))
}

#[test]
fn bench_serve_measures_with_the_preview_attached() {
    let home = TempDir::new("bench-serve");
    let (mut child, rx) = launch(home.path(), "60");
    let serving = next(&rx, "serving");
    assert_eq!(serving["pixels"], 812, "{serving}");
    let ws = serving["ws"].as_str().unwrap();
    let addr: SocketAddr = ws
        .strip_prefix("ws://")
        .and_then(|r| r.strip_suffix("/ws"))
        .unwrap()
        .parse()
        .unwrap();
    let token = serving["token"].as_str().unwrap().to_owned();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (mut c, hello) = Client::connect_with(addr, hello_params(&token)).await;
        assert_eq!(hello["result"]["role"], "viewer", "{hello}");
        c.ok(
            "stream.open",
            json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
        // Keep reading (a client that stops reading would be dropped as lagging).
        // The engine closes the connection when the bench ends.
        while c.pixels_or_closed().await.is_some() {}
    });
    let mut events = Vec::new();
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(30)) {
        events.push(ev["event"].as_str().unwrap().to_owned());
    }
    assert_eq!(events, ["measuring", "done"]);
    let status = child.wait().unwrap();
    let sc = scenario(home.path());
    assert_eq!(check(&sc, "Studio preview attached")["pass"], true, "{sc}");
    assert_eq!(
        check(&sc, "Studio preview streaming through the window")["pass"],
        true,
        "{sc}"
    );
    assert!(sc["viewer"]["window_polls"].as_u64().unwrap() > 0, "{sc}");
    assert!(sc["show"]["gpu_instances"].is_null(), "{sc}");
    // CPU backend: timing is reported only, so every check passes and so does the bench.
    assert!(status.success(), "{status:?} {sc}");
}

#[test]
fn bench_serve_without_a_viewer_fails() {
    let home = TempDir::new("bench-serve-none");
    let (mut child, rx) = launch(home.path(), "1");
    next(&rx, "serving");
    next(&rx, "measuring");
    next(&rx, "done");
    let status = child.wait().unwrap();
    assert!(!status.success(), "{status:?}");
    let sc = scenario(home.path());
    assert_eq!(check(&sc, "Studio preview attached")["pass"], false, "{sc}");
    assert_eq!(sc["pass"], false, "{sc}");
}
