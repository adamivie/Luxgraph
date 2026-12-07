//! Supervisor (M0: heartbeat logging only, 01 §16.1). Wakes every 10 ms and logs when a
//! watched thread stalls and when it recovers (with the stall duration).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lux_core::Clock;
use lux_core::rt::{Heartbeat, ThreadClass, promote_current_thread};
use lux_core::time::MonoNs;

/// Supervisor wake interval (01 §16.1).
pub const SUPERVISOR_PERIOD: Duration = Duration::from_millis(10);

/// Named heartbeats watched by the Supervisor.
#[derive(Debug, Clone)]
pub struct Watched {
    /// Thread name.
    pub name: &'static str,
    /// Heartbeat.
    pub heartbeat: Arc<Heartbeat>,
    /// Stall threshold in ns.
    pub stall_ns: u64,
}

/// Render stall threshold for rate `hz`: `max(3·P, 50 ms)` (01 §16.1).
#[must_use]
pub fn render_stall_ns(hz: f32) -> u64 {
    let period = if hz.is_finite() && hz > 0.0 {
        1.0e9 / f64::from(hz)
    } else {
        0.0
    };
    ((3.0 * period) as u64).max(50_000_000)
}

/// Output stall threshold (01 §16.1).
pub const OUTPUT_STALL_NS: u64 = 100_000_000;

/// Stall bookkeeping of one watched thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WatchState {
    stalled_since: Option<MonoNs>,
    stalls: u64,
}

/// Evaluates one watched heartbeat. Returns `Some(true)` on a new stall, `Some(false)` on
/// recovery and `None` otherwise.
fn evaluate(w: &Watched, st: &mut WatchState, now: MonoNs) -> Option<bool> {
    let sample = w.heartbeat.sample();
    // A thread that has not beaten yet is starting, not stalled.
    if sample.tick == 0 && sample.at == MonoNs::ZERO {
        return None;
    }
    let stalled = w.heartbeat.is_stalled(now, w.stall_ns);
    match (stalled, st.stalled_since) {
        (true, None) => {
            st.stalled_since = Some(sample.at);
            st.stalls += 1;
            Some(true)
        }
        (false, Some(_)) => {
            st.stalled_since = None;
            Some(false)
        }
        _ => None,
    }
}

/// Supervisor thread entry point. Runs until `stop` is set.
pub fn supervisor_main(watched: &[Watched], clock: &dyn Clock, stop: &AtomicBool) {
    let _ = promote_current_thread(ThreadClass::RtHighest, None);
    let mut states = vec![WatchState::default(); watched.len()];
    while !stop.load(Ordering::Acquire) {
        let next = clock.now() + SUPERVISOR_PERIOD;
        let now = clock.now();
        for (w, st) in watched.iter().zip(states.iter_mut()) {
            let since = st.stalled_since;
            match evaluate(w, st, now) {
                Some(true) => tracing::warn!(
                    thread = w.name,
                    threshold_ms = w.stall_ns / 1_000_000,
                    "thread stalled (no heartbeat)"
                ),
                Some(false) => {
                    let dur = since.map_or(0, |s| now.0.saturating_sub(s.0) / 1_000_000);
                    tracing::info!(thread = w.name, stalled_ms = dur, "thread recovered");
                }
                None => {}
            }
        }
        clock.wait_until(next, Duration::ZERO);
    }
}

#[cfg(test)]
mod tests {
    use lux_core::VirtualClock;

    use super::*;

    #[test]
    fn thresholds() {
        assert_eq!(render_stall_ns(60.0), 50_000_000);
        assert_eq!(render_stall_ns(20.0), 150_000_000);
        assert_eq!(render_stall_ns(f32::NAN), 50_000_000);
    }

    #[test]
    fn stall_and_recovery_transitions() {
        let clock = VirtualClock::new(MonoNs(0));
        let hb = Arc::new(Heartbeat::new());
        let w = Watched {
            name: "render",
            heartbeat: Arc::clone(&hb),
            stall_ns: 50_000_000,
        };
        let mut st = WatchState::default();
        // Not started yet.
        assert_eq!(evaluate(&w, &mut st, clock.now()), None);
        hb.beat(1, MonoNs(1_000_000));
        assert_eq!(evaluate(&w, &mut st, MonoNs(10_000_000)), None);
        assert_eq!(evaluate(&w, &mut st, MonoNs(100_000_000)), Some(true));
        assert_eq!(evaluate(&w, &mut st, MonoNs(120_000_000)), None);
        hb.beat(2, MonoNs(130_000_000));
        assert_eq!(evaluate(&w, &mut st, MonoNs(131_000_000)), Some(false));
        assert_eq!(st.stalls, 1);
    }
}
