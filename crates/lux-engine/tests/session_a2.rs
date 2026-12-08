//! Sessions over the real engine (07 §27.6 tests 4–7, 01 §5.5, §6.1, §10.9, §14.2, §14.4):
//! idempotent `seq` across a resume, the resume window and its expiry, session settings that
//! survive a resume, the 2 s gesture grace after a drop, show-mode live values that outlive
//! the connection, preemption notices with the holder's name, and the show lock's refusal of
//! gesture commits.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::ws::{Client, Served, backend_options, hello_params};
use common::{Capture, TempDir, golden_project};
use serde_json::{Value, json};

const MASTER: &str = "/master/intensity";
const SHOW_LOCKED: i64 = -32012;

/// A served golden show; `keep_s` sets the resume window (`--session-keep-s`).
fn boot(tag: &str, keep_s: Option<u32>) -> (TempDir, Capture, Served) {
    let home = TempDir::new(tag);
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let mut opts = backend_options(&proj, home.path());
    if let Some(k) = keep_s {
        opts.serve.session_keep_s = k;
    }
    let served = Served::start(opts);
    (home, cap, served)
}

fn set_name(seq: u64, name: &str) -> Value {
    json!({"seq": seq, "commands": [
        {"kind": "set", "args": {"path": "/project/name", "value": name}}]})
}

fn resume_params(token: &str, session: &Value, doc_rev: &Value) -> Value {
    let mut h = hello_params(token);
    h["resume"] = json!({"session": session, "last_seq": 0, "doc_rev": doc_rev});
    h
}

/// A second client paired with `role` under `name` (the pairing name is its display name).
async fn paired(served: &Served, admin: &mut Client, role: &str, name: &str) -> Client {
    let code = admin
        .ok("auth.pairing.start", json!({"role": role, "name": name}))
        .await;
    let mut h = hello_params("");
    h["auth"] = json!({"pairing_code": code["code"]});
    let (c, r) = Client::connect_with(served.addr, h).await;
    assert_eq!(r["result"]["role"], role, "{r}");
    c
}

async fn slot_of(c: &mut Client, path: &str) -> u32 {
    let slots = c.ok("ctl.slots", Value::Null).await;
    let slot = slots["slots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["path"] == path)
        .unwrap_or_else(|| panic!("no slot for {path}: {slots}"));
    u32::try_from(slot["slot"].as_u64().unwrap()).unwrap()
}

/// The current `live.state` as a new subscriber receives it (the hub's cached state).
async fn current_live_state(served: &Served) -> Value {
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("sub.add", json!({"topic": "live.state"})).await;
    c.note("live.state").await
}

/// The newest `live.state` within `timeout` (`None` if none arrives).
async fn live_state(c: &mut Client, timeout: Duration) -> Option<Value> {
    c.note_within("live.state", timeout).await
}

fn has_live(state: &Value, slot: u32) -> bool {
    state["params"]["live_slots"]
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s.as_u64() == Some(u64::from(slot))))
}

/// Waits (≤ 30 s) until `slot`'s live flag equals `live`; returns when it did.
async fn wait_live(c: &mut Client, slot: u32, live: bool) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            Instant::now() < deadline,
            "slot {slot} never became live={live}"
        );
        if let Some(s) = live_state(c, Duration::from_millis(500)).await
            && has_live(&s, slot) == live
        {
            return Instant::now();
        }
    }
}

async fn history_len(c: &mut Client) -> usize {
    c.ok("history.list", json!({"limit": 100}))
        .await
        .as_array()
        .map_or_else(|| panic!("history.list is not an array"), Vec::len)
}

async fn master_doc(c: &mut Client) -> f64 {
    c.ok("doc.get", json!({"path": "/mixer/master/intensity"}))
        .await["value"]
        .as_f64()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn retransmit_after_resume_is_idempotent() {
    let (_home, _cap, served) = boot("a2-idempotent", None);
    let mut probe = Client::connect(served.addr, &served.token).await;
    let (mut a, h) = Client::connect_with(served.addr, hello_params(&served.token)).await;
    let (session, rev0, id) = (
        h["result"]["session"].clone(),
        h["result"]["doc_rev"].clone(),
        h["result"]["client_id"].clone(),
    );
    a.ok("sub.add", json!({"topic": "doc.patch"})).await;
    // The command reaches the engine, but the connection drops before its reply is read.
    a.send("cmd.apply", set_name(5, "Resumed")).await;
    a.drop_connection().await;
    let applied = loop {
        let r = probe.ok("doc.get", json!({"path": "/project/name"})).await;
        if r["value"] == "Resumed" {
            break r["rev"].clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(applied.as_u64(), Some(rev0.as_u64().unwrap() + 1));
    // Let the hub detach the old connection before resuming it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (mut b, h) =
        Client::connect_with(served.addr, resume_params(&served.token, &session, &rev0)).await;
    assert_eq!(h["result"]["resume"], "ok", "{h}");
    assert_eq!(
        h["result"]["client_id"], id,
        "a resumed session keeps its client id"
    );
    // The missed patch is replayed with the originator's seq.
    let patch = b.note("doc.patch").await;
    assert_eq!(patch["params"]["origin"]["seq"], 5, "{patch}");
    // The retransmission (same seq) is answered from the dedupe window: nothing applies again.
    let again = b.ok("cmd.apply", set_name(5, "Resumed")).await;
    assert_eq!(again["rev"], applied, "{again}");
    assert_eq!(history_len(&mut probe).await, 1);
    let r = probe.ok("doc.get", json!({"path": "/project/name"})).await;
    assert_eq!(r["rev"], applied, "the doc rev advanced exactly once");
    // A new seq applies normally.
    let next = b.ok("cmd.apply", set_name(6, "Next")).await;
    assert_eq!(next["rev"].as_u64(), Some(applied.as_u64().unwrap() + 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_after_keep_window_requires_resync() {
    let (_home, _cap, served) = boot("a2-expiry", Some(1));
    let (mut a, h) = Client::connect_with(served.addr, hello_params(&served.token)).await;
    let (session, rev0, id) = (
        h["result"]["session"].clone(),
        h["result"]["doc_rev"].clone(),
        h["result"]["client_id"].clone(),
    );
    a.ok("cmd.apply", set_name(1, "Before")).await;
    a.drop_connection().await;
    tokio::time::sleep(Duration::from_millis(1600)).await;
    let (mut b, h) =
        Client::connect_with(served.addr, resume_params(&served.token, &session, &rev0)).await;
    assert_eq!(h["result"]["resume"], "resync_required", "{h}");
    assert_ne!(
        h["result"]["client_id"], id,
        "an expired session gets a new client id"
    );
    // A full snapshot resynchronizes.
    let snap = b.ok("doc.snapshot", json!({})).await;
    assert_eq!(snap["doc"]["project"]["name"], "Before");
    assert_eq!(snap["rev"], h["result"]["doc_rev"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_within_the_window_succeeds_with_a_short_window() {
    let (_home, _cap, served) = boot("a2-window", Some(3));
    let (a, h) = Client::connect_with(served.addr, hello_params(&served.token)).await;
    let (session, rev0) = (
        h["result"]["session"].clone(),
        h["result"]["doc_rev"].clone(),
    );
    a.drop_connection().await;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let (_b, h) =
        Client::connect_with(served.addr, resume_params(&served.token, &session, &rev0)).await;
    assert_eq!(h["result"]["resume"], "ok", "{h}");
}

#[tokio::test(flavor = "multi_thread")]
async fn session_mode_and_strict_survive_resume() {
    let (_home, _cap, served) = boot("a2-strict", None);
    let (mut a, h) = Client::connect_with(served.addr, hello_params(&served.token)).await;
    let (session, rev0) = (
        h["result"]["session"].clone(),
        h["result"]["doc_rev"].clone(),
    );
    a.ok("session.set", json!({"mode": "show", "strict": true}))
        .await;
    a.drop_connection().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (mut b, h) =
        Client::connect_with(served.addr, resume_params(&served.token, &session, &rev0)).await;
    assert_eq!(h["result"]["resume"], "ok", "{h}");
    let out_of_range = json!({"seq": 1, "commands": [
        {"kind": "set", "args": {"path": "/mixer/master/intensity", "value": 1.7}}]});
    let r = b.call("cmd.apply", out_of_range.clone()).await;
    assert_eq!(
        r["error"]["code"], -32010,
        "strict validation survives the resume: {r}"
    );
    // A fresh (non-strict) session clamps instead.
    let mut c = Client::connect(served.addr, &served.token).await;
    let r = c.ok("cmd.apply", out_of_range).await;
    assert_eq!(r["diagnostics"][0]["code"], "cmd.value_clamped", "{r}");
}

#[tokio::test(flavor = "multi_thread")]
async fn edit_gesture_reverts_two_seconds_after_drop() {
    let (_home, _cap, served) = boot("a2-grace", None);
    let mut probe = Client::connect(served.addr, &served.token).await;
    let slot = slot_of(&mut probe, MASTER).await;
    probe.ok("sub.add", json!({"topic": "live.state"})).await;
    let before = master_doc(&mut probe).await;
    let mut a = Client::connect(served.addr, &served.token).await;
    a.ok("gesture.begin", json!({"gesture": 1, "paths": [MASTER]}))
        .await;
    a.ok("live.set", json!({"path": MASTER, "value": 0.2}))
        .await;
    wait_live(&mut probe, slot, true).await;
    let dropped = Instant::now();
    a.drop_connection().await;
    // Still live inside the grace, released after it; the document never changes.
    let released = wait_live(&mut probe, slot, false).await;
    let held = released.duration_since(dropped);
    assert!(
        held >= Duration::from_millis(1900),
        "released after {held:?}, before the 2 s grace"
    );
    assert!(
        held < Duration::from_secs(6),
        "released only after {held:?}"
    );
    assert!((master_doc(&mut probe).await - before).abs() < 1e-9);
    assert_eq!(history_len(&mut probe).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn show_live_value_survives_drop_and_expiry() {
    let (_home, _cap, served) = boot("a2-show", Some(1));
    let mut probe = Client::connect(served.addr, &served.token).await;
    let slot = slot_of(&mut probe, MASTER).await;
    probe.ok("sub.add", json!({"topic": "live.state"})).await;
    let before = master_doc(&mut probe).await;
    let mut a = Client::connect(served.addr, &served.token).await;
    a.ok("session.set", json!({"mode": "show"})).await;
    a.ok("live.set", json!({"path": MASTER, "value": 0.3}))
        .await;
    wait_live(&mut probe, slot, true).await;
    a.drop_connection().await;
    // Past the 2 s gesture grace and the 1 s keep window: the live value stays.
    tokio::time::sleep(Duration::from_millis(3000)).await;
    let s = current_live_state(&served).await;
    assert!(has_live(&s, slot), "the show value was released: {s}");
    assert!((master_doc(&mut probe).await - before).abs() < 1e-9);
    assert_eq!(history_len(&mut probe).await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn preemption_names_the_holder_and_ignores_the_loser() {
    let (_home, _cap, served) = boot("a2-preempt", None);
    let mut a = Client::connect(served.addr, &served.token).await;
    let slot = slot_of(&mut a, MASTER).await;
    let mut b = paired(&served, &mut a, "editor", "FOH editor").await;
    b.ok("session.set", json!({"name": "Operator B"})).await;
    a.ok("gesture.begin", json!({"gesture": 7, "paths": [MASTER]}))
        .await;
    a.ok("live.set", json!({"path": MASTER, "value": 0.9}))
        .await;
    let r = b
        .ok("gesture.begin", json!({"gesture": 9, "paths": [MASTER]}))
        .await;
    assert_eq!(r["owned"], json!([true]), "{r}");
    let n = a.note("gesture.preempted").await;
    assert_eq!(n["params"]["gesture"], 7, "{n}");
    assert_eq!(n["params"]["path"], MASTER);
    assert_eq!(n["params"]["by_name"], "Operator B");
    assert!(n["params"]["by"].as_u64().unwrap() >= 2);
    // Exactly one notice: A held one path.
    assert!(
        a.note_within("gesture.preempted", Duration::from_millis(300))
            .await
            .is_none()
    );
    // B drives the value; A's later values are ignored.
    b.ok("live.set", json!({"path": MASTER, "value": 0.1}))
        .await;
    a.ok("live.set", json!({"path": MASTER, "value": 0.95}))
        .await;
    a.ok(
        "stream.open",
        json!({"kind": "values", "rate_hz": 30, "params": {"slots": [slot]}}),
    )
    .await;
    a.value_until(slot, |v| (v[0] - 0.1).abs() < 1e-3).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let v = a.value_until(slot, |_| true).await;
    assert!(
        (v[0] - 0.1).abs() < 1e-3,
        "the preempted client moved it: {v:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn gesture_commit_under_show_lock_is_refused_and_keeps_the_live_value() {
    let (_home, _cap, served) = boot("a2-lock", None);
    let mut admin = Client::connect(served.addr, &served.token).await;
    let slot = slot_of(&mut admin, MASTER).await;
    admin.ok("sub.add", json!({"topic": "live.state"})).await;
    let before = master_doc(&mut admin).await;
    let mut editor = paired(&served, &mut admin, "editor", "FOH editor").await;
    admin.ok("sys.config.set", json!({"show_lock": true})).await;
    let status = editor.ok("engine.status", Value::Null).await;
    assert_eq!(status["show_lock"]["name"], "local owner", "{status}");
    editor
        .ok("gesture.begin", json!({"gesture": 3, "paths": [MASTER]}))
        .await;
    editor
        .ok("live.set", json!({"path": MASTER, "value": 0.4}))
        .await;
    let r = editor
        .call(
            "gesture.end",
            json!({"gesture": 3, "commit": true, "final": {MASTER: 0.4}}),
        )
        .await;
    assert_eq!(r["error"]["code"], SHOW_LOCKED, "{r}");
    assert!((master_doc(&mut admin).await - before).abs() < 1e-9);
    assert_eq!(history_len(&mut admin).await, 0);
    // The value stays live (show semantics), and the gesture is over.
    wait_live(&mut admin, slot, true).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let s = current_live_state(&served).await;
    assert!(has_live(&s, slot), "{s}");
    let r = editor
        .call("gesture.end", json!({"gesture": 3, "commit": false}))
        .await;
    assert!(r.get("error").is_some(), "the gesture was ended: {r}");
    // The admin is exempt: its commit writes the document.
    admin
        .ok("gesture.begin", json!({"gesture": 4, "paths": [MASTER]}))
        .await;
    let r = admin
        .ok(
            "gesture.end",
            json!({"gesture": 4, "commit": true, "final": {MASTER: 0.6}}),
        )
        .await;
    assert!(r["undo_entry"].is_number(), "{r}");
    assert!((master_doc(&mut admin).await - 0.6).abs() < 1e-6);
}

/// History origins carry the display name (07 §21.7: "Undo 'Set opacity' (by iPad FOH)"): the
/// pairing's name, then the `session.set {name}` once set, not the hello's client name.
#[tokio::test(flavor = "multi_thread")]
async fn history_origins_name_the_client() {
    let (_home, _cap, served) = boot("a2-origin", None);
    let mut admin = Client::connect(served.addr, &served.token).await;
    let mut editor = paired(&served, &mut admin, "editor", "FOH laptop").await;
    editor.ok("cmd.apply", set_name(1, "a")).await;
    editor
        .ok("session.set", json!({"name": "FOH editor"}))
        .await;
    editor.ok("cmd.apply", set_name(2, "b")).await;
    let list = admin.ok("history.list", json!({"limit": 10})).await;
    let users: Vec<&str> = list
        .as_array()
        .map_or_else(|| panic!("history.list is not an array"), |a| a.as_slice())
        .iter()
        .map(|e| e["origin"]["user"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(users, ["FOH editor", "FOH laptop"], "{list}");
}
