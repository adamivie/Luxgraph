//! Method table and request building shared by the WebSocket and REST front ends: method →
//! permission (01 §10.3), JSON params → [`RequestBody`], [`ControlResponse`] → JSON result,
//! and per-client rate limiting (01 §14.5). Both front ends go through the same Control path
//! ("no second code path", 01 §11).

use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use lux_commands::{LiveOp, Origin, OutputOp, TransportOp};
use lux_model::ParamPath;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::auth::{Permission, RoleGrant};
use crate::control::{ControlRequest, ControlResponse, EngineHandle, RequestBody, submit};
use crate::error::LuxError;
use crate::proto::{LiveSetItem, LiveSetParams};

/// Permission a method needs; `None` = any authenticated client. Unknown methods return
/// `Some(READ)` and are rejected later as `MethodNotFound`.
#[must_use]
pub fn method_permission(method: &str) -> Option<&'static str> {
    use Permission as P;
    let p = match method {
        "session.hello" | "session.set" | "session.bye" | "sys.ping" | "presence.set" => {
            return None;
        }
        "sys.shutdown" | "sys.config.set" | "auth.pairing.start" => P::SYS_ADMIN,
        "cmd.apply"
        | "txn.begin"
        | "txn.commit"
        | "txn.abort"
        | "undo"
        | "redo"
        | "history.jump"
        | "live.capture"
        | "asset.upload.begin"
        | "asset.upload.end"
        | "patch.fix"
        | "shader.enable"
        | "output.color_order.apply" => P::DOC_EDIT,
        "gesture.begin" | "gesture.update" | "gesture.end" | "live.set" | "live.release"
        | "live.trigger" => P::LIVE_SET,
        m if m.starts_with("transport.") => P::LIVE_TRANSPORT,
        "clip.launch" | "clip.stop" => P::LIVE_LAUNCH,
        "output.blackout" => P::OUTPUT_BLACKOUT,
        // Changes what drives the LEDs (CPU or GPU backend), like the live output controls.
        "engine.gpu_retry" => P::LIVE_OUTPUT,
        m if m.starts_with("output.") || m == "panic" => P::LIVE_OUTPUT,
        "project.new"
        | "project.open"
        | "project.close"
        | "project.recover"
        | "project.list_recent" => P::PROJECT_OPEN,
        "project.save" | "project.save_as" => P::PROJECT_SAVE,
        _ => P::READ,
    };
    Some(p)
}

/// Deserialize `T` from JSON params.
///
/// # Errors
/// [`LuxError::InvalidParams`].
pub fn parse<T: DeserializeOwned>(v: Value) -> Result<T, LuxError> {
    serde_json::from_value(v).map_err(LuxError::invalid_params)
}

/// [`parse`], with `null` / absent params meaning `T::default()`.
///
/// # Errors
/// [`LuxError::InvalidParams`].
pub fn parse_or_default<T: DeserializeOwned + Default>(v: Value) -> Result<T, LuxError> {
    if v.is_null() {
        Ok(T::default())
    } else {
        parse(v)
    }
}

/// Convert between two serde shapes of the same JSON (mirror ↔ real types).
///
/// # Errors
/// [`LuxError::InvalidParams`].
pub fn via_json<T: Serialize, U: DeserializeOwned>(t: &T) -> Result<U, LuxError> {
    serde_json::to_value(t)
        .map_err(LuxError::internal)
        .and_then(parse)
}

/// Serialize a result.
#[must_use]
pub fn to_json<T: Serialize>(t: &T) -> Value {
    serde_json::to_value(t).unwrap_or_else(|e| {
        let err = LuxError::internal(format!("serializing a result: {e}"));
        json!({ "error": err.to_string() })
    })
}

/// Parse a parameter path.
///
/// # Errors
/// [`LuxError::InvalidParams`] naming the path.
pub fn param_path(s: &str) -> Result<ParamPath, LuxError> {
    s.parse::<ParamPath>().map_err(|e| LuxError::InvalidParams {
        message: e.to_string(),
        path: Some(s.to_owned()),
    })
}

/// `live.set` item → [`LiveOp::SetLive`].
///
/// # Errors
/// Bad path.
pub fn live_item(item: LiveSetItem) -> Result<LiveOp, LuxError> {
    Ok(LiveOp::SetLive {
        path: param_path(&item.path)?,
        value: item.value,
        smoothing_ms: item.smoothing_ms,
    })
}

/// Flatten `live.set` params.
#[must_use]
pub fn live_items(p: LiveSetParams) -> Vec<LiveSetItem> {
    match p {
        LiveSetParams::Many { items } => items,
        LiveSetParams::One(i) => vec![i],
    }
}

/// `transport.<name>` (WS method suffix or REST `{op}`) → [`TransportOp`]; params mirror the
/// variant's fields.
///
/// # Errors
/// `MethodNotFound` for unknown names, `InvalidParams` for bad fields.
pub fn transport_op(name: &str, params: Value) -> Result<TransportOp, LuxError> {
    let op = match name {
        "play" => "play",
        "stop" => "stop",
        "continue" => "continue",
        "locate" => "locate",
        "bpm" | "set_bpm" => "set_bpm",
        "tap" | "tap_tempo" => "tap_tempo",
        "nudge" => "nudge",
        "loop" | "set_loop" => "set_loop",
        _ => {
            return Err(LuxError::MethodNotFound {
                method: format!("transport.{name}"),
            });
        }
    };
    let mut m = match params {
        Value::Object(m) => m,
        Value::Null => Map::new(),
        _ => return Err(LuxError::invalid_params("params must be an object")),
    };
    m.remove("at_ns");
    m.insert("op".to_owned(), Value::String(op.to_owned()));
    parse(Value::Object(m))
}

/// `output.<name>` → [`OutputOp`] and the permission it needs.
///
/// # Errors
/// `MethodNotFound` / `InvalidParams`.
pub fn output_op(name: &str, params: &Value) -> Result<(OutputOp, &'static str), LuxError> {
    let on = params.get("on").and_then(Value::as_bool);
    let op = match name {
        "arm" => OutputOp::Arm,
        "disarm" => OutputOp::Disarm,
        "blackout" => {
            return Ok((
                OutputOp::Blackout {
                    on: on.unwrap_or(true),
                },
                Permission::OUTPUT_BLACKOUT,
            ));
        }
        "unblackout" => {
            return Ok((
                OutputOp::Blackout { on: false },
                Permission::OUTPUT_BLACKOUT,
            ));
        }
        "freeze" => OutputOp::Freeze {
            on: on.unwrap_or(true),
        },
        "unfreeze" => OutputOp::Freeze { on: false },
        "dim" => {
            #[allow(clippy::cast_possible_truncation)] // a level in 0..=1
            let level = params
                .get("level")
                .and_then(Value::as_f64)
                .ok_or_else(|| LuxError::invalid_params("missing number `level`"))?
                as f32;
            if !(0.0..=1.0).contains(&level) {
                return Err(LuxError::invalid_params("level must be within 0..=1"));
            }
            OutputOp::MasterDim { level }
        }
        _ => {
            return Err(LuxError::MethodNotFound {
                method: format!("output.{name}"),
            });
        }
    };
    Ok((op, Permission::LIVE_OUTPUT))
}

/// Default mapping of a Control reply to a JSON-RPC result.
#[must_use]
pub fn response_json(r: ControlResponse) -> Value {
    match r {
        ControlResponse::Applied(a) => to_json(&a),
        ControlResponse::Txn(t) => json!({ "txn": t.0 }),
        ControlResponse::TxnAborted(a) => to_json(&a),
        ControlResponse::Gesture(g) => to_json(&g),
        ControlResponse::History(h) => to_json(&h),
        ControlResponse::Doc { rev, value } => json!({ "rev": rev.0, "value": value }),
        ControlResponse::Status(s) => to_json(s.as_ref()),
        ControlResponse::Saved(s) => to_json(&s),
        ControlResponse::StreamOpened { stream_id } => json!({ "stream_id": stream_id }),
        ControlResponse::Json(v) => v,
        ControlResponse::Bytes(b) => json!({
            "encoding": "base64",
            "data": base64::engine::general_purpose::STANDARD.encode(b),
        }),
        // `Empty` and future variants.
        _ => json!({}),
    }
}

/// A request to Control on behalf of one client.
#[derive(Clone, Debug)]
pub struct Caller {
    /// Origin.
    pub origin: Origin,
    /// Grant.
    pub grant: Arc<RoleGrant>,
}

/// Submit `body` and wait for the reply.
///
/// # Errors
/// `Busy` if C5 is full, the Control error, or `Internal` if Control dropped the request.
pub async fn call(
    engine: &dyn EngineHandle,
    caller: &Caller,
    body: RequestBody,
) -> Result<ControlResponse, LuxError> {
    let rx = send(engine, caller, body, true)?;
    match rx {
        Some(rx) => rx
            .await
            .unwrap_or_else(|_| Err(LuxError::internal("the control thread dropped a request"))),
        None => Ok(ControlResponse::Empty),
    }
}

/// Reply receiver of [`send`].
pub type ReplyRx = tokio::sync::oneshot::Receiver<Result<ControlResponse, LuxError>>;

/// Submit `body` without waiting (the submission order is the Control processing order).
///
/// # Errors
/// `Busy` / `Internal` from [`submit`].
pub fn send(
    engine: &dyn EngineHandle,
    caller: &Caller,
    body: RequestBody,
    want_reply: bool,
) -> Result<Option<ReplyRx>, LuxError> {
    let (tx, rx) = if want_reply {
        let (tx, rx) = tokio::sync::oneshot::channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    submit(
        engine.control(),
        ControlRequest {
            client: caller.origin.client,
            origin: caller.origin.clone(),
            grant: caller.grant.clone(),
            body,
            reply: tx,
        },
    )?;
    Ok(rx)
}

/// A token bucket (rate per second, burst = 2 × rate).
#[derive(Clone, Debug)]
pub struct Bucket {
    tokens: f64,
    rate: f64,
    burst: f64,
    last: Instant,
}

impl Bucket {
    /// A full bucket.
    #[must_use]
    pub fn new(rate_per_s: u32, now: Instant) -> Self {
        let rate = f64::from(rate_per_s.max(1));
        Self {
            tokens: rate * 2.0,
            rate,
            burst: rate * 2.0,
            last: now,
        }
    }

    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + dt * self.rate).min(self.burst);
        self.last = now;
    }

    /// Take one token.
    pub fn take(&mut self, now: Instant) -> bool {
        self.refill(now);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Milliseconds until one token is available.
    #[must_use]
    pub fn retry_after_ms(&self) -> u32 {
        let missing = (1.0 - self.tokens).max(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // small, positive
        let ms = (missing / self.rate * 1000.0).ceil() as u32;
        ms.max(1)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    #[test]
    fn permissions() {
        assert_eq!(method_permission("sys.ping"), None);
        assert_eq!(method_permission("cmd.apply"), Some(Permission::DOC_EDIT));
        assert_eq!(
            method_permission("transport.play"),
            Some(Permission::LIVE_TRANSPORT)
        );
        assert_eq!(
            method_permission("output.blackout"),
            Some(Permission::OUTPUT_BLACKOUT)
        );
        assert_eq!(
            method_permission("output.arm"),
            Some(Permission::LIVE_OUTPUT)
        );
        assert_eq!(method_permission("doc.snapshot"), Some(Permission::READ));
        assert_eq!(method_permission("patch.lookup"), Some(Permission::READ));
        assert_eq!(method_permission("patch.fix"), Some(Permission::DOC_EDIT));
        // M1c additions (docs/dev/M1c-frontend.md §5).
        for m in [
            "stage.emitters",
            "stage.selection.resolve",
            "stage.canvases",
            "stage.buffer_map",
            "stage.export_points",
            "stage.pixel_geometry",
        ] {
            assert_eq!(method_permission(m), Some(Permission::READ), "{m}");
        }
        assert_eq!(
            method_permission("output.wire_byte"),
            Some(Permission::LIVE_OUTPUT)
        );
        assert_eq!(
            method_permission("output.color_order.apply"),
            Some(Permission::DOC_EDIT)
        );
        assert_eq!(
            method_permission("sys.config.set"),
            Some(Permission::SYS_ADMIN)
        );
        assert_eq!(method_permission("presence.set"), None);
        assert_eq!(
            method_permission("output.test_pattern"),
            Some(Permission::LIVE_OUTPUT)
        );
        assert_eq!(
            method_permission("project.save_as"),
            Some(Permission::PROJECT_SAVE)
        );
    }

    #[test]
    fn transport_and_output_ops() {
        assert_eq!(
            transport_op("bpm", json!({"bpm": 128.0, "at_ns": 5})).unwrap(),
            TransportOp::SetBpm { bpm: 128.0 }
        );
        assert_eq!(
            transport_op("stop", Value::Null).unwrap(),
            TransportOp::Stop
        );
        assert!(transport_op("warp", json!({})).is_err());
        assert!(transport_op("locate", json!({})).is_err());
        assert_eq!(
            output_op("blackout", &json!({})).unwrap(),
            (OutputOp::Blackout { on: true }, Permission::OUTPUT_BLACKOUT)
        );
        assert_eq!(
            output_op("dim", &json!({"level": 0.5})).unwrap().0,
            OutputOp::MasterDim { level: 0.5 }
        );
        assert!(output_op("dim", &json!({"level": 2})).is_err());
    }

    #[test]
    fn bucket_limits_and_refills() {
        let t0 = Instant::now();
        let mut b = Bucket::new(10, t0);
        let n = (0..100).filter(|_| b.take(t0)).count();
        assert_eq!(n, 20);
        assert!(b.retry_after_ms() >= 1);
        assert!(b.take(t0 + Duration::from_millis(150)));
    }
}
