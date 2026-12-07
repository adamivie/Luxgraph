//! GPU program install/swap and edit-storm tests (gpu owner, M1d-interfaces §9).
//!
//! Programs are built on a worker thread and handed to the render thread through a wait-free
//! SPSC ring; the render thread swaps them in and hands the retired runtime back through a
//! second ring (the graveyard) so it is dropped off the RT thread. `RtGuardAlloc` is the global
//! allocator: our code on the render thread must not allocate (driver calls run inside audited
//! `DriverScope`s and are measured separately in `gpu_alloc.rs`).
//!
//! `LUX_EDIT_STORM_SECS` sets the storm length (default 30 s).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "test harness threads (editor, compiler) pace with sleep; the Mutex only serialises tests"
)]

mod gpu_support;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use gpu_support::*;
use lux_core::Epoch;
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::plan::{Lifetime, PlanStep, RenderPlan};
use lux_render::gpu::rt::driver_time;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{
    FrameEncoder, FrameUniform, GpuContext, GpuGraphRuntime, GpuRecorder, IoRef, PipelineCache,
    PixelColumns, TransientArena,
};
use std::sync::Arc;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

const PIXELS: u32 = 777;

/// The two tests share one device; timing assertions need it to themselves.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Fixed plan shared by every program version: plasma → gain → sanitize → exported.
fn storm_plan() -> Arc<RenderPlan> {
    plan(
        vec![
            PlanStep::ComposeParams,
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::GpuKernel { kernel: 1 },
            PlanStep::Sanitize { res: 1 },
        ],
        vec![
            frame_res(Lifetime::Transient { first: 1, last: 2 }, 0),
            frame_res(Lifetime::Exported, 0),
        ],
    )
}

struct Shared<'a> {
    gpu: &'a GpuContext,
    cache: PipelineCache,
    plan: Arc<RenderPlan>,
    arena: TransientArena,
    columns: PixelColumns,
}

impl Shared<'_> {
    /// Builds program version `(salt, gain)` (worker side).
    fn build(&self, salt: u32, gain: f32, epoch: u64) -> Box<GpuGraphRuntime> {
        let (pk, gk) = (plasma_kernel(salt), gain_kernel());
        let plasma = compile(self.gpu, &self.cache, &pk);
        let g = compile(self.gpu, &self.cache, &gk);
        let mut rt = Build {
            gpu: self.gpu,
            plan: self.plan.clone(),
            kernels: vec![
                bind(plasma, &pk, &[IoRef::Res(0)]),
                bind(g, &gk, &[IoRef::Res(0), IoRef::Res(1)]),
            ],
            pixels: PIXELS,
            columns: &self.columns,
            arena: &self.arena,
            exported: 0,
            control_regs: 0,
            epoch: Epoch(epoch),
        }
        .run();
        rt.uniforms_mut()[..4].copy_from_slice(&p0(gain));
        Box::new(rt)
    }
}

fn p0(gain: f32) -> [f32; 4] {
    [5.0, 0.5, gain, 0.25]
}

fn shared(gpu: &GpuContext) -> Shared<'_> {
    let plan = storm_plan();
    let arena = TransientArena::try_build(&gpu.device, &plan.transient, 1, PIXELS).expect("arena");
    Shared {
        gpu,
        cache: PipelineCache::new(),
        plan,
        arena,
        columns: columns(gpu, PIXELS),
    }
}

/// Records and submits one frame of `rt` (render side; RT-safe). Returns the time spent inside
/// wgpu/driver calls ([`driver_time`]).
fn render(gpu: &GpuContext, rt: &mut GpuGraphRuntime, t: f32) -> Duration {
    let d0 = driver_time();
    rt.set_frame(FrameUniform {
        t,
        ..FrameUniform::default()
    });
    let mut enc = FrameEncoder::new(&gpu.device);
    rt.record(&mut enc);
    enc.submit(&gpu.queue);
    driver_time().saturating_sub(d0)
}

/// Exported frame vs the CPU reference of version `gain` at time `t`.
fn check_output(gpu: &GpuContext, s: &Shared<'_>, gain: f32, t: f32) {
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let out = download(gpu, s.arena.exported(0).expect("exported"));
    // Bound derived from the WGSL accuracy table, propagated through the chain (chain_tol).
    let (want, tol) = plasma_gain_ref(PIXELS, p0(gain), gain, t);
    if let Err(e) = check_within(&want, &out, &tol) {
        panic!("output does not match gain {gain}: {e}");
    }
}

#[test]
fn install_swap_is_bounded_and_allocation_free() {
    let _serial = serial();
    let Some(gpu) = gpu_or_skip("install_swap_is_bounded_and_allocation_free") else {
        return;
    };
    const SWAPS: u32 = 1000;
    let s = shared(&gpu);
    let (mut install_tx, mut install_rx) = rtrb::RingBuffer::<Box<GpuGraphRuntime>>::new(4);
    let (mut grave_tx, mut grave_rx) = rtrb::RingBuffer::<Box<GpuGraphRuntime>>::new(8);
    let done = AtomicBool::new(false);
    let mut current = s.build(0, 1.0, 0);

    let (mut violations, mut swapped) = (0u64, 0u32);
    // Preallocated: pushing within capacity does not allocate inside the RT section.
    let mut swap_times: Vec<Duration> = Vec::with_capacity(SWAPS as usize);
    std::thread::scope(|scope| {
        // Worker: builds versions 1..=SWAPS (a few salts so the cache both hits and misses),
        // and drops retired runtimes.
        scope.spawn(|| {
            for v in 1..=SWAPS {
                let mut next = s.build(v % 7, 1.0 + v as f32 / SWAPS as f32, u64::from(v));
                loop {
                    while let Ok(old) = grave_rx.pop() {
                        gpu.retire(old);
                    }
                    match install_tx.push(next) {
                        Ok(()) => break,
                        Err(rtrb::PushError::Full(back)) => {
                            next = back;
                            std::thread::sleep(Duration::from_micros(200));
                        }
                    }
                }
            }
            while !done.load(Ordering::Acquire) {
                while let Ok(old) = grave_rx.pop() {
                    gpu.retire(old);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            while let Ok(old) = grave_rx.pop() {
                gpu.retire(old);
            }
        });

        // Render: swap whatever is ready, then render one frame; pace outside the RT section.
        let mut t = 0.0f32;
        while swapped < SWAPS {
            {
                let sec = RtSection::enter();
                let start = Instant::now();
                if let Ok(next) = install_rx.pop() {
                    let old = std::mem::replace(&mut current, next);
                    assert!(
                        grave_tx.push(old).is_ok(),
                        "graveyard full: the worker stopped draining"
                    );
                    swapped += 1;
                    swap_times.push(start.elapsed());
                }
                render(&gpu, &mut current, t);
                violations += sec.violations();
            }
            t += 1.0 / 60.0;
            if swapped % 32 == 0 {
                gpu.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("poll");
            }
        }
        done.store(true, Ordering::Release);
    });

    swap_times.sort_unstable();
    let p99 = swap_times[swap_times.len() * 99 / 100];
    let worst = swap_times[swap_times.len() - 1];
    eprintln!("install swap: {SWAPS} swaps, p99 {p99:?}, worst {worst:?}");
    assert_eq!(violations, 0, "render thread allocated during swap/record");
    // The swap is a ring pop, a pointer swap and a ring push. The budget holds for p99; the
    // worst case additionally tolerates OS preemption of the test thread on a loaded CI host.
    assert!(
        p99 < Duration::from_micros(200),
        "swap p99 {p99:?} (budget 200 µs)"
    );
    assert!(worst < Duration::from_millis(5), "swap worst {worst:?}");
    assert_eq!(current.epoch(), Epoch(u64::from(SWAPS)));
    render(&gpu, &mut current, 0.5);
    check_output(&gpu, &s, 2.0, 0.5);
}

/// Wall time of the three driver-facing phases of one [`render`] call.
#[derive(Copy, Clone, Debug, Default)]
struct Phases {
    /// `create_command_encoder`.
    encoder: Duration,
    /// Recording (uniform staging, passes, dispatches).
    record: Duration,
    /// `queue.submit` + non-blocking `poll`.
    submit: Duration,
}

/// [`render`] with per-phase timing (diagnoses which driver call stalled).
fn render_phases(gpu: &GpuContext, rt: &mut GpuGraphRuntime, t: f32) -> (Duration, Phases) {
    let d0 = driver_time();
    rt.set_frame(FrameUniform {
        t,
        ..FrameUniform::default()
    });
    let t0 = Instant::now();
    let mut enc = FrameEncoder::new(&gpu.device);
    let t1 = Instant::now();
    rt.record(&mut enc);
    let t2 = Instant::now();
    enc.submit(&gpu.queue);
    let t3 = Instant::now();
    let phases = Phases {
        encoder: t1 - t0,
        record: t2 - t1,
        submit: t3 - t2,
    };
    (driver_time().saturating_sub(d0), phases)
}

/// Driver-stalled ticks a virtualised adapter may show, as a fraction of ticks (policy,
/// M1d-VERIFICATION "edit storm"): its queue is shared with the host, which the engine does
/// not control; a regression that stalls routinely still fails. Dedicated hardware is held to
/// zero; software adapters (which execute the GPU work inside submit) are reported only.
const SHARED_ADAPTER_STALL_FRACTION: f64 = 0.02;

/// 30 s (default) of 50 edits/s against a 60 Hz render loop paced exactly like the engine's
/// Render thread (`GridPacer` on the system clock, hybrid sleep, RT promotion, process RT
/// setup). Every deadline is accounted for: a tick that finishes after the next deadline, or a
/// deadline skipped by a pacer resync, is a **missed frame**, attributed to its cause:
///
/// * **own** — our code on the Render thread (swap + record outside wgpu) exceeded the period:
///   always a failure;
/// * **driver** — the tick's wgpu/driver calls exceeded the period: a failure on dedicated
///   hardware; bounded by [`SHARED_ADAPTER_STALL_FRACTION`] on virtualised adapters; reported
///   only on software adapters, whose submit *executes* the frame on the CPU;
/// * **wake** — the OS woke the thread too late (scheduler / timer slack): reported.
///
/// The Render thread never issues a blocking wgpu call (no `poll(Wait)`, no mapping wait, no
/// pipeline or resource creation): programs are built and retired on the compiler thread
/// (`GpuContext::retire` waits for the GPU there, so wgpu never destroys retired resources in
/// a Render submit) and per-frame uploads go through preallocated staging (`UploadBelt`).
#[test]
#[allow(clippy::too_many_lines)]
fn edit_storm_never_misses_a_frame() {
    use lux_core::rt::{ThreadClass, process_rt_setup, promote_current_thread};
    use lux_core::{Clock, FrameGrid, GridPacer, SystemClock};

    let _serial = serial();
    let Some(gpu) = gpu_or_skip("edit_storm_never_misses_a_frame") else {
        return;
    };
    let secs: f64 = std::env::var("LUX_EDIT_STORM_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30.0);
    let hz = 60.0;
    let period = Duration::from_secs_f64(1.0 / hz);
    let edit_period = Duration::from_millis(20); // 50 edits/s
    let _ = process_rt_setup();
    let s = shared(&gpu);
    // Latest edit wins: the editor overwrites this; the compiler reads the newest only.
    let latest_edit = AtomicU32::new(0);
    let editing = AtomicBool::new(true);
    let rendering = AtomicBool::new(true);
    let installed = AtomicU32::new(0);
    let retire_failures = AtomicU32::new(0);
    let (mut install_tx, mut install_rx) = rtrb::RingBuffer::<(u32, Box<GpuGraphRuntime>)>::new(2);
    let (mut grave_tx, mut grave_rx) = rtrb::RingBuffer::<Box<GpuGraphRuntime>>::new(8);
    let gain_of = |edit: u32| 0.5 + (edit % 50) as f32 / 25.0;
    let mut current = s.build(0, gain_of(0), 0);

    #[derive(Default)]
    struct Tally {
        ticks: u64,
        skipped: u64,
        missed_own: u64,
        missed_driver: u64,
        missed_wake: u64,
        worst_body: Duration,
        worst_body_phases: Phases,
        worst_own: Duration,
        worst_lateness: Duration,
        violations: u64,
        current_edit: u32,
    }
    let mut tally = Tally::default();
    let mut compiled = 0u32;
    std::thread::scope(|scope| {
        // Editor: 50 edits/s.
        scope.spawn(|| {
            let start = Instant::now();
            let mut edit = 0u32;
            while start.elapsed().as_secs_f64() < secs {
                edit += 1;
                latest_edit.store(edit, Ordering::Release);
                std::thread::sleep(edit_period);
            }
            editing.store(false, Ordering::Release);
        });
        // Compiler: latest-wins compile + build, then install; retires replaced runtimes once
        // the GPU is done with them (never in a Render submit).
        let compiler = scope.spawn(|| {
            let retire = |old: Box<GpuGraphRuntime>| {
                if !gpu.retire(old) {
                    retire_failures.fetch_add(1, Ordering::Relaxed);
                }
            };
            let mut built = 0u32;
            let mut n = 0u32;
            loop {
                while let Ok(old) = grave_rx.pop() {
                    retire(old);
                }
                let edit = latest_edit.load(Ordering::Acquire);
                if edit != built {
                    // New source per edit (salt) → a real pipeline compile every time.
                    let mut item = (edit, s.build(edit, gain_of(edit), u64::from(edit)));
                    n += 1;
                    built = edit;
                    loop {
                        match install_tx.push(item) {
                            Ok(()) => break,
                            Err(rtrb::PushError::Full(back)) => {
                                item = back;
                                std::thread::sleep(Duration::from_millis(1));
                            }
                        }
                        while let Ok(old) = grave_rx.pop() {
                            retire(old);
                        }
                    }
                    s.cache.trim(4);
                } else if !editing.load(Ordering::Acquire) {
                    break;
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            // Keep draining the graveyard until the render loop has stopped.
            while rendering.load(Ordering::Acquire) {
                while let Ok(old) = grave_rx.pop() {
                    retire(old);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            while let Ok(old) = grave_rx.pop() {
                retire(old);
            }
            n
        });

        // Render: the engine's pacing (absolute 60 Hz grid, hybrid sleep, RT priority).
        let render = scope.spawn(|| {
            let _ = promote_current_thread(ThreadClass::Rt, None);
            let clock = SystemClock::new();
            let grid = FrameGrid::aligned(hz).expect("grid");
            let mut pacer = GridPacer::new(grid, clock.now(), GridPacer::DEFAULT_MAX_LATE_PERIODS);
            let mut t = Tally::default();
            loop {
                let final_edit = latest_edit.load(Ordering::Acquire);
                if !editing.load(Ordering::Acquire)
                    && installed.load(Ordering::Acquire) == final_edit
                    && install_rx.is_empty()
                {
                    break;
                }
                let timing = pacer.wait_next(&clock, lux_core::clock::DEFAULT_SPIN_WINDOW);
                let lateness = Duration::from_nanos(u64::try_from(timing.lateness.0).unwrap_or(0));
                let sec = RtSection::enter();
                let t0 = Instant::now();
                // Latest wins on the render side too: swap through everything ready.
                while let Ok((edit, rt)) = install_rx.pop() {
                    let old = std::mem::replace(&mut current, rt);
                    assert!(
                        grave_tx.push(old).is_ok(),
                        "graveyard full: the worker stopped draining"
                    );
                    t.current_edit = edit;
                    installed.store(edit, Ordering::Release);
                }
                let (in_driver, phases) =
                    render_phases(&gpu, &mut current, timing.frame.0 as f32 / 60.0);
                let body = t0.elapsed();
                t.violations += sec.violations();
                drop(sec);
                t.ticks += 1;
                t.skipped += timing.skipped;
                t.worst_lateness = t.worst_lateness.max(lateness);
                if body > t.worst_body {
                    t.worst_body = body;
                    t.worst_body_phases = phases;
                }
                // Our own share: swap + record bookkeeping (everything outside wgpu calls).
                let own = body.saturating_sub(in_driver);
                t.worst_own = t.worst_own.max(own);
                // The frame is due by the next deadline.
                if lateness + body > period {
                    if own > period {
                        t.missed_own += 1;
                    } else if body > period {
                        t.missed_driver += 1;
                    } else {
                        t.missed_wake += 1;
                    }
                }
                if t.ticks.is_multiple_of(8) {
                    // Non-blocking: lets map callbacks run even when nothing else polls.
                    let _ = gpu.device.poll(wgpu::PollType::Poll);
                }
            }
            rendering.store(false, Ordering::Release);
            t
        });
        tally = render.join().expect("render");
        compiled = compiler.join().expect("compiler");
    });

    let t = 0.75f32;
    render(&gpu, &mut current, t);
    check_output(&gpu, &s, gain_of(tally.current_edit), t);
    let deadlines = tally.ticks + tally.skipped;
    let p = tally.worst_body_phases;
    eprintln!(
        "edit storm on {}: {secs} s, {deadlines} deadlines at {hz} Hz, {} ticks, {} skipped by \
         resync; missed frames: {} own, {} driver, {} late wake-ups; {compiled} compiles, final \
         edit {}; worst render body {:?} (own {:?}; encoder {:?}, record {:?}, submit {:?}), \
         worst wake-up lateness {:?}; {} retire waits failed",
        gpu.describe(),
        tally.ticks,
        tally.skipped,
        tally.missed_own,
        tally.missed_driver,
        tally.missed_wake,
        tally.current_edit,
        tally.worst_body,
        tally.worst_own,
        p.encoder,
        p.record,
        p.submit,
        tally.worst_lateness,
        retire_failures.load(Ordering::Relaxed),
    );
    assert_eq!(tally.current_edit, latest_edit.load(Ordering::Acquire));
    assert_eq!(tally.violations, 0, "render thread allocated");
    assert_eq!(
        tally.missed_own, 0,
        "frames missed in our own code (worst {:?})",
        tally.worst_own
    );
    if tally.missed_wake + tally.skipped > 0 {
        eprintln!(
            "NOTE: {} frames missed because the OS woke the render thread late (worst {:?}) \
             and {} deadlines were skipped by resync: scheduler / timer slack of this host",
            tally.missed_wake, tally.worst_lateness, tally.skipped
        );
    }
    let stall = format!(
        "worst {:?}: encoder {:?}, record {:?}, submit {:?}",
        tally.worst_body, p.encoder, p.record, p.submit
    );
    if gpu.is_software() {
        // A CPU adapter executes the submitted work on the CPU: lavapipe runs the command
        // buffers inline inside `vkQueueSubmit` (unless MESA_VK_ENABLE_SUBMIT_THREAD=1), so the
        // submit time *is* the GPU frame time, sharing cores with the LLVM pipeline JIT of the
        // concurrent compiles. Measured here (4 cores, 30 s): 36–89 stalled ticks inline, 1 with
        // the submit thread. That is a property of the adapter, not of the Render thread:
        // reported, not bounded. Our own code above is still held to zero.
        if tally.missed_driver > 0 {
            eprintln!(
                "NOTE: {} ticks exceeded the period inside the submit of a software adapter,                  which executes the frame's GPU work on the CPU ({stall}; {})",
                tally.missed_driver,
                gpu.describe()
            );
        }
    } else if gpu.is_virtual() {
        // A virtualised GPU shares its queue with the host (e.g. macOS VMs): occasional
        // stalls the engine does not control are tolerated; routine stalling still fails.
        let allowed = (tally.ticks as f64 * SHARED_ADAPTER_STALL_FRACTION).ceil() as u64;
        if tally.missed_driver > 0 {
            eprintln!(
                "NOTE: {} ticks stalled inside the driver of a virtualised adapter (budget                  {allowed}; {stall}; {})",
                tally.missed_driver,
                gpu.describe()
            );
        }
        assert!(
            tally.missed_driver <= allowed,
            "{} driver-stalled ticks exceed the virtualised-adapter budget of {allowed} ({stall})",
            tally.missed_driver
        );
    } else {
        assert_eq!(
            tally.missed_driver, 0,
            "ticks stalled in wgpu/driver calls on dedicated hardware ({stall})"
        );
    }
    assert!(compiled >= 1);
}
