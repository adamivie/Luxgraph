//! Compile diagnostics of malformed mixer documents: every case still yields a valid program.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use lux_mixer::model::{MixerDoc, Send, SendTap, TrackKind};

fn send() -> Send {
    Send {
        amount: 1.0,
        tap: SendTap::Post,
        enabled: true,
    }
}

#[test]
fn track_tree_problems_are_reported() {
    let mut d = MixerDoc::default();
    for t in [content(1), content(2)] {
        d.tracks.insert(t.id, t);
    }
    // 1 twice, 99 unknown, 2 missing.
    d.track_order = [1u128, 1, 99].iter().map(|n| tid(*n)).collect();
    let h = Harness::new(&d, 1);
    let codes = h.codes();
    for want in [
        "W05-TRACK-ORDER-DUP",
        "W05-TRACK-ORDER-UNKNOWN",
        "W05-TRACK-ORDER-MISSING",
    ] {
        assert!(codes.contains(&want), "{want} in {codes:?}");
    }
    // Track 2 is still mixed (on top).
    assert!(h.rt.program().strip_of_track(tid(2)).is_some());
}

#[test]
fn group_depth_is_limited() {
    let mut d = MixerDoc::default();
    // Chain of 10 nested groups ending in a content track.
    let leaf = content(100);
    d.tracks.insert(leaf.id, leaf);
    let mut child = 100u128;
    for n in (1..=10u128).rev() {
        let g = group(n, &[child]);
        d.tracks.insert(g.id, g);
        child = n;
    }
    d.track_order.push_back(tid(1));
    let h = Harness::new(&d, 1);
    assert!(h.codes().contains(&"E05-GROUP-DEPTH"), "{:?}", h.codes());
    assert!(
        h.rt.program().strip_of_track(tid(100)).is_none(),
        "too deep: not mixed"
    );
}

#[test]
fn group_cycles_do_not_hang() {
    let mut d = MixerDoc::default();
    let mut a = group(1, &[2]);
    let b = group(2, &[1]);
    a.kind = TrackKind::Group {
        children: [tid(2)].into_iter().collect(),
        folded: false,
    };
    d.tracks.insert(a.id, a);
    d.tracks.insert(b.id, b);
    d.track_order.push_back(tid(1));
    let mut h = Harness::new(&d, 1);
    assert!(!h.diagnostics.is_empty());
    assert_eq!(h.run(&mut Sources::default()), vec![[0.0; 5]]);
}

#[test]
fn send_problems_are_reported() {
    let mut d = MixerDoc::default();
    let x = add_bus(&mut d, 1);
    let y = add_bus(&mut d, 2);
    // Backwards (y → x) and self sends are cycles; a send to a missing bus is unknown.
    d.buses.get_mut(&y).expect("y").sends.insert(x, send());
    d.buses.get_mut(&x).expect("x").sends.insert(x, send());
    let mut t = content(1);
    t.sends.insert(bid(50), send());
    d.tracks.insert(t.id, t);
    d.track_order.push_back(tid(1));
    let h = Harness::new(&d, 1);
    let codes = h.codes();
    assert_eq!(
        codes.iter().filter(|c| **c == "E05-SEND-CYCLE").count(),
        2,
        "{codes:?}"
    );
    assert!(codes.contains(&"W05-SEND-UNKNOWN"), "{codes:?}");
}

#[test]
fn forward_bus_sends_chain() {
    let mut d = MixerDoc::default();
    let x = add_bus(&mut d, 1);
    let y = add_bus(&mut d, 2);
    d.buses.get_mut(&x).expect("x").sends.insert(y, send());
    let mut t = content(1);
    t.mixer.opacity = 0.0;
    t.sends.insert(
        x,
        Send {
            tap: SendTap::Pre,
            ..send()
        },
    );
    d.tracks.insert(t.id, t);
    d.track_order.push_back(tid(1));
    let mut h = Harness::new(&d, 1);
    assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
    let mut src = Sources::default();
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[0.25, 0.0, 0.0, 0.0, 1.0]],
    );
    // X gets 0.25 and passes it to Y; both add onto the master (default blend Add).
    let got = h.run(&mut src)[0];
    assert!((got[0] - 0.5).abs() < 1e-6, "{got:?}");
}

#[test]
fn bus_order_is_repaired() {
    let mut d = MixerDoc::default();
    let x = add_bus(&mut d, 1);
    d.master.bus_order.push_back(x);
    d.master.bus_order.push_back(bid(77));
    let _ = add_bus(&mut d, 2);
    d.master.bus_order.pop_back();
    let h = Harness::new(&d, 1);
    assert!(h.codes().contains(&"W05-BUS-ORDER"), "{:?}", h.codes());
}

#[test]
fn missing_instances_and_autoplay() {
    let mut d = MixerDoc::default();
    let mut t = content(1);
    t.autoplay = Some(5);
    d.tracks.insert(t.id, t);
    d.track_order.push_back(tid(1));
    let h = Harness::new(&d, 1);
    assert!(h.codes().contains(&"W05-AUTOPLAY"), "{:?}", h.codes());
}
