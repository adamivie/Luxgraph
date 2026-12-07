//! Feedback (02 §6.7, M1d §9): the read half returns the value written one tick earlier, the
//! first tick reads transparent black, and a feedback loop (`x → mix(x, fb(x))`) is a legal
//! cycle.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{G, fixture};
use lux_graph::program::Step;
use serde_json::json;

#[test]
fn feedback_delays_one_tick() {
    let fx = fixture();
    let mut direct = G::default();
    direct
        .node(1, "gen.rainbow", json!({"speed": 0.7}))
        .output(1, "out");
    let mut delayed = G::default();
    delayed
        .node(1, "gen.rainbow", json!({"speed": 0.7}))
        .node(2, "struct.feedback", json!({}))
        .input(1, "out", 2, "in")
        .output(2, "out");
    let mut a = common::run(&fx, &direct.build());
    let mut b = common::run(&fx, &delayed.build());
    assert!(
        b.rt.program()
            .steps
            .iter()
            .any(|s| matches!(s, Step::FeedbackWrite { .. }))
    );
    let mut prev: Option<Vec<[f32; 5]>> = None;
    for _ in 0..4 {
        a.advance(1.0 / 60.0);
        b.advance(1.0 / 60.0);
        let fa = a.frame(&fx);
        let fb = b.frame(&fx);
        match &prev {
            None => assert!(fb.iter().all(|p| p.iter().all(|&x| x == 0.0))),
            Some(p) => assert_eq!(&fb, p),
        }
        prev = Some(fa);
    }
}

#[test]
fn feedback_cycle_is_legal() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({}))
        .node(2, "comp.blend", json!({}))
        .node(3, "struct.feedback", json!({}))
        .input(1, "out", 2, "a")
        .input(3, "out", 2, "b")
        .input(2, "out", 3, "in")
        .output(2, "out");
    let (ci, _) = common::compile_with(&fx, &g.build(), &lux_graph::NodeRegistry::builtin());
    let codes: Vec<_> = ci
        .program
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .collect();
    assert!(
        !codes.iter().any(|c| c.starts_with("E02") && c != "E0207"),
        "{codes:?}"
    );
    assert!(
        ci.program
            .steps
            .iter()
            .any(|s| matches!(s, Step::FeedbackRead { .. }))
    );
}
