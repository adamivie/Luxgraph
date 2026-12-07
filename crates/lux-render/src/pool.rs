//! The dedicated render pool (01 §3.1: rayon pool, `ThreadClass::RtPool`).

use lux_core::rt::{ThreadClass, promote_current_thread};

/// Error building the pool.
#[derive(Debug, thiserror::Error)]
#[error("cannot build render pool: {0}")]
pub struct PoolError(#[from] rayon::ThreadPoolBuildError);

/// Builds the render pool with `threads` workers (0 = available parallelism − 2, min 1), each
/// promoted to `RtPool` on start.
///
/// # Errors
/// [`PoolError`] if the OS refuses to spawn threads.
pub fn build_render_pool(threads: usize) -> Result<rayon::ThreadPool, PoolError> {
    let n = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |p| p.get().saturating_sub(2).max(1))
    } else {
        threads
    };
    Ok(rayon::ThreadPoolBuilder::new()
        .num_threads(n)
        .thread_name(|i| format!("lux-render-{i}"))
        .start_handler(|_| {
            let _ = promote_current_thread(ThreadClass::RtPool, None);
        })
        .build()?)
}
