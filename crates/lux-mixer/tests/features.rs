//! Mixer feature tests through compile + the CPU executor: blend goldens, gain stage, groups,
//! inserts, sends, scope, meters, clip launch/quantize, flash, fade to black and the 09 Part D
//! no-limiter guarantee.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::*;
use lux_core::id::{GraphId, InsertId};
use lux_mixer::model::{
    BeatDiv, BusInputMode, ClipSlot, Insert, MixerDoc, Quantize, ScopeStage, Send, SendTap,
    SlotClip, TrackScope,
};
use lux_mixer::{MixCx, StageScopes, StripMeter, TransportCx};
use lux_model::doc::stage::SelectionExpr;
use lux_render::BlendMode;
use lux_render::blend::{GOLDEN_CASES, GOLDEN_DST, GOLDEN_OPACITY, GOLDEN_SRC};

const OPAQUE_RED: Px = [1.0, 0.0, 0.0, 0.0, 1.0];

fn doc_of(tracks: Vec<lux_mixer::model::Track>, order: &[u128]) -> MixerDoc {
    let mut d = MixerDoc::default();
    for t in tracks {
        d.tracks.insert(t.id, t);
    }
    d.track_order = order.iter().map(|n| tid(*n)).collect();
    d
}

/// Bottom track 1 holds `GOLDEN_DST`, top track 2 holds `GOLDEN_SRC` in `mode` at 0.5.
fn golden_doc(mode: BlendMode) -> MixerDoc {
    let mut top = content(2);
    top.mixer.blend = mode;
    top.mixer.opacity = GOLDEN_OPACITY;
    doc_of(vec![content(1), top], &[1, 2])
}

fn golden_sources(h: &Harness) -> Sources {
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[GOLDEN_DST]);
    src.set(h.lookup.clip_instance(tid(2), 0), &[GOLDEN_SRC]);
    src
}

#[test]
fn golden_blend_table_through_the_mixer() {
    for (mode, want) in GOLDEN_CASES {
        let mut h = Harness::new(&golden_doc(mode), 1);
        assert!(h.diagnostics.is_empty(), "{mode:?}: {:?}", h.diagnostics);
        let mut src = golden_sources(&h);
        let got = h.run(&mut src)[0];
        assert_px(got, want, 1e-6, &format!("{mode:?}"));
    }
}

#[test]
fn live_blend_slot_switches_mode() {
    let mut h = Harness::new(&golden_doc(BlendMode::Normal), 1);
    let mut src = golden_sources(&h);
    for (mode, want) in GOLDEN_CASES {
        h.track(2, "mixer/blend", f32::from(mode.index()));
        let got = h.run(&mut src)[0];
        assert_px(got, want, 1e-6, &format!("live {mode:?}"));
    }
}

#[test]
fn opacity_scales_alpha_intensity_does_not() {
    let px: Px = [0.8, 0.4, 0.2, 0.1, 1.0];
    let d = doc_of(vec![content(1)], &[1]);
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[px]);
    h.track(1, "mixer/opacity", 0.5);
    assert_px(
        h.run(&mut src)[0],
        [0.4, 0.2, 0.1, 0.05, 0.5],
        1e-6,
        "opacity",
    );
    h.track(1, "mixer/opacity", 1.0);
    h.track(1, "mixer/intensity", 0.5);
    assert_px(
        h.run(&mut src)[0],
        [0.4, 0.2, 0.1, 0.05, 1.0],
        1e-6,
        "intensity",
    );
}

#[test]
fn master_intensity_and_sanitize() {
    let d = doc_of(vec![content(1)], &[1]);
    let mut h = Harness::new(&d, 2);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[100.0, -1.0, 0.5, 0.5, 2.0], [0.5, 0.25, 0.0, 1.0, 1.0]],
    );
    h.set("/master/intensity", 0.5);
    let out = h.run(&mut src);
    // Colour clamps to [0, FRAME_MAX = 64] after the grand master, α to [0, 1].
    assert_px(out[0], [50.0, 0.0, 0.25, 0.25, 1.0], 1e-6, "sanitized");
    assert_px(out[1], [0.25, 0.125, 0.0, 0.5, 1.0], 1e-6, "scaled");
}

#[test]
fn wrong_size_sources_and_empty_documents_are_black() {
    let d = doc_of(vec![content(1)], &[1]);
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[OPAQUE_RED, OPAQUE_RED]);
    assert_eq!(h.run(&mut src), vec![[0.0; 5]]);

    let mut empty = Harness::new(&MixerDoc::default(), 3);
    assert_eq!(empty.run(&mut Sources::default()), vec![[0.0; 5]; 3]);
}

#[test]
fn layer_order_is_bottom_first() {
    let green: Px = [0.0, 1.0, 0.0, 0.0, 1.0];
    for (order, want) in [([1, 2], green), ([2, 1], OPAQUE_RED)] {
        let mut tracks = vec![content(1), content(2)];
        for t in &mut tracks {
            t.mixer.blend = BlendMode::Normal;
        }
        let d = doc_of(tracks, &order);
        let mut h = Harness::new(&d, 1);
        let mut src = Sources::default();
        src.set(h.lookup.clip_instance(tid(1), 0), &[OPAQUE_RED]);
        src.set(h.lookup.clip_instance(tid(2), 0), &[green]);
        assert_px(h.run(&mut src)[0], want, 0.0, &format!("{order:?}"));
    }
}

/// A group holding one Normal child at full is that child: `group(mode, o)` must equal a flat
/// track in `mode` at `o`, for every mode.
#[test]
fn single_child_group_equals_flat_track() {
    for mode in BlendMode::ALL {
        let mut g = group(10, &[2]);
        g.mixer.blend = mode;
        g.mixer.opacity = GOLDEN_OPACITY;
        let d = doc_of(vec![content(1), content(2), g], &[1, 10]);
        let mut h = Harness::new(&d, 1);
        assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
        let mut src = golden_sources(&h);
        let want = GOLDEN_CASES[usize::from(mode.index())].1;
        assert_px(h.run(&mut src)[0], want, 1e-6, &format!("group {mode:?}"));
    }
}

#[test]
fn groups_nest_and_mute_their_subtree() {
    // G1 { A, G2 { B } }; children composite inside, G2 at 0.5 inside G1.
    let mut g2 = group(20, &[2]);
    g2.mixer.opacity = 0.5;
    g2.mixer.blend = BlendMode::Normal;
    let mut b = content(2);
    b.mixer.blend = BlendMode::Add;
    let d = doc_of(vec![content(1), b, g2, group(10, &[1, 20])], &[10]);
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[0.2, 0.0, 0.0, 0.0, 1.0]],
    );
    src.set(
        h.lookup.clip_instance(tid(2), 0),
        &[[0.0, 0.4, 0.0, 0.0, 1.0]],
    );
    // G2 frame = B; composited Normal at 0.5 over A: g = 0.4·0.5, r = 0.2·0.5.
    assert_px(
        h.run(&mut src)[0],
        [0.1, 0.2, 0.0, 0.0, 1.0],
        1e-6,
        "nested",
    );
    h.track(20, "mixer/mute", 1.0);
    src.evaluated.clear();
    assert_px(
        h.run(&mut src)[0],
        [0.2, 0.0, 0.0, 0.0, 1.0],
        1e-6,
        "G2 muted",
    );
    assert!(
        !src.evaluated.contains(&h.lookup.clip_instance(tid(2), 0)),
        "a muted group's children are not evaluated"
    );
}

fn halve(p: Px) -> Px {
    [p[0] * 0.5, p[1] * 0.5, p[2] * 0.5, p[3] * 0.5, p[4]]
}

fn insert(n: u128, mix: f32) -> Insert {
    Insert {
        id: InsertId::from_u128(0x1_0000 + n),
        name: "fx".into(),
        graph: GraphId::from_u128(0x2_0000 + n),
        bypass: false,
        mix,
    }
}

#[test]
fn inserts_bypass_and_dry_wet() {
    let mut t = content(1);
    t.inserts.push_back(insert(1, 1.0));
    let d = doc_of(vec![t], &[1]);
    let mut h = Harness::new(&d, 1);
    let fx = h.lookup.inserts[&InsertId::from_u128(0x1_0001)];
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[OPAQUE_RED]);
    src.effects.insert(fx, halve);
    assert_px(h.run(&mut src)[0], [0.5, 0.0, 0.0, 0.0, 1.0], 1e-6, "wet");
    let mix = format!(
        "/tracks/{}/inserts/{}/mix",
        tid(1),
        InsertId::from_u128(0x1_0001)
    );
    h.set(&mix, 0.5);
    assert_px(
        h.run(&mut src)[0],
        [0.75, 0.0, 0.0, 0.0, 1.0],
        1e-6,
        "dry/wet",
    );
    let bypass = format!(
        "/tracks/{}/inserts/{}/bypass",
        tid(1),
        InsertId::from_u128(0x1_0001)
    );
    h.set(&bypass, 1.0);
    src.inserts_run.clear();
    assert_px(h.run(&mut src)[0], OPAQUE_RED, 0.0, "bypassed");
    assert!(
        src.inserts_run.is_empty(),
        "a bypassed insert is not evaluated"
    );
}

#[test]
fn bus_and_master_inserts_run_in_order() {
    let mut d = doc_of(vec![content(1)], &[1]);
    let x = add_bus(&mut d, 1);
    d.buses
        .get_mut(&x)
        .expect("bus")
        .inserts
        .push_back(insert(2, 1.0));
    d.master.inserts.push_back(insert(3, 1.0));
    d.buses.get_mut(&x).expect("bus").mixer.blend = BlendMode::Normal;
    d.tracks.get_mut(&tid(1)).expect("track").sends.insert(
        x,
        Send {
            amount: 1.0,
            tap: SendTap::Post,
            enabled: true,
        },
    );
    let mut h = Harness::new(&d, 1);
    assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[0.4, 0.0, 0.0, 0.0, 1.0]],
    );
    for n in [2, 3] {
        src.effects
            .insert(h.lookup.inserts[&InsertId::from_u128(0x1_0000 + n)], halve);
    }
    // Track 0.4, bus (0.4 halved = 0.2) Normal over it → 0.2; master halves → 0.1.
    assert_px(
        h.run(&mut src)[0],
        [0.1, 0.0, 0.0, 0.0, 1.0],
        1e-6,
        "bus + master inserts",
    );
}

#[test]
fn pre_and_post_sends() {
    for (tap, want_bus) in [(SendTap::Pre, 0.8), (SendTap::Post, 0.4)] {
        let mut d = MixerDoc::default();
        let x = add_bus(&mut d, 1);
        d.buses.get_mut(&x).expect("bus").mixer.blend = BlendMode::Add;
        let mut a = content(1);
        a.mixer.opacity = 0.5;
        a.mixer.blend = BlendMode::Add;
        a.sends.insert(
            x,
            Send {
                amount: 1.0,
                tap,
                enabled: true,
            },
        );
        d.tracks.insert(a.id, a);
        d.track_order.push_back(tid(1));
        let mut h = Harness::new(&d, 1);
        let mut src = Sources::default();
        src.set(
            h.lookup.clip_instance(tid(1), 0),
            &[[0.8, 0.0, 0.0, 0.0, 1.0]],
        );
        let got = h.run(&mut src)[0];
        assert!((got[0] - (0.4 + want_bus)).abs() < 1e-6, "{tap:?}: {got:?}");
        // The send amount is live.
        h.set(&format!("/tracks/{}/mixer/send/{x}", tid(1)), 0.0);
        let got = h.run(&mut src)[0];
        assert!((got[0] - 0.4).abs() < 1e-6, "{tap:?} amount 0: {got:?}");
    }
}

#[test]
fn bus_input_modes_accumulate() {
    for (mode, want) in [
        (BusInputMode::Add, 0.9),
        (BusInputMode::Max, 0.6),
        (BusInputMode::Over, 0.6),
    ] {
        let mut d = MixerDoc::default();
        let x = add_bus(&mut d, 1);
        d.buses.get_mut(&x).expect("bus").input = mode;
        for n in [1u128, 2] {
            let mut t = content(n);
            t.mixer.mute = false;
            t.mixer.opacity = 0.0; // only the pre send reaches the output
            t.sends.insert(
                x,
                Send {
                    amount: 1.0,
                    tap: SendTap::Pre,
                    enabled: true,
                },
            );
            d.tracks.insert(t.id, t);
            d.track_order.push_back(tid(n));
        }
        let mut h = Harness::new(&d, 1);
        let mut src = Sources::default();
        src.set(
            h.lookup.clip_instance(tid(1), 0),
            &[[0.3, 0.0, 0.0, 0.0, 1.0]],
        );
        src.set(
            h.lookup.clip_instance(tid(2), 0),
            &[[0.6, 0.0, 0.0, 0.0, 1.0]],
        );
        let got = h.run(&mut src)[0];
        assert!((got[0] - want).abs() < 1e-6, "{mode:?}: {got:?}");
    }
}

/// Resolver with fixed weights, standing in for the stage.
struct Weights(Arc<[f32]>);

impl StageScopes for Weights {
    fn mask(&self, _: &TrackScope) -> Result<Arc<[f32]>, lux_mixer::ScopeError> {
        Ok(Arc::clone(&self.0))
    }
}

struct Unresolvable;

impl StageScopes for Unresolvable {
    fn mask(&self, _: &TrackScope) -> Result<Arc<[f32]>, lux_mixer::ScopeError> {
        Err(lux_mixer::ScopeError::Unresolved("no stage".into()))
    }
}

fn scoped(stage: ScopeStage) -> MixerDoc {
    let mut t = content(1);
    t.scope = Some(TrackScope {
        selection: SelectionExpr::All,
        invert: false,
        feather_m: 0.0,
        canvas: None,
        stage,
    });
    t.inserts.push_back(insert(1, 1.0));
    doc_of(vec![t], &[1])
}

#[test]
fn scope_masks_premultiplied_pixels() {
    let weights = Weights(Arc::from(vec![1.0f32, 0.5, 0.0]));
    for stage in [ScopeStage::PreInserts, ScopeStage::PostInserts] {
        let d = scoped(stage);
        let mut h = Harness::with_scopes(&d, 3, Some(&weights));
        assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
        let mut src = Sources::default();
        src.set(
            h.lookup.clip_instance(tid(1), 0),
            &[[0.8, 0.0, 0.0, 0.0, 1.0]; 3],
        );
        // The insert turns α into red and makes the pixel opaque: masked before it, the
        // insert sees the mask but restores α; masked after it, α is masked too.
        src.effects
            .insert(h.lookup.inserts[&InsertId::from_u128(0x1_0001)], |p| {
                [p[4], 0.0, 0.0, 0.0, 1.0]
            });
        let out = h.run(&mut src);
        let r: Vec<f32> = out.iter().map(|p| p[0]).collect();
        let a: Vec<f32> = out.iter().map(|p| p[4]).collect();
        assert_eq!(r, vec![1.0, 0.5, 0.0], "{stage:?}");
        let want_a = match stage {
            ScopeStage::PreInserts => vec![1.0, 1.0, 1.0],
            ScopeStage::PostInserts => vec![1.0, 0.5, 0.0],
        };
        assert_eq!(a, want_a, "{stage:?}");
    }
}

#[test]
fn unresolvable_or_missing_scope_silences_the_track() {
    let d = scoped(ScopeStage::PreInserts);
    let mut h = Harness::with_scopes(&d, 1, Some(&Unresolvable));
    assert!(h.codes().contains(&"E05-SCOPE"), "{:?}", h.codes());
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[OPAQUE_RED]);
    assert_eq!(h.run(&mut src), vec![[0.0; 5]]);
}

#[test]
fn meters_follow_gain_and_master() {
    let mut d = doc_of(vec![content(1)], &[1]);
    d.master.meters = true;
    let mut h = Harness::new(&d, 2);
    let px = [[0.5, 0.2, 0.1, 0.0, 1.0], [0.1, 0.9, 0.3, 0.2, 1.0]];
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &px);
    h.track(1, "mixer/opacity", 0.5);
    h.track(1, "mixer/intensity", 0.8);
    h.set("/master/intensity", 0.25);
    let out = h.run(&mut src);
    let strip = usize::from(h.rt.program().strip_of_track(tid(1)).expect("strip"));
    let reference = StripMeter::measure(frame(&px).view()).scaled(0.4);
    let m = h.rt.meters();
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-5 * (1.0 + b.abs());
    assert!(
        close(m.strips[strip].mean, reference.mean),
        "{:?} vs {reference:?}",
        m.strips[strip]
    );
    assert!(close(m.strips[strip].peak, reference.peak));
    let post = StripMeter::measure(frame(&out).view());
    assert!(
        close(m.master_post.mean, post.mean),
        "{:?} vs {post:?}",
        m.master_post
    );
    assert!(close(m.master_post.mean, m.master_pre.mean * 0.25));
}

/// A track with clips in slots 0 and 1 (instances from the lookup) and an empty slot 2.
fn launch_doc(quantize: Option<Quantize>) -> MixerDoc {
    let mut t = content(1);
    t.clip_slots.push_back(ClipSlot {
        clip: Some(SlotClip {
            clip: clip_of(tid(1), 1),
            graph: GraphId::from_u128(77),
            name: "b".into(),
        }),
        has_stop: true,
    });
    t.clip_slots.push_back(ClipSlot {
        clip: None,
        has_stop: true,
    });
    t.launch_quantize = quantize;
    doc_of(vec![t], &[1])
}

fn launch_sources(h: &Harness) -> Sources {
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &[OPAQUE_RED]);
    src.set(
        h.lookup.clip_instance(tid(1), 1),
        &[[0.0, 1.0, 0.0, 0.0, 1.0]],
    );
    src
}

#[test]
fn clip_launch_and_stop_are_immediate_without_quantize() {
    let mut h = Harness::new(&launch_doc(None), 1);
    let mut src = launch_sources(&h);
    assert_px(h.run(&mut src)[0], OPAQUE_RED, 0.0, "autoplay slot 0");
    h.track(1, "session/slot", 2.0);
    assert_px(h.run(&mut src)[0], [0.0, 1.0, 0.0, 0.0, 1.0], 0.0, "slot 1");
    src.evaluated.clear();
    h.track(1, "session/slot", 0.0);
    assert_eq!(h.run(&mut src), vec![[0.0; 5]], "stopped");
    assert!(
        src.evaluated.is_empty(),
        "a stopped track evaluates nothing"
    );
    h.track(1, "session/slot", 1.0);
    assert_px(h.run(&mut src)[0], OPAQUE_RED, 0.0, "relaunch");
    // An empty slot with a stop button stops; out-of-range requests are ignored.
    h.track(1, "session/slot", 3.0);
    assert_eq!(h.run(&mut src), vec![[0.0; 5]], "empty slot stops");
    h.track(1, "session/slot", 1.0);
    let _ = h.run(&mut src);
    h.track(1, "session/slot", 40.0);
    assert_px(h.run(&mut src)[0], OPAQUE_RED, 0.0, "out of range ignored");
}

fn at(beat: f64) -> MixCx {
    MixCx {
        dt_s: Some(1.0 / 40.0),
        transport: Some(TransportCx {
            beat,
            playing: true,
            time_sig_num: 4,
            time_sig_den: 4,
        }),
    }
}

#[test]
fn clip_launch_waits_for_the_grid() {
    let mut h = Harness::new(&launch_doc(Some(Quantize::Beats(BeatDiv::Quarter))), 1);
    let mut src = launch_sources(&h);
    assert_px(h.run_with(&at(0.2), &mut src)[0], OPAQUE_RED, 0.0, "start");
    h.track(1, "session/slot", 2.0);
    assert_px(
        h.run_with(&at(0.5), &mut src)[0],
        OPAQUE_RED,
        0.0,
        "pending",
    );
    let strip = h.rt.program().strip_of_track(tid(1)).expect("strip");
    assert_eq!(h.rt.play_state(strip).pending.map(|p| p.0), Some(2));
    assert_px(
        h.run_with(&at(0.99), &mut src)[0],
        OPAQUE_RED,
        0.0,
        "still pending",
    );
    assert_px(
        h.run_with(&at(1.0), &mut src)[0],
        [0.0, 1.0, 0.0, 0.0, 1.0],
        0.0,
        "on the beat",
    );

    // Bars(1) in 4/4: requested at beat 1.5 → lands on beat 4.
    let mut h = Harness::new(&launch_doc(Some(Quantize::Bars(1))), 1);
    let mut src = launch_sources(&h);
    let _ = h.run_with(&at(1.0), &mut src);
    h.track(1, "session/slot", 2.0);
    for beat in [1.5, 2.0, 3.99] {
        assert_px(
            h.run_with(&at(beat), &mut src)[0],
            OPAQUE_RED,
            0.0,
            &format!("{beat}"),
        );
    }
    assert_px(
        h.run_with(&at(4.0), &mut src)[0],
        [0.0, 1.0, 0.0, 0.0, 1.0],
        0.0,
        "bar line",
    );
}

#[test]
fn session_quantize_is_the_track_default() {
    let mut d = launch_doc(None);
    d.session.launch_quantize = Quantize::Beats(BeatDiv::Half);
    let mut h = Harness::new(&d, 1);
    let mut src = launch_sources(&h);
    let _ = h.run_with(&at(0.1), &mut src);
    h.track(1, "session/slot", 2.0);
    assert_px(
        h.run_with(&at(1.0), &mut src)[0],
        OPAQUE_RED,
        0.0,
        "half grid: not yet",
    );
    assert_px(
        h.run_with(&at(2.0), &mut src)[0],
        [0.0, 1.0, 0.0, 0.0, 1.0],
        0.0,
        "beat 2",
    );
}

#[test]
fn track_and_master_flash() {
    let mut d = doc_of(vec![content(1)], &[1]);
    d.master.flash.master_color = [0.0, 0.0, 1.0, 0.0];
    d.master.flash.master_level = 0.5;
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[0.5, 0.0, 0.0, 0.0, 1.0]],
    );
    h.track(1, "mixer/opacity", 0.0);
    h.track(1, "flash", 1.0);
    assert_px(
        h.run(&mut src)[0],
        [0.5, 0.0, 0.0, 0.0, 1.0],
        0.0,
        "track flash: full on",
    );
    h.track(1, "flash", 0.0);
    h.set("/master/flash", 1.0);
    h.set("/master/intensity", 0.0);
    // Flash is after the grand master (a blackout does not hide a flash).
    assert_px(
        h.run(&mut src)[0],
        [0.0, 0.0, 0.5, 0.0, 0.5],
        1e-6,
        "master flash",
    );
}

#[test]
fn fade_to_black_ramps_with_frame_time() {
    let mut d = doc_of(vec![content(1)], &[1]);
    d.master.fade_to_black.time_s = 1.0;
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[1.0, 0.0, 0.0, 0.0, 1.0]],
    );
    let cx = MixCx {
        dt_s: Some(0.25),
        transport: None,
    };
    assert_eq!(h.run_with(&cx, &mut src)[0][0], 1.0);
    h.set("/master/ftb", 1.0);
    for want in [0.75, 0.5, 0.25, 0.0, 0.0] {
        let r = h.run_with(&cx, &mut src)[0][0];
        assert!((r - want).abs() < 1e-6, "down: {r} vs {want}");
    }
    h.set("/master/ftb", 0.0);
    for want in [0.25, 0.5, 0.75, 1.0, 1.0] {
        let r = h.run_with(&cx, &mut src)[0][0];
        assert!((r - want).abs() < 1e-6, "up: {r} vs {want}");
    }
    // Without a frame time the fade is a cut.
    h.set("/master/ftb", 1.0);
    assert_eq!(h.run(&mut src)[0][0], 0.0);
}

/// 09 Part D: the master epilogue has no limiter, so a 20 Hz full-rig strobe at 40 fps reaches
/// the output untouched: every frame alternates exactly full on / full off.
#[test]
fn no_limiter_full_rig_strobe_passes_unchanged() {
    const PIXELS: usize = 512;
    let d = doc_of(vec![content(1)], &[1]);
    let mut h = Harness::new(&d, PIXELS);
    let mut src = Sources::default();
    src.set(h.lookup.clip_instance(tid(1), 0), &vec![[1.0; 5]; PIXELS]);
    let cx = MixCx {
        dt_s: Some(1.0 / 40.0),
        transport: None,
    };
    for frame in 0..400 {
        let on = frame % 2 == 0;
        h.track(1, "mixer/opacity", if on { 1.0 } else { 0.0 });
        let out = h.run_with(&cx, &mut src);
        let want = if on { [1.0; 5] } else { [0.0; 5] };
        assert!(
            out.iter().all(|p| *p == want),
            "frame {frame}: {:?}",
            out[0]
        );
    }
    assert!(
        lux_mixer::MASTER_EPILOGUE
            .iter()
            .all(|s| !format!("{s:?}").to_lowercase().contains("limit"))
    );
}
