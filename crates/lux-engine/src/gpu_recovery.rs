//! GPU device re-creation after a loss (01 §8.4, ERRATA E9; M1c-B1 §7.2 "Re-init").
//!
//! When the device is lost, Render holds the last good frame and Control recompiles the show
//! for the CPU ([`crate::gpu_backend::BackendState::poll_lost`]). [`GpuRecovery`] then tries
//! to bring the GPU back without an operator: a worker thread (`lux-gpu-recover`, never RT)
//! creates a fresh device after each delay of [`RecoveryPolicy::delays`] (1 s, 5 s, 30 s by
//! default: three attempts with backoff). The worker waits on a `Condvar` with a timeout, not
//! `sleep`, so dropping the [`GpuRecovery`] (shutdown) or an operator retry stops it at once.
//! The first device that initialises is handed to Control ([`GpuRecovery::poll`]), which
//! installs it as the backend and recompiles the show for it. Shaders suspected of losing the
//! device (`crate::shader_guard`) stay left out of that build until re-enabled.
//!
//! Bounds:
//! * at most `delays.len()` attempts per loss; when they all fail, the engine stays on the CPU
//!   until an operator retry ([`GpuRecovery::retry_now`], one immediate attempt);
//! * a device lost again within [`RecoveryPolicy::flap_window`] of its re-creation counts as a
//!   flap; after [`RecoveryPolicy::max_flaps`] consecutive flaps automatic recovery stops (a
//!   flapping driver must not make the show flap between backends), until an operator retry.
//!   A loss after a stable period starts over.
//!
//! Real-time rules: nothing here runs on Render or Output. Device creation blocks the worker
//! thread only; the swap to the GPU epoch is the ordinary, preallocated install path.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use lux_render::gpu::{GpuContext, GpuOptions};

/// When and how often the engine re-creates a lost GPU device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryPolicy {
    /// Delay before each attempt after a loss (the number of attempts is the length; empty
    /// disables automatic recovery).
    pub delays: Vec<Duration>,
    /// A loss this soon after a re-creation counts as a flap.
    pub flap_window: Duration,
    /// Consecutive flaps after which automatic recovery stops (operator retry only).
    pub max_flaps: u32,
}

impl Default for RecoveryPolicy {
    /// 1 s / 5 s / 30 s (M1c-B1 §7.2), flaps within 60 s, stop after 2 consecutive flaps.
    fn default() -> Self {
        Self {
            delays: vec![
                Duration::from_secs(1),
                Duration::from_secs(5),
                Duration::from_secs(30),
            ],
            flap_window: Duration::from_secs(60),
            max_flaps: 2,
        }
    }
}

/// What the recovery worker reports.
#[derive(Debug)]
pub enum RecoveryEvent<T> {
    /// A device was created at attempt `attempt` (1-based).
    Recovered {
        /// The new device.
        device: T,
        /// Attempt number.
        attempt: u32,
    },
    /// Every attempt failed.
    Exhausted {
        /// Attempts made.
        attempts: u32,
        /// Error of the last attempt.
        last_error: String,
    },
}

/// Stop flag shared with the worker (the `Condvar` wakes it early).
#[derive(Debug, Default)]
struct Stop {
    stopped: Mutex<bool>,
    wake: Condvar,
}

impl Stop {
    /// Waits until `deadline` or a stop; `true` if stopped.
    fn wait_until(&self, deadline: Instant) -> bool {
        let mut stopped = self.stopped.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if *stopped {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            stopped = match self.wake.wait_timeout(stopped, deadline - now) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }

    fn stop(&self) {
        *self.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.wake.notify_all();
    }

    fn is_stopped(&self) -> bool {
        *self.stopped.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A worker thread making bounded attempts with backoff (generic over what it creates, so the
/// schedule is testable without a GPU). Dropping it stops and joins the thread.
#[derive(Debug)]
pub struct RecoveryWorker<T> {
    stop: Arc<Stop>,
    events: Receiver<RecoveryEvent<T>>,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> RecoveryWorker<T> {
    /// Spawns `lux-gpu-recover`: for each of `delays`, waits that long, then calls
    /// `attempt(k)` (k 1-based); the first `Ok` is reported and ends the worker, and when all
    /// fail [`RecoveryEvent::Exhausted`] is reported.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn(
        delays: Vec<Duration>,
        mut attempt: impl FnMut(u32) -> Result<T, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(Stop::default());
        let (tx, events) = crossbeam_channel::bounded(1);
        let worker_stop = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("lux-gpu-recover".into())
            .spawn(move || {
                let mut last_error = String::from("no attempt made");
                let mut made = 0u32;
                for delay in delays {
                    if worker_stop.wait_until(Instant::now() + delay) {
                        return;
                    }
                    made += 1;
                    match attempt(made) {
                        Ok(device) => {
                            if !worker_stop.is_stopped() {
                                let _ = tx.send(RecoveryEvent::Recovered {
                                    device,
                                    attempt: made,
                                });
                            }
                            return;
                        }
                        Err(e) => {
                            tracing::warn!(attempt = made, error = %e, "GPU re-creation failed");
                            last_error = e;
                        }
                    }
                }
                let _ = tx.send(RecoveryEvent::Exhausted {
                    attempts: made,
                    last_error,
                });
            })?;
        Ok(Self {
            stop,
            events,
            thread: Some(thread),
        })
    }

    /// The worker's report, once (non-blocking).
    #[must_use]
    pub fn poll(&self) -> Option<RecoveryEvent<T>> {
        // Empty (still working) and disconnected (finished, report taken) both mean "nothing".
        self.events.try_recv().ok()
    }
}

impl<T> Drop for RecoveryWorker<T> {
    fn drop(&mut self) {
        self.stop.stop();
        if let Some(t) = self.thread.take() {
            // A device creation in progress finishes first (bounded by the driver).
            let _ = t.join();
        }
    }
}

/// Creates a device; injectable for tests (`Err` carries the reason).
pub type DeviceFactory = Arc<dyn Fn(&GpuOptions) -> Result<Arc<GpuContext>, String> + Send + Sync>;

/// The default [`DeviceFactory`]: [`GpuContext::new`].
#[must_use]
pub fn default_factory() -> DeviceFactory {
    Arc::new(|opts: &GpuOptions| GpuContext::new(opts).map_err(|e| e.to_string()))
}

/// Where automatic recovery stands (`engine.status` reason text, tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryState {
    /// Nothing to do (GPU live, never lost, or GPU disabled).
    Idle,
    /// The worker is waiting for or running an attempt.
    Retrying {
        /// Attempts scheduled.
        attempts: u32,
    },
    /// Every attempt failed; operator retry only.
    Exhausted {
        /// Why the last attempt failed.
        reason: String,
    },
    /// The device flapped; automatic recovery stopped (operator retry only).
    Flapping {
        /// Consecutive flaps.
        flaps: u32,
    },
}

/// Control-side driver of GPU re-creation (see the module docs).
pub struct GpuRecovery {
    policy: RecoveryPolicy,
    /// Options the startup device was created with; `None` (GPU disabled): never recover.
    opts: Option<GpuOptions>,
    factory: DeviceFactory,
    worker: Option<RecoveryWorker<Arc<GpuContext>>>,
    state: RecoveryState,
    recovered_at: Option<Instant>,
    flaps: u32,
    /// Devices re-created since start (automatic and operator).
    recoveries: u64,
}

impl std::fmt::Debug for GpuRecovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuRecovery")
            .field("policy", &self.policy)
            .field("enabled", &self.opts.is_some())
            .field("state", &self.state)
            .field("flaps", &self.flaps)
            .field("recoveries", &self.recoveries)
            .finish_non_exhaustive()
    }
}

impl GpuRecovery {
    /// Recovery for an engine whose device was created with `opts` (`None`: the GPU is
    /// disabled, nothing is ever re-created).
    #[must_use]
    pub fn new(policy: RecoveryPolicy, opts: Option<GpuOptions>) -> Self {
        Self {
            policy,
            opts,
            factory: default_factory(),
            worker: None,
            state: RecoveryState::Idle,
            recovered_at: None,
            flaps: 0,
            recoveries: 0,
        }
    }

    /// Replaces the device factory (tests inject failures).
    pub fn set_factory(&mut self, factory: DeviceFactory) {
        self.factory = factory;
    }

    /// The device was lost at `now`: schedules the automatic attempts unless the device is
    /// flapping or recovery is disabled.
    pub fn on_lost(&mut self, now: Instant) {
        if self.opts.is_none() {
            return;
        }
        let flap = self
            .recovered_at
            .is_some_and(|at| now.saturating_duration_since(at) < self.policy.flap_window);
        self.flaps = if flap { self.flaps + 1 } else { 0 };
        if self.flaps > self.policy.max_flaps {
            tracing::error!(
                flaps = self.flaps,
                "the GPU device was lost again shortly after each re-creation; automatic \
                 recovery stopped (operator retry re-enables it)"
            );
            self.worker = None;
            self.state = RecoveryState::Flapping { flaps: self.flaps };
            return;
        }
        let delays = self.policy.delays.clone();
        self.start(delays);
    }

    /// Operator retry: one immediate attempt (clears an exhausted or flapping state). Returns
    /// `false` when the GPU is disabled for this engine.
    pub fn retry_now(&mut self) -> bool {
        if self.opts.is_none() {
            return false;
        }
        self.flaps = 0;
        self.start(vec![Duration::ZERO]);
        true
    }

    fn start(&mut self, delays: Vec<Duration>) {
        // Stop a running worker first (joins it).
        self.worker = None;
        let Some(opts) = self.opts.clone() else {
            return;
        };
        if delays.is_empty() {
            self.state = RecoveryState::Exhausted {
                reason: "automatic recovery is disabled".to_owned(),
            };
            return;
        }
        let attempts = u32::try_from(delays.len()).unwrap_or(u32::MAX);
        let factory = Arc::clone(&self.factory);
        match RecoveryWorker::spawn(delays, move |_| factory(&opts)) {
            Ok(w) => {
                tracing::info!(attempts, "re-creating the GPU device in the background");
                self.worker = Some(w);
                self.state = RecoveryState::Retrying { attempts };
            }
            Err(e) => {
                tracing::error!(error = %e, "GPU recovery worker could not start");
                self.state = RecoveryState::Exhausted {
                    reason: format!("recovery worker could not start: {e}"),
                };
            }
        }
    }

    /// The worker's result, once (Control loop; non-blocking): `Ok(device)` when a device was
    /// re-created, `Err(last error)` when every scheduled attempt failed (also in
    /// [`Self::state`]).
    pub fn poll(&mut self, now: Instant) -> Option<Result<Arc<GpuContext>, String>> {
        let ev = self.worker.as_ref()?.poll()?;
        self.worker = None;
        match ev {
            RecoveryEvent::Recovered { device, attempt } => {
                tracing::warn!(
                    attempt,
                    adapter = %device.describe(),
                    "GPU device re-created; returning to the GPU backend"
                );
                self.recovered_at = Some(now);
                self.recoveries += 1;
                self.state = RecoveryState::Idle;
                Some(Ok(device))
            }
            RecoveryEvent::Exhausted {
                attempts,
                last_error,
            } => {
                tracing::error!(
                    attempts,
                    error = %last_error,
                    "GPU re-creation failed; staying on the CPU (operator retry: engine.gpu_retry)"
                );
                self.state = RecoveryState::Exhausted {
                    reason: last_error.clone(),
                };
                Some(Err(last_error))
            }
        }
    }

    /// Where recovery stands.
    #[must_use]
    pub fn state(&self) -> &RecoveryState {
        &self.state
    }

    /// Devices re-created since start.
    #[must_use]
    pub fn recoveries(&self) -> u64 {
        self.recoveries
    }

    /// `true` while attempts are scheduled.
    #[must_use]
    pub fn is_retrying(&self) -> bool {
        self.worker.is_some()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn wait<T: Send + 'static>(w: &RecoveryWorker<T>) -> RecoveryEvent<T> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ev) = w.poll() {
                return ev;
            }
            assert!(Instant::now() < deadline, "worker never reported");
            std::thread::yield_now();
        }
    }

    #[test]
    fn attempts_are_bounded_and_spaced_by_the_delays() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        let start = Instant::now();
        let delays = vec![
            Duration::from_millis(20),
            Duration::from_millis(40),
            Duration::from_millis(60),
        ];
        let w = RecoveryWorker::<u32>::spawn(delays, move |k| {
            seen.lock().unwrap().push((k, start.elapsed()));
            Err(format!("no device ({k})"))
        })
        .unwrap();
        match wait(&w) {
            RecoveryEvent::Exhausted {
                attempts,
                last_error,
            } => {
                assert_eq!(attempts, 3);
                assert_eq!(last_error, "no device (3)");
            }
            RecoveryEvent::Recovered { .. } => panic!("nothing can be created"),
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3, "exactly one attempt per delay");
        // Backoff: attempt k comes after the sum of the first k delays.
        let mut due = Duration::ZERO;
        for ((k, at), d) in calls.iter().zip([20u64, 40, 60]) {
            due += Duration::from_millis(d);
            assert!(*at >= due, "attempt {k} at {at:?}, due {due:?}");
        }
    }

    #[test]
    fn the_first_success_ends_the_worker() {
        let n = Arc::new(AtomicU32::new(0));
        let c = Arc::clone(&n);
        let w = RecoveryWorker::spawn(vec![Duration::ZERO; 5], move |k| {
            c.fetch_add(1, Ordering::Relaxed);
            if k < 2 {
                Err("busy".to_owned())
            } else {
                Ok(k * 10)
            }
        })
        .unwrap();
        match wait(&w) {
            RecoveryEvent::Recovered { device, attempt } => {
                assert_eq!((device, attempt), (20, 2));
            }
            RecoveryEvent::Exhausted { .. } => panic!("attempt 2 succeeds"),
        }
        drop(w);
        assert_eq!(n.load(Ordering::Relaxed), 2, "no attempt after the success");
    }

    #[test]
    fn dropping_the_worker_stops_a_long_wait_at_once() {
        let n = Arc::new(AtomicU32::new(0));
        let c = Arc::clone(&n);
        let w = RecoveryWorker::<u32>::spawn(vec![Duration::from_secs(3600)], move |_| {
            c.fetch_add(1, Ordering::Relaxed);
            Err("unreachable".to_owned())
        })
        .unwrap();
        let t = Instant::now();
        drop(w);
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the Condvar wait was not woken"
        );
        assert_eq!(n.load(Ordering::Relaxed), 0);
    }

    fn failing() -> DeviceFactory {
        Arc::new(|_: &GpuOptions| Err("adapter gone".to_owned()))
    }

    fn poll_until_settled(r: &mut GpuRecovery) -> Option<Result<Arc<GpuContext>, String>> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while r.is_retrying() {
            if let Some(d) = r.poll(Instant::now()) {
                return Some(d);
            }
            assert!(Instant::now() < deadline, "recovery never settled");
            std::thread::yield_now();
        }
        None
    }

    #[test]
    fn exhausted_recovery_waits_for_the_operator() {
        let policy = RecoveryPolicy {
            delays: vec![Duration::from_millis(1); 3],
            ..RecoveryPolicy::default()
        };
        let mut r = GpuRecovery::new(policy, Some(GpuOptions::default()));
        r.set_factory(failing());
        r.on_lost(Instant::now());
        assert_eq!(r.state(), &RecoveryState::Retrying { attempts: 3 });
        assert_eq!(
            poll_until_settled(&mut r).map(|r| r.map(|_| ())),
            Some(Err("adapter gone".to_owned()))
        );
        assert_eq!(
            r.state(),
            &RecoveryState::Exhausted {
                reason: "adapter gone".into()
            }
        );
        // The operator retry makes one immediate attempt.
        assert!(r.retry_now());
        assert_eq!(r.state(), &RecoveryState::Retrying { attempts: 1 });
        assert!(matches!(poll_until_settled(&mut r), Some(Err(_))));
        assert_eq!(r.recoveries(), 0);
    }

    #[test]
    fn disabled_gpu_never_recovers() {
        let mut r = GpuRecovery::new(RecoveryPolicy::default(), None);
        r.on_lost(Instant::now());
        assert!(!r.is_retrying());
        assert!(!r.retry_now());
        assert_eq!(r.state(), &RecoveryState::Idle);
    }

    #[test]
    fn a_flapping_device_stops_automatic_recovery() {
        let policy = RecoveryPolicy {
            delays: vec![Duration::from_secs(3600)],
            flap_window: Duration::from_secs(60),
            max_flaps: 2,
        };
        let mut r = GpuRecovery::new(policy, Some(GpuOptions::default()));
        r.set_factory(failing());
        let t0 = Instant::now();
        // Pretend each loss follows a re-creation 1 s earlier.
        for k in 0..3u32 {
            r.recovered_at = Some(t0 + Duration::from_secs(u64::from(k) * 10));
            r.on_lost(t0 + Duration::from_secs(u64::from(k) * 10 + 1));
            if k < 2 {
                assert!(r.is_retrying(), "flap {k} is still retried");
            }
        }
        assert_eq!(r.state(), &RecoveryState::Flapping { flaps: 3 });
        assert!(!r.is_retrying());
        // A loss long after the last re-creation starts over.
        r.on_lost(t0 + Duration::from_secs(3600));
        assert!(r.is_retrying());
        assert_eq!(r.state(), &RecoveryState::Retrying { attempts: 1 });
    }
}
