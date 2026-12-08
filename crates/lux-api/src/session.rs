//! One WebSocket connection (01 §10.1–§10.10): handshake, authentication, method dispatch,
//! rate limiting, ping/pong, uploads and streams.
//!
//! Tasks per connection:
//!
//! * the **reader** (this module's [`run`]) parses frames and submits requests to Control in
//!   arrival order; replies are awaited in spawned tasks bounded by an in-flight semaphore;
//! * the **writer** drains the connection's [`Outbox`] in priority order and sends pings;
//! * a **stream forwarder** moves frames produced by the engine's Preview thread into the
//!   outbox; one task per `values` stream encodes the readback view.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use lux_commands::undo::UndoScope;
use lux_commands::{CommandEnvelope, GestureBegin, GestureEnd, LiveOp, Origin, TxnId, UndoEntryId};
use lux_core::rt::event::ClientKind;
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::io::AsyncWriteExt;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;

use crate::auth::{Role, RoleGrant, authorize_commands};
use crate::control::{
    ClipRequest, ControlResponse, ProjectRequest, RequestBody, StreamFrame, StreamSpec,
};
use crate::dispatch::{
    self, Bucket, Caller, live_item, live_items, method_permission, output_op, parse,
    parse_or_default, response_json, to_json, transport_op, via_json,
};
use crate::error::LuxError;
use crate::hub::{ClientEntry, OpenStream, show_text};
use crate::outbox::{OutMsg, Outbox};
use crate::patch::PatchRequest;
use crate::proto::{
    DocGetParams, DocQueryParams, DocSnapshotParams, GestureEndResult, GraphTypesParams, HelloAuth,
    HelloParams, HelloResult, HistoryJumpParams, HistoryListParams, LiveCaptureParams,
    LivePathParams, LiveReleaseParams, LiveSetItem, LiveSetParams, NodeTapParams, PROTOCOL_MAJOR,
    PROTOCOL_MINOR, PingParams, PingResult, PixelGeometryParams, PixelsStreamParams,
    ProjectNewParams, ProjectOpenParams, ProjectRecoverParams, ProjectSaveAsParams,
    ProjectSaveParams, ProtocolVersion, ResumeOutcome, SERVER_FEATURES, SUPPORTED_MAJORS,
    SchemaParams, ServerInfo, SessionMode, SessionSetParams, StreamCloseParams, StreamOpenParams,
    StreamOpenResult, StreamUpdateParams, SubAddParams, SubRef, Topic, TxnBeginParams, TxnRef,
    UndoParams, UndoResult, UploadBeginParams, UploadBeginResult, UploadEndParams, UploadEndResult,
    ValidateParams, ValuesStreamParams,
};
use crate::rpc::{self, Call, Incoming};
use crate::server::{AuthMode, Ctx};
use crate::stage::StageRequest;
use crate::stream::values::ValuesEncoder;
use crate::stream::{HEADER_LEN, Lxb1Header, StreamKind};

/// Close codes (01 §10.2).
pub mod close {
    /// Hello missing / auth failed.
    pub const UNAUTHORIZED: u16 = 4401;
    /// Protocol major mismatch.
    pub const VERSION: u16 = 4426;
    /// Protocol violation.
    pub const PROTOCOL: u16 = 1002;
    /// Server going away.
    pub const GOING_AWAY: u16 = 1001;
    /// Normal.
    pub const NORMAL: u16 = 1000;
}

/// Upload chunk size advertised in `asset.upload.begin`.
pub const UPLOAD_CHUNK: u32 = 1 << 20;

type ReplyFuture = Pin<Box<dyn Future<Output = Result<Value, LuxError>> + Send>>;

enum Reply {
    /// Answer now.
    Now(Result<Value, LuxError>),
    /// Answer when the future completes.
    Later(ReplyFuture),
    /// Notification, or a reply already queued.
    Nothing,
}

type WsSink = SplitSink<WebSocket, Message>;

/// Run one connection to completion.
pub(crate) async fn run(ctx: Arc<Ctx>, socket: WebSocket, peer: SocketAddr) {
    ctx.metrics.connections.fetch_add(1, Ordering::Relaxed);
    let (mut sink, mut stream) = socket.split();
    let Some((conn, hello_id, hello)) = handshake(&ctx, &mut sink, &mut stream, peer).await else {
        ctx.metrics.rejected.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let outbox = conn.client.outbox.clone();
    let missed = Arc::new(AtomicU32::new(0));
    let writer = tokio::spawn(writer(ctx.clone(), sink, outbox.clone(), missed.clone()));
    let mut conn = conn;
    conn.after_hello(hello_id, hello);
    if reader(&ctx, &mut conn, &mut stream, &missed).await == ReaderEnd::ServerStopping {
        // Stop reading, but let answers already on their way (e.g. `sys.shutdown`'s own) be
        // queued first: the outbox sends everything queued before its close frame.
        let _ = ctx
            .replies
            .wait_idle_async(crate::server::REPLY_DRAIN)
            .await;
        outbox.close(close::GOING_AWAY, "server shutdown");
    }
    conn.teardown().await;
    outbox.close(close::NORMAL, "");
    let _ = writer.await;
}

async fn send_close(sink: &mut WsSink, code: u16, reason: &str) {
    let _ = sink
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// Wait for `session.hello`, authenticate and register. On failure the socket is answered
/// and closed here.
async fn handshake(
    ctx: &Arc<Ctx>,
    sink: &mut WsSink,
    stream: &mut SplitStream<WebSocket>,
    peer: SocketAddr,
) -> Option<(Conn, Value, HelloParams)> {
    let timeout = Duration::from_millis(u64::from(ctx.config.hello_timeout_ms));
    let first = tokio::time::timeout(timeout, async {
        loop {
            match stream.next().await {
                Some(Ok(Message::Text(t))) => return Some(t),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return None,
            }
        }
    })
    .await;
    let Ok(Some(text)) = first else {
        send_close(sink, close::UNAUTHORIZED, "session.hello expected").await;
        return None;
    };
    let call = match rpc::parse(text.as_str()) {
        Ok(Incoming::Single(Ok(c))) if c.method == "session.hello" && c.id.is_some() => c,
        _ => {
            send_close(sink, close::UNAUTHORIZED, "session.hello expected").await;
            return None;
        }
    };
    let id = call.id.clone().unwrap_or(Value::Null);
    let fail = |e: &LuxError| rpc::err_text(&id, e);
    let hello: HelloParams = match parse(call.params) {
        Ok(h) => h,
        Err(e) => {
            let _ = sink.send(Message::Text(fail(&e).into())).await;
            send_close(sink, close::PROTOCOL, "bad session.hello").await;
            return None;
        }
    };
    if !SUPPORTED_MAJORS.contains(&hello.protocol.major) {
        let e = LuxError::VersionMismatch {
            supported: SUPPORTED_MAJORS.to_vec(),
        };
        let _ = sink.send(Message::Text(fail(&e).into())).await;
        send_close(sink, close::VERSION, "protocol major not supported").await;
        return None;
    }
    let kind = hello.client.kind;
    let grant = match authenticate(ctx, hello.auth.as_ref(), kind, peer) {
        Ok(g) => g,
        Err(e) => {
            let _ = sink.send(Message::Text(fail(&e).into())).await;
            send_close(sink, close::UNAUTHORIZED, "unauthorized").await;
            return None;
        }
    };
    let outbox = Arc::new(Outbox::new(ctx.config.outbox_limits()));
    let resume = hello.resume.as_ref().map(|r| (r.session, r.doc_rev));
    let attached = ctx.hub.attach(kind, Arc::new(grant), outbox, resume);
    let conn = Conn::new(
        ctx.clone(),
        attached.client,
        hello.client.clone(),
        attached.resumed,
        attached.streams,
    );
    Some((conn, id, hello))
}

fn authenticate(
    ctx: &Ctx,
    auth: Option<&HelloAuth>,
    kind: ClientKind,
    peer: SocketAddr,
) -> Result<RoleGrant, LuxError> {
    if ctx.config.auth == AuthMode::None {
        return Ok(RoleGrant::builtin(Role::Admin, kind));
    }
    let now = Instant::now();
    // A valid token is honoured even while the address is locked out. The lockout (01 §15.3)
    // protects the 6-digit pairing codes; tokens are 256-bit random secrets that it does not
    // make any harder to guess, and refusing them would let any process sharing the address
    // (every local process on loopback) lock the owner's Studio and CLI out of the engine.
    if let Some(HelloAuth::Token { token }) = auth
        && let Some(grant) = ctx.auth.verify(token, kind)
    {
        if ctx.limiter.check(peer.ip(), now).is_ok() {
            ctx.limiter.success(peer.ip());
        }
        return Ok(grant);
    }
    if let Err(wait) = ctx.limiter.check(peer.ip(), now) {
        return Err(LuxError::RateLimited {
            retry_after_ms: u32::try_from(wait.as_millis()).unwrap_or(u32::MAX),
        });
    }
    let grant = match auth {
        // Verified above: an unknown token is a failed attempt.
        Some(HelloAuth::Token { .. }) | None => None,
        // A pairing code in `hello` authenticates this session only (no token is issued;
        // devices that reconnect pair over REST, `POST /api/v1/pair`).
        Some(HelloAuth::Pairing { pairing_code }) => {
            ctx.pairing.redeem(pairing_code, now).ok().and_then(|r| {
                let perms = Role::from_name(&r.role)?.default_permissions();
                Some(RoleGrant::new(r.role, kind, perms).with_label(&r.name))
            })
        }
    };
    if let Some(g) = grant {
        ctx.limiter.success(peer.ip());
        Ok(g)
    } else {
        ctx.limiter.failure(peer.ip(), now);
        Err(LuxError::Unauthorized)
    }
}

async fn writer(ctx: Arc<Ctx>, mut sink: WsSink, outbox: Arc<Outbox>, missed: Arc<AtomicU32>) {
    let every = Duration::from_millis(u64::from(ctx.config.ping_interval_ms.max(100)));
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            m = outbox.next() => {
                let Some(m) = m else { break };
                let msg = match m {
                    OutMsg::Text(t) => Message::Text(t.into()),
                    OutMsg::Binary(b) => {
                        ctx.metrics.stream_msgs.fetch_add(1, Ordering::Relaxed);
                        Message::Binary(Bytes::from_owner(b))
                    }
                    OutMsg::Close(code, reason) => {
                        send_close(&mut sink, code, &reason).await;
                        break;
                    }
                };
                if sink.send(msg).await.is_err() {
                    outbox.close(close::GOING_AWAY, "");
                    break;
                }
            }
            _ = ping.tick() => {
                if missed.fetch_add(1, Ordering::Relaxed) >= ctx.config.missed_pongs {
                    send_close(&mut sink, close::GOING_AWAY, "ping timeout").await;
                    outbox.close(close::GOING_AWAY, "ping timeout");
                    break;
                }
                if sink.send(Message::Ping(Bytes::from_static(b"lux"))).await.is_err() {
                    outbox.close(close::GOING_AWAY, "");
                    break;
                }
            }
        }
    }
    let _ = sink.close().await;
}

/// Why [`reader`] returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReaderEnd {
    /// The client closed, the socket failed, or the outbox was closed.
    Closed,
    /// The server is stopping: the caller drains in-flight replies, then closes.
    ServerStopping,
}

async fn reader(
    ctx: &Arc<Ctx>,
    conn: &mut Conn,
    stream: &mut SplitStream<WebSocket>,
    missed: &AtomicU32,
) -> ReaderEnd {
    let mut stop = ctx.shutdown.clone();
    let mut flush = tokio::time::interval(Duration::from_millis(5));
    flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if conn.client.outbox.is_closed() {
            return ReaderEnd::Closed;
        }
        tokio::select! {
            m = stream.next() => {
                let Some(Ok(m)) = m else { return ReaderEnd::Closed };
                missed.store(0, Ordering::Relaxed);
                match m {
                    Message::Text(t) => conn.on_text(t.as_str()),
                    Message::Binary(b) => conn.on_binary(&b).await,
                    Message::Close(_) => return ReaderEnd::Closed,
                    Message::Ping(_) | Message::Pong(_) => {}
                }
            }
            _ = flush.tick(), if !conn.live_pending.is_empty() => conn.flush_live(),
            () = crate::server::stopped(&mut stop) => return ReaderEnd::ServerStopping,
        }
    }
}

struct ValuesHandle {
    ctl: mpsc::UnboundedSender<ValuesCtl>,
    task: JoinHandle<()>,
}

enum ValuesCtl {
    Keyframe,
    Rate(f32),
    Slots(Option<Vec<u32>>),
}

struct Upload {
    file: tokio::fs::File,
    path: PathBuf,
    hasher: sha2::Sha256,
    name: String,
    mime: Option<String>,
    size: u64,
    received: u64,
    next_chunk: u32,
    sha256: String,
    failed: Option<LuxError>,
}

struct Conn {
    ctx: Arc<Ctx>,
    client: Arc<ClientEntry>,
    caller: Caller,
    resumed: Option<bool>,
    resume_streams: Vec<OpenStream>,
    inflight: Arc<Semaphore>,
    cmd_bucket: Bucket,
    live_bucket: Bucket,
    live_pending: BTreeMap<String, LiveSetItem>,
    stream_tx: mpsc::Sender<StreamFrame>,
    forwarder: JoinHandle<()>,
    values: HashMap<u16, ValuesHandle>,
    next_stream: u16,
    uploads: HashMap<u16, Upload>,
    next_upload: u16,
    strict: bool,
}

impl Conn {
    fn new(
        ctx: Arc<Ctx>,
        client: Arc<ClientEntry>,
        info: crate::proto::ClientInfo,
        resumed: Option<bool>,
        resume_streams: Vec<OpenStream>,
    ) -> Self {
        client.set_user(Some(info.name.clone()));
        // History and lock origins carry the display name (07 §21.7 "by iPad FOH"): the
        // `session.set {name}` kept across a resume, else the pairing's name, else the hello's.
        let origin = Origin {
            client: client.id,
            kind: client.kind,
            user: Some(client.display_name().into()),
            session: info.instance,
        };
        let caller = Caller {
            origin,
            grant: client.grant.clone(),
        };
        let (stream_tx, mut stream_rx) = mpsc::channel::<StreamFrame>(64);
        let outbox = client.outbox.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(f) = stream_rx.recv().await {
                outbox.push_frame(f.stream_id, f.bytes);
            }
        });
        let now = Instant::now();
        let rate = ctx.config.rate;
        Self {
            inflight: Arc::new(Semaphore::new(ctx.config.max_inflight.max(1) as usize)),
            cmd_bucket: Bucket::new(rate.cmd_per_s, now),
            live_bucket: Bucket::new(rate.live_per_s, now),
            live_pending: BTreeMap::new(),
            stream_tx,
            forwarder,
            values: HashMap::new(),
            next_stream: 1,
            uploads: HashMap::new(),
            next_upload: 1,
            strict: false,
            ctx,
            client,
            caller,
            resumed,
            resume_streams,
        }
    }

    /// Answer the hello, tell Control, and reopen resumed streams.
    fn after_hello(&mut self, id: Value, hello: HelloParams) {
        let ctx = self.ctx.clone();
        let features = hello
            .features
            .iter()
            .filter(|f| SERVER_FEATURES.contains(&f.as_str()))
            .cloned()
            .collect();
        // Lint: `PROTOCOL_MINOR` is 0 today; the min matters once it grows.
        #[allow(clippy::unnecessary_min_or_max)]
        let minor = if hello.protocol.major == PROTOCOL_MAJOR {
            hello.protocol.minor.min(PROTOCOL_MINOR)
        } else {
            0
        };
        let show = ctx.engine.show_info();
        let result = HelloResult {
            session: self.client.session,
            client_id: self.client.id.0,
            server: ServerInfo::current(&ctx.config.version),
            protocol: ProtocolVersion {
                major: hello.protocol.major,
                minor,
            },
            role: self.client.grant.role.clone(),
            permissions: self.client.grant.permissions.clone(),
            features,
            doc_rev: ctx.engine.doc_rev(),
            show_epoch: show.epoch,
            resume: self.resumed.map(|ok| {
                if ok {
                    ResumeOutcome::Ok
                } else {
                    ResumeOutcome::ResyncRequired
                }
            }),
            limits: ctx.config.limits(),
        };
        self.client.outbox.push_response(rpc::ok_text(&id, &result));
        if let Err(e) = dispatch::send(
            ctx.engine.as_ref(),
            &self.caller,
            RequestBody::Connected,
            false,
        ) {
            tracing::warn!(client = self.client.id.0, error = %e, "cannot register client with Control");
        }
        for s in std::mem::take(&mut self.resume_streams) {
            if let Err(e) = self.open_stream_with_id(s.stream_id, s.spec) {
                tracing::warn!(stream = s.stream_id, error = %e, "cannot reopen stream on resume");
            }
        }
    }

    async fn teardown(&mut self) {
        for (_, v) in self.values.drain() {
            v.task.abort();
        }
        for s in self.client.streams() {
            if s.spec.kind != StreamKind::Values {
                let _ = dispatch::send(
                    self.ctx.engine.as_ref(),
                    &self.caller,
                    RequestBody::StreamClose {
                        stream_id: s.stream_id,
                    },
                    false,
                );
            }
        }
        for (_, u) in self.uploads.drain() {
            drop(u.file);
            let _ = tokio::fs::remove_file(&u.path).await;
        }
        self.forwarder.abort();
        let _ = dispatch::send(
            self.ctx.engine.as_ref(),
            &self.caller,
            RequestBody::Disconnected,
            false,
        );
        self.ctx.hub.detach(self.client.id);
    }

    fn respond(&self, id: Option<Value>, r: Result<Value, LuxError>) {
        let Some(id) = id else {
            if let Err(e) = r {
                tracing::debug!(error = %e, "notification failed");
            }
            return;
        };
        if r.is_err() {
            self.ctx.metrics.rpc_errors.fetch_add(1, Ordering::Relaxed);
        }
        let text = match r {
            Ok(v) => rpc::ok_text(&id, &v),
            Err(e) => rpc::err_text(&id, &e),
        };
        self.client.outbox.push_response(text);
    }

    fn on_text(&mut self, text: &str) {
        match rpc::parse(text) {
            Err(e) => self.respond(Some(Value::Null), Err(e)),
            Ok(Incoming::Single(item)) => match item {
                Err((id, e)) => self.respond(Some(id), Err(e)),
                Ok(call) => {
                    let id = call.id.clone();
                    let reply = self.dispatch(call);
                    self.finish(id, reply);
                }
            },
            Ok(Incoming::Batch(items)) => {
                let mut parts: Vec<(Value, Reply)> = Vec::new();
                for item in items {
                    match item {
                        Err((id, e)) => parts.push((id, Reply::Now(Err(e)))),
                        Ok(call) => {
                            let id = call.id.clone();
                            let r = self.dispatch(call);
                            if let Some(id) = id {
                                parts.push((id, r));
                            }
                        }
                    }
                }
                if parts.is_empty() {
                    return;
                }
                let outbox = self.client.outbox.clone();
                let metrics = self.ctx.metrics.clone();
                let in_flight = self.ctx.replies.start();
                tokio::spawn(async move {
                    let _in_flight = in_flight; // released after the response is queued
                    let mut out = Vec::with_capacity(parts.len());
                    for (id, r) in parts {
                        let res = match r {
                            Reply::Now(r) => r,
                            Reply::Later(f) => f.await,
                            Reply::Nothing => Ok(json!({})),
                        };
                        if res.is_err() {
                            metrics.rpc_errors.fetch_add(1, Ordering::Relaxed);
                        }
                        out.push(match res {
                            Ok(v) => rpc::ok_text(&id, &v),
                            Err(e) => rpc::err_text(&id, &e),
                        });
                    }
                    outbox.push_response(format!("[{}]", out.join(",")));
                });
            }
        }
    }

    fn finish(&self, id: Option<Value>, reply: Reply) {
        match reply {
            Reply::Now(r) => self.respond(id, r),
            Reply::Nothing => {}
            Reply::Later(f) => {
                let Some(id) = id else {
                    tokio::spawn(async move {
                        let _ = f.await;
                    });
                    return;
                };
                let Ok(permit) = self.inflight.clone().try_acquire_owned() else {
                    self.ctx.metrics.throttled.fetch_add(1, Ordering::Relaxed);
                    self.respond(Some(id), Err(LuxError::busy(50)));
                    return;
                };
                let outbox = self.client.outbox.clone();
                let metrics = self.ctx.metrics.clone();
                let in_flight = self.ctx.replies.start();
                tokio::spawn(async move {
                    let _in_flight = in_flight; // released after the response is queued
                    let r = f.await;
                    drop(permit);
                    if r.is_err() {
                        metrics.rpc_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    outbox.push_response(match r {
                        Ok(v) => rpc::ok_text(&id, &v),
                        Err(e) => rpc::err_text(&id, &e),
                    });
                });
            }
        }
    }

    /// Submit to Control; the reply is mapped by `map`.
    fn control(
        &self,
        body: RequestBody,
        want_reply: bool,
        map: fn(ControlResponse) -> Result<Value, LuxError>,
    ) -> Reply {
        match dispatch::send(self.ctx.engine.as_ref(), &self.caller, body, want_reply) {
            Err(e) => {
                if matches!(e, LuxError::Busy { .. }) {
                    self.ctx.metrics.throttled.fetch_add(1, Ordering::Relaxed);
                }
                Reply::Now(Err(e))
            }
            Ok(None) => Reply::Nothing,
            Ok(Some(rx)) => {
                let timeout = Duration::from_millis(u64::from(self.ctx.config.request_timeout_ms));
                Reply::Later(Box::pin(async move {
                    match tokio::time::timeout(timeout, rx).await {
                        Ok(Ok(Ok(r))) => map(r),
                        Ok(Ok(Err(e))) => Err(e),
                        Ok(Err(_)) => {
                            Err(LuxError::internal("the control thread dropped a request"))
                        }
                        Err(_) => Err(LuxError::busy(1000)),
                    }
                }))
            }
        }
    }

    fn control_default(&self, body: RequestBody, want_reply: bool) -> Reply {
        self.control(body, want_reply, |r| Ok(response_json(r)))
    }

    /// Project operations can take long (saving a large show): no request timeout.
    fn control_untimed(&self, body: RequestBody) -> Reply {
        match dispatch::send(self.ctx.engine.as_ref(), &self.caller, body, true) {
            Err(e) => Reply::Now(Err(e)),
            Ok(None) => Reply::Nothing,
            Ok(Some(rx)) => Reply::Later(Box::pin(async move {
                match rx.await {
                    Ok(Ok(r)) => Ok(response_json(r)),
                    Ok(Err(e)) => Err(e),
                    Err(_) => Err(LuxError::internal("the control thread dropped a request")),
                }
            })),
        }
    }

    /// A status reply from Control with the hub's show lock (Control does not know it).
    fn with_show_lock(&self, reply: Reply) -> Reply {
        let Some(lock_info) = self.ctx.hub.show_lock() else {
            return reply;
        };
        let lock_json = to_json(&lock_info);
        let merge = move |mut v: Value| {
            if let Some(o) = v.as_object_mut() {
                o.insert("show_lock".to_owned(), lock_json);
            }
            v
        };
        match reply {
            Reply::Now(r) => Reply::Now(r.map(merge)),
            Reply::Later(fut) => Reply::Later(Box::pin(async move { fut.await.map(merge) })),
            Reply::Nothing => Reply::Nothing,
        }
    }

    fn dispatch(&mut self, call: Call) -> Reply {
        self.ctx.metrics.rpc_calls.fetch_add(1, Ordering::Relaxed);
        if let Some(p) = method_permission(&call.method)
            && let Err(e) = self.client.grant.require(p)
        {
            return Reply::Now(Err(e));
        }
        if method_permission(&call.method) == Some(crate::auth::Permission::DOC_EDIT)
            && let Err(e) = self.ctx.hub.check_show_lock(&self.client.grant)
        {
            return Reply::Now(Err(e));
        }
        let want = call.id.is_some();
        match self.dispatch_inner(&call.method, call.params, want) {
            Ok(r) => r,
            Err(e) => Reply::Now(Err(e)),
        }
    }

    #[allow(clippy::too_many_lines)] // one arm per method keeps the table greppable
    fn dispatch_inner(
        &mut self,
        method: &str,
        params: Value,
        want: bool,
    ) -> Result<Reply, LuxError> {
        let now = || Reply::Now(Ok(json!({})));
        Ok(match method {
            "session.hello" => {
                return Err(LuxError::InvalidRequest {
                    message: "session.hello was already received".to_owned(),
                });
            }
            "session.bye" => {
                self.client.outbox.close(close::NORMAL, "bye");
                now()
            }
            "session.set" => {
                let p: SessionSetParams = parse(params)?;
                if let Some(name) = &p.name {
                    self.ctx.hub.set_name(&self.client, name)?;
                    self.caller.origin.user = Some(self.client.display_name().into());
                }
                if let Some(s) = p.strict {
                    self.strict = s;
                }
                self.control_default(
                    RequestBody::SessionSet {
                        show_mode: p.mode.map(|m| m == SessionMode::Show),
                        strict: p.strict,
                    },
                    want,
                )
            }
            "sys.ping" => {
                let p: PingParams = parse(params)?;
                let server_ns =
                    u64::try_from(self.ctx.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
                Reply::Now(Ok(to_json(&PingResult { t: p.t, server_ns })))
            }
            "sys.status" => {
                let reply = self.control_default(RequestBody::Status, want);
                self.with_show_lock(reply)
            }
            "engine.status" => match self.ctx.hub.status() {
                Some(s) => Reply::Now(Ok(to_json(s.as_ref()))),
                None => {
                    let reply = self.control_default(RequestBody::Status, want);
                    self.with_show_lock(reply)
                }
            },
            "diag" => Reply::Now(Ok(self
                .ctx
                .hub
                .diag_text()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v.get("params").cloned())
                .unwrap_or_else(|| json!({ "epoch": 0, "rev": 0, "diagnostics": [] })))),
            "sys.shutdown" => self.control_default(RequestBody::Shutdown, want),
            "auth.pairing.start" => {
                let p: crate::proto::PairingStartParams = parse(params)?;
                let ttl = p.ttl_s.map_or(crate::pairing::DEFAULT_CODE_TTL, |s| {
                    Duration::from_secs(u64::from(s))
                });
                let issued = self
                    .ctx
                    .pairing
                    .start(p.role.name(), p.name.trim(), ttl, Instant::now())
                    .map_err(|e| LuxError::internal(e.to_string()))?;
                Reply::Now(Ok(to_json(&crate::proto::PairingStartResult {
                    code: issued.code,
                    role: issued.role.to_string(),
                    expires_in_s: u32::try_from(issued.ttl.as_secs()).unwrap_or(u32::MAX),
                })))
            }
            "schema.get" => {
                let p: SchemaParams = parse(params)?;
                Reply::Now(Ok(crate::schema::json_schema(p.part)))
            }
            "sub.add" => {
                let p: SubAddParams = parse(params)?;
                let sub = self.ctx.hub.subscribe(&self.client, p)?;
                Reply::Now(Ok(to_json(&SubRef { sub })))
            }
            "sub.remove" => {
                let p: SubRef = parse(params)?;
                self.ctx.hub.unsubscribe(&self.client, p.sub)?;
                now()
            }
            "ctl.slots" | "stage.layout" | "telemetry.layout" => {
                let topic = match method {
                    "ctl.slots" => Topic::CtlSlots,
                    "stage.layout" => Topic::StageLayout,
                    _ => Topic::TelemetryLayout,
                };
                let show = self.ctx.engine.show_info();
                let v = show_text(topic, &show)
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v.get("params").cloned())
                    .unwrap_or_default();
                Reply::Now(Ok(v))
            }
            "doc.snapshot" => {
                let p: DocSnapshotParams = parse(params)?;
                let paths = p
                    .paths
                    .map(|ps| {
                        ps.iter()
                            .map(|s| {
                                lux_commands::DocPath::parse(s).map_err(LuxError::invalid_params)
                            })
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?;
                let full = paths.is_none();
                let reply = self.control(RequestBody::Snapshot { paths }, true, |r| match r {
                    ControlResponse::Doc { rev, value } => {
                        Ok(json!({ "rev": rev.0, "doc": value }))
                    }
                    other => Ok(response_json(other)),
                });
                if full {
                    // A full snapshot resynchronizes a lagging client.
                    self.client.outbox.clear_lagging();
                }
                reply
            }
            "doc.get" => {
                let p: DocGetParams = parse(params)?;
                let path =
                    lux_commands::DocPath::parse(&p.path).map_err(|e| LuxError::InvalidParams {
                        message: e.to_string(),
                        path: Some(p.path.clone()),
                    })?;
                self.control_default(
                    RequestBody::Get {
                        path,
                        depth: p.depth,
                    },
                    want,
                )
            }
            "doc.query" => {
                let p: DocQueryParams = parse(params)?;
                self.control_default(RequestBody::Query(p.select), want)
            }
            "cmd.apply" => {
                if !self.cmd_bucket.take(Instant::now()) {
                    self.ctx.metrics.throttled.fetch_add(1, Ordering::Relaxed);
                    return Err(LuxError::RateLimited {
                        retry_after_ms: self.cmd_bucket.retry_after_ms(),
                    });
                }
                let mut env: CommandEnvelope = parse(params)?;
                env.client = self.client.id;
                authorize_commands(&self.client.grant, env.commands.iter())?;
                self.control_default(RequestBody::Apply(env), want)
            }
            "cmd.validate" => {
                let p: ValidateParams = parse(params)?;
                let commands = via_json(&p.commands)?;
                self.control_default(
                    RequestBody::Validate {
                        commands,
                        compile: p.compile,
                    },
                    want,
                )
            }
            "undo" | "redo" => {
                let body = if method == "undo" {
                    let p: UndoParams = parse(params)?;
                    let scope: UndoScope = via_json(&p.scope)?;
                    RequestBody::Undo { scope }
                } else {
                    RequestBody::Redo
                };
                self.control(body, true, |r| match r {
                    ControlResponse::Applied(a) => Ok(to_json(&UndoResult {
                        rev: a.rev.0,
                        entry: a.undo_entry.map(|e| e.0),
                    })),
                    other => Ok(response_json(other)),
                })
            }
            "history.list" => {
                let p: HistoryListParams = parse(params)?;
                self.control_default(
                    RequestBody::HistoryList {
                        limit: p.limit.unwrap_or(100).min(10_000),
                    },
                    want,
                )
            }
            "history.jump" => {
                let p: HistoryJumpParams = parse(params)?;
                self.control(
                    RequestBody::HistoryJump {
                        entry: UndoEntryId(p.entry),
                    },
                    true,
                    |r| match r {
                        ControlResponse::Applied(a) => Ok(json!({ "rev": a.rev.0 })),
                        other => Ok(response_json(other)),
                    },
                )
            }
            "txn.begin" => {
                let p: TxnBeginParams = parse(params)?;
                self.control_default(RequestBody::TxnBegin { label: p.label }, want)
            }
            "txn.commit" => {
                let p: TxnRef = parse(params)?;
                self.control(
                    RequestBody::TxnCommit { txn: TxnId(p.txn) },
                    true,
                    |r| match r {
                        ControlResponse::Applied(a) => {
                            Ok(json!({ "undo_entry": a.undo_entry.map(|e| e.0) }))
                        }
                        other => Ok(response_json(other)),
                    },
                )
            }
            "txn.abort" => {
                let p: TxnRef = parse(params)?;
                self.control_default(RequestBody::TxnAbort { txn: TxnId(p.txn) }, want)
            }
            "gesture.begin" => {
                let g: GestureBegin = parse(params)?;
                self.control_default(RequestBody::GestureBegin(g), want)
            }
            "gesture.update" => {
                // `{gesture, path, value, smoothing_ms?}`: a live.set inside the gesture.
                let item: LiveSetItem = parse(params)?;
                self.live_set(vec![item], want)?
            }
            "gesture.end" => {
                let g: GestureEnd = parse(params)?;
                if g.commit {
                    self.client
                        .grant
                        .require(crate::auth::Permission::DOC_EDIT)?;
                    if let Err(locked) = self.ctx.hub.check_show_lock(&self.client.grant) {
                        // 01 §14.4: no document change under the show lock. The gesture ends
                        // and its live values stay (show semantics), then the commit is
                        // refused.
                        let reply = self.control(
                            RequestBody::GestureAbandon { gesture: g.gesture },
                            true,
                            |r| Ok(response_json(r)),
                        );
                        return Ok(match reply {
                            Reply::Later(f) => Reply::Later(Box::pin(async move {
                                f.await?;
                                Err(locked)
                            })),
                            Reply::Now(r) => Reply::Now(r.and(Err(locked))),
                            Reply::Nothing => Reply::Now(Err(locked)),
                        });
                    }
                }
                self.control(RequestBody::GestureEnd(g), true, |r| match r {
                    ControlResponse::Applied(a) => Ok(to_json(&GestureEndResult {
                        undo_entry: a.undo_entry.map(|e| e.0),
                    })),
                    ControlResponse::Empty => Ok(to_json(&GestureEndResult { undo_entry: None })),
                    other => Ok(response_json(other)),
                })
            }
            "live.set" => {
                let p: LiveSetParams = parse(params)?;
                self.live_set(live_items(p), want)?
            }
            "live.release" => {
                let p: LiveReleaseParams = parse(params)?;
                let op = match p.path {
                    Some(path) => {
                        self.live_pending.remove(&path);
                        LiveOp::ReleaseLive {
                            path: dispatch::param_path(&path)?,
                        }
                    }
                    None => LiveOp::ReleaseAllLive {
                        scope: p
                            .scope
                            .map(|s| {
                                lux_commands::DocPath::parse(&s).map_err(LuxError::invalid_params)
                            })
                            .transpose()?,
                    },
                };
                self.control_default(RequestBody::Live(op), want)
            }
            "live.trigger" => {
                let p: LivePathParams = parse(params)?;
                let op = LiveOp::Trigger {
                    path: dispatch::param_path(&p.path)?,
                };
                self.control_default(RequestBody::Live(op), want)
            }
            "live.capture" => {
                let p: LiveCaptureParams = parse(params)?;
                let op = LiveOp::Capture {
                    scope: p
                        .scope
                        .map(|s| lux_commands::DocPath::parse(&s).map_err(LuxError::invalid_params))
                        .transpose()?,
                    label: p.label,
                };
                self.control_default(RequestBody::Live(op), want)
            }
            "panic" => self.control_default(RequestBody::Live(LiveOp::Panic), want),
            "clip.launch" => {
                let p: crate::proto::ClipLaunchParams = parse(params)?;
                let track = parse_track(&p.track)?;
                self.control_default(
                    RequestBody::Clip(ClipRequest::Launch {
                        track,
                        slot: p.slot,
                    }),
                    want,
                )
            }
            "clip.stop" => {
                let p: crate::proto::ClipStopParams = parse_or_default(params)?;
                let track = p.track.as_deref().map(parse_track).transpose()?;
                self.control_default(RequestBody::Clip(ClipRequest::Stop { track }), want)
            }
            m if m.starts_with("transport.") => {
                let op = transport_op(&m["transport.".len()..], params)?;
                self.control_default(RequestBody::Live(LiveOp::Transport(op)), want)
            }
            "output.test_pattern" => {
                let p: crate::patch::TestPatternParams = parse(params)?;
                p.validate()?;
                self.control_default(RequestBody::TestPattern(p), want)
            }
            "output.identify" => {
                let p: crate::patch::IdentifyParams = parse(params)?;
                p.validate()?;
                self.control_default(RequestBody::Identify(p), want)
            }
            "output.wire_byte" => {
                let p: crate::patch::WireByteParams = parse(params)?;
                p.validate()?;
                self.control_default(RequestBody::WireByte(p), want)
            }
            "output.color_order.apply" => {
                if !self.cmd_bucket.take(Instant::now()) {
                    self.ctx.metrics.throttled.fetch_add(1, Ordering::Relaxed);
                    return Err(LuxError::RateLimited {
                        retry_after_ms: self.cmd_bucket.retry_after_ms(),
                    });
                }
                let p: crate::patch::ColorOrderApplyParams = parse(params)?;
                self.control_default(RequestBody::ColorOrderApply(p), want)
            }
            "stage.emitters" => {
                let p: crate::stage::StageEmittersParams = parse_or_default(params)?;
                self.control_default(RequestBody::Stage(StageRequest::Emitters(p)), want)
            }
            "stage.selection.resolve" => {
                let p: crate::stage::SelectionResolveParams = parse(params)?;
                p.validate()?;
                self.control_default(RequestBody::Stage(StageRequest::SelectionResolve(p)), want)
            }
            "stage.canvases" => {
                self.control_default(RequestBody::Stage(StageRequest::Canvases), want)
            }
            "stage.buffer_map" => {
                let p: crate::stage::BufferMapParams = parse(params)?;
                self.control_default(RequestBody::Stage(StageRequest::BufferMap(p)), want)
            }
            "stage.export_points" => {
                self.control_default(RequestBody::Stage(StageRequest::ExportPoints), want)
            }
            "sys.config.set" => {
                let p: crate::proto::SysConfigSetParams = parse(params)?;
                if let Some(on) = p.show_lock {
                    let name = self.client.display_name();
                    self.ctx
                        .hub
                        .set_show_lock(on.then(|| crate::proto::ShowLockInfo {
                            by: self.client.id.0,
                            name,
                            since_ms: crate::hub::unix_ms(),
                        }));
                }
                now()
            }
            "presence.set" => {
                let p: crate::proto::PresenceSetParams = parse(params)?;
                let name = self.client.display_name();
                self.ctx.hub.set_presence(crate::proto::PresenceEntry {
                    client: self.client.id.0,
                    name,
                    mode: p.mode,
                    selection: p.selection,
                    camera: p.camera,
                });
                now()
            }
            "patch.lookup" => {
                let p: crate::patch::PatchLookupParams = parse(params)?;
                self.control_default(RequestBody::Patch(PatchRequest::Lookup(p)), want)
            }
            "patch.find" => {
                let p: crate::patch::PatchFindParams = parse(params)?;
                let by_channel = p.universe.is_some() && p.channel.is_some();
                let by_byte = p.byte.is_some() && p.controller.is_some();
                if by_channel == by_byte {
                    return Err(LuxError::invalid_params(
                        "give `universe` and `channel`, or `controller` and `byte`",
                    ));
                }
                self.control_default(RequestBody::Patch(PatchRequest::Find(p)), want)
            }
            "patch.summary" => {
                let p: crate::patch::PatchSummaryParams = if params.is_null() {
                    crate::patch::PatchSummaryParams::default()
                } else {
                    parse(params)?
                };
                self.control_default(RequestBody::Patch(PatchRequest::Summary(p)), want)
            }
            "patch.guardrails" => {
                self.control_default(RequestBody::Patch(PatchRequest::Guardrails), want)
            }
            "patch.fix" => {
                if !self.cmd_bucket.take(Instant::now()) {
                    self.ctx.metrics.throttled.fetch_add(1, Ordering::Relaxed);
                    return Err(LuxError::RateLimited {
                        retry_after_ms: self.cmd_bucket.retry_after_ms(),
                    });
                }
                let p: crate::patch::PatchFixParams = parse(params)?;
                self.control_default(RequestBody::PatchFix(p), want)
            }
            m if m.starts_with("output.") => {
                let (op, perm) = output_op(&m["output.".len()..], &params)?;
                self.client.grant.require(perm)?;
                if let lux_commands::OutputOp::Blackout { on } = op {
                    // Works even when Control is busy (01 §16.2).
                    self.ctx.engine.blackout(on);
                }
                self.control_default(RequestBody::Live(LiveOp::Output(op)), want)
            }
            "params.list" => {
                let p: crate::proto::ParamsListParams = parse(params)?;
                self.control_default(
                    RequestBody::ParamsList {
                        prefix: p.prefix,
                        live_only: p.live_only,
                    },
                    want,
                )
            }
            "graph.types" => {
                let p: GraphTypesParams = parse(params)?;
                self.control_default(RequestBody::GraphTypes(p), want)
            }
            "graph.diagnostics" => {
                let p: crate::proto::GraphDiagnosticsParams = parse(params)?;
                self.control_default(RequestBody::GraphDiagnostics(p), want)
            }
            "graph.node_types" => {
                let p: crate::proto::GraphNodeTypesParams = parse(params)?;
                self.control_default(RequestBody::GraphNodeTypes(p), want)
            }
            "shader.reflect" => {
                let p: crate::proto::ShaderReflectParams = parse(params)?;
                self.control_default(RequestBody::ShaderReflect(p), want)
            }
            "shader.enable" => {
                let p: crate::proto::ShaderEnableParams = parse(params)?;
                self.control_default(RequestBody::ShaderEnable(p), want)
            }
            "shader.status" => {
                let p: crate::proto::ShaderStatusParams = parse(params)?;
                self.control_default(RequestBody::ShaderStatus(p), want)
            }
            "engine.gpu_retry" => self.control_default(RequestBody::GpuRetry, want),
            "stage.pixel_geometry" => {
                let p: PixelGeometryParams = parse(params)?;
                p.sections()?;
                self.control_default(RequestBody::PixelGeometry(p), want)
            }
            "project.new" => {
                let p: ProjectNewParams = parse(params)?;
                self.control_untimed(RequestBody::Project(ProjectRequest::New {
                    path: p.path.into(),
                    name: p.name,
                }))
            }
            "project.open" => {
                let p: ProjectOpenParams = parse(params)?;
                self.control_untimed(RequestBody::Project(ProjectRequest::Open {
                    path: p.path.into(),
                    opts: via_json(&p.opts)?,
                }))
            }
            "project.save" => {
                let p: ProjectSaveParams = parse(params)?;
                self.control_untimed(RequestBody::Project(ProjectRequest::Save {
                    opts: via_json(&p.opts)?,
                }))
            }
            "project.save_as" => {
                let p: ProjectSaveAsParams = parse(params)?;
                self.control_untimed(RequestBody::Project(ProjectRequest::SaveAs {
                    path: p.path.into(),
                    opts: via_json(&p.opts)?,
                }))
            }
            "project.close" => self.control_untimed(RequestBody::Project(ProjectRequest::Close)),
            "project.list_recent" => {
                self.control_default(RequestBody::Project(ProjectRequest::ListRecent), want)
            }
            "project.recover" => {
                let p: ProjectRecoverParams = parse(params)?;
                self.control_untimed(RequestBody::Project(ProjectRequest::Recover {
                    choice: via_json(&p.choice)?,
                }))
            }
            "asset.upload.begin" => {
                let p: UploadBeginParams = parse(params)?;
                return Ok(self.upload_begin(p));
            }
            "asset.upload.end" => {
                let p: UploadEndParams = parse(params)?;
                return Ok(self.upload_end(p.upload_id));
            }
            "stream.open" => {
                let p: StreamOpenParams = parse(params)?;
                let stream_id = self.alloc_stream_id()?;
                let spec = StreamSpec {
                    kind: p.kind,
                    rate_hz: p.rate_hz,
                    params: p.params,
                };
                // `node_tap` and track-tap `pixels` streams bind engine resources that can be
                // refused (Busy, unknown track), and `telemetry_frames` needs an engine that
                // times frames: wait for Control's answer.
                if matches!(spec.kind, StreamKind::NodeTap | StreamKind::Telemetry)
                    || is_track_tap(&spec)
                {
                    return self.open_node_tap(stream_id, spec);
                }
                self.open_stream_with_id(stream_id, spec)?;
                Reply::Now(Ok(to_json(&StreamOpenResult { stream_id })))
            }
            "stream.update" => {
                let p: StreamUpdateParams = parse(params)?;
                self.update_stream(p, want)?
            }
            "stream.close" => {
                let p: StreamCloseParams = parse(params)?;
                let s =
                    self.client
                        .remove_stream(p.stream_id)
                        .ok_or_else(|| LuxError::NotFound {
                            what: "stream".to_owned(),
                            id: p.stream_id.to_string(),
                        })?;
                self.client.outbox.drop_stream(p.stream_id);
                if let Some(v) = self.values.remove(&p.stream_id) {
                    v.task.abort();
                    now()
                } else {
                    let _ = s;
                    self.control_default(
                        RequestBody::StreamClose {
                            stream_id: p.stream_id,
                        },
                        want,
                    )
                }
            }
            other => {
                return Err(LuxError::MethodNotFound {
                    method: other.to_owned(),
                });
            }
        })
    }

    /// `live.set`: rate limited per client; excess values are coalesced per path and sent
    /// when tokens are available again (the newest value wins).
    fn live_set(&mut self, items: Vec<LiveSetItem>, want: bool) -> Result<Reply, LuxError> {
        let now = Instant::now();
        let mut ops = Vec::with_capacity(items.len());
        for item in items {
            if self.live_pending.is_empty() && self.live_bucket.take(now) {
                ops.push(live_item(item)?);
            } else {
                // Validate now so errors are reported to the caller.
                dispatch::param_path(&item.path)?;
                self.live_pending.insert(item.path.clone(), item);
            }
        }
        if ops.is_empty() {
            return Ok(Reply::Now(Ok(json!({}))));
        }
        let body = if ops.len() == 1 {
            RequestBody::Live(ops.remove(0))
        } else {
            RequestBody::LiveMany(ops)
        };
        Ok(self.control_default(body, want))
    }

    fn flush_live(&mut self) {
        let now = Instant::now();
        let mut ops = Vec::new();
        while let Some(entry) = self.live_pending.first_entry() {
            if !self.live_bucket.take(now) {
                break;
            }
            if let Ok(op) = live_item(entry.remove()) {
                ops.push(op);
            }
        }
        if !ops.is_empty() {
            let _ = dispatch::send(
                self.ctx.engine.as_ref(),
                &self.caller,
                RequestBody::LiveMany(ops),
                false,
            );
        }
    }

    fn alloc_stream_id(&mut self) -> Result<u16, LuxError> {
        let open = self.client.streams();
        if open.len() >= self.ctx.config.max_streams as usize {
            return Err(LuxError::InvalidParams {
                message: format!("at most {} open streams", self.ctx.config.max_streams),
                path: None,
            });
        }
        for _ in 0..u16::MAX {
            let id = self.next_stream;
            self.next_stream = self.next_stream.checked_add(1).unwrap_or(1);
            if id != 0 && !open.iter().any(|s| s.stream_id == id) {
                return Ok(id);
            }
        }
        Err(LuxError::internal("stream ids exhausted"))
    }

    fn open_stream_with_id(&mut self, stream_id: u16, spec: StreamSpec) -> Result<(), LuxError> {
        if !(spec.rate_hz.is_finite() && spec.rate_hz > 0.0 && spec.rate_hz <= 240.0) {
            return Err(LuxError::invalid_params("rate_hz must be within (0, 240]"));
        }
        match spec.kind {
            StreamKind::Values => {
                let p: ValuesStreamParams = if spec.params.is_null() {
                    ValuesStreamParams { slots: None }
                } else {
                    parse(spec.params.clone())?
                };
                let handle = spawn_values(
                    self.ctx.clone(),
                    self.client.outbox.clone(),
                    stream_id,
                    spec.rate_hz,
                    p.slots,
                );
                self.values.insert(stream_id, handle);
            }
            StreamKind::Pixels | StreamKind::NodeTap => {
                if spec.kind == StreamKind::Pixels {
                    let _: PixelsStreamParams = if spec.params.is_null() {
                        PixelsStreamParams::default()
                    } else {
                        parse(spec.params.clone())?
                    };
                } else {
                    let _: NodeTapParams = parse(spec.params.clone())?;
                }
                dispatch::send(
                    self.ctx.engine.as_ref(),
                    &self.caller,
                    RequestBody::StreamOpen {
                        stream_id,
                        spec: spec.clone(),
                        sink: self.stream_tx.clone(),
                    },
                    false,
                )?;
            }
            other => {
                return Err(LuxError::InvalidParams {
                    message: format!("stream kind {other:?} is not available in this version"),
                    path: None,
                });
            }
        }
        self.client.add_stream(OpenStream { stream_id, spec });
        Ok(())
    }

    /// `stream.open {kind: "node_tap"}` (01-10) and `{kind: "pixels", params: {tap:
    /// "track"}}` (E7): unlike the other kinds the reply waits for Control, which validates
    /// the target (graph, node, port, instance; or the track) and allocates a preview slot,
    /// so a bad tap is an error response rather than a later `client.error`.
    /// A refused (or timed-out) open forgets the stream again; a timed-out one is also
    /// closed on the engine side in case Control accepts it late.
    fn open_node_tap(&mut self, stream_id: u16, spec: StreamSpec) -> Result<Reply, LuxError> {
        if !(spec.rate_hz.is_finite() && spec.rate_hz > 0.0 && spec.rate_hz <= 240.0) {
            return Err(LuxError::invalid_params("rate_hz must be within (0, 240]"));
        }
        match spec.kind {
            StreamKind::NodeTap => {
                let _: NodeTapParams = parse(spec.params.clone())?;
            }
            StreamKind::Telemetry => {
                if !spec.params.is_null() {
                    let _: crate::proto::TelemetryFramesParams = parse(spec.params.clone())?;
                }
            }
            _ => {
                let _: PixelsStreamParams = parse(spec.params.clone())?;
            }
        }
        self.client.add_stream(OpenStream {
            stream_id,
            spec: spec.clone(),
        });
        let sent = dispatch::send(
            self.ctx.engine.as_ref(),
            &self.caller,
            RequestBody::StreamOpen {
                stream_id,
                spec,
                sink: self.stream_tx.clone(),
            },
            true,
        );
        let rx = match sent {
            Ok(Some(rx)) => rx,
            Ok(None) => {
                self.client.remove_stream(stream_id);
                return Err(LuxError::internal(
                    "stream.open sent without a reply channel",
                ));
            }
            Err(e) => {
                self.client.remove_stream(stream_id);
                return Err(e);
            }
        };
        let client = Arc::clone(&self.client);
        let ctx = Arc::clone(&self.ctx);
        let caller = self.caller.clone();
        let timeout = Duration::from_millis(u64::from(self.ctx.config.request_timeout_ms));
        Ok(Reply::Later(Box::pin(async move {
            let r = match tokio::time::timeout(timeout, rx).await {
                Ok(Ok(r)) => r.map(|_| ()),
                Ok(Err(_)) => Err(LuxError::internal("the control thread dropped a request")),
                Err(_) => {
                    // Control may still open it: close it there too.
                    let _ = dispatch::send(
                        ctx.engine.as_ref(),
                        &caller,
                        RequestBody::StreamClose { stream_id },
                        false,
                    );
                    Err(LuxError::busy(1000))
                }
            };
            match r {
                Ok(()) => Ok(to_json(&StreamOpenResult { stream_id })),
                Err(e) => {
                    client.remove_stream(stream_id);
                    client.outbox.drop_stream(stream_id);
                    Err(e)
                }
            }
        })))
    }

    fn update_stream(&mut self, p: StreamUpdateParams, want: bool) -> Result<Reply, LuxError> {
        if !self
            .client
            .streams()
            .iter()
            .any(|s| s.stream_id == p.stream_id)
        {
            return Err(LuxError::NotFound {
                what: "stream".to_owned(),
                id: p.stream_id.to_string(),
            });
        }
        self.client
            .update_stream(p.stream_id, p.rate_hz, p.params.clone());
        if let Some(v) = self.values.get(&p.stream_id) {
            if p.force_keyframe {
                let _ = v.ctl.send(ValuesCtl::Keyframe);
            }
            if let Some(r) = p.rate_hz {
                let _ = v.ctl.send(ValuesCtl::Rate(r));
            }
            if let Some(params) = p.params {
                let vp: ValuesStreamParams = parse(params)?;
                let _ = v.ctl.send(ValuesCtl::Slots(vp.slots));
            }
            return Ok(Reply::Now(Ok(json!({}))));
        }
        Ok(self.control_default(
            RequestBody::StreamUpdate {
                stream_id: p.stream_id,
                force_keyframe: p.force_keyframe,
                rate_hz: p.rate_hz,
                params: p.params,
            },
            want,
        ))
    }

    fn upload_begin(&mut self, p: UploadBeginParams) -> Reply {
        if p.size > self.ctx.config.max_upload {
            return Reply::Now(Err(LuxError::invalid_params(format!(
                "uploads are limited to {} bytes",
                self.ctx.config.max_upload
            ))));
        }
        if p.sha256.parse::<lux_model::doc::asset::Sha256>().is_err() {
            return Reply::Now(Err(LuxError::invalid_params(
                "sha256 must be 64 hex digits",
            )));
        }
        if self.uploads.len() >= 4 {
            return Reply::Now(Err(LuxError::busy(1000)));
        }
        let upload_id = self.next_upload;
        self.next_upload = self.next_upload.checked_add(1).unwrap_or(1);
        let dir = self.ctx.config.upload_dir();
        let path = dir.join(format!(
            "upload-{}-{}-{upload_id}.part",
            std::process::id(),
            self.client.id.0
        ));
        // Private (0700, owned by us) staging dir; `create_new` never follows or reuses an
        // existing entry (O_EXCL), so a planted file or symlink cannot be written through.
        let file = crate::discovery::create_private_dir(&dir).and_then(|()| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
        });
        match file {
            Err(e) => Reply::Now(Err(LuxError::internal(format!("staging an upload: {e}")))),
            Ok(f) => {
                self.uploads.insert(
                    upload_id,
                    Upload {
                        file: tokio::fs::File::from_std(f),
                        path,
                        hasher: sha2::Sha256::new(),
                        name: p.name,
                        mime: p.mime,
                        size: p.size,
                        received: 0,
                        next_chunk: 0,
                        sha256: p.sha256.to_ascii_lowercase(),
                        failed: None,
                    },
                );
                Reply::Now(Ok(to_json(&UploadBeginResult {
                    upload_id,
                    chunk_size: UPLOAD_CHUNK,
                })))
            }
        }
    }

    /// One binary frame: only upload chunks are accepted from clients (01 §10.10). The chunk
    /// number travels in the header's `seq`; chunks must arrive in order.
    async fn on_binary(&mut self, b: &[u8]) {
        let h = match Lxb1Header::decode(b) {
            Ok(h) if h.kind == StreamKind::UploadChunk => h,
            _ => {
                self.client
                    .outbox
                    .close(close::PROTOCOL, "only upload chunks may be sent as binary");
                return;
            }
        };
        let Some(u) = self.uploads.get_mut(&h.stream_id) else {
            return;
        };
        if u.failed.is_some() {
            return;
        }
        let data = &b[HEADER_LEN..];
        if h.seq != u.next_chunk {
            u.failed = Some(LuxError::invalid_params(format!(
                "upload chunk {} arrived, expected {}",
                h.seq, u.next_chunk
            )));
            return;
        }
        if u.received + data.len() as u64 > u.size {
            u.failed = Some(LuxError::invalid_params("upload is larger than announced"));
            return;
        }
        if let Err(e) = u.file.write_all(data).await {
            u.failed = Some(LuxError::internal(format!("writing an upload: {e}")));
            return;
        }
        u.hasher.update(data);
        u.received += data.len() as u64;
        u.next_chunk += 1;
    }

    fn upload_end(&mut self, upload_id: u16) -> Reply {
        let Some(mut u) = self.uploads.remove(&upload_id) else {
            return Reply::Now(Err(LuxError::NotFound {
                what: "upload".to_owned(),
                id: upload_id.to_string(),
            }));
        };
        let engine = self.ctx.engine.clone();
        let caller = self.caller.clone();
        Reply::Later(Box::pin(async move {
            let result = async {
                if let Some(e) = u.failed.take() {
                    return Err(e);
                }
                u.file
                    .flush()
                    .await
                    .map_err(|e| LuxError::internal(format!("flushing an upload: {e}")))?;
                if u.received != u.size {
                    return Err(LuxError::invalid_params(format!(
                        "upload incomplete: {} of {} bytes",
                        u.received, u.size
                    )));
                }
                let digest = hex(&u.hasher.finalize_reset());
                if digest != u.sha256 {
                    return Err(LuxError::invalid_params("sha256 mismatch"));
                }
                let sha256 = digest
                    .parse::<lux_model::doc::asset::Sha256>()
                    .map_err(LuxError::internal)?;
                let r = dispatch::call(
                    engine.as_ref(),
                    &caller,
                    RequestBody::AssetImport {
                        staged: u.path.clone(),
                        name: u.name.clone(),
                        sha256,
                        mime: u.mime.clone(),
                    },
                )
                .await?;
                let asset = response_json(r);
                Ok(to_json(&UploadEndResult {
                    asset_id: asset
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    hash: digest,
                    asset,
                }))
            }
            .await;
            drop(u.file);
            let _ = tokio::fs::remove_file(&u.path).await;
            result
        }))
    }
}

/// A track id parameter (`InvalidParams` with `path: "track"` if malformed).
/// `true` for a `pixels` stream on the track tap (E7).
fn is_track_tap(spec: &StreamSpec) -> bool {
    spec.kind == StreamKind::Pixels
        && spec.params.get("tap").and_then(Value::as_str) == Some("track")
}

fn parse_track(s: &str) -> Result<lux_core::id::TrackId, LuxError> {
    s.parse().map_err(|e| LuxError::InvalidParams {
        message: format!("{s:?} is not a track id: {e}"),
        path: Some("track".to_owned()),
    })
}

/// Lower-case hex.
#[must_use]
pub fn hex(b: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    s
}

fn spawn_values(
    ctx: Arc<Ctx>,
    outbox: Arc<Outbox>,
    stream_id: u16,
    rate_hz: f32,
    slots: Option<Vec<u32>>,
) -> ValuesHandle {
    let (ctl, mut rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut enc = ValuesEncoder::new(stream_id);
        let mut slots = slots;
        let mut widths: Vec<u8> = Vec::new();
        let mut widths_epoch = None;
        let mut out = Vec::new();
        let period = |r: f32| Duration::from_secs_f64(1.0 / f64::from(r.clamp(0.1, 240.0)));
        let mut tick = tokio::time::interval(period(rate_hz));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                c = rx.recv() => match c {
                    None => break,
                    Some(ValuesCtl::Keyframe) => enc.force_keyframe(),
                    Some(ValuesCtl::Rate(r)) => {
                        tick = tokio::time::interval(period(r));
                        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    }
                    Some(ValuesCtl::Slots(s)) => {
                        slots = s;
                        widths_epoch = None;
                        enc.force_keyframe();
                    }
                },
                _ = tick.tick() => {
                    let Some(rb) = ctx.engine.readback() else { continue };
                    if widths_epoch != Some(rb.epoch) {
                        let show = ctx.engine.show_info();
                        widths = show.slot_widths();
                        if let Some(sel) = &slots {
                            for (i, w) in widths.iter_mut().enumerate() {
                                if !sel.iter().any(|s| *s as usize == i) {
                                    *w = 0;
                                }
                            }
                        }
                        widths_epoch = Some(rb.epoch);
                    }
                    out.clear();
                    match enc.encode(&rb.resolved, &widths, rb.epoch.0, rb.frame_time.0, &mut out) {
                        Ok(true) => {
                            for m in out.drain(..) {
                                outbox.push_frame(stream_id, m);
                            }
                        }
                        Ok(false) => {}
                        Err(e) => tracing::warn!(stream = stream_id, error = %e, "values frame dropped"),
                    }
                }
            }
        }
    });
    ValuesHandle { ctl, task }
}
