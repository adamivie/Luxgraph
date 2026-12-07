//! The Graveyard (01 §7.6): retired epoch parts are never last-dropped on a real-time thread.
//!
//! Render pushes the swapped-out halves of a [`ShowSwap`] back through the retired ring;
//! Control forwards them (and superseded `Arc<CompiledShow>`s) here as [`Tomb`]s, and the
//! Graveyard thread drops them. The Output thread's retired packages (C30
//! `output_retired_ring`) can be handed over with [`Graveyard::watch_output_ring`], after
//! which the Graveyard drains that ring itself.
//!
//! GPU halves of retired epochs are dropped through [`retire_gpu`]: the Graveyard first waits
//! for the GPU to finish the frames that used them, so wgpu destroys their resources here and
//! never inside the Render thread's next submit (`GpuContext::retire`).
//!
//! State objects of removed nodes enter the [`GracePool`] (60 s, 256 MiB) so an undo within
//! the grace period revives them (C38): the Compiler asks [`Graveyard::revive`] for every
//! state it would otherwise build fresh. The pool sits behind a mutex shared by the Graveyard
//! and Compiler threads only — both non-real-time.

use std::any::Any;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use lux_core::rt::{ThreadClass, promote_current_thread};
use lux_graph::StateObj;
use lux_graph::state::StateKey;
use lux_output::{EncodedBuffers, OutputRtPackage};

use crate::render::Retired;
use crate::show::{CompiledShow, ShowSwap};

/// Bound of the tomb channel. Overflow drops on the (non-RT) caller.
const TOMB_CAPACITY: usize = 1024;

/// Poll period while output rings are watched (C30 is drained at this rate).
const RING_POLL: Duration = Duration::from_millis(10);

/// Idle wake-up period for grace-pool expiry.
const IDLE_POLL: Duration = Duration::from_secs(1);

/// Something to drop off the hot path.
#[derive(Debug)]
#[non_exhaustive]
pub enum Tomb {
    /// A superseded show.
    Show(Arc<CompiledShow>),
    /// A retired swap package (previous epoch's slots, runtimes, states, mixer). If Render
    /// applied it, its leftover state objects are parked in the grace pool.
    Swap(Box<ShowSwap>),
    /// Anything Render handed back through C2.
    Render(Retired),
    /// Replaced frame-bus buffers.
    Encoded(Box<[EncodedBuffers; 3]>),
    /// A retired output package (C30).
    OutputPackage(Box<OutputRtPackage>),
    /// Any other large value.
    Any(Box<dyn Any + Send>),
}

enum Msg {
    Bury(Tomb),
    WatchOutputRing(rtrb::Consumer<Box<OutputRtPackage>>),
}

/// Counters of the Graveyard thread (telemetry; relaxed).
#[derive(Debug, Default)]
pub struct GraveyardStats {
    /// Tombs dropped on the Graveyard thread.
    pub buried: AtomicU64,
    /// Tombs dropped on the caller because the channel was full or closed.
    pub dropped_on_caller: AtomicU64,
    /// State objects parked in the grace pool.
    pub parked: AtomicU64,
    /// State objects revived from the grace pool.
    pub revived: AtomicU64,
    /// State objects evicted (TTL or byte budget).
    pub expired: AtomicU64,
    /// Output packages drained from watched C30 rings.
    pub output_packages: AtomicU64,
}

#[derive(Debug)]
struct Shared {
    pool: Mutex<GracePool<StateObj>>,
    stats: GraveyardStats,
}

impl Shared {
    fn pool(&self) -> MutexGuard<'_, GracePool<StateObj>> {
        self.pool.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Sender handle (cheap to clone). Dropping a full / disconnected tomb falls back to dropping
/// it on the caller — callers are never real-time threads.
#[derive(Clone, Debug)]
pub struct Graveyard {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Msg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bury(t) => f.debug_tuple("Bury").field(t).finish(),
            Self::WatchOutputRing(_) => f.write_str("WatchOutputRing"),
        }
    }
}

impl Graveyard {
    /// Spawn the graveyard thread (`lux-graveyard`) with the default grace limits. The thread
    /// exits once every handle is dropped, after dropping everything still queued.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn() -> std::io::Result<(Self, JoinHandle<()>)> {
        Self::spawn_with(GraceConfig::default())
    }

    /// Spawn with explicit grace-pool limits.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn_with(config: GraceConfig) -> std::io::Result<(Self, JoinHandle<()>)> {
        let (tx, rx) = crossbeam_channel::bounded(TOMB_CAPACITY);
        let shared = Arc::new(Shared {
            pool: Mutex::new(GracePool::new(config)),
            stats: GraveyardStats::default(),
        });
        let worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("lux-graveyard".into())
            .spawn(move || {
                let _ = promote_current_thread(ThreadClass::Low, None);
                run(&rx, &worker);
            })?;
        Ok((Self { tx, shared }, handle))
    }

    /// Bury a tomb.
    pub fn bury(&self, tomb: Tomb) {
        match self.tx.try_send(Msg::Bury(tomb)) {
            Ok(()) => {}
            Err(TrySendError::Full(Msg::Bury(t)) | TrySendError::Disconnected(Msg::Bury(t))) => {
                self.shared
                    .stats
                    .dropped_on_caller
                    .fetch_add(1, Ordering::Relaxed);
                drop_tomb(t);
            }
            Err(TrySendError::Full(m) | TrySendError::Disconnected(m)) => drop(m),
        }
    }

    /// Hands a C30 consumer to the Graveyard, which then drains and drops retired output
    /// packages itself. Returns the consumer if the thread is gone.
    ///
    /// # Errors
    /// The consumer, if the Graveyard thread has stopped or its queue is full.
    pub fn watch_output_ring(
        &self,
        ring: rtrb::Consumer<Box<OutputRtPackage>>,
    ) -> Result<(), rtrb::Consumer<Box<OutputRtPackage>>> {
        match self.tx.try_send(Msg::WatchOutputRing(ring)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(m) | TrySendError::Disconnected(m)) => match m {
                Msg::WatchOutputRing(r) => Err(r),
                Msg::Bury(_) => Ok(()),
            },
        }
    }

    /// Takes the parked state of `key` out of the grace pool (undo of a node removal).
    #[must_use]
    pub fn revive(&self, key: &StateKey) -> Option<StateObj> {
        let obj = self.shared.pool().revive(GraceKey::of(key));
        if obj.is_some() {
            self.shared.stats.revived.fetch_add(1, Ordering::Relaxed);
        }
        obj
    }

    /// Whether a state for `key` is parked.
    #[must_use]
    pub fn is_parked(&self, key: &StateKey) -> bool {
        self.shared.pool().contains(GraceKey::of(key))
    }

    /// Bytes held by the grace pool.
    #[must_use]
    pub fn grace_bytes(&self) -> usize {
        self.shared.pool().bytes()
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> &GraveyardStats {
        &self.shared.stats
    }
}

fn run(rx: &Receiver<Msg>, shared: &Shared) {
    let mut rings: Vec<rtrb::Consumer<Box<OutputRtPackage>>> = Vec::new();
    loop {
        let timeout = if rings.is_empty() {
            IDLE_POLL
        } else {
            RING_POLL
        };
        match rx.recv_timeout(timeout) {
            Ok(msg) => handle(msg, shared, &mut rings),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        drain_rings(&mut rings, shared);
        let expired = shared.pool().expire(Instant::now());
        shared
            .stats
            .expired
            .fetch_add(expired.len() as u64, Ordering::Relaxed);
        drop(expired);
    }
    // Final drain: wait for the producers (abandoned rings) to have nothing left.
    drain_rings(&mut rings, shared);
}

fn handle(msg: Msg, shared: &Shared, rings: &mut Vec<rtrb::Consumer<Box<OutputRtPackage>>>) {
    match msg {
        Msg::WatchOutputRing(r) => rings.push(r),
        Msg::Bury(tomb) => {
            bury_now(tomb, shared);
            shared.stats.buried.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Drops a tomb on a non-real-time thread that has no grace pool (Control's fallback, a full
/// tomb channel): its GPU half is retired first ([`retire_gpu`]).
pub fn drop_tomb(mut tomb: Tomb) {
    retire_gpu(&mut tomb);
    drop(tomb);
}

/// Retires the GPU half a tomb carries (applied or not) with `GpuContext::retire`: waits for
/// the frames in flight, then drops it here. Blocking; never on Render.
pub fn retire_gpu(tomb: &mut Tomb) {
    let swap = match tomb {
        Tomb::Swap(swap) | Tomb::Render(Retired::Swap { swap, .. }) => swap,
        _ => return,
    };
    if let Some(gpu) = swap.gpu.take() {
        let ctx = Arc::clone(gpu.context());
        if !ctx.retire(gpu) && !ctx.is_lost() {
            tracing::warn!("retired GPU half dropped before the GPU went idle");
        }
    }
}

fn bury_now(mut tomb: Tomb, shared: &Shared) {
    retire_gpu(&mut tomb);
    match tomb {
        Tomb::Swap(swap) => park_leftovers(swap, shared),
        Tomb::Render(Retired::Swap { swap, old_show }) => {
            park_leftovers(swap, shared);
            drop(old_show);
        }
        other => drop(other),
    }
}

/// Parks the previous store's leftover state objects of an applied swap (their old keys are
/// `prev_state_keys`), then drops the rest of the package.
fn park_leftovers(mut swap: Box<ShowSwap>, shared: &Shared) {
    if swap.applied {
        let keys = Arc::clone(&swap.prev_state_keys);
        let leftovers = std::mem::take(&mut swap.new_states);
        let now = Instant::now();
        let mut evicted = Vec::new();
        {
            let mut pool = shared.pool();
            for (key, obj) in keys.iter().zip(leftovers.into_vec()) {
                let Some(obj) = obj else { continue };
                let bytes = state_bytes(&obj);
                evicted.extend(pool.park(GraceKey::of(key), obj, bytes, now));
                shared.stats.parked.fetch_add(1, Ordering::Relaxed);
            }
        }
        shared
            .stats
            .expired
            .fetch_add(evicted.len() as u64, Ordering::Relaxed);
        drop(evicted);
    }
    drop(swap);
}

fn drain_rings(rings: &mut Vec<rtrb::Consumer<Box<OutputRtPackage>>>, shared: &Shared) {
    rings.retain_mut(|r| {
        while let Ok(pkg) = r.pop() {
            drop(pkg);
            shared.stats.output_packages.fetch_add(1, Ordering::Relaxed);
        }
        !r.is_abandoned()
    });
}

/// Approximate heap size of a state object for the grace budget.
#[must_use]
pub fn state_bytes(obj: &StateObj) -> usize {
    match obj {
        StateObj::CpuBuf(b) => size_of_val(&**b),
        // Node-defined objects do not report their size; a nominal figure bounds the count.
        _ => 256,
    }
}

/// Key of a parked state object (02 `StateKey` hash).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GraceKey(pub u64);

impl GraceKey {
    /// Stable (process-wide) hash of a state key.
    #[must_use]
    pub fn of(key: &StateKey) -> Self {
        let mut h = std::hash::DefaultHasher::new();
        key.hash(&mut h);
        Self(h.finish())
    }
}

/// Grace-pool limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraceConfig {
    /// Retention (default 60 s).
    pub ttl: Duration,
    /// Byte budget (default 256 MiB); oldest evicted first.
    pub max_bytes: usize,
}

impl Default for GraceConfig {
    fn default() -> Self {
        Self {
            ttl: Duration::from_secs(60),
            max_bytes: 256 << 20,
        }
    }
}

/// State objects of removed nodes kept for revival. Lives on the Graveyard thread; its key set
/// is published to the Compiler over C38 (latest-wins snapshot) and the Compiler requests
/// re-injection over the reverse channel when an undo recreates a node (01 §7.6).
#[derive(Debug)]
pub struct GracePool<S> {
    entries: VecDeque<(GraceKey, Instant, usize, S)>,
    bytes: usize,
    config: GraceConfig,
}

impl<S> GracePool<S> {
    /// Empty pool.
    #[must_use]
    pub fn new(config: GraceConfig) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            config,
        }
    }

    /// Park a state object of `bytes` size; evicts oldest entries over budget (returned for
    /// burial). Re-parking a key replaces (and returns) the older object. An object larger
    /// than the whole budget is returned immediately.
    pub fn park(&mut self, key: GraceKey, state: S, bytes: usize, now: Instant) -> Vec<S> {
        let mut out = Vec::new();
        if let Some(old) = self.take(key) {
            out.push(old);
        }
        if bytes > self.config.max_bytes {
            out.push(state);
            return out;
        }
        while self.bytes + bytes > self.config.max_bytes {
            match self.entries.pop_front() {
                Some((_, _, b, s)) => {
                    self.bytes -= b;
                    out.push(s);
                }
                None => break,
            }
        }
        self.bytes += bytes;
        self.entries.push_back((key, now, bytes, state));
        out
    }

    /// Revive a parked state (undo of a node removal).
    pub fn revive(&mut self, key: GraceKey) -> Option<S> {
        self.take(key)
    }

    /// Whether `key` is parked.
    #[must_use]
    pub fn contains(&self, key: GraceKey) -> bool {
        self.entries.iter().any(|e| e.0 == key)
    }

    /// Parked keys, oldest first (the C38 key-set snapshot).
    #[must_use]
    pub fn keys(&self) -> Vec<GraceKey> {
        self.entries.iter().map(|e| e.0).collect()
    }

    /// Expire entries older than the TTL (returned for burial).
    pub fn expire(&mut self, now: Instant) -> Vec<S> {
        let mut out = Vec::new();
        while let Some((_, at, _, _)) = self.entries.front() {
            if now.saturating_duration_since(*at) < self.config.ttl {
                break;
            }
            if let Some((_, _, b, s)) = self.entries.pop_front() {
                self.bytes -= b;
                out.push(s);
            }
        }
        out
    }

    /// Bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Number of parked objects.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// No parked objects.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn take(&mut self, key: GraceKey) -> Option<S> {
        let i = self.entries.iter().position(|e| e.0 == key)?;
        let (_, _, b, s) = self.entries.remove(i)?;
        self.bytes -= b;
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(ttl_ms: u64, max: usize) -> GraceConfig {
        GraceConfig {
            ttl: Duration::from_millis(ttl_ms),
            max_bytes: max,
        }
    }

    #[test]
    fn park_revive_roundtrip() {
        let mut p = GracePool::new(cfg(1000, 100));
        let t = Instant::now();
        assert!(p.park(GraceKey(1), "a", 10, t).is_empty());
        assert!(p.park(GraceKey(2), "b", 10, t).is_empty());
        assert_eq!(p.bytes(), 20);
        assert_eq!(p.revive(GraceKey(1)), Some("a"));
        assert_eq!(p.revive(GraceKey(1)), None);
        assert_eq!(p.bytes(), 10);
    }

    #[test]
    fn budget_evicts_oldest_first() {
        let mut p = GracePool::new(cfg(1000, 25));
        let t = Instant::now();
        let _ = p.park(GraceKey(1), 1, 10, t);
        let _ = p.park(GraceKey(2), 2, 10, t);
        assert_eq!(p.park(GraceKey(3), 3, 10, t), vec![1]);
        assert_eq!(p.keys(), vec![GraceKey(2), GraceKey(3)]);
        assert_eq!(
            p.park(GraceKey(4), 4, 100, t),
            vec![4],
            "oversized is refused"
        );
        assert_eq!(p.park(GraceKey(2), 22, 5, t), vec![2], "re-park replaces");
        assert_eq!(p.bytes(), 15);
    }

    #[test]
    fn ttl_expires() {
        let mut p = GracePool::new(cfg(100, 1000));
        let t = Instant::now();
        let _ = p.park(GraceKey(1), 1, 1, t);
        let _ = p.park(GraceKey(2), 2, 1, t + Duration::from_millis(50));
        assert!(p.expire(t + Duration::from_millis(99)).is_empty());
        assert_eq!(p.expire(t + Duration::from_millis(100)), vec![1]);
        assert_eq!(p.expire(t + Duration::from_millis(150)), vec![2]);
        assert!(p.is_empty());
        assert_eq!(p.bytes(), 0);
    }

    struct DropProbe(Sender<Option<String>>);
    impl Drop for DropProbe {
        fn drop(&mut self) {
            let _ = self
                .0
                .send(std::thread::current().name().map(str::to_owned));
        }
    }

    #[test]
    fn tombs_are_dropped_on_the_graveyard_thread() {
        let (g, handle) = Graveyard::spawn().expect("spawn");
        let (tx, rx) = crossbeam_channel::unbounded();
        g.bury(Tomb::Any(Box::new(DropProbe(tx))));
        let name = rx.recv_timeout(Duration::from_secs(5)).expect("dropped");
        assert_eq!(name.as_deref(), Some("lux-graveyard"));
        drop(g);
        handle.join().expect("join");
    }
}
