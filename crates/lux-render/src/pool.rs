//! The dedicated render pool (01 §3.1: rayon pool, `ThreadClass::RtPool`).
//!
//! # Warm-up
//!
//! On platforms where `std::sync::{Mutex, Condvar}` are backed by pthread objects that need a
//! stable address (macOS and the other non-futex Unix targets), std allocates them lazily on
//! first use. rayon parks each idle worker on its own `Mutex` + `Condvar`, so the *first* time a
//! worker goes to sleep it makes two heap allocations on that worker's thread. If that first
//! sleep happens mid-frame (for example while the calling worker waits on a stolen `join`
//! half), the allocation lands inside an RT section. [`warm_pool`] forces every worker through
//! one sleep/wake cycle at build time, so those lazies are paid before any frame runs.

use lux_core::Clock as _;
use lux_core::rt::{ThreadClass, promote_current_thread};

/// Error building the pool.
#[derive(Debug, thiserror::Error)]
#[error("cannot build render pool: {0}")]
pub struct PoolError(#[from] rayon::ThreadPoolBuildError);

/// Builds the render pool with `threads` workers (0 = available parallelism − 2, min 1), each
/// promoted to `RtPool` on start, then [warms](warm_pool) it.
///
/// # Errors
/// [`PoolError`] if the OS refuses to spawn threads.
pub fn build_render_pool(threads: usize) -> Result<rayon::ThreadPool, PoolError> {
    let n = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |p| p.get().saturating_sub(2).max(1))
    } else {
        threads
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .thread_name(|i| format!("lux-render-{i}"))
        .start_handler(|_| {
            let _ = promote_current_thread(ThreadClass::RtPool, None);
        })
        .build()?;
    warm_pool(&pool);
    Ok(pool)
}

/// How long [`warm_pool`] lets idle workers settle into rayon's sleep state each round. rayon
/// spins for a few dozen yields before parking, which takes microseconds; this leaves ample
/// slack for loaded CI machines.
const SETTLE_NS: u64 = 25_000_000;

/// Rounds of broadcast → settle in [`warm_pool`].
const WARM_ROUNDS: usize = 3;

/// Drives every worker of `pool` through at least one park/unpark cycle so per-worker lazily
/// initialised synchronisation objects (see the module docs) are allocated now, outside any RT
/// section. Call once after building any pool that will run RT work, from a non-RT thread.
/// Blocks for roughly `WARM_ROUNDS × 25 ms`. Harmless on platforms without the lazy init.
pub fn warm_pool(pool: &rayon::ThreadPool) {
    let clock = lux_core::SystemClock::new();
    for _ in 0..WARM_ROUNDS {
        // Runs a job on every worker (waking any that are parked) and waits for all of them;
        // afterwards each worker finds no work and parks on its own mutex + condvar.
        pool.broadcast(|_| ());
        // Setup-time wait through the engine's sanctioned sleep primitive (01 §4.4); a zero
        // spin window makes it a plain OS sleep, since precision does not matter here.
        let deadline = lux_core::MonoNs(clock.now().0.saturating_add(SETTLE_NS));
        lux_core::sleep_until(&clock, deadline, std::time::Duration::ZERO);
    }
    // Calling `install` from outside the pool also uses a lazily created thread-local latch on
    // the calling thread; touching it here keeps the caller's first real frame clean too.
    pool.install(|| ());
}
