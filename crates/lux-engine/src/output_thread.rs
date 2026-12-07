//! The Output thread (01 §8.3, 04 §10): promotes to `ThreadClass::RtHighest` and drives
//! [`OutputScheduler::run_once`] until stopped; the scheduler then performs the shutdown sends
//! (one black frame per device, sACN stream-terminated ×3, sync).
//!
//! Output packages for new epochs arrive pre-built from Control through a ring
//! (`OutputCmd::InstallPlan`, 04 §10.7); the scheduler activates each exactly on the first
//! frame of its epoch (errata E7). Packages the scheduler retires are sent back to Control so
//! their sockets and buffers are dropped off the RT thread (01 S3).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use lux_core::rt::{Heartbeat, RtSection, ThreadClass, promote_current_thread};
use lux_core::{Clock, rt_log};
use lux_output::{OutputRtPackage, OutputScheduler};

/// Loops run outside an [`RtSection`] at thread start.
pub const WARMUP_LOOPS: u64 = 16;

/// Retired packages are collected from the scheduler every this many loops.
const RETIRE_POLL_LOOPS: u64 = 64;

/// Channels and shared handles of the Output thread.
#[derive(Debug)]
pub struct OutputIo {
    /// Packages for new epochs (Control → Output).
    pub packages: rtrb::Consumer<Box<OutputRtPackage>>,
    /// Retired packages (Output → Control).
    pub retired: rtrb::Producer<Box<OutputRtPackage>>,
    /// Heartbeat of the Output loop.
    pub heartbeat: Arc<Heartbeat>,
    /// Stop flag (the scheduler observes it too and performs the shutdown sends).
    pub stop: Arc<AtomicBool>,
    /// Allocation-guard violations counted inside the Output loop's RT sections.
    pub rt_violations: Arc<AtomicU64>,
}

/// Output thread entry point. Returns the scheduler (and channels) so Control drops them.
pub fn output_main(
    mut scheduler: OutputScheduler,
    clock: &dyn Clock,
    mut io: OutputIo,
) -> (OutputScheduler, OutputIo) {
    let promo = promote_current_thread(ThreadClass::RtHighest, None);
    if !promo.is_full() {
        rt_log!(Info, "output thread priority: degraded promotion");
    }
    let mut loops: u64 = 0;
    loop {
        let section = (loops >= WARMUP_LOOPS).then(RtSection::enter);
        while let Ok(pkg) = io.packages.pop() {
            scheduler.install(pkg);
        }
        let more = scheduler.run_once(clock);
        io.heartbeat.beat(loops, clock.now());
        if let Some(s) = section {
            let v = s.violations();
            if v > 0 {
                io.rt_violations.fetch_add(v, Ordering::Relaxed);
            }
        }
        if !more {
            break;
        }
        loops += 1;
        if loops.is_multiple_of(RETIRE_POLL_LOOPS) {
            hand_back_retired(&mut scheduler, &mut io);
        }
    }
    hand_back_retired(&mut scheduler, &mut io);
    (scheduler, io)
}

/// Moves retired packages to Control. Steady state: `take_retired` returns an empty `Vec`,
/// which does not allocate.
fn hand_back_retired(scheduler: &mut OutputScheduler, io: &mut OutputIo) {
    // RT-AUDIT: `take_retired` allocates a small Vec only when a package was retired (an epoch
    // swap, never in steady state); the packages themselves are dropped on Control.
    lux_core::rt_unchecked!({
        for pkg in scheduler.take_retired() {
            if let Err(rtrb::PushError::Full(pkg)) = io.retired.push(pkg) {
                rt_log!(
                    Warn,
                    "output retired ring full; dropping a package on Output"
                );
                drop(pkg);
            }
        }
    });
}
