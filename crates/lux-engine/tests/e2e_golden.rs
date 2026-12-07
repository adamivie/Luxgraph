//! End-to-end: the live engine (Control, Render + pool, Output, Supervisor threads) renders the
//! two-track golden project and sends it over real loopback UDP (sACN, Art-Net + ArtSync, DDP
//! RGBW); `lux-recv`'s decoder and assembler reconstruct the frame, which must match the
//! hand-computed golden colours. Then a signal-free graceful shutdown must leave one black
//! frame per device and sACN stream-terminated ×3 on the wire.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Capture, TempDir, golden_expected, golden_project, ids};
use lux_core::SystemClock;
use lux_engine::{Engine, EngineOptions, prepare};
use lux_output::decode::{Decoded, Protocol, decode};
use lux_recv::{Assembler, Filter};

/// Consecutive matching frames required.
const MATCHING_FRAMES: usize = 5;

#[test]
fn two_track_golden_frame_over_loopback_then_graceful_shutdown() {
    let cap = Capture::start();
    let dir = TempDir::new("golden");
    let project = golden_project(dir.path(), cap.ports, false);

    let mut opts = EngineOptions::new(&project);
    opts.arm = true;
    opts.play = true;
    opts.threads = 2;
    let prepared = prepare(&opts).unwrap();
    let diags: Vec<_> = prepared.diagnostics().cloned().collect();
    assert_eq!(
        prepared.counts(),
        (0, 0),
        "golden project diagnostics: {diags:?}"
    );
    let show = Arc::clone(prepared.show());
    assert_eq!(show.pixel_count(), golden_expected().len());
    let layout = (*show.layout).clone();
    let ddp_order = layout
        .wires
        .iter()
        .find(|w| w.controller.to_string() == ids::C_DDP)
        .map(|w| w.order.clone())
        .expect("DDP wire in layout");
    assert_eq!(ddp_order.len(), 4, "sk6812 is an RGBW part: {ddp_order}");

    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(show.epoch, Duration::from_secs(5)));

    let expected = golden_expected();
    let mut asm = Assembler::new(&layout, &Filter::default()).unwrap();
    let mut matching = 0usize;
    let mut ddp_checked = 0usize;
    let deadline = Instant::now() + Duration::from_secs(20);
    while matching < MATCHING_FRAMES {
        assert!(
            Instant::now() < deadline,
            "no golden frame: {matching} matching, last {:?}",
            asm.pixels()
        );
        engine.poll();
        let Some((proto, bytes)) = cap.next(Duration::from_millis(50)) else {
            continue;
        };
        let packet = decode(proto, &bytes).unwrap();
        // Wire-level check of the RGBW extraction (W = min(R, G, B) = 0.2 → 51).
        if let Decoded::Ddp { data, offset, .. } = &packet
            && matching > 0
        {
            assert_eq!(*offset, 0);
            let px: Vec<u8> = ddp_order
                .chars()
                .map(|c| match c {
                    'R' => 51,
                    'G' => 0,
                    'B' => 102,
                    'W' => 51,
                    other => panic!("unexpected channel {other}"),
                })
                .collect();
            assert_eq!(data.len(), 4 * px.len());
            for chunk in data.chunks(px.len()) {
                assert_eq!(chunk, &px[..], "DDP RGBW wire bytes");
            }
            ddp_checked += 1;
        }
        if asm.feed(&packet) {
            if asm.pixels() == &expected[..] {
                matching += 1;
            } else {
                assert_eq!(
                    matching,
                    0,
                    "frame diverged after matching: {:?}",
                    asm.pixels()
                );
            }
        }
    }
    assert!(ddp_checked > 0, "no DDP packet checked");

    // Graceful shutdown without signals.
    let report = engine.shutdown().unwrap();
    assert!(report.totals.frames > 0);
    assert_eq!(report.output.errors, 0, "send errors: {report:?}");
    assert!(report.output.packets > 0);
    let tail = cap.finish();
    check_shutdown_tail(&tail);
}

/// The last packets of each protocol are black, and sACN ends with stream-terminated ×3.
fn check_shutdown_tail(tail: &[(Protocol, Vec<u8>)]) {
    let decoded: Vec<Decoded<'_>> = tail.iter().map(|(p, b)| decode(*p, b).unwrap()).collect();

    let terminated = decoded
        .iter()
        .filter(|d| {
            matches!(
                d,
                Decoded::SacnData {
                    terminated: true,
                    universe: 7,
                    ..
                }
            )
        })
        .count();
    assert_eq!(terminated, 3, "sACN stream-terminated packets");
    let last_sacn = decoded
        .iter()
        .rev()
        .find(|d| {
            matches!(
                d,
                Decoded::SacnData {
                    terminated: false,
                    ..
                }
            )
        })
        .expect("sACN data before termination");
    let Decoded::SacnData { data, .. } = last_sacn else {
        unreachable!()
    };
    assert_eq!(data.len(), common::GOLDEN_LINE_PX * 3);
    assert!(data.iter().all(|&b| b == 0), "last sACN frame is black");

    let last_artnet = decoded
        .iter()
        .rev()
        .find(|d| matches!(d, Decoded::ArtDmx { .. }))
        .expect("Art-Net data at shutdown");
    let Decoded::ArtDmx { data, universe, .. } = last_artnet else {
        unreachable!()
    };
    assert_eq!(*universe, 3);
    assert!(data.iter().all(|&b| b == 0), "last Art-Net frame is black");

    let last_ddp = decoded
        .iter()
        .rev()
        .find(|d| matches!(d, Decoded::Ddp { .. }))
        .expect("DDP data at shutdown");
    let Decoded::Ddp { data, push, .. } = last_ddp else {
        unreachable!()
    };
    assert!(*push, "the final DDP packet pushes");
    assert!(data.iter().all(|&b| b == 0), "last DDP frame is black");
}
