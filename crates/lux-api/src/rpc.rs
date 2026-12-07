//! JSON-RPC 2.0 framing (01 §10.1): requests, notifications, batches and responses.
//!
//! Text frames carry one JSON-RPC message or a batch (array). Requests have an `id` (string,
//! number or null) that is echoed verbatim; notifications have none and are never answered.
//! `params` must be an object (or absent, read as `{}`).

use serde::Serialize;
use serde_json::{Map, Value};

use crate::error::LuxError;

/// One parsed call.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    /// Request id; `None` for notifications.
    pub id: Option<Value>,
    /// Method.
    pub method: String,
    /// Params (`{}` if absent).
    pub params: Value,
}

impl Call {
    /// `true` for a notification (no reply expected).
    #[must_use]
    pub const fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// One element of an incoming message: a valid call or an invalid request to answer with an
/// error (id `null` when it could not be determined).
pub type Item = Result<Call, (Value, LuxError)>;

/// A parsed text frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// A single message.
    Single(Item),
    /// A batch (non-empty).
    Batch(Vec<Item>),
}

fn parse_item(v: Value) -> Item {
    let Value::Object(mut m) = v else {
        return Err((
            Value::Null,
            LuxError::InvalidRequest {
                message: "a JSON-RPC message must be an object".to_owned(),
            },
        ));
    };
    let id = match m.remove("id") {
        None => None,
        Some(id @ (Value::String(_) | Value::Number(_) | Value::Null)) => Some(id),
        Some(_) => {
            return Err((
                Value::Null,
                LuxError::InvalidRequest {
                    message: "id must be a string, number or null".to_owned(),
                },
            ));
        }
    };
    let err_id = id.clone().unwrap_or(Value::Null);
    if m.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err((
            err_id,
            LuxError::InvalidRequest {
                message: "jsonrpc must be \"2.0\"".to_owned(),
            },
        ));
    }
    let Some(Value::String(method)) = m.remove("method") else {
        return Err((
            err_id,
            LuxError::InvalidRequest {
                message: "method must be a string".to_owned(),
            },
        ));
    };
    let params = match m.remove("params") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(p @ Value::Object(_)) => p,
        Some(_) => {
            return Err((
                err_id,
                LuxError::InvalidParams {
                    message: "params must be an object".to_owned(),
                    path: None,
                },
            ));
        }
    };
    Ok(Call { id, method, params })
}

/// Parse one text frame.
///
/// # Errors
/// [`LuxError::ParseError`] for invalid JSON, [`LuxError::InvalidRequest`] for an empty batch
/// (both answered with id `null`).
pub fn parse(text: &str) -> Result<Incoming, LuxError> {
    let v: Value = serde_json::from_str(text).map_err(|e| LuxError::ParseError {
        message: e.to_string(),
    })?;
    match v {
        Value::Array(items) => {
            if items.is_empty() {
                return Err(LuxError::InvalidRequest {
                    message: "empty batch".to_owned(),
                });
            }
            Ok(Incoming::Batch(items.into_iter().map(parse_item).collect()))
        }
        other => Ok(Incoming::Single(parse_item(other))),
    }
}

#[derive(Serialize)]
struct OkResponse<'a, T: Serialize> {
    jsonrpc: &'static str,
    id: &'a Value,
    result: &'a T,
}

#[derive(Serialize)]
struct ErrResponse<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    error: crate::proto::RpcErrorObject,
}

#[derive(Serialize)]
struct Notification<'a, T: Serialize> {
    jsonrpc: &'static str,
    method: &'a str,
    params: &'a T,
}

/// Serialize a success response.
#[must_use]
pub fn ok_text<T: Serialize>(id: &Value, result: &T) -> String {
    serde_json::to_string(&OkResponse {
        jsonrpc: "2.0",
        id,
        result,
    })
    .unwrap_or_else(|e| {
        err_text(
            id,
            &LuxError::internal(format!("serializing a result: {e}")),
        )
    })
}

/// Serialize an error response.
#[must_use]
pub fn err_text(id: &Value, e: &LuxError) -> String {
    serde_json::to_string(&ErrResponse {
        jsonrpc: "2.0",
        id,
        error: e.to_rpc(),
    })
    // An error object of plain strings and numbers always serializes.
    .unwrap_or_default()
}

/// Serialize a notification.
#[must_use]
pub fn notification_text<T: Serialize>(method: &str, params: &T) -> String {
    serde_json::to_string(&Notification {
        jsonrpc: "2.0",
        method,
        params,
    })
    .unwrap_or_default()
}

/// Deserialize params into `T`, mapping failures to `InvalidParams` with the JSON path.
///
/// # Errors
/// [`LuxError::InvalidParams`].
pub fn params<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, LuxError> {
    serde_json::from_value(v).map_err(|e| LuxError::InvalidParams {
        message: e.to_string(),
        path: None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn parses_requests_notifications_and_batches() {
        let Incoming::Single(Ok(c)) =
            parse(r#"{"jsonrpc":"2.0","id":7,"method":"sys.ping","params":{"t":1}}"#).unwrap()
        else {
            panic!()
        };
        assert_eq!(c.id, Some(json!(7)));
        assert_eq!(c.params, json!({"t": 1}));
        let Incoming::Single(Ok(n)) = parse(r#"{"jsonrpc":"2.0","method":"live.set"}"#).unwrap()
        else {
            panic!()
        };
        assert!(n.is_notification());
        assert_eq!(n.params, json!({}));
        let Incoming::Batch(b) = parse(
            r#"[{"jsonrpc":"2.0","id":"a","method":"x"},{"jsonrpc":"1.0","id":2,"method":"y"},5]"#,
        )
        .unwrap() else {
            panic!()
        };
        assert!(b[0].is_ok());
        assert_eq!(b[1].as_ref().unwrap_err().0, json!(2));
        assert_eq!(b[2].as_ref().unwrap_err().0, Value::Null);
    }

    #[test]
    fn protocol_errors() {
        assert!(matches!(parse("{"), Err(LuxError::ParseError { .. })));
        assert!(matches!(parse("[]"), Err(LuxError::InvalidRequest { .. })));
        let Incoming::Single(Err((id, e))) =
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"x","params":[1]}"#).unwrap()
        else {
            panic!()
        };
        assert_eq!(id, json!(1));
        assert_eq!(e.rpc_code(), -32602);
        let Incoming::Single(Err((_, e))) =
            parse(r#"{"jsonrpc":"2.0","id":{},"method":"x"}"#).unwrap()
        else {
            panic!()
        };
        assert_eq!(e.rpc_code(), -32600);
    }

    #[test]
    fn golden_responses() {
        assert_eq!(
            ok_text(&json!(1), &json!({"t": 2})),
            r#"{"jsonrpc":"2.0","id":1,"result":{"t":2}}"#
        );
        assert_eq!(
            err_text(&json!("x"), &LuxError::Busy { retry_after_ms: 50 }),
            r#"{"jsonrpc":"2.0","id":"x","error":{"code":-32011,"message":"busy, retry after 50 ms","data":{"code":"Busy","retry_after_ms":50}}}"#
        );
        assert_eq!(
            notification_text("doc.reset", &json!({"reason": "lag"})),
            r#"{"jsonrpc":"2.0","method":"doc.reset","params":{"reason":"lag"}}"#
        );
    }
}
