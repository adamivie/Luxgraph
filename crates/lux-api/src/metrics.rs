//! Basic API metrics and their Prometheus text exposition (01 §17.4, `GET /metrics`).

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

/// API counters (all relaxed atomics; read for `/metrics` only).
#[derive(Debug, Default)]
pub struct Metrics {
    /// Connected WebSocket clients (gauge).
    pub clients: AtomicU64,
    /// WebSocket connections accepted.
    pub connections: AtomicU64,
    /// Handshakes refused (auth, origin, version).
    pub rejected: AtomicU64,
    /// JSON-RPC calls received.
    pub rpc_calls: AtomicU64,
    /// JSON-RPC error responses.
    pub rpc_errors: AtomicU64,
    /// `doc.patch` notifications fanned out (after coalescing).
    pub patches: AtomicU64,
    /// Clients marked lagging (reliable queue overflow).
    pub lag_resets: AtomicU64,
    /// Binary stream messages handed to sockets.
    pub stream_msgs: AtomicU64,
    /// REST requests.
    pub rest_requests: AtomicU64,
    /// Requests refused with `Busy` / `RateLimited`.
    pub throttled: AtomicU64,
}

impl Metrics {
    /// Prometheus text exposition (format 0.0.4).
    #[must_use]
    pub fn render(&self, extra: &[(&str, &str, f64)]) -> String {
        let rows: [(&str, &str, &str, &AtomicU64); 10] = [
            (
                "lux_api_clients",
                "gauge",
                "Connected WebSocket clients",
                &self.clients,
            ),
            (
                "lux_api_connections_total",
                "counter",
                "WebSocket connections accepted",
                &self.connections,
            ),
            (
                "lux_api_rejected_total",
                "counter",
                "Handshakes refused",
                &self.rejected,
            ),
            (
                "lux_api_rpc_calls_total",
                "counter",
                "JSON-RPC calls received",
                &self.rpc_calls,
            ),
            (
                "lux_api_rpc_errors_total",
                "counter",
                "JSON-RPC error responses",
                &self.rpc_errors,
            ),
            (
                "lux_api_patches_total",
                "counter",
                "doc.patch notifications fanned out",
                &self.patches,
            ),
            (
                "lux_api_lag_resets_total",
                "counter",
                "Clients reset for lagging",
                &self.lag_resets,
            ),
            (
                "lux_api_stream_messages_total",
                "counter",
                "Binary stream messages sent",
                &self.stream_msgs,
            ),
            (
                "lux_api_rest_requests_total",
                "counter",
                "REST requests",
                &self.rest_requests,
            ),
            (
                "lux_api_throttled_total",
                "counter",
                "Requests refused as busy or rate limited",
                &self.throttled,
            ),
        ];
        let mut out = String::with_capacity(2048);
        for (name, kind, help, v) in rows {
            let _ = writeln!(
                out,
                "# HELP {name} {help}\n# TYPE {name} {kind}\n{name} {}",
                v.load(Ordering::Relaxed)
            );
        }
        for (name, help, v) in extra {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {v}");
        }
        out
    }
}

/// Appends one labelled gauge family (`name{label="value"} v` per row) to a Prometheus text
/// exposition. Label values are escaped (`\\`, `\"`, newline). Nothing is written without
/// rows.
pub fn render_gauge_family(
    out: &mut String,
    name: &str,
    help: &str,
    label: &str,
    rows: &[(String, f64)],
) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
    for (value, v) in rows {
        let escaped = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let _ = writeln!(out, "{name}{{{label}=\"{escaped}\"}} {v}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposition_format() {
        let m = Metrics::default();
        m.rpc_calls.fetch_add(3, Ordering::Relaxed);
        let t = m.render(&[("lux_engine_doc_rev", "Document revision", 7.0)]);
        assert!(t.contains("# TYPE lux_api_rpc_calls_total counter\nlux_api_rpc_calls_total 3\n"));
        let mut out = String::new();
        render_gauge_family(&mut out, "lux_x", "X", "psu", &[]);
        assert!(out.is_empty());
        render_gauge_family(
            &mut out,
            "lux_power_estimate_amps",
            "Estimated PSU current",
            "psu",
            &[("A\"b".to_owned(), 1.5)],
        );
        assert_eq!(
            out,
            "# HELP lux_power_estimate_amps Estimated PSU current\n# TYPE lux_power_estimate_amps \
             gauge\nlux_power_estimate_amps{psu=\"A\\\"b\"} 1.5\n"
        );
        assert!(t.contains("lux_engine_doc_rev 7\n"));
        assert!(
            t.lines()
                .all(|l| l.starts_with('#') || l.split(' ').count() == 2)
        );
    }
}
