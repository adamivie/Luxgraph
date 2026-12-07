//! The shipped demo (`examples/first-light`) loads, compiles without diagnostics, renders
//! offline with both tracks visible where they should be, and works through the CLI binary
//! (`validate`, `render-frames`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::process::Command;
use std::sync::Arc;

use common::{TempDir, example_dir};
use lux_core::rt::{ControlEvent, SourceTag};
use lux_engine::cli::SetArg;
use lux_engine::params::SetError;
use lux_engine::{EngineError, EngineOptions, Offline, prepare};
use lux_model::ParamPath;

const ROOFLINE_PX: usize = 300;
const MATRIX_PX: usize = 32 * 16;

#[test]
fn demo_loads_and_compiles_cleanly() {
    let prepared = prepare(&EngineOptions::new(example_dir())).unwrap();
    let diags: Vec<_> = prepared.diagnostics().cloned().collect();
    assert_eq!(prepared.counts(), (0, 0), "{diags:?}");
    let show = prepared.show();
    assert_eq!(show.pixel_count(), ROOFLINE_PX + MATRIX_PX);
    assert_eq!(show.graphs.len(), 2);
    assert_eq!(show.instances.len(), 2);
    assert_eq!(show.output_plan.devices.len(), 3);
    // Roofline: 300 RGB px on sACN = 2 universes; matrix string 1 (256 px) on Art-Net = 2.
    assert_eq!(show.output_plan.stats.universes, 4);
    assert!((prepared.render_hz - 40.0).abs() < f32::EPSILON);
    assert!((prepared.bpm - 120.0).abs() < f64::EPSILON);
    for path in [
        "/master/intensity",
        "/tracks/01JFG000000000000000TR0001/mixer/opacity",
        "/tracks/01JFG000000000000000TR0002/mixer/blend",
        "/outputs/01JFG000000000000000CT0001/brightness",
    ] {
        assert!(
            show.params.slot(&ParamPath::new(path).unwrap()).is_some(),
            "missing live param {path}"
        );
    }
    // Every pixel is patched (the layout has a wire for every pixel exactly once).
    let mut covered = vec![0u32; show.pixel_count()];
    for w in &show.layout.wires {
        let step = i64::from(w.step);
        for i in 0..i64::from(w.count) {
            let px = i64::from(w.pixel_first) + i * step;
            covered[usize::try_from(px).unwrap()] += 1;
        }
    }
    assert!(covered.iter().all(|&c| c == 1), "every pixel output once");
}

fn lit(r: &[f32], g: &[f32], b: &[f32], range: std::ops::Range<usize>) -> usize {
    range.filter(|&i| r[i] + g[i] + b[i] > 1e-4).count()
}

#[test]
fn demo_renders_offline_with_both_tracks() {
    let mut opts = EngineOptions::new(example_dir());
    opts.play = true;
    let prepared = prepare(&opts).unwrap();
    let show = Arc::clone(prepared.show());
    let (mut off, _reader) = Offline::new(prepared, 1).unwrap();
    for _ in 0..40 {
        off.step();
    }
    assert_eq!(off.acked_epoch(), show.epoch);
    assert_eq!(off.node_faults(), 0);
    let m = off.master().unwrap();
    assert!(m.r.iter().chain(m.g).chain(m.b).all(|v| v.is_finite()));
    assert_eq!(
        lit(m.r, m.g, m.b, 0..ROOFLINE_PX),
        ROOFLINE_PX,
        "rainbow everywhere"
    );

    // Mute track 1: only the sparkle remains, and it is masked to the matrix.
    let mute = show
        .params
        .slot(&ParamPath::new("/tracks/01JFG000000000000000TR0001/mixer/mute").unwrap())
        .unwrap();
    off.send(ControlEvent::SetSlot {
        slot: mute,
        value: [1.0, 0.0, 0.0, 0.0],
        smoothing_ms: 0.0,
        source: SourceTag::Script,
        epoch: show.epoch,
    })
    .unwrap();
    for _ in 0..40 {
        off.step();
    }
    let m = off.master().unwrap();
    assert_eq!(
        lit(m.r, m.g, m.b, 0..ROOFLINE_PX),
        0,
        "sparkle is masked off the roofline"
    );
    let n = ROOFLINE_PX + MATRIX_PX;
    assert!(
        lit(m.r, m.g, m.b, ROOFLINE_PX..n) > 0,
        "sparkle shows on the matrix"
    );
}

#[test]
fn bad_sets_are_rejected_with_reasons() {
    let mut opts = EngineOptions::new(example_dir());
    opts.sets = vec![SetArg {
        path: "/master/nope".into(),
        value: serde_json::json!(1),
    }];
    assert!(matches!(
        prepare(&opts),
        Err(EngineError::BadSet {
            source: SetError::Unknown,
            ..
        })
    ));
    opts.sets = vec![SetArg {
        path: "/tracks/01JFG000000000000000TR0001/mixer/blend".into(),
        value: serde_json::json!("Dodge"),
    }];
    assert!(matches!(
        prepare(&opts),
        Err(EngineError::BadSet {
            source: SetError::BadValue(_),
            ..
        })
    ));
    opts.sets = vec![SetArg {
        path: "/tracks/01JFG000000000000000TR0001/mixer/blend".into(),
        value: serde_json::json!("screen"),
    }];
    let prepared = prepare(&opts).unwrap();
    assert!(matches!(
        prepared.boot_events[0],
        ControlEvent::SetSlot { value, .. } if value[0] == 3.0
    ));
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_lux-engine"))
}

#[test]
fn cli_validate_and_render_frames() {
    let out = bin()
        .args(["validate", "--project"])
        .arg(example_dir())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("812 pixels"), "{stdout}");
    assert!(stdout.contains("0 error(s)"), "{stdout}");

    let missing = bin()
        .args(["validate", "--project", "/nonexistent/lux-project"])
        .output()
        .unwrap();
    assert!(!missing.status.success());

    let dir = TempDir::new("cli-rf");
    let out = bin()
        .args([
            "--log",
            "warn",
            "render-frames",
            "--frames",
            "3",
            "--size",
            "64",
            "--play",
        ])
        .arg("--project")
        .arg(example_dir())
        .arg("--out")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let layout = lux_recv::load_layout(&dir.path().join("layout.json")).unwrap();
    assert_eq!(layout.pixel_count as usize, ROOFLINE_PX + MATRIX_PX);
    let devices: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("devices.json")).unwrap())
            .unwrap();
    let arena = devices["arena_bytes"].as_u64().unwrap();
    for k in 0..3 {
        let png = dir.path().join(format!("frame_{k:06}.png"));
        assert!(std::fs::metadata(&png).unwrap().len() > 0);
        let raw = std::fs::read(dir.path().join(format!("frame_{k:06}.bin"))).unwrap();
        assert_eq!(raw.len() as u64, arena);
        assert!(raw.iter().any(|&b| b != 0), "frame {k} is not black");
    }
}
