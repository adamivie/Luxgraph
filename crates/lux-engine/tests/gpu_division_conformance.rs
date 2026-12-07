//! Division conformance of the GPU lowering (M1d-VERIFICATION, "chase heads"): CPU/GPU parity
//! of the node catalogue must hold on *any* adapter WGSL allows, not just on the ones CI has.
//!
//! WGSL only guarantees `x / y` to 2.5 ULP and Metal's default fast-math division uses that
//! freedom; lavapipe happens to divide correctly rounded, which hid a strand-chase pulse head
//! that a 1-ULP quotient error switched fully on/off (the macOS CI failure). This binary makes
//! every generated kernel's quotient (`lx_quot`, behind `Op::Div` and `Op::Mod`) deliberately
//! 2 ULP off in both directions (`wgsl::prelude::set_division_perturbation_ulps`, a
//! process-global conformance hook — hence its own test binary) and re-runs the catalogue
//! parity, plus presets that put pulse edges, colour-bar boundaries and wraps exactly on
//! pixels. With the conditioning rule (no quotient feeds a discontinuity; `Op::Mod` exact for
//! integer operands) every case must stay within the ordinary f16 parity budget.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use common::TempDir;
use gpu_parity::{catalogue_types, chain_project, parity_case};
use lux_graph::fusion::FusionMode;
use lux_graph::wgsl::prelude;
use lux_render::gpu::testenv::gpu_or_skip;
use serde_json::{Value, json};

/// Frames per case (the first-light demo renders at 40 Hz; the macOS failure was frame 11).
const FRAMES: usize = 16;

/// Restores exact division even if a case panics.
struct ResetHook;

impl Drop for ResetHook {
    fn drop(&mut self) {
        prelude::set_division_perturbation_ulps(0);
    }
}

#[test]
fn catalogue_parity_holds_when_the_gpu_divides_within_wgsl_accuracy() {
    let Some(ctx) = gpu_or_skip("catalogue_parity_holds_when_the_gpu_divides_within_wgsl_accuracy")
    else {
        return;
    };
    let _reset = ResetHook;
    let dir = TempDir::new("gpu-division");
    // Parameter sets that put discontinuity candidates exactly on pixels: at 40 Hz, 40 px/s
    // moves chase edges by whole pixels per frame; colour bars and the walk sit on integer
    // boundaries; the repeating gradient wraps on pixels.
    let presets: Vec<(&str, Value)> = vec![
        (
            "lux.gen.chase@1",
            json!({"scope": "all", "softness": 0.0, "speed": 40.0, "width": 2.0, "gap": 8.0}),
        ),
        (
            "lux.gen.chase@1",
            json!({"scope": "strand", "direction": "center_out", "softness": 0.0,
                   "speed": 20.0, "width": 3.0, "gap": 5.0}),
        ),
        (
            "lux.topo.chase_strand@1",
            json!({"count": 4.0, "width": 0.25, "softness": 0.0, "speed": 0.25}),
        ),
        (
            "lux.topo.chase_strand@1",
            json!({"count": 3.0, "width": 0.5, "softness": 0.0, "speed": 0.5,
                   "direction": "reverse", "strand_offset": 0.25}),
        ),
        ("lux.gen.test_pattern@1", json!({"pattern": "color_bars"})),
        (
            "lux.gen.test_pattern@1",
            json!({"pattern": "walk", "speed": 40.0}),
        ),
        (
            "lux.gen.gradient@1",
            json!({"mode": "strand", "extend": "repeat", "repeat": 2.0, "speed": 0.5}),
        ),
    ];
    let mut cases = 0usize;
    for ulps in [2, -2] {
        prelude::set_division_perturbation_ulps(ulps);
        for (k, ty) in catalogue_types().iter().enumerate() {
            let name = format!("{ty} defaults, quotient {ulps:+} ULP");
            let project = chain_project(dir.path(), &format!("d{ulps}t{k}"), &[ty], &|_| json!({}));
            parity_case(&ctx, &name, &project, FusionMode::Off, FRAMES);
            cases += 1;
        }
        for (k, (ty, params)) in presets.iter().enumerate() {
            let name = format!("{ty} {params}, quotient {ulps:+} ULP");
            let project = chain_project(dir.path(), &format!("d{ulps}p{k}"), &[ty], &|t| {
                if t == *ty { params.clone() } else { json!({}) }
            });
            parity_case(&ctx, &name, &project, FusionMode::Off, FRAMES);
            cases += 1;
        }
    }
    eprintln!("division conformance: {cases} cases within the parity budget at ±2 ULP quotients");
}
