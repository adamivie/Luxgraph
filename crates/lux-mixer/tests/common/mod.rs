//! Shared harness of the mixer integration tests: build a document, compile it with explicit
//! instance tables, run frames from fixed sources and effects.

#![allow(
    dead_code,
    unreachable_pub,
    missing_docs,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::{BusId, ClipId, GraphId, Id, InsertId, TrackId};
use lux_core::rt::SlotState;
use lux_graph::{FrameMut, FrameRef};
use lux_mixer::model::{Bus, ClipSlot, MixerDoc, SlotClip, Track, TrackKind};
use lux_mixer::{
    InstanceLookup, MixCx, MixerCompileCx, MixerRt, StageScopes, TrackSource, compile_mixer_with,
};
use lux_model::{ParamPath, ParamTable, ParamTableBuilder};
use lux_render::Frame;

pub type Px = [f32; 5];

pub fn tid(n: u128) -> TrackId {
    Id::from_u128(n)
}

pub fn bid(n: u128) -> BusId {
    Id::from_u128(0xB000 + n)
}

pub fn clip_of(t: TrackId, slot: u32) -> ClipId {
    Id::from_u128(t.to_u128() * 100 + 7_000_000 + u128::from(slot))
}

pub fn frame(px: &[Px]) -> Frame {
    let mut f = Frame::new(px.len());
    let mut v = f.view_mut();
    for (i, p) in px.iter().enumerate() {
        v.set(i, *p);
    }
    f
}

pub fn pixel(f: FrameRef<'_>, i: usize) -> Px {
    [f.r[i], f.g[i], f.b[i], f.w[i], f.a[i]]
}

pub fn assert_px(got: Px, want: Px, tol: f32, ctx: &str) {
    for c in 0..5 {
        assert!(
            (got[c] - want[c]).abs() <= tol * (1.0 + want[c].abs()),
            "{ctx}: channel {c}: got {got:?}, want {want:?}"
        );
    }
}

/// A content track with one clip slot (slot 0 autoplays).
pub fn content(n: u128) -> Track {
    let id = tid(n);
    let mut t = Track::content(id, &format!("t{n}"));
    t.clip_slots.push_back(ClipSlot {
        clip: Some(SlotClip {
            clip: clip_of(id, 0),
            graph: GraphId::from_u128(9_000_000 + n),
            name: "c".into(),
        }),
        has_stop: true,
    });
    t.autoplay = Some(0);
    t
}

pub fn group(n: u128, children: &[u128]) -> Track {
    let mut t = Track::content(tid(n), &format!("g{n}"));
    t.kind = TrackKind::Group {
        children: children.iter().map(|c| tid(*c)).collect(),
        folded: false,
    };
    t
}

pub fn add_bus(doc: &mut MixerDoc, n: u128) -> BusId {
    let id = bid(n);
    doc.buses.insert(id, Bus::new(id, &format!("b{n}")));
    doc.master.bus_order.push_back(id);
    id
}

/// Instance tables: clip `(track, clip)` → instance, insert → instance.
#[derive(Default)]
pub struct Lookup {
    pub clips: HashMap<(TrackId, ClipId), u32>,
    pub inserts: HashMap<InsertId, u32>,
}

impl Lookup {
    /// Every clip slot of every content track gets the next instance index, in id order.
    pub fn for_doc(doc: &MixerDoc) -> Self {
        let mut l = Self::default();
        let mut next = 0u32;
        for t in doc.tracks.values() {
            for (_, clip, _) in t.playable() {
                l.clips.insert((t.id, clip), next);
                next += 1;
            }
        }
        let chains = doc
            .tracks
            .values()
            .map(|t| &t.inserts)
            .chain(doc.buses.values().map(|b| &b.inserts))
            .chain(std::iter::once(&doc.master.inserts));
        for ins in chains.flatten() {
            l.inserts.insert(ins.id, next);
            next += 1;
        }
        l
    }

    pub fn clip_instance(&self, t: TrackId, slot: u32) -> u32 {
        self.clips[&(t, clip_of(t, slot))]
    }
}

impl InstanceLookup for Lookup {
    fn clip(&self, track: TrackId, clip: ClipId) -> Option<u32> {
        self.clips.get(&(track, clip)).copied()
    }

    fn insert(&self, insert: InsertId) -> Option<u32> {
        self.inserts.get(&insert).copied()
    }
}

/// Per-pixel effect of an insert instance.
pub type Effect = fn(Px) -> Px;

/// Fixed frames per instance plus per-pixel insert effects; records evaluations.
#[derive(Default)]
pub struct Sources {
    pub frames: HashMap<u32, Frame>,
    pub effects: HashMap<u32, Effect>,
    pub evaluated: Vec<u32>,
    pub inserts_run: Vec<u32>,
}

impl Sources {
    pub fn set(&mut self, instance: u32, px: &[Px]) {
        self.frames.insert(instance, frame(px));
    }
}

impl TrackSource for Sources {
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
        self.evaluated.push(instance);
        self.frames.get(&instance).map(Frame::view)
    }

    fn eval_insert(&mut self, instance: u32, input: FrameRef<'_>, out: &mut FrameMut<'_>) -> bool {
        self.inserts_run.push(instance);
        let Some(fx) = self.effects.get(&instance) else {
            return false;
        };
        for i in 0..input.len() {
            out.set(i, fx(pixel(input, i)));
        }
        true
    }
}

/// A compiled show.
pub struct Harness {
    pub rt: MixerRt,
    pub table: ParamTable,
    pub slots: Box<[SlotState]>,
    pub diagnostics: Vec<Diagnostic>,
    pub lookup: Lookup,
}

impl Harness {
    pub fn new(doc: &MixerDoc, pixels: usize) -> Self {
        Self::with_scopes(doc, pixels, None)
    }

    pub fn with_scopes(doc: &MixerDoc, pixels: usize, scopes: Option<&dyn StageScopes>) -> Self {
        let lookup = Lookup::for_doc(doc);
        let mut b = ParamTableBuilder::new();
        let out = compile_mixer_with(
            doc,
            &mut b,
            MixerCompileCx {
                instances: &lookup,
                scopes,
                pixels: Some(pixels),
            },
        );
        assert_eq!(out.program.validate(), Ok(()));
        let table = b.build();
        let slots = table.initial_slots();
        Self {
            rt: MixerRt::new(Arc::new(out.program), pixels),
            table,
            slots,
            diagnostics: out.diagnostics,
            lookup,
        }
    }

    pub fn slot_index(&self, path: &str) -> usize {
        let p = ParamPath::new(path).expect("path");
        self.table
            .slot(&p)
            .unwrap_or_else(|| panic!("no slot {path}"))
            .index()
    }

    pub fn set(&mut self, path: &str, v: f32) {
        let i = self.slot_index(path);
        self.slots[i].resolved = [v, 0.0, 0.0, 0.0];
    }

    pub fn track(&mut self, t: u128, field: &str, v: f32) {
        self.set(&format!("/tracks/{}/{field}", tid(t)), v);
    }

    pub fn bus(&mut self, b: u128, field: &str, v: f32) {
        self.set(&format!("/buses/{}/{field}", bid(b)), v);
    }

    pub fn run(&mut self, src: &mut Sources) -> Vec<Px> {
        self.run_with(&MixCx::default(), src)
    }

    pub fn run_with(&mut self, cx: &MixCx, src: &mut Sources) -> Vec<Px> {
        let out = self.rt.run_with(cx, &self.slots, src);
        (0..out.len()).map(|i| pixel(out, i)).collect()
    }

    pub fn codes(&self) -> Vec<&str> {
        self.diagnostics.iter().map(|d| &*d.code).collect()
    }
}
