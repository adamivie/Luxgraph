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
use gpu_parity::{StepMode, catalogue_types, chain_project, parity_case, step_parity_case};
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
        // Quantisation, fed the exact solid source `chain_project` gives step nodes
        // (`gpu_parity::STEP_SOURCE_COLOR`); computed inputs are the step cases below.
        ("lux.ctl.quantize@1", json!({"step": 0.25, "mode": "floor"})),
        ("lux.ctl.quantize@1", json!({"step": 0.125, "mode": "ceil"})),
        ("lux.ctl.quantize@1", json!({"step": 0.5, "mode": "round"})),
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
        // Quantisation of values that sit exactly on a multiple of the step, or exactly on a
        // rounding tie (a solid colour of exact 1.0, 0.5 and 0.25 components; dyadic steps, so
        // the multiples are representable): the snap must not depend on how the GPU rounds
        // `v / step`. (A non-dyadic step such as 0.1 has no exactly representable multiples;
        // a value within half an ULP of one is ambiguous in f32 on any backend.)
        for (k, (mode, step)) in [
            ("floor", 0.25),
            ("ceil", 0.25),
            ("ceil", 0.125),
            ("round", 0.5),
            ("ceil", 0.0625),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("solid -> quantize {mode} {step}, quotient {ulps:+} ULP");
            let project = chain_project(
                dir.path(),
                &format!("d{ulps}q{k}"),
                &["lux.gen.solid@1", "lux.ctl.quantize@1"],
                &|t| match t {
                    "lux.gen.solid@1" => json!({"color": [1.0, 0.5, 0.25]}),
                    _ => json!({"step": step, "mode": mode}),
                },
            );
            parity_case(&ctx, &name, &project, FusionMode::Off, FRAMES);
            cases += 1;
        }
        // Quantisation of a computed input (a gradient mix through an f16 intermediate): exact
        // except on a step boundary within the parity budget of the input, where either
        // neighbour conforms (`gpu_parity::step_parity_case`).
        // The default black → white mix hits dyadic values; the second gradient's endpoints
        // put f16-rounded inputs next to boundaries (on lavapipe, pixel 110's green input is
        // 0.37488 on the CPU and 0.375 after the GPU's f16 store), so the ambiguous path is
        // exercised on every backend.
        let off_grid = json!({"color_a": [0.03, 0.11, 0.19], "color_b": [0.97, 0.83, 0.71]});
        for (k, (mode, step, rule, gradient)) in [
            ("floor", 0.25, StepMode::Floor, json!({})),
            ("ceil", 0.125, StepMode::Ceil, json!({})),
            ("round", 0.25, StepMode::Round, json!({})),
            ("round", 0.5, StepMode::Round, json!({})),
            ("round", 0.25, StepMode::Round, off_grid.clone()),
            ("floor", 0.125, StepMode::Floor, off_grid.clone()),
        ]
        .into_iter()
        .enumerate()
        {
            let name =
                format!("gradient {gradient} -> quantize {mode} {step}, quotient {ulps:+} ULP");
            let chain = ["lux.gen.gradient@1", "lux.ctl.quantize@1"];
            let at = |s: f32| {
                let gradient = gradient.clone();
                move |t: &str| match t {
                    "lux.ctl.quantize@1" => json!({"step": s, "mode": mode}),
                    "lux.gen.gradient@1" => gradient.clone(),
                    _ => json!({}),
                }
            };
            let input = chain_project(dir.path(), &format!("d{ulps}g{k}i"), &chain, &at(0.0));
            let project = chain_project(dir.path(), &format!("d{ulps}g{k}"), &chain, &at(step));
            step_parity_case(&ctx, &name, &input, &project, step, rule, FRAMES);
            cases += 1;
        }
    }
    eprintln!("division conformance: {cases} cases within the parity budget at ±2 ULP quotients");
}
