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
use lux_output::{OutputCmd, OutputCmdReturn, OutputRtPackage, OutputScheduler};

/// Loops run outside an [`RtSection`] at thread start.
pub const WARMUP_LOOPS: u64 = 16;

/// Command returns are collected from the scheduler every this many loops. Retired packages
/// are handed back every loop: the scheduler has only four retirement slots, and an edit storm
/// installs a package per epoch (two retirements each: the superseded pending package and the
/// replaced active one), so polling them every 64 loops overflowed the slots and leaked
/// packages (M1d verification).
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
    /// Other Control → Output commands (identify, frame-bus replacement; 01 §9 C14).
    pub cmds: rtrb::Consumer<OutputCmd>,
    /// Items those commands hand back for dropping on Control.
    pub cmd_returns: rtrb::Producer<OutputCmdReturn>,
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
        if !io.cmds.is_empty() {
            let now = clock.now();
            while let Ok(cmd) = io.cmds.pop() {
                scheduler.apply_cmd(cmd, now);
            }
            hand_back_returns(&mut scheduler, &mut io);
        }
        // Installs above and activations inside `run_once` retire packages; hand them back
        // every loop (wait-free, allocation-free) so the four slots never overflow.
        hand_back_retired(&mut scheduler, &mut io);
        let more = scheduler.run_once(clock);
        hand_back_retired(&mut scheduler, &mut io);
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
            hand_back_returns(&mut scheduler, &mut io);
        }
    }
    hand_back_retired(&mut scheduler, &mut io);
    hand_back_returns(&mut scheduler, &mut io);
    (scheduler, io)
}

/// Moves command returns (replaced frame-bus readers) to Control without allocating; an item
/// that does not fit stays parked in the scheduler.
fn hand_back_returns(scheduler: &mut OutputScheduler, io: &mut OutputIo) {
    scheduler.drain_returns(|r| match io.cmd_returns.push(r) {
        Ok(()) => Ok(()),
        Err(rtrb::PushError::Full(r)) => Err(r),
    });
}

/// Moves retired packages to Control without allocating. A package that does not fit in the
/// ring stays parked in the scheduler and is retried on the next poll, so nothing (sockets,
/// buffers) is dropped on the Output thread (01 S3).
fn hand_back_retired(scheduler: &mut OutputScheduler, io: &mut OutputIo) {
    scheduler.drain_retired(|pkg| match io.retired.push(pkg) {
        Ok(()) => Ok(()),
        Err(rtrb::PushError::Full(pkg)) => Err(pkg),
    });
}
