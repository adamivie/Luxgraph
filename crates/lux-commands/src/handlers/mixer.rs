//! Mixer commands (05 §3.7, M1a subset): tracks and their order. Strip fields (opacity,
//! intensity, blend, mute, solo, name, colour) and the master use the generic `Set`, whose
//! live fields take the value-only fast path.

use lux_core::id::TrackId;
use lux_model::doc::mixer::Track;
use lux_model::{DirtyClass, Document};
use serde_json::Value;
use smallvec::{SmallVec, smallvec};

use super::fail;
use super::util::{
    check_strings, ensure_new, id_occurrences, idx, object, out_of_range, positions, take_id, uidx,
};
use crate::command::{Command, ListOp, MixerCommand};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::json;
use crate::path::DocPath;
use crate::schema::{self, any};
use crate::view;

/// Handler of [`Command::Mixer`].
#[derive(Copy, Clone, Debug, Default)]
pub struct MixerHandler;

impl CommandHandler for MixerHandler {
    type Cmd = MixerCommand;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &MixerCommand,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_mixer(doc, cmd, cx).map_err(fail)
    }
}

fn track_path(id: TrackId) -> DocPath {
    DocPath::root()
        .key("mixer")
        .key("tracks")
        .key(id.to_string())
}

fn track_order() -> DocPath {
    DocPath::root().key("mixer").key("track_order")
}

fn topology() -> lux_model::DirtySet {
    let mut d = schema::mixer_dirt();
    d.classes |= DirtyClass::PARAM_TABLE;
    d
}

fn apply_mixer(
    doc: &mut Document,
    cmd: &MixerCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        MixerCommand::AddTrack { track, index } => {
            let mut v = track.clone();
            let base = DocPath::root().key("mixer").key("tracks");
            let obj = object(&mut v, &base)?;
            let (id, generated): (TrackId, bool) = take_id(obj, cx, &base)?;
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let path = track_path(id);
            let t: Track = view::from_json(v.clone(), &path)?;
            let stored = view::to_json(&t, &path)?;
            if !json::subsumes(&v, &stored) {
                return Err(ValidationReason::TypeMismatch {
                    path,
                    message: "the payload has members or a shape the schema does not have".into(),
                });
            }
            if let Some(fc) = &t.fixed_clip {
                if !doc.graphs.contains_key(&fc.graph) {
                    return Err(ValidationReason::DanglingId {
                        id: fc.graph.cast(),
                    });
                }
                if id_occurrences(doc, fc.clip.cast()) > 0 || fc.clip.to_u128() == id.to_u128() {
                    return Err(ValidationReason::DuplicateId { id: fc.clip.cast() });
                }
            }
            let len = doc.mixer.track_order.len();
            let at = match index {
                Some(i) if uidx(*i) > len => return Err(out_of_range(*i, len)),
                Some(i) => uidx(*i),
                None => len,
            };
            doc.mixer.tracks.insert(id, t);
            doc.mixer.track_order.insert(at, id);
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Mixer(MixerCommand::AddTrack {
                    track: v,
                    index: *index,
                }));
            }
            a.inverse = smallvec![Command::Mixer(MixerCommand::RemoveTrack { track: id })];
            a.changes = smallvec![
                Change::Add { path },
                Change::ListInsert {
                    list: track_order(),
                    index: idx(at),
                }
            ];
            a.dirty = topology();
            a.touched.push(any(id));
        }
        MixerCommand::RemoveTrack { track: id } => {
            let path = track_path(*id);
            let old = doc
                .mixer
                .tracks
                .get(id)
                .ok_or(ValidationReason::DanglingId { id: id.cast() })?;
            let old_json = view::to_json(old, &path)?;
            let pos = positions(&doc.mixer.track_order, id);
            let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
            for p in pos.iter().rev() {
                doc.mixer.track_order.remove(*p);
                changes.push(Change::ListRemove {
                    list: track_order(),
                    index: idx(*p),
                });
            }
            doc.mixer.tracks.remove(id);
            changes.push(Change::Remove { path });
            let item = Value::String(id.to_string());
            let mut inverse: SmallVec<[Command; 1]> = SmallVec::new();
            match pos.split_first() {
                Some((first, rest)) => {
                    inverse.push(Command::Mixer(MixerCommand::AddTrack {
                        track: old_json,
                        index: Some(idx(*first)),
                    }));
                    for p in rest {
                        inverse.push(Command::ListOp(ListOp::Insert {
                            list: track_order(),
                            index: idx(*p),
                            item: item.clone(),
                        }));
                    }
                }
                None => {
                    // The track was not listed (a document violating 05 M1 as loaded):
                    // `AddTrack` always lists it, so unlist it again.
                    let at = doc.mixer.track_order.len();
                    inverse.push(Command::Mixer(MixerCommand::AddTrack {
                        track: old_json,
                        index: Some(idx(at)),
                    }));
                    inverse.push(Command::ListOp(ListOp::Remove {
                        list: track_order(),
                        index: idx(at),
                        expect_id: Some(id.cast()),
                    }));
                }
            }
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = topology();
            a.touched.push(any(*id));
        }
        MixerCommand::MoveTrack { track: id, to } => {
            let len = doc.mixer.track_order.len();
            let from = doc
                .mixer
                .track_order
                .iter()
                .position(|t| t == id)
                .ok_or(ValidationReason::DanglingId { id: id.cast() })?;
            if uidx(*to) >= len {
                return Err(out_of_range(*to, len));
            }
            let t = doc.mixer.track_order.remove(from);
            doc.mixer.track_order.insert(uidx(*to), t);
            a.inverse = smallvec![Command::ListOp(ListOp::Move {
                list: track_order(),
                from: *to,
                to: idx(from),
            })];
            a.changes = smallvec![Change::ListMove {
                list: track_order(),
                from: idx(from),
                to: *to,
            }];
            a.dirty = schema::mixer_dirt();
            a.touched.push(any(*id));
        }
    }
    Ok(a)
}
