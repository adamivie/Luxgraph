//! M1c API additions over a real WebSocket (`docs/dev/M1c-frontend.md` §5): the permission
//! matrix of the new methods, the show lock (B9a) and presence fan-out (B9b), and the
//! `stage.*` / wizard methods reaching Control.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::{Client, TOKEN, connect, fake_engine};
use lux_api::auth::{TokenRecord, TokenSet, TokenVerifier};
use lux_api::server::{ApiServer, ServerConfig};
use serde_json::{Value, json};

const EDITOR: &str = "test-editor-token-0123456789abcdefghijklmnopq";
const VIEWER: &str = "test-viewer-token-0123456789abcdefghijklmnopq";
const OPERATOR: &str = "test-operator-token-0123456789abcdefghijklmno";

fn start() -> (ApiServer, Arc<common::FakeEngine>) {
    let engine = fake_engine();
    let config = ServerConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        ..ServerConfig::default()
    };
    let mut tokens = TokenSet::with_owner_token(TOKEN).unwrap();
    tokens.add(TokenRecord::new("editor", "editor", EDITOR).unwrap());
    tokens.add(TokenRecord::new("viewer", "viewer", VIEWER).unwrap());
    tokens.add(TokenRecord::new("operator", "operator", OPERATOR).unwrap());
    let auth: Arc<dyn TokenVerifier> = Arc::new(tokens);
    (
        ApiServer::start(config, engine.clone(), auth).unwrap(),
        engine,
    )
}

async fn client(srv: &ApiServer, token: &str, name: &str) -> Client {
    let mut c = connect(srv.local_addr(), None).await.unwrap();
    let h = c
        .call(
            "session.hello",
            json!({
                "protocol": {"major": 1, "minor": 0},
                "client": {"name": name, "version": "0", "kind": "studio"},
                "auth": {"token": token},
                "features": ["patches.v1", "presence"],
            }),
        )
        .await;
    assert!(h.get("result").is_some(), "{h}");
    c
}

fn error_code(v: &Value) -> Option<i64> {
    v["error"]["code"].as_i64()
}

fn set_name(seq: u64, name: &str) -> Value {
    json!({"seq": seq, "commands": [{"kind": "set", "args": {"path": "/project/name", "value": name}}]})
}

const FORBIDDEN: i64 = -32002;
const SHOW_LOCKED: i64 = -32012;

#[tokio::test(flavor = "multi_thread")]
async fn permission_matrix_of_the_new_methods() {
    let (srv, _engine) = start();
    let mut viewer = client(&srv, VIEWER, "viewer").await;
    let mut operator = client(&srv, OPERATOR, "operator").await;
    let mut editor = client(&srv, EDITOR, "editor").await;
    let prop = "01J0000000000000000000000A";
    let controller = "01J0000000000000000000000B";
    let reads = [
        ("stage.emitters", json!({})),
        ("stage.selection.resolve", json!({"text": "all"})),
        ("stage.canvases", Value::Null),
        ("stage.buffer_map", json!({"target": {"prop": prop}})),
        ("stage.export_points", Value::Null),
        ("patch.summary", json!({"detail": true})),
    ];
    for (m, p) in &reads {
        let r = viewer.call(m, p.clone()).await;
        assert!(r.get("result").is_some(), "{m}: {r}");
    }
    let wire = json!({"controller": controller, "port": 0, "byte": 1, "on": true});
    assert_eq!(
        error_code(&viewer.call("output.wire_byte", wire.clone()).await),
        Some(FORBIDDEN)
    );
    assert!(
        operator
            .call("output.wire_byte", wire)
            .await
            .get("result")
            .is_some()
    );
    let apply =
        json!({"controller": controller, "port": 0, "answers": ["green", "red", "blue"], "seq": 1});
    assert_eq!(
        error_code(
            &operator
                .call("output.color_order.apply", apply.clone())
                .await
        ),
        Some(FORBIDDEN)
    );
    assert!(
        editor
            .call("output.color_order.apply", apply)
            .await
            .get("result")
            .is_some()
    );
    assert_eq!(
        error_code(
            &editor
                .call("sys.config.set", json!({"show_lock": true}))
                .await
        ),
        Some(FORBIDDEN)
    );
    // Parameter checks happen before Control.
    let bad = json!({"controller": controller, "port": 0, "byte": 4, "on": true});
    assert_eq!(
        error_code(&operator.call("output.wire_byte", bad).await),
        Some(-32602)
    );
    assert_eq!(
        error_code(&viewer.call("stage.selection.resolve", json!({})).await),
        Some(-32602)
    );
    assert_eq!(
        error_code(
            &viewer
                .call("stage.pixel_geometry", json!({"fields": "pos,uv"}))
                .await
        ),
        Some(-32602)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn show_lock_refuses_edits_except_from_admins() {
    let (srv, _engine) = start();
    let mut admin = client(&srv, TOKEN, "lux-studio").await;
    let mut editor = client(&srv, EDITOR, "lux-studio").await;
    // Without a `session.set {name}` the lock names the token ("local owner").
    let r = admin.call("session.set", json!({"name": "FOH"})).await;
    assert!(r.get("result").is_some(), "{r}");
    assert!(
        editor
            .call("cmd.apply", set_name(1, "a"))
            .await
            .get("result")
            .is_some()
    );

    let r = admin
        .call("sys.config.set", json!({"show_lock": true}))
        .await;
    assert!(r.get("result").is_some(), "{r}");
    let status = editor.call("engine.status", Value::Null).await;
    let lock = &status["result"]["show_lock"];
    assert_eq!(lock["name"], "FOH", "{status}");
    assert!(lock["since_ms"].as_u64().unwrap() > 0);

    for (m, p) in [
        ("cmd.apply", set_name(2, "b")),
        ("undo", json!({})),
        (
            "output.color_order.apply",
            json!({"controller": "01J0000000000000000000000B", "port": 0, "answers": [], "seq": 3}),
        ),
    ] {
        let r = editor.call(m, p).await;
        assert_eq!(error_code(&r), Some(SHOW_LOCKED), "{m}: {r}");
    }
    // Reads and live control are not edits.
    assert!(
        editor
            .call("doc.snapshot", Value::Null)
            .await
            .get("result")
            .is_some()
    );
    // Admins still edit.
    assert!(
        admin
            .call("cmd.apply", set_name(4, "c"))
            .await
            .get("result")
            .is_some()
    );

    admin
        .call("sys.config.set", json!({"show_lock": false}))
        .await;
    let status = editor.call("sys.status", Value::Null).await;
    assert!(status["result"].get("show_lock").is_none(), "{status}");
    assert!(
        editor
            .call("cmd.apply", set_name(5, "d"))
            .await
            .get("result")
            .is_some()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn presence_is_fanned_out_as_a_snapshot() {
    let (srv, _engine) = start();
    let mut a = client(&srv, EDITOR, "lux-studio").await;
    let mut b = client(&srv, VIEWER, "lux-studio").await;
    // The display name comes from `session.set {name}` (else the token's name, "editor").
    let r = a.call("session.set", json!({"name": "Ana"})).await;
    assert!(r.get("result").is_some(), "{r}");
    assert_eq!(
        error_code(&a.call("session.set", json!({"name": " \u{7} "})).await),
        Some(-32602)
    );
    b.call("sub.add", json!({"topic": "presence"})).await;
    let r = a
        .call(
            "presence.set",
            json!({"mode": "stage", "selection": [{"kind": "prop", "id": "x"}], "camera": {"fov": 40}}),
        )
        .await;
    assert!(r.get("result").is_some(), "{r}");
    // `sub.add` delivers the current (empty) snapshot first.
    let mut n = b.wait_note("presence").await;
    while n["params"]["clients"].as_array().is_some_and(Vec::is_empty) {
        n = b.wait_note("presence").await;
    }
    let clients = n["params"]["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 1);
    assert_eq!(clients[0]["name"], "Ana");
    assert_eq!(clients[0]["mode"], "stage");
    assert_eq!(clients[0]["camera"]["fov"], 40);
    // Renaming re-broadcasts the snapshot with the new name.
    let r = a.call("session.set", json!({"name": "Ana (FOH)"})).await;
    assert!(r.get("result").is_some(), "{r}");
    let mut n = b.wait_note("presence").await;
    while n["params"]["clients"][0]["name"] != "Ana (FOH)" {
        n = b.wait_note("presence").await;
    }
    // A malformed presence is refused.
    assert_eq!(
        error_code(&a.call("presence.set", json!({"selection": 3})).await),
        Some(-32602)
    );
}
