//! Engine Worker pool (01 §25 / ERRATA E21 `WorkerPool` / `JobHandle`). Non-RT threads
//! (`ThreadClass::Worker`) used by the Compiler job for per-graph compiles and pipeline creation,
//! and later by media decode and AI. Jobs never touch Render state; results come back through
//! [`JobHandle::join`] on the Compiler thread.
//!
//! The pool is a fixed set of threads fed from one shared queue (`Mutex<VecDeque>` + `Condvar`;
//! Worker threads are not RT threads, so locks are fine here). Each job runs under
//! `catch_unwind`: a panicking job reports [`JobError::Panicked`] to its handle and the Worker
//! keeps serving. Dropping a [`JobHandle`] detaches the job (its result is discarded).
//! Dropping the [`WorkerPool`] lets queued jobs finish, then joins every Worker.
//!
//! Cancellation is cooperative: [`WorkerPool::spawn_cancellable`] hands the job a
//! [`CancelToken`]; a job that observes it returns early and its handle reports
//! [`JobError::Cancelled`].
//!
//! **Owner:** graph agent (first consumer).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;

use thiserror::Error;

/// A job failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum JobError {
    /// The job panicked (payload message if it was a string).
    #[error("worker job panicked: {0}")]
    Panicked(String),
    /// Cancelled (cooperative, compile cancel at 30 s), or the pool shut down before the job
    /// ran.
    #[error("worker job cancelled")]
    Cancelled,
}

/// Cooperative cancel flag shared between a job and its submitter.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// New, not cancelled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// True once cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Handle to a submitted job.
#[derive(Debug)]
pub struct JobHandle<T> {
    rx: mpsc::Receiver<Result<T, JobError>>,
    cancel: Option<CancelToken>,
}

impl<T: Send + 'static> JobHandle<T> {
    /// Block the calling (non-RT) thread until the job finishes.
    ///
    /// # Errors
    /// [`JobError`]: the job panicked, was cancelled, or the pool shut down before it ran.
    pub fn join(self) -> Result<T, JobError> {
        let r = self.rx.recv().unwrap_or(Err(JobError::Cancelled));
        match (&self.cancel, r) {
            (Some(c), Ok(_)) if c.is_cancelled() => Err(JobError::Cancelled),
            (_, r) => r,
        }
    }

    /// Non-blocking poll: `None` while the job is still queued or running.
    pub fn try_join(&self) -> Option<Result<T, JobError>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(JobError::Cancelled)),
        }
    }

    /// Requests cooperative cancellation (no effect on jobs spawned without a token).
    pub fn cancel(&self) {
        if let Some(c) = &self.cancel {
            c.cancel();
        }
    }
}

type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    shutdown: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

/// Fixed-size pool of Worker threads.
pub struct WorkerPool {
    threads: usize,
    shared: Arc<Shared>,
    handles: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for WorkerPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerPool")
            .field("threads", &self.threads)
            .finish_non_exhaustive()
    }
}

fn worker_loop(shared: &Shared) {
    loop {
        let job = {
            let mut q = shared.queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(j) = q.jobs.pop_front() {
                    break Some(j);
                }
                if q.shutdown {
                    break None;
                }
                q = shared
                    .ready
                    .wait(q)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        match job {
            // The job wrapper catches panics itself.
            Some(j) => j(),
            None => return,
        }
    }
}

impl WorkerPool {
    /// Spawn `threads` Workers (clamped to ≥ 1). A thread that cannot be spawned is skipped;
    /// if none can, jobs run inline on the submitting thread.
    #[must_use]
    pub fn new(threads: usize) -> Self {
        let threads = threads.max(1);
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
        });
        let handles = (0..threads)
            .filter_map(|i| {
                let s = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name(format!("lux-worker-{i}"))
                    .spawn(move || worker_loop(&s))
                    .ok()
            })
            .collect::<Vec<_>>();
        Self {
            threads: handles.len(),
            shared,
            handles,
        }
    }

    /// A pool sized for compile fan-out: available parallelism minus one (Render keeps a
    /// core), at least 1, at most 8.
    #[must_use]
    pub fn for_compile() -> Self {
        let n = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
        Self::new(n.saturating_sub(1).clamp(1, 8))
    }

    /// Worker count (0 when no thread could be spawned: jobs then run inline).
    #[must_use]
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Submit a job.
    pub fn spawn<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> JobHandle<T> {
        self.submit(job, None)
    }

    /// Submit a job that receives a [`CancelToken`] it should poll; [`JobHandle::cancel`]
    /// sets it.
    pub fn spawn_cancellable<T: Send + 'static>(
        &self,
        job: impl FnOnce(&CancelToken) -> T + Send + 'static,
    ) -> JobHandle<T> {
        let token = CancelToken::new();
        let t = token.clone();
        self.submit(move || job(&t), Some(token))
    }

    fn submit<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
        cancel: Option<CancelToken>,
    ) -> JobHandle<T> {
        let (tx, rx) = mpsc::sync_channel(1);
        let pre = cancel.clone();
        let wrapped: Job = Box::new(move || {
            let r = if pre.as_ref().is_some_and(CancelToken::is_cancelled) {
                Err(JobError::Cancelled)
            } else {
                catch_unwind(AssertUnwindSafe(job))
                    .map_err(|p| JobError::Panicked(panic_text(p.as_ref())))
            };
            // The handle may have been dropped (detached job): ignore.
            let _ = tx.send(r);
        });
        if self.handles.is_empty() {
            wrapped();
        } else {
            let mut q = self
                .shared
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            q.jobs.push_back(wrapped);
            drop(q);
            self.shared.ready.notify_one();
        }
        JobHandle { rx, cancel }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        {
            let mut q = self
                .shared
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            q.shutdown = true;
        }
        self.shared.ready.notify_all();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use super::*;

    #[test]
    fn runs_jobs_in_parallel_and_returns_results() {
        let pool = WorkerPool::new(4);
        assert_eq!(pool.threads(), 4);
        let handles: Vec<_> = (0..32u64).map(|i| pool.spawn(move || i * i)).collect();
        let sum: u64 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(sum, (0..32u64).map(|i| i * i).sum());
    }

    #[test]
    fn panics_are_reported_and_the_pool_survives() {
        let pool = WorkerPool::new(1);
        let h = pool.spawn(|| -> u32 { panic!("boom") });
        match h.join() {
            Err(JobError::Panicked(m)) => assert_eq!(m, "boom"),
            other => panic!("{other:?}"),
        }
        assert_eq!(pool.spawn(|| 7).join().unwrap(), 7);
    }

    #[test]
    fn cancellation_is_cooperative() {
        let pool = WorkerPool::new(1);
        let started = Arc::new(AtomicBool::new(false));
        let s = Arc::clone(&started);
        let h = pool.spawn_cancellable(move |c| {
            s.store(true, Ordering::Relaxed);
            let mut spins = 0u32;
            while !c.is_cancelled() && spins < 10_000 {
                std::thread::sleep(Duration::from_millis(1));
                spins += 1;
            }
            spins
        });
        while !started.load(Ordering::Relaxed) {
            std::thread::yield_now();
        }
        h.cancel();
        assert!(matches!(h.join(), Err(JobError::Cancelled)));
    }

    #[test]
    fn drop_drains_queue_and_detached_jobs_run() {
        let n = Arc::new(AtomicUsize::new(0));
        {
            let pool = WorkerPool::new(2);
            for _ in 0..16 {
                let n = Arc::clone(&n);
                drop(pool.spawn(move || {
                    n.fetch_add(1, Ordering::Relaxed);
                }));
            }
        }
        assert_eq!(n.load(Ordering::Relaxed), 16);
    }

    #[test]
    fn try_join_polls() {
        let pool = WorkerPool::new(1);
        let h = pool.spawn(|| 5);
        let v = loop {
            if let Some(r) = h.try_join() {
                break r.unwrap();
            }
            std::thread::yield_now();
        };
        assert_eq!(v, 5);
    }
}
