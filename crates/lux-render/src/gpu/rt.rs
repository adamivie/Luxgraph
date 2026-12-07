//! Real-time accounting of calls into wgpu (M1d-interfaces §9, "GPU allocation measurement").
//!
//! Render runs its tick inside an [`lux_core::rt::RtSection`]: any heap use is a violation. Our
//! GPU code (recorders, arena indexing, ring bookkeeping) obeys that rule. wgpu itself does not:
//! command encoders, pass objects, staging buffers and mapping callbacks are heap objects owned
//! by wgpu. Every call into wgpu from the Render path therefore goes through a [`DriverScope`],
//! which
//!
//! * suspends the RT check for the duration of the call (an audited [`RtUnchecked`]), and
//! * marks the thread as "inside the driver" so a measuring allocator can count those
//!   allocations **separately** ([`in_driver_scope`]).
//!
//! The pass criteria of the measurement are therefore: zero RT violations (our code), and a
//! bounded, non-growing number of driver allocations per frame (wgpu). The counting allocator
//! lives in the test binaries (`tests/gpu_alloc.rs`); this module only provides the thread-local
//! flag, which costs one TLS access.

use std::cell::Cell;
use std::marker::PhantomData;
use std::time::{Duration, Instant};

use lux_core::rt::RtUnchecked;

thread_local! {
    /// Nesting depth of [`DriverScope`]s on this thread.
    static DRIVER_DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Number of driver scopes entered on this thread (monotonic).
    static DRIVER_CALLS: Cell<u64> = const { Cell::new(0) };
    /// Wall time spent inside outermost driver scopes on this thread, in nanoseconds.
    static DRIVER_NANOS: Cell<u64> = const { Cell::new(0) };
}

/// RAII marker around a call into wgpu from RT code. `!Send`; nestable.
///
/// Entering suspends RT allocation checking for the scope (the allocations belong to wgpu, not
/// to our code) and sets the flag read by [`in_driver_scope`].
#[derive(Debug)]
#[must_use = "the driver scope ends when the guard is dropped"]
pub struct DriverScope {
    /// Entry time of an outermost scope (nested scopes do not time themselves).
    start: Option<Instant>,
    _unchecked: RtUnchecked,
    _not_send: PhantomData<*const ()>,
}

impl DriverScope {
    /// Enters a driver scope on the current thread.
    #[inline]
    pub fn enter() -> Self {
        let outermost = DRIVER_DEPTH
            .try_with(|d| {
                let depth = d.get();
                d.set(depth.saturating_add(1));
                depth == 0
            })
            .unwrap_or(false);
        let _ = DRIVER_CALLS.try_with(|c| c.set(c.get().wrapping_add(1)));
        Self {
            start: outermost.then(Instant::now),
            // RT-AUDIT: wgpu owns its command/pass/staging allocations; they are counted
            // separately through `in_driver_scope` (M1d-interfaces §9).
            _unchecked: RtUnchecked::enter(),
            _not_send: PhantomData,
        }
    }
}

impl Drop for DriverScope {
    #[inline]
    fn drop(&mut self) {
        let _ = DRIVER_DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
        if let Some(start) = self.start {
            let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            let _ = DRIVER_NANOS.try_with(|t| t.set(t.get().saturating_add(ns)));
        }
    }
}

/// True while the calling thread is inside at least one [`DriverScope`].
#[inline]
#[must_use]
pub fn in_driver_scope() -> bool {
    DRIVER_DEPTH.try_with(Cell::get).unwrap_or(0) > 0
}

/// Driver scopes entered by the calling thread since it started (diagnostics and tests).
#[must_use]
pub fn driver_calls() -> u64 {
    DRIVER_CALLS.try_with(Cell::get).unwrap_or(0)
}

/// Wall time the calling thread has spent inside driver scopes since it started. The
/// difference across a render tick separates driver time (wgpu, and driver locks such as a
/// software rasteriser serialising submission with shader compilation) from our own code.
#[must_use]
pub fn driver_time() -> Duration {
    Duration::from_nanos(DRIVER_NANOS.try_with(Cell::get).unwrap_or(0))
}

/// Runs `f` inside a [`DriverScope`].
#[inline]
pub fn driver<T>(f: impl FnOnce() -> T) -> T {
    let _scope = DriverScope::enter();
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lux_core::rt::RtSection;
    use lux_core::rt::alloc::in_rt_section;

    #[test]
    fn scope_suspends_rt_and_nests() {
        let _rt = RtSection::enter();
        assert!(in_rt_section());
        assert!(!in_driver_scope());
        let before = driver_calls();
        let t0 = driver_time();
        {
            let _a = DriverScope::enter();
            let spin = Instant::now();
            while spin.elapsed() < Duration::from_millis(2) {
                std::hint::spin_loop();
            }
            assert!(in_driver_scope());
            assert!(!in_rt_section());
            {
                let _b = DriverScope::enter();
                assert!(in_driver_scope());
            }
            assert!(in_driver_scope());
        }
        assert!(!in_driver_scope());
        assert!(in_rt_section());
        assert_eq!(driver_calls() - before, 2);
        assert!(driver_time() - t0 >= Duration::from_millis(2));
        assert_eq!(driver(|| 7), 7);
    }
}
