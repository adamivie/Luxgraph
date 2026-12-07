//! Supervision end to end (01 §16.4): an injected Render panic or hang is detected and Render is
//! restarted (Output keeps sending meanwhile), repeated restarts request safe mode, and safe
//! mode keeps outputs disarmed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use common::{Capture, TempDir, demo_project};
use lux_api::SafeModeReason;
use lux_core::time::MonoNs;
use lux_core::{Clock, SystemClock};
use lux_engine::{Engine, EngineError, EngineOptions, prepare};

const FAULT_NONE: u8 = 0;
const FAULT_PANIC: u8 = 1;
const FAULT_HANG: u8 = 2;

/// A real-time clock that injects one fault into the next Render wait.
struct FaultClock {
    inner: SystemClock,
    fault: AtomicU8,
    release: AtomicBool,
}

impl FaultClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: SystemClock::new(),
            fault: AtomicU8::new(FAULT_NONE),
            release: AtomicBool::new(false),
        })
    }

    fn inject(&self, fault: u8) {
        self.fault.store(fault, Ordering::Release);
    }
}

impl Clock for FaultClock {
    fn now(&self) -> MonoNs {
        self.inner.now()
    }

    fn wait_until(&self, deadline: MonoNs, spin_window: Duration) {
        let on_render = std::thread::current()
            .name()
            .is_some_and(|n| n.starts_with("lux-render"));
        if on_render {
            match self.fault.swap(FAULT_NONE, Ordering::AcqRel) {
                FAULT_PANIC => panic!("injected render panic"),
                FAULT_HANG => {
                    let until = Instant::now() + Duration::from_secs(20);
                    while !self.release.load(Ordering::Acquire) && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                _ => {}
            }
        }
        self.inner.wait_until(deadline, spin_window);
    }
}

fn start(
    project: &std::path::Path,
    clock: &Arc<FaultClock>,
    opts_fn: impl FnOnce(&mut EngineOptions),
) -> Engine {
    let mut opts = EngineOptions::new(project);
    opts.arm = true;
    opts.play = true;
    opts.threads = 2;
    opts_fn(&mut opts);
    let prepared = prepare(&opts).unwrap();
    let epoch = prepared.show().epoch;
    let clock: Arc<dyn Clock> = Arc::clone(clock) as Arc<dyn Clock>;
    let mut engine = Engine::start(prepared, &opts, clock).unwrap();
    assert!(engine.wait_for_epoch(epoch, Duration::from_secs(5)));
    engine
}

/// Polls the Control loop until `done` or `timeout`; returns whether `done` became true.
fn poll_until(
    engine: &mut Engine,
    timeout: Duration,
    mut done: impl FnMut(&Engine) -> bool,
) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        engine.poll();
        if done(engine) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

/// Counts packets captured within `window`.
fn packets_within(cap: &Capture, window: Duration) -> usize {
    let until = Instant::now() + window;
    let mut n = 0;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        if cap.next(left).is_some() {
            n += 1;
        }
    }
    n
}

#[test]
fn render_panic_is_restarted_and_output_keeps_sending() {
    let cap = Capture::start();
    let dir = TempDir::new("sup-panic");
    let project = demo_project(dir.path(), cap.ports);
    let clock = FaultClock::new();
    let mut engine = start(&project, &clock, |_| {});
    let before = engine.acked_epoch();

    clock.inject(FAULT_PANIC);
    let t0 = Instant::now();
    assert!(
        poll_until(&mut engine, Duration::from_secs(3), |e| e.render_restarts()
            == 1),
        "render was not restarted"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "restart took {:?}",
        t0.elapsed()
    );
    assert!(engine.restart_request().is_none());

    // The fresh Render runs a new epoch (fresh node state) and frames flow again.
    assert!(poll_until(&mut engine, Duration::from_secs(5), |e| e
        .acked_epoch()
        > before));
    let _ = cap.drain();
    assert!(packets_within(&cap, Duration::from_millis(300)) > 0);

    let report = engine.shutdown().unwrap();
    assert_eq!(report.output.errors, 0);
}

#[test]
fn repeated_render_panics_request_safe_mode() {
    let cap = Capture::start();
    let dir = TempDir::new("sup-loop");
    let project = demo_project(dir.path(), cap.ports);
    let clock = FaultClock::new();
    let mut engine = start(&project, &clock, |_| {});

    // Two restarts fit the budget (3 per 60 s); the third crash exhausts it.
    for n in 1..=2 {
        clock.inject(FAULT_PANIC);
        assert!(poll_until(&mut engine, Duration::from_secs(3), |e| e
            .render_restarts()
            == n));
        let epoch = engine.show().unwrap().epoch;
        assert!(engine.wait_for_epoch(epoch, Duration::from_secs(5)));
    }
    clock.inject(FAULT_PANIC);
    assert!(poll_until(&mut engine, Duration::from_secs(3), |e| e
        .restart_request()
        .is_some()));
    let req = engine.restart_request().unwrap().clone();
    assert_eq!(req.safe_mode, Some(SafeModeReason::RenderUnstable));
    assert!(engine.stop_flag().load(Ordering::Acquire));

    match engine.shutdown() {
        Err(EngineError::RestartRequested(r)) => {
            assert_eq!(r.safe_mode, Some(SafeModeReason::RenderUnstable));
        }
        other => panic!("expected a restart request, got {other:?}"),
    }
    drop(cap);
}

#[test]
fn hung_render_is_replaced_within_policy() {
    let cap = Capture::start();
    let dir = TempDir::new("sup-hang");
    let project = demo_project(dir.path(), cap.ports);
    let clock = FaultClock::new();
    let mut engine = start(&project, &clock, |_| {});
    let before = engine.acked_epoch();

    clock.inject(FAULT_HANG);
    let t0 = Instant::now();
    // Detected as stalled after max(3P, 50 ms); restarted after 2 s (01 §16.4).
    assert!(
        poll_until(&mut engine, Duration::from_secs(5), |e| e.render_restarts()
            == 1),
        "hung render was not replaced"
    );
    let took = t0.elapsed();
    assert!(
        took >= Duration::from_millis(1_500),
        "restarted too early: {took:?}"
    );
    assert!(
        took < Duration::from_secs(4),
        "restarted too late: {took:?}"
    );
    // The default policy holds the last frame: Output kept sending during the stall.
    assert!(engine.restart_request().is_none());

    // The replacement Render publishes on the new frame bus.
    assert!(poll_until(&mut engine, Duration::from_secs(5), |e| e
        .acked_epoch()
        > before));
    let _ = cap.drain();
    assert!(packets_within(&cap, Duration::from_millis(300)) > 0);

    clock.release.store(true, Ordering::Release);
    let report = engine.shutdown().unwrap();
    assert_eq!(report.output.errors, 0);
}

#[test]
fn safe_mode_keeps_outputs_disarmed() {
    let cap = Capture::start();
    let dir = TempDir::new("sup-safe");
    let project = demo_project(dir.path(), cap.ports);
    let clock = FaultClock::new();
    let mut engine = start(&project, &clock, |o| {
        o.safe_mode = Some(SafeModeReason::CrashLoop { signature: None });
    });
    assert!(engine.safe_mode().is_some());
    let _ = poll_until(&mut engine, Duration::from_millis(300), |_| false);
    let _ = engine.shutdown().unwrap();
    assert!(cap.finish().is_empty(), "safe mode sent packets");
}
