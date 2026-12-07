//! Clocks, the hybrid sleep primitive and absolute-grid frame pacing (01 §4.1–§4.4).
//!
//! * [`SystemClock`] — production clock. All instances share one process-wide origin, so every
//!   `MonoNs` in the process is comparable. Linux reads `CLOCK_MONOTONIC` directly (and sleeps
//!   with absolute `clock_nanosleep`); other platforms use `std::time::Instant`.
//! * [`VirtualClock`] — explicit, deterministic time for tests and offline rendering.
//! * [`sleep_until`] — OS sleep until `deadline − spin_window`, then spin (yielding every 50 µs)
//!   until the deadline. Never returns before the deadline as observed by the clock.
//! * [`FrameGrid`] / [`GridPacer`] — tick `k` is scheduled at `T0 + k·P`, computed exactly with
//!   integer arithmetic (no accumulated drift even after 10⁶ ticks at 60 Hz, where
//!   P = 16 666 666.67 ns), with late-frame resync that skips instead of bursting.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use crate::time::{DeltaNs, FrameIndex, MonoNs};

/// Default spin window of [`sleep_until`] (01 §4.4).
pub const DEFAULT_SPIN_WINDOW: Duration = Duration::from_micros(300);

/// How often the spin phase yields the CPU.
const SPIN_YIELD_EVERY_NS: u64 = 50_000;

/// A source of engine monotonic time.
pub trait Clock: Send + Sync {
    /// Current engine time. Must be monotonic non-decreasing.
    fn now(&self) -> MonoNs;

    /// Blocks until `now() >= deadline`, using an OS sleep for all but the last `spin_window`
    /// and a spin for the remainder. The default implementation works for any clock that
    /// advances with real time; clocks that do not (virtual clocks) must override it.
    fn wait_until(&self, deadline: MonoNs, spin_window: Duration) {
        hybrid_wait(&|| self.now(), deadline, spin_window, &std::thread::sleep);
    }
}

/// Sleeps until `deadline` on `clock` (01 §4.4). Never returns before the deadline.
#[inline]
pub fn sleep_until<C: Clock + ?Sized>(clock: &C, deadline: MonoNs, spin_window: Duration) {
    clock.wait_until(deadline, spin_window);
}

/// Shared hybrid wait: coarse sleep via `coarse_sleep` (relative duration), then spin.
fn hybrid_wait(
    now: &dyn Fn() -> MonoNs,
    deadline: MonoNs,
    spin_window: Duration,
    coarse_sleep: &dyn Fn(Duration),
) {
    let spin_ns = u64::try_from(spin_window.as_nanos()).unwrap_or(u64::MAX);
    let t = now();
    if t >= deadline {
        return;
    }
    let remaining = deadline.0 - t.0;
    if remaining > spin_ns {
        coarse_sleep(Duration::from_nanos(remaining - spin_ns));
    }
    spin_until(now, deadline);
}

fn spin_until(now: &dyn Fn() -> MonoNs, deadline: MonoNs) {
    let mut last_yield = now();
    loop {
        let t = now();
        if t >= deadline {
            return;
        }
        if t.0.saturating_sub(last_yield.0) >= SPIN_YIELD_EVERY_NS {
            std::thread::yield_now();
            last_yield = t;
        } else {
            std::hint::spin_loop();
        }
    }
}

/// The production clock: nanoseconds since the process-wide engine clock origin.
///
/// The origin is fixed the first time any `SystemClock` is created or read.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock {
    _private: (),
}

impl SystemClock {
    /// Creates a handle to the process clock (cheap; all handles share the origin).
    #[must_use]
    pub fn new() -> Self {
        // Pin the origin now so that `MonoNs(0)` is close to engine start.
        let _ = platform::now();
        Self { _private: () }
    }
}

impl Clock for SystemClock {
    #[inline]
    fn now(&self) -> MonoNs {
        platform::now()
    }

    fn wait_until(&self, deadline: MonoNs, spin_window: Duration) {
        platform::wait_until(deadline, spin_window);
    }
}

#[cfg(target_os = "linux")]
mod platform {
    //! Linux: raw `CLOCK_MONOTONIC` so that absolute `clock_nanosleep` deadlines are exact.
    use std::sync::OnceLock;
    use std::time::Duration;

    use crate::time::MonoNs;

    static ORIGIN_RAW_NS: OnceLock<u64> = OnceLock::new();

    fn raw_ns() -> u64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, writable timespec and CLOCK_MONOTONIC is always supported on
        // Linux. clock_gettime is async-signal-safe and served from the vDSO (no syscall).
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
        if rc != 0 {
            return 0;
        }
        (ts.tv_sec as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(ts.tv_nsec as u64)
    }

    fn origin() -> u64 {
        *ORIGIN_RAW_NS.get_or_init(raw_ns)
    }

    pub(super) fn now() -> MonoNs {
        let o = origin();
        MonoNs(raw_ns().saturating_sub(o))
    }

    pub(super) fn wait_until(deadline: MonoNs, spin_window: Duration) {
        let spin_ns = u64::try_from(spin_window.as_nanos()).unwrap_or(u64::MAX);
        let t = now();
        if t >= deadline {
            return;
        }
        if deadline.0 - t.0 > spin_ns {
            let abs = origin().saturating_add(deadline.0 - spin_ns);
            let ts = libc::timespec {
                tv_sec: (abs / 1_000_000_000) as libc::time_t,
                tv_nsec: (abs % 1_000_000_000) as libc::c_long,
            };
            loop {
                // SAFETY: `ts` is a valid timespec; the remaining-time pointer may be null with
                // TIMER_ABSTIME. The call only blocks the current thread.
                let rc = unsafe {
                    libc::clock_nanosleep(
                        libc::CLOCK_MONOTONIC,
                        libc::TIMER_ABSTIME,
                        &raw const ts,
                        std::ptr::null_mut(),
                    )
                };
                // Retry on EINTR (signal delivery); any other error falls through to spinning.
                if rc != libc::EINTR {
                    break;
                }
            }
        }
        super::spin_until(&now, deadline);
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    //! Portable implementation on `std::time::Instant` (mach time on macOS, QPC on Windows).
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use crate::time::MonoNs;

    static ORIGIN: OnceLock<Instant> = OnceLock::new();

    pub(super) fn now() -> MonoNs {
        let o = *ORIGIN.get_or_init(Instant::now);
        MonoNs::from_duration(o.elapsed())
    }

    pub(super) fn wait_until(deadline: MonoNs, spin_window: Duration) {
        super::hybrid_wait(&now, deadline, spin_window, &|d| std::thread::sleep(d));
    }
}

/// A clock that only moves when told to: deterministic tests and offline rendering
/// (`lux-engine render-frames`, 01 G6).
///
/// * [`VirtualClock::new`] — manual mode: [`Clock::wait_until`] spins (yielding) until another
///   thread advances the clock past the deadline.
/// * [`VirtualClock::auto_advancing`] — offline mode: waiting *jumps* the clock to the deadline,
///   so a render loop runs as fast as the CPU allows while producing on-grid timestamps.
///
/// Time never goes backwards: [`VirtualClock::set`] ignores earlier values.
#[derive(Debug, Default)]
pub struct VirtualClock {
    now: AtomicU64,
    auto_advance: AtomicBool,
}

impl VirtualClock {
    /// Manual clock starting at `start`.
    #[must_use]
    pub fn new(start: MonoNs) -> Self {
        Self {
            now: AtomicU64::new(start.0),
            auto_advance: AtomicBool::new(false),
        }
    }

    /// Auto-advancing clock starting at `start` (waiting jumps to the deadline).
    #[must_use]
    pub fn auto_advancing(start: MonoNs) -> Self {
        Self {
            now: AtomicU64::new(start.0),
            auto_advance: AtomicBool::new(true),
        }
    }

    /// Moves the clock to `t` if it is later than the current time.
    pub fn set(&self, t: MonoNs) {
        self.now.fetch_max(t.0, Ordering::AcqRel);
    }

    /// Advances the clock by `d` (saturating).
    pub fn advance(&self, d: Duration) {
        let ns = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        // Explicit CAS loop: saturating add has no single atomic instruction.
        let mut cur = self.now.load(Ordering::Acquire);
        loop {
            match self.now.compare_exchange_weak(
                cur,
                cur.saturating_add(ns),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Switches between manual and auto-advancing mode.
    pub fn set_auto_advance(&self, on: bool) {
        self.auto_advance.store(on, Ordering::Release);
    }
}

impl Clock for VirtualClock {
    #[inline]
    fn now(&self) -> MonoNs {
        MonoNs(self.now.load(Ordering::Acquire))
    }

    fn wait_until(&self, deadline: MonoNs, _spin_window: Duration) {
        if self.auto_advance.load(Ordering::Acquire) {
            self.set(deadline);
            return;
        }
        spin_until(&|| self.now(), deadline);
    }
}

/// Error constructing a [`FrameGrid`].
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
pub enum GridError {
    /// Rate is not finite or outside `[MIN_HZ, MAX_HZ]`.
    #[error("frame rate {0} Hz is outside the supported range [0.1, 100000]")]
    Rate(f64),
}

/// An absolute frame grid: tick `k` is due at `origin + floor(k · 10¹² / millihz)` ns.
///
/// The rate is quantised to millihertz and the period is never accumulated, so deadlines are
/// exact for arbitrarily large `k` (01 §23.1 "no float drift").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameGrid {
    origin: MonoNs,
    millihz: u64,
}

const PICO_PER_SEC: u128 = 1_000_000_000_000; // ns · 1000 (millihz scaling)

impl FrameGrid {
    /// Lowest supported rate.
    pub const MIN_HZ: f64 = 0.1;
    /// Highest supported rate.
    pub const MAX_HZ: f64 = 100_000.0;

    /// A grid at `hz` whose tick 0 is at `origin`.
    pub fn new(origin: MonoNs, hz: f64) -> Result<Self, GridError> {
        if !hz.is_finite() || !(Self::MIN_HZ..=Self::MAX_HZ).contains(&hz) {
            return Err(GridError::Rate(hz));
        }
        let millihz = (hz * 1000.0).round() as u64;
        Ok(Self {
            origin,
            millihz: millihz.max(1),
        })
    }

    /// A grid aligned to whole periods of engine time (origin `MonoNs(0)`), so a restarted
    /// Render thread lands on the same grid (01 §4.3).
    pub fn aligned(hz: f64) -> Result<Self, GridError> {
        Self::new(MonoNs::ZERO, hz)
    }

    /// Tick 0.
    #[must_use]
    pub const fn origin(&self) -> MonoNs {
        self.origin
    }

    /// The (quantised) rate in Hz.
    #[must_use]
    pub fn hz(&self) -> f64 {
        self.millihz as f64 / 1000.0
    }

    /// The exact period in (fractional) nanoseconds.
    #[must_use]
    pub fn period_ns(&self) -> f64 {
        PICO_PER_SEC as f64 / self.millihz as f64
    }

    /// The period rounded to whole nanoseconds (for timeouts and display).
    #[must_use]
    pub fn period(&self) -> Duration {
        Duration::from_nanos(self.period_ns().round() as u64)
    }

    /// Deadline of tick `k` (saturating at `MonoNs::MAX`).
    #[must_use]
    pub fn deadline(&self, k: FrameIndex) -> MonoNs {
        let off = u128::from(k.0) * PICO_PER_SEC / u128::from(self.millihz);
        MonoNs(
            self.origin
                .0
                .saturating_add(u64::try_from(off).unwrap_or(u64::MAX)),
        )
    }

    /// Smallest `k` with `deadline(k) >= t`.
    #[must_use]
    pub fn index_at_or_after(&self, t: MonoNs) -> FrameIndex {
        if t <= self.origin {
            return FrameIndex(0);
        }
        let d = u128::from(t.0 - self.origin.0);
        let k = (d * u128::from(self.millihz)).div_ceil(PICO_PER_SEC);
        FrameIndex(u64::try_from(k).unwrap_or(u64::MAX))
    }

    /// Largest `k` with `deadline(k) <= t` (0 if `t` precedes the origin).
    #[must_use]
    pub fn index_at_or_before(&self, t: MonoNs) -> FrameIndex {
        if t < self.origin {
            return FrameIndex(0);
        }
        let d = u128::from(t.0 - self.origin.0);
        let k = ((d + 1) * u128::from(self.millihz) - 1) / PICO_PER_SEC;
        FrameIndex(u64::try_from(k).unwrap_or(u64::MAX))
    }
}

/// Timing of one paced tick, returned by [`GridPacer::on_wake`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickTiming {
    /// The frame to produce now.
    pub frame: FrameIndex,
    /// Its grid deadline (presentation time is `deadline + pipeline latency`, 01 §4.3).
    pub deadline: MonoNs,
    /// When the thread actually woke.
    pub woke: MonoNs,
    /// `woke − scheduled deadline` before any resync (for lateness statistics).
    pub lateness: DeltaNs,
    /// Frames skipped by a resync on this wake (0 normally).
    pub skipped: u64,
}

/// Absolute-grid pacer implementing the 01 §4.3 render loop policy:
///
/// * the deadline is always computed from `k` (no drift);
/// * a late wake within `max_late_periods` produces one late frame (no catch-up burst);
/// * a wake later than `max_late_periods · P` resyncs `k` forward and reports the skipped frames;
/// * a rate change re-grids at a frame boundary (`T0' = next deadline`, `k' = 0`).
#[derive(Debug, Clone)]
pub struct GridPacer {
    grid: FrameGrid,
    k: FrameIndex,
    max_late_periods: u32,
}

impl GridPacer {
    /// Default `max_late_periods` (01 §4.3).
    pub const DEFAULT_MAX_LATE_PERIODS: u32 = 2;

    /// Starts pacing at the first grid tick at or after `now`.
    #[must_use]
    pub fn new(grid: FrameGrid, now: MonoNs, max_late_periods: u32) -> Self {
        Self {
            grid,
            k: grid.index_at_or_after(now),
            max_late_periods: max_late_periods.max(1),
        }
    }

    /// The grid in use.
    #[must_use]
    pub const fn grid(&self) -> &FrameGrid {
        &self.grid
    }

    /// Index of the next tick to be produced.
    #[must_use]
    pub const fn next_frame(&self) -> FrameIndex {
        self.k
    }

    /// Deadline of the next tick.
    #[must_use]
    pub fn next_deadline(&self) -> MonoNs {
        self.grid.deadline(self.k)
    }

    /// Accounts for a wake at `woke` and returns the frame to produce. Advances to the next tick.
    pub fn on_wake(&mut self, woke: MonoNs) -> TickTiming {
        let scheduled = self.grid.deadline(self.k);
        let lateness = woke - scheduled;
        let mut skipped = 0;
        let limit = self.grid.period_ns() * f64::from(self.max_late_periods);
        if lateness.0 as f64 > limit {
            let resync = self.grid.index_at_or_before(woke);
            skipped = resync.0.saturating_sub(self.k.0);
            self.k = resync;
        }
        let timing = TickTiming {
            frame: self.k,
            deadline: self.grid.deadline(self.k),
            woke,
            lateness,
            skipped,
        };
        self.k = self.k.next();
        timing
    }

    /// Sleeps until the next deadline on `clock`, then calls [`GridPacer::on_wake`].
    pub fn wait_next<C: Clock + ?Sized>(&mut self, clock: &C, spin_window: Duration) -> TickTiming {
        sleep_until(clock, self.next_deadline(), spin_window);
        self.on_wake(clock.now())
    }

    /// Changes the rate at the next frame boundary: the new grid starts at the next deadline.
    pub fn set_rate(&mut self, hz: f64) -> Result<(), GridError> {
        let origin = self.next_deadline();
        self.grid = FrameGrid::new(origin, hz)?;
        self.k = FrameIndex(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::sync::Arc;

    #[test]
    fn grid_is_exact_after_a_million_ticks_at_60hz() {
        let g = FrameGrid::aligned(60.0).unwrap();
        // 10^6 frames at 60 Hz = 16 666.666… s exactly; floor in ns.
        assert_eq!(
            g.deadline(FrameIndex(1_000_000)),
            MonoNs(16_666_666_666_666)
        );
        assert_eq!(g.deadline(FrameIndex(60)), MonoNs(1_000_000_000));
        assert_eq!(g.deadline(FrameIndex(3)), MonoNs(50_000_000));
        assert_eq!(g.deadline(FrameIndex(1)), MonoNs(16_666_666));
    }

    #[test]
    fn grid_rejects_bad_rates() {
        assert!(FrameGrid::aligned(0.0).is_err());
        assert!(FrameGrid::aligned(f64::NAN).is_err());
        assert!(FrameGrid::aligned(1e9).is_err());
        assert!(FrameGrid::aligned(240.0).is_ok());
    }

    #[test]
    fn pacer_produces_one_late_frame_without_burst() {
        let g = FrameGrid::aligned(100.0).unwrap(); // P = 10 ms
        let mut p = GridPacer::new(g, MonoNs(0), 2);
        let t0 = p.on_wake(MonoNs(0));
        assert_eq!((t0.frame, t0.skipped), (FrameIndex(0), 0));
        // Woke 15 ms late for frame 1 (deadline 10 ms): late but within 2P → no skip.
        let t1 = p.on_wake(MonoNs(25_000_000));
        assert_eq!((t1.frame, t1.skipped), (FrameIndex(1), 0));
        assert_eq!(t1.lateness, DeltaNs(15_000_000));
        // Next deadline is frame 2 (20 ms) — already past: produced immediately, still frame 2.
        assert_eq!(p.next_frame(), FrameIndex(2));
    }

    #[test]
    fn pacer_resyncs_after_large_lateness() {
        let g = FrameGrid::aligned(100.0).unwrap();
        let mut p = GridPacer::new(g, MonoNs(0), 2);
        let _ = p.on_wake(MonoNs(0));
        // Frame 1 due at 10 ms, woke at 95 ms (8.5 P late) → resync to frame 9 (90 ms).
        let t = p.on_wake(MonoNs(95_000_000));
        assert_eq!(t.frame, FrameIndex(9));
        assert_eq!(t.skipped, 8);
        assert_eq!(t.deadline, MonoNs(90_000_000));
        assert_eq!(p.next_frame(), FrameIndex(10));
    }

    #[test]
    fn rate_change_regrids_at_frame_boundary() {
        let g = FrameGrid::aligned(50.0).unwrap(); // 20 ms
        let mut p = GridPacer::new(g, MonoNs(0), 2);
        let _ = p.on_wake(MonoNs(0));
        p.set_rate(100.0).unwrap();
        assert_eq!(p.next_deadline(), MonoNs(20_000_000));
        let _ = p.on_wake(MonoNs(20_000_000));
        assert_eq!(p.next_deadline(), MonoNs(30_000_000));
    }

    #[test]
    fn virtual_clock_auto_advance_and_monotonic_set() {
        let c = VirtualClock::auto_advancing(MonoNs(5));
        sleep_until(&c, MonoNs(100), DEFAULT_SPIN_WINDOW);
        assert_eq!(c.now(), MonoNs(100));
        c.set(MonoNs(50));
        assert_eq!(c.now(), MonoNs(100));
        c.advance(Duration::from_nanos(7));
        assert_eq!(c.now(), MonoNs(107));
    }

    #[test]
    fn virtual_clock_manual_wait_released_by_other_thread() {
        let c = Arc::new(VirtualClock::new(MonoNs(0)));
        let c2 = Arc::clone(&c);
        let h = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(5));
            c2.set(MonoNs(1_000));
        });
        sleep_until(&*c, MonoNs(1_000), Duration::ZERO);
        assert!(c.now() >= MonoNs(1_000));
        h.join().unwrap();
    }

    #[test]
    fn system_clock_is_monotonic_and_sleep_never_early() {
        let c = SystemClock::new();
        let mut prev = c.now();
        for _ in 0..1000 {
            let n = c.now();
            assert!(n >= prev);
            prev = n;
        }
        for wait_us in [0u64, 50, 400, 2_000] {
            let deadline = c.now() + Duration::from_micros(wait_us);
            sleep_until(&c, deadline, DEFAULT_SPIN_WINDOW);
            assert!(c.now() >= deadline, "woke early for {wait_us} µs");
        }
        // Zero spin window exercises the pure OS-sleep path.
        let deadline = c.now() + Duration::from_millis(2);
        sleep_until(&c, deadline, Duration::ZERO);
        assert!(c.now() >= deadline);
    }

    #[test]
    fn all_system_clocks_share_origin() {
        let a = SystemClock::new();
        let t1 = a.now();
        let b = SystemClock::new();
        let t2 = b.now();
        assert!(t2 >= t1);
        assert!(t2.0 - t1.0 < 1_000_000_000);
    }

    proptest! {
        #[test]
        fn grid_index_inverses(hz in 1.0f64..1000.0, t in 0u64..(1u64 << 50)) {
            let g = FrameGrid::new(MonoNs(1234), hz).unwrap();
            let t = MonoNs(t);
            let after = g.index_at_or_after(t);
            prop_assert!(g.deadline(after) >= t);
            if after.0 > 0 && t > g.origin() {
                prop_assert!(g.deadline(FrameIndex(after.0 - 1)) < t);
            }
            let before = g.index_at_or_before(t);
            if t >= g.origin() {
                prop_assert!(g.deadline(before) <= t);
                prop_assert!(g.deadline(before.next()) > t);
            }
        }

        #[test]
        // `k` is bounded so `deadline(k + 1)` stays below `u64::MAX` ns at the slowest rate
        // (0.1 Hz: 2^30 × 10 s ≈ 1.07e19 ns); beyond that `deadline` saturates by design and
        // consecutive deadlines compare equal (this made the test flaky with k < 2^40).
        fn grid_deadlines_strictly_increase(hz in 0.1f64..100_000.0, k in 0u64..(1u64 << 30)) {
            let g = FrameGrid::aligned(hz).unwrap();
            prop_assert!(g.deadline(FrameIndex(k + 1)) > g.deadline(FrameIndex(k)));
        }

        #[test]
        fn pacer_frames_strictly_increase(wakes in proptest::collection::vec(0u64..50_000_000, 1..64)) {
            let g = FrameGrid::aligned(240.0).unwrap();
            let mut p = GridPacer::new(g, MonoNs(0), 2);
            let mut t = MonoNs(0);
            let mut last: Option<FrameIndex> = None;
            for w in wakes {
                t = MonoNs(t.0.max(p.next_deadline().0) + w);
                let tick = p.on_wake(t);
                prop_assert!(tick.deadline <= t);
                if let Some(l) = last { prop_assert!(tick.frame > l); }
                last = Some(tick.frame);
            }
        }
    }
}
