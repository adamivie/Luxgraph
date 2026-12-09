//! Submit thread (01 §8.4): a pipelined Render tick hands its finished command buffer to a
//! per-device thread that calls `queue.submit` and polls the device, so Render never waits in
//! the driver for a submission or a poll.
//!
//! On the macOS runner's paravirtual Metal device `queue.submit` itself sometimes takes
//! 10–18 ms (single ticks, even at 812 pixels, with the GPU idle), and the non-blocking poll up
//! to 17 ms: a Render tick that submits inline then misses its deadline. With the handoff,
//! such a stall delays only the submission; Render keeps its period and, while the previous
//! handoff has not reached the driver, records nothing ([`Submitter::busy`]: the tick is
//! `GPU_BEHIND` and presents the held frame, as for backpressure).
//!
//! Ordering: `Queue::write_buffer*` lands before the *next* submit on the queue. A tick that
//! starts while its predecessor's command buffer still waits here must therefore not write to
//! the queue (its writes would execute before the earlier command buffer); the caller checks
//! [`Submitter::busy`] at the start of the tick. Once the handoff is submitted, the tick's
//! writes and its command buffer go out in order.
//!
//! The thread also runs the map callbacks of finished work (readback and upload rings): it
//! polls while submissions are in flight, at most every [`POLL_INTERVAL`].
//!
//! Render's side ([`Submitter::busy`], [`Submitter::submit`]) is lock- and allocation-free:
//! a bounded channel send and atomics.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use super::rt::driver;

/// Monotonic nanoseconds since the first call in this process (completion-timeline
/// diagnostics: submit, GPU done, map callback, observed). Never 0.
#[must_use]
pub fn mono_ns() -> u64 {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let base = *BASE.get_or_init(Instant::now);
    u64::try_from(base.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .max(1)
}

/// Where the submit thread stamps [`mono_ns`] when a handed-over command buffer's work is
/// done (`on_submitted_work_done`): slot `.1` of `.0`.
pub type DoneStamp = (Arc<[AtomicU64]>, usize);

/// A handed-over command buffer and where to stamp its completion.
type Job = (wgpu::CommandBuffer, Option<DoneStamp>);

/// Command buffers that may wait for the thread (more than any readback ring is deep: the
/// backpressure check bounds the frames in flight before this does).
pub const SUBMIT_QUEUE: usize = 8;

/// How often the thread polls the device while submissions are in flight.
pub const POLL_INTERVAL: Duration = Duration::from_millis(1);

/// Submit-thread counters (diagnostics).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SubmitStats {
    /// Command buffers submitted by the thread.
    pub submitted: u64,
    /// Submits that took longer than 4 ms in the driver.
    pub slow: u64,
    /// Longest submit, ns.
    pub max_submit_ns: u64,
    /// Longest poll, ns.
    pub max_poll_ns: u64,
}

#[derive(Debug, Default)]
struct Shared {
    /// Handed over, not yet returned from `queue.submit`.
    queued: AtomicU32,
    /// Submitted, completion callback not yet run.
    in_flight: Arc<AtomicU32>,
    submitted: AtomicU64,
    slow: AtomicU64,
    max_submit_ns: AtomicU64,
    max_poll_ns: AtomicU64,
    stop: AtomicBool,
}

/// The per-device submit thread (see the module docs). Shared through
/// [`super::GpuContext::submitter`]; stopped and joined when dropped.
#[derive(Debug)]
pub struct Submitter {
    tx: Option<SyncSender<Job>>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Submitter {
    /// Spawns the thread for `device` / `queue` (compile side).
    ///
    /// # Errors
    /// The thread could not be spawned.
    pub fn spawn(device: wgpu::Device, queue: wgpu::Queue) -> std::io::Result<Self> {
        let (tx, rx) = sync_channel(SUBMIT_QUEUE);
        let shared = Arc::new(Shared::default());
        let s = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("lux-gpu-submit".to_owned())
            .spawn(move || run(&device, &queue, &rx, &s))?;
        Ok(Self {
            tx: Some(tx),
            shared,
            thread: Some(thread),
        })
    }

    /// An earlier handoff has not been submitted yet: the caller must not write to the queue
    /// or hand over another command buffer this tick.
    #[must_use]
    pub fn busy(&self) -> bool {
        self.shared.queued.load(Ordering::Acquire) > 0
    }

    /// Hands `cb` to the thread. `Err(cb)` if the thread cannot take it (stopped, or
    /// [`SUBMIT_QUEUE`] buffers waiting): the caller submits it itself.
    ///
    /// # Errors
    /// See above.
    pub fn submit(
        &self,
        cb: wgpu::CommandBuffer,
        done: Option<DoneStamp>,
    ) -> Result<(), wgpu::CommandBuffer> {
        let Some(tx) = self.tx.as_ref() else {
            return Err(cb);
        };
        self.shared.queued.fetch_add(1, Ordering::AcqRel);
        match tx.try_send((cb, done)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full((cb, _)) | TrySendError::Disconnected((cb, _))) => {
                self.shared.queued.fetch_sub(1, Ordering::AcqRel);
                Err(cb)
            }
        }
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> SubmitStats {
        let s = &self.shared;
        SubmitStats {
            submitted: s.submitted.load(Ordering::Relaxed),
            slow: s.slow.load(Ordering::Relaxed),
            max_submit_ns: s.max_submit_ns.load(Ordering::Relaxed),
            max_poll_ns: s.max_poll_ns.load(Ordering::Relaxed),
        }
    }
}

impl Drop for Submitter {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        drop(self.tx.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn elapsed_ns(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

fn run(device: &wgpu::Device, queue: &wgpu::Queue, rx: &Receiver<Job>, s: &Shared) {
    let poll = || {
        let t = Instant::now();
        // Runs map callbacks; errors mean the device is lost (its callback reports that).
        let _ = driver(|| device.poll(wgpu::PollType::Poll));
        s.max_poll_ns.fetch_max(elapsed_ns(t), Ordering::Relaxed);
    };
    loop {
        let got = if s.in_flight.load(Ordering::Acquire) > 0 {
            rx.recv_timeout(POLL_INTERVAL)
        } else {
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match got {
            Ok((cb, done)) => {
                let t = Instant::now();
                s.in_flight.fetch_add(1, Ordering::AcqRel);
                let in_flight = Arc::clone(&s.in_flight);
                driver(|| {
                    queue.submit(Some(cb));
                    queue.on_submitted_work_done(move || {
                        if let Some((slots, i)) = &done
                            && let Some(slot) = slots.get(*i)
                        {
                            slot.store(mono_ns(), Ordering::Release);
                        }
                        in_flight.fetch_sub(1, Ordering::AcqRel);
                    });
                });
                let ns = elapsed_ns(t);
                s.queued.fetch_sub(1, Ordering::AcqRel);
                s.submitted.fetch_add(1, Ordering::Relaxed);
                if ns > 4_000_000 {
                    s.slow.fetch_add(1, Ordering::Relaxed);
                }
                s.max_submit_ns.fetch_max(ns, Ordering::Relaxed);
                poll();
            }
            Err(RecvTimeoutError::Timeout) => poll(),
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if s.stop.load(Ordering::Acquire) {
            break;
        }
    }
}
