//! Allocation guard (01 §19.1).
//!
//! [`RtGuardAlloc`] wraps a [`GlobalAlloc`] (default [`System`]) and checks a thread-local
//! nesting depth on every allocation, reallocation and deallocation. While the current thread is
//! inside an [`RtSection`] (depth > 0) the call is counted as a *violation* and, under
//! [`ViolationPolicy::Abort`], the process aborts.
//!
//! Install it in a binary or an integration test:
//!
//! ```ignore
//! #[global_allocator]
//! static GLOBAL: lux_core::rt::RtGuardAlloc = lux_core::rt::RtGuardAlloc::system();
//! ```
//!
//! and wrap RT code:
//!
//! ```
//! use lux_core::rt::RtSection;
//! let s = RtSection::enter();
//! let x = 1 + 1; // no heap use here
//! assert_eq!(s.violations(), 0); // always 0 when the guard is not installed
//! # let _ = x;
//! ```
//!
//! When the guard is *not* the global allocator, sections still nest correctly but nothing is
//! counted; [`guard_is_installed`] tells tests which case they are in.
//!
//! Cost when installed: one TLS read per allocator call.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

thread_local! {
    /// RT section nesting depth of this thread.
    static RT_DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Violations observed on this thread (monotonic).
    static THREAD_VIOLATIONS: Cell<u64> = const { Cell::new(0) };
}

/// Process-wide violation count (all threads).
static VIOLATIONS: AtomicU64 = AtomicU64::new(0);
/// Set by the guard on its first call; proves it is the active global allocator.
static INSTALLED: AtomicBool = AtomicBool::new(false);
/// Current [`ViolationPolicy`] as `u8`.
static POLICY: AtomicU8 = AtomicU8::new(ViolationPolicy::Count as u8);

/// What the guard does on a violation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ViolationPolicy {
    /// Count only (default; release builds).
    Count = 0,
    /// Count, then abort the process (`LUX_RT_ABORT=1`; CI and debugging).
    Abort = 1,
    /// Count, and keep the backtrace of the first [`MAX_TRACES`] violations with the name of
    /// the thread (`LUX_RT_ABORT=trace`; tests). A violation that happens rarely (scheduling,
    /// first-time paths) then names its call site in the failing test's message instead of
    /// only a count. Capturing allocates; the section is suspended meanwhile, so it is not
    /// counted again.
    Trace = 2,
}

/// Backtraces kept under [`ViolationPolicy::Trace`].
pub const MAX_TRACES: usize = 8;

/// One violation kept under [`ViolationPolicy::Trace`].
#[derive(Debug)]
pub struct ViolationTrace {
    /// Name of the violating thread (`?` if unnamed).
    pub thread: String,
    /// Where it allocated, reallocated or freed.
    pub backtrace: std::backtrace::Backtrace,
}

static TRACES: Mutex<Vec<ViolationTrace>> = Mutex::new(Vec::new());

/// Sets the process-wide violation policy.
pub fn set_violation_policy(policy: ViolationPolicy) {
    POLICY.store(policy as u8, Ordering::Relaxed);
}

/// Current violation policy.
#[must_use]
pub fn violation_policy() -> ViolationPolicy {
    match POLICY.load(Ordering::Relaxed) {
        1 => ViolationPolicy::Abort,
        2 => ViolationPolicy::Trace,
        _ => ViolationPolicy::Count,
    }
}

/// Applies `LUX_RT_ABORT=1` (abort) or `LUX_RT_ABORT=trace` from the environment. Call once at
/// startup (it allocates).
pub fn configure_from_env() {
    match std::env::var_os("LUX_RT_ABORT") {
        Some(v) if v == "1" => set_violation_policy(ViolationPolicy::Abort),
        Some(v) if v == "trace" => set_violation_policy(ViolationPolicy::Trace),
        _ => {}
    }
}

/// Takes the violations kept under [`ViolationPolicy::Trace`] so far (oldest first), making
/// room for new ones.
pub fn take_violation_traces() -> Vec<ViolationTrace> {
    std::mem::take(
        &mut *TRACES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// Total violations recorded by all threads since process start.
#[must_use]
pub fn total_violations() -> u64 {
    VIOLATIONS.load(Ordering::Relaxed)
}

/// Violations recorded by the calling thread since it started.
#[must_use]
pub fn thread_violations() -> u64 {
    THREAD_VIOLATIONS.try_with(Cell::get).unwrap_or(0)
}

/// True while the calling thread is inside at least one [`RtSection`].
#[must_use]
pub fn in_rt_section() -> bool {
    RT_DEPTH.try_with(Cell::get).unwrap_or(0) > 0
}

/// True if [`RtGuardAlloc`] is the process's global allocator.
///
/// Performs (and frees) one small heap allocation outside any RT section to make sure the
/// guard has been exercised at least once.
#[must_use]
pub fn guard_is_installed() -> bool {
    let probe = std::hint::black_box(Box::new(0u8));
    drop(probe);
    INSTALLED.load(Ordering::Relaxed)
}

/// Global allocator wrapper that counts (or aborts on) heap use inside RT sections.
#[derive(Debug, Default)]
pub struct RtGuardAlloc<A = System> {
    inner: A,
}

impl RtGuardAlloc<System> {
    /// Guard around the system allocator (usable in a `static`).
    #[must_use]
    pub const fn system() -> Self {
        Self { inner: System }
    }
}

impl<A> RtGuardAlloc<A> {
    /// Guard around an arbitrary allocator (e.g. mimalloc).
    pub const fn new(inner: A) -> Self {
        Self { inner }
    }

    #[inline]
    fn check(&self) {
        if !INSTALLED.load(Ordering::Relaxed) {
            INSTALLED.store(true, Ordering::Relaxed);
        }
        // `try_with`: allocator calls can happen during TLS teardown; treat that as non-RT.
        if RT_DEPTH.try_with(Cell::get).unwrap_or(0) > 0 {
            on_violation();
        }
    }
}

#[cold]
#[inline(never)]
fn on_violation() {
    VIOLATIONS.fetch_add(1, Ordering::Relaxed);
    let _ = THREAD_VIOLATIONS.try_with(|c| c.set(c.get().wrapping_add(1)));
    match violation_policy() {
        // No formatting / allocation here: abort straight away.
        ViolationPolicy::Abort => std::process::abort(),
        ViolationPolicy::Trace => trace_violation(),
        ViolationPolicy::Count => {}
    }
}

/// Keeps a backtrace of this violation ([`ViolationPolicy::Trace`]). Runs inside the allocator
/// call, before the inner allocator: the RT section is suspended so the capture's own
/// allocations are not violations (nor recursive traces). Skipped while the thread panics
/// (the panic machinery may hold the backtrace lock).
#[cold]
#[inline(never)]
fn trace_violation() {
    if std::thread::panicking() {
        return;
    }
    // RT-AUDIT: diagnostic capture of a violation (Trace policy, tests); never in a release
    // configuration's default policy.
    let _unchecked = RtUnchecked::enter();
    // Never re-entered on this thread (the section is suspended), so this only waits for
    // another thread's capture.
    let mut traces = TRACES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if traces.len() >= MAX_TRACES {
        return;
    }
    let thread = std::thread::current().name().unwrap_or("?").to_owned();
    let backtrace = std::backtrace::Backtrace::force_capture();
    traces.push(ViolationTrace { thread, backtrace });
}

// SAFETY: every method forwards to `inner` with the caller's arguments unchanged; the guard only
// reads/writes thread-locals and atomics, which never allocate (const-initialised TLS without
// destructors), so the `GlobalAlloc` contract of `A` is preserved.
unsafe impl<A: GlobalAlloc> GlobalAlloc for RtGuardAlloc<A> {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.check();
        // SAFETY: forwarded verbatim; caller upholds `GlobalAlloc::alloc` requirements.
        unsafe { self.inner.alloc(layout) }
    }

    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        self.check();
        // SAFETY: forwarded verbatim; `ptr` was allocated by `inner` with `layout`.
        unsafe { self.inner.dealloc(ptr, layout) }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        self.check();
        // SAFETY: forwarded verbatim.
        unsafe { self.inner.alloc_zeroed(layout) }
    }

    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        self.check();
        // SAFETY: forwarded verbatim; caller upholds `GlobalAlloc::realloc` requirements.
        unsafe { self.inner.realloc(ptr, layout, new_size) }
    }
}

/// RAII marker for an RT region of the calling thread. Nestable; `!Send`.
#[derive(Debug)]
#[must_use = "the section ends when the guard is dropped"]
pub struct RtSection {
    start_violations: u64,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl RtSection {
    /// Enters an RT section on the current thread.
    pub fn enter() -> Self {
        let _ = RT_DEPTH.try_with(|d| d.set(d.get().saturating_add(1)));
        Self {
            start_violations: thread_violations(),
            _not_send: std::marker::PhantomData,
        }
    }

    /// Violations on this thread since this section was entered (0 if the guard is not
    /// installed).
    #[must_use]
    pub fn violations(&self) -> u64 {
        thread_violations().wrapping_sub(self.start_violations)
    }
}

impl Drop for RtSection {
    fn drop(&mut self) {
        let _ = RT_DEPTH.try_with(|d| d.set(d.get().saturating_sub(1)));
    }
}

/// Audited escape hatch: temporarily leaves all RT sections of this thread. Every use needs an
/// `// RT-AUDIT:` comment (grep-checked in CI, 01 §19.1).
#[derive(Debug)]
#[must_use = "the exemption ends when the guard is dropped"]
pub struct RtUnchecked {
    saved: u32,
    _not_send: std::marker::PhantomData<*const ()>,
}

impl RtUnchecked {
    /// Suspends RT checking on this thread until drop.
    pub fn enter() -> Self {
        let saved = RT_DEPTH.try_with(|d| d.replace(0)).unwrap_or(0);
        Self {
            saved,
            _not_send: std::marker::PhantomData,
        }
    }
}

impl Drop for RtUnchecked {
    fn drop(&mut self) {
        let saved = self.saved;
        let _ = RT_DEPTH.try_with(|d| d.set(d.get().saturating_add(saved)));
    }
}

/// Runs a block inside an [`RtSection`]: `rt_section!({ ... })`.
#[macro_export]
macro_rules! rt_section {
    ($body:block) => {{
        let _rt_section_guard = $crate::rt::RtSection::enter();
        $body
    }};
}

/// Runs a block with RT checking suspended (audited use only): `rt_unchecked!({ ... })`.
#[macro_export]
macro_rules! rt_unchecked {
    ($body:block) => {{
        let _rt_unchecked_guard = $crate::rt::RtUnchecked::enter();
        $body
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    // The unit-test binary does not install the guard (see tests/alloc_guard.rs for that), so
    // these tests cover the section bookkeeping only.

    #[test]
    fn sections_nest_and_unwind() {
        assert!(!in_rt_section());
        {
            let _a = RtSection::enter();
            assert!(in_rt_section());
            {
                let _b = RtSection::enter();
                let _u = RtUnchecked::enter();
                assert!(!in_rt_section());
            }
            assert!(in_rt_section());
        }
        assert!(!in_rt_section());
    }

    #[test]
    fn macro_returns_value() {
        let v = crate::rt_section!({ 40 + 2 });
        assert_eq!(v, 42);
        assert!(!in_rt_section());
    }

    #[test]
    fn policy_roundtrip() {
        assert_eq!(violation_policy(), ViolationPolicy::Count);
        set_violation_policy(ViolationPolicy::Count);
        assert_eq!(violation_policy(), ViolationPolicy::Count);
    }

    #[test]
    fn not_installed_in_unit_tests() {
        assert!(!guard_is_installed());
        let s = RtSection::enter();
        let v = std::hint::black_box(vec![1u8; 16]);
        drop(v);
        assert_eq!(s.violations(), 0);
    }
}
