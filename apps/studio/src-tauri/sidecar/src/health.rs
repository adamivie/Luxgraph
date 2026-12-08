//! `GET /api/v1/health` (01 §11): 200 + JSON `{status, uptime_s}` means alive. Loopback only,
//! no TLS, 1 s timeout; no `Origin` header (the engine treats the shell as a non-browser
//! client).

use std::time::Duration;

use serde::Deserialize;

/// `Health.status` (`lux_api::proto::HealthStatus`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    /// Everything running.
    Ok,
    /// Render stalled or Control unresponsive (still alive: not a crash).
    Degraded,
    /// Booted in safe mode.
    SafeMode,
}

/// `GET /api/v1/health` body.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Health {
    /// Summary.
    pub status: HealthStatus,
    /// Seconds since the API started.
    pub uptime_s: u64,
}

/// A plain-HTTP agent with one overall timeout that reports every status as a response. It
/// never goes through an HTTP proxy from the environment: engines are on this machine or the
/// show LAN.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .proxy(None)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
}

/// `http://<host>:<port><path>`; `host` is a name, an IPv4 address or a bracketed IPv6 one.
fn url(host: &str, port: u16, path: &str) -> String {
    format!("http://{host}:{port}{path}")
}

/// Parses a health body.
///
/// # Errors
/// Not the engine's health JSON.
pub fn parse(body: &[u8]) -> Result<Health, String> {
    serde_json::from_slice(body).map_err(|e| format!("not an engine health reply: {e}"))
}

/// Probes `http://<host>:<port>/api/v1/health` (`host` = `127.0.0.1` or `[::1]`).
///
/// # Errors
/// Any transport, status or JSON failure, as text.
pub fn probe(host: &str, port: u16, timeout: Duration) -> Result<Health, String> {
    let mut resp = agent(timeout)
        .get(url(host, port, "/api/v1/health"))
        .header("Accept", "application/json")
        .call()
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("health answered HTTP {}", status.as_u16()));
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    parse(&body)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    #[test]
    fn parses_every_status() {
        assert_eq!(
            parse(br#"{"status":"ok","uptime_s":3}"#).unwrap(),
            Health {
                status: HealthStatus::Ok,
                uptime_s: 3
            }
        );
        assert_eq!(
            parse(br#"{"status":"degraded","uptime_s":0,"extra":1}"#)
                .unwrap()
                .status,
            HealthStatus::Degraded
        );
        assert_eq!(
            parse(br#"{"status":"safe_mode","uptime_s":9}"#)
                .unwrap()
                .status,
            HealthStatus::SafeMode
        );
        assert!(parse(b"<html>").is_err());
        assert!(parse(br#"{"status":"weird","uptime_s":1}"#).is_err());
    }

    /// One-shot HTTP server answering `reply` to the first request.
    fn serve_once(reply: &'static str) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = s.write_all(reply.as_bytes());
            }
        });
        port
    }

    #[test]
    fn probe_reads_a_healthy_reply() {
        let body = r#"{"status":"ok","uptime_s":12}"#;
        let reply: &'static str = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_boxed_str(),
        );
        let port = serve_once(reply);
        let h = probe("127.0.0.1", port, Duration::from_secs(2)).unwrap();
        assert_eq!(h.uptime_s, 12);
    }

    #[test]
    fn probe_fails_on_errors_and_html() {
        let port = serve_once(
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        );
        assert!(
            probe("127.0.0.1", port, Duration::from_secs(2))
                .unwrap_err()
                .contains("503")
        );
        let port = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<html>",
        );
        assert!(probe("127.0.0.1", port, Duration::from_secs(2)).is_err());
        // Nothing listening.
        let free = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(probe("127.0.0.1", free, Duration::from_millis(500)).is_err());
    }
}
