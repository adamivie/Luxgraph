//! `lux-engine ctl <METHOD> [JSON]`: one JSON-RPC call to a running engine (01 §18.3).
//!
//! The engine is found through `--url`, `--port`, or the runtime discovery files (exactly one
//! live engine). The token comes from `--token`, `LUX_TOKEN`, or the runtime file (the local
//! owner token). The call runs `session.hello` first, then the request, and prints the
//! `result` as pretty JSON; a JSON-RPC error becomes [`CtlError::Rpc`].

use std::path::PathBuf;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use lux_api::discovery::{RuntimeFile, runtime_dir};
use lux_api::proto::{PROTOCOL_MAJOR, PROTOCOL_MINOR, SUBPROTOCOL};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::HeaderValue;

/// Default per-call timeout.
pub const CTL_TIMEOUT: Duration = Duration::from_secs(10);

/// Where to call and with which credentials.
#[derive(Clone, Debug, Default)]
pub struct CtlTarget {
    /// `ws://host:port/ws` (wins over everything else).
    pub url: Option<String>,
    /// Loopback port.
    pub port: Option<u16>,
    /// Bearer token.
    pub token: Option<String>,
    /// Runtime directory to search (`None` = platform default).
    pub runtime_dir: Option<PathBuf>,
}

/// `ctl` errors.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CtlError {
    /// No running engine was found.
    #[error(
        "no running engine found in {0} (start one with `lux-engine run --serve` or pass --url)"
    )]
    NoEngine(PathBuf),
    /// Several engines run; the port must be given.
    #[error("several engines are running (ports {0:?}); pass --port")]
    Ambiguous(Vec<u16>),
    /// The params are not a JSON object.
    #[error("params must be a JSON object: {0}")]
    BadParams(String),
    /// Connection or protocol failure.
    #[error("{0}")]
    Transport(String),
    /// The engine did not answer in time.
    #[error("no answer within {0:?}")]
    Timeout(Duration),
    /// The engine answered with a JSON-RPC error.
    #[error("{method} failed: {message} (code {code})")]
    Rpc {
        /// Method.
        method: String,
        /// JSON-RPC code.
        code: i64,
        /// Message.
        message: String,
        /// Full error object.
        error: Value,
    },
}

/// Resolved endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// WebSocket URL.
    pub url: String,
    /// Token, if any.
    pub token: Option<String>,
}

/// Resolves `target` to an endpoint (runtime files are consulted for missing parts).
///
/// # Errors
/// [`CtlError::NoEngine`] / [`CtlError::Ambiguous`].
pub fn resolve(target: &CtlTarget) -> Result<Endpoint, CtlError> {
    let env_token = std::env::var("LUX_TOKEN").ok().filter(|t| !t.is_empty());
    let token = target.token.clone().or(env_token);
    if let Some(url) = &target.url {
        return Ok(Endpoint {
            url: url.clone(),
            token,
        });
    }
    let dir = target.runtime_dir.clone().unwrap_or_else(runtime_dir);
    let mut live: Vec<RuntimeFile> = RuntimeFile::live_in(&dir)
        .into_iter()
        .map(|(_, f)| f)
        .filter(|f| target.port.is_none_or(|p| f.port == p))
        .collect();
    let file = match (live.len(), target.port) {
        (1, _) => live.pop(),
        (0, Some(_)) => None,
        (0, None) => return Err(CtlError::NoEngine(dir)),
        _ => return Err(CtlError::Ambiguous(live.iter().map(|f| f.port).collect())),
    };
    match (file, target.port) {
        (Some(f), _) => Ok(Endpoint {
            url: ws_url(&f.bind, f.port),
            token: token.or(Some(f.token)),
        }),
        (None, Some(port)) => Ok(Endpoint {
            url: ws_url("127.0.0.1", port),
            token,
        }),
        (None, None) => Err(CtlError::NoEngine(dir)),
    }
}

fn ws_url(bind: &str, port: u16) -> String {
    let host = match bind.parse::<std::net::IpAddr>() {
        Ok(ip) if ip.is_unspecified() => "127.0.0.1".to_owned(),
        Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
        _ => bind.to_owned(),
    };
    format!("ws://{host}:{port}/ws")
}

/// Parses the optional params argument (absent = `{}`).
///
/// # Errors
/// [`CtlError::BadParams`].
pub fn parse_params(text: Option<&str>) -> Result<Value, CtlError> {
    let Some(text) = text else {
        return Ok(json!({}));
    };
    match serde_json::from_str::<Value>(text) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(other) => Err(CtlError::BadParams(format!("got {other}"))),
        Err(e) => Err(CtlError::BadParams(e.to_string())),
    }
}

/// Calls `method` with `params` on `endpoint` and returns the `result`.
///
/// # Errors
/// Any [`CtlError`].
pub fn call(
    endpoint: &Endpoint,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, CtlError> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| CtlError::Transport(format!("cannot start the client runtime: {e}")))?;
    rt.block_on(async {
        tokio::time::timeout(timeout, call_async(endpoint, method, params))
            .await
            .map_err(|_| CtlError::Timeout(timeout))?
    })
}

async fn call_async(endpoint: &Endpoint, method: &str, params: Value) -> Result<Value, CtlError> {
    let t = |e: &dyn std::fmt::Display| CtlError::Transport(e.to_string());
    let mut req = endpoint
        .url
        .as_str()
        .into_client_request()
        .map_err(|e| t(&e))?;
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static(SUBPROTOCOL),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(req)
        .await
        .map_err(|e| CtlError::Transport(format!("cannot connect to {}: {e}", endpoint.url)))?;

    let mut hello = json!({
        "protocol": {"major": PROTOCOL_MAJOR, "minor": PROTOCOL_MINOR},
        "client": {"name": "lux-engine ctl", "version": env!("CARGO_PKG_VERSION"), "kind": "script"},
    });
    if let (Some(token), Some(obj)) = (&endpoint.token, hello.as_object_mut()) {
        obj.insert("auth".to_owned(), json!({ "token": token }));
    }
    let calls = [("session.hello", hello, 1_u64), (method, params, 2_u64)];
    let mut result = Value::Null;
    for (m, p, id) in calls {
        let text = json!({"jsonrpc": "2.0", "id": id, "method": m, "params": p}).to_string();
        ws.send(Message::Text(text.into()))
            .await
            .map_err(|e| t(&e))?;
        let reply = loop {
            match ws.next().await {
                Some(Ok(Message::Text(txt))) => {
                    let v: Value = serde_json::from_str(txt.as_str()).map_err(|e| t(&e))?;
                    if v.get("id") == Some(&json!(id)) {
                        break v;
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    return Err(CtlError::Transport(format!(
                        "the engine closed the connection{}",
                        frame.map(|f| format!(": {}", f.reason)).unwrap_or_default()
                    )));
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(t(&e)),
                None => return Err(CtlError::Transport("connection closed".to_owned())),
            }
        };
        if let Some(err) = reply.get("error") {
            return Err(CtlError::Rpc {
                method: m.to_owned(),
                code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned(),
                error: err.clone(),
            });
        }
        result = reply.get("result").cloned().unwrap_or(Value::Null);
    }
    let _ = ws.close(None).await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use lux_core::rt::OutputOverrides;

    use super::*;
    use crate::serve::{ServeOptions, Served};

    #[test]
    fn params_must_be_an_object() {
        assert_eq!(parse_params(None).unwrap(), json!({}));
        assert_eq!(
            parse_params(Some(r#"{"on":true}"#)).unwrap(),
            json!({"on": true})
        );
        assert!(matches!(
            parse_params(Some("[1]")),
            Err(CtlError::BadParams(_))
        ));
        assert!(matches!(
            parse_params(Some("{")),
            Err(CtlError::BadParams(_))
        ));
    }

    #[test]
    fn ws_urls() {
        assert_eq!(ws_url("0.0.0.0", 7700), "ws://127.0.0.1:7700/ws");
        assert_eq!(ws_url("::1", 1), "ws://[::1]:1/ws");
        assert_eq!(ws_url("10.0.0.2", 80), "ws://10.0.0.2:80/ws");
    }

    #[test]
    fn discovers_and_calls_a_running_engine() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("run");
        // Nothing running yet.
        let target = CtlTarget {
            runtime_dir: Some(run_dir.clone()),
            ..CtlTarget::default()
        };
        assert!(matches!(resolve(&target), Err(CtlError::NoEngine(_))));

        let opts = ServeOptions {
            runtime_dir: Some(run_dir),
            tokens: Some(dir.path().join("tokens.json")),
            ..ServeOptions::loopback(0)
        };
        let served = Served::start(&opts, Arc::new(OutputOverrides::new(false))).unwrap();
        let ep = resolve(&target).unwrap();
        assert_eq!(ep.token.as_deref(), Some(served.token()));
        assert!(ep.url.ends_with(&format!(":{}/ws", served.addr().port())));

        // sys.ping is answered by the session itself.
        let pong = call(&ep, "sys.ping", json!({"t": 42}), CTL_TIMEOUT).unwrap();
        assert!(pong.is_object(), "{pong}");

        // A wrong token is refused.
        let bad = Endpoint {
            token: Some("wrong".to_owned()),
            ..ep.clone()
        };
        match call(&bad, "sys.ping", json!({}), CTL_TIMEOUT) {
            Err(CtlError::Rpc { method, .. }) => assert_eq!(method, "session.hello"),
            Err(CtlError::Transport(_)) => {}
            other => panic!("expected an auth failure, got {other:?}"),
        }
        served.stop();
    }
}
