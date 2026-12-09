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
use lux_api::stream::image::ImageHeader;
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
    node_re: Reassembler,
    values_re: Reassembler,
    tele_re: Reassembler,
    /// Complete `node_tap` frames received per stream, including those passed over while
    /// waiting for something else.
    pub(crate) node_frames: std::collections::BTreeMap<u16, u32>,
    /// Decode only this `pixels` stream (`None`: every one; a test with one stream open).
    pub(crate) pixels_stream: Option<u16>,
}

/// One decoded `node_tap` frame (LXB1 kind 3).
#[derive(Clone, Debug)]
pub(crate) struct NodeFrame {
    /// Stream id.
    pub(crate) stream_id: u16,
    /// Low 32 bits of the epoch the frame was rendered with.
    pub(crate) epoch: u32,
    /// Image header of the payload.
    pub(crate) image: ImageHeader,
    /// Image bytes after the header.
    pub(crate) data: Vec<u8>,
}

impl Client {
    /// Connects to `addr` and says hello with `token`.
    pub(crate) async fn connect(addr: SocketAddr, token: &str) -> Self {
        let (c, h) = Self::connect_with(addr, hello_params(token)).await;
        assert_eq!(h["result"]["role"], "admin", "{h}");
        c
    }

    /// Connects to `addr` and sends `session.hello` with `params`; returns the client and the
    /// whole hello response (`result` or `error`).
    pub(crate) async fn connect_with(addr: SocketAddr, params: Value) -> (Self, Value) {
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
            node_re: Reassembler::new(),
            values_re: Reassembler::new(),
            tele_re: Reassembler::new(),
            node_frames: std::collections::BTreeMap::new(),
            pixels_stream: None,
        };
        let h = c.call("session.hello", params).await;
        (c, h)
    }

    /// Sends a request without waiting for its response; returns its id.
    pub(crate) async fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let text = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.ws
            .send(Message::Text(text.to_string().into()))
            .await
            .unwrap();
        id
    }

    /// Drops the connection abruptly (no `session.bye`), like a network failure would.
    pub(crate) async fn drop_connection(mut self) {
        let _ = self.ws.close(None).await;
    }

    /// The next notification `method` within `timeout` (buffered ones first), else `None`.
    pub(crate) async fn note_within(&mut self, method: &str, timeout: Duration) -> Option<Value> {
        if let Some(i) = self.notes.iter().position(|n| n["method"] == method) {
            return Some(self.notes.remove(i));
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.next(left).await {
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["method"] == method {
                        return Some(v);
                    }
                    self.notes.push(v);
                }
                Some(Message::Binary(b)) => {
                    let _ = self.feed_pixels(&b);
                }
                Some(_) => {}
                None => return None,
            }
        }
    }

    async fn next(&mut self, timeout: Duration) -> Option<Message> {
        tokio::time::timeout(timeout, self.ws.next())
            .await
            .ok()
            .flatten()
            .and_then(Result::ok)
    }

    /// Request → whole response (`result` or `error`), buffering notifications; binary frames
    /// in between are dropped (pixels frames still update the delta decoder).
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
                Some(Message::Binary(b)) => {
                    let _ = self.feed_pixels(&b);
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
                Some(Message::Binary(b)) => {
                    let _ = self.feed_pixels(&b);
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
                    if let Some(p) = self.feed_pixels(&b) {
                        return p;
                    }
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

    /// The next pixels frame, or `None` once the connection closed (the engine stopped).
    pub(crate) async fn pixels_or_closed(&mut self) -> Option<Pixels> {
        loop {
            match self.next(Duration::from_secs(30)).await {
                Some(Message::Binary(b)) => {
                    if let Some(p) = self.feed_pixels(&b) {
                        return Some(p);
                    }
                }
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    self.notes.push(v);
                }
                Some(Message::Close(_)) | None => return None,
                Some(_) => {}
            }
        }
    }

    /// Feeds one binary message to the pixels decoder (which keeps delta state, so pixels
    /// frames are decoded even while waiting for other kinds); a complete frame is returned.
    fn feed_pixels(&mut self, b: &[u8]) -> Option<Pixels> {
        let h = Lxb1Header::decode(b).unwrap();
        if h.kind == StreamKind::NodeTap {
            // Counted, then passed over (`node_frame_within` returns them).
            if self.node_re.push(b).unwrap().is_some() {
                *self.node_frames.entry(h.stream_id).or_default() += 1;
            }
            return None;
        }
        if h.kind != StreamKind::Pixels || self.pixels_stream.is_some_and(|id| id != h.stream_id) {
            return None;
        }
        let f = self.re.push(b).unwrap()?;
        let header = f.header;
        let payload = f.payload.to_vec();
        // A dropped keyframe (the client was busy elsewhere): skip deltas until the next
        // periodic keyframe.
        let d = match self.dec.decode(&header, &payload) {
            Ok(d) => d,
            Err(lux_api::stream::pixels::PixelDecodeError::NeedKeyframe) => return None,
            Err(e) => panic!("pixels frame: {e}"),
        };
        Some(Pixels {
            epoch: header.epoch_lo,
            rgb: d.data.as_chunks::<3>().0.to_vec(),
        })
    }

    /// Next complete `telemetry_frames` message (LXB1 kind 7) within `timeout`: its stream id
    /// and payload (`None` if none arrives). Other binary kinds feed the pixels decoder.
    pub(crate) async fn telemetry_within(&mut self, timeout: Duration) -> Option<(u16, Vec<u8>)> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.next(left).await {
                Some(Message::Binary(b)) => {
                    let h = Lxb1Header::decode(&b).unwrap();
                    if h.kind != StreamKind::Telemetry {
                        let _ = self.feed_pixels(&b);
                        continue;
                    }
                    if let Some(f) = self.tele_re.push(&b).unwrap() {
                        return Some((f.header.stream_id, f.payload.to_vec()));
                    }
                }
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    self.notes.push(v);
                }
                Some(_) => {}
                None => return None,
            }
        }
    }

    /// Next complete `node_tap` frame within `timeout` (`None` if none arrives).
    pub(crate) async fn node_frame_within(&mut self, timeout: Duration) -> Option<NodeFrame> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.next(left).await {
                Some(Message::Binary(b)) => {
                    let h = Lxb1Header::decode(&b).unwrap();
                    if h.kind != StreamKind::NodeTap {
                        let _ = self.feed_pixels(&b);
                        continue;
                    }
                    let Some(f) = self.node_re.push(&b).unwrap() else {
                        continue;
                    };
                    *self.node_frames.entry(f.header.stream_id).or_default() += 1;
                    let (image, data) = ImageHeader::split(f.payload).unwrap();
                    return Some(NodeFrame {
                        stream_id: f.header.stream_id,
                        epoch: f.header.epoch_lo,
                        image,
                        data: data.to_vec(),
                    });
                }
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    self.notes.push(v);
                }
                Some(_) => {}
                None => return None,
            }
        }
    }

    /// Waits (up to 30 s) for a `values` stream frame (LXB1 kind 4) in which `slot` has a
    /// value satisfying `want`; returns that value (scalar slots in component 0).
    pub(crate) async fn value_until(
        &mut self,
        slot: u32,
        mut want: impl FnMut([f32; 4]) -> bool,
    ) -> [f32; 4] {
        use lux_api::stream::values::{ValueEntry, decode};
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut last = None;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(!left.is_zero(), "slot {slot} never matched; last {last:?}");
            match self.next(left).await {
                Some(Message::Binary(b)) => {
                    let h = Lxb1Header::decode(&b).unwrap();
                    if h.kind != StreamKind::Values {
                        let _ = self.feed_pixels(&b);
                        continue;
                    }
                    let Some(f) = self.values_re.push(&b).unwrap() else {
                        continue;
                    };
                    for e in decode(f.payload).unwrap() {
                        let (s, v) = match e {
                            ValueEntry::Scalar { slot, value } => (slot, [value, 0.0, 0.0, 0.0]),
                            ValueEntry::Vector { slot, value } => (slot, value),
                        };
                        if s == slot {
                            if want(v) {
                                return v;
                            }
                            last = Some(v);
                        }
                    }
                }
                Some(Message::Text(t)) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    self.notes.push(v);
                }
                Some(_) => {}
                None => panic!("connection closed while waiting for slot {slot}"),
            }
        }
    }

    /// Waits (up to 30 s) for a `node_tap` frame satisfying `want`.
    pub(crate) async fn node_frame_until(
        &mut self,
        mut want: impl FnMut(&NodeFrame) -> bool,
    ) -> NodeFrame {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut last = None;
        // What did arrive meanwhile, per (stream, epoch): a failure then says whether a stream
        // went silent, or kept sending frames of an older epoch.
        let mut seen = std::collections::BTreeMap::<(u16, u32), u32>::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match self.node_frame_within(left).await {
                Some(f) if want(&f) => return f,
                Some(f) => {
                    *seen.entry((f.stream_id, f.epoch)).or_default() += 1;
                    last = Some(f);
                }
                None => {
                    // Stream ends and the engine's own account of the taps and the GPU.
                    let notes: Vec<String> = self
                        .notes
                        .iter()
                        .map(ToString::to_string)
                        .filter(|n| {
                            ["stream.closed", "NODE-TAP", "GPU", "lost", "panic"]
                                .iter()
                                .any(|k| n.contains(k))
                        })
                        .map(|n| n.chars().take(600).collect())
                        .collect();
                    let last = last.map(|f| (f.stream_id, f.epoch, f.image));
                    panic!(
                        "node_tap frames never matched; frames seen per (stream, epoch) {seen:?}; \
                         last {last:?}; notes {notes:#?}"
                    )
                }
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

/// `session.hello` params of a Studio authenticating with `token`.
pub(crate) fn hello_params(token: &str) -> Value {
    json!({
        "protocol": {"major": 1, "minor": 0},
        "client": {"name": "e2e", "version": "0", "kind": "studio"},
        "auth": {"token": token},
        "features": ["patches.v1", "binary.v1"],
    })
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
