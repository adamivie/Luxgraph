//! 05-15 solo matrix (≥ 40 cases): groups × buses × `solo_safe` × mute, checked through the
//! real compile + CPU executor (see the semantics on `lux_mixer::solo`).
//!
//! Topology (all blends Add, all strips opacity/intensity 1):
//!
//! ```text
//! G (group) ─┬─ A  r = 1   ── post send 0.5 → X
//!            └─ B  g = 1   ── post send 0.5 → Y
//! C            b = 1       ── pre  send 0.25 → X
//! D            w = 1       (solo_safe in the document)
//! X, Y: return buses (Add input), composited above the tracks
//! ```
//!
//! The master output decodes which paths reached it: `r = A + 0.5·Ax`, `g = B + 0.5·By`,
//! `b = C + 0.25·Cx`, `w = D`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use lux_mixer::model::{MixerDoc, Send, SendTap};

const A: u128 = 1;
const B: u128 = 2;
const C: u128 = 3;
const D: u128 = 4;
const G: u128 = 10;
const X: u128 = 1;
const Y: u128 = 2;

fn doc(extra_safe: &[&str]) -> MixerDoc {
    let mut d = MixerDoc::default();
    let x = add_bus(&mut d, X);
    let y = add_bus(&mut d, Y);
    let mut a = content(A);
    a.sends.insert(
        x,
        Send {
            amount: 0.5,
            tap: SendTap::Post,
            enabled: true,
        },
    );
    let mut b = content(B);
    b.sends.insert(
        y,
        Send {
            amount: 0.5,
            tap: SendTap::Post,
            enabled: true,
        },
    );
    let mut c = content(C);
    c.sends.insert(
        x,
        Send {
            amount: 0.25,
            tap: SendTap::Pre,
            enabled: true,
        },
    );
    let mut dd = content(D);
    dd.mixer.solo_safe = true;
    let mut g = group(G, &[A, B]);
    for name in extra_safe {
        match *name {
            "A" => a.mixer.solo_safe = true,
            "B" => b.mixer.solo_safe = true,
            "C" => c.mixer.solo_safe = true,
            "G" => g.mixer.solo_safe = true,
            "X" => d.buses.get_mut(&x).expect("X").mixer.solo_safe = true,
            "Y" => d.buses.get_mut(&y).expect("Y").mixer.solo_safe = true,
            other => panic!("unknown strip {other}"),
        }
    }
    for t in [a, b, c, dd, g] {
        d.tracks.insert(t.id, t);
    }
    d.track_order = [G, C, D].iter().map(|n| tid(*n)).collect();
    d
}

fn set_flag(h: &mut Harness, name: &str, field: &str) {
    match name {
        "A" => h.track(A, field, 1.0),
        "B" => h.track(B, field, 1.0),
        "C" => h.track(C, field, 1.0),
        "D" => h.track(D, field, 1.0),
        "G" => h.track(G, field, 1.0),
        "X" => h.bus(X, field, 1.0),
        "Y" => h.bus(Y, field, 1.0),
        other => panic!("unknown strip {other}"),
    }
}

fn split(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

/// `(mutes, solos, extra solo_safe, expected paths)`.
const CASES: &[(&str, &str, &str, &str)] = &[
    ("", "", "", "A Ax B By C Cx D"),
    ("A", "", "", "B By C Cx D"),
    ("B", "", "", "A Ax C Cx D"),
    ("G", "", "", "C Cx D"),
    ("C", "", "", "A Ax B By D"),
    ("D", "", "", "A Ax B By C Cx"),
    ("X", "", "", "A B By C D"),
    ("Y", "", "", "A Ax B C Cx D"),
    ("", "A", "", "A Ax D"),
    ("", "B", "", "B By D"),
    ("", "G", "", "A Ax B By D"),
    ("", "C", "", "C Cx D"),
    ("", "D", "", "D"),
    ("", "X", "", "Ax Cx D"),
    ("", "Y", "", "By D"),
    ("", "X Y", "", "Ax By Cx D"),
    ("", "A C", "", "A Ax C Cx D"),
    ("A", "A", "", "D"),
    ("G", "A", "", "D"),
    ("A", "G", "", "B By D"),
    ("X", "C", "", "C D"),
    ("A", "X", "", "Cx D"),
    ("X", "X", "", "D"),
    ("D", "D", "", ""),
    ("", "A", "C", "A Ax C Cx D"),
    ("", "C", "G", "C Cx D"),
    ("", "C", "A", "Ax C Cx D"),
    ("", "C", "A G", "A Ax C Cx D"),
    ("", "Y", "X", "By D"),
    ("", "Y", "A G", "A By D"),
    ("", "G X", "", "A Ax B Cx D"),
    ("Y", "B", "", "B D"),
    ("G", "B", "", "D"),
    ("A B", "", "", "C Cx D"),
    ("G", "G", "", "D"),
    ("C D", "", "", "A Ax B By"),
    ("A B C D", "", "", ""),
    ("", "A B", "", "A Ax B By D"),
    ("", "A", "B", "A Ax B By D"),
    ("", "C", "B", "By C Cx D"),
    ("", "X", "C", "Ax C Cx D"),
    ("B", "Y", "", "D"),
    ("", "X A", "", "A Ax Cx D"),
    ("X Y", "", "", "A B C D"),
    ("", "G Y", "", "A B By D"),
    ("D", "", "C", "A Ax B By C Cx"),
];

fn expected(paths: &str) -> Px {
    let mut px = [0.0f32; 5];
    for p in split(paths) {
        match p {
            "A" => px[0] += 1.0,
            "Ax" => px[0] += 0.5,
            "B" => px[1] += 1.0,
            "By" => px[1] += 0.5,
            "C" => px[2] += 1.0,
            "Cx" => px[2] += 0.25,
            "D" => px[3] += 1.0,
            other => panic!("unknown path {other}"),
        }
    }
    px
}

#[test]
fn solo_matrix() {
    assert!(CASES.len() >= 40, "05-15 asks for at least 40 cases");
    for (i, (mutes, solos, safe, want)) in CASES.iter().enumerate() {
        let d = doc(&split(safe));
        let mut h = Harness::new(&d, 1);
        assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
        let mut src = Sources::default();
        for (t, px) in [
            (A, [1.0, 0.0, 0.0, 0.0, 1.0]),
            (B, [0.0, 1.0, 0.0, 0.0, 1.0]),
            (C, [0.0, 0.0, 1.0, 0.0, 1.0]),
            (D, [0.0, 0.0, 0.0, 1.0, 1.0]),
        ] {
            src.set(h.lookup.clip_instance(tid(t), 0), &[px]);
        }
        for m in split(mutes) {
            set_flag(&mut h, m, "mixer/mute");
        }
        for s in split(solos) {
            set_flag(&mut h, s, "mixer/solo");
        }
        let got = h.run(&mut src)[0];
        let mut want_px = expected(want);
        // α: union of whatever reached the master (every source is opaque).
        want_px[4] = if want.trim().is_empty() { 0.0 } else { 1.0 };
        assert_px(
            got,
            want_px,
            1e-6,
            &format!("case {i}: mute [{mutes}] solo [{solos}] safe [{safe}] → want [{want}]"),
        );
    }
}

#[test]
fn inactive_strips_are_not_evaluated() {
    let d = doc(&[]);
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    for t in [A, B, C, D] {
        src.set(h.lookup.clip_instance(tid(t), 0), &[[0.1; 5]]);
    }
    h.track(C, "mixer/solo", 1.0);
    h.track(A, "mixer/mute", 1.0);
    let _ = h.run(&mut src);
    let mut evaluated = src.evaluated.clone();
    evaluated.sort_unstable();
    let mut want = vec![
        h.lookup.clip_instance(tid(C), 0),
        h.lookup.clip_instance(tid(D), 0),
    ];
    want.sort_unstable();
    assert_eq!(evaluated, want, "only C (soloed) and D (solo_safe) run");
}

#[test]
fn evaluate_when_muted_keeps_graphs_running_without_output() {
    let mut d = doc(&[]);
    d.tracks
        .get_mut(&tid(A))
        .expect("A")
        .mixer
        .evaluate_when_muted = true;
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    let ia = h.lookup.clip_instance(tid(A), 0);
    src.set(ia, &[[1.0, 0.0, 0.0, 0.0, 1.0]]);
    h.track(A, "mixer/mute", 1.0);
    let out = h.run(&mut src)[0];
    assert!(src.evaluated.contains(&ia), "evaluated while muted");
    assert_eq!(out[0], 0.0, "but contributes nothing (sends included)");
}

#[test]
fn flash_solo_silences_other_strips() {
    let mut d = doc(&[]);
    d.master.flash.track_mode = lux_mixer::model::TrackFlashMode::FullOnSolo;
    let mut h = Harness::new(&d, 1);
    let mut src = Sources::default();
    for (t, px) in [
        (A, [1.0, 0.0, 0.0, 0.0, 1.0]),
        (B, [0.0, 1.0, 0.0, 0.0, 1.0]),
        (C, [0.0, 0.0, 1.0, 0.0, 1.0]),
        (D, [0.0, 0.0, 0.0, 1.0, 1.0]),
    ] {
        src.set(h.lookup.clip_instance(tid(t), 0), &[px]);
    }
    h.track(C, "mixer/opacity", 0.2);
    h.track(C, "flash", 1.0);
    let out = h.run(&mut src)[0];
    // C at full (flash overrides opacity 0.2), its pre send; D is solo_safe.
    let mut want = expected("C Cx D");
    want[4] = 1.0;
    assert_px(out, want, 1e-6, "flash solo");
}
