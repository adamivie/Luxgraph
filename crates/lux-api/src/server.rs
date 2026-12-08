//! Server configuration and entry point (01 §10.1, §11, §15).
//!
//! [`ApiServer::start`] binds synchronously (so bind errors and the resolved port of
//! `--port 0` are known before it returns), then serves `/ws` and the REST routes on a small
//! dedicated tokio runtime. A hub task fans Control's [`Outbound`](crate::Outbound) messages
//! out to the connections and publishes `live.state` from the readback view at 30 Hz.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::auth::{AuthLimiter, OriginPolicy, TokenVerifier};
use crate::control::{EngineHandle, Outbound};
use crate::hub::{Hub, HubConfig};
use crate::metrics::Metrics;
use crate::outbox::OutboxLimits;
use crate::proto::{RateLimits, SUBPROTOCOL};

/// Default port (01 §10.1).
pub const DEFAULT_PORT: u16 = 7700;

/// Default resume window of a dropped session, seconds (01 §10.9).
pub const DEFAULT_SESSION_KEEP_S: u32 = 60;

/// `auth.mode`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    /// Bearer tokens (default).
    #[default]
    Token,
    /// No auth — loopback binds only. Every client gets the `admin` role.
    None,
}

/// Server configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Bind address (default `127.0.0.1:7700`; port 0 picks a free port).
    pub bind: SocketAddr,
    /// Auth mode.
    pub auth: AuthMode,
    /// Extra allowed browser origins (`Origin` check on `/ws` and REST).
    pub allowed_origins: Vec<String>,
    /// Extra allowed `Host` names (DNS-rebinding protection; loopback and the bind IP are
    /// always allowed).
    pub allowed_hosts: Vec<String>,
    /// Max text frame (default 16 MiB).
    pub max_text: u32,
    /// Max subscriptions per client.
    pub max_subs: u32,
    /// Max open streams per client.
    pub max_streams: u32,
    /// Max concurrent WebSocket clients.
    pub max_clients: u32,
    /// Max outstanding requests per client (more → `Busy`).
    pub max_inflight: u32,
    /// Hello timeout, ms (default 5000).
    pub hello_timeout_ms: u32,
    /// Reliable queue bound per client, bytes (default 8 MiB).
    pub reliable_queue_bytes: u32,
    /// Reliable queue bound per client, messages (default 10 000).
    pub reliable_queue_len: u32,
    /// Per-client rate limits.
    pub rate: RateLimits,
    /// WebSocket ping interval, ms (default 5000).
    pub ping_interval_ms: u32,
    /// Missed pongs before disconnecting (default 3).
    pub missed_pongs: u32,
    /// How long a dropped session can be resumed, s (default 60).
    pub session_keep_s: u32,
    /// Control reply timeout, ms (default 30 000; project ops are exempt).
    pub request_timeout_ms: u32,
    /// `GET /metrics` without auth.
    pub metrics_public: bool,
    /// `GET /api/v1/schema` without auth (default true).
    pub schema_public: bool,
    /// Where uploads are staged (default: the OS temp dir).
    pub upload_dir: Option<PathBuf>,
    /// Max upload size, bytes (default 4 GiB).
    pub max_upload: u64,
    /// Engine version reported in `session.hello`.
    pub version: String,
    /// The Studio web build served at `/` (07 §2.3); `None` serves the API only.
    #[serde(skip)]
    pub studio: Option<crate::studio::StudioSource>,
    /// Who gets a local browser session without a pairing code (`POST /api/v1/pair/local`).
    pub local_pairing: crate::pairing::LocalPairing,
    /// The engine booted in safe mode: `/health` reports `safe_mode` from the first request,
    /// before the first `engine.status` (see [`HubConfig::boot_safe_mode`]).
    pub boot_safe_mode: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
            auth: AuthMode::Token,
            allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            max_text: 16 << 20,
            max_subs: 64,
            max_streams: 16,
            max_clients: 32,
            max_inflight: 256,
            hello_timeout_ms: 5000,
            reliable_queue_bytes: 8 << 20,
            reliable_queue_len: 10_000,
            rate: RateLimits {
                cmd_per_s: 500,
                live_per_s: 2000,
            },
            ping_interval_ms: 5000,
            missed_pongs: 3,
            session_keep_s: DEFAULT_SESSION_KEEP_S,
            request_timeout_ms: 30_000,
            metrics_public: false,
            schema_public: true,
            upload_dir: None,
            max_upload: 4 << 30,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            studio: None,
            local_pairing: crate::pairing::LocalPairing::default(),
            boot_safe_mode: false,
        }
    }
}

impl ServerConfig {
    /// Outbox limits derived from the config.
    #[must_use]
    pub fn outbox_limits(&self) -> OutboxLimits {
        OutboxLimits {
            reliable_bytes: self.reliable_queue_bytes as usize,
            reliable_count: self.reliable_queue_len as usize,
        }
    }

    /// `limits` of the hello result.
    #[must_use]
    pub const fn limits(&self) -> crate::proto::Limits {
        crate::proto::Limits {
            max_text: self.max_text,
            max_subs: self.max_subs,
            max_streams: self.max_streams,
            rate: self.rate,
        }
    }

    /// Upload staging directory. Defaults to `uploads/` in the per-user runtime directory
    /// ([`crate::discovery::runtime_dir`]), never a shared temp directory: staged files are
    /// hash-verified before import, so nobody else may be able to swap them.
    #[must_use]
    pub fn upload_dir(&self) -> PathBuf {
        self.upload_dir
            .clone()
            .unwrap_or_else(|| crate::discovery::runtime_dir().join("uploads"))
    }
}

/// Server startup failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// Bind failed.
    #[error("cannot bind {addr}: {source}")]
    Bind {
        /// Address.
        addr: SocketAddr,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// `auth.mode = none` on a non-loopback bind.
    #[error("auth mode 'none' is only allowed on loopback binds")]
    InsecureBind,
    /// The tokio runtime could not be created.
    #[error("cannot start the API runtime: {0}")]
    Runtime(#[source] std::io::Error),
    /// [`EngineHandle::take_outbound`] returned `None` (a second server on one engine).
    #[error("the engine's outbound channel was already taken")]
    OutboundTaken,
}

/// Shared server state.
pub(crate) struct Ctx {
    pub config: ServerConfig,
    pub engine: Arc<dyn EngineHandle>,
    pub hub: Arc<Hub>,
    pub auth: Arc<dyn TokenVerifier>,
    pub limiter: AuthLimiter,
    pub origins: OriginPolicy,
    pub metrics: Arc<Metrics>,
    pub started: Instant,
    pub shutdown: watch::Receiver<bool>,
    pub idempotency: crate::rest::IdempotencyCache,
    pub pairing: crate::pairing::PairingCodes,
    /// The bound address (port 0 resolved).
    pub local_addr: SocketAddr,
    /// Replies in flight from a dispatched request to its client's outbox; a graceful stop
    /// waits for them before closing sessions.
    pub replies: Arc<InFlight>,
}

/// Counts replies in flight (a request handed to Control whose answer has not reached its
/// client's outbox yet), so a graceful stop can let them land before closing sessions.
/// Otherwise an answer racing the stop — notably `sys.shutdown`'s own — could be dropped.
#[derive(Debug, Default)]
pub(crate) struct InFlight {
    count: std::sync::Mutex<usize>,
    /// Wakes blocking waiters (the stop thread).
    idle: std::sync::Condvar,
    /// Wakes async waiters (sessions draining before they close).
    idle_async: tokio::sync::Notify,
}

/// One in-flight reply; dropped after its response was queued.
#[derive(Debug)]
pub(crate) struct InFlightGuard(Arc<InFlight>);

impl InFlight {
    /// Registers one reply in flight.
    pub(crate) fn start(self: &Arc<Self>) -> InFlightGuard {
        *self.lock() += 1;
        InFlightGuard(Arc::clone(self))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, usize> {
        self.count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Blocks (a plain thread, never an async task) until no reply is in flight or `timeout`
    /// passes. Returns `true` when idle.
    pub(crate) fn wait_idle(&self, timeout: Duration) -> bool {
        let (count, _) = self
            .idle
            .wait_timeout_while(self.lock(), timeout, |n| *n > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *count == 0
    }

    /// Async [`InFlight::wait_idle`] for session tasks.
    pub(crate) async fn wait_idle_async(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.idle_async.notified();
            tokio::pin!(notified);
            // Register before checking, so a drop to zero in between is not missed.
            notified.as_mut().enable();
            if *self.lock() == 0 {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return *self.lock() == 0;
            }
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut n = self
            .0
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *n = n.saturating_sub(1);
        if *n == 0 {
            self.0.idle.notify_all();
            // Async waiters register (`enable`) before checking the count, so this wakes them.
            self.0.idle_async.notify_waiters();
        }
    }
}

impl std::fmt::Debug for Ctx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ctx")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// A running server (owns its tokio runtime).
#[derive(Debug)]
pub struct ApiServer {
    local_addr: SocketAddr,
    runtime: Option<tokio::runtime::Runtime>,
    shutdown: watch::Sender<bool>,
    ctx: Arc<Ctx>,
}

impl ApiServer {
    /// Bind and start serving on a dedicated runtime.
    ///
    /// # Errors
    /// [`ServerError`].
    pub fn start(
        config: ServerConfig,
        engine: Arc<dyn EngineHandle>,
        auth: Arc<dyn TokenVerifier>,
    ) -> Result<Self, ServerError> {
        if config.auth == AuthMode::None && !config.bind.ip().is_loopback() {
            return Err(ServerError::InsecureBind);
        }
        let listener =
            std::net::TcpListener::bind(config.bind).map_err(|source| ServerError::Bind {
                addr: config.bind,
                source,
            })?;
        let local_addr = listener.local_addr().map_err(|source| ServerError::Bind {
            addr: config.bind,
            source,
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|source| ServerError::Bind {
                addr: config.bind,
                source,
            })?;
        let outbound = engine.take_outbound().ok_or(ServerError::OutboundTaken)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("lux-api")
            .enable_all()
            .build()
            .map_err(ServerError::Runtime)?;
        let metrics = Arc::new(Metrics::default());
        let hub = Arc::new(Hub::new(
            HubConfig {
                session_keep: Duration::from_secs(u64::from(config.session_keep_s)),
                max_subs: config.max_subs,
                boot_safe_mode: config.boot_safe_mode,
                ..HubConfig::default()
            },
            metrics.clone(),
        ));
        hub.set_initial_rev(engine.doc_rev());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let origins = OriginPolicy {
            origins: config.allowed_origins.clone(),
            hosts: config.allowed_hosts.clone(),
            bind_ip: Some(local_addr.ip()),
        };
        let ctx = Arc::new(Ctx {
            config,
            engine,
            hub,
            auth,
            limiter: AuthLimiter::new(10, Duration::from_secs(600), Duration::from_secs(600)),
            origins,
            metrics,
            started: Instant::now(),
            shutdown: shutdown_rx,
            idempotency: crate::rest::IdempotencyCache::default(),
            pairing: crate::pairing::PairingCodes::new(),
            local_addr,
            replies: Arc::default(),
        });
        let app = router(ctx.clone());
        let serve_ctx = ctx.clone();
        runtime.spawn(hub_task(ctx.clone(), outbound));
        runtime.spawn(async move {
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(l) => l,
                Err(e) => {
                    tracing::error!(error = %e, "API listener setup failed");
                    return;
                }
            };
            let mut stop = serve_ctx.shutdown.clone();
            let served = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                stopped(&mut stop).await;
            })
            .await;
            if let Err(e) = served {
                tracing::error!(error = %e, "API server stopped with an error");
            }
        });
        tracing::info!(addr = %local_addr, "API listening");
        Ok(Self {
            local_addr,
            runtime: Some(runtime),
            shutdown: shutdown_tx,
            ctx,
        })
    }

    /// Bound address (port 0 resolved).
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Creates a pairing code (01 §15.3) for `role`, e.g. for the launch link printed by
    /// `lux-engine studio`. The code is redeemed with `POST /api/v1/pair`.
    ///
    /// # Errors
    /// [`crate::pairing::PairingError::Random`].
    pub fn start_pairing(
        &self,
        role: crate::Role,
        name: &str,
        ttl: Duration,
    ) -> Result<crate::pairing::IssuedCode, crate::pairing::PairingError> {
        self.ctx
            .pairing
            .start(role.name(), name, ttl, Instant::now())
    }

    /// The Studio source served at `/`, if any.
    #[must_use]
    pub fn studio(&self) -> Option<&crate::studio::StudioSource> {
        self.ctx.config.studio.as_ref()
    }

    /// Connected WebSocket clients.
    #[must_use]
    pub fn client_count(&self) -> usize {
        self.ctx.hub.client_count()
    }

    /// Graceful stop: close sessions (1001), drain, join.
    pub fn stop(mut self) {
        self.shutdown_now();
    }

    fn shutdown_now(&mut self) {
        let _ = self.shutdown.send(true);
        let ctx = Arc::clone(&self.ctx);
        let runtime = self.runtime.take();
        // Waiting and dropping a runtime both block, which tokio forbids on an async thread (a
        // server stopped from inside another runtime): do it on a plain thread.
        let joined = std::thread::Builder::new()
            .name("lux-api-stop".to_owned())
            .spawn(move || {
                // Let answers already on their way (e.g. `sys.shutdown`'s own) reach their
                // outboxes: an outbox sends everything queued before its close frame.
                if !ctx.replies.wait_idle(REPLY_DRAIN) {
                    tracing::warn!("API stop: replies still in flight after the drain timeout");
                }
                for c in ctx.hub.clients() {
                    c.outbox.close(1001, "server shutdown");
                }
                if let Some(rt) = runtime {
                    // Give writers a moment to flush queued responses and close frames.
                    std::thread::sleep(Duration::from_millis(50));
                    rt.shutdown_timeout(Duration::from_secs(2));
                }
            })
            .map(std::thread::JoinHandle::join);
        if !matches!(joined, Ok(Ok(()))) {
            tracing::warn!("API runtime shutdown did not complete cleanly");
        }
    }
}

/// How long a graceful stop waits for in-flight replies before closing sessions.
pub(crate) const REPLY_DRAIN: Duration = Duration::from_secs(2);

impl Drop for ApiServer {
    fn drop(&mut self) {
        if self.runtime.is_some() {
            self.shutdown_now();
        }
    }
}

/// Resolves once shutdown was requested (or the sender is gone).
pub(crate) async fn stopped(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|s| *s).await.map(|_| ());
}

fn router(ctx: Arc<Ctx>) -> Router {
    Router::new()
        .route("/ws", get(ws_upgrade))
        .merge(crate::rest::routes())
        .fallback(static_files)
        .with_state(ctx)
}

/// Everything no API route matched: the Studio web build (07 §2.3), behind the `Host`
/// check (DNS rebinding); static files need no token (01 §11).
async fn static_files(
    State(ctx): State<Arc<Ctx>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    if !ctx.origins.host_allowed(header_str(&headers, header::HOST)) {
        ctx.metrics
            .rejected
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return (StatusCode::FORBIDDEN, "host not allowed").into_response();
    }
    crate::studio::serve(ctx.config.studio.as_ref(), &method, uri.path(), &headers).await
}

fn header_str(h: &HeaderMap, name: header::HeaderName) -> Option<&str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// `Host` / `Origin` checks shared by `/ws` and REST.
pub(crate) fn check_host_origin(ctx: &Ctx, headers: &HeaderMap) -> Result<(), Response> {
    let host = header_str(headers, header::HOST);
    if !ctx.origins.host_allowed(host) {
        return Err((StatusCode::FORBIDDEN, "host not allowed").into_response());
    }
    if !ctx
        .origins
        .request_allowed(host, header_str(headers, header::ORIGIN))
    {
        return Err((StatusCode::FORBIDDEN, "origin not allowed").into_response());
    }
    Ok(())
}

pub(crate) fn header_value<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

async fn ws_upgrade(
    State(ctx): State<Arc<Ctx>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Err(r) = check_host_origin(&ctx, &headers) {
        ctx.metrics
            .rejected
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return r;
    }
    if ctx.hub.client_count() >= ctx.config.max_clients as usize {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many clients").into_response();
    }
    let max = ctx.config.max_text as usize;
    ws.protocols([SUBPROTOCOL])
        .max_message_size(max.max(crate::stream::MAX_CHUNK + crate::stream::HEADER_LEN))
        .max_frame_size(max.max(crate::stream::MAX_CHUNK + crate::stream::HEADER_LEN))
        .on_upgrade(move |socket| crate::session::run(ctx, socket, peer))
}

/// Tells Control about every session the hub dropped for good, so it forgets their session
/// settings and `seq` dedupe windows (01 §6.1 rule 4 holds across a resume, not beyond it).
/// Ids that do not fit on C5 right now are retried on the next tick.
fn forget_expired_sessions(ctx: &Ctx) {
    let expired = ctx.hub.expire_sessions();
    if expired.is_empty() {
        return;
    }
    let grant = Arc::new(crate::auth::RoleGrant::builtin(
        crate::auth::Role::Admin,
        lux_core::rt::event::ClientKind::Script,
    ));
    let mut rest = expired.into_iter();
    while let Some(client) = rest.next() {
        let caller = crate::dispatch::Caller {
            origin: lux_commands::Origin {
                client,
                ..lux_commands::Origin::system()
            },
            grant: Arc::clone(&grant),
        };
        let sent = crate::dispatch::send(
            ctx.engine.as_ref(),
            &caller,
            crate::control::RequestBody::SessionExpired,
            false,
        );
        if sent.is_err() {
            ctx.hub.requeue_expired(std::iter::once(client).chain(rest));
            return;
        }
    }
}

/// Fan-out loop: Control → hub, with patch coalescing (≤ 60/s) and the 30 Hz `live.state`
/// publisher.
async fn hub_task(ctx: Arc<Ctx>, mut rx: tokio::sync::mpsc::Receiver<Outbound>) {
    let hub = ctx.hub.clone();
    let mut live_tick = tokio::time::interval(Duration::from_millis(33));
    live_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut stop = ctx.shutdown.clone();
    let mut pending = Vec::new();
    let mut last_flush = Instant::now();
    let interval = hub.config().patch_interval;
    loop {
        let flush_in = if pending.is_empty() {
            Duration::from_secs(3600)
        } else {
            interval.saturating_sub(last_flush.elapsed())
        };
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else { break };
                let mut batch = vec![msg];
                while let Ok(m) = rx.try_recv() {
                    batch.push(m);
                }
                for m in batch {
                    if let Outbound::Patch(p) = m {
                        pending.push(p);
                    } else {
                        // Keep ordering: patches before a later reset / history change.
                        if !pending.is_empty() {
                            hub.publish_patches(&pending);
                            pending.clear();
                            last_flush = Instant::now();
                        }
                        hub.publish(m);
                    }
                }
                if !pending.is_empty() && last_flush.elapsed() >= interval {
                    hub.publish_patches(&pending);
                    pending.clear();
                    last_flush = Instant::now();
                }
            }
            () = tokio::time::sleep(flush_in), if !pending.is_empty() => {
                hub.publish_patches(&pending);
                pending.clear();
                last_flush = Instant::now();
            }
            _ = live_tick.tick() => {
                if let Some(rb) = ctx.engine.readback() {
                    hub.publish_live_state(&rb);
                }
                forget_expired_sessions(&ctx);
            }
            () = stopped(&mut stop) => break,
        }
    }
    if !pending.is_empty() {
        hub.publish_patches(&pending);
    }
}
