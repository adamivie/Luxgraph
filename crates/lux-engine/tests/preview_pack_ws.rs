//! The master `pixels` stream on the GPU backend is packed on the GPU (`preview_pack`) and
//! forwarded as is, and falls back to the Preview thread's conversion of the f32 master when
//! the streams do not agree on a layout the packer serves.
//!
//! Needs an adapter: CI runs it on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere it skips loudly.

mod common;

use common::ws::{Client, Pixels, Served, backend_options, srgb};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use lux_engine::GpuMode;
use lux_render::gpu::testenv::gpu_or_skip;
use serde_json::json;

const WARM: [f32; 3] = [0.4, 0.2, 0.0];
const MIXED: [f32; 3] = [0.4, 0.2, 0.6];

fn all_close(px: &[[u8; 3]], want: [u8; 3]) -> bool {
    px.iter()
        .all(|p| p.iter().zip(want).all(|(x, y)| x.abs_diff(y) <= 1))
}

/// Golden output: warm line, warm + 0.6 blue matrix.
fn golden(p: &Pixels) -> bool {
    let line = GOLDEN_LINE_PX;
    let mat = line + GOLDEN_MATRIX_PX;
    p.rgb.len() == mat
        && all_close(&p.rgb[..line], srgb(WARM))
        && all_close(&p.rgb[line..mat], srgb(MIXED))
}

/// Runs the golden project on the GPU with master `pixels` streams of `formats` open and
/// waits for 40 golden frames on the rgb8 one; returns the run's preview counters.
async fn run(formats: &[&str]) -> lux_engine::preview_bus::PreviewHealth {
    let home = TempDir::new("preview-pack");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let mut opts = backend_options(&proj, home.path());
    opts.engine.gpu = GpuMode::Require;
    opts.engine.play = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;
    let status = c.ok("sys.status", json!({})).await;
    assert_eq!(status["backend"]["kind"], "gpu", "{status}");
    for f in formats {
        let r = c
            .ok(
                "stream.open",
                json!({"kind": "pixels", "rate_hz": 60, "params": {"format": f}}),
            )
            .await;
        if *f == "rgb8" {
            // The client decodes the rgb8 stream; the others' frames pass by.
            c.pixels_stream = r["stream_id"]
                .as_u64()
                .and_then(|id| u16::try_from(id).ok());
        }
    }
    for _ in 0..40 {
        c.pixels_until(golden).await;
    }
    drop(c);
    let report = served.stop();
    drop(cap);
    assert_eq!(report.preview.faults(), 0, "{:?}", report.preview);
    report.preview
}

#[tokio::test(flavor = "multi_thread")]
async fn the_master_preview_is_packed_on_the_gpu_and_falls_back_when_streams_disagree() {
    if gpu_or_skip("the_master_preview_is_packed_on_the_gpu_and_falls_back_when_streams_disagree")
        .is_none()
    {
        return;
    }
    // One rgb8 stream: the GPU packs it (bit-exact against the CPU encoder:
    // preview_pack_parity), the golden colours arrive through the packer, and the f32 master is never converted for it.
    let packed = run(&["rgb8"]).await;
    assert!(packed.master_packed >= 40, "{packed:?}");
    assert_eq!(packed.master_converted, 0, "{packed:?}");

    // A second stream in a format the packer does not produce (rgb16f): the streams disagree,
    // the f32 master feeds both, and the rgb8 stream keeps its golden colours.
    // (Opened first, so the rgb8 stream is never alone.)
    let mixed = run(&["rgb16f", "rgb8"]).await;
    assert!(mixed.master_converted >= 40, "{mixed:?}");
    assert_eq!(mixed.master_packed, 0, "{mixed:?}");
}
