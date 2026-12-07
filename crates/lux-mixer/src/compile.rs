//! Mixer compile (Control in M0; 05 §4, §21 M0): allocates the strip slots in the
//! `ParamTable` and builds the op list.
//!
//! Problems in the document never fail the compile (spine principle 3): they become
//! [`Diagnostic`]s and the affected track renders black (or is left out) while the rest mixes.

use std::collections::HashSet;

use lux_core::Diagnostic;
use lux_core::id::TrackId;
use lux_core::rt::SlotId;
use lux_model::doc::mixer::{LayerOrder, MixerDoc, Track, TrackKind};
use lux_model::path::MixerField;
use lux_model::{ParamMetaRt, ParamPath, ParamTableBuilder};
use lux_render::BlendMode;

use crate::program::{FrameSlot, MAX_STRIPS, MixOp, MixerProgram, StripKind, StripRt, StripValues};

/// Default dezipper time of continuous strip params (opacity, intensity, grand master), in ms
/// (05 §7.1 uses the same 10 ms default for faders).
pub const FADER_SMOOTHING_MS: f32 = 10.0;

/// Diagnostic codes emitted by [`compile_mixer`] (05 §21.3 namespace).
pub mod codes {
    /// A track id appears more than once in `track_order` (invariant M1); later copies ignored.
    pub const TRACK_ORDER_DUPLICATE: &str = "W05-TRACK-ORDER-DUP";
    /// `track_order` names a track that does not exist; ignored.
    pub const TRACK_ORDER_UNKNOWN: &str = "W05-TRACK-ORDER-UNKNOWN";
    /// A track is missing from `track_order` (invariant M1); it is mixed on top.
    pub const TRACK_ORDER_MISSING: &str = "W05-TRACK-ORDER-MISSING";
    /// The track kind is not supported in this milestone; the track is skipped.
    pub const TRACK_KIND_UNSUPPORTED: &str = "W05-TRACK-KIND";
    /// The track has no clip; it contributes nothing.
    pub const TRACK_EMPTY: &str = "I05-TRACK-EMPTY";
    /// The track's graph instance is unavailable (graph failed to compile); renders black.
    pub const TRACK_NO_INSTANCE: &str = "W05-TRACK-NO-INSTANCE";
    /// A mixer param could not be registered; the track (or master level) is not mixed.
    pub const PARAM: &str = "E05-PARAM";
    /// More strips than the mixer supports; the excess tracks are skipped.
    pub const TOO_MANY_STRIPS: &str = "E05-TOO-MANY-STRIPS";
}

/// Result of compiling the mixer.
#[derive(Debug)]
pub struct MixerCompileOutput {
    /// Program (always structurally valid, see [`MixerProgram::validate`]).
    pub program: MixerProgram,
    /// Diagnostics (e.g. track without a graph).
    pub diagnostics: Vec<Diagnostic>,
}

fn track_target(t: TrackId) -> String {
    format!("/tracks/{t}")
}

/// Content tracks in compositing order (bottom layer first, 05 SC-05-8), with diagnostics for
/// order problems.
fn layer_order<'d>(doc: &'d MixerDoc, diags: &mut Vec<Diagnostic>) -> Vec<&'d Track> {
    let mut seen = HashSet::new();
    let mut order: Vec<&Track> = Vec::with_capacity(doc.tracks.len());
    for id in &doc.track_order {
        if !seen.insert(*id) {
            diags.push(
                Diagnostic::warning(
                    codes::TRACK_ORDER_DUPLICATE,
                    format!("track {id} is listed more than once in track_order; using its first position"),
                )
                .with_target(track_target(*id)),
            );
            continue;
        }
        match doc.tracks.get(id) {
            Some(t) => order.push(t),
            None => diags.push(
                Diagnostic::warning(
                    codes::TRACK_ORDER_UNKNOWN,
                    format!("track_order names unknown track {id}; ignored"),
                )
                .with_target("/track_order"),
            ),
        }
    }
    // Invariant M1: every track appears in track_order. Keep the light on rather than silently
    // dropping content: missing tracks go on top, in id order.
    for (id, t) in &doc.tracks {
        if !seen.contains(id) {
            diags.push(
                Diagnostic::warning(
                    codes::TRACK_ORDER_MISSING,
                    format!("track {id} is missing from track_order; mixing it on top"),
                )
                .with_target(track_target(*id)),
            );
            order.push(t);
        }
    }
    if doc.master.layer_order == LayerOrder::FirstIsTop {
        // The list above is first→last in document terms; with FirstIsTop the first entry is
        // the top layer, so compositing (bottom first) runs in reverse.
        order.reverse();
    }
    order
}

/// Slots of one content strip.
struct StripSlots {
    opacity: SlotId,
    intensity: SlotId,
    blend: SlotId,
    mute: SlotId,
}

fn register_strip(
    params: &mut ParamTableBuilder,
    track: TrackId,
    doc: StripValues,
) -> Result<StripSlots, lux_model::param::ParamTableError> {
    let p = |f| ParamPath::track_mixer(track, f);
    let scalar = |v: f32| [v, 0.0, 0.0, 0.0];
    Ok(StripSlots {
        opacity: params.insert(
            p(MixerField::Opacity),
            ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
            scalar(doc.opacity),
        )?,
        intensity: params.insert(
            p(MixerField::Intensity),
            ParamMetaRt::scalar(0.0, 4.0, FADER_SMOOTHING_MS),
            scalar(doc.intensity),
        )?,
        blend: params.insert(
            p(MixerField::Blend),
            ParamMetaRt::enumeration(BlendMode::M0.len() as u16),
            scalar(f32::from(doc.blend.index())),
        )?,
        mute: params.insert(
            p(MixerField::Mute),
            ParamMetaRt::boolean(),
            scalar(f32::from(u8::from(doc.mute))),
        )?,
    })
}

/// Clamps document strip values the same way the slot metadata does, so `StripRt::doc` equals
/// the slots' initial doc values.
fn doc_values(
    opacity: f32,
    intensity: f32,
    blend: BlendMode,
    mute: bool,
    max_i: f32,
) -> StripValues {
    let c = |x: f32, max: f32| if x.is_nan() { 0.0 } else { x.clamp(0.0, max) };
    StripValues {
        opacity: c(opacity, 1.0),
        intensity: c(intensity, max_i),
        blend,
        mute,
    }
}

/// Compiles the mixer document (05 §21 M0). `instance_of(track)` returns the index in
/// `CompiledShow.instances` of the track's fixed-clip graph instance (compiled before the
/// mixer), or `None` if it failed to compile. Registers `/tracks/{t}/mixer/{opacity,intensity,
/// blend,mute}` for every mixed track and `/master/intensity` in `params`.
///
/// The program uses one mixer-owned frame: the master accumulator, which is also the output.
/// Track sources are borrowed from the graph instances (zero-copy, 05 §4.4).
pub fn compile_mixer(
    doc: &MixerDoc,
    params: &mut ParamTableBuilder,
    instance_of: &dyn Fn(TrackId) -> Option<u32>,
) -> MixerCompileOutput {
    let mut diagnostics = Vec::new();
    let order = layer_order(doc, &mut diagnostics);

    const ACC: FrameSlot = FrameSlot(0);
    let mut strips: Vec<StripRt> = Vec::with_capacity(order.len() + 1);
    let mut ops: Vec<MixOp> = Vec::with_capacity(2 * order.len() + 2);
    ops.push(MixOp::Clear { acc: ACC });

    for track in order {
        let id = track.id;
        if !matches!(track.kind, TrackKind::Content) {
            diagnostics.push(
                Diagnostic::warning(
                    codes::TRACK_KIND_UNSUPPORTED,
                    format!("track {id}: only content tracks are mixed in this version; skipped"),
                )
                .with_target(track_target(id)),
            );
            continue;
        }
        // Leave room for the master strip.
        if strips.len() + 1 >= MAX_STRIPS {
            diagnostics.push(
                Diagnostic::error(
                    codes::TOO_MANY_STRIPS,
                    format!(
                        "more than {} tracks; track {id} is not mixed",
                        MAX_STRIPS - 1
                    ),
                )
                .with_target(track_target(id)),
            );
            continue;
        }
        let m = &track.mixer;
        let doc_v = doc_values(m.opacity, m.intensity, m.blend, m.mute, 4.0);
        let slots = match register_strip(params, id, doc_v) {
            Ok(s) => s,
            Err(e) => {
                diagnostics.push(
                    Diagnostic::error(codes::PARAM, format!("track {id} is not mixed: {e}"))
                        .with_target(track_target(id)),
                );
                continue;
            }
        };
        let instance = match &track.fixed_clip {
            None => {
                diagnostics.push(
                    Diagnostic::info(codes::TRACK_EMPTY, format!("track {id} has no clip"))
                        .with_target(track_target(id)),
                );
                None
            }
            Some(clip) => {
                let inst = instance_of(id);
                if inst.is_none() {
                    diagnostics.push(
                        Diagnostic::warning(
                            codes::TRACK_NO_INSTANCE,
                            format!(
                                "track {id}: graph {} of clip {} is unavailable; the track renders black",
                                clip.graph, clip.clip
                            ),
                        )
                        .with_target(track_target(id))
                        .with_related(format!("/graphs/{}", clip.graph)),
                    );
                }
                inst
            }
        };
        let idx = strips.len() as u16; // < MAX_STRIPS, checked above
        strips.push(StripRt {
            kind: StripKind::Content,
            track: Some(id),
            slot_opacity: Some(slots.opacity),
            slot_intensity: Some(slots.intensity),
            slot_blend: Some(slots.blend),
            slot_mute: Some(slots.mute),
            instance,
            doc: doc_v,
        });
        ops.push(MixOp::EvalTrack { strip: idx });
        ops.push(MixOp::Composite {
            strip: idx,
            dst: ACC,
        });
    }

    let master_doc = doc_values(
        doc.master.intensity,
        doc.master.intensity,
        BlendMode::Add,
        false,
        1.0,
    );
    let master_slot = match params.insert(
        ParamPath::master_intensity(),
        ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
        [master_doc.intensity, 0.0, 0.0, 0.0],
    ) {
        Ok(s) => Some(s),
        Err(e) => {
            diagnostics.push(
                Diagnostic::error(
                    codes::PARAM,
                    format!("the grand master is fixed at its document value: {e}"),
                )
                .with_target("/master/intensity"),
            );
            None
        }
    };
    let master = strips.len() as u16;
    strips.push(StripRt {
        kind: StripKind::Master,
        track: None,
        slot_opacity: None,
        slot_intensity: master_slot,
        slot_blend: None,
        slot_mute: None,
        instance: None,
        doc: StripValues {
            opacity: 1.0,
            ..master_doc
        },
    });
    ops.push(MixOp::MasterOut {
        strip: master,
        acc: ACC,
    });

    MixerCompileOutput {
        program: MixerProgram {
            strips: strips.into_boxed_slice(),
            ops: ops.into_boxed_slice(),
            frames: 1,
            out: ACC,
        },
        diagnostics,
    }
}

#[cfg(test)]
mod tests {
    use lux_core::Severity;
    use lux_core::id::{ClipId, GraphId, Id};
    use lux_model::doc::mixer::{ChannelStrip, FixedClip};

    use super::*;

    fn tid(n: u128) -> TrackId {
        Id::from_u128(n)
    }

    fn track(n: u128, strip: ChannelStrip, clip: bool) -> Track {
        Track {
            id: tid(n),
            name: format!("t{n}").into(),
            color: [0; 3],
            kind: TrackKind::Content,
            mixer: strip,
            fixed_clip: clip.then(|| FixedClip {
                clip: ClipId::from_u128(100 + n),
                graph: GraphId::from_u128(200 + n),
            }),
        }
    }

    fn doc(tracks: Vec<Track>, order: &[u128]) -> MixerDoc {
        let mut d = MixerDoc::default();
        for t in tracks {
            d.tracks.insert(t.id, t);
        }
        d.track_order = order.iter().map(|&n| tid(n)).collect();
        d
    }

    fn content_tracks(p: &MixerProgram) -> Vec<TrackId> {
        p.strips.iter().filter_map(|s| s.track).collect()
    }

    #[test]
    fn two_tracks_program_and_params() {
        let a = ChannelStrip {
            opacity: 0.5,
            intensity: 2.0,
            blend: BlendMode::Screen,
            mute: true,
            solo: false,
        };
        let mut d = doc(
            vec![track(1, a, true), track(2, ChannelStrip::default(), true)],
            &[1, 2],
        );
        d.master.intensity = 0.75;
        let mut b = ParamTableBuilder::new();
        let out = compile_mixer(&d, &mut b, &|t| Some(if t == tid(1) { 0 } else { 1 }));
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let p = out.program;
        assert_eq!(p.validate(), Ok(()));
        assert_eq!(content_tracks(&p), vec![tid(1), tid(2)]);
        assert_eq!(
            &*p.ops,
            &[
                MixOp::Clear { acc: FrameSlot(0) },
                MixOp::EvalTrack { strip: 0 },
                MixOp::Composite {
                    strip: 0,
                    dst: FrameSlot(0)
                },
                MixOp::EvalTrack { strip: 1 },
                MixOp::Composite {
                    strip: 1,
                    dst: FrameSlot(0)
                },
                MixOp::MasterOut {
                    strip: 2,
                    acc: FrameSlot(0)
                },
            ]
        );
        assert_eq!(p.strips[0].instance, Some(0));
        assert_eq!(p.strips[1].instance, Some(1));

        let t = b.build();
        assert_eq!(t.len(), 9);
        let slot = |s: ParamPath| t.slot(&s).unwrap();
        let o = slot(ParamPath::track_mixer(tid(1), MixerField::Opacity));
        assert_eq!(t.doc_value(o), Some([0.5, 0.0, 0.0, 0.0]));
        assert_eq!(p.strips[0].slot_opacity, Some(o));
        let bl = slot(ParamPath::track_mixer(tid(1), MixerField::Blend));
        assert_eq!(t.doc_value(bl), Some([3.0, 0.0, 0.0, 0.0]));
        let mu = slot(ParamPath::track_mixer(tid(1), MixerField::Mute));
        assert_eq!(t.doc_value(mu), Some([1.0, 0.0, 0.0, 0.0]));
        let i2 = slot(ParamPath::track_mixer(tid(2), MixerField::Intensity));
        assert_eq!(t.meta(i2).map(|m| m.max), Some(4.0));
        let gm = slot(ParamPath::master_intensity());
        assert_eq!(t.doc_value(gm), Some([0.75, 0.0, 0.0, 0.0]));
        assert_eq!(p.strips[2].slot_intensity, Some(gm));
        assert_eq!(p.strips[2].kind, StripKind::Master);
        assert_eq!(p.strips[2].doc.intensity, 0.75);

        // Slots start at the strip's document values.
        let slots = t.initial_slots();
        assert_eq!(
            p.strips[0].resolve(&slots),
            StripValues {
                opacity: 0.5,
                intensity: 2.0,
                blend: BlendMode::Screen,
                mute: true
            }
        );
        assert_eq!(p.strips[1].resolve(&slots), StripValues::NEUTRAL);
    }

    #[test]
    fn layer_order_first_is_top_reverses() {
        let mut d = doc(
            vec![
                track(1, ChannelStrip::default(), true),
                track(2, ChannelStrip::default(), true),
                track(3, ChannelStrip::default(), true),
            ],
            &[3, 1, 2],
        );
        let mut b = ParamTableBuilder::new();
        let p = compile_mixer(&d, &mut b, &|_| Some(0)).program;
        assert_eq!(content_tracks(&p), vec![tid(3), tid(1), tid(2)]);
        d.master.layer_order = LayerOrder::FirstIsTop;
        let mut b = ParamTableBuilder::new();
        let p = compile_mixer(&d, &mut b, &|_| Some(0)).program;
        assert_eq!(content_tracks(&p), vec![tid(2), tid(1), tid(3)]);
    }

    #[test]
    fn order_problems_are_diagnosed_not_fatal() {
        let d = doc(
            vec![
                track(1, ChannelStrip::default(), true),
                track(2, ChannelStrip::default(), true),
            ],
            &[2, 2, 9],
        );
        let mut b = ParamTableBuilder::new();
        let out = compile_mixer(&d, &mut b, &|_| Some(0));
        assert_eq!(out.program.validate(), Ok(()));
        assert_eq!(content_tracks(&out.program), vec![tid(2), tid(1)]);
        let codes: Vec<&str> = out.diagnostics.iter().map(|d| &*d.code).collect();
        assert_eq!(
            codes,
            [
                codes::TRACK_ORDER_DUPLICATE,
                codes::TRACK_ORDER_UNKNOWN,
                codes::TRACK_ORDER_MISSING
            ]
        );
        assert!(
            out.diagnostics
                .iter()
                .all(|d| d.severity == Severity::Warning)
        );
    }

    #[test]
    fn missing_clip_or_instance_renders_black_with_diagnostic() {
        let d = doc(
            vec![
                track(1, ChannelStrip::default(), false),
                track(2, ChannelStrip::default(), true),
            ],
            &[1, 2],
        );
        let mut b = ParamTableBuilder::new();
        let out = compile_mixer(&d, &mut b, &|_| None);
        assert_eq!(out.program.validate(), Ok(()));
        assert!(out.program.strips.iter().all(|s| s.instance.is_none()));
        let codes: Vec<&str> = out.diagnostics.iter().map(|d| &*d.code).collect();
        assert_eq!(codes, [codes::TRACK_EMPTY, codes::TRACK_NO_INSTANCE]);
        // Params are still registered so --set works on black tracks.
        assert_eq!(b.build().len(), 9);
    }

    #[test]
    fn param_conflict_skips_track_only() {
        let d = doc(vec![track(1, ChannelStrip::default(), true)], &[1]);
        let mut b = ParamTableBuilder::new();
        b.insert(
            ParamPath::track_mixer(tid(1), MixerField::Opacity),
            ParamMetaRt::scalar(0.0, 1.0, 0.0),
            [1.0; 4],
        )
        .unwrap();
        let out = compile_mixer(&d, &mut b, &|_| Some(0));
        assert_eq!(out.program.validate(), Ok(()));
        assert!(content_tracks(&out.program).is_empty());
        assert_eq!(out.diagnostics.len(), 1);
        assert!(out.diagnostics[0].is_error());
    }

    #[test]
    fn empty_document_is_a_valid_black_program() {
        let mut b = ParamTableBuilder::new();
        let out = compile_mixer(&MixerDoc::default(), &mut b, &|_| None);
        assert!(out.diagnostics.is_empty());
        assert_eq!(out.program.validate(), Ok(()));
        assert_eq!(out.program.strips.len(), 1);
        assert_eq!(b.build().len(), 1);
    }

    #[test]
    fn nan_doc_values_are_sanitized() {
        let s = ChannelStrip {
            opacity: f32::NAN,
            intensity: 9.0,
            ..ChannelStrip::default()
        };
        let d = doc(vec![track(1, s, true)], &[1]);
        let mut b = ParamTableBuilder::new();
        let p = compile_mixer(&d, &mut b, &|_| Some(0)).program;
        assert_eq!(p.strips[0].doc.opacity, 0.0);
        assert_eq!(p.strips[0].doc.intensity, 4.0);
        let t = b.build();
        assert_eq!(p.strips[0].resolve(&t.initial_slots()), p.strips[0].doc);
    }
}
