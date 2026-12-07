//! Parallel evaluation over a large stage: results match the analytic values whether `eval` is
//! called from outside the render pool (one `install` per frame) or from inside it, and the
//! inside-the-pool path does not allocate on the calling worker.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, big_fixture, close, run};
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::FrameCtx;
use lux_render::runtime::PAR_MIN;
use serde_json::json;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

#[test]
fn large_frames_run_in_parallel_and_match() {
    let fx = big_fixture(128, 160);
    let n = fx.stage.table().len as usize;
    assert!(n >= 2 * PAR_MIN, "{n}");
    let mut g = G::default();
    g.node(
        1,
        "gen.gradient",
        json!({"mode": "pixel", "extend": "clamp"}),
    )
    .node(
        2,
        "gen.chase",
        json!({"scope": "all", "width": 3.0, "gap": 7.0, "softness": 0.0, "speed": 0.0}),
    )
    .node(3, "comp.blend", json!({"mode": "max"}))
    .input(1, "out", 3, "a")
    .input(2, "out", 3, "b")
    .output(3, "out");
    let mut r = run(&fx, &g.build());
    let check = |px: &[[f32; 5]]| {
        for (i, p) in px.iter().enumerate() {
            let u = i as f32 / (n - 1) as f32;
            let want = if i % 10 < 3 { 1.0 } else { u };
            assert!(close(p[0], want), "{i}: {} vs {want}", p[0]);
        }
    };
    // Outside the pool.
    check(&r.frame(&fx));
    // Inside the pool, allocation-free on the calling worker.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .unwrap();
    // Pay one-time per-worker lazies (parking mutex/condvar on macOS) before measuring.
    lux_render::pool::warm_pool(&pool);
    let (violations, px) = pool.install(|| {
        let ctx = FrameCtx {
            time: r.time,
            stage: &fx.stage.rt,
            slots: &r.slots,
        };
        r.rt.eval(&ctx, &mut r.store, &pool);
        let sec = RtSection::enter();
        for _ in 0..20 {
            r.rt.eval(&ctx, &mut r.store, &pool);
        }
        let v = sec.violations();
        let f = r.rt.eval(&ctx, &mut r.store, &pool).unwrap();
        let px: Vec<[f32; 5]> = (0..n)
            .map(|i| [f.r[i], f.g[i], f.b[i], f.w[i], f.a[i]])
            .collect();
        (v, px)
    });
    assert_eq!(violations, 0);
    check(&px);
}
