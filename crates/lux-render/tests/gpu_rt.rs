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
use lux_render::Frame;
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
    let mut want = Frame::new(PIXELS as usize);
    {
        let mut m = want.view_mut();
        for (i, p) in positions(PIXELS).iter().enumerate() {
            let c = plasma_ref(p[0], p0(gain), t);
            let k = |v: f32| (v * gain).clamp(0.0, lux_graph::params::FRAME_MAX);
            m.set(i, [k(c[0]), k(c[1]), k(c[2]), k(c[3]), c[4]]);
        }
    }
    let d = max_abs_diff(&want, &out);
    assert!(d <= f16_tol(64.0), "output does not match gain {gain}: {d}");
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
                        drop(old);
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
                    drop(old);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            while let Ok(old) = grave_rx.pop() {
                drop(old);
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

#[test]
fn edit_storm_never_misses_a_frame() {
    let _serial = serial();
    let Some(gpu) = gpu_or_skip("edit_storm_never_misses_a_frame") else {
        return;
    };
    let secs: f64 = std::env::var("LUX_EDIT_STORM_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30.0);
    let period = Duration::from_secs_f64(1.0 / 60.0);
    let edit_period = Duration::from_millis(20); // 50 edits/s
    let s = shared(&gpu);
    // Latest edit wins: the editor overwrites this; the compiler reads the newest only.
    let latest_edit = AtomicU32::new(0);
    let editing = AtomicBool::new(true);
    let rendering = AtomicBool::new(true);
    let installed = AtomicU32::new(0);
    let (mut install_tx, mut install_rx) = rtrb::RingBuffer::<(u32, Box<GpuGraphRuntime>)>::new(2);
    let (mut grave_tx, mut grave_rx) = rtrb::RingBuffer::<Box<GpuGraphRuntime>>::new(8);
    let gain_of = |edit: u32| 0.5 + (edit % 50) as f32 / 25.0;
    let mut current = s.build(0, gain_of(0), 0);

    let mut frames = 0u64;
    let mut missed = 0u64;
    let mut driver_stalls = 0u64;
    let mut worst = Duration::ZERO;
    let mut worst_own = Duration::ZERO;
    let mut violations = 0u64;
    let mut current_edit = 0u32;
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
        // Compiler: latest-wins compile + build, then install; drops retired runtimes.
        let compiler = scope.spawn(|| {
            let mut built = 0u32;
            let mut n = 0u32;
            loop {
                while let Ok(old) = grave_rx.pop() {
                    drop(old);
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
                            drop(old);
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
                    drop(old);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            n
        });

        // Render: 60 Hz with absolute deadlines.
        let start = Instant::now();
        let mut next = start;
        loop {
            let final_edit = latest_edit.load(Ordering::Acquire);
            if !editing.load(Ordering::Acquire)
                && installed.load(Ordering::Acquire) == final_edit
                && install_rx.is_empty()
            {
                break;
            }
            {
                let sec = RtSection::enter();
                let t0 = Instant::now();
                // Latest wins on the render side too: swap through everything ready.
                while let Ok((edit, rt)) = install_rx.pop() {
                    let old = std::mem::replace(&mut current, rt);
                    assert!(
                        grave_tx.push(old).is_ok(),
                        "graveyard full: the worker stopped draining"
                    );
                    current_edit = edit;
                    installed.store(edit, Ordering::Release);
                }
                let in_driver = render(&gpu, &mut current, frames as f32 / 60.0);
                let body = t0.elapsed();
                violations += sec.violations();
                worst = worst.max(body);
                // Our own share: swap + record bookkeeping (everything outside wgpu calls).
                let own = body.saturating_sub(in_driver);
                worst_own = worst_own.max(own);
                if own > period {
                    missed += 1;
                } else if body > period {
                    driver_stalls += 1;
                }
            }
            frames += 1;
            // Outside the RT section: let the GPU catch up now and then, then sleep to the
            // next deadline (never sleep inside the section).
            if frames.is_multiple_of(8) {
                let _ = gpu.device.poll(wgpu::PollType::Poll);
            }
            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
        rendering.store(false, Ordering::Release);
        compiled = compiler.join().expect("compiler");
    });

    let t = 0.75f32;
    render(&gpu, &mut current, t);
    check_output(&gpu, &s, gain_of(current_edit), t);
    eprintln!(
        "edit storm: {secs} s, {frames} frames, {compiled} compiles, final edit \
         {current_edit}, worst render body {worst:?} (own {worst_own:?}), missed {missed}, \
         driver stalls {driver_stalls}"
    );
    assert_eq!(current_edit, latest_edit.load(Ordering::Acquire));
    assert_eq!(violations, 0, "render thread allocated");
    assert_eq!(missed, 0, "missed frames in our code (worst {worst_own:?})");
    if gpu.is_software() {
        // Software Vulkan (lavapipe) serialises queue operations with pipeline compilation on
        // other threads: a submit waits for the worker's shader compile. That is a driver
        // property, not a render-path defect; report it loudly instead of failing.
        if driver_stalls > 0 {
            eprintln!(
                "NOTE: {driver_stalls} frames stalled inside the software driver \
                 while pipelines compiled ({}); hardware adapters are held to zero",
                gpu.describe()
            );
        }
    } else {
        assert_eq!(
            driver_stalls, 0,
            "frames stalled in wgpu/driver calls (worst {worst:?})"
        );
    }
    assert!(compiled >= 1);
}
