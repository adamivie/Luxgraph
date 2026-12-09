//! Engine lifecycle over loopback: signal-free graceful shutdown of the demo show (black frame
//! per device, sACN stream-terminated ×3 on every universe), silence while disarmed, and a live
//! republish (epoch 2) that carries live values and switches output exactly at the new epoch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{Capture, TempDir, demo_project, golden_project};
use lux_core::SystemClock;
use lux_core::time::Epoch;
use lux_engine::cli::SetArg;
use lux_engine::params::{resolve_set, set_event};
use lux_engine::{Engine, EngineOptions, prepare};
use lux_output::decode::{Decoded, Protocol, decode};
use lux_recv::{Assembler, Filter};

fn start(project: &std::path::Path, arm: bool) -> Engine {
    let mut opts = EngineOptions::new(project);
    opts.arm = arm;
    opts.play = true;
    opts.threads = 2;
    let prepared = prepare(&opts).unwrap();
    let epoch = prepared.show().epoch;
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(epoch, Duration::from_secs(5)));
    engine
}

#[test]
fn stop_flag_shuts_down_gracefully_with_black_and_sacn_terminate() {
    let cap = Capture::start();
    let dir = TempDir::new("shutdown");
    let project = demo_project(dir.path(), cap.ports);
    let mut engine = start(&project, true);

    // What a SIGINT handler does: set the stop flag; the Control loop returns.
    let stop = engine.stop_flag();
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, Ordering::Release);
    });
    let t0 = Instant::now();
    engine.run_until_stopped(None);
    assert!(t0.elapsed() < Duration::from_secs(5));
    setter.join().unwrap();
    let report = engine.shutdown().unwrap();
    assert!(report.totals.frames >= 8, "{report:?}");
    assert_eq!(report.output.errors, 0);

    let packets = cap.finish();
    let decoded: Vec<(Protocol, Decoded<'_>)> = packets
        .iter()
        .map(|(p, b)| (*p, decode(*p, b).unwrap()))
        .collect();

    // sACN: the roofline spans universes 1 and 2; each ends with black data then 3 terminates.
    let mut per_universe: BTreeMap<u16, Vec<(bool, bool)>> = BTreeMap::new();
    for (_, d) in &decoded {
        if let Decoded::SacnData {
            universe,
            terminated,
            data,
            ..
        } = d
        {
            per_universe
                .entry(*universe)
                .or_default()
                .push((*terminated, data.iter().all(|&b| b == 0)));
        }
    }
    assert_eq!(per_universe.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
    for (u, seq) in &per_universe {
        let n = seq.len();
        assert!(n > 4, "universe {u}: too few packets");
        assert_eq!(
            &seq[n - 3..],
            &[(true, true); 3],
            "universe {u}: stream-terminated ×3 at the end"
        );
        assert_eq!(
            seq[n - 4],
            (false, true),
            "universe {u}: black frame before terminate"
        );
        assert!(
            seq[..n - 3].iter().all(|(t, _)| !t),
            "universe {u}: terminated only at shutdown"
        );
        assert!(
            seq.iter().any(|(_, black)| !black),
            "universe {u}: the show rendered something"
        );
    }

    // Art-Net (universes 10, 11) and DDP: the last frame is black.
    let mut last_artnet: BTreeMap<u16, bool> = BTreeMap::new();
    let mut last_ddp_black = None;
    for (_, d) in &decoded {
        match d {
            Decoded::ArtDmx { universe, data, .. } => {
                last_artnet.insert(*universe, data.iter().all(|&b| b == 0));
            }
            Decoded::Ddp { data, .. } => last_ddp_black = Some(data.iter().all(|&b| b == 0)),
            _ => {}
        }
    }
    assert_eq!(
        last_artnet.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([10, 11])
    );
    assert!(last_artnet.values().all(|&b| b), "Art-Net ends black");
    assert_eq!(last_ddp_black, Some(true), "DDP ends black");
    assert!(
        decoded.iter().any(|(_, d)| matches!(d, Decoded::ArtSync)),
        "ArtSync follows Art-Net data"
    );
}

#[test]
fn disarmed_engine_is_silent() {
    let cap = Capture::start();
    let dir = TempDir::new("disarmed");
    let project = demo_project(dir.path(), cap.ports);
    let mut engine = start(&project, false);
    for _ in 0..30 {
        engine.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(engine.frames_rendered() > 0, "render runs while disarmed");
    let report = engine.shutdown().unwrap();
    assert_eq!(report.output.packets, 0);
    assert!(
        cap.finish().is_empty(),
        "nothing on the wire while disarmed"
    );
}

/// Waits until the assembler completes a frame whose first pixel equals `want`.
fn wait_first_pixel(engine: &mut Engine, cap: &Capture, asm: &mut Assembler, want: [u8; 3]) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "first pixel never became {want:?}: {:?}",
            asm.pixels().first()
        );
        engine.poll();
        if let Some((p, b)) = cap.next(Duration::from_millis(50))
            && asm.feed(&decode(p, &b).unwrap())
            && asm.pixels().first() == Some(&want)
        {
            return;
        }
    }
}

#[test]
fn republish_carries_live_values_into_the_new_epoch() {
    let cap = Capture::start();
    let dir = TempDir::new("republish");
    let project = golden_project(dir.path(), cap.ports, false);
    let mut opts = EngineOptions::new(&project);
    opts.arm = true;
    opts.threads = 2;
    let prepared = prepare(&opts).unwrap();
    let doc = prepared.document.clone();
    let hz = prepared.render_hz;
    let layout = (*prepared.show().layout).clone();
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(Epoch(1), Duration::from_secs(5)));
    let mut asm = Assembler::new(&layout, &Filter::default()).unwrap();

    // Golden line pixel (0.4, 0.2, 0) → (102, 51, 0); halve it with a live master value.
    wait_first_pixel(&mut engine, &cap, &mut asm, [102, 51, 0]);
    engine
        .set(&SetArg {
            path: "/master/intensity".into(),
            value: serde_json::json!(0.5),
        })
        .unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, [51, 26, 0]);

    // Recompile the same document: epoch 2 must keep the live value (slot carry).
    let show2 = engine.publish(&doc, hz).unwrap();
    assert_eq!(show2.epoch, Epoch(2));
    assert!(engine.wait_for_epoch(Epoch(2), Duration::from_secs(5)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.output_counters().active_epoch < 2 {
        assert!(Instant::now() < deadline, "output never activated epoch 2");
        engine.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    // Every frame after the switch still carries the live value.
    let mut frames = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    while frames < 5 {
        assert!(Instant::now() < deadline);
        engine.poll();
        if let Some((p, b)) = cap.next(Duration::from_millis(50))
            && asm.feed(&decode(p, &b).unwrap())
        {
            assert_eq!(
                asm.pixels().first(),
                Some(&[51, 26, 0]),
                "live value lost at swap"
            );
            frames += 1;
        }
    }
    let report = engine.shutdown().unwrap();
    assert_eq!(report.epoch, Epoch(2));
    assert_eq!(report.totals.swaps, 2);
}

/// A2 deviation 14 hardened: a live value that Control re-sends after a swap can itself be
/// overtaken by the next swap (two epochs back to back); it must still land.
#[test]
fn a_live_value_resent_after_a_swap_survives_the_next_swap() {
    let cap = Capture::start();
    let dir = TempDir::new("resend-swap");
    let project = golden_project(dir.path(), cap.ports, false);
    let mut opts = EngineOptions::new(&project);
    opts.arm = true;
    opts.threads = 2;
    let prepared = prepare(&opts).unwrap();
    let doc = prepared.document.clone();
    let hz = prepared.render_hz;
    let layout = (*prepared.show().layout).clone();
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(Epoch(1), Duration::from_secs(5)));
    let mut asm = Assembler::new(&layout, &Filter::default()).unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, [102, 51, 0]);

    // Two epochs compiled up front, so they can be installed back to back.
    let mut compiler = engine.take_compiler().unwrap();
    let second = compiler.compile(&doc, hz).unwrap();
    let third = compiler.compile(&doc, hz).unwrap();

    // `live.set` for epoch 1 (noted, then sent) with epoch 2 installed before Control polls:
    // Render applies the swap first and discards the event (it carries epoch 1).
    let set = SetArg {
        path: "/master/intensity".into(),
        value: serde_json::json!(0.5),
    };
    let show1 = engine.show().unwrap();
    let (slot, value) = resolve_set(&show1, &set).unwrap();
    engine.record_live(&set.path, &set.value);
    engine.send(set_event(&show1, slot, value)).unwrap();
    let Ok(_) = engine.try_install(Box::new(second)) else {
        panic!("swap ring full")
    };
    // The poll that sees Render acknowledge epoch 2 re-sends the value for epoch 2 ...
    assert!(engine.wait_for_epoch(Epoch(2), Duration::from_secs(5)));
    // ... and epoch 3 is installed at once, so Render applies that swap before the re-sent
    // event, which is discarded in turn.
    let Ok(_) = engine.try_install(Box::new(third)) else {
        panic!("swap ring full")
    };
    assert!(engine.wait_for_epoch(Epoch(3), Duration::from_secs(5)));
    wait_first_pixel(&mut engine, &cap, &mut asm, [51, 26, 0]);
    let report = engine.shutdown().unwrap();
    assert_eq!(report.epoch, Epoch(3));
}
