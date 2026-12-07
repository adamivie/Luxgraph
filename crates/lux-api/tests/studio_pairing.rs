//! The Studio web build served at `/` (07 §2.3), same-origin browser access, pairing
//! (01 §15.3: codes over REST and in `session.hello`, local browser sessions) and the
//! `devices` topic, all over a real server.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{TOKEN, connect, fake_engine};
use lux_api::Outbound;
use lux_api::auth::{Role, TokenRecord, TokenRegistry, TokenSet, TokenSink, TokenVerifier};
use lux_api::pairing::LocalPairing;
use lux_api::proto::{DeviceHealthInfo, DeviceHealthState, DevicesMsg};
use lux_api::server::{ApiServer, ServerConfig};
use lux_api::studio::StudioSource;
use serde_json::{Value, json};

/// Records persisted device tokens.
#[derive(Debug, Default, Clone)]
struct MemorySink(Arc<Mutex<Vec<TokenRecord>>>);

impl TokenSink for MemorySink {
    fn persist(&self, record: TokenRecord) -> Result<TokenRecord, String> {
        self.0.lock().unwrap().push(record.clone());
        Ok(record)
    }
}

fn start(mut config: ServerConfig) -> (ApiServer, Arc<common::FakeEngine>, MemorySink) {
    let engine = fake_engine();
    config.bind = "127.0.0.1:0".parse().unwrap();
    let sink = MemorySink::default();
    let registry = TokenRegistry::new(
        TokenSet::with_owner_token(TOKEN).unwrap(),
        Some(Box::new(sink.clone())),
    );
    let auth: Arc<dyn TokenVerifier> = Arc::new(registry);
    let s = ApiServer::start(config, engine.clone(), auth).unwrap();
    (s, engine, sink)
}

fn studio_dir(root: &Path) -> StudioSource {
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(
        root.join("index.html"),
        "<!doctype html><title>Studio</title>",
    )
    .unwrap();
    std::fs::write(root.join("assets/app-3f9a1c.js"), "console.log(1)").unwrap();
    std::fs::write(root.join("favicon.svg"), "<svg/>").unwrap();
    std::fs::write(root.join("../secret.txt"), "secret").unwrap();
    StudioSource::dir(root).unwrap()
}

struct Reply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// One raw HTTP/1.1 request. `Host` defaults to the server address.
async fn http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Reply {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let default_host = addr.to_string();
    let host = headers
        .iter()
        .find(|(k, _)| *k == "Host")
        .map_or(default_host.as_str(), |(_, v)| *v);
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !host.is_empty() {
        req.push_str(&format!("Host: {host}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Length: {}\r\nContent-Type: application/json\r\n",
            body.len()
        ));
    }
    for (k, v) in headers.iter().filter(|(k, _)| *k != "Host") {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines.next().unwrap()[9..12].parse().unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    Reply {
        status,
        headers,
        body: body.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn studio_is_served_with_isolation_headers() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("dist");
    let (srv, _e, _) = start(ServerConfig {
        studio: Some(studio_dir(&root)),
        ..ServerConfig::default()
    });
    assert!(srv.studio().is_some());
    let addr = srv.local_addr();

    let r = http(addr, "GET", "/", &[], "").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("<title>Studio</title>"));
    assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(r.header("cross-origin-opener-policy"), Some("same-origin"));
    assert_eq!(
        r.header("cross-origin-embedder-policy"),
        Some("require-corp")
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert!(r.header("cache-control").unwrap().contains("no-cache"));
    assert!(r.header("content-security-policy").is_some());
    let etag = r.header("etag").unwrap().to_owned();

    // Conditional GET.
    let r = http(addr, "GET", "/index.html", &[("If-None-Match", &etag)], "").await;
    assert_eq!(r.status, 304);

    // Hashed asset: immutable.
    let r = http(addr, "GET", "/assets/app-3f9a1c.js", &[], "").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body, "console.log(1)");
    assert!(
        r.header("content-type")
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(r.header("cache-control").unwrap().contains("immutable"));
    assert_eq!(
        r.header("cross-origin-embedder-policy"),
        Some("require-corp")
    );

    let r = http(addr, "GET", "/favicon.svg", &[], "").await;
    assert_eq!(r.header("content-type"), Some("image/svg+xml"));
    assert!(!r.header("cache-control").unwrap().contains("immutable"));

    // HEAD: headers, no body.
    let r = http(addr, "HEAD", "/", &[], "").await;
    assert_eq!(r.status, 200);
    assert!(r.body.is_empty());

    // SPA fallback for client routes, but not for missing files or the API.
    let r = http(addr, "GET", "/graph/01JFG000000000000000GR0001", &[], "").await;
    assert_eq!(r.status, 200);
    assert!(r.body.contains("<title>Studio</title>"));
    assert_eq!(http(addr, "GET", "/missing.png", &[], "").await.status, 404);
    let r = http(addr, "GET", "/api/v1/nothing", &[], "").await;
    assert_eq!(r.status, 404);
    assert!(!r.body.contains("Studio"));
    assert_eq!(
        http(addr, "GET", "/api/v1/health", &[], "").await.status,
        200
    );

    // Path traversal never leaves the dist directory.
    for p in [
        "/../secret.txt",
        "/%2e%2e/secret.txt",
        "/assets/..%2f..%2fsecret.txt",
        "/assets/%2e%2e/%2e%2e/secret.txt",
        "/..%5csecret.txt",
        "/.env",
    ] {
        let r = http(addr, "GET", p, &[], "").await;
        assert!(!r.body.contains("secret"), "{p} leaked");
        assert_ne!(r.status, 200, "{p}");
    }

    // Writes are not static requests; a foreign Host is refused (DNS rebinding).
    assert_eq!(http(addr, "POST", "/", &[], "{}").await.status, 405);
    let r = http(addr, "GET", "/", &[("Host", "evil.example")], "").await;
    assert_eq!(r.status, 403);
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_studio_the_root_explains_how_to_get_one() {
    let (srv, _e, _) = start(ServerConfig::default());
    let r = http(srv.local_addr(), "GET", "/", &[], "").await;
    assert_eq!(r.status, 404);
    assert!(r.body.contains("lux-engine studio"));
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_origin_is_accepted_and_foreign_origins_are_not() {
    let (srv, _e, _) = start(ServerConfig {
        allowed_hosts: vec!["studio.lan".into()],
        allowed_origins: vec!["https://ops.example".into()],
        ..ServerConfig::default()
    });
    let addr = srv.local_addr();
    let status = |host: &'static str, origin: &'static str| async move {
        http(
            addr,
            "GET",
            "/api/v1/status",
            &[
                ("Host", host),
                ("Origin", origin),
                ("Authorization", &format!("Bearer {TOKEN}")),
            ],
            "",
        )
        .await
        .status
    };
    // The page the engine served under an allowed host name: same origin.
    assert_eq!(
        status("studio.lan:7700", "http://studio.lan:7700").await,
        200
    );
    // Configured origin.
    assert_eq!(status("studio.lan:7700", "https://ops.example").await, 200);
    // Another site, and an unknown host name (DNS rebinding).
    assert_eq!(
        status("studio.lan:7700", "http://other.lan:7700").await,
        403
    );
    assert_eq!(
        status("rebind.example:7700", "http://rebind.example:7700").await,
        403
    );
    // The WebSocket upgrade from the engine's own loopback origin.
    let origin = format!("http://{addr}");
    let mut c = connect(addr, Some(&origin)).await.unwrap();
    assert!(c.hello(None).await["result"].is_object());
    assert!(connect(addr, Some("https://evil.example")).await.is_err());
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_codes_issue_persistent_device_tokens() {
    let (srv, _e, sink) = start(ServerConfig::default());
    let addr = srv.local_addr();
    let issued = srv
        .start_pairing(Role::Operator, "", Duration::from_secs(60))
        .unwrap();
    assert!(
        !format!("{issued:?}").contains(&issued.code),
        "code is redacted"
    );

    let wrong = if issued.code == "000000" {
        "000001"
    } else {
        "000000"
    };
    let r = http(
        addr,
        "POST",
        "/api/v1/pair",
        &[],
        &json!({"code": wrong}).to_string(),
    )
    .await;
    assert_eq!(r.status, 401);

    let body = json!({"code": issued.code, "device_name": "iPad FOH\u{7}"}).to_string();
    let r = http(addr, "POST", "/api/v1/pair", &[], &body).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.header("cache-control"), Some("no-store"));
    let reply = r.json();
    assert_eq!(reply["role"], "operator");
    assert_eq!(reply["session"], false);
    let token = reply["token"].as_str().unwrap().to_owned();
    {
        let stored = sink.0.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].name, "iPad FOH", "control characters stripped");
        assert_eq!(stored[0].role, "operator");
    }
    // The token works, with the operator's permissions.
    let auth = format!("Bearer {token}");
    let r = http(
        addr,
        "GET",
        "/api/v1/status",
        &[("Authorization", &auth)],
        "",
    )
    .await;
    assert_eq!(r.status, 200);
    // Codes are single use.
    let r = http(addr, "POST", "/api/v1/pair", &[], &body).await;
    assert_eq!(r.status, 401);

    // Guessing locks the address out.
    let mut last = 0;
    for _ in 0..12 {
        last = http(
            addr,
            "POST",
            "/api/v1/pair",
            &[],
            &json!({"code": wrong}).to_string(),
        )
        .await
        .status;
    }
    assert_eq!(last, 429);
    // The lockout guards pairing codes and failed credentials, never a valid token: another
    // process on the same address cannot lock the owner's Studio out of its engine.
    let mut owner = connect(addr, None).await.unwrap();
    assert!(owner.hello(None).await["result"].is_object());
    let mut guesser = connect(addr, None).await.unwrap();
    let r = guesser
        .call(
            "session.hello",
            json!({
                "protocol": {"major": 1, "minor": 0},
                "client": {"name": "guess", "version": "0", "kind": "script"},
                "auth": {"token": "not-a-token"},
            }),
        )
        .await;
    assert_eq!(r["error"]["data"]["code"], "RateLimited", "{r}");
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_over_the_websocket() {
    let (srv, _e, _) = start(ServerConfig::default());
    let addr = srv.local_addr();
    let mut admin = connect(addr, None).await.unwrap();
    admin.hello(None).await;
    let r = admin
        .call("auth.pairing.start", json!({"role": "viewer", "ttl_s": 30}))
        .await;
    let code = r["result"]["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 6);
    assert_eq!(r["result"]["role"], "viewer");
    assert_eq!(r["result"]["expires_in_s"], 30);

    let hello = |code: String| {
        json!({"protocol": {"major": 1, "minor": 0},
               "client": {"name": "phone", "version": "0", "kind": "studio"},
               "auth": {"pairing_code": code}})
    };
    let mut phone = connect(addr, None).await.unwrap();
    let r = phone.call("session.hello", hello(code.clone())).await;
    assert_eq!(r["result"]["role"], "viewer", "{r}");
    // A viewer cannot start pairing.
    let r = phone.call("auth.pairing.start", json!({})).await;
    assert_eq!(r["error"]["data"]["code"], "Forbidden", "{r}");
    // Single use.
    let mut again = connect(addr, None).await.unwrap();
    let r = again.call("session.hello", hello(code)).await;
    assert_eq!(r["error"]["data"]["code"], "Unauthorized");
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn local_sessions_need_the_engine_page_on_this_machine() {
    let (srv, _e, sink) = start(ServerConfig::default());
    let addr = srv.local_addr();
    let host = addr.to_string();
    let origin = format!("http://{addr}");
    let body = json!({"device_name": "Chrome"}).to_string();
    let local = |headers: Vec<(&'static str, String)>| {
        let body = body.clone();
        async move {
            let h: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
            http(addr, "POST", "/api/v1/pair/local", &h, &body).await
        }
    };

    // Not a browser page (no Origin), another local page, a cross-site fetch.
    assert_eq!(local(vec![("Host", host.clone())]).await.status, 403);
    let other = format!("http://127.0.0.1:{}", addr.port() + 1);
    assert_eq!(
        local(vec![("Host", host.clone()), ("Origin", other)])
            .await
            .status,
        403
    );
    let r = local(vec![
        ("Host", host.clone()),
        ("Origin", origin.clone()),
        ("Sec-Fetch-Site", "cross-site".into()),
    ])
    .await;
    assert_eq!(r.status, 403);
    // The engine serves plain HTTP: an https origin is not its own page.
    let r = local(vec![
        ("Host", host.clone()),
        ("Origin", format!("https://{addr}")),
    ])
    .await;
    assert_eq!(r.status, 403);
    // A name that resolves elsewhere.
    let r = local(vec![
        ("Host", format!("studio.lan:{}", addr.port())),
        ("Origin", format!("http://studio.lan:{}", addr.port())),
    ])
    .await;
    assert_eq!(r.status, 403);

    let r = local(vec![
        ("Host", host.clone()),
        ("Origin", origin.clone()),
        ("Sec-Fetch-Site", "same-origin".into()),
    ])
    .await;
    if !lux_api::pairing::same_user_check_available() {
        assert_eq!(r.status, 403, "unverifiable platforms pair with a code");
        srv.stop();
        return;
    }
    assert_eq!(r.status, 200, "{}", r.body);
    let reply = r.json();
    assert_eq!(reply["role"], "admin");
    assert_eq!(reply["session"], true);
    assert!(
        sink.0.lock().unwrap().is_empty(),
        "session tokens are not stored"
    );
    let token = reply["token"].as_str().unwrap().to_owned();

    // The session token opens the WebSocket from the engine's page.
    let mut c = connect(addr, Some(&origin)).await.unwrap();
    let r = c
        .call(
            "session.hello",
            json!({"protocol": {"major": 1, "minor": 0},
                   "client": {"name": "Chrome", "version": "0", "kind": "studio"},
                   "auth": {"token": token}}),
        )
        .await;
    assert_eq!(r["result"]["role"], "admin", "{r}");
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn local_sessions_can_be_turned_off() {
    let (srv, _e, _) = start(ServerConfig {
        local_pairing: LocalPairing::Off,
        ..ServerConfig::default()
    });
    let addr = srv.local_addr();
    let origin = format!("http://{addr}");
    let r = http(
        addr,
        "POST",
        "/api/v1/pair/local",
        &[("Origin", &origin)],
        "{}",
    )
    .await;
    assert_eq!(r.status, 403);
    srv.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_topic_delivers_the_latest_health() {
    let (srv, engine, _) = start(ServerConfig::default());
    let addr = srv.local_addr();
    let mut a = connect(addr, None).await.unwrap();
    a.hello(None).await;
    let r = a.call("sub.add", json!({"topic": "devices"})).await;
    assert!(r["result"].is_object(), "{r}");
    let msg = DevicesMsg {
        epoch: 3,
        armed: true,
        devices: vec![DeviceHealthInfo {
            device: "01JFG000000000000000CT0001".into(),
            name: "Bar".into(),
            protocol: "artnet".into(),
            dest: "127.0.0.1:6454".into(),
            state: DeviceHealthState::SendOnly,
            reasons: Vec::new(),
            pps: 44.0,
            bps: 23_000.0,
            fps: 44.0,
            errors_per_s: 0.0,
            eagain_drops: 0,
            late_frames: 0,
            packets: 440,
            rtt_ms: None,
            last_send_ms_ago: Some(10),
        }],
    };
    engine
        .out_tx
        .send(Outbound::Devices(Arc::new(msg.clone())))
        .await
        .unwrap();
    let n = a.wait_note("devices").await;
    let got: DevicesMsg = serde_json::from_value(n["params"].clone()).unwrap();
    assert_eq!(got, msg);
    // A later subscriber gets the cached value right away.
    let mut b = connect(addr, None).await.unwrap();
    b.hello(None).await;
    b.call("sub.add", json!({"topic": "devices"})).await;
    let n = b.wait_note("devices").await;
    assert_eq!(n["params"]["devices"][0]["name"], "Bar");
    srv.stop();
}
