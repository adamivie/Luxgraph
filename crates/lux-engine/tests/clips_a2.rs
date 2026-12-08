//! Clip launch over the real engine (01 §10.3, §10.6, 05-14; M1c A2 E5/E6): `clip.launch` /
//! `clip.stop` drive the mixer's launch slots, `live.state.session` reports the grid (playing,
//! queued with its beat, stopping), errors name the parameter, the permission matrix and the
//! show lock treat launches as live operations, and `meters.v1` / `clips.v1` are negotiated.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::ws::{Client, Served, backend_options, hello_params};
use common::{Capture, TempDir, copy_dir, retarget};
use serde_json::{Value, json};

/// `examples/neon-garden`: the projector track has two clips (autoplay slot 0); the plasma
/// track has no clip slots.
const T_PLASMA: &str = "01JNG000000000000000TR0001";
const T_PROJECTOR: &str = "01JNG000000000000000TR0002";
const UNKNOWN_TRACK: &str = "01JNG000000000000000TR0099";

const FORBIDDEN: i64 = -32002;
const INVALID_PARAMS: i64 = -32602;
const NOT_FOUND: i64 = -32004;

fn showcase(dir: &Path, cap: &Capture) -> PathBuf {
    let p = dir.join("neon-garden");
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/neon-garden"),
        &p,
    );
    retarget(&p, cap.ports);
    p
}

fn boot(tag: &str) -> (TempDir, Capture, Served) {
    let home = TempDir::new(tag);
    let cap = Capture::start();
    let proj = showcase(home.path(), &cap);
    let mut opts = backend_options(&proj, home.path());
    opts.engine.play = true;
    let served = Served::start(opts);
    (home, cap, served)
}

async fn paired(served: &Served, admin: &mut Client, role: &str) -> Client {
    let code = admin
        .ok("auth.pairing.start", json!({"role": role, "name": role}))
        .await;
    let mut h = hello_params("");
    h["auth"] = json!({"pairing_code": code["code"]});
    let (c, r) = Client::connect_with(served.addr, h).await;
    assert_eq!(r["result"]["role"], role, "{r}");
    c
}

/// The projector's entry of `live.state.session`.
fn projector(state: &Value) -> Option<Value> {
    state["params"]["session"]
        .as_array()?
        .iter()
        .find(|t| t["track"] == T_PROJECTOR)
        .cloned()
}

/// Waits (≤ 30 s) for a `live.state` whose projector entry satisfies `want`.
async fn session_until(c: &mut Client, mut want: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut last = None;
    loop {
        assert!(
            Instant::now() < deadline,
            "the session grid never matched; last {last:?}"
        );
        if let Some(n) = c
            .note_within("live.state", Duration::from_millis(500))
            .await
            && let Some(p) = projector(&n)
        {
            if want(&p) {
                return p;
            }
            last = Some(p);
        }
    }
}

fn code(r: &Value) -> Option<i64> {
    r["error"]["code"].as_i64()
}

#[tokio::test(flavor = "multi_thread")]
async fn clip_launch_and_stop_report_session_state() {
    let (_home, _cap, served) = boot("a2-clips");
    let mut h = hello_params(&served.token);
    h["features"] = json!(["patches.v1", "binary.v1", "meters.v1", "clips.v1"]);
    let (mut c, hello) = Client::connect_with(served.addr, h).await;
    let features = hello["result"]["features"].as_array().unwrap();
    for f in ["meters.v1", "clips.v1"] {
        assert!(
            features.iter().any(|x| x == f),
            "{f} not negotiated: {hello}"
        );
    }
    c.ok("sub.add", json!({"topic": "live.state"})).await;
    c.ok("sub.add", json!({"topic": "meters"})).await;

    // Autoplay: slot 0 plays from load; only launchable tracks are listed.
    let p = session_until(&mut c, |p| p["playing"] == 0).await;
    assert_eq!(p["stopping"], false, "{p}");
    let n = c.note("live.state").await;
    let tracks: Vec<&str> = n["params"]["session"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["track"].as_str().unwrap())
        .collect();
    assert_eq!(tracks, [T_PROJECTOR], "{n}");

    // Launch slot 1 (no quantize: the next frame).
    let r = c
        .ok("clip.launch", json!({"track": T_PROJECTOR, "slot": 1}))
        .await;
    assert!(r.get("scheduled_at_beats").is_none(), "{r}");
    session_until(&mut c, |p| p["playing"] == 1).await;

    // The projector strip meters something while a clip plays.
    let path = format!("/tracks/{T_PROJECTOR}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            Instant::now() < deadline,
            "the projector strip never metered"
        );
        let m = c.note("meters").await;
        let lit = m["params"]["strips"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["path"] == path.as_str() && s["levels"]["peak"].as_f64().unwrap() > 0.0);
        if lit {
            break;
        }
    }

    // Stop the track: nothing plays.
    c.ok("clip.stop", json!({"track": T_PROJECTOR})).await;
    session_until(&mut c, |p| p.get("playing").is_none()).await;
    c.ok("clip.launch", json!({"track": T_PROJECTOR, "slot": 0}))
        .await;
    session_until(&mut c, |p| p["playing"] == 0).await;
    // Stop every track.
    c.ok("clip.stop", Value::Null).await;
    session_until(&mut c, |p| p.get("playing").is_none()).await;

    // Errors name the parameter.
    let r = c
        .call("clip.launch", json!({"track": UNKNOWN_TRACK, "slot": 0}))
        .await;
    assert_eq!(code(&r), Some(NOT_FOUND), "{r}");
    let r = c
        .call("clip.launch", json!({"track": "not-an-id", "slot": 0}))
        .await;
    assert_eq!(code(&r), Some(INVALID_PARAMS), "{r}");
    assert_eq!(r["error"]["data"]["path"], "track", "{r}");
    let r = c
        .call("clip.launch", json!({"track": T_PROJECTOR, "slot": 5}))
        .await;
    assert_eq!(code(&r), Some(INVALID_PARAMS), "{r}");
    assert_eq!(r["error"]["data"]["path"], "slot", "{r}");
    assert!(
        r["error"]["message"].as_str().unwrap().contains("slot 6"),
        "1-based in the text: {r}"
    );
    let r = c
        .call("clip.launch", json!({"track": T_PLASMA, "slot": 0}))
        .await;
    assert_eq!(code(&r), Some(INVALID_PARAMS), "{r}");
    assert_eq!(r["error"]["data"]["path"], "track", "{r}");

    // An empty slot without a stop button is refused; with one, launching it stops.
    c.notes.retain(|n| n["method"] != "live.state");
    let before = c.note("live.state").await["params"]["epoch"]
        .as_u64()
        .unwrap();
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [
            {"kind": "mixer", "args": {"op": "add_clip_slot", "track": T_PROJECTOR,
                                        "slot": {"has_stop": false}}},
            {"kind": "mixer", "args": {"op": "add_clip_slot", "track": T_PROJECTOR}}]}),
    )
    .await;
    // Launch only once the structural edit is installed: a live value resolved against the
    // previous epoch is discarded by Render if the swap lands first (known gap, M1c-A2 §6).
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let n = c.note("live.state").await;
        if n["params"]["epoch"].as_u64().unwrap() > before {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the clip slot edit never installed"
        );
    }
    let r = c
        .call("clip.launch", json!({"track": T_PROJECTOR, "slot": 2}))
        .await;
    assert_eq!(code(&r), Some(INVALID_PARAMS), "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("empty and has no stop button"),
        "{r}"
    );
    c.ok("clip.launch", json!({"track": T_PROJECTOR, "slot": 1}))
        .await;
    session_until(&mut c, |p| p["playing"] == 1).await;
    c.ok("clip.launch", json!({"track": T_PROJECTOR, "slot": 3}))
        .await;
    session_until(&mut c, |p| p.get("playing").is_none()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn quantized_launch_is_queued_until_its_grid_line() {
    let (_home, _cap, served) = boot("a2-clips-q");
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("sub.add", json!({"topic": "live.state"})).await;
    session_until(&mut c, |p| p["playing"] == 0).await;
    // One bar (4 beats at the show tempo).
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [{"kind": "set", "args": {
            "path": format!("/mixer/tracks/{T_PROJECTOR}/launch_quantize"),
            "value": {"Bars": 1}}}]}),
    )
    .await;
    // Let the recompile install before launching.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = c
        .ok("clip.launch", json!({"track": T_PROJECTOR, "slot": 1}))
        .await;
    let at = r["scheduled_at_beats"]
        .as_f64()
        .unwrap_or_else(|| panic!("{r}"));
    assert!(
        at >= 0.0 && (at / 4.0).fract().abs() < 1e-6,
        "on a bar line: {r}"
    );
    let q = session_until(&mut c, |p| p["queued"] == 1).await;
    let beat = q["queued_at_beat"].as_f64().unwrap();
    assert!((beat / 4.0).fract().abs() < 1e-6, "{q}");
    assert_eq!(
        q["playing"], 0,
        "the old clip plays until the grid line: {q}"
    );
    let p = session_until(&mut c, |p| p["playing"] == 1).await;
    assert!(p.get("queued").is_none(), "{p}");
    // A quantized stop is reported as stopping first.
    c.ok("clip.stop", json!({"track": T_PROJECTOR})).await;
    let s = session_until(&mut c, |p| p["stopping"] == true).await;
    assert!(s["queued_at_beat"].is_number(), "{s}");
    session_until(&mut c, |p| {
        p.get("playing").is_none() && p["stopping"] == false
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn clip_launch_permissions_and_show_lock() {
    let (_home, _cap, served) = boot("a2-clips-perm");
    let mut admin = Client::connect(served.addr, &served.token).await;
    let mut viewer = paired(&served, &mut admin, "viewer").await;
    let mut operator = paired(&served, &mut admin, "operator").await;
    let launch = json!({"track": T_PROJECTOR, "slot": 1});
    assert_eq!(
        code(&viewer.call("clip.launch", launch.clone()).await),
        Some(FORBIDDEN)
    );
    assert_eq!(
        code(&viewer.call("clip.stop", json!({})).await),
        Some(FORBIDDEN)
    );
    operator.ok("clip.launch", launch.clone()).await;
    // Launching is a live operation: allowed for an operator under the show lock.
    admin.ok("sys.config.set", json!({"show_lock": true})).await;
    operator
        .ok("clip.stop", json!({"track": T_PROJECTOR}))
        .await;
    operator.ok("clip.launch", launch).await;
    admin.ok("sub.add", json!({"topic": "live.state"})).await;
    session_until(&mut admin, |p| p["playing"] == 1).await;
}
