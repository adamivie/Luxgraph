//! REST/HTTP routes (01 §11): thin wrappers that build the same [`RequestBody`] as the
//! WebSocket methods and go through the same Control path. Authentication is
//! `Authorization: Bearer <token>` only (no cookies, CSRF-immune); `Host` and `Origin` are
//! checked like on `/ws`. Errors are `{ "error": RpcErrorObject }` with the HTTP status of
//! 01 §21.
//!
//! M1 routes: `GET /api/v1/health`, `GET /api/v1/status`, `GET /api/v1/schema`,
//! `GET /api/v1/doc`, `POST /api/v1/doc/query`, `POST /api/v1/commands` (`Idempotency-Key`),
//! `POST /api/v1/undo|redo`, `GET /api/v1/params`, `PUT /api/v1/params/{*path}`,
//! `POST /api/v1/transport/{op}`, `POST /api/v1/output/{op}`, `POST /api/v1/panic`,
//! `POST /api/v1/project/{op}`, `POST /api/v1/assets`, `GET /api/v1/stage/pixel-geometry`,
//! `POST /api/v1/pair` (pairing code → device token), `POST /api/v1/pair/local` (local
//! browser session, see [`crate::pairing`]), `GET /metrics`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use futures_util::StreamExt;
use lux_commands::{CommandEnvelope, GestureBegin, GestureEnd, GestureId, LiveOp, Origin};
use lux_core::rt::event::ClientKind;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::io::AsyncWriteExt;

use crate::auth::{Permission, RoleGrant, authorize_commands};
use crate::control::{ControlResponse, ProjectRequest, RequestBody};
use crate::dispatch::{
    self, Caller, output_op, param_path, parse, response_json, transport_op, via_json,
};
use crate::error::LuxError;
use crate::hub::REST_CLIENT;
use crate::proto::{
    DocQueryParams, ParamPutBody, ParamWriteMode, PixelGeometryParams, ProjectNewParams,
    ProjectOpenParams, ProjectRecoverParams, ProjectSaveAsParams, ProjectSaveParams, SchemaPart,
};
use crate::server::{AuthMode, Ctx, check_host_origin};

/// Cached responses of `POST /api/v1/commands` by `Idempotency-Key` (10 min, 1024 keys).
#[derive(Debug, Default)]
pub struct IdempotencyCache {
    entries: Mutex<HashMap<String, (Instant, u16, Value)>>,
}

const IDEMPOTENCY_TTL: Duration = Duration::from_secs(600);
const IDEMPOTENCY_KEYS: usize = 1024;

impl IdempotencyCache {
    fn get(&self, key: &str) -> Option<(u16, Value)> {
        let mut m = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        m.retain(|_, (t, _, _)| now.duration_since(*t) < IDEMPOTENCY_TTL);
        m.get(key).map(|(_, s, v)| (*s, v.clone()))
    }

    fn put(&self, key: String, status: u16, v: Value) {
        let mut m = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if m.len() >= IDEMPOTENCY_KEYS
            && let Some(oldest) = m
                .iter()
                .min_by_key(|(_, (t, _, _))| *t)
                .map(|(k, _)| k.clone())
        {
            m.remove(&oldest);
        }
        m.insert(key, (Instant::now(), status, v));
    }
}

/// REST error response.
#[derive(Debug)]
pub struct ApiError(pub LuxError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut r = (status, axum::Json(json!({ "error": self.0.to_rpc() }))).into_response();
        if let LuxError::Busy { retry_after_ms, .. } | LuxError::RateLimited { retry_after_ms } =
            self.0
        {
            let secs = retry_after_ms.div_ceil(1000).max(1);
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                r.headers_mut().insert(header::RETRY_AFTER, v);
            }
        }
        r
    }
}

impl From<LuxError> for ApiError {
    fn from(e: LuxError) -> Self {
        Self(e)
    }
}

type ApiResult = Result<Response, Response>;

fn err(e: LuxError) -> Response {
    ApiError(e).into_response()
}

fn ok(v: Value) -> Response {
    axum::Json(v).into_response()
}

/// Host/Origin checks, Bearer auth and the permission check.
fn guard(ctx: &Ctx, headers: &HeaderMap, perm: Option<&str>) -> Result<Caller, Response> {
    ctx.metrics.rest_requests.fetch_add(1, Ordering::Relaxed);
    check_host_origin(ctx, headers)?;
    let kind = ClientKind::Script;
    let grant = if ctx.config.auth == AuthMode::None {
        RoleGrant::builtin(crate::auth::Role::Admin, kind)
    } else {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .ok_or_else(|| err(LuxError::Unauthorized))?;
        ctx.auth
            .verify(token.trim(), kind)
            .ok_or_else(|| err(LuxError::Unauthorized))?
    };
    if let Some(p) = perm {
        grant.require(p).map_err(err)?;
        if p == Permission::DOC_EDIT {
            ctx.hub.check_show_lock(&grant).map_err(err)?;
        }
    }
    Ok(Caller {
        origin: Origin {
            client: REST_CLIENT,
            kind,
            user: Some(grant.role.clone()),
            session: None,
        },
        grant: Arc::new(grant),
    })
}

async fn call(ctx: &Ctx, caller: &Caller, body: RequestBody) -> Result<ControlResponse, Response> {
    dispatch::call(ctx.engine.as_ref(), caller, body)
        .await
        .map_err(err)
}

/// The REST router.
pub(crate) fn routes() -> Router<Arc<Ctx>> {
    Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/status", get(status))
        .route("/api/v1/schema", get(schema))
        .route("/api/v1/doc", get(doc_get))
        .route("/api/v1/doc/query", post(doc_query))
        .route("/api/v1/commands", post(commands))
        .route("/api/v1/undo", post(undo))
        .route("/api/v1/redo", post(redo))
        .route("/api/v1/params", get(params_list))
        .route("/api/v1/params/{*path}", put(param_put))
        .route("/api/v1/transport/{op}", post(transport))
        .route("/api/v1/output/{op}", post(output))
        .route("/api/v1/panic", post(panic_all))
        .route("/api/v1/project/{op}", post(project))
        .route(
            "/api/v1/assets",
            post(assets).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/v1/stage/pixel-geometry", get(pixel_geometry))
        .route("/api/v1/stage/points.csv", get(points_csv))
        .route("/api/v1/pair", post(pair))
        .route("/api/v1/pair/local", post(pair_local))
        .route("/metrics", get(metrics))
}

/// Longest device name kept with a token.
const MAX_DEVICE_NAME: usize = 64;

/// A display name from client input: control characters dropped, trimmed, bounded.
fn device_name(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_DEVICE_NAME)
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        fallback.to_owned()
    } else {
        clean.to_owned()
    }
}

/// A token response: never cached, never stored by intermediaries.
fn token_reply(result: &crate::proto::PairResult) -> Response {
    let mut r = ok(dispatch::to_json(result));
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn locked_out(wait: Duration) -> Response {
    err(LuxError::RateLimited {
        retry_after_ms: u32::try_from(wait.as_millis()).unwrap_or(u32::MAX),
    })
}

/// `POST /api/v1/pair {code, device_name}` (01 §15.3): a pairing code for a device token.
/// Wrong codes count towards the per-IP lockout (429 while locked) and void outstanding
/// codes after [`crate::pairing::MAX_CODE_FAILURES`] attempts.
async fn pair(
    State(ctx): State<Arc<Ctx>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> ApiResult {
    ctx.metrics.rest_requests.fetch_add(1, Ordering::Relaxed);
    check_host_origin(&ctx, &headers)?;
    let now = Instant::now();
    ctx.limiter.check(peer.ip(), now).map_err(locked_out)?;
    let req: crate::proto::PairRequest = parse(body).map_err(err)?;
    let Ok(redeemed) = ctx.pairing.redeem(&req.code, now) else {
        ctx.limiter.failure(peer.ip(), now);
        tracing::warn!(peer = %peer.ip(), "pairing code refused");
        return Err(err(LuxError::Unauthorized));
    };
    ctx.limiter.success(peer.ip());
    let fallback = if redeemed.name.is_empty() {
        "paired device"
    } else {
        redeemed.name.as_str()
    };
    let name = device_name(&req.device_name, fallback);
    let token = ctx
        .auth
        .issue(&crate::auth::IssueRequest {
            name: name.clone(),
            role: redeemed.role.clone(),
            lifetime: crate::auth::TokenLifetime::Persistent { expires_s: None },
        })
        .map_err(|e| err(LuxError::internal(e.to_string())))?;
    tracing::info!(device = %name, role = %redeemed.role, "device paired");
    Ok(token_reply(&crate::proto::PairResult {
        token,
        role: redeemed.role.to_string(),
        session: false,
    }))
}

/// Why a local session was refused (logged; the client only sees 403).
fn local_refusal(
    ctx: &Ctx,
    peer: std::net::SocketAddr,
    headers: &HeaderMap,
) -> Option<&'static str> {
    use crate::server::header_value;
    if !ctx.config.local_pairing.available() {
        return Some("local sessions are off or unsupported on this platform");
    }
    if !crate::pairing::is_loopback(peer.ip()) {
        return Some("the peer is not on this machine");
    }
    let Some(host) = header_value(headers, "host") else {
        return Some("no Host header");
    };
    if !crate::auth::host_is_loopback(host) {
        return Some("the Host header does not name loopback");
    }
    let Some(origin) = header_value(headers, "origin") else {
        return Some("no Origin header (not a browser page)");
    };
    // Exactly `http://<Host>`: the engine serves plain HTTP, so its own page has that origin.
    let own_page = origin
        .trim_end_matches('/')
        .strip_prefix("http://")
        .is_some_and(|rest| rest.eq_ignore_ascii_case(host.trim()));
    if !own_page {
        return Some("the page is not served by this engine");
    }
    if header_value(headers, "sec-fetch-site").is_some_and(|s| s != "same-origin") {
        return Some("Sec-Fetch-Site is not same-origin");
    }
    match crate::pairing::peer_is_same_user(peer, ctx.local_addr.port()) {
        Some(true) => None,
        Some(false) => Some("the browser runs as another OS user"),
        None => Some("this platform cannot verify the browser's OS user"),
    }
}

/// `POST /api/v1/pair/local {device_name}`: a session token (role `admin`, valid until the
/// engine stops) for the Studio page this engine served to a browser of the same OS user on
/// this machine (see [`crate::pairing`]). Everything else gets 403 and pairs with a code.
async fn pair_local(
    State(ctx): State<Arc<Ctx>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> ApiResult {
    ctx.metrics.rest_requests.fetch_add(1, Ordering::Relaxed);
    check_host_origin(&ctx, &headers)?;
    if ctx.config.auth == AuthMode::None {
        return Err(err(LuxError::InvalidRequest {
            message: "authentication is disabled; no token is needed".to_owned(),
        }));
    }
    if let Some(reason) = local_refusal(&ctx, peer, &headers) {
        tracing::info!(peer = %peer, reason, "local session refused");
        return Err(err(LuxError::Forbidden {
            permission: "pair.local".to_owned(),
        }));
    }
    let req: crate::proto::PairLocalRequest = parse(body).map_err(err)?;
    let name = format!("local: {}", device_name(&req.device_name, "browser"));
    let role = crate::auth::Role::Admin;
    let token = ctx
        .auth
        .issue(&crate::auth::IssueRequest {
            name: name.clone(),
            role: role.name().into(),
            lifetime: crate::auth::TokenLifetime::Session,
        })
        .map_err(|e| err(LuxError::internal(e.to_string())))?;
    tracing::info!(device = %name, "local browser session started");
    Ok(token_reply(&crate::proto::PairResult {
        token,
        role: role.name().to_owned(),
        session: true,
    }))
}

async fn health(State(ctx): State<Arc<Ctx>>) -> Response {
    ok(dispatch::to_json(&ctx.hub.current_health()))
}

async fn status(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Status).await?,
    )))
}

#[derive(Deserialize)]
struct SchemaQuery {
    part: Option<SchemaPart>,
}

async fn schema(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Query(q): Query<SchemaQuery>,
) -> ApiResult {
    if ctx.config.schema_public {
        check_host_origin(&ctx, &headers)?;
    } else {
        guard(&ctx, &headers, Some(Permission::READ))?;
    }
    Ok(ok(crate::schema::json_schema(q.part)))
}

#[derive(Deserialize)]
struct DocQuery {
    path: String,
    depth: Option<u32>,
}

async fn doc_get(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Query(q): Query<DocQuery>,
) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    let path =
        lux_commands::DocPath::parse(&q.path).map_err(|e| err(LuxError::invalid_params(e)))?;
    Ok(ok(response_json(
        call(
            &ctx,
            &c,
            RequestBody::Get {
                path,
                depth: q.depth,
            },
        )
        .await?,
    )))
}

async fn doc_query(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    let p: DocQueryParams = parse(body).map_err(err)?;
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Query(p.select)).await?,
    )))
}

static REST_SEQ: AtomicU64 = AtomicU64::new(1 << 40);

async fn commands(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    axum::Json(mut body): axum::Json<Value>,
) -> ApiResult {
    let c = guard(&ctx, &headers, None)?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(|k| format!("{}:{k}", c.grant.role));
    if let Some((status, v)) = key.as_deref().and_then(|k| ctx.idempotency.get(k)) {
        let s = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        return Ok((s, axum::Json(v)).into_response());
    }
    if let Value::Object(m) = &mut body
        && !m.contains_key("seq")
    {
        m.insert(
            "seq".to_owned(),
            json!(REST_SEQ.fetch_add(1, Ordering::Relaxed)),
        );
    }
    let mut env: CommandEnvelope = parse(body).map_err(err)?;
    env.client = REST_CLIENT;
    authorize_commands(&c.grant, env.commands.iter()).map_err(err)?;
    let (status, v) = match dispatch::call(ctx.engine.as_ref(), &c, RequestBody::Apply(env)).await {
        Ok(r) => (200, response_json(r)),
        Err(e) => (e.http_status(), json!({ "error": e.to_rpc() })),
    };
    if let Some(k) = key {
        // Busy is transient: do not pin it to the key.
        if status != 503 && status != 429 {
            ctx.idempotency.put(k, status, v.clone());
        }
    }
    let s = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    Ok((s, axum::Json(v)).into_response())
}

async fn undo(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::DOC_EDIT))?;
    Ok(ok(response_json(
        call(
            &ctx,
            &c,
            RequestBody::Undo {
                scope: lux_commands::undo::UndoScope::Global,
            },
        )
        .await?,
    )))
}

async fn redo(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::DOC_EDIT))?;
    Ok(ok(response_json(call(&ctx, &c, RequestBody::Redo).await?)))
}

#[derive(Deserialize)]
struct ParamsQuery {
    prefix: Option<String>,
    #[serde(default)]
    live_only: bool,
}

async fn params_list(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Query(q): Query<ParamsQuery>,
) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    Ok(ok(response_json(
        call(
            &ctx,
            &c,
            RequestBody::ParamsList {
                prefix: q.prefix,
                live_only: q.live_only,
            },
        )
        .await?,
    )))
}

static REST_GESTURE: AtomicU64 = AtomicU64::new(1);

async fn param_put(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Path(path): Path<String>,
    axum::Json(body): axum::Json<ParamPutBody>,
) -> ApiResult {
    let path = format!("/{}", path.trim_start_matches('/'));
    let pp = param_path(&path).map_err(err)?;
    match body.mode {
        ParamWriteMode::Live => {
            let c = guard(&ctx, &headers, Some(Permission::LIVE_SET))?;
            let op = LiveOp::SetLive {
                path: pp,
                value: body.value,
                smoothing_ms: None,
            };
            Ok(ok(response_json(
                call(&ctx, &c, RequestBody::Live(op)).await?,
            )))
        }
        ParamWriteMode::Doc => {
            // A one-shot gesture: begin + commit with the final value (one undo entry).
            let c = guard(&ctx, &headers, Some(Permission::DOC_EDIT))?;
            let gesture = GestureId(REST_GESTURE.fetch_add(1, Ordering::Relaxed));
            call(
                &ctx,
                &c,
                RequestBody::GestureBegin(GestureBegin {
                    gesture,
                    paths: vec![pp.clone()],
                }),
            )
            .await?;
            let end: GestureEnd = parse(json!({
                "gesture": gesture.0,
                "commit": true,
                "final": { path: body.value },
            }))
            .map_err(err)?;
            Ok(ok(response_json(
                call(&ctx, &c, RequestBody::GestureEnd(end)).await?,
            )))
        }
    }
}

fn body_json(b: &axum::body::Bytes) -> Result<Value, Response> {
    if b.is_empty() {
        Ok(json!({}))
    } else {
        serde_json::from_slice(b).map_err(|e| err(LuxError::invalid_params(e)))
    }
}

async fn transport(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Path(op): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::LIVE_TRANSPORT))?;
    let op = transport_op(&op, body_json(&body)?).map_err(err)?;
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Live(LiveOp::Transport(op))).await?,
    )))
}

async fn output(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let (op, perm) = output_op(&name, &body_json(&body)?).map_err(err)?;
    let c = guard(&ctx, &headers, Some(perm))?;
    if let lux_commands::OutputOp::Blackout { on } = op {
        ctx.engine.blackout(on);
    }
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Live(LiveOp::Output(op))).await?,
    )))
}

async fn panic_all(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::LIVE_OUTPUT))?;
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Live(LiveOp::Panic)).await?,
    )))
}

async fn project(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Path(op): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let v = body_json(&body)?;
    let (perm, req) = match op.as_str() {
        "new" => {
            let p: ProjectNewParams = parse(v).map_err(err)?;
            (
                Permission::PROJECT_OPEN,
                ProjectRequest::New {
                    path: p.path.into(),
                    name: p.name,
                },
            )
        }
        "open" => {
            let p: ProjectOpenParams = parse(v).map_err(err)?;
            (
                Permission::PROJECT_OPEN,
                ProjectRequest::Open {
                    path: p.path.into(),
                    opts: via_json(&p.opts).map_err(err)?,
                },
            )
        }
        "save" => {
            let p: ProjectSaveParams = parse(v).map_err(err)?;
            (
                Permission::PROJECT_SAVE,
                ProjectRequest::Save {
                    opts: via_json(&p.opts).map_err(err)?,
                },
            )
        }
        "save_as" => {
            let p: ProjectSaveAsParams = parse(v).map_err(err)?;
            (
                Permission::PROJECT_SAVE,
                ProjectRequest::SaveAs {
                    path: p.path.into(),
                    opts: via_json(&p.opts).map_err(err)?,
                },
            )
        }
        "close" => (Permission::PROJECT_OPEN, ProjectRequest::Close),
        "recover" => {
            let p: ProjectRecoverParams = parse(v).map_err(err)?;
            (
                Permission::PROJECT_OPEN,
                ProjectRequest::Recover {
                    choice: via_json(&p.choice).map_err(err)?,
                },
            )
        }
        other => {
            return Err(err(LuxError::MethodNotFound {
                method: format!("project.{other}"),
            }));
        }
    };
    let c = guard(&ctx, &headers, Some(perm))?;
    Ok(ok(response_json(
        call(&ctx, &c, RequestBody::Project(req)).await?,
    )))
}

/// `POST /api/v1/assets`: raw body, `X-Lux-Sha256` (required), `X-Lux-Name` (default
/// `upload`), `Content-Type` as MIME. Streamed to a staging file, hash-verified, imported.
async fn assets(State(ctx): State<Arc<Ctx>>, headers: HeaderMap, body: Body) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::DOC_EDIT))?;
    let h = |n: &str| {
        headers
            .get(n)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let want = h("x-lux-sha256")
        .ok_or_else(|| err(LuxError::invalid_params("missing X-Lux-Sha256")))?
        .to_ascii_lowercase();
    let sha256 = want.parse::<lux_model::doc::asset::Sha256>().map_err(|_| {
        err(LuxError::invalid_params(
            "X-Lux-Sha256 must be 64 hex digits",
        ))
    })?;
    let name = h("x-lux-name").unwrap_or_else(|| "upload".to_owned());
    let mime = h("content-type");
    let dir = ctx.config.upload_dir();
    let path = dir.join(format!(
        "rest-{}-{}.part",
        std::process::id(),
        REST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let staged = async {
        // Private staging dir (0700, owned by us) and an exclusive create: a planted file or
        // symlink at the staging path is never written through.
        crate::discovery::create_private_dir(&dir)
            .map_err(|e| LuxError::internal(format!("staging an upload: {e}")))?;
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
            .map_err(|e| LuxError::internal(format!("staging an upload: {e}")))?;
        let mut hasher = sha2::Sha256::new();
        let mut size = 0u64;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| LuxError::invalid_params(format!("upload body: {e}")))?;
            size += chunk.len() as u64;
            if size > ctx.config.max_upload {
                return Err(LuxError::invalid_params("upload too large"));
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| LuxError::internal(format!("writing an upload: {e}")))?;
        }
        file.flush()
            .await
            .map_err(|e| LuxError::internal(format!("writing an upload: {e}")))?;
        if crate::session::hex(&hasher.finalize()) != want {
            return Err(LuxError::invalid_params("sha256 mismatch"));
        }
        Ok(())
    }
    .await;
    let result = match staged {
        Err(e) => Err(err(e)),
        Ok(()) => call(
            &ctx,
            &c,
            RequestBody::AssetImport {
                staged: path.clone(),
                name,
                sha256,
                mime,
            },
        )
        .await
        .map(|r| {
            let asset = response_json(r);
            ok(json!({
                "asset_id": asset.get("id").cloned().unwrap_or(Value::Null),
                "hash": want,
                "asset": asset,
            }))
        }),
    };
    let _ = tokio::fs::remove_file(&path).await;
    result
}

async fn pixel_geometry(
    State(ctx): State<Arc<Ctx>>,
    headers: HeaderMap,
    Query(q): Query<PixelGeometryParams>,
) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    q.sections().map_err(err)?;
    match call(&ctx, &c, RequestBody::PixelGeometry(q)).await? {
        ControlResponse::Bytes(b) => {
            Ok(([(header::CONTENT_TYPE, "application/octet-stream")], b).into_response())
        }
        other => Ok(ok(response_json(other))),
    }
}

/// `GET /api/v1/stage/points.csv` (03 §20 `csv_points`): the stage's pixels with their
/// addresses, as a CSV download.
async fn points_csv(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    let c = guard(&ctx, &headers, Some(Permission::READ))?;
    let body = RequestBody::Stage(crate::stage::StageRequest::ExportPoints);
    let v = response_json(call(&ctx, &c, body).await?);
    let csv = v
        .get("csv")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| err(LuxError::internal("export_points returned no csv")))?;
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"points.csv\"",
            ),
        ],
        csv,
    )
        .into_response())
}

async fn metrics(State(ctx): State<Arc<Ctx>>, headers: HeaderMap) -> ApiResult {
    if !ctx.config.metrics_public {
        guard(&ctx, &headers, Some(Permission::READ))?;
    }
    #[allow(clippy::cast_precision_loss)] // gauges
    let extra = [
        (
            "lux_engine_doc_rev",
            "Current document revision",
            ctx.engine.doc_rev().0 as f64,
        ),
        (
            "lux_engine_epoch",
            "Installed show epoch",
            ctx.engine.show_info().epoch.0 as f64,
        ),
        (
            "lux_api_uptime_seconds",
            "API uptime",
            ctx.started.elapsed().as_secs_f64(),
        ),
    ];
    let mut text = ctx.metrics.render(&extra);
    // 04 §6.5: the estimated current per PSU of the latest readback.
    let power: Vec<(String, f64)> = ctx
        .engine
        .readback()
        .and_then(|rb| rb.meters.clone())
        .map(|m| {
            m.power
                .iter()
                .map(|p| (p.psu.clone(), f64::from(p.est_a)))
                .collect()
        })
        .unwrap_or_default();
    crate::metrics::render_gauge_family(
        &mut text,
        "lux_power_estimate_amps",
        "Estimated current per PSU before limiting (04 §6.5)",
        "psu",
        &power,
    );
    Ok(([(header::CONTENT_TYPE, "text/plain; version=0.0.4")], text).into_response())
}
