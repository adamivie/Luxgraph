//! Steady-state zero-allocation check of the mixer (05 §19.5, 01 §19) with `RtGuardAlloc`
//! installed as the global allocator.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use lux_core::id::{BusId, ClipId, GraphId, Id, TrackId};
use lux_core::rt::alloc::guard_is_installed;
use lux_core::rt::{RtGuardAlloc, RtSection};
use lux_graph::FrameRef;
use lux_mixer::model::{Bus, FixedClip, MixerDoc, Send, SendTap, Track};
use lux_mixer::{MixerRt, TrackSource, compile_mixer};
use lux_model::path::MixerField;
use lux_model::{ParamPath, ParamTableBuilder};
use lux_render::{BlendMode, Frame};

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

/// Two graph "instances" whose output changes every frame, like real generators.
struct Animated {
    frames: [Frame; 2],
    t: f32,
}

impl TrackSource for Animated {
    fn eval(&mut self, instance: u32) -> Option<FrameRef<'_>> {
        let f = self.frames.get_mut(instance as usize)?;
        let mut v = f.view_mut();
        for i in 0..v.len() {
            let x = (i as f32 * 0.01 + self.t).fract();
            v.set(i, [x, 1.0 - x, 0.5 * x, 0.1, 1.0]);
        }
        Some(f.view())
    }
}

#[test]
fn mixer_steady_state_does_not_allocate() {
    assert!(guard_is_installed());
    const PIXELS: usize = 10_000;

    // Compile side (allocates).
    let mut doc = MixerDoc::default();
    let bus: BusId = Id::from_u128(99);
    doc.buses.insert(bus, Bus::new(bus, "fx"));
    doc.master.bus_order.push_back(bus);
    let ids: [TrackId; 2] = [Id::from_u128(1), Id::from_u128(2)];
    for (n, id) in ids.iter().enumerate() {
        let mut t = Track::content(*id, "t");
        t.fixed_clip = Some(FixedClip {
            clip: ClipId::from_u128(10 + n as u128),
            graph: GraphId::from_u128(20 + n as u128),
        });
        // Track 0 feeds a return bus (post-fader) so sends and bus compositing are exercised.
        if n == 0 {
            t.sends.insert(
                bus,
                Send {
                    amount: 0.5,
                    tap: SendTap::Post,
                    enabled: true,
                },
            );
        }
        doc.tracks.insert(*id, t);
        doc.track_order.push_back(*id);
    }
    let mut params = ParamTableBuilder::new();
    let out = compile_mixer(&doc, &mut params, &|t| {
        ids.iter().position(|i| *i == t).map(|p| p as u32)
    });
    let table = params.build();
    let mut slots = table.initial_slots();
    let mut mixer = MixerRt::new(Arc::new(out.program), PIXELS);
    let mut source = Animated {
        frames: [Frame::new(PIXELS), Frame::new(PIXELS)],
        t: 0.0,
    };
    let slot = |p: ParamPath| table.slot(&p).map(lux_core::rt::SlotId::index);
    let blend1 = slot(ParamPath::track_mixer(ids[1], MixerField::Blend)).unwrap();
    let opacity1 = slot(ParamPath::track_mixer(ids[1], MixerField::Opacity)).unwrap();
    let mute0 = slot(ParamPath::track_mixer(ids[0], MixerField::Mute)).unwrap();
    let master = slot(ParamPath::master_intensity()).unwrap();

    // Warm-up frame outside the section.
    let _ = mixer.run(&slots, &mut source);

    let section = RtSection::enter();
    let mut checksum = 0.0f32;
    for frame in 0..1_000u32 {
        // Live changes every frame: cycle modes, fade, mute, master.
        slots[blend1].resolved[0] = f32::from(BlendMode::ALL[(frame % 17) as usize].index());
        slots[opacity1].resolved[0] = (frame % 100) as f32 / 99.0;
        slots[mute0].resolved[0] = if frame % 7 == 0 { 1.0 } else { 0.0 };
        slots[master].resolved[0] = 0.5 + 0.5 * ((frame % 10) as f32 / 9.0);
        source.t = frame as f32 * 0.003;
        let out = mixer.run(&slots, &mut source);
        checksum += out.r[frame as usize % PIXELS];
    }
    assert_eq!(section.violations(), 0, "mixer allocated on the RT path");
    drop(section);
    assert!(checksum.is_finite());
}
