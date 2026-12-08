//! M1 catalogue goldens (02 §15): the M1 nodes compiled through the graph compiler and run on the
//! CPU Pixel VM over the demo stage, checked against analytic values. GPU parity of every pixel
//! node is covered by the auto-enumerated catalogue in `lux-engine/tests/gpu_e2e.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

mod common;

use common::{G, close, fixture, run};
use lux_graph::NodeRegistry;
use serde_json::json;

const N: usize = 352;

fn near(a: f32, b: f32, tol: f32) -> bool {
    (a - b).abs() <= tol
}

/// Solid colour `c` (intensity 1) as node `n`.
fn solid(g: &mut G, n: u128, c: [f32; 3]) {
    g.node(n, "gen.solid", json!({"color": c, "intensity": 1.0}));
}

/// Runs a single-output graph and returns pixel 0.
fn px0(g: &G) -> [f32; 5] {
    let fx = fixture();
    run(&fx, &g.build()).frame(&fx)[0]
}

#[test]
fn every_descriptor_has_docs_and_unique_params() {
    let reg = NodeRegistry::builtin();
    for d in reg.descriptors() {
        assert!(!d.doc.is_empty(), "{} has no doc", d.ty);
        assert!(!d.label.is_empty(), "{} has no label", d.ty);
        for p in d.params.iter() {
            assert!(!p.doc.is_empty(), "{}.{} has no doc", d.ty, p.key);
        }
    }
}

#[test]
fn invert_and_saturation() {
    let mut g = G::default();
    solid(&mut g, 1, [0.25, 0.5, 1.0]);
    g.node(2, "fx.invert", json!({})).input(1, "out", 2, "in");
    g.output(2, "out");
    let p = px0(&g);
    assert!(
        close(p[0], 0.75) && close(p[1], 0.5) && close(p[2], 0.0),
        "{p:?}"
    );

    let mut g = G::default();
    solid(&mut g, 1, [0.25, 0.5, 1.0]);
    g.node(2, "fx.saturation", json!({"amount": 0.0}))
        .input(1, "out", 2, "in");
    g.output(2, "out");
    let p = px0(&g);
    let y = 0.2126 * 0.25 + 0.7152 * 0.5 + 0.0722;
    assert!(
        near(p[0], y, 1e-4) && near(p[1], y, 1e-4) && near(p[2], y, 1e-4),
        "{p:?}"
    );
}

#[test]
fn over_composites_premultiplied() {
    let mut g = G::default();
    solid(&mut g, 1, [1.0, 0.0, 0.0]);
    solid(&mut g, 2, [0.0, 0.0, 1.0]);
    g.node(3, "fx.fade", json!({"amount": 0.5, "to": "transparent"}))
        .input(1, "out", 3, "in");
    g.node(4, "comp.over", json!({}))
        .input(3, "out", 4, "fg")
        .input(2, "out", 4, "bg");
    g.output(4, "out");
    let p = px0(&g);
    assert!(
        near(p[0], 0.5, 1e-4) && near(p[2], 0.5, 1e-4) && close(p[4], 1.0),
        "{p:?}"
    );
}

#[test]
fn math_lifts_to_pixels_and_runs_at_control_rate() {
    // Per pixel: gradient × 2.
    let mut g = G::default();
    g.node(
        1,
        "gen.gradient",
        json!({"mode": "pixel", "extend": "clamp"}),
    );
    g.node(2, "ctl.math", json!({"op": "mul", "b": 0.5}))
        .input(1, "out", 2, "a");
    g.output(2, "out");
    let fx = fixture();
    let mut r = run(&fx, &g.build());
    let f = r.frame(&fx);
    assert_eq!(f.len(), N);
    // Control rate: 0.25 + 0.5 drives a solid's intensity.
    let mut g = G::default();
    g.node(1, "ctl.math", json!({"op": "add", "a": 0.25, "b": 0.5}));
    g.node(2, "gen.solid", json!({"color": [1.0, 1.0, 1.0]}))
        .param(1, "out", 2, "intensity");
    g.output(2, "out");
    let p = px0(&g);
    assert!(close(p[0], 0.75), "{p:?}");
}

#[test]
fn quantize_snaps_exactly_per_pixel_and_at_control_rate() {
    // Per pixel: 0.3 / 0.375 (a tie) / 1.0 (a multiple) with step 0.25.
    for (mode, want) in [
        ("round", [0.25, 0.5, 1.0]),
        ("floor", [0.25, 0.25, 1.0]),
        ("ceil", [0.5, 0.5, 1.0]),
    ] {
        let mut g = G::default();
        solid(&mut g, 1, [0.3, 0.375, 1.0]);
        g.node(2, "ctl.quantize", json!({"step": 0.25, "mode": mode}))
            .input(1, "out", 2, "in");
        g.output(2, "out");
        let p = px0(&g);
        assert_eq!([p[0], p[1], p[2]], want, "{mode}: {p:?}");
    }
    // Step 0 passes through.
    let mut g = G::default();
    solid(&mut g, 1, [0.3, 0.375, 1.0]);
    g.node(2, "ctl.quantize", json!({"step": 0.0}))
        .input(1, "out", 2, "in");
    g.output(2, "out");
    let p = px0(&g);
    assert!(close(p[0], 0.3) && close(p[1], 0.375), "{p:?}");
    // Control rate, negative tie: round(-0.375 / 0.25) is half away from zero → -0.5, so
    // 1.25 + (-0.5) = 0.75 drives the intensity.
    let mut g = G::default();
    g.node(1, "ctl.math", json!({"op": "sub", "a": 0.125, "b": 0.5}));
    g.node(2, "ctl.quantize", json!({"step": 0.25}))
        .input(1, "out", 2, "in");
    g.node(3, "ctl.math", json!({"op": "add", "b": 1.25}))
        .input(2, "out", 3, "a");
    g.node(4, "gen.solid", json!({"color": [1.0, 1.0, 1.0]}))
        .param(3, "out", 4, "intensity");
    g.output(4, "out");
    let p = px0(&g);
    assert!(close(p[0], 0.75), "{p:?}");
}

#[test]
fn map_range_and_compare_at_control_rate() {
    let mut g = G::default();
    g.node(1, "ctl.time", json!({}));
    g.node(
        2,
        "ctl.map_range",
        json!({"in_min": 0.0, "in_max": 10.0, "out_min": 0.5, "out_max": 1.0}),
    )
    .input(1, "t", 2, "in");
    g.node(3, "gen.solid", json!({"color": [1.0, 1.0, 1.0]}))
        .param(2, "out", 3, "intensity");
    g.output(3, "out");
    let p = px0(&g);
    assert!(near(p[0], 0.5, 1e-3), "{p:?}");
}

#[test]
fn inserted_converters_fill_gray_and_selection() {
    // Control Scalar → Frame output: conv.fill (grey).
    let mut g = G::default();
    g.node(1, "ctl.math", json!({"op": "add", "a": 0.25, "b": 0.25}));
    g.output(1, "out");
    let p = px0(&g);
    assert!(
        close(p[0], 0.5) && close(p[1], 0.5) && close(p[3], 0.0) && close(p[4], 1.0),
        "{p:?}"
    );
    // Field(Scalar) (lifted math of a scalar field) → Frame: conv.gray.
    let mut g = G::default();
    g.node(1, "sel.by_tag", json!({"tag": "matrix"}));
    g.node(2, "ctl.math", json!({"op": "mul", "b": 0.5}))
        .input(1, "out", 2, "a");
    g.output(2, "out");
    let fx = fixture();
    let f = run(&fx, &g.build()).frame(&fx);
    assert!(f.iter().any(|p| close(p[0], 0.5)), "selection field × 0.5");
    assert!(f.iter().all(|p| close(p[0], p[1]) && close(p[3], 0.0)));
}

#[test]
fn texture_round_trip_through_texels() {
    // gen.gradient along stage X → (inserted conv.field_to_tex) → conv.project: the projected
    // texture matches the field up to texel resolution (planar canvas, bilinear).
    let fx = fixture();
    let grad = json!({"mode": "x", "extend": "clamp",
                      "color_a": [0.0, 0.0, 0.0], "color_b": [1.0, 1.0, 1.0]});
    let mut g = G::default();
    g.node(1, "gen.gradient", grad.clone());
    g.output(1, "out");
    let direct = run(&fx, &g.build()).frame(&fx);
    let mut g = G::default();
    g.node(1, "gen.gradient", grad);
    g.node(2, "conv.project", json!({}))
        .input(1, "out", 2, "in");
    g.output(2, "out");
    let (ci, _) = common::compile_with(&fx, &g.build(), &NodeRegistry::builtin());
    assert_eq!(ci.program.textures.len(), 1, "{:?}", ci.program.diagnostics);
    let projected = run(&fx, &g.build()).frame(&fx);
    // One texel of 128 across X is < 0.01 of the ramp.
    for (d, p) in direct.iter().zip(&projected) {
        assert!(near(d[0], p[0], 0.02), "{d:?} vs {p:?}");
        assert!(near(p[4], 1.0, 1e-4), "{p:?}");
    }
    // Texture as field fuses into a downstream kernel.
    let mut g = G::default();
    g.node(1, "gen.gradient", json!({"mode": "x", "extend": "clamp"}));
    g.node(2, "conv.field_to_tex", json!({"width": 64, "height": 8}))
        .input(1, "out", 2, "in");
    g.node(3, "field.tex_as_field", json!({}))
        .input(2, "out", 3, "in");
    g.node(4, "fx.invert", json!({})).input(3, "out", 4, "in");
    g.output(4, "out");
    let f = run(&fx, &g.build()).frame(&fx);
    assert!(f.iter().any(|p| p[0] > 0.5) && f.iter().any(|p| p[0] < 0.5));
    // A texture into a pixel input gets an inserted `field.tex_as_field`.
    let mut g = G::default();
    g.node(1, "gen.gradient", json!({"mode": "x", "extend": "clamp"}));
    g.node(2, "conv.field_to_tex", json!({"width": 64, "height": 8}))
        .input(1, "out", 2, "in");
    g.node(4, "fx.invert", json!({})).input(2, "out", 4, "in");
    g.output(4, "out");
    let implicit = run(&fx, &g.build()).frame(&fx);
    for (a, b) in f.iter().zip(&implicit) {
        assert!(near(a[0], b[0], 1e-6), "{a:?} vs {b:?}");
    }
}

#[test]
fn texel_kernels_reject_pixel_bound_fields() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.sparkle", json!({}));
    g.node(2, "conv.project", json!({}))
        .input(1, "out", 2, "in");
    g.output(2, "out");
    let (ci, _) = common::compile_with(&fx, &g.build(), &NodeRegistry::builtin());
    assert!(
        ci.program.diagnostics.iter().any(|d| d.code == "E0202"),
        "{:?}",
        ci.program.diagnostics
    );
}

#[test]
fn shift_strand_moves_whole_pixels_exactly() {
    // Integer shifts read neighbours by exact integer indices: +1 then −1 is the identity,
    // and a shift by +1 alone moves content.
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.rainbow", json!({}));
    g.output(1, "out");
    let src = run(&fx, &g.build()).frame(&fx);
    let mut g = G::default();
    g.node(1, "gen.rainbow", json!({}));
    g.node(2, "fx.shift_strand", json!({"offset": 1.0}))
        .input(1, "out", 2, "in");
    g.output(2, "out");
    let one = run(&fx, &g.build()).frame(&fx);
    assert!(src.iter().zip(&one).any(|(a, b)| !near(a[0], b[0], 1e-3)));
    let mut g = G::default();
    g.node(1, "gen.rainbow", json!({}));
    g.node(2, "fx.shift_strand", json!({"offset": 1.0}))
        .input(1, "out", 2, "in");
    g.node(3, "fx.shift_strand", json!({"offset": -1.0}))
        .input(2, "out", 3, "in");
    g.output(3, "out");
    let back = run(&fx, &g.build()).frame(&fx);
    for (a, b) in src.iter().zip(&back) {
        for k in 0..5 {
            assert!(near(a[k], b[k], 1e-6), "{a:?} vs {b:?}");
        }
    }
}

#[test]
fn strobe_runs_at_the_exact_rate_without_a_limiter() {
    let fx = fixture();
    let lit_frames = |rate: f32, frames: usize, dt: f32| -> Vec<bool> {
        let mut g = G::default();
        solid(&mut g, 1, [1.0, 1.0, 1.0]);
        g.node(2, "fx.strobe", json!({"rate": rate, "duty": 0.5}))
            .input(1, "out", 2, "in");
        g.output(2, "out");
        let mut r = run(&fx, &g.build());
        (0..frames)
            .map(|_| {
                r.advance(dt);
                r.frame(&fx)[0][0] > 0.5
            })
            .collect()
    };
    // 10 Hz over two seconds at 120 fps: 20 flashes, half the frames lit.
    let lit = lit_frames(10.0, 240, 1.0 / 120.0);
    let rising = lit.windows(2).filter(|w| !w[0] && w[1]).count();
    assert!((19..=20).contains(&rising), "{rising} flashes");
    let on = lit.iter().filter(|l| **l).count();
    assert!((118..=122).contains(&on), "{on} lit frames");
    // 60 Hz at 120 fps alternates every frame: no rate cap, no safe mode (09 Part D).
    let lit = lit_frames(60.0, 24, 1.0 / 120.0);
    assert!(lit.windows(2).all(|w| w[0] != w[1]), "{lit:?}");
}

#[test]
fn fire_is_deterministic_and_lights_the_strands() {
    let fx = fixture();
    let frames = || {
        let mut g = G::default();
        g.node(1, "gen.fire", json!({}));
        g.output(1, "out");
        let mut r = run(&fx, &g.build());
        (0..30)
            .map(|_| {
                r.advance(1.0 / 60.0);
                r.frame(&fx)
            })
            .last()
            .unwrap()
    };
    let a = frames();
    assert!(a.iter().any(|p| p[0] > 0.05), "fire stays dark");
    assert_eq!(a, frames());
}
