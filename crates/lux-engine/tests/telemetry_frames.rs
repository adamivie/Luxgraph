//! `telemetry_frames` end to end over a real WebSocket (01 §17.1, 07 §8.8 R9; M1c-C1 X5):
//! the stream carries every rendered frame (contiguous frame indices), its node entries name
//! node slots and fused kernels of `telemetry.layout`, the per-node CPU times fit inside the
//! graphs phase, and the GPU timing byte is honest for the backend (CPU backend: 0; GPU with
//! timestamp queries: measured values for kernels and the frame span).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::ws::{Client, Served, backend_options};
use common::{Capture, TempDir, golden_project};
use lux_api::stream::telemetry::{GPU_NONE, GpuTiming, KERNEL_BIT, TelemetryRecord, decode};
use lux_engine::GpuMode;
use serde_json::{Value, json};

/// The layout's node and kernel indices per instance.
fn layout_indices(layout: &Value) -> Vec<(u32, usize, BTreeSet<u32>)> {
    layout["instances"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            let kernels = i["kernels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| u32::try_from(k["id"].as_u64().unwrap()).unwrap())
                .collect();
            (
                u32::try_from(i["idx"].as_u64().unwrap()).unwrap(),
                i["nodes"].as_array().unwrap().len(),
                kernels,
            )
        })
        .collect()
}

/// Runs a session on `gpu` and returns the backend reported by `engine.status` with every
/// record received and the header's GPU timing.
async fn session(gpu: GpuMode, name: &str) -> Option<(String, GpuTiming, Vec<TelemetryRecord>)> {
    let cap = Capture::start();
    let home = TempDir::new(name);
    let project = golden_project(home.path(), cap.ports, true);
    let mut opts = backend_options(&project, home.path());
    opts.engine.play = true;
    opts.engine.gpu = gpu;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;
    let status = c.ok("engine.status", json!({})).await;
    let backend = status["backend"]["kind"]
        .as_str()
        .unwrap_or("cpu")
        .to_owned();
    if gpu != GpuMode::Off && backend != "gpu" {
        eprintln!("SKIP {name}: no GPU adapter ({status})");
        drop(c);
        served.stop();
        return None;
    }
    let layout = c.ok("telemetry.layout", json!({})).await;
    let indices = layout_indices(&layout);
    assert!(!indices.is_empty(), "{layout}");
    // Every kernel of the layout lists the nodes it runs.
    for i in layout["instances"].as_array().unwrap() {
        for k in i["kernels"].as_array().unwrap() {
            assert!(!k["nodes"].as_array().unwrap().is_empty(), "{k}");
        }
    }
    let r = c
        .ok(
            "stream.open",
            json!({"kind": "telemetry_frames", "rate_hz": 20, "params": {}}),
        )
        .await;
    let id = u16::try_from(r["stream_id"].as_u64().unwrap()).unwrap();
    let mut records = Vec::new();
    let mut timing = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while records.len() < 60 && tokio::time::Instant::now() < deadline {
        let Some((sid, payload)) = c.telemetry_within(Duration::from_secs(2)).await else {
            continue;
        };
        assert_eq!(sid, id);
        let (h, recs) = decode(&payload).unwrap();
        assert!(h.frame_budget_ns > 0);
        timing = Some(h.gpu_timing);
        records.extend(recs);
    }
    // Node entries name layout indices.
    for r in &records {
        for n in &r.nodes {
            let (_, nodes, kernels) = indices
                .iter()
                .find(|(idx, _, _)| *idx == n.instance)
                .unwrap_or_else(|| panic!("instance {} not in the layout", n.instance));
            if n.node & KERNEL_BIT != 0 {
                assert!(kernels.contains(&(n.node & !KERNEL_BIT)), "{n:?}");
            } else {
                assert!((n.node as usize) < *nodes, "{n:?}");
            }
        }
    }
    c.ok("stream.close", json!({"stream_id": id})).await;
    // Closed: nothing more arrives.
    let _ = c.telemetry_within(Duration::from_millis(300)).await;
    assert!(
        c.telemetry_within(Duration::from_millis(500))
            .await
            .is_none()
    );
    drop(c);
    served.stop();
    Some((backend, timing.expect("a telemetry message"), records))
}

fn check_common(records: &[TelemetryRecord]) {
    assert!(records.len() >= 30, "{} records", records.len());
    // Contiguous: every rendered frame is reported once, in order.
    for w in records.windows(2) {
        assert_eq!(w[1].frame, w[0].frame + 1, "frames are contiguous");
    }
    let with_nodes = records.iter().filter(|r| !r.nodes.is_empty()).count();
    assert!(
        with_nodes * 2 > records.len(),
        "most frames carry node timings"
    );
    // Node CPU times are measured inside the graphs phase (5 % plus clock granularity).
    for r in records {
        let nodes: u64 =
            r.nodes.iter().map(|n| u64::from(n.cpu_ns)).sum::<u64>() + u64::from(r.other_nodes_ns);
        let graphs = u64::from(r.phase_ns[3]);
        assert!(
            nodes <= graphs + graphs / 20 + 200_000,
            "frame {}: nodes {nodes} ns > graphs phase {graphs} ns",
            r.frame
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_frames_on_the_cpu_backend() {
    let (backend, timing, records) = session(GpuMode::Off, "tele-cpu").await.unwrap();
    assert_eq!(backend, "cpu");
    assert_eq!(timing, GpuTiming::CpuBackend, "no GPU work to time");
    check_common(&records);
    assert!(
        records
            .iter()
            .flat_map(|r| &r.nodes)
            .all(|n| n.gpu_ns == GPU_NONE),
        "CPU backend: GPU values are never reported as measured"
    );
    assert!(records.iter().all(|r| r.gpu_frame_ns == GPU_NONE));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn telemetry_frames_on_the_gpu_backend() {
    let Some((_, timing, records)) = session(GpuMode::Auto, "tele-gpu").await else {
        return;
    };
    check_common(&records);
    match timing {
        GpuTiming::Measured => {
            assert!(
                records.iter().any(|r| r.gpu_frame_ns != GPU_NONE),
                "a measured frame span"
            );
            assert!(
                records
                    .iter()
                    .flat_map(|r| &r.nodes)
                    .any(|n| n.gpu_ns != GPU_NONE),
                "measured kernel times"
            );
        }
        GpuTiming::Unsupported | GpuTiming::Disabled => {
            // Honest "unavailable": no value pretends to be measured.
            assert!(records.iter().all(|r| r.gpu_frame_ns == GPU_NONE));
            assert!(
                records
                    .iter()
                    .flat_map(|r| &r.nodes)
                    .all(|n| n.gpu_ns == GPU_NONE)
            );
        }
        GpuTiming::CpuBackend => panic!("the GPU backend reported CPU timing"),
    }
}
