//! Protocol conformance over a real WebSocket (01 §10): handshake and negotiation, auth
//! rejection, commands and patches, batches, rate limits, backpressure, resume, streams, and
//! the REST routes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{TOKEN, connect, server};
use lux_api::control::ShowInfo;
use lux_api::proto::{RateLimits, SlotInfo};
use lux_api::server::ServerConfig;
use lux_api::stream::frame::Reassembler;
use lux_api::stream::pixels::PixelDecoder;
use lux_api::stream::values::{ValueEntry, decode as decode_values};
use lux_api::stream::{FrameFlags, Lxb1Header, StreamKind};
use lux_api::{Outbound, ReadbackSnapshot};
use lux_commands::{ClientId, DocPatch, PatchOrigin};
use lux_core::rt::event::ClientKind;
use lux_core::{DocRev, Epoch};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

fn set_name(seq: u64, name: &str) -> Value {
    json!({"seq": seq, "commands": [{"kind": "set", "args": {"path": "/project/name", "value": name}}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn hello_negotiates_and_commands_produce_patches() {
    let (srv, _engine) = server(ServerConfig::default());
    let addr = srv.local_addr();
    let mut a = connect(addr, Some("http://localhost:5173")).await.unwrap();
    let h = a.hello(None).await;
    let r = &h["result"];
    assert_eq!(r["protocol"], json!({"major": 1, "minor": 0}));
    assert_eq!(r["role"], "admin");
    assert_eq!(r["features"], json!(["binary.v1", "patches.v1"]));
    assert_eq!(r["limits"]["rate"]["cmd_per_s"], 500);
    assert!(r["client_id"].as_u64().unwrap() >= 2);
    let a_id = r["client_id"].clone();

    let mut b = connect(addr, None).await.unwrap();
    b.hello(None).await;
    for c in [&mut a, &mut b] {
        let s = c.call("sub.add", json!({"topic": "doc.patch"})).await;
        assert!(s["result"]["sub"].as_u64().is_some());
    }
    let res = a.call("cmd.apply", set_name(1, "Renamed")).await;
    assert!(res["result"]["rev"].as_u64().unwrap() >= 1, "{res}");
    let pa = a.wait_note("doc.patch").await;
    assert_eq!(pa["params"]["origin"]["seq"], 1);
    assert_eq!(pa["params"]["origin"]["client"], a_id);
    let pb = b.wait_note("doc.patch").await;
    assert!(pb["params"]["origin"].get("seq").is_none_or(Value::is_null));
    assert_eq!(pb["params"]["rev"], pa["params"]["rev"]);

    let snap = b.call("doc.snapshot", json!({})).await;
    assert_eq!(snap["result"]["doc"]["project"]["name"], "Renamed");
    let got = b.call("doc.get", json!({"path": "/project/name"})).await;
    assert_eq!(got["result"]["value"], "Renamed");

    // Undo restores; redo re-applies.
    let u = a.call("undo", json!({})).await;
    assert!(u["result"]["rev"].as_u64().is_some(), "{u}");
    let got = b.call("doc.get", json!({"path": "/project/name"})).await;
    assert_ne!(got["result"]["value"], "Renamed");
    a.call("redo", json!({})).await;

    // Errors: unknown method, bad params, invalid request.
    let e = a.call("nope.nothing", json!({})).await;
    assert_eq!(e["error"]["code"], -32601);
    let e = a.call("doc.get", json!({"path": 5})).await;
    assert_eq!(e["error"]["code"], -32602);
    let e = a.call("session.hello", json!({})).await;
    assert_eq!(e["error"]["code"], -32600);
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn batches_ping_and_notifications() {
    let (srv, engine) = server(ServerConfig::default());
    let mut a = connect(srv.local_addr(), None).await.unwrap();
    a.hello(None).await;
    a.send_text(
        json!([
            {"jsonrpc": "2.0", "id": "x", "method": "sys.ping", "params": {"t": 1.5}},
            {"jsonrpc": "2.0", "method": "live.set", "params": {"path": "/master/intensity", "value": 0.5}},
            {"jsonrpc": "1.0", "id": 9, "method": "sys.ping"}
        ])
        .to_string(),
    )
    .await;
    let batch = loop {
        match a.next().await.unwrap() {
            Message::Text(t) if t.as_str().starts_with('[') => {
                break serde_json::from_str::<Value>(t.as_str()).unwrap();
            }
            _ => {}
        }
    };
    let arr = batch.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], "x");
    assert_eq!(arr[0]["result"]["t"], 1.5);
    assert_eq!(arr[1]["error"]["code"], -32600);
    // The notification-style live.set reached Control.
    let s = a.call("sys.status", json!({})).await;
    assert_eq!(s["result"]["version"], "test");
    assert_eq!(engine.live.lock().unwrap().len(), 1);
    // Blackout goes to the engine's override path directly.
    let r = a.call("output.blackout", json!({"on": true})).await;
    assert!(r.get("result").is_some(), "{r}");
    assert!(engine.blackout_on.load(Ordering::Acquire));
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_and_origin_rejections() {
    let (srv, _e) = server(ServerConfig {
        hello_timeout_ms: 200,
        ..ServerConfig::default()
    });
    let addr = srv.local_addr();
    // Wrong token → Unauthorized + close 4401.
    let mut c = connect(addr, None).await.unwrap();
    let r = c
        .call(
            "session.hello",
            json!({"protocol": {"major": 1, "minor": 0},
                   "client": {"name": "x", "version": "0", "kind": "studio"},
                   "auth": {"token": "wrong"}}),
        )
        .await;
    assert_eq!(r["error"]["data"]["code"], "Unauthorized");
    match c.next().await {
        Some(Message::Close(Some(f))) => assert_eq!(u16::from(f.code), 4401),
        other => panic!("{other:?}"),
    }
    // No hello → close 4401 after the timeout.
    let mut c = connect(addr, None).await.unwrap();
    match c.next().await {
        Some(Message::Close(Some(f))) => assert_eq!(u16::from(f.code), 4401),
        other => panic!("{other:?}"),
    }
    // Major mismatch → VersionMismatch + 4426.
    let mut c = connect(addr, None).await.unwrap();
    let r = c
        .call(
            "session.hello",
            json!({"protocol": {"major": 9, "minor": 0},
                   "client": {"name": "x", "version": "0", "kind": "studio"},
                   "auth": {"token": TOKEN}}),
        )
        .await;
    assert_eq!(r["error"]["data"]["supported"], json!([1]));
    match c.next().await {
        Some(Message::Close(Some(f))) => assert_eq!(u16::from(f.code), 4426),
        other => panic!("{other:?}"),
    }
    // Foreign origin → HTTP 403 on upgrade.
    assert!(connect(addr, Some("https://evil.example")).await.is_err());
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limited_commands() {
    let (srv, _e) = server(ServerConfig {
        rate: RateLimits {
            cmd_per_s: 1,
            live_per_s: 2000,
        },
        ..ServerConfig::default()
    });
    let mut a = connect(srv.local_addr(), None).await.unwrap();
    a.hello(None).await;
    let mut limited = 0;
    for seq in 1..=4 {
        let r = a.call("cmd.apply", set_name(seq, "x")).await;
        if r["error"]["data"]["code"] == "RateLimited" {
            limited += 1;
        }
    }
    assert!(limited >= 1);
    srv.stop();
}

fn big_patch(base: u64, bytes: usize) -> Outbound {
    let ops = serde_json::from_value(json!([
        {"op": "replace", "path": "/project/name", "value": "x".repeat(bytes)}
    ]))
    .unwrap();
    Outbound::Patch(Arc::new(DocPatch {
        rev: DocRev(base + 1),
        base_rev: DocRev(base),
        origin: PatchOrigin {
            client: ClientId(999),
            kind: ClientKind::Script,
            label: None,
            seq: None,
        },
        ops,
        filtered: false,
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_client_is_reset_for_lag() {
    let (srv, engine) = server(ServerConfig {
        reliable_queue_bytes: 256 << 10,
        ..ServerConfig::default()
    });
    let mut a = connect(srv.local_addr(), None).await.unwrap();
    a.hello(None).await;
    a.call("sub.add", json!({"topic": "doc.patch"})).await;
    // Don't read while ~19 MiB of patches are produced: socket buffers fill, then the
    // reliable queue overflows.
    let base = engine.doc_rev_value();
    let n = 600;
    for i in 0..n {
        engine
            .out_tx
            .send(big_patch(base + i, 32 << 10))
            .await
            .unwrap();
    }
    let reset = a.wait_note("doc.reset").await;
    assert_eq!(reset["params"]["reason"], "lag");
    // A full snapshot resynchronizes; patches flow again. The hub may still be fanning out
    // the backlog (and reset the client again), so retry until a marker patch arrives.
    for marker in (base + n..).take(20) {
        a.call("doc.snapshot", json!({})).await;
        a.notes.clear();
        engine.out_tx.send(big_patch(marker, 8)).await.unwrap();
        let got = loop {
            if let Message::Text(t) = a.next().await.expect("socket open") {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["method"] == "doc.reset" {
                    break None;
                }
                if v["method"] == "doc.patch" && v["params"]["rev"] == json!(marker + 1) {
                    break Some(v);
                }
            }
        };
        if got.is_some() {
            srv.stop();
            return;
        }
    }
    panic!("patches never resumed after the lag reset");
}

trait RevExt {
    fn doc_rev_value(&self) -> u64;
}
impl RevExt for common::FakeEngine {
    fn doc_rev_value(&self) -> u64 {
        lux_api::EngineHandle::doc_rev(self).0
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_replays_patches_and_streams() {
    let (srv, engine) = server(ServerConfig::default());
    let addr = srv.local_addr();
    let mut a = connect(addr, None).await.unwrap();
    let h = a.hello(None).await;
    let session = h["result"]["session"].clone();
    let client_id = h["result"]["client_id"].clone();
    a.call("sub.add", json!({"topic": "doc.patch"})).await;
    let rev = engine.doc_rev_value();
    drop(a);
    tokio::time::sleep(Duration::from_millis(100)).await;
    for i in 0..3 {
        engine.out_tx.send(big_patch(rev + i, 4)).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut b = connect(addr, None).await.unwrap();
    let h = b
        .hello(Some(
            json!({"session": session, "last_seq": 0, "doc_rev": rev}),
        ))
        .await;
    assert_eq!(h["result"]["resume"], "ok", "{h}");
    assert_eq!(h["result"]["client_id"], client_id);
    let mut revs = Vec::new();
    for _ in 0..3 {
        revs.push(
            b.wait_note("doc.patch").await["params"]["rev"]
                .as_u64()
                .unwrap(),
        );
    }
    assert_eq!(revs, [rev + 1, rev + 2, rev + 3]);
    // An unknown session resyncs.
    let mut c = connect(addr, None).await.unwrap();
    let h = c
        .hello(Some(
            json!({"session": "01JFG000000000000000000000", "last_seq": 0, "doc_rev": 0}),
        ))
        .await;
    assert_eq!(h["result"]["resume"], "resync_required");
    srv.stop();
}

async fn next_binary(c: &mut common::Client) -> Vec<u8> {
    if !c.binary.is_empty() {
        return c.binary.remove(0);
    }
    loop {
        match c.next().await.expect("binary frame") {
            Message::Binary(b) => return b.to_vec(),
            Message::Text(t) => c.notes.push(serde_json::from_str(t.as_str()).unwrap()),
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pixel_and_values_streams() {
    let (srv, engine) = server(ServerConfig::default());
    engine.set_show(ShowInfo {
        epoch: Epoch(4),
        slots: vec![
            SlotInfo {
                slot: 0,
                path: "/master/intensity".into(),
                len: 1,
            },
            SlotInfo {
                slot: 1,
                path: "/tracks/t/color".into(),
                len: 4,
            },
        ],
        ..ShowInfo::default()
    });
    engine.set_readback(ReadbackSnapshot {
        epoch: Epoch(4),
        resolved: Arc::from(vec![[0.5, 0.0, 0.0, 0.0], [1.0, 0.5, 0.25, 1.0]]),
        ..ReadbackSnapshot::default()
    });
    let mut a = connect(srv.local_addr(), None).await.unwrap();
    a.hello(None).await;
    // Pixels (produced by the engine's preview path into the connection sink).
    let r = a
        .call(
            "stream.open",
            json!({"kind": "pixels", "rate_hz": 30, "params": {"format": "rgb8"}}),
        )
        .await;
    let px = r["result"]["stream_id"].as_u64().unwrap();
    let mut re = Reassembler::new();
    let mut dec = PixelDecoder::new();
    let mut frames = 0;
    while frames < 3 {
        let msg = next_binary(&mut a).await;
        let h = Lxb1Header::decode(&msg).unwrap();
        if h.kind != StreamKind::Pixels {
            continue;
        }
        assert_eq!(u64::from(h.stream_id), px);
        if let Some(f) = re.push(&msg).unwrap() {
            let header = f.header;
            let payload = f.payload.to_vec();
            let d = dec.decode(&header, &payload).unwrap();
            assert_eq!(d.data.len(), 16 * 3);
            if frames == 0 {
                assert!(header.flags.has(FrameFlags::KEYFRAME));
            }
            frames += 1;
        }
    }
    // Values (encoded by the API from the readback view).
    let r = a
        .call("stream.open", json!({"kind": "values", "rate_hz": 60}))
        .await;
    let vs = r["result"]["stream_id"].as_u64().unwrap();
    assert_ne!(vs, px);
    let entries = loop {
        let msg = next_binary(&mut a).await;
        let h = Lxb1Header::decode(&msg).unwrap();
        if h.kind == StreamKind::Values {
            break decode_values(&msg[32..]).unwrap();
        }
    };
    assert_eq!(
        entries,
        [
            ValueEntry::Scalar {
                slot: 0,
                value: 0.5
            },
            ValueEntry::Vector {
                slot: 1,
                value: [1.0, 0.5, 0.25, 1.0]
            },
        ]
    );
    let r = a
        .call(
            "stream.update",
            json!({"stream_id": vs, "force_keyframe": true}),
        )
        .await;
    assert!(r.get("result").is_some());
    let r = a.call("stream.close", json!({"stream_id": vs})).await;
    assert!(r.get("result").is_some());
    let r = a.call("stream.close", json!({"stream_id": vs})).await;
    assert_eq!(r["error"]["data"]["code"], "NotFound");
    let r = a
        .call("stream.open", json!({"kind": "audio", "rate_hz": 30}))
        .await;
    assert_eq!(r["error"]["code"], -32602);
    // Show-derived state.
    let r = a.call("ctl.slots", json!({})).await;
    assert_eq!(r["result"]["epoch"], 4);
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_over_websocket() {
    use sha2::Digest as _;
    let (srv, _e) = server(ServerConfig {
        upload_dir: Some(tempfile::tempdir().unwrap().keep()),
        ..ServerConfig::default()
    });
    let mut a = connect(srv.local_addr(), None).await.unwrap();
    a.hello(None).await;
    let data: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
    let sha = sha2::Sha256::digest(&data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let r = a
        .call(
            "asset.upload.begin",
            json!({"name": "a.bin", "size": data.len(), "sha256": sha}),
        )
        .await;
    let id = u16::try_from(r["result"]["upload_id"].as_u64().unwrap()).unwrap();
    for (i, chunk) in data.chunks(1024).enumerate() {
        let h = Lxb1Header {
            kind: StreamKind::UploadChunk,
            flags: FrameFlags(0),
            stream_id: id,
            seq: u32::try_from(i).unwrap(),
            epoch_lo: 0,
            frame_time_ns: 0,
            payload_len: u32::try_from(chunk.len()).unwrap(),
            chunk_index: 0,
            chunk_count: 1,
        };
        let mut msg = h.encode().to_vec();
        msg.extend_from_slice(chunk);
        futures_util::SinkExt::send(&mut a.ws, Message::Binary(msg.into()))
            .await
            .unwrap();
    }
    let r = a.call("asset.upload.end", json!({"upload_id": id})).await;
    assert_eq!(r["result"]["hash"], sha, "{r}");
    assert_eq!(r["result"]["asset"]["size"], 3000);
    srv.stop();
}

async fn http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: &str,
) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let host = extra
        .iter()
        .find(|(k, _)| *k == "Host")
        .map_or("127.0.0.1", |(_, v)| *v);
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n",
        body.len()
    );
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    for (k, v) in extra.iter().filter(|(k, _)| *k != "Host") {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let status = text[9..12].parse().unwrap();
    let body = text
        .split_once("\r\n\r\n")
        .map(|x| x.1.to_owned())
        .unwrap_or_default();
    (status, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn health_reports_safe_mode_before_the_first_status() {
    // A sidecar probes /health as soon as the runtime file appears, which can be before the
    // engine's first `engine.status`; a safe-mode engine must never answer `ok` then.
    let (srv, _e) = server(ServerConfig {
        boot_safe_mode: true,
        ..ServerConfig::default()
    });
    let (s, b) = http(srv.local_addr(), "GET", "/api/v1/health", None, &[], "").await;
    assert_eq!(s, 200);
    assert!(b.contains("\"status\":\"safe_mode\""), "{b}");
}

#[tokio::test(flavor = "multi_thread")]
async fn rest_routes() {
    let (srv, engine) = server(ServerConfig::default());
    let addr = srv.local_addr();
    let (s, b) = http(addr, "GET", "/api/v1/health", None, &[], "").await;
    assert_eq!(s, 200);
    assert!(b.contains("\"status\":\"ok\""));
    let (s, _) = http(addr, "GET", "/api/v1/status", None, &[], "").await;
    assert_eq!(s, 401);
    let (s, _) = http(addr, "GET", "/api/v1/status", Some("bad"), &[], "").await;
    assert_eq!(s, 401);
    let (s, b) = http(addr, "GET", "/api/v1/status", Some(TOKEN), &[], "").await;
    assert_eq!(s, 200, "{b}");
    let (s, _) = http(
        addr,
        "GET",
        "/api/v1/status",
        Some(TOKEN),
        &[("Host", "evil.example")],
        "",
    )
    .await;
    assert_eq!(s, 403);
    let cmd = r#"{"commands":[{"kind":"set","args":{"path":"/project/name","value":"Rest"}}]}"#;
    let key = [("Idempotency-Key", "k1")];
    let (s1, b1) = http(addr, "POST", "/api/v1/commands", Some(TOKEN), &key, cmd).await;
    let (s2, b2) = http(addr, "POST", "/api/v1/commands", Some(TOKEN), &key, cmd).await;
    assert_eq!((s1, s2), (200, 200), "{b1}");
    assert_eq!(b1, b2);
    let (s, b) = http(
        addr,
        "GET",
        "/api/v1/doc?path=/project/name",
        Some(TOKEN),
        &[],
        "",
    )
    .await;
    assert_eq!(s, 200);
    assert!(b.contains("Rest"));
    let (s, _) = http(
        addr,
        "POST",
        "/api/v1/output/blackout",
        Some(TOKEN),
        &[],
        "",
    )
    .await;
    assert_eq!(s, 200);
    assert!(engine.blackout_on.load(Ordering::Acquire));
    let (s, _) = http(addr, "POST", "/api/v1/output/arm", Some(TOKEN), &[], "").await;
    assert_eq!(s, 200);
    let (s, _) = http(
        addr,
        "POST",
        "/api/v1/transport/bpm",
        Some(TOKEN),
        &[],
        r#"{"bpm":120}"#,
    )
    .await;
    assert_eq!(s, 200);
    let (s, _) = http(
        addr,
        "PUT",
        "/api/v1/params/master/intensity",
        Some(TOKEN),
        &[],
        r#"{"value":0.5}"#,
    )
    .await;
    assert_eq!(s, 200);
    let (s, b) = http(addr, "GET", "/metrics", Some(TOKEN), &[], "").await;
    assert_eq!(s, 200);
    assert!(b.contains("lux_api_rest_requests_total"));
    let (s, b) = http(addr, "GET", "/api/v1/schema?part=commands", None, &[], "").await;
    assert_eq!(s, 200);
    assert!(b.contains("CommandEnvelope"));
    let (s, b) = http(
        addr,
        "GET",
        "/api/v1/stage/pixel-geometry",
        Some(TOKEN),
        &[],
        "",
    )
    .await;
    assert_eq!(s, 200);
    assert!(b.starts_with("LXPG"));
    srv.stop();
}

/// A graceful stop must not drop answers already on their way: `sys.shutdown` is answered by
/// Control while the API is being stopped (the engine stops the API right after), and the
/// client must still receive that answer before the close frame.
#[tokio::test(flavor = "multi_thread")]
async fn stop_delivers_replies_in_flight_before_closing() {
    let (srv, engine) = server(ServerConfig::default());
    engine.shutdown_reply_delay_ms.store(300, Ordering::Release);
    let mut c = connect(srv.local_addr(), None).await.unwrap();
    c.hello(None).await;
    c.send_text(
        json!({"jsonrpc": "2.0", "id": 77, "method": "sys.shutdown", "params": {}}).to_string(),
    )
    .await;
    // Wait until Control has the request (it is now sleeping before it answers), then stop.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !engine.seen.lock().unwrap().iter().any(|n| n == "Shutdown") {
        assert!(
            std::time::Instant::now() < deadline,
            "request never reached Control"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let stopping = tokio::task::spawn_blocking(move || srv.stop());
    let mut answer = None;
    while let Some(m) = c.next().await {
        match m {
            Message::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["id"] == 77 {
                    answer = Some(v);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    stopping.await.unwrap();
    let answer = answer.expect("the sys.shutdown answer arrives before the close frame");
    assert!(answer.get("error").is_none(), "{answer}");
}
