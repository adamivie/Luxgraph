//! The first frames of a GPU epoch stay within the Render budget (task #60, 02 §6.14).
//!
//! Every engine start on the GPU backend used to log `render stalled; output applies the stall
//! policy` (≈ 0.3 s on lavapipe): the driver finished its pipeline compiles — lavapipe JITs
//! every shader with LLVM, and its texture functions per texture/sampler state, on first use —
//! inside Render's first submits of the epoch. Pipelines are now executed once on the build side
//! (`lux_render::gpu::warm`) before the show reaches Render.
//!
//! The check drives the real Render tick ([`Offline`], synchronous GPU latency, so a tick's wall
//! time includes the GPU work it waits for) on a **fresh device** — nothing compiled or warmed
//! before in this process — and requires every one of the first frames, the epoch's first GPU
//! submits included, to stay below the Supervisor's Render stall threshold.
//!
//! One test per binary (`cargo test` runs test binaries one at a time), so no other test
//! competes for the CPU a software adapter executes the frames on. Needs an adapter: CI runs it
//! on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere it skips loudly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use common::{TempDir, copy_dir};
use lux_engine::gpu_show::Latency;
use lux_engine::supervisor::render_stall_ns;
use lux_engine::{EngineOptions, Offline, Prepared, prepare};
use lux_graph::caps::BackendKind;
use lux_render::gpu::GpuContext;
use lux_render::gpu::testenv::fresh_gpu_or_skip;

/// Frames checked per project: the boot epoch's first GPU submits and a few more.
const FRAMES: usize = 24;

/// `examples/<name>` copied into `dir`, compiled for `ctx` (first epoch, playing).
fn prepared(dir: &Path, name: &str, ctx: &Arc<GpuContext>) -> Prepared {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name);
    let project = dir.join(name);
    copy_dir(&src, &project);
    let mut opts = EngineOptions::new(&project);
    opts.play = true;
    // (On the CPU, neon-garden's shader nodes are errors; it is compiled for the GPU below.)
    let mut p = prepare(&opts).unwrap();
    p.compiler.reset();
    p.compiler
        .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
    p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    assert_eq!(
        p.swap.show.backend,
        BackendKind::Gpu,
        "{name} must run on the GPU"
    );
    p
}

#[test]
fn first_gpu_frames_stay_within_the_render_stall_threshold() {
    // A cold driver, as on a first start, in CI and in the Studio e2e fixture (fresh cache
    // dirs): Mesa's on-disk shader cache would otherwise hand back code compiled by an earlier
    // run and hide the first-use cost.
    // SAFETY: the only test of this binary; set before any device (and driver thread) exists.
    unsafe { std::env::set_var("MESA_SHADER_CACHE_DISABLE", "true") };
    for name in ["first-light", "neon-garden"] {
        // A device of its own per project: no pipeline was created or used on it before.
        let Some(ctx) =
            fresh_gpu_or_skip("first_gpu_frames_stay_within_the_render_stall_threshold")
        else {
            return;
        };
        let dir = TempDir::new("gpu-first-frames");
        let p = prepared(dir.path(), name, &ctx);
        let warm = ctx.warm_stats();
        assert_eq!(warm.failures, 0, "{name}: a warm-up batch was rejected");
        assert!(warm.warmed > 0, "{name}: no pipeline was warmed at build");
        let threshold = render_stall_ns(p.render_hz);
        let (mut off, _reader) = Offline::new(p, 2).unwrap();
        // Wall time of each tick (the offline clock is virtual: `FrameStats` times read 0).
        let mut ticks = Vec::with_capacity(FRAMES);
        for _ in 0..FRAMES {
            let t0 = Instant::now();
            off.tick();
            ticks.push(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
            off.housekeeping();
        }
        let gpu = off.gpu_stats().expect("the epoch renders on the GPU");
        assert!(gpu.submitted >= FRAMES as u64, "{name}: {gpu:?}");
        assert_eq!(off.node_faults(), 0, "{name}");
        let worst = ticks.iter().copied().max().unwrap_or(0);
        let ms: Vec<f64> = ticks.iter().map(|&t| t as f64 / 1e6).collect();
        eprintln!("{name}: first {FRAMES} Render ticks (ms): {ms:.2?}");
        assert!(
            worst < threshold,
            "{name}: a first-frame Render tick took {:.1} ms, over the {:.0} ms stall threshold \
             (the driver's pipeline first-use work ran on Render; ticks in ms: {ms:.1?}; {})",
            worst as f64 / 1e6,
            threshold as f64 / 1e6,
            ctx.describe()
        );
    }
}
