//! `GET /api/v1/health` (01 §11): 200 + JSON `{status, uptime_s}` means alive. Loopback only,
//! no TLS, 1 s timeout; no `Origin` header (the engine treats the shell as a non-browser
//! client).
//!
//! Owner: desktop agent.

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

/// Probes `http://127.0.0.1:<port>/api/v1/health` (or `[::1]`).
///
/// # Errors
/// Any transport, status or JSON failure, as text.
pub fn probe(host: &str, port: u16, timeout: Duration) -> Result<Health, String> {
    let _ = (host, port, timeout);
    unimplemented!("owner: desktop agent")
}
