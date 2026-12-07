//! Per-frame allocation measurement of the GPU render path (gpu owner, M1d-interfaces §9).
//!
//! The global allocator is `RtGuardAlloc` around a counter that attributes every heap call made
//! inside a `DriverScope` (wgpu/driver code) to the driver. Over 10 000 frames of a program that
//! uses every steady-state step kind (params, feedback, kernels, sanitize, readback issue and
//! consume):
//! - our code allocates nothing on the render thread (`RtSection::violations() == 0`), and
//! - driver allocations per frame are bounded and do not grow (no per-frame leak).
//!
//! `LUX_GPU_ALLOC_FRAMES` overrides the frame count.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod gpu_support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};

use gpu_support::*;
use lux_core::Epoch;
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::plan::{Lifetime, PlanStep};
use lux_render::gpu::rt::in_driver_scope;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{
    FrameEncoder, FrameUniform, GpuRecorder, IoRef, PipelineCache, TransientArena,
};

static DRIVER_ALLOCS: AtomicU64 = AtomicU64::new(0);
static DRIVER_BYTES: AtomicU64 = AtomicU64::new(0);

/// Counts allocations made inside a `DriverScope`, then forwards to the system allocator.
struct DriverCounting;

impl DriverCounting {
    #[inline]
    fn note(size: usize) {
        if in_driver_scope() {
            DRIVER_ALLOCS.fetch_add(1, Ordering::Relaxed);
            DRIVER_BYTES.fetch_add(size as u64, Ordering::Relaxed);
        }
    }
}

// SAFETY: forwards every call verbatim to `System`; the counter only touches atomics and a
// const-initialised thread-local without destructor, which never allocate.
unsafe impl GlobalAlloc for DriverCounting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::note(layout.size());
        // SAFETY: forwarded verbatim.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded verbatim.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::note(layout.size());
        // SAFETY: forwarded verbatim.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        Self::note(new_size);
        // SAFETY: forwarded verbatim.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: RtGuardAlloc<DriverCounting> = RtGuardAlloc::new(DriverCounting);

#[test]
fn gpu_frames_do_not_allocate_in_our_code() {
    let Some(gpu) = gpu_or_skip("gpu_frames_do_not_allocate_in_our_code") else {
        return;
    };
    let frames: u64 = std::env::var("LUX_GPU_ALLOC_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000);
    let n = 1024u32;
    let cache = PipelineCache::new();
    let (pk, tk) = (plasma_kernel(0), trail_kernel());
    let plasma = compile(&gpu, &cache, &pk);
    let trail = compile(&gpu, &cache, &tk);
    let plan = plan(
        vec![
            PlanStep::ReadbackConsume { ring: 0, dst: 0 },
            PlanStep::ComposeParams,
            PlanStep::FeedbackRead { fb: 0, dst: 1 },
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::GpuKernel { kernel: 1 },
            PlanStep::FeedbackWrite {
                fb: 0,
                src: Some(2),
            },
            PlanStep::Sanitize { res: 2 },
            PlanStep::ReadbackIssue { src: 2, ring: 0 },
        ],
        vec![
            frame_res(Lifetime::Transient { first: 3, last: 4 }, 0),
            frame_res(Lifetime::Transient { first: 2, last: 4 }, 0),
            frame_res(Lifetime::Exported, 0),
        ],
    );
    let arena = TransientArena::try_build(&gpu.device, &plan.transient, 1, n).expect("arena");
    let cols = columns(&gpu, n);
    let mut rt = Build {
        gpu: &gpu,
        plan,
        kernels: vec![
            bind(plasma, &pk, &[IoRef::Res(0)]),
            bind(trail, &tk, &[IoRef::Res(0), IoRef::Res(1), IoRef::Res(2)]),
        ],
        pixels: n,
        columns: &cols,
        arena: &arena,
        exported: 0,
        control_regs: 1,
        epoch: Epoch(1),
    }
    .run();
    {
        let u = rt.uniforms_mut();
        u[..4].copy_from_slice(&[4.0, 0.25, 1.0, 0.5]);
        u[4] = 0.9; // trail decay
    }

    let frame = |i: u64, rt: &mut lux_render::gpu::GpuGraphRuntime| -> u64 {
        let sec = RtSection::enter();
        rt.set_frame(FrameUniform {
            t: i as f32 / 60.0,
            frame_idx: i as u32,
            ..FrameUniform::default()
        });
        let mut enc = FrameEncoder::new(&gpu.device);
        rt.record(&mut enc);
        enc.submit(&gpu.queue);
        sec.violations()
    };
    // Warm-up: first-touch lazies inside wgpu/driver, ring entries cycling once.
    for i in 0..64 {
        frame(i, &mut rt);
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
    }

    const WINDOWS: u64 = 10;
    let per_window = (frames / WINDOWS).max(1);
    let mut violations = 0u64;
    let mut window_allocs = Vec::with_capacity(WINDOWS as usize);
    let mut window_bytes = Vec::with_capacity(WINDOWS as usize);
    for w in 0..WINDOWS {
        let (a0, b0) = (
            DRIVER_ALLOCS.load(Ordering::Relaxed),
            DRIVER_BYTES.load(Ordering::Relaxed),
        );
        for i in 0..per_window {
            violations += frame(64 + w * per_window + i, &mut rt);
            // Pacing (outside the RT section), as vsync would: keeps the queue depth bounded so
            // the measurement is about per-frame cost, not an ever-growing backlog.
            if i % 2 == 1 {
                gpu.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .expect("poll");
            }
        }
        window_allocs.push(DRIVER_ALLOCS.load(Ordering::Relaxed) - a0);
        window_bytes.push(DRIVER_BYTES.load(Ordering::Relaxed) - b0);
    }
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");

    let per_frame: Vec<f64> = window_allocs
        .iter()
        .map(|&a| a as f64 / per_window as f64)
        .collect();
    let bytes_per_frame: Vec<f64> = window_bytes
        .iter()
        .map(|&b| b as f64 / per_window as f64)
        .collect();
    eprintln!(
        "GPU alloc measurement: {} frames; driver allocations/frame per window {per_frame:.1?}, \
         bytes/frame {bytes_per_frame:.0?}; RT violations (our code) {violations}",
        per_window * WINDOWS
    );
    let ring = rt.rings().next().expect("ring");
    eprintln!("readback ring: {:?}", ring.stats());

    assert_eq!(violations, 0, "our code allocated on the render thread");
    // Bounded: the per-frame driver cost is a small constant (encoder, pass, submission).
    let first = per_frame[0];
    let max = per_frame.iter().copied().fold(0.0, f64::max);
    assert!(
        max < 1000.0,
        "driver allocations per frame unbounded: {per_frame:?}"
    );
    // Not growing: no window is materially above the first (25 % + jitter).
    for (w, &p) in per_frame.iter().enumerate() {
        assert!(
            p <= first * 1.25 + 4.0,
            "driver allocations grow: window {w} {p:.1}/frame vs {first:.1}/frame"
        );
    }
    assert!(ring.stats().issued >= frames / 2);
}
