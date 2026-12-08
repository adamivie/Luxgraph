//! Test-pattern overlays (M1e, 04 §10.8.1): generated on Render after the mixer, visible on
//! the wire from the next frames, cleared by panic and by blackout (they do not come back
//! when the blackout is released) and by an explicit stop.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Capture, TempDir, golden_project};
use lux_core::SystemClock;
use lux_core::rt::ControlEvent;
use lux_core::time::Epoch;
use lux_engine::{Engine, EngineOptions, prepare};
use lux_output::decode::decode;
use lux_output::render_overlay::OverlayTarget;
use lux_output::test_pattern::TestPattern;
use lux_recv::{Assembler, Filter};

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
fn test_pattern_shows_and_panic_blackout_and_stop_clear_it() {
    const CONTENT: [u8; 3] = [102, 51, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    let cap = Capture::start();
    let dir = TempDir::new("overlay");
    let project = golden_project(dir.path(), cap.ports, false);
    let mut opts = EngineOptions::new(&project);
    opts.arm = true;
    opts.threads = 2;
    let prepared = prepare(&opts).unwrap();
    let layout = (*prepared.show().layout).clone();
    let mut engine = Engine::start(prepared, &opts, Arc::new(SystemClock::new())).unwrap();
    assert!(engine.wait_for_epoch(Epoch(1), Duration::from_secs(5)));
    let mut asm = Assembler::new(&layout, &Filter::default()).unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, CONTENT);

    // Explicit stop.
    engine
        .start_test_pattern(OverlayTarget::All, TestPattern::SolidB, 1.0)
        .unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, BLUE);
    engine.stop_test_pattern().unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, CONTENT);

    // Panic.
    engine
        .start_test_pattern(OverlayTarget::All, TestPattern::SolidB, 1.0)
        .unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, BLUE);
    engine.send(ControlEvent::Panic).unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, CONTENT);

    // Blackout: black while on, content (not the pattern) once released.
    engine
        .start_test_pattern(OverlayTarget::All, TestPattern::SolidB, 1.0)
        .unwrap();
    wait_first_pixel(&mut engine, &cap, &mut asm, BLUE);
    engine.overrides().set_blackout(true);
    wait_first_pixel(&mut engine, &cap, &mut asm, [0, 0, 0]);
    // Let Render observe the blackout for a few ticks.
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        engine.poll();
        let _ = cap.next(Duration::from_millis(10));
    }
    engine.overrides().set_blackout(false);
    wait_first_pixel(&mut engine, &cap, &mut asm, CONTENT);

    let report = engine.shutdown().unwrap();
    assert_eq!(report.output.errors, 0);
}
