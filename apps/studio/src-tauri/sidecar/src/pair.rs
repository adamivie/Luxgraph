//! Remote-engine pairing from the shell (`engine_pair`, 01 §15.3; docs/dev/M1c-B3.md §4.3):
//! `POST /api/v1/pair {code, device_name}` → `{token, role, session}`. The webview cannot do
//! this itself in the desktop build: its origin (`tauri://localhost`) is not the engine's, the
//! engine sends no CORS headers, and the CSP keeps `http(s):` out of `connect-src`. The request
//! carries no `Origin` header, so the engine treats the shell as a non-browser client. The code
//! and the token are never logged.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Pairing timeout (the engine answers at once; a LAN hop can be slow).
const PAIR_TIMEOUT: Duration = Duration::from_secs(10);

/// Why pairing failed; serialized as `{reason, message}` and mapped onto the Studio's
/// `PairingError` reasons.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, thiserror::Error)]
#[error("{message}")]
pub struct PairError {
    /// `invalid_code` | `rejected` | `locked_out` | `network` | `bad_response` | `unsupported`.
    pub reason: &'static str,
    /// User-facing text.
    pub message: String,
}

impl PairError {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

#[derive(Serialize)]
struct PairRequest<'a> {
    code: &'a str,
    device_name: &'a str,
}

#[derive(Deserialize)]
struct PairReply {
    token: String,
}

/// `ws://host:port/ws` → `http://host:port` (the engine's HTTP origin).
///
/// # Errors
/// Not a `ws://` URL with a host (`wss://` engines need TLS, which M1 engines do not serve).
pub fn http_origin(ws_url: &str) -> Result<String, PairError> {
    if ws_url.starts_with("wss://") {
        return Err(PairError::new(
            "unsupported",
            "Pairing with a TLS (wss://) engine is not supported by this build.",
        ));
    }
    let Some(rest) = ws_url.strip_prefix("ws://") else {
        return Err(PairError::new(
            "network",
            "The engine address must start with ws://.",
        ));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains(char::is_whitespace) {
        return Err(PairError::new(
            "network",
            "That is not a valid engine address.",
        ));
    }
    Ok(format!("http://{authority}"))
}

/// Exchanges a 6-digit pairing code for a device token at the engine behind `ws_url`.
///
/// # Errors
/// [`PairError`] with the Studio's reasons.
pub fn pair(ws_url: &str, code: &str, device_name: &str) -> Result<String, PairError> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.chars().all(|c| c.is_ascii_digit()) {
        return Err(PairError::new(
            "invalid_code",
            "The pairing code has 6 digits.",
        ));
    }
    let origin = http_origin(ws_url)?;
    let mut resp = crate::health::agent(PAIR_TIMEOUT)
        .post(format!("{origin}/api/v1/pair"))
        .header("Accept", "application/json")
        .send_json(PairRequest {
            code: &code,
            device_name,
        })
        .map_err(|_| PairError::new("network", "Could not reach the engine."))?;
    let status = resp.status().as_u16();
    if status == 429 {
        return Err(PairError::new(
            "locked_out",
            "Too many attempts. Try again in 10 minutes.",
        ));
    }
    if !(200..300).contains(&status) {
        return Err(PairError::new(
            "rejected",
            "The code was not accepted (wrong or expired).",
        ));
    }
    let reply: PairReply = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_json()
        .map_err(|_| PairError::new("bad_response", "The engine sent an invalid reply."))?;
    if reply.token.is_empty() {
        return Err(PairError::new(
            "bad_response",
            "The engine reply has no token.",
        ));
    }
    Ok(reply.token)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn origins() {
        assert_eq!(
            http_origin("ws://192.168.1.20:7700/ws").unwrap(),
            "http://192.168.1.20:7700"
        );
        assert_eq!(
            http_origin("ws://[::1]:7700/ws?x").unwrap(),
            "http://[::1]:7700"
        );
        assert_eq!(
            http_origin("wss://foh:443/ws").unwrap_err().reason,
            "unsupported"
        );
        assert_eq!(http_origin("http://foh/ws").unwrap_err().reason, "network");
        assert_eq!(http_origin("ws:///ws").unwrap_err().reason, "network");
        assert_eq!(
            http_origin("ws://me:pw@foh/ws").unwrap_err().reason,
            "network"
        );
    }

    #[test]
    fn rejects_malformed_codes_without_a_request() {
        for code in ["12345", "1234567", "12a456", ""] {
            assert_eq!(
                pair("ws://127.0.0.1:1/ws", code, "Studio")
                    .unwrap_err()
                    .reason,
                "invalid_code"
            );
        }
    }

    /// Serves one request, returns its raw text through the channel.
    fn serve_once(reply: String) -> (u16, mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                // Headers, then the (small) body.
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if body.len() >= len {
                            break;
                        }
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req).into_owned());
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (port, rx)
    }

    fn http(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn exchanges_the_code_for_a_token() {
        let (port, rx) = serve_once(http(
            "200 OK",
            r#"{"token":"dev-token","role":"operator","session":false}"#,
        ));
        let token = pair(&format!("ws://127.0.0.1:{port}/ws"), "123 456", "FOH Mac").unwrap();
        assert_eq!(token, "dev-token");
        let req = rx.recv().unwrap();
        assert!(req.starts_with("POST /api/v1/pair HTTP/1.1"), "{req}");
        assert!(!req.to_ascii_lowercase().contains("\norigin:"), "{req}");
        let (_, body) = req.split_once("\r\n\r\n").unwrap();
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"code": "123456", "device_name": "FOH Mac"})
        );
    }

    #[test]
    fn maps_engine_refusals() {
        let (port, _rx) = serve_once(http("429 Too Many Requests", "{}"));
        let e = pair(&format!("ws://127.0.0.1:{port}/ws"), "123456", "x").unwrap_err();
        assert_eq!(e.reason, "locked_out");
        let (port, _rx) = serve_once(http("403 Forbidden", "{}"));
        let e = pair(&format!("ws://127.0.0.1:{port}/ws"), "123456", "x").unwrap_err();
        assert_eq!(e.reason, "rejected");
        let (port, _rx) = serve_once(http("200 OK", r#"{"nope":1}"#));
        let e = pair(&format!("ws://127.0.0.1:{port}/ws"), "123456", "x").unwrap_err();
        assert_eq!(e.reason, "bad_response");
        let free = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let e = pair(&format!("ws://127.0.0.1:{free}/ws"), "123456", "x").unwrap_err();
        assert_eq!(e.reason, "network");
    }
}
