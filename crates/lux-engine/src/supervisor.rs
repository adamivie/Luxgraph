//! The Supervisor thread (01 §16.1, SC-1): wakes every 10 ms at `RtHighest`, evaluates the
//! heartbeats with [`WatchdogCore`] and reports [`SupervisorEvent`]s to Control through a
//! wait-free ring. The Render stall policy itself is executed by Output (it reads the
//! "Render stalled" signal the core publishes in `OutputOverrides`), so it keeps working while
//! Render is dead; restarts are executed by Control, which owns the channels and may allocate.
//!
//! Under systemd (`NOTIFY_SOCKET`), the Supervisor also pings `WATCHDOG=1` at half the
//! `WatchdogSec` interval, so a stopped Supervisor gets the process restarted (01 §3.2.1).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use lux_core::Clock;
use lux_core::rt::{ThreadClass, promote_current_thread};
use lux_core::rt_log;
use lux_core::time::MonoNs;

use crate::watchdog::{SupervisorEvent, ThreadRole, WatchdogCore};

/// Supervisor wake interval (01 §16.1).
pub const SUPERVISOR_PERIOD: Duration = Duration::from_millis(10);

/// Capacity of the Supervisor → Control event ring.
pub const EVENT_RING: usize = 256;

/// Capacity of the Control → Supervisor reset ring.
pub const RESET_RING: usize = 16;

/// Render stall threshold for rate `hz`: `max(3·P, 50 ms)` (01 §16.1).
#[must_use]
pub fn render_stall_ns(hz: f32) -> u64 {
    let period = if hz.is_finite() && hz > 0.0 {
        1.0e9 / f64::from(hz)
    } else {
        0.0
    };
    // `period` is finite and non-negative; 3·P of any real rate fits a u64.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ns = (3.0 * period) as u64;
    ns.max(50_000_000)
}

/// Output stall threshold (01 §16.1).
pub const OUTPUT_STALL_NS: u64 = 100_000_000;

/// Control's side of a running Supervisor.
#[derive(Debug)]
pub struct SupervisorHandle {
    events: rtrb::Consumer<SupervisorEvent>,
    resets: rtrb::Producer<ThreadRole>,
    dropped: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SupervisorHandle {
    /// Next event, if any.
    pub fn pop(&mut self) -> Option<SupervisorEvent> {
        self.events.pop().ok()
    }

    /// Tells the Supervisor a replacement thread for `role` was started (its stall state is
    /// reset; the next beat starts a fresh watch). Returns false if the ring is full.
    pub fn reset(&mut self, role: ThreadRole) -> bool {
        self.resets.push(role).is_ok()
    }

    /// Events dropped because Control did not drain the ring.
    #[must_use]
    pub fn dropped_events(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Stops and joins the thread. Returns false if it panicked.
    pub fn stop(&mut self) -> bool {
        self.stop.store(true, Ordering::Release);
        self.thread.take().is_none_or(|h| h.join().is_ok())
    }
}

impl Drop for SupervisorHandle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Starts the Supervisor thread over `core` on `clock`.
///
/// # Errors
/// The OS refused to create the thread.
pub fn spawn(core: WatchdogCore, clock: Arc<dyn Clock>) -> std::io::Result<SupervisorHandle> {
    let (ev_tx, ev_rx) = rtrb::RingBuffer::new(EVENT_RING);
    let (reset_tx, reset_rx) = rtrb::RingBuffer::new(RESET_RING);
    let stop = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicU64::new(0));
    let notify = SdNotify::from_env();
    let thread = {
        let stop = Arc::clone(&stop);
        let dropped = Arc::clone(&dropped);
        std::thread::Builder::new()
            .name("lux-supervisor".into())
            .spawn(move || {
                supervisor_main(core, &*clock, &stop, ev_tx, reset_rx, &dropped, notify);
            })?
    };
    Ok(SupervisorHandle {
        events: ev_rx,
        resets: reset_tx,
        dropped,
        stop,
        thread: Some(thread),
    })
}

/// Supervisor thread body. Allocation-free after the first iteration.
fn supervisor_main(
    mut core: WatchdogCore,
    clock: &dyn Clock,
    stop: &AtomicBool,
    mut events: rtrb::Producer<SupervisorEvent>,
    mut resets: rtrb::Consumer<ThreadRole>,
    dropped: &AtomicU64,
    notify: Option<SdNotify>,
) {
    let promo = promote_current_thread(ThreadClass::RtHighest, None);
    if !promo.is_full() {
        rt_log!(Info, "supervisor thread priority: degraded promotion");
    }
    if let Some(n) = &notify {
        n.send(b"READY=1");
    }
    let mut last_ping = MonoNs::ZERO;
    while !stop.load(Ordering::Acquire) {
        let now = clock.now();
        let next = now + SUPERVISOR_PERIOD;
        while let Ok(role) = resets.pop() {
            core.reset(role, now);
        }
        core.evaluate(now, &mut |ev| {
            if let Err(rtrb::PushError::Full(ev)) = events.push(ev) {
                dropped.fetch_add(1, Ordering::Relaxed);
                // Events carry no heap data on this path; dropping is allocation-free.
                drop(ev);
            }
        });
        if let Some(n) = &notify
            && let Some(interval) = n.watchdog_interval
            && now.saturating_since(last_ping) >= interval
        {
            n.send(b"WATCHDOG=1");
            last_ping = now;
        }
        clock.wait_until(next, Duration::ZERO);
    }
    if let Some(n) = &notify {
        n.send(b"STOPPING=1");
    }
}

/// systemd notification socket (`sd_notify` without libsystemd).
#[derive(Debug)]
struct SdNotify {
    #[cfg(unix)]
    socket: std::os::unix::net::UnixDatagram,
    #[cfg(unix)]
    addr: std::os::unix::net::SocketAddr,
    /// Half of `WATCHDOG_USEC`, if the service manager expects pings.
    watchdog_interval: Option<Duration>,
}

impl SdNotify {
    /// Reads `NOTIFY_SOCKET` / `WATCHDOG_USEC` (/`WATCHDOG_PID`). `None` when not running
    /// under a service manager that wants notifications (or on non-Unix hosts).
    #[cfg(unix)]
    fn from_env() -> Option<Self> {
        use std::os::unix::net::{SocketAddr, UnixDatagram};
        let path = std::env::var_os("NOTIFY_SOCKET")?;
        let bytes = path.as_encoded_bytes();
        let addr = if let Some(name) = bytes.strip_prefix(b"@") {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                use std::os::linux::net::SocketAddrExt;
                SocketAddr::from_abstract_name(name).ok()?
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            {
                let _ = name;
                return None;
            }
        } else {
            SocketAddr::from_pathname(std::path::Path::new(&path)).ok()?
        };
        let socket = UnixDatagram::unbound().ok()?;
        let pid_ok = std::env::var("WATCHDOG_PID")
            .ok()
            .and_then(|p| p.parse::<u32>().ok())
            .is_none_or(|p| p == std::process::id());
        let watchdog_interval = std::env::var("WATCHDOG_USEC")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&us| us > 0 && pid_ok)
            .map(|us| Duration::from_micros(us / 2));
        Some(Self {
            socket,
            addr,
            watchdog_interval,
        })
    }

    #[cfg(not(unix))]
    fn from_env() -> Option<Self> {
        None
    }

    /// Sends one datagram; failures are ignored (the manager may be gone).
    fn send(&self, msg: &[u8]) {
        #[cfg(unix)]
        {
            let _ = self.socket.send_to_addr(msg, &self.addr);
        }
        #[cfg(not(unix))]
        {
            let _ = msg;
        }
    }
}

#[cfg(test)]
mod tests {
    use lux_core::VirtualClock;
    use lux_core::rt::{Heartbeat, OutputOverrides};

    use super::*;
    use crate::watchdog::{HealthFlags, WatchdogConfig, WatchedThread};

    #[test]
    fn thresholds() {
        assert_eq!(render_stall_ns(60.0), 50_000_000);
        assert_eq!(render_stall_ns(20.0), 150_000_000);
        assert_eq!(render_stall_ns(f32::NAN), 50_000_000);
    }

    #[test]
    fn supervisor_thread_reports_a_render_stall() {
        let clock = Arc::new(VirtualClock::auto_advancing(MonoNs(1_000_000)));
        let hb = Arc::new(Heartbeat::new());
        hb.beat(1, MonoNs(1_000_000));
        let overrides = Arc::new(OutputOverrides::new(true));
        let core = WatchdogCore::new(
            WatchdogConfig::default(),
            vec![WatchedThread {
                role: ThreadRole::Render,
                heartbeat: Arc::clone(&hb),
                stall_ns: 50_000_000,
            }],
            Arc::clone(&overrides),
            Arc::new(HealthFlags::default()),
        );
        let mut h = spawn(core, clock).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut seen = false;
        while std::time::Instant::now() < deadline && !seen {
            while let Some(ev) = h.pop() {
                seen |= matches!(
                    ev,
                    SupervisorEvent::Stalled {
                        role: ThreadRole::Render,
                        ..
                    }
                );
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(seen);
        assert!(overrides.render_stalled_since().is_some());
        assert!(h.reset(ThreadRole::Render));
        assert!(h.stop());
        assert_eq!(h.dropped_events(), 0);
    }
}
