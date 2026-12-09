//! GPU backend tests (gpu owner, M1d-interfaces §9): adapter selection, error scopes, binding-ABI
//! reflection, pipeline cache, frame upload/download, readback ring, and executor parity with
//! the CPU reference for every step kind.
//!
//! Every device test starts with `gpu_or_skip`: no adapter → a loud `GPU TEST SKIPPED` banner,
//! or a failure under `LUX_REQUIRE_GPU=1` (CI installs lavapipe). Reflection tests need no GPU.

mod gpu_support;

use std::time::{Duration, Instant};

use gpu_support::*;
use lux_core::Epoch;
use lux_graph::plan::{Lifetime, PlanStep};
use lux_graph::program::ValueRef;
use lux_graph::state::StateKey;
use lux_graph::wgsl::abi::IoBinding;
use lux_render::Frame;
use lux_render::gpu::frame::unpack_frame;
use lux_render::gpu::pipeline::{BindingKind, reflect};
use lux_render::gpu::readback::READBACK_DEPTH;
use lux_render::gpu::scope::capture;
use lux_render::gpu::testenv::{fresh_gpu_or_skip, gpu_or_skip};
use lux_render::gpu::{
    FrameEncoder, FrameUniform, GpuFrame, GpuRecorder, GpuValidationError, IoRef, PipelineCache,
    PipelineKey, ReadbackRing, TransientArena,
};

// ---------------------------------------------------------------------------------------------
// Reflection (no device)

#[test]
fn reflection_derives_layouts_from_wgsl() {
    let k = trail_kernel();
    let r = reflect(&k, Some(8), false).expect("trail kernel reflects");
    assert_eq!(r.workgroup, [256, 1, 1]);
    assert_eq!(r.groups[0].len(), 3);
    assert!(matches!(
        r.groups[0][0].kind,
        BindingKind::Uniform { size: 64 }
    ));
    assert!(matches!(
        r.groups[0][1].kind,
        BindingKind::Uniform { size: 48 }
    ));
    assert_eq!(r.groups[0][2].kind, BindingKind::StorageRead);
    assert!(r.groups[1].is_empty());
    let kinds: Vec<_> = r.groups[2].iter().map(|b| b.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            BindingKind::StorageRead,
            BindingKind::StorageRead,
            BindingKind::StorageRead,
            BindingKind::StorageRead,
            BindingKind::StorageReadWrite,
            BindingKind::StorageReadWrite,
        ]
    );
    assert_eq!(r.storage_buffers, 7);
    // Limit enforcement.
    let err = reflect(&k, Some(6), false).unwrap_err();
    assert!(matches!(err, GpuValidationError::Layout(_)), "{err}");
}

#[test]
fn reflection_rejects_abi_mismatch() {
    // io says FrameOut only; the WGSL declares an input frame as well.
    let mut k = gain_kernel();
    k.io = [IoBinding::FrameOut].into();
    let err = reflect(&k, None, false).unwrap_err();
    assert!(
        matches!(&err, GpuValidationError::Layout(m) if m.contains("expands to 2")),
        "{err}"
    );
    // Wrong access mode in group 2.
    let mut k = gain_kernel();
    k.io = [IoBinding::FrameOut, IoBinding::FrameOut].into();
    assert!(matches!(
        reflect(&k, None, false),
        Err(GpuValidationError::Layout(_))
    ));
    // Workgroup metadata differs from the WGSL.
    let mut k = gain_kernel();
    k.workgroup = [64, 1, 1];
    assert!(matches!(
        reflect(&k, None, false),
        Err(GpuValidationError::Layout(m)) if m.contains("workgroup")
    ));
    // Entry point missing.
    let mut k = gain_kernel();
    k.entry = "nope";
    assert!(matches!(
        reflect(&k, None, false),
        Err(GpuValidationError::Layout(m)) if m.contains("entry point")
    ));
}

#[test]
fn reflection_reports_wgsl_errors_with_position_and_node() {
    let mut k = gain_kernel();
    k.source = k
        .source
        .replace("let p = in_rgbw[i];", "let p = in_rgbw[i] +;");
    let line = k
        .source
        .lines()
        .position(|l| l.contains("in_rgbw[i] +;"))
        .expect("line") as u32
        + 1;
    match reflect(&k, None, false) {
        Err(GpuValidationError::Shader {
            line: l,
            column,
            node,
            message,
        }) => {
            assert_eq!(l, line, "{message}");
            assert!(column > 0);
            assert_eq!(node, Some(lux_core::id::NodeId::from_u128(0x5eed)));
        }
        other => panic!("expected shader error, got {other:?}"),
    }
    // Validation (type) error, not a parse error.
    let mut k = gain_kernel();
    k.source = k
        .source
        .replace("store(i, c, in_a[i]);", "store(i, c, 1u);");
    assert!(matches!(
        reflect(&k, None, false),
        Err(GpuValidationError::Shader { .. })
    ));
}

#[test]
fn pipeline_key_tracks_source_layout_and_caps() {
    let a = gain_kernel();
    let caps = lux_graph::caps::EngineCaps::cpu(2);
    let mut b = a.clone();
    b.io = [IoBinding::FieldIn, IoBinding::FrameOut].into();
    let mut c = a.clone();
    c.source.push(' ');
    let gpu_caps = lux_graph::caps::EngineCaps {
        backend: lux_graph::caps::BackendKind::Gpu,
        ..caps
    };
    let k = PipelineKey::of(&a, &caps);
    assert_eq!(k, PipelineKey::of(&a.clone(), &caps));
    assert_ne!(k, PipelineKey::of(&b, &caps));
    assert_ne!(k, PipelineKey::of(&c, &caps));
    assert_ne!(k, PipelineKey::of(&a, &gpu_caps));
}

// ---------------------------------------------------------------------------------------------
// Device

#[test]
fn context_reports_sane_caps() {
    let Some(gpu) = gpu_or_skip("context_reports_sane_caps") else {
        return;
    };
    let c = gpu.caps;
    assert!(c.max_storage_buffers_per_stage >= 4, "{c:?}");
    assert!(c.max_workgroup_size_x >= 256, "{c:?}");
    assert!(c.max_workgroups_per_dimension >= 65_535, "{c:?}");
    assert!(!gpu.is_lost());
    eprintln!("GPU under test: {}", gpu.describe());
}

#[test]
fn error_scopes_capture_instead_of_panicking() {
    let Some(gpu) = gpu_or_skip("error_scopes_capture_instead_of_panicking") else {
        return;
    };
    let before = gpu.uncaptured_errors();
    // MAP_READ may only be combined with COPY_DST: a validation error.
    let r = capture(&gpu.device, || {
        gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("invalid"),
            size: 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    });
    assert!(matches!(r, Err(GpuValidationError::Validation(_))), "{r:?}");
    assert_eq!(gpu.uncaptured_errors(), before);
    assert!(
        capture(&gpu.device, || {
            gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("valid"),
                size: 16,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        })
        .is_ok()
    );
}

#[test]
fn device_loss_is_reported_and_never_blocks_render() {
    // A private device: losing the shared one would break every other test.
    let Some(gpu) = fresh_gpu_or_skip("device_loss_is_reported_and_never_blocks_render") else {
        return;
    };
    let n = 256u32;
    let cache = PipelineCache::new();
    let pk = plasma_kernel(42);
    let plasma = compile(&gpu, &cache, &pk);
    let plan = plan(
        vec![
            PlanStep::ComposeParams,
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::ReadbackIssue { src: 0, ring: 0 },
        ],
        vec![frame_res(Lifetime::Exported, 0)],
    );
    let arena = TransientArena::try_build(&gpu.device, &plan.transient, 1, n).expect("arena");
    let cols = columns(&gpu, n);
    let mut rt = Build {
        gpu: &gpu,
        plan,
        kernels: vec![bind(plasma, &pk, &[IoRef::Res(0)])],
        pixels: n,
        columns: &cols,
        arena: &arena,
        exported: 0,
        control_regs: 0,
        epoch: Epoch(7),
    }
    .run();
    gpu.note_epoch(Epoch(7));
    run_frame(&gpu, &mut rt, 0.0);
    assert!(!gpu.is_lost());
    assert!(gpu.take_lost_event().is_none());

    gpu.simulate_loss();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gpu.is_lost() && Instant::now() < deadline {
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        std::thread::yield_now();
    }
    assert!(gpu.is_lost(), "loss not reported");
    let ev = gpu.take_lost_event().expect("lost event");
    assert_eq!(ev.epoch, Epoch(7));
    eprintln!("device lost: {}", ev.reason);

    // Render keeps ticking on a lost device: no panic and no wait.
    let t = Instant::now();
    for i in 0..30 {
        run_frame(&gpu, &mut rt, i as f32);
    }
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "render blocked on a lost device: {:?}",
        t.elapsed()
    );
}

#[test]
fn pipeline_cache_hits_misses_and_trims() {
    let Some(gpu) = gpu_or_skip("pipeline_cache_hits_misses_and_trims") else {
        return;
    };
    let cache = PipelineCache::new();
    let caps = caps(&gpu);
    let a = cache.get_or_create(&gpu, &gain_kernel(), &caps).expect("a");
    let a2 = cache
        .get_or_create(&gpu, &gain_kernel(), &caps)
        .expect("a2");
    assert!(std::sync::Arc::ptr_eq(&a, &a2));
    let s = cache.stats();
    assert_eq!((s.hits, s.misses, s.entries), (1, 1, 1));
    cache.trim(2); // generation 0 closes; `a` used in it → kept
    cache
        .get_or_create(&gpu, &plasma_kernel(1), &caps)
        .expect("b");
    cache.trim(2); // gen 1 closes; a (gen 0) still within 2
    assert_eq!(cache.stats().entries, 2);
    cache.trim(2); // gen 2: a (0) dropped, b (1) kept
    assert_eq!(cache.stats().entries, 1);
    cache.trim(2);
    assert_eq!(cache.stats().entries, 0);
    // The program holding `a` keeps it alive.
    assert!(a.workgroup == [256, 1, 1]);
    // Invalid kernels are errors, never panics, and are not cached.
    let mut bad = gain_kernel();
    bad.source = bad.source.replace("fn main", "fn main_x");
    assert!(cache.get_or_create(&gpu, &bad, &caps).is_err());
    assert_eq!(cache.stats().entries, 0);
}

#[test]
fn frame_upload_download_roundtrip() {
    let Some(gpu) = gpu_or_skip("frame_upload_download_roundtrip") else {
        return;
    };
    let n = 1000;
    let mut src = Frame::new(n);
    {
        let mut m = src.view_mut();
        for i in 0..n {
            let x = i as f32 / n as f32;
            m.set(i, [x * 64.0, 1.0 - x, x * x, 0.5, x]);
        }
    }
    let f = GpuFrame::new(&gpu.device, n as u32);
    f.upload(&gpu.queue, &src);
    let back = download(&gpu, &f);
    // CPU-side conversion (both ways) is correctly rounded: ≤ ½ f16 ULP per value; we allow
    // the full ULP the WGSL table allows a GPU-side conversion.
    let mut tol = Frame::new(n);
    {
        let (s, mut t) = (src.view(), tol.view_mut());
        for i in 0..n {
            t.set(i, [s.r[i], s.g[i], s.b[i], s.w[i], s.a[i]].map(f16_ulp));
        }
    }
    if let Err(e) = check_within(&src, &back, &tol) {
        panic!("{e}");
    }
    // Empty frames are legal.
    let e = GpuFrame::new(&gpu.device, 0);
    e.upload(&gpu.queue, &Frame::new(0));
    assert_eq!(download(&gpu, &e).len(), 0);
}

// ---------------------------------------------------------------------------------------------
// Readback ring

/// Waits until the GPU has finished every submission **and** every map callback of `ring` has
/// run. The device is shared by the tests of this binary, which run in parallel: when this
/// thread's `poll(Wait)` returns, another thread's `poll` may still be running our map
/// callback (wgpu fires callbacks outside its lock), so the entry still reads pending for a
/// moment. Bounded: a callback that never runs is a failure, not a hang.
#[allow(
    clippy::expect_used,
    reason = "test helper: a failed poll fails the test"
)]
fn settle(gpu: &lux_render::gpu::GpuContext, ring: &ReadbackRing) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        gpu.device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        if ring.pending() == 0 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{} readback map callback(s) never ran",
            ring.pending()
        );
        std::thread::yield_now();
    }
}

#[test]
fn readback_ring_never_waits_and_drops_stale_epochs() {
    let Some(gpu) = gpu_or_skip("readback_ring_never_waits_and_drops_stale_epochs") else {
        return;
    };
    let n = 64u32;
    let frame = GpuFrame::new(&gpu.device, n);
    let mut ring = ReadbackRing::new(&gpu.device, u64::from(n) * 12);
    let mut out = vec![0u8; ring.bytes() as usize];
    let mut src = Frame::new(n as usize);

    let mut tick = |value: f32, epoch: Epoch, ring: &mut ReadbackRing| -> bool {
        src.view_mut().r.fill(value);
        src.view_mut().a.fill(1.0);
        frame.upload(&gpu.queue, &src);
        let mut enc = FrameEncoder::new(&gpu.device);
        let issued = ring.issue_frame(enc.encoder(), &frame, epoch);
        enc.submit(&gpu.queue);
        issued
    };

    // try_consume returns immediately whether or not the GPU is done.
    assert!(tick(1.0, Epoch(1), &mut ring));
    let t = Instant::now();
    let _ = ring.try_consume(Epoch(1), &mut out);
    assert!(
        t.elapsed() < Duration::from_millis(50),
        "try_consume waited"
    );

    // Drain: wait for the GPU outside the ring, then the next consume delivers the newest.
    for v in [2.0, 3.0] {
        tick(v, Epoch(1), &mut ring);
    }
    settle(&gpu, &ring);
    assert!(ring.try_consume(Epoch(1), &mut out));
    let mut f = Frame::new(n as usize);
    unpack_frame(&out, n as usize, &mut f.view_mut());
    assert_eq!(f.view().r[0], 3.0, "newest entry wins");
    assert_eq!(ring.in_flight(), 0, "superseded entries were recycled");

    // An entry of an older epoch is discarded, never delivered.
    tick(5.0, Epoch(1), &mut ring);
    settle(&gpu, &ring);
    assert!(!ring.try_consume(Epoch(2), &mut out));
    assert!(ring.stats().discarded >= 1);
    assert_eq!(ring.in_flight(), 0);

    // All entries busy → the issue is skipped and counted, nothing blocks.
    for _ in 0..READBACK_DEPTH {
        assert!(tick(7.0, Epoch(3), &mut ring));
    }
    assert!(!tick(8.0, Epoch(3), &mut ring));
    assert_eq!(ring.stats().skipped_busy, 1);
    settle(&gpu, &ring);
    assert!(ring.try_consume(Epoch(3), &mut out));
    unpack_frame(&out, n as usize, &mut f.view_mut());
    assert_eq!(f.view().r[0], 7.0);
}

#[test]
fn readback_ring_reports_when_every_entry_is_in_flight() {
    let Some(gpu) = gpu_or_skip("readback_ring_reports_when_every_entry_is_in_flight") else {
        return;
    };
    let n = 16u32;
    let frame = GpuFrame::new(&gpu.device, n);
    let mut ring = ReadbackRing::new(&gpu.device, u64::from(n) * 12);
    assert!(!ring.all_pending());
    // Issued but not yet submitted: the maps cannot have completed (deterministic, whatever
    // other threads poll).
    let mut enc = FrameEncoder::new(&gpu.device);
    for k in 0..READBACK_DEPTH {
        assert!(
            !ring.all_pending(),
            "{k} of {READBACK_DEPTH} entries in flight"
        );
        assert!(ring.issue_frame(enc.encoder(), &frame, Epoch(1)));
    }
    assert!(ring.all_pending(), "the GPU is behind by the whole ring");
    enc.submit(&gpu.queue);
    settle(&gpu, &ring);
    assert!(!ring.all_pending(), "finished frames free the ring");
}

#[test]
fn readback_ring_delivers_at_a_fixed_latency() {
    let Some(gpu) = gpu_or_skip("readback_ring_delivers_at_a_fixed_latency") else {
        return;
    };
    let n = 16u32;
    let frame = GpuFrame::new(&gpu.device, n);
    let mut ring = ReadbackRing::with_depth(&gpu.device, u64::from(n) * 12, 4);
    assert_eq!(ring.depth(), 4);
    let mut out = vec![0u8; ring.bytes() as usize];
    let mut src = Frame::new(n as usize);
    for v in [1.0f32, 2.0, 3.0] {
        src.view_mut().r.fill(v);
        src.view_mut().a.fill(1.0);
        frame.upload(&gpu.queue, &src);
        let mut enc = FrameEncoder::new(&gpu.device);
        assert!(ring.issue_frame(enc.encoder(), &frame, Epoch(1)));
        enc.submit(&gpu.queue);
    }
    assert_eq!(ring.last_seq(), 3);
    settle(&gpu, &ring);
    assert!(ring.is_mapped(2) && ring.is_mapped(3));
    // Up to issue 1: issue 1 is delivered, the newer completed ones wait their turn.
    assert_eq!(ring.try_consume_upto(Epoch(1), 1, &mut out), Some(1));
    let mut f = Frame::new(n as usize);
    unpack_frame(&out, n as usize, &mut f.view_mut());
    assert_eq!(f.view().r[0], 1.0);
    assert!(ring.is_mapped(2) && ring.is_mapped(3), "newer entries kept");
    assert_eq!(
        ring.try_consume_upto(Epoch(1), 1, &mut out),
        None,
        "nothing new is due"
    );
    // Up to issue 3: the newest due wins, the older one is discarded.
    assert_eq!(ring.try_consume_upto(Epoch(1), 3, &mut out), Some(3));
    unpack_frame(&out, n as usize, &mut f.view_mut());
    assert_eq!(f.view().r[0], 3.0);
    assert_eq!(ring.in_flight(), 0);
}

// ---------------------------------------------------------------------------------------------
// Executor parity (CPU reference = oracle)

fn uniforms(rt: &mut lux_render::gpu::GpuGraphRuntime, p0: [f32; 4], p1: [f32; 4]) {
    let u = rt.uniforms_mut();
    u[..4].copy_from_slice(&p0);
    u[4..8].copy_from_slice(&p1);
}

fn run_frame(gpu: &lux_render::gpu::GpuContext, rt: &mut lux_render::gpu::GpuGraphRuntime, t: f32) {
    rt.set_frame(FrameUniform {
        t,
        ..FrameUniform::default()
    });
    let mut enc = FrameEncoder::new(&gpu.device);
    rt.record(&mut enc);
    enc.submit(&gpu.queue);
}

#[test]
fn executor_kernels_sanitize_and_readback_match_cpu() {
    let Some(gpu) = gpu_or_skip("executor_kernels_sanitize_and_readback_match_cpu") else {
        return;
    };
    let n = 777u32; // not a multiple of the workgroup
    let cache = PipelineCache::new();
    let (pk, gk) = (plasma_kernel(0), gain_kernel());
    let plasma = compile(&gpu, &cache, &pk);
    let gain = compile(&gpu, &cache, &gk);
    let plan = plan(
        vec![
            PlanStep::ComposeParams,
            PlanStep::Clear {
                res: 1,
                domain_complement: true,
            },
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::GpuKernel { kernel: 1 },
            PlanStep::Sanitize { res: 1 },
            PlanStep::ReadbackIssue { src: 1, ring: 0 },
        ],
        vec![
            frame_res(Lifetime::Transient { first: 2, last: 3 }, 0),
            frame_res(Lifetime::Exported, 0),
        ],
    );
    let arena = TransientArena::try_build(&gpu.device, &plan.transient, 1, n).expect("arena");
    let cols = columns(&gpu, n);
    let mut rt = Build {
        gpu: &gpu,
        plan: plan.clone(),
        kernels: vec![
            bind(plasma, &pk, &[IoRef::Res(0)]),
            bind(gain, &gk, &[IoRef::Res(0), IoRef::Res(1)]),
        ],
        pixels: n,
        columns: &cols,
        arena: &arena,
        exported: 0,
        control_regs: 0,
        epoch: Epoch(4),
    }
    .run();

    for (gain_k, t) in [(1.0f32, 0.25f32), (100.0, 1.5)] {
        let p0 = [6.0, 0.25, gain_k, 0.75];
        uniforms(&mut rt, p0, [0.0; 4]);
        run_frame(&gpu, &mut rt, t);
        let out = download(&gpu, arena.exported(0).expect("exported"));
        // CPU reference: plasma → gain → sanitize (clamp to [0, 64], α to [0, 1]), with the
        // per-element bound derived from the WGSL accuracy table (gpu_support::chain_tol).
        let (want, tol) = plasma_gain_ref(n, p0, gain_k, t);
        if let Err(e) = check_within(&want, &out, &tol) {
            panic!("gain {gain_k}: {e}");
        }
        // Amplification really saturates: the sanitize clamp is exercised, not just scaling.
        if gain_k > 1.0 {
            let v = out.view();
            let max = lux_graph::params::FRAME_MAX;
            assert!(v.r.contains(&max), "bright plasma clamps");
            assert!(
                v.r.iter().any(|&r| r > 1.0 && r < max),
                "mid plasma amplified"
            );
        }
    }
    // The readback of the exported frame arrives on a later tick, never blocking this one.
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let ring = rt.rings().next().expect("ring");
    assert!(ring.stats().issued >= 2);
    // The per-frame uniforms went through the upload belt, not per-call staging buffers.
    let up = rt.upload_stats();
    assert!(up.staged > 0 && up.fallback == 0, "{up:?}");
}

#[test]
fn executor_fill_feedback_and_state_follow_cpu_semantics() {
    let Some(gpu) = gpu_or_skip("executor_fill_feedback_and_state_follow_cpu_semantics") else {
        return;
    };
    let n = 300u32;
    let cache = PipelineCache::new();
    let (tk, ck) = (trail_kernel(), counter_kernel());
    let trail = compile(&gpu, &cache, &tk);
    let counter = compile(&gpu, &cache, &ck);
    // r0 = fill(control 0), r1 = feedback read, r2 = trail(r0, r1) → exported; r3 = counter.
    let plan = plan(
        vec![
            PlanStep::ComposeParams,
            PlanStep::FeedbackRead { fb: 0, dst: 1 },
            PlanStep::Fill {
                src: ValueRef::ControlGray(0),
                dst: 0,
            },
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::GpuKernel { kernel: 1 },
            PlanStep::FeedbackWrite {
                fb: 0,
                src: Some(2),
            },
        ],
        vec![
            frame_res(Lifetime::Transient { first: 2, last: 3 }, 0),
            frame_res(Lifetime::Transient { first: 1, last: 3 }, 0),
            frame_res(Lifetime::Exported, 0),
            frame_res(Lifetime::Pinned, 0),
        ],
    );
    let arena = TransientArena::try_build(&gpu.device, &plan.transient, 1, n).expect("arena");
    let cols = columns(&gpu, n);
    let key = StateKey {
        instance: lux_graph::GraphInstanceId(1),
        node: lux_core::id::NodeId::from_u128(9),
        slot: 0,
        signature: 1,
    };
    let mut rt = Build {
        gpu: &gpu,
        plan,
        kernels: vec![
            bind(trail, &tk, &[IoRef::Res(0), IoRef::Res(1), IoRef::Res(2)]),
            bind(
                counter,
                &ck,
                &[
                    IoRef::State {
                        key,
                        bytes: u64::from(n) * 4,
                    },
                    IoRef::Res(3),
                ],
            ),
        ],
        pixels: n,
        columns: &cols,
        arena: &arena,
        exported: 0,
        control_regs: 1,
        epoch: Epoch(1),
    }
    .run();

    // CPU model of the same program.
    let k = 0.5f32;
    let mut prev = 0.0f32; // feedback store starts black
    for (frame, input) in [1.0f32, 0.0, 0.0, 0.25].into_iter().enumerate() {
        uniforms(&mut rt, [0.0; 4], [k, 0.0, 0.0, 0.0]);
        rt.controls_mut()[0] = [input, 0.0, 0.0, 0.0];
        run_frame(&gpu, &mut rt, 0.0);
        let want = input.max(prev * k);
        prev = want;
        let out = download(&gpu, arena.exported(0).expect("exported"));
        let v = out.view();
        for i in [0usize, 150, 299] {
            assert!(
                (v.r[i] - want).abs() <= F16_TOL,
                "frame {frame}: r {} vs {want}",
                v.r[i]
            );
            assert_eq!(v.w[i], 0.0, "ControlGray fills w = 0");
            // α: fill is 1, so max(1, ·) = 1.
            assert_eq!(v.a[i], 1.0);
        }
    }
    // Kernel state persisted across 4 frames; carried on rebuild by key.
    let mut carried = rt.take_persistent();
    assert_eq!(carried.len(), 1);
    assert_eq!(carried[0].0, key);
    carried.clear();
}

/// Every pipeline the cache creates is executed once on the build side before it is returned
/// (`gpu::warm`, task #60); a cache hit does not run it again. Fresh device: the counters are
/// this test's alone.
#[test]
fn pipeline_cache_warms_each_created_pipeline_once() {
    let Some(gpu) = fresh_gpu_or_skip("pipeline_cache_warms_each_created_pipeline_once") else {
        return;
    };
    let cache = PipelineCache::new();
    let caps = caps(&gpu);
    let before = gpu.warm_stats();
    let a = cache.get_or_create(&gpu, &gain_kernel(), &caps).expect("a");
    let after_miss = gpu.warm_stats();
    assert_eq!(after_miss.warmed, before.warmed + 1, "{after_miss:?}");
    assert_eq!(after_miss.failures, 0);
    let a2 = cache
        .get_or_create(&gpu, &gain_kernel(), &caps)
        .expect("a2");
    assert!(std::sync::Arc::ptr_eq(&a, &a2));
    assert_eq!(gpu.warm_stats(), after_miss, "a hit is not warmed again");
    // A kernel with fixed-size uniform blocks and runtime arrays warms with its reflected sizes.
    cache
        .get_or_create(&gpu, &plasma_kernel(7), &caps)
        .expect("b");
    let s = gpu.warm_stats();
    assert_eq!((s.warmed, s.failures), (after_miss.warmed + 1, 0));
    // The device's built-in kernels are warmed when first created (sanitize, gather, mip).
    gpu.system_kernels().expect("system kernels");
    let s2 = gpu.warm_stats();
    assert_eq!((s2.warmed, s2.failures), (s.warmed + 3, 0));
}

/// A warm-up never binds a live buffer: only sampled texture views and samplers may be live
/// (`WarmGroup::bound`), so it cannot write a running epoch's state.
#[test]
fn warm_up_refuses_live_buffers() {
    let Some(gpu) = gpu_or_skip("warm_up_refuses_live_buffers") else {
        return;
    };
    let cache = PipelineCache::new();
    let k = cache
        .get_or_create(&gpu, &gain_kernel(), &caps(&gpu))
        .expect("kernel");
    let live = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("live"),
        size: 1024,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let mut w = lux_render::gpu::Warmup::new(&gpu);
    let bound = [wgpu::BindGroupEntry {
        binding: 0,
        resource: live.as_entire_binding(),
    }];
    let err = k
        .record_warm(&mut w, &bound)
        .expect_err("a live buffer must be refused");
    assert!(err.to_string().contains("live buffer"), "{err}");
    assert!(w.is_empty());
}
