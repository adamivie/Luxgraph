//! Steady-state zero-allocation check of `GraphRuntime::eval` (02 §8.4 RT contract) with
//! `RtGuardAlloc` installed as the global allocator.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, fixture, run};
use lux_core::rt::alloc::guard_is_installed;
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::FrameCtx;
use serde_json::json;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

#[test]
fn eval_does_not_allocate() {
    assert!(guard_is_installed());
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.noise", json!({"octaves": 3}))
        .node(2, "gen.sparkle", json!({"density": 3.0}))
        .node(3, "comp.blend", json!({"mode": "screen", "opacity": 0.8}))
        .node(4, "ctl.lfo", json!({"shape": "smooth_random"}))
        .node(5, "fx.brightness", json!({"gamma": 2.2}))
        .node(6, "gen.chase", json!({"speed": 40.0}))
        .node(7, "sel.by_tag", json!({"tag": "matrix"}))
        .node(8, "comp.selection_mask", json!({}))
        .node(9, "comp.blend", json!({"mode": "max"}))
        .input(1, "out", 3, "a")
        .input(2, "out", 3, "b")
        .input(3, "out", 5, "in")
        .param(4, "out", 5, "amount")
        .input(6, "out", 8, "in")
        .input(7, "out", 8, "selection")
        .input(5, "out", 9, "a")
        .input(8, "out", 9, "b")
        .output(9, "out");
    let mut r = run(&fx, &g.build());
    // Warm up (first-touch lazies, thread-locals).
    for _ in 0..3 {
        r.advance(1.0 / 60.0);
        r.frame(&fx);
    }
    let sec = RtSection::enter();
    for _ in 0..50 {
        r.time.frame += 1;
        r.time.clip_t += 1.0 / 60.0;
        let ctx = FrameCtx {
            time: r.time,
            stage: &fx.stage.rt,
            slots: &r.slots,
        };
        let out = r.rt.eval(&ctx, &mut r.store, &r.pool);
        assert!(out.is_some());
    }
    assert_eq!(sec.violations(), 0, "GraphRuntime::eval allocated");
}
