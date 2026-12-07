//! Telemetry aggregation on Control (01 §17.2, M0 subset): drains `FrameStats` (C10) and
//! `RtEvent`s (C6), and logs a summary with the output counters every interval (5 s in the
//! engine, errata M0 CLI).

use std::time::Duration;

use lux_core::rt::{FrameFlags, FrameStats, RtEvent};
use lux_core::time::{Epoch, MonoNs};
use lux_output::scheduler::OutputCountersSnapshot;

/// Default summary interval (errata M0: "FrameStats and output counters logged every 5 s").
pub const SUMMARY_INTERVAL: Duration = Duration::from_secs(5);

/// Render statistics over one summary window.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct RenderWindow {
    /// Frames rendered.
    pub frames: u64,
    /// Frames flagged late.
    pub late: u64,
    /// Frames flagged degraded.
    pub degraded: u64,
    /// Sum of tick CPU time (ns).
    pub cpu_sum_ns: u64,
    /// Max tick CPU time (ns).
    pub cpu_max_ns: u32,
    /// Max wake lateness (ns, positive = late).
    pub wake_late_max_ns: i32,
    /// Control events drained.
    pub events: u64,
    /// Control events discarded.
    pub events_dropped: u64,
    /// Per-phase sums (ns), indexed like `FrameStats::phase_ns`.
    pub phase_sum_ns: [u64; 8],
    /// Last epoch seen.
    pub epoch: Epoch,
}

impl RenderWindow {
    /// Accounts one frame.
    pub fn add(&mut self, s: &FrameStats) {
        self.frames += 1;
        if s.flags.contains(FrameFlags::LATE) {
            self.late += 1;
        }
        if s.flags.contains(FrameFlags::DEGRADED) {
            self.degraded += 1;
        }
        self.cpu_sum_ns += u64::from(s.cpu_render_ns);
        self.cpu_max_ns = self.cpu_max_ns.max(s.cpu_render_ns);
        self.wake_late_max_ns = self.wake_late_max_ns.max(s.wake_lateness_ns);
        self.events += u64::from(s.events_drained);
        self.events_dropped += u64::from(s.events_dropped);
        for (acc, v) in self.phase_sum_ns.iter_mut().zip(s.phase_ns) {
            *acc += u64::from(v);
        }
        self.epoch = s.epoch;
    }

    /// Mean tick CPU time in microseconds.
    #[must_use]
    pub fn cpu_mean_us(&self) -> f64 {
        if self.frames == 0 {
            0.0
        } else {
            self.cpu_sum_ns as f64 / self.frames as f64 / 1000.0
        }
    }
}

/// Totals since start (for the run report).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    /// Frames rendered.
    pub frames: u64,
    /// Late frames.
    pub late: u64,
    /// Node faults reported.
    pub node_faults: u64,
    /// Swaps applied.
    pub swaps: u64,
    /// Events discarded by Render.
    pub events_discarded: u64,
}

/// The aggregator (Control thread).
#[derive(Debug)]
pub struct Telemetry {
    interval: Duration,
    window_start: Option<MonoNs>,
    window: RenderWindow,
    prev_out: OutputCountersSnapshot,
    totals: Totals,
}

impl Telemetry {
    /// Aggregator logging every `interval`.
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            window_start: None,
            window: RenderWindow::default(),
            prev_out: OutputCountersSnapshot::default(),
            totals: Totals::default(),
        }
    }

    /// Totals since start.
    #[must_use]
    pub fn totals(&self) -> Totals {
        self.totals
    }

    /// Accounts one frame's stats.
    pub fn on_stats(&mut self, s: &FrameStats) {
        self.window.add(s);
        self.totals.frames += 1;
        if s.flags.contains(FrameFlags::LATE) {
            self.totals.late += 1;
        }
    }

    /// Handles one RT notification (logged immediately; they are rare).
    pub fn on_rt_event(&mut self, ev: &RtEvent, describe_node: impl Fn(u32, u32) -> String) {
        match *ev {
            RtEvent::SwapApplied { epoch, frame } => {
                self.totals.swaps += 1;
                tracing::info!(epoch = epoch.0, frame = frame.0, "show epoch active");
            }
            RtEvent::NodeFault { instance, node } => {
                self.totals.node_faults += 1;
                tracing::warn!(
                    instance,
                    node,
                    "node panicked and was quarantined (renders black until the next compile): {}",
                    describe_node(instance, node)
                );
            }
            RtEvent::RateChanged { hz } => tracing::info!(hz, "render rate changed"),
            RtEvent::TransportRelocated { secs } => {
                tracing::debug!(secs, "transport relocated");
            }
            RtEvent::EventsDiscarded { count } => {
                self.totals.events_discarded += u64::from(count);
                tracing::debug!(count, "control events discarded by Render");
            }
            _ => tracing::debug!(?ev, "rt event"),
        }
    }

    /// Logs the summary if the interval elapsed at `now`. Returns true if it logged.
    pub fn maybe_log(
        &mut self,
        now: MonoNs,
        out: OutputCountersSnapshot,
        max_send_lateness_ns: impl FnOnce() -> u64,
        rt_violations: u64,
    ) -> bool {
        let start = *self.window_start.get_or_insert(now);
        let elapsed = now.saturating_since(start);
        if elapsed < self.interval {
            return false;
        }
        let secs = elapsed.as_secs_f64().max(1e-9);
        let w = self.window;
        let d = delta(out, self.prev_out);
        tracing::info!(
            target: "lux_engine::telemetry",
            fps = format_args!("{:.1}", w.frames as f64 / secs),
            late = w.late,
            degraded = w.degraded,
            cpu_mean_us = format_args!("{:.0}", w.cpu_mean_us()),
            cpu_max_us = w.cpu_max_ns / 1000,
            wake_late_max_us = w.wake_late_max_ns / 1000,
            events = w.events,
            events_dropped = w.events_dropped,
            epoch = w.epoch.0,
            "render"
        );
        tracing::info!(
            target: "lux_engine::telemetry",
            pps = format_args!("{:.0}", d.packets as f64 / secs),
            kbps = format_args!("{:.0}", d.bytes as f64 * 8.0 / secs / 1000.0),
            device_frames = d.device_frames,
            errors = d.errors,
            late = d.late,
            eagain = d.eagain,
            stale = d.stale_frames,
            max_lateness_us = max_send_lateness_ns() / 1000,
            active_epoch = out.active_epoch,
            "output"
        );
        if rt_violations > 0 {
            tracing::warn!(
                rt_violations,
                rt_log_dropped = lux_core::rt::log::dropped(),
                "allocations on RT threads detected (see LUX_RT_ABORT)"
            );
        }
        self.prev_out = out;
        self.window = RenderWindow::default();
        self.window_start = Some(now);
        true
    }
}

fn delta(a: OutputCountersSnapshot, b: OutputCountersSnapshot) -> OutputCountersSnapshot {
    OutputCountersSnapshot {
        packets: a.packets.saturating_sub(b.packets),
        bytes: a.bytes.saturating_sub(b.bytes),
        device_frames: a.device_frames.saturating_sub(b.device_frames),
        errors: a.errors.saturating_sub(b.errors),
        late: a.late.saturating_sub(b.late),
        eagain: a.eagain.saturating_sub(b.eagain),
        stale_frames: a.stale_frames.saturating_sub(b.stale_frames),
        active_epoch: a.active_epoch,
        leaked_retirements: a.leaked_retirements.saturating_sub(b.leaked_retirements),
    }
}

#[cfg(test)]
mod tests {
    use lux_core::time::FrameIndex;

    use super::*;

    #[test]
    fn window_accounting_and_interval() {
        let mut t = Telemetry::new(Duration::from_secs(5));
        let mut s = FrameStats::new(FrameIndex(1), Epoch(1));
        s.cpu_render_ns = 2_000;
        s.flags = FrameFlags::LATE;
        t.on_stats(&s);
        s.cpu_render_ns = 4_000;
        s.flags = FrameFlags::empty();
        t.on_stats(&s);
        assert_eq!(t.window.frames, 2);
        assert_eq!(t.window.cpu_max_ns, 4_000);
        assert!((t.window.cpu_mean_us() - 3.0).abs() < 1e-9);
        assert_eq!(t.totals().late, 1);
        let out = OutputCountersSnapshot::default();
        assert!(!t.maybe_log(MonoNs(1_000), out, || 0, 0));
        assert!(!t.maybe_log(MonoNs(4_000_000_000), out, || 0, 0));
        assert!(t.maybe_log(MonoNs(5_000_001_000), out, || 0, 0));
        assert_eq!(t.window.frames, 0, "window resets after a summary");
        assert_eq!(t.totals().frames, 2, "totals persist");
    }

    #[test]
    fn counter_delta_saturates() {
        let a = OutputCountersSnapshot {
            packets: 10,
            bytes: 100,
            ..Default::default()
        };
        let b = OutputCountersSnapshot {
            packets: 4,
            bytes: 200,
            ..Default::default()
        };
        let d = delta(a, b);
        assert_eq!((d.packets, d.bytes), (6, 0));
    }
}
