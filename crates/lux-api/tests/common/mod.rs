//! A fake engine for protocol tests: a real [`CommandProcessor`] on a Control thread behind
//! the C5 boundary, plus test hooks (inject outbound messages, publish readbacks, record live
//! ops, produce pixel streams).

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use lux_api::auth::{TokenSet, TokenVerifier};
use lux_api::control::{ControlResponse, RequestBody, StreamFrame};
use lux_api::proto::EngineStatus;
use lux_api::server::{ApiServer, ServerConfig};
use lux_api::stream::pixels::{
    PixelEncoder, PixelEncoderConfig, PixelEncoding, PixelFormat, PixelTap, convert,
};
use lux_api::{
    ControlRequest, ControlTx, EngineHandle, LuxError, Outbound, ReadbackSnapshot, ShowInfo,
};
use lux_commands::{CommandProcessor, LiveOp, NodeCatalog, ProcessorConfig};
use lux_core::{DocRev, IdGen};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Every type and param exists.
#[derive(Debug)]
pub struct AnyCatalog;

impl NodeCatalog for AnyCatalog {
    fn has_type(&self, _: &str) -> bool {
        true
    }
    fn param_default(&self, _: &str, _: &str) -> Option<Value> {
        Some(Value::from(0.0))
    }
}

/// The fake engine.
#[derive(Debug)]
pub struct FakeEngine {
    control: ControlTx,
    readback: Mutex<Option<Arc<ReadbackSnapshot>>>,
    show: Mutex<Arc<ShowInfo>>,
    rev: Arc<AtomicU64>,
    outbound_rx: Mutex<Option<tokio::sync::mpsc::Receiver<Outbound>>>,
    /// Inject Control → API messages.
    pub out_tx: tokio::sync::mpsc::Sender<Outbound>,
    /// Last blackout call.
    pub blackout_on: AtomicBool,
    /// Live ops received, in order.
    pub live: Arc<Mutex<Vec<LiveOp>>>,
    /// Requests received (debug names).
    pub seen: Arc<Mutex<Vec<String>>>,
    /// How long Control takes to answer `sys.shutdown` (ms), to race replies against a stop.
    pub shutdown_reply_delay_ms: Arc<AtomicU64>,
}

impl EngineHandle for FakeEngine {
    fn control(&self) -> &ControlTx {
        &self.control
    }
    fn readback(&self) -> Option<Arc<ReadbackSnapshot>> {
        self.readback.lock().unwrap().clone()
    }
    fn show_info(&self) -> Arc<ShowInfo> {
        self.show.lock().unwrap().clone()
    }
    fn doc_rev(&self) -> DocRev {
        DocRev(self.rev.load(Ordering::Acquire))
    }
    fn take_outbound(&self) -> Option<tokio::sync::mpsc::Receiver<Outbound>> {
        self.outbound_rx.lock().unwrap().take()
    }
    fn blackout(&self, on: bool) {
        self.blackout_on.store(on, Ordering::Release);
    }
}

impl FakeEngine {
    /// Publish a readback view.
    pub fn set_readback(&self, rb: ReadbackSnapshot) {
        *self.readback.lock().unwrap() = Some(Arc::new(rb));
    }
    /// Publish show facts.
    pub fn set_show(&self, s: ShowInfo) {
        *self.show.lock().unwrap() = Arc::new(s);
    }
}

fn demo_doc() -> lux_model::Document {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
    lux_model::load_project(&root)
        .expect("first-light loads")
        .document
}

/// Start the fake engine's Control thread.
pub fn fake_engine() -> Arc<FakeEngine> {
    let (c5_tx, c5_rx) = crossbeam_channel::bounded::<ControlRequest>(64);
    let (out_tx, out_rx) = tokio::sync::mpsc::channel(4096);
    let rev = Arc::new(AtomicU64::new(0));
    let live = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let shutdown_delay = Arc::new(AtomicU64::new(0));
    let engine = Arc::new(FakeEngine {
        control: c5_tx,
        readback: Mutex::new(None),
        show: Mutex::new(Arc::new(ShowInfo::default())),
        rev: rev.clone(),
        outbound_rx: Mutex::new(Some(out_rx)),
        out_tx: out_tx.clone(),
        blackout_on: AtomicBool::new(false),
        live: live.clone(),
        seen: seen.clone(),
        shutdown_reply_delay_ms: shutdown_delay.clone(),
    });
    std::thread::spawn(move || {
        let mut p = CommandProcessor::new(demo_doc(), ProcessorConfig::default(), IdGen::new());
        rev.store(p.doc().rev.0, Ordering::Release);
        let cat = AnyCatalog;
        while let Ok(req) = c5_rx.recv() {
            let now = Instant::now();
            let name = format!("{:?}", req.body);
            seen.lock()
                .unwrap()
                .push(name.split([' ', '(', '{']).next().unwrap_or("").to_owned());
            let publish = |o: &lux_commands::BatchOutcome| {
                if let Some(patch) = &o.patch {
                    let _ = out_tx.try_send(Outbound::Patch(Arc::new(patch.clone())));
                }
            };
            let r: Result<ControlResponse, LuxError> = match &req.body {
                RequestBody::Apply(env) => p
                    .apply(env.clone(), &req.origin, &cat, false, now)
                    .map(|o| {
                        publish(&o);
                        ControlResponse::Applied(o.result)
                    })
                    .map_err(Into::into),
                RequestBody::Undo { scope } => p
                    .undo(*scope, &req.origin, &cat, now)
                    .map(|o| {
                        publish(&o);
                        ControlResponse::Applied(o.result)
                    })
                    .map_err(Into::into),
                RequestBody::Redo => p
                    .redo(&req.origin, &cat, now)
                    .map(|o| {
                        publish(&o);
                        ControlResponse::Applied(o.result)
                    })
                    .map_err(Into::into),
                RequestBody::Snapshot { .. } => Ok(ControlResponse::Doc {
                    rev: p.doc().rev,
                    value: lux_commands::view::snapshot(p.doc()),
                }),
                RequestBody::Get { path, depth } => lux_commands::view::get(p.doc(), path, *depth)
                    .map(|value| ControlResponse::Doc {
                        rev: p.doc().rev,
                        value,
                    })
                    .map_err(|reason| LuxError::ValidationFailed { index: 0, reason }),
                RequestBody::Status => Ok(ControlResponse::Status(Box::new(EngineStatus {
                    version: "test".into(),
                    doc_rev: p.doc().rev,
                    ..EngineStatus::default()
                }))),
                RequestBody::GestureBegin(g) => p
                    .gesture_begin(req.client, g.clone())
                    .map(ControlResponse::Gesture)
                    .map_err(Into::into),
                RequestBody::GestureEnd(g) => p
                    .gesture_end(&req.origin, g.clone(), &cat, now)
                    .map(|(o, _)| match o {
                        Some(o) => {
                            publish(&o);
                            ControlResponse::Applied(o.result)
                        }
                        None => ControlResponse::Empty,
                    })
                    .map_err(Into::into),
                RequestBody::Live(op) => {
                    live.lock().unwrap().push(op.clone());
                    Ok(ControlResponse::Empty)
                }
                RequestBody::LiveMany(ops) => {
                    live.lock().unwrap().extend(ops.iter().cloned());
                    Ok(ControlResponse::Empty)
                }
                RequestBody::StreamOpen {
                    stream_id, sink, ..
                } => {
                    spawn_pixels(*stream_id, sink.clone());
                    Ok(ControlResponse::Empty)
                }
                RequestBody::PixelGeometry(_) => {
                    let g = lux_api::lxpg::PixelGeometry {
                        topo_version: 1,
                        geom_version: 2,
                        pos: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]],
                        ..Default::default()
                    };
                    Ok(ControlResponse::Bytes(
                        g.encode(lux_api::lxpg::LxpgFields::parse(None).unwrap()),
                    ))
                }
                RequestBody::AssetImport {
                    staged,
                    sha256,
                    name,
                    ..
                } => {
                    let size = std::fs::metadata(staged).map(|m| m.len()).unwrap_or(0);
                    Ok(ControlResponse::Json(json!({
                        "id": "01JFG00000000000000000AS01",
                        "sha256": sha256.to_string(),
                        "name": name,
                        "size": size,
                    })))
                }
                RequestBody::Shutdown => {
                    std::thread::sleep(Duration::from_millis(
                        shutdown_delay.load(Ordering::Acquire),
                    ));
                    Ok(ControlResponse::Empty)
                }
                _ => Ok(ControlResponse::Empty),
            };
            rev.store(p.doc().rev.0, Ordering::Release);
            req.respond(r);
        }
    });
    engine
}

/// Three rgb8 pixel frames on `stream_id`.
fn spawn_pixels(stream_id: u16, sink: tokio::sync::mpsc::Sender<StreamFrame>) {
    std::thread::spawn(move || {
        let mut enc =
            PixelEncoder::new(PixelEncoderConfig::new(stream_id, PixelEncoding::DeltaLz4));
        let mut buf = Vec::new();
        let mut out = Vec::new();
        for t in 0..3u64 {
            #[allow(clippy::cast_precision_loss)]
            let rgbw: Vec<[f32; 4]> = (0..16)
                .map(|i| [i as f32 / 16.0, t as f32 / 4.0, 0.0, 0.0])
                .collect();
            let sub = convert(
                &rgbw,
                0,
                16,
                1,
                PixelFormat::Rgb8,
                PixelTap::Master,
                &mut buf,
            );
            out.clear();
            enc.encode(&sub, &buf, 1, t * 16_000_000, false, &mut out)
                .unwrap();
            for m in &out {
                let _ = sink.blocking_send(StreamFrame {
                    stream_id,
                    bytes: m.clone(),
                });
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

/// The owner token used by [`server`].
pub const TOKEN: &str = "test-owner-token-0123456789abcdefghijklmnopq";

/// Start a server on port 0 with the owner token.
pub fn server(mut config: ServerConfig) -> (ApiServer, Arc<FakeEngine>) {
    let engine = fake_engine();
    config.bind = "127.0.0.1:0".parse().unwrap();
    let auth: Arc<dyn TokenVerifier> = Arc::new(TokenSet::with_owner_token(TOKEN).unwrap());
    let s = ApiServer::start(config, engine.clone(), auth).unwrap();
    (s, engine)
}

/// A JSON-RPC WebSocket client.
pub struct Client {
    pub ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    /// Notifications received while waiting for responses.
    pub notes: Vec<Value>,
    /// Binary messages received while waiting.
    pub binary: Vec<Vec<u8>>,
}

/// Connect (no hello yet).
pub async fn connect(addr: std::net::SocketAddr, origin: Option<&str>) -> Result<Client, String> {
    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", "luxgraph.v1".parse().unwrap());
    if let Some(o) = origin {
        req.headers_mut().insert("Origin", o.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|e| e.to_string())?;
    Ok(Client {
        ws,
        next_id: 1,
        notes: Vec::new(),
        binary: Vec::new(),
    })
}

impl Client {
    /// Send raw text.
    pub async fn send_text(&mut self, t: String) {
        self.ws.send(Message::Text(t.into())).await.unwrap();
    }

    /// Next message of any kind (5 s timeout).
    pub async fn next(&mut self) -> Option<Message> {
        tokio::time::timeout(Duration::from_secs(5), self.ws.next())
            .await
            .ok()
            .flatten()
            .and_then(Result::ok)
    }

    /// Request → full response object (`result` or `error`).
    pub async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send_text(
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string(),
        )
        .await;
        self.wait_response(id).await
    }

    /// Wait for the response with `id`, buffering everything else.
    pub async fn wait_response(&mut self, id: u64) -> Value {
        loop {
            match self.next().await {
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v.get("id") == Some(&json!(id)) {
                        return v;
                    }
                    self.notes.push(v);
                }
                Some(Message::Binary(b)) => self.binary.push(b.to_vec()),
                Some(_) => {}
                None => panic!("connection closed while waiting for response {id}"),
            }
        }
    }

    /// Wait for a notification with `method` (buffered ones first).
    pub async fn wait_note(&mut self, method: &str) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return self.notes.remove(i);
        }
        loop {
            match self.next().await {
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["method"] == method {
                        return v;
                    }
                    self.notes.push(v);
                }
                Some(Message::Binary(b)) => self.binary.push(b.to_vec()),
                Some(_) => {}
                None => panic!("connection closed while waiting for {method}"),
            }
        }
    }

    /// `session.hello` with the test token.
    pub async fn hello(&mut self, resume: Option<Value>) -> Value {
        let mut p = json!({
            "protocol": {"major": 1, "minor": 0},
            "client": {"name": "test", "version": "0", "kind": "studio"},
            "auth": {"token": TOKEN},
            "features": ["patches.v1", "binary.v1", "nope"],
        });
        if let Some(r) = resume {
            p["resume"] = r;
        }
        self.call("session.hello", p).await
    }
}
