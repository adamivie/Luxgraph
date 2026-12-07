//! Per-node golden outputs: every built-in node compiled through the graph compiler and run on
//! the CPU Pixel VM over the demo stage (352 pixels), checked against analytic values.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp
)]

mod common;

use common::{G, close, fixture, run};
use lux_graph::ir::math;
use serde_json::json;

const N: usize = 352;

#[test]
fn solid_fills_with_intensity_and_white() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.solid",
        json!({"color": [1.0, 0.5, 0.0], "intensity": 0.5, "white": 0.2}),
    )
    .output(1, "out");
    let mut r = run(&fx, &g.build());
    let px = r.frame(&fx);
    assert_eq!(px.len(), N);
    for p in px {
        assert!(close(p[0], 0.5) && close(p[1], 0.25) && close(p[2], 0.0));
        assert!(close(p[3], 0.1) && close(p[4], 1.0), "{p:?}");
    }
}

#[test]
fn solid_follows_live_slot() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({})).output(1, "out");
    let mut r = run(&fx, &g.build());
    assert!(close(r.frame(&fx)[0][0], 1.0));
    r.set(1, "color", [0.0, 0.25, 0.0, 0.0]);
    let p = r.frame(&fx)[5];
    assert!(close(p[0], 0.0) && close(p[1], 0.25), "{p:?}");
    // Out-of-range live values are clamped (intensity max 4).
    r.set(1, "intensity", [100.0, 0.0, 0.0, 0.0]);
    assert!(close(r.frame(&fx)[5][1], 1.0));
}

#[test]
fn gradient_along_pixel_index() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.gradient",
        json!({"mode": "pixel", "extend": "clamp"}),
    )
    .output(1, "out");
    let mut r = run(&fx, &g.build());
    let px = r.frame(&fx);
    for (i, p) in px.iter().enumerate() {
        let u = i as f32 / (N - 1) as f32;
        assert!(close(p[0], u) && close(p[2], u), "{i}: {p:?}");
    }
}

#[test]
fn gradient_mirror_and_scroll() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.gradient",
        json!({"mode": "pixel", "extend": "mirror", "repeat": 2.0, "speed": 1.0}),
    )
    .output(1, "out");
    let mut r = run(&fx, &g.build());
    let px = r.frame(&fx);
    // Phase advanced by speed·dt in the first frame.
    let ph = 1.0f32 / 60.0;
    for i in [0usize, 50, 175, 300] {
        let t = i as f32 / (N - 1) as f32 * 2.0 - ph;
        let want = 1.0 - (2.0 * math::fract(t * 0.5) - 1.0).abs();
        assert!(close(px[i][0], want), "{i}: {} vs {want}", px[i][0]);
    }
}

#[test]
fn rainbow_hue_sweep() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.rainbow", json!({"mode": "pixel", "speed": 0.0}))
        .output(1, "out");
    let mut r = run(&fx, &g.build());
    let px = r.frame(&fx);
    assert!(close(px[0][0], 1.0) && close(px[0][1], 0.0) && close(px[0][2], 0.0));
    for i in [10usize, 117, 233, 351] {
        let h = i as f32 / (N - 1) as f32;
        for (k, &v) in px[i].iter().enumerate().take(3) {
            assert!(close(v, math::hsv2rgb(h, 1.0, 1.0, k as u32)), "{i}/{k}");
        }
    }
}

#[test]
fn chase_pulses_every_period() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.chase",
        json!({"scope": "all", "width": 2.0, "gap": 8.0, "softness": 0.0, "speed": 0.0}),
    )
    .output(1, "out");
    let mut r = run(&fx, &g.build());
    let px = r.frame(&fx);
    for (i, p) in px.iter().enumerate() {
        let on = i % 10 < 2;
        assert_eq!(p[0] > 0.5, on, "{i}: {p:?}");
        assert!(close(p[4], 1.0));
    }
}

#[test]
fn chase_moves_at_pixels_per_second() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.chase",
        json!({"scope": "all", "width": 1.0, "gap": 9.0, "softness": 0.0, "speed": 60.0}),
    )
    .output(1, "out");
    let mut r = run(&fx, &g.build());
    // dt = 1/60 s at 60 px/s: the head moves one pixel per frame.
    let first = r.frame(&fx);
    assert!(first[1][0] > 0.5 && first[0][0] < 0.5, "{:?}", &first[..3]);
    r.advance(1.0 / 60.0);
    let second = r.frame(&fx);
    assert!(second[2][0] > 0.5 && second[1][0] < 0.5);
}

#[test]
fn sparkle_triggers_and_decays() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.sparkle", json!({"density": 100.0, "decay": 0.5}))
        .output(1, "out");
    let mut r = run(&fx, &g.build());
    r.advance(0.1);
    let a = r.frame(&fx);
    let lit = a.iter().filter(|p| p[0] > 0.99).count();
    assert!(lit > N * 9 / 10, "{lit}");
    r.set(1, "density", [0.0; 4]);
    r.advance(0.1);
    let b = r.frame(&fx);
    let k = (-0.1f32 / 0.5).exp();
    for i in 0..N {
        assert!(
            close(b[i][0], a[i][0] * k),
            "{i}: {} vs {}",
            b[i][0],
            a[i][0] * k
        );
    }
}

#[test]
fn sparkle_is_deterministic_per_seed() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.sparkle", json!({"density": 2.0, "seed": 5}))
        .output(1, "out");
    let graph = g.build();
    let mut r1 = run(&fx, &graph);
    let mut r2 = run(&fx, &graph);
    for _ in 0..5 {
        r1.advance(0.1);
        r2.advance(0.1);
        assert_eq!(r1.frame(&fx), r2.frame(&fx));
    }
}

#[test]
fn noise_is_bounded_varied_and_deterministic() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.noise", json!({"octaves": 4, "scale": 8.0}))
        .output(1, "out");
    let graph = g.build();
    let mut r1 = run(&fx, &graph);
    let mut r2 = run(&fx, &graph);
    let a = r1.frame(&fx);
    assert_eq!(a, r2.frame(&fx));
    let (mut lo, mut hi) = (1.0f32, 0.0f32);
    for p in &a {
        assert!((0.0..=1.0).contains(&p[0]) && p[0] == p[1] && close(p[4], 1.0));
        lo = lo.min(p[0]);
        hi = hi.max(p[0]);
    }
    assert!(hi - lo > 0.1, "{lo}..{hi}");
    r1.advance(0.5);
    assert_ne!(r1.frame(&fx), a, "noise evolves with time");
}

#[test]
fn test_pattern_level_bars_and_strands() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.test_pattern",
        json!({"pattern": "level", "level": 0.25}),
    )
    .output(1, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    assert!(px.iter().all(|p| close(p[0], 0.25) && close(p[3], 0.0)));

    let mut g = G::default();
    g.node(1, "gen.test_pattern", json!({"pattern": "color_bars"}))
        .output(1, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    assert_eq!(&px[0][..3], &[1.0, 1.0, 1.0]);
    assert_eq!(&px[N - 1][..3], &[0.0, 0.0, 0.0]);
    // Bar 5 (red) around u = 5.5/8.
    let i = (5.5 / 8.0 * (N - 1) as f32) as usize;
    assert_eq!(&px[i][..3], &[1.0, 0.0, 0.0]);

    let mut g = G::default();
    g.node(1, "gen.test_pattern", json!({"pattern": "strand_colors"}))
        .output(1, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    let t = fx.stage.table();
    for s in &t.strands {
        let first = s.first as usize;
        if s.stride == 1 && s.len > 1 {
            assert_eq!(px[first], px[first + s.len as usize - 1]);
        }
    }

    let mut g = G::default();
    g.node(
        1,
        "gen.test_pattern",
        json!({"pattern": "walk", "speed": 60.0}),
    )
    .output(1, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    assert_eq!(px.iter().filter(|p| p[0] > 0.5).count(), 1);
    assert!(px[1][0] > 0.5);
}

/// GLSL `smoothstep` (the IR's, for `e0 < e1`).
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// ULP neighbour `k` steps away from `x` (positive = larger magnitude).
fn nudge(x: f32, k: i32) -> f32 {
    f32::from_bits(x.to_bits().wrapping_add_signed(k))
}

fn max_diff(a: &[[f32; 5]], b: &[[f32; 5]]) -> (f32, usize) {
    let mut worst = (0.0f32, 0usize);
    for (i, (p, q)) in a.iter().zip(b).enumerate() {
        for k in 0..5 {
            let d = (p[k] - q[k]).abs();
            if d > worst.0 {
                worst = (d, i);
            }
        }
    }
    worst
}

#[test]
fn strand_chase_heads_at_strand_start() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "topo.chase_strand",
        json!({"width": 0.25, "softness": 0.0, "speed": 0.0}),
    )
    .output(1, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    let t = fx.stage.table();
    for (i, p) in px.iter().enumerate() {
        let topo = t.topo[i];
        let len = t.strands[topo[2] as usize].len.max(1) as f32;
        let x = topo[3] as f32;
        // Pixels inside [0, len/4) are lit, the head edge is box-filtered over the last pixel
        // (crisp when len/4 is a whole number of pixels).
        let want = 1.0 - smoothstep(0.25 * len - 1.0, 0.25 * len, x);
        assert!(
            close(p[0], want),
            "{i}: x={x} len={len}: {} vs {want}",
            p[0]
        );
        if (0.25 * len).fract() == 0.0 {
            assert_eq!(p[0] > 0.5, x < 0.25 * len, "{i}");
        }
    }
}

/// Deterministic CPU reproduction of the macOS parity failure (M1d-VERIFICATION, "chase
/// heads"): a pulse head sitting exactly on a pixel. The strand chase used to compute
/// `fract(x / len · count − phase) < width`, a full on/off step right at that pixel, so a
/// last-bit change of its inputs — or a GPU division within WGSL's 2.5 ULP — switched the
/// pixel between 0 and 1. Its output must now be continuous there: phases a few ULP apart
/// render (almost) the same frame, and the aligned head still renders crisply.
#[test]
fn strand_chase_is_continuous_at_a_head_on_a_pixel() {
    let fx = fixture();
    let t = fx.stage.table();
    // A pixel in the middle of the longest strand.
    let i0 = (0..t.len as usize)
        .max_by_key(|&i| t.strands[t.topo[i][2] as usize].len)
        .unwrap();
    let len = t.strands[t.topo[i0][2] as usize].len;
    assert!(len >= 16, "fixture strand too short: {len}");
    let x0 = len / 2;
    let on_strand = |x: u32| {
        (0..t.len as usize)
            .find(|&i| t.topo[i][2] == t.topo[i0][2] && t.topo[i][3] == x)
            .unwrap()
    };
    let (head, behind) = (on_strand(x0), on_strand(x0 - 1));
    let mut g = G::default();
    g.node(
        1,
        "topo.chase_strand",
        json!({"width": 0.1, "softness": 0.5, "speed": 0.0}),
    )
    .output(1, "out");
    let graph = g.build();
    // Phase that puts the head (fract == width) exactly on pixel x0.
    let phase = ((f64::from(x0) - 0.1 * f64::from(len)) / f64::from(len)) as f32;
    let frame = |ph: f32| {
        let mut r = run(&fx, &graph);
        r.set(1, "phase_offset", [ph, 0.0, 0.0, 0.0]);
        r.frame(&fx)
    };
    let at = frame(phase);
    // Aligned: the pixel on the head is outside the pulse, the one behind it fully inside.
    assert!(at[head][0] < 1.0e-3, "head pixel {}", at[head][0]);
    assert!(
        at[behind][0] > 0.999,
        "pixel behind the head {}",
        at[behind][0]
    );
    for k in [-8, -4, -2, -1, 1, 2, 4, 8] {
        let (d, i) = max_diff(&at, &frame(nudge(phase, k)));
        assert!(
            d < 1.0e-3,
            "phase {k:+} ULP changed pixel {i} by {d}: the head is a discontinuity"
        );
    }
}

/// Same for `gen.chase` with hard edges (`softness = 0`): an offset of exactly one pixel puts
/// every pulse edge on a pixel; time steps a few ULP apart must render (almost) the same.
#[test]
fn hard_edged_chase_is_continuous_at_an_edge_on_a_pixel() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "gen.chase",
        json!({"scope": "all", "width": 2.0, "gap": 8.0, "softness": 0.0, "speed": 60.0}),
    )
    .output(1, "out");
    let graph = g.build();
    let frame = |dt: f32| {
        let mut r = run(&fx, &graph);
        r.time.dt = dt;
        r.time.raw_dt = dt;
        r.frame(&fx)
    };
    // 60 px/s over 1/60 s: every edge is on a pixel; still crisp.
    let dt = 1.0f32 / 60.0;
    let at = frame(dt);
    for (i, p) in at.iter().enumerate() {
        let on = (i + 9) % 10 < 2;
        assert!(close(p[0], if on { 1.0 } else { 0.0 }), "{i}: {p:?}");
    }
    for k in [-8, -2, -1, 1, 2, 8] {
        let (d, i) = max_diff(&at, &frame(nudge(dt, k)));
        assert!(
            d < 1.0e-3,
            "dt {k:+} ULP changed pixel {i} by {d}: an edge is a discontinuity"
        );
    }
}

#[test]
fn brightness_amount_and_gamma() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({"color": [0.5, 0.5, 0.5]}))
        .node(2, "fx.brightness", json!({"amount": 0.5, "gamma": 2.0}))
        .input(1, "out", 2, "in")
        .output(2, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    assert!(
        px.iter().all(|p| close(p[0], 0.125) && close(p[4], 1.0)),
        "{:?}",
        px[0]
    );
}

#[test]
fn blend_add_with_opacity() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({"color": [1.0, 0.0, 0.0]}))
        .node(2, "gen.solid", json!({"color": [0.0, 0.0, 1.0]}))
        .node(3, "comp.blend", json!({"mode": "add", "opacity": 0.5}))
        .input(1, "out", 3, "a")
        .input(2, "out", 3, "b")
        .output(3, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    for p in px {
        assert!(close(p[0], 1.0) && close(p[1], 0.0) && close(p[2], 0.5) && close(p[4], 1.0));
    }
}

#[test]
fn selection_mask_by_tag() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({}))
        .node(2, "sel.by_tag", json!({"tag": "garage"}))
        .node(3, "comp.selection_mask", json!({}))
        .input(1, "out", 3, "in")
        .input(2, "out", 3, "selection")
        .output(3, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    let sel = lux_stage::resolve(
        &lux_stage::doc::SelectionExpr::Tag("garage".into()),
        &fx.doc,
        fx.stage.table(),
    );
    assert!(!sel.is_empty() && (sel.len() as usize) < N);
    for (i, p) in px.iter().enumerate() {
        let inside = sel.contains(i as u32);
        assert_eq!(p[4] > 0.5, inside, "{i}");
        assert_eq!(p[0] > 0.5, inside);
    }
    // Inverted.
    let mut g2 = G::default();
    g2.node(1, "gen.solid", json!({}))
        .node(2, "sel.by_tag", json!({"tag": "garage"}))
        .node(3, "comp.selection_mask", json!({"invert": true}))
        .input(1, "out", 3, "in")
        .input(2, "out", 3, "selection")
        .output(3, "out");
    let px = run(&fx, &g2.build()).frame(&fx);
    for (i, p) in px.iter().enumerate() {
        assert_eq!(p[4] > 0.5, !sel.contains(i as u32));
    }
}

#[test]
fn lfo_drives_param_when_beat_synced() {
    let fx = fixture();
    let mut g = G::default();
    g.node(
        1,
        "ctl.lfo",
        json!({"shape": "saw_up", "sync": true, "speed": 1.0}),
    )
    .node(2, "gen.solid", json!({}))
    .param(1, "out", 2, "intensity")
    .output(2, "out");
    let mut r = run(&fx, &g.build());
    r.time.beat = 2.25;
    assert!(close(r.frame(&fx)[0][0], 0.25));
    r.time.beat = 7.75;
    assert!(close(r.frame(&fx)[0][0], 0.75));
}

#[test]
fn lfo_shapes() {
    use lux_graph::nodes::ctl::lfo_wave;
    assert!(close(lfo_wave(0, 0.0, 0.5, 0, 0), 0.0));
    assert!(close(lfo_wave(0, 0.5, 0.5, 0, 0), 1.0));
    assert!(close(lfo_wave(1, 0.25, 0.5, 0, 0), 0.5));
    assert!(close(lfo_wave(3, 0.25, 0.5, 0, 0), 0.75));
    assert!(close(lfo_wave(4, 0.4, 0.5, 0, 0), 1.0));
    assert!(close(lfo_wave(4, 0.6, 0.5, 0, 0), 0.0));
    let a = lfo_wave(5, 0.1, 0.5, 3, 9);
    assert_eq!(a, lfo_wave(5, 0.9, 0.5, 3, 9));
    assert!(close(lfo_wave(6, 0.0, 0.5, 3, 9), a));
}

#[test]
fn time_node_and_constants() {
    let fx = fixture();
    let mut g = G::default();
    g.node(1, "ctl.time", json!({}))
        .node(
            2,
            "struct.constant_color",
            json!({"value": [0.0, 1.0, 0.0]}),
        )
        .node(3, "fx.brightness", json!({}))
        .input(2, "out", 3, "in")
        .param(1, "beat_phase", 3, "amount")
        .output(3, "out");
    let mut r = run(&fx, &g.build());
    r.time.beat_phase = 0.5;
    let px = r.frame(&fx);
    assert!(
        px.iter()
            .all(|p| close(p[1], 0.5) && close(p[0], 0.0) && close(p[4], 1.0))
    );

    let mut g = G::default();
    g.node(1, "struct.constant_scalar", json!({"value": 0.3}))
        .node(2, "gen.solid", json!({}))
        .param(1, "out", 2, "intensity")
        .output(2, "out");
    let px = run(&fx, &g.build()).frame(&fx);
    assert!(close(px[0][0], 0.3));
}

#[test]
fn empty_graph_renders_black() {
    let fx = fixture();
    let g = G::default();
    let px = run(&fx, &g.build()).frame(&fx);
    assert!(px.iter().all(|p| p.iter().all(|&x| x == 0.0)));
}
