//! Output device health for the `devices` topic (04 §12.2, 01 §10.4), on the Control thread.
//!
//! The Output thread only counts (packets, bytes, frames, errors, would-block drops, late
//! frames, last errno) into the active package's shared [`DeviceHealth`] atomics. Once per
//! [`WINDOW`] the [`DeviceMonitor`] samples them, derives rates and a state per device and
//! returns a [`DevicesMsg`] when something changed (states, the device list, or moving
//! counters while armed), so the topic is "on change" and at most 1 Hz.
//!
//! M1 has no reply channel (ArtPollReply / DDP status parsing is not wired), so a device
//! that sends without errors is `SendOnly`, never `Online`:
//!
//! | Condition (armed) | State | Reasons |
//! |---|---|---|
//! | nothing sent yet, < 10 s armed | `Unknown` | — |
//! | sends fail and nothing got out for ≥ 3 s | `Offline` | `SendErrors(last OS error)` |
//! | error share > 5 % in the window | `Degraded` | `SendErrors` |
//! | would-block drops or late frames in the window | `Degraded` | `Overrun` |
//! | packets went out | `SendOnly` | — |
//! | no packets for ≥ 10 s | `Offline` | — |
//!
//! Disarmed devices are `Unknown`. A new output package (hot-swap) starts with fresh
//! counters until Output activates it and carries the old ones over; the window in which
//! the package changed only re-baselines and keeps the previous states, so a swap never
//! flaps the chips.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lux_api::proto::{DeviceHealthInfo, DeviceHealthReason, DeviceHealthState, DevicesMsg};
use lux_output::encode::EncoderKind;
use lux_output::{DeviceHealth, OutputPlan};

/// Sampling window.
pub const WINDOW: Duration = Duration::from_secs(1);
/// Failing sends for this long make a device `Offline`.
const OFFLINE_AFTER_ERRORS: Duration = Duration::from_secs(3);
/// No sends for this long while armed make a device `Offline` (04 §12.2 `offline_after`).
const OFFLINE_AFTER_SILENCE: Duration = Duration::from_secs(10);
/// Error share above which a device is `Degraded`.
const DEGRADED_ERROR_SHARE: f64 = 0.05;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Counters {
    packets: u64,
    bytes: u64,
    frames: u64,
    errors: u64,
    eagain: u64,
    late: u64,
}

impl Counters {
    fn read(h: &DeviceHealth) -> Self {
        Self {
            packets: h.packets.load(Ordering::Relaxed),
            bytes: h.bytes.load(Ordering::Relaxed),
            frames: h.frames.load(Ordering::Relaxed),
            errors: h.errors.load(Ordering::Relaxed),
            eagain: h.eagain.load(Ordering::Relaxed),
            late: h.late.load(Ordering::Relaxed),
        }
    }

    fn delta(self, before: Self) -> Self {
        Self {
            packets: self.packets.saturating_sub(before.packets),
            bytes: self.bytes.saturating_sub(before.bytes),
            frames: self.frames.saturating_sub(before.frames),
            errors: self.errors.saturating_sub(before.errors),
            eagain: self.eagain.saturating_sub(before.eagain),
            late: self.late.saturating_sub(before.late),
        }
    }
}

/// Per-device memory between windows, keyed by controller id (survives hot-swaps).
#[derive(Clone, Debug)]
struct Track {
    counters: Counters,
    last_send: Option<Instant>,
    failing_since: Option<Instant>,
    state: DeviceHealthState,
    reasons: Vec<DeviceHealthReason>,
    rates: [f32; 4],
}

/// Samples device counters and builds `devices` messages.
#[derive(Debug)]
pub struct DeviceMonitor {
    tracks: HashMap<String, Track>,
    /// Identity of the sampled counter array (changes with each output package).
    health_ptr: usize,
    armed_since: Option<Instant>,
    next_sample: Option<Instant>,
    last_sent: Option<DevicesMsg>,
}

impl Default for DeviceMonitor {
    fn default() -> Self {
        Self::new()
    }
}

/// Protocol name of an encoder.
#[must_use]
pub fn protocol_name(kind: &EncoderKind) -> &'static str {
    match kind {
        EncoderKind::ArtNet(_) => "artnet",
        EncoderKind::Sacn(_) => "sacn",
        EncoderKind::Ddp(_) => "ddp",
        _ => "other",
    }
}

#[allow(clippy::cast_precision_loss)] // per-second rates of counters
fn per_s(n: u64, dt: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation)]
    let r = (n as f64 / dt) as f32;
    r
}

fn errno_text(errno: i32) -> String {
    if errno == 0 {
        "send failed".to_owned()
    } else {
        std::io::Error::from_raw_os_error(errno).to_string()
    }
}

impl DeviceMonitor {
    /// A monitor with no history.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tracks: HashMap::new(),
            health_ptr: 0,
            armed_since: None,
            next_sample: None,
            last_sent: None,
        }
    }

    /// Samples when a window has passed; returns the message to publish, if any.
    pub fn poll(
        &mut self,
        plan: &OutputPlan,
        health: &Arc<[DeviceHealth]>,
        armed: bool,
        now: Instant,
    ) -> Option<DevicesMsg> {
        if self.next_sample.is_some_and(|t| now < t) {
            return None;
        }
        let dt = self
            .next_sample
            .map_or(WINDOW, |t| WINDOW + now.saturating_duration_since(t))
            .as_secs_f64();
        self.next_sample = Some(now + WINDOW);
        self.armed_since = if armed {
            self.armed_since.or(Some(now))
        } else {
            None
        };
        let ptr = health.as_ptr().cast::<u8>() as usize;
        let swapped = ptr != self.health_ptr;
        self.health_ptr = ptr;

        let mut devices = Vec::with_capacity(plan.devices.len());
        let mut live_ids = Vec::with_capacity(plan.devices.len());
        for (i, dev) in plan.devices.iter().enumerate() {
            let id = dev.id.to_string();
            let h = health.get(i);
            let now_c = h.map(Counters::read).unwrap_or_default();
            let errno = h.map_or(0, |h| h.last_errno.load(Ordering::Relaxed));
            let track = self.tracks.entry(id.clone()).or_insert_with(|| Track {
                counters: now_c,
                last_send: None,
                failing_since: None,
                state: DeviceHealthState::Unknown,
                reasons: Vec::new(),
                rates: [0.0; 4],
            });
            if !swapped {
                let d = now_c.delta(track.counters);
                track.rates = [
                    per_s(d.packets, dt),
                    per_s(d.bytes, dt),
                    per_s(d.frames, dt),
                    per_s(d.errors, dt),
                ];
                if d.packets > 0 {
                    track.last_send = Some(now);
                }
                if d.errors > 0 && d.packets == 0 {
                    track.failing_since.get_or_insert(now);
                } else {
                    track.failing_since = None;
                }
                let (state, reasons) = classify(track, d, errno, armed, self.armed_since, now);
                track.state = state;
                track.reasons = reasons;
            }
            track.counters = now_c;
            devices.push(DeviceHealthInfo {
                device: id.clone(),
                name: dev.name.clone(),
                protocol: protocol_name(&dev.protocol).to_owned(),
                dest: dev.dest.to_string(),
                state: track.state,
                reasons: track.reasons.clone(),
                pps: track.rates[0],
                bps: track.rates[1],
                fps: track.rates[2],
                errors_per_s: track.rates[3],
                eagain_drops: now_c.eagain,
                late_frames: now_c.late,
                packets: now_c.packets,
                rtt_ms: None,
                last_send_ms_ago: track
                    .last_send
                    .map(|t| u64::try_from(now.duration_since(t).as_millis()).unwrap_or(u64::MAX)),
            });
            live_ids.push(id);
        }
        self.tracks.retain(|id, _| live_ids.contains(id));

        let msg = DevicesMsg {
            epoch: plan.epoch.0,
            armed,
            devices,
        };
        let changed = self.last_sent.as_ref().is_none_or(|prev| {
            prev.armed != msg.armed
                || prev.epoch != msg.epoch
                || prev.devices.len() != msg.devices.len()
                || prev.devices.iter().zip(&msg.devices).any(|(a, b)| {
                    a.device != b.device || a.state != b.state || a.reasons != b.reasons
                })
        });
        let moving = msg
            .devices
            .iter()
            .any(|d| d.pps > 0.0 || d.errors_per_s > 0.0);
        if changed || moving {
            self.last_sent = Some(msg.clone());
            Some(msg)
        } else {
            None
        }
    }
}

/// State and reasons of one device for one window (table in the module docs).
fn classify(
    track: &Track,
    d: Counters,
    errno: i32,
    armed: bool,
    armed_since: Option<Instant>,
    now: Instant,
) -> (DeviceHealthState, Vec<DeviceHealthReason>) {
    if !armed {
        return (DeviceHealthState::Unknown, Vec::new());
    }
    if track
        .failing_since
        .is_some_and(|t| now.duration_since(t) >= OFFLINE_AFTER_ERRORS)
    {
        return (
            DeviceHealthState::Offline,
            vec![DeviceHealthReason::SendErrors(errno_text(errno))],
        );
    }
    let attempts = d.packets + d.errors;
    #[allow(clippy::cast_precision_loss)]
    let share = if attempts == 0 {
        0.0
    } else {
        d.errors as f64 / attempts as f64
    };
    let mut reasons = Vec::new();
    if d.errors > 0 && (share > DEGRADED_ERROR_SHARE || d.packets == 0) {
        reasons.push(DeviceHealthReason::SendErrors(errno_text(errno)));
    }
    if d.eagain > 0 || d.late > 0 {
        reasons.push(DeviceHealthReason::Overrun);
    }
    if !reasons.is_empty() {
        return (DeviceHealthState::Degraded, reasons);
    }
    if d.packets > 0 {
        return (DeviceHealthState::SendOnly, Vec::new());
    }
    let silent_for = track
        .last_send
        .or(armed_since)
        .map_or(Duration::ZERO, |t| now.duration_since(t));
    if silent_for >= OFFLINE_AFTER_SILENCE {
        (DeviceHealthState::Offline, Vec::new())
    } else if track.last_send.is_some() {
        // A quiet window between sends (sparse refresh): keep the verdict.
        (track.state, track.reasons.clone())
    } else {
        (DeviceHealthState::Unknown, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::path::Path;

    use super::*;

    fn plan() -> Arc<OutputPlan> {
        let opts = crate::engine::EngineOptions::new(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/first-light"
        )));
        let prepared = crate::engine::prepare(&opts).unwrap();
        Arc::clone(&prepared.show().output_plan)
    }

    fn counters(n: usize) -> Arc<[DeviceHealth]> {
        (0..n).map(|_| DeviceHealth::default()).collect()
    }

    #[test]
    fn states_follow_the_counters() {
        let plan = plan();
        let n = plan.devices.len();
        assert!(n > 0, "first-light has devices");
        let health = counters(n);
        let mut m = DeviceMonitor::new();
        let t0 = Instant::now();

        // Disarmed: Unknown, published once, then quiet.
        let msg = m.poll(&plan, &health, false, t0).unwrap();
        assert_eq!(msg.devices.len(), n);
        assert!(!msg.armed);
        assert!(
            msg.devices
                .iter()
                .all(|d| d.state == DeviceHealthState::Unknown)
        );
        assert!(
            m.poll(&plan, &health, false, t0 + WINDOW / 2).is_none(),
            "within the window"
        );
        assert!(
            m.poll(&plan, &health, false, t0 + WINDOW).is_none(),
            "nothing changed"
        );

        // Armed and sending: SendOnly with rates.
        health[0].packets.store(40, Ordering::Relaxed);
        health[0].frames.store(40, Ordering::Relaxed);
        health[0].bytes.store(4000, Ordering::Relaxed);
        let msg = m.poll(&plan, &health, true, t0 + 2 * WINDOW).unwrap();
        assert!(msg.armed);
        let d0 = &msg.devices[0];
        assert_eq!(d0.state, DeviceHealthState::SendOnly);
        assert!((d0.pps - 40.0).abs() < 1.0, "{}", d0.pps);
        assert!((d0.fps - 40.0).abs() < 1.0);
        assert_eq!(d0.last_send_ms_ago, Some(0));

        // Errors only: Degraded at once, Offline after 3 s.
        health[0].errors.store(10, Ordering::Relaxed);
        health[0].last_errno.store(111, Ordering::Relaxed);
        let t = t0 + 3 * WINDOW;
        let msg = m.poll(&plan, &health, true, t).unwrap();
        assert_eq!(msg.devices[0].state, DeviceHealthState::Degraded);
        assert!(matches!(
            msg.devices[0].reasons.as_slice(),
            [DeviceHealthReason::SendErrors(_)]
        ));
        for k in 1..=3 {
            health[0].errors.fetch_add(10, Ordering::Relaxed);
            m.poll(&plan, &health, true, t + k * WINDOW);
        }
        let last = m.last_sent.clone().unwrap();
        assert_eq!(last.devices[0].state, DeviceHealthState::Offline);

        // Recovery: sends again → SendOnly.
        health[0].packets.fetch_add(40, Ordering::Relaxed);
        let msg = m.poll(&plan, &health, true, t + 4 * WINDOW).unwrap();
        assert_eq!(msg.devices[0].state, DeviceHealthState::SendOnly);
        assert!(msg.devices[0].reasons.is_empty());

        // Drops → Degraded(Overrun).
        health[0].packets.fetch_add(40, Ordering::Relaxed);
        health[0].eagain.fetch_add(2, Ordering::Relaxed);
        let msg = m.poll(&plan, &health, true, t + 5 * WINDOW).unwrap();
        assert_eq!(msg.devices[0].reasons, vec![DeviceHealthReason::Overrun]);
    }

    #[test]
    fn silence_while_armed_goes_offline_and_swaps_do_not_flap() {
        let plan = plan();
        let n = plan.devices.len();
        let health = counters(n);
        let mut m = DeviceMonitor::new();
        let t0 = Instant::now();
        health[0].packets.store(10, Ordering::Relaxed);
        m.poll(&plan, &health, true, t0);
        health[0].packets.store(20, Ordering::Relaxed);
        let msg = m.poll(&plan, &health, true, t0 + WINDOW).unwrap();
        assert_eq!(msg.devices[0].state, DeviceHealthState::SendOnly);

        // A new package: fresh (zero) counters; the state is kept, not recomputed.
        let fresh = counters(n);
        let msg = m
            .poll(&plan, &fresh, true, t0 + 2 * WINDOW)
            .unwrap_or_else(|| m.last_sent.clone().unwrap());
        assert_eq!(msg.devices[0].state, DeviceHealthState::SendOnly);

        // Nothing sent for 10 s → Offline.
        let mut last = None;
        for k in 3..=14 {
            if let Some(msg) = m.poll(&plan, &fresh, true, t0 + k * WINDOW) {
                last = Some(msg);
            }
        }
        assert_eq!(last.unwrap().devices[0].state, DeviceHealthState::Offline);
        // Disarm → Unknown.
        let msg = m.poll(&plan, &fresh, false, t0 + 15 * WINDOW).unwrap();
        assert_eq!(msg.devices[0].state, DeviceHealthState::Unknown);
    }
}
