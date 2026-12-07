//! A minimal JSON-RPC / LXB1 WebSocket client for end-to-end tests against a real engine, and
//! an in-process serving engine ([`Served`]) on loopback.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use lux_api::stream::frame::Reassembler;
use lux_api::stream::pixels::PixelDecoder;
use lux_api::stream::{Lxb1Header, StreamKind};
use lux_engine::backend::{Backend, BackendOptions};
use lux_engine::engine::{EngineOptions, RunReport};
use lux_engine::serve::ServeOptions;
use lux_persist::StoreConfig;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A serving engine running its Control loop on a thread of the test process.
pub(crate) struct Served {
    /// API address.
    pub(crate) addr: SocketAddr,
    /// Owner token.
    pub(crate) token: String,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<RunReport>>,
}

/// Backend options for `project` with every directory (data, cache, runtime, tokens) under
/// `home`.
pub(crate) fn backend_options(project: &Path, home: &Path) -> BackendOptions {
    let serve = ServeOptions {
        runtime_dir: Some(home.join("run")),
        tokens: Some(home.join("config/tokens.json")),
        ..ServeOptions::loopback(0)
    };
    let mut opts = BackendOptions::new(EngineOptions::new(project), serve);
    opts.store = StoreConfig {
        data_dir: home.join("data"),
        cache_dir: home.join("cache"),
        ..StoreConfig::default()
    };
    opts
}

impl Served {
    /// Boots a serving engine for `opts` on a new thread.
    pub(crate) fn start(opts: BackendOptions) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let join = std::thread::Builder::new()
            .name("test-control".into())
            .spawn(move || {
                let mut b = Backend::start(&opts).expect("backend boots");
                tx.send((b.addr().unwrap(), b.token().unwrap(), b.stop_flag()))
                    .unwrap();
                b.run(None);
                b.shutdown().expect("clean shutdown")
            })
            .unwrap();
        let (addr, token, stop) = rx
            .recv_timeout(Duration::from_secs(60))
            .expect("backend started");
        Self {
            addr,
            token,
            stop,
            join: Some(join),
        }
    }

    /// Clean shutdown; returns the run report.
    pub(crate) fn stop(mut self) -> RunReport {
        self.stop.store(true, Ordering::Release);
        self.join.take().unwrap().join().expect("control thread")
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// One decoded pixels frame.
#[derive(Clone, Debug)]
pub(crate) struct Pixels {
    /// Low 32 bits of the epoch the frame was rendered with.
    pub(crate) epoch: u32,
    /// RGB8 bytes per pixel.
    pub(crate) rgb: Vec<[u8; 3]>,
}

/// A connected client.
pub(crate) struct Client {
    ws: Ws,
    next_id: u64,
    /// Buffered notifications.
    pub(crate) notes: Vec<Value>,
    re: Reassembler,
    dec: PixelDecoder,
}

impl Client {
    /// Connects to `addr` and says hello with `token`.
    pub(crate) async fn connect(addr: SocketAddr, token: &str) -> Self {
        let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
        req.headers_mut()
            .insert("Sec-WebSocket-Protocol", "luxgraph.v1".parse().unwrap());
        let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let mut c = Self {
            ws,
            next_id: 1,
            notes: Vec::new(),
            re: Reassembler::new(),
            dec: PixelDecoder::new(),
        };
        let h = c
            .call(
                "session.hello",
                json!({
                    "protocol": {"major": 1, "minor": 0},
                    "client": {"name": "e2e", "version": "0", "kind": "studio"},
                    "auth": {"token": token},
                    "features": ["patches.v1", "binary.v1"],
                }),
            )
            .await;
        assert_eq!(h["result"]["role"], "admin", "{h}");
        c
    }

    async fn next(&mut self, timeout: Duration) -> Option<Message> {
        tokio::time::timeout(timeout, self.ws.next())
            .await
            .ok()
            .flatten()
            .and_then(Result::ok)
    }

    /// Request → whole response (`result` or `error`), buffering notifications and dropping
    /// binary frames.
    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let text = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.ws
            .send(Message::Text(text.to_string().into()))
            .await
            .unwrap();
        loop {
            match self.next(Duration::from_secs(30)).await {
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v.get("id") == Some(&json!(id)) {
                        return v;
                    }
                    self.notes.push(v);
                }
                Some(_) => {}
                None => panic!("no response to {method}"),
            }
        }
    }

    /// `call` that must succeed; returns `result`.
    pub(crate) async fn ok(&mut self, method: &str, params: Value) -> Value {
        let r = self.call(method, params).await;
        assert!(r.get("error").is_none(), "{method} failed: {r}");
        r["result"].clone()
    }

    /// Waits for a notification `method` (buffered ones first).
    pub(crate) async fn note(&mut self, method: &str) -> Value {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return self.notes.remove(i);
        }
        loop {
            match self.next(Duration::from_secs(30)).await {
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["method"] == method {
                        return v;
                    }
                    self.notes.push(v);
                }
                Some(_) => {}
                None => panic!("no {method} notification"),
            }
        }
    }

    /// Next complete pixels frame (rgb8).
    pub(crate) async fn pixels(&mut self) -> Pixels {
        loop {
            match self.next(Duration::from_secs(30)).await {
                Some(Message::Binary(b)) => {
                    let h = Lxb1Header::decode(&b).unwrap();
                    if h.kind != StreamKind::Pixels {
                        continue;
                    }
                    let Some(f) = self.re.push(&b).unwrap() else {
                        continue;
                    };
                    let header = f.header;
                    let payload = f.payload.to_vec();
                    // A dropped keyframe (the client was busy elsewhere): skip deltas until
                    // the next periodic keyframe.
                    let d = match self.dec.decode(&header, &payload) {
                        Ok(d) => d,
                        Err(lux_api::stream::pixels::PixelDecodeError::NeedKeyframe) => continue,
                        Err(e) => panic!("pixels frame: {e}"),
                    };
                    return Pixels {
                        epoch: header.epoch_lo,
                        rgb: d.data.as_chunks::<3>().0.to_vec(),
                    };
                }
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    self.notes.push(v);
                }
                Some(_) => {}
                None => panic!("no pixels frame"),
            }
        }
    }

    /// Waits (up to 30 s) for a pixels frame satisfying `want`.
    pub(crate) async fn pixels_until(&mut self, mut want: impl FnMut(&Pixels) -> bool) -> Pixels {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let p = self.pixels().await;
            if want(&p) {
                return p;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "pixels never matched; last {p:?}"
            );
        }
    }
}

/// sRGB8 of a linear colour (the `rgb8` pixels format).
pub(crate) fn srgb(c: [f32; 3]) -> [u8; 3] {
    c.map(lux_api::stream::pixels::linear_to_srgb8)
}

/// Every regular file under `root` (relative path → bytes), skipping the lock file, backups
/// and autosave state.
pub(crate) fn project_files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.ends_with(".lock") {
                continue;
            }
            if e.file_type().unwrap().is_dir() {
                walk(root, &p, out);
            } else {
                out.insert(
                    p.strip_prefix(root).unwrap().to_owned(),
                    std::fs::read(&p).unwrap(),
                );
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(root, root, &mut out);
    out
}
