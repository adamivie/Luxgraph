//! Steady-state parallel evaluation allocates on *no* render-pool worker.
//!
//! `RtSection` counts per thread, so `tests/parallel.rs` only proves the calling worker is
//! allocation-free. Here every pool worker enters an RT section for its whole lifetime (via the
//! pool's start handler) and the process-wide violation counter must not move while large
//! frames are split across the workers (verification follow-up, docs/dev/M0-VERIFICATION.md).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, big_fixture, run};
use lux_core::rt::alloc::total_violations;
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::FrameCtx;
use lux_render::runtime::PAR_MIN;
use serde_json::json;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

#[test]
fn no_pool_worker_allocates_in_steady_state() {
    let fx = big_fixture(256, 160);
    let n = fx.stage.table().len as usize;
    assert!(
        n >= 2 * PAR_MIN,
        "stage too small to split across workers: {n}"
    );
    let mut g = G::default();
    g.node(1, "gen.noise", json!({}))
        .node(
            2,
            "gen.chase",
            json!({"scope": "all", "width": 3.0, "gap": 7.0, "softness": 0.5, "speed": 1.0}),
        )
        .node(3, "comp.blend", json!({"mode": "screen"}))
        .input(1, "out", 3, "a")
        .input(2, "out", 3, "b")
        .output(3, "out");
    let mut r = run(&fx, &g.build());

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .start_handler(|_| {
            // Whole-lifetime RT section on every worker; never exited.
            #[allow(clippy::mem_forget)]
            std::mem::forget(RtSection::enter());
        })
        .build()
        .unwrap();
    // Pay one-time per-worker lazies (parking mutex/condvar on macOS) before measuring.
    lux_render::pool::warm_pool(&pool);

    let delta = pool.install(|| {
        let ctx = FrameCtx {
            time: r.time,
            stage: &fx.stage.rt,
            slots: &r.slots,
        };
        // Warm-up: first-touch lazies on every worker.
        for _ in 0..8 {
            r.rt.eval(&ctx, &mut r.store, &pool);
        }
        let before = total_violations();
        for _ in 0..50 {
            assert!(r.rt.eval(&ctx, &mut r.store, &pool).is_some());
        }
        total_violations() - before
    });
    assert_eq!(
        delta, 0,
        "allocations on render-pool workers in steady state"
    );

    // Control: the measurement does see an allocation made on a pool worker.
    let control = pool.install(|| {
        let before = total_violations();
        rayon::join(
            || std::hint::black_box(vec![1u8; 64]).len(),
            || std::hint::black_box(vec![2u8; 64]).len(),
        );
        total_violations() - before
    });
    assert!(
        control >= 2,
        "guard did not count worker allocations: {control}"
    );
}
