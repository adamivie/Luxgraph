//! Mixer commands (05 §3.7): tracks and their order, groups, return buses, sends and insert
//! chains. Strip fields (opacity, intensity, blend, mute, solo, name, colour), scopes, clip
//! slots, insert fields and the master use the generic `Set` / `ListOp`; the live strip fields
//! take the value-only fast path.
//!
//! Every command returns an exact inverse (01 §6.5): structural edits capture the lists they
//! rewrite (track order, a group's children, send maps) and restore them with a `Set`.

use lux_core::id::{BusId, InsertId, TrackId};
use lux_model::doc::mixer::{
    Bus, ClipSlot, Insert, InsertOwner, Send, SendOwner, SlotClip, Track, TrackKind, TrackScope,
};
use lux_model::{DirtyClass, Document};
use serde_json::Value;
use smallvec::{SmallVec, smallvec};

use super::fail;
use super::util::{
    check_strings, ensure_new, id_occurrences, idx, object, out_of_range, positions, take_id, uidx,
};
use crate::command::{Command, ListOp, MixerCommand, SetProperty};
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
            if old.children().is_some_and(|c| !c.is_empty()) {
                return Err(ValidationReason::Invariant {
                    message: format!(
                        "track {id} is a group with children; ungroup it or remove its children first"
                    ),
                });
            }
            let old_json = view::to_json(old, &path)?;
            if let Some((Parent::Group(g), at)) = parent_of(doc, *id) {
                // A group child: unlist it from the group. Undo re-adds the track (listed at
                // the end of the track order), unlists it there and restores the children.
                let restore = restore_parent(doc, Parent::Group(g))?;
                if let Some(list) = siblings_mut(doc, Parent::Group(g)) {
                    list.remove(at);
                }
                doc.mixer.tracks.remove(id);
                let end = doc.mixer.track_order.len();
                a.inverse = smallvec![
                    Command::Mixer(MixerCommand::AddTrack {
                        track: old_json,
                        index: Some(idx(end)),
                    }),
                    Command::ListOp(ListOp::Remove {
                        list: track_order(),
                        index: idx(end),
                        expect_id: Some(id.cast()),
                    }),
                    restore,
                ];
                a.changes = smallvec![
                    Change::Upsert {
                        path: parent_path(Parent::Group(g)),
                    },
                    Change::Remove { path },
                ];
                a.dirty = topology();
                a.touched.push(any(*id));
                a.touched.push(any(g));
                return Ok(a);
            }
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
        MixerCommand::GroupTracks { group, tracks } => {
            group_tracks(doc, group, tracks, cx, &mut a)?;
        }
        MixerCommand::Ungroup { group } => ungroup(doc, *group, &mut a)?,
        MixerCommand::AddBus { bus, index } => add_bus(doc, bus, *index, cx, &mut a)?,
        MixerCommand::RemoveBus { bus } => remove_bus(doc, *bus, &mut a)?,
        MixerCommand::SetSend { owner, bus, send } => {
            set_send(doc, *owner, *bus, send.as_ref(), &mut a)?;
        }
        MixerCommand::AddInsert {
            owner,
            insert,
            index,
        } => add_insert(doc, *owner, insert, *index, cx, &mut a)?,
        MixerCommand::RemoveInsert { owner, insert } => {
            remove_insert(doc, *owner, *insert, &mut a)?;
        }
        MixerCommand::SetScope { track, scope } => {
            set_scope(doc, *track, scope.as_ref(), &mut a)?;
        }
        MixerCommand::AddClipSlot { track, slot, index } => {
            add_clip_slot(
                doc,
                *track,
                slot.clone().unwrap_or_default(),
                *index,
                &mut a,
            )?;
        }
        MixerCommand::RemoveClipSlot { track, slot } => {
            remove_clip_slot(doc, *track, *slot, &mut a)?;
        }
        MixerCommand::SetSlotClip { track, slot, clip } => {
            set_slot_clip(doc, *track, *slot, clip.as_ref(), &mut a)?;
        }
    }
    Ok(a)
}

/// Where a track is listed: the top-level `track_order` or a group's children.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Parent {
    Top,
    Group(TrackId),
}

/// The list holding `id` and its position there (top level first).
fn parent_of(doc: &Document, id: TrackId) -> Option<(Parent, usize)> {
    if let Some(i) = doc.mixer.track_order.iter().position(|t| *t == id) {
        return Some((Parent::Top, i));
    }
    doc.mixer.tracks.values().find_map(|g| match &g.kind {
        TrackKind::Group { children, .. } => children
            .iter()
            .position(|c| *c == id)
            .map(|i| (Parent::Group(g.id), i)),
        _ => None,
    })
}

fn siblings_mut(doc: &mut Document, p: Parent) -> Option<&mut imbl::Vector<TrackId>> {
    match p {
        Parent::Top => Some(&mut doc.mixer.track_order),
        Parent::Group(g) => match &mut doc.mixer.tracks.get_mut(&g)?.kind {
            TrackKind::Group { children, .. } => Some(children),
            _ => None,
        },
    }
}

/// Document path rewritten when a parent list changes (a group's whole `kind`).
fn parent_path(p: Parent) -> DocPath {
    match p {
        Parent::Top => track_order(),
        Parent::Group(g) => track_path(g).key("kind"),
    }
}

/// A `Set` restoring the parent list as it is now.
fn restore_parent(doc: &Document, p: Parent) -> Result<Command, ValidationReason> {
    let path = parent_path(p);
    let value = match p {
        Parent::Top => view::to_json(&doc.mixer.track_order, &path)?,
        Parent::Group(g) => {
            let t = doc
                .mixer
                .tracks
                .get(&g)
                .ok_or(ValidationReason::DanglingId { id: g.cast() })?;
            view::to_json(&t.kind, &path)?
        }
    };
    Ok(set(path, value))
}

fn set(path: DocPath, value: Value) -> Command {
    Command::Set(SetProperty {
        path,
        value,
        expect: None,
    })
}

fn invariant(message: String) -> ValidationReason {
    ValidationReason::Invariant { message }
}

/// Decodes an entity payload: fills / reads its id (D2: must be new), checks strings, and
/// requires the payload to be a subset of the stored encoding.
fn decode_new<T, I>(
    doc: &Document,
    payload: &Value,
    base: &DocPath,
    cx: &mut ApplyCx<'_>,
    patch: impl FnOnce(&mut T),
) -> Result<(lux_core::id::Id<I>, bool, T, Value), ValidationReason>
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let mut v = payload.clone();
    let obj = object(&mut v, base)?;
    let (id, generated) = take_id::<I>(obj, cx, base)?;
    ensure_new(doc, id)?;
    check_strings(&v, cx)?;
    let path = base.clone().key(id.to_string());
    let mut t: T = view::from_json(v.clone(), &path)?;
    let stored = view::to_json(&t, &path)?;
    if !json::subsumes(&v, &stored) {
        return Err(ValidationReason::TypeMismatch {
            path,
            message: "the payload has members or a shape the schema does not have".into(),
        });
    }
    patch(&mut t);
    Ok((id, generated, t, v))
}

fn group_tracks(
    doc: &mut Document,
    group: &Value,
    tracks: &[TrackId],
    cx: &mut ApplyCx<'_>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let Some(first) = tracks.first() else {
        return Err(invariant("GroupTracks needs at least one track".into()));
    };
    let mut parent = None;
    for (i, t) in tracks.iter().enumerate() {
        if tracks[..i].contains(t) {
            return Err(ValidationReason::DuplicateId { id: t.cast() });
        }
        if !doc.mixer.tracks.contains_key(t) {
            return Err(ValidationReason::DanglingId { id: t.cast() });
        }
        let (p, _) = parent_of(doc, *t)
            .ok_or_else(|| invariant(format!("track {t} is not in the track tree")))?;
        if parent.is_some_and(|q| q != p) {
            return Err(invariant(
                "GroupTracks: the tracks must share one parent (top level or one group)".into(),
            ));
        }
        parent = Some(p);
    }
    let parent = parent.unwrap_or(Parent::Top);
    // The payload's kind is replaced; strip it so the subset check does not reject it.
    let mut payload = group.clone();
    let base = DocPath::root().key("mixer").key("tracks");
    object(&mut payload, &base)?.remove("kind");
    let children: imbl::Vector<TrackId> = tracks.iter().copied().collect();
    let (id, generated, t, v): (TrackId, bool, Track, Value) =
        decode_new(doc, &payload, &base, cx, |t: &mut Track| {
            t.kind = TrackKind::Group {
                children,
                folded: false,
            };
        })?;
    if t.fixed_clip.is_some() || !t.clip_slots.is_empty() {
        return Err(invariant("a group track cannot hold clips".into()));
    }
    let restore = restore_parent(doc, parent)?;
    let list =
        siblings_mut(doc, parent).ok_or(ValidationReason::DanglingId { id: first.cast() })?;
    let pos0 = list.iter().position(|x| x == first).unwrap_or(list.len());
    let at = list
        .iter()
        .take(pos0)
        .filter(|x| !tracks.contains(x))
        .count();
    list.retain(|x| !tracks.contains(x));
    list.insert(at, id);
    doc.mixer.tracks.insert(id, t);
    if generated {
        a.created.push(any(id));
        a.forward = Some(Command::Mixer(MixerCommand::GroupTracks {
            group: v,
            tracks: tracks.to_vec(),
        }));
    }
    a.inverse = smallvec![Command::Mixer(MixerCommand::Ungroup { group: id }), restore];
    a.changes = smallvec![
        Change::Add {
            path: track_path(id)
        },
        Change::Upsert {
            path: parent_path(parent),
        },
    ];
    a.dirty = topology();
    a.touched.push(any(id));
    a.touched.extend(tracks.iter().map(|t| any(*t)));
    Ok(())
}

fn ungroup(doc: &mut Document, group: TrackId, a: &mut Applied) -> Result<(), ValidationReason> {
    let path = track_path(group);
    let g = doc
        .mixer
        .tracks
        .get(&group)
        .ok_or(ValidationReason::DanglingId { id: group.cast() })?;
    let TrackKind::Group { children, .. } = &g.kind else {
        return Err(invariant(format!("track {group} is not a group")));
    };
    let children = children.clone();
    let old_json = view::to_json(g, &path)?;
    let (parent, at) =
        parent_of(doc, group).ok_or_else(|| invariant(format!("group {group} is not listed")))?;
    let restore = restore_parent(doc, parent)?;
    let list =
        siblings_mut(doc, parent).ok_or(ValidationReason::DanglingId { id: group.cast() })?;
    list.remove(at);
    for (k, c) in children.iter().enumerate() {
        list.insert(at + k, *c);
    }
    doc.mixer.tracks.remove(&group);
    a.inverse = if children.is_empty() {
        // Re-add the (empty) group, unlist it from the end of the track order, restore the
        // parent list it sat in.
        let end = doc.mixer.track_order.len();
        smallvec![
            Command::Mixer(MixerCommand::AddTrack {
                track: old_json,
                index: Some(idx(end)),
            }),
            Command::ListOp(ListOp::Remove {
                list: track_order(),
                index: idx(end),
                expect_id: Some(group.cast()),
            }),
            restore,
        ]
    } else {
        // The children now sit contiguously where the group was: regrouping them puts the
        // group back at the same position.
        smallvec![Command::Mixer(MixerCommand::GroupTracks {
            group: old_json,
            tracks: children.iter().copied().collect(),
        })]
    };
    a.changes = smallvec![
        Change::Upsert {
            path: parent_path(parent),
        },
        Change::Remove { path },
    ];
    a.dirty = topology();
    a.touched.push(any(group));
    a.touched.extend(children.iter().map(|t| any(*t)));
    Ok(())
}

fn bus_path(id: BusId) -> DocPath {
    DocPath::root()
        .key("mixer")
        .key("buses")
        .key(id.to_string())
}

fn bus_order() -> DocPath {
    DocPath::root().key("mixer").key("master").key("bus_order")
}

/// Checks that every send of bus `from` targets a bus at index `first` or later of the current
/// bus order (05 M6: buses send only forward).
fn check_bus_sends(
    doc: &Document,
    from: BusId,
    first: usize,
    sends: impl Iterator<Item = BusId>,
) -> Result<(), ValidationReason> {
    for to in sends {
        if !doc.mixer.buses.contains_key(&to) && to != from {
            return Err(ValidationReason::DanglingId { id: to.cast() });
        }
        let later = doc
            .mixer
            .master
            .bus_order
            .iter()
            .position(|b| *b == to)
            .is_some_and(|q| q >= first);
        if !later {
            return Err(invariant(format!(
                "bus {from} may only send to buses after it in the bus order (05 M6); {to} is not"
            )));
        }
    }
    Ok(())
}

fn add_bus(
    doc: &mut Document,
    bus: &Value,
    index: Option<u32>,
    cx: &mut ApplyCx<'_>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let base = DocPath::root().key("mixer").key("buses");
    let (id, generated, b, v): (BusId, bool, Bus, Value) =
        decode_new(doc, bus, &base, cx, |_: &mut Bus| {})?;
    let len = doc.mixer.master.bus_order.len();
    let at = match index {
        Some(i) if uidx(i) > len => return Err(out_of_range(i, len)),
        Some(i) => uidx(i),
        None => len,
    };
    // Sends of the new bus must target buses that will follow it (now at `at` or later).
    check_bus_sends(doc, id, at, b.sends.keys().copied())?;
    for ins in &b.inserts {
        if !doc.graphs.contains_key(&ins.graph) {
            return Err(ValidationReason::DanglingId {
                id: ins.graph.cast(),
            });
        }
    }
    doc.mixer.buses.insert(id, b);
    doc.mixer.master.bus_order.insert(at, id);
    if generated {
        a.created.push(any(id));
        a.forward = Some(Command::Mixer(MixerCommand::AddBus { bus: v, index }));
    }
    a.inverse = smallvec![Command::Mixer(MixerCommand::RemoveBus { bus: id })];
    a.changes = smallvec![
        Change::Add { path: bus_path(id) },
        Change::ListInsert {
            list: bus_order(),
            index: idx(at),
        }
    ];
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

fn remove_bus(doc: &mut Document, id: BusId, a: &mut Applied) -> Result<(), ValidationReason> {
    let path = bus_path(id);
    let old = doc
        .mixer
        .buses
        .get(&id)
        .ok_or(ValidationReason::DanglingId { id: id.cast() })?;
    let old_json = view::to_json(old, &path)?;
    let mut restores: SmallVec<[Command; 1]> = SmallVec::new();
    let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
    // Sends targeting the bus: capture each owner's send map, then drop the send.
    let track_owners: Vec<TrackId> = doc
        .mixer
        .tracks
        .iter()
        .filter(|(_, t)| t.sends.contains_key(&id))
        .map(|(k, _)| *k)
        .collect();
    for t in track_owners {
        let p = track_path(t).key("sends");
        if let Some(tr) = doc.mixer.tracks.get_mut(&t) {
            restores.push(set(p.clone(), view::to_json(&tr.sends, &p)?));
            tr.sends.remove(&id);
        }
        changes.push(Change::Upsert { path: p });
        a.touched.push(any(t));
    }
    let bus_owners: Vec<BusId> = doc
        .mixer
        .buses
        .iter()
        .filter(|(k, b)| **k != id && b.sends.contains_key(&id))
        .map(|(k, _)| *k)
        .collect();
    for b in bus_owners {
        let p = bus_path(b).key("sends");
        if let Some(bu) = doc.mixer.buses.get_mut(&b) {
            restores.push(set(p.clone(), view::to_json(&bu.sends, &p)?));
            bu.sends.remove(&id);
        }
        changes.push(Change::Upsert { path: p });
        a.touched.push(any(b));
    }
    let pos = positions(&doc.mixer.master.bus_order, &id);
    for p in pos.iter().rev() {
        doc.mixer.master.bus_order.remove(*p);
        changes.push(Change::ListRemove {
            list: bus_order(),
            index: idx(*p),
        });
    }
    doc.mixer.buses.remove(&id);
    changes.push(Change::Remove { path });
    let mut inverse: SmallVec<[Command; 1]> = SmallVec::new();
    let item = Value::String(id.to_string());
    match pos.split_first() {
        Some((first, rest)) => {
            inverse.push(Command::Mixer(MixerCommand::AddBus {
                bus: old_json,
                index: Some(idx(*first)),
            }));
            for p in rest {
                inverse.push(Command::ListOp(ListOp::Insert {
                    list: bus_order(),
                    index: idx(*p),
                    item: item.clone(),
                }));
            }
        }
        None => {
            let at = doc.mixer.master.bus_order.len();
            inverse.push(Command::Mixer(MixerCommand::AddBus {
                bus: old_json,
                index: Some(idx(at)),
            }));
            inverse.push(Command::ListOp(ListOp::Remove {
                list: bus_order(),
                index: idx(at),
                expect_id: Some(id.cast()),
            }));
        }
    }
    inverse.extend(restores);
    a.inverse = inverse;
    a.changes = changes;
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

fn send_path(owner: SendOwner, bus: BusId) -> DocPath {
    match owner {
        SendOwner::Track(t) => track_path(t),
        SendOwner::Bus(b) => bus_path(b),
    }
    .key("sends")
    .key(bus.to_string())
}

fn set_send(
    doc: &mut Document,
    owner: SendOwner,
    bus: BusId,
    send: Option<&Send>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    if !doc.mixer.buses.contains_key(&bus) {
        return Err(ValidationReason::DanglingId { id: bus.cast() });
    }
    if let Some(s) = send
        && !(s.amount.is_finite() && (0.0..=1.0).contains(&s.amount))
    {
        return Err(ValidationReason::TypeMismatch {
            path: send_path(owner, bus).key("amount"),
            message: format!("send amount {} is outside [0, 1]", s.amount),
        });
    }
    if let (SendOwner::Bus(from), Some(_)) = (owner, send) {
        let pos = doc
            .mixer
            .master
            .bus_order
            .iter()
            .position(|b| *b == from)
            .ok_or_else(|| invariant(format!("bus {from} is not in the bus order")))?;
        check_bus_sends(doc, from, pos + 1, std::iter::once(bus))?;
    }
    let sends = match owner {
        SendOwner::Track(t) => {
            &mut doc
                .mixer
                .tracks
                .get_mut(&t)
                .ok_or(ValidationReason::DanglingId { id: t.cast() })?
                .sends
        }
        SendOwner::Bus(b) => {
            &mut doc
                .mixer
                .buses
                .get_mut(&b)
                .ok_or(ValidationReason::DanglingId { id: b.cast() })?
                .sends
        }
    };
    let old = match send {
        Some(s) => sends.insert(bus, s.clone()),
        None => sends.remove(&bus),
    };
    let path = send_path(owner, bus);
    a.changes = match (&old, send) {
        (None, Some(_)) => smallvec![Change::Add { path }],
        (Some(_), Some(_)) => smallvec![Change::Upsert { path }],
        (Some(_), None) => smallvec![Change::Remove { path }],
        (None, None) => SmallVec::new(),
    };
    a.inverse = smallvec![Command::Mixer(MixerCommand::SetSend {
        owner,
        bus,
        send: old,
    })];
    a.dirty = topology();
    a.touched.push(match owner {
        SendOwner::Track(t) => any(t),
        SendOwner::Bus(b) => any(b),
    });
    a.touched.push(any(bus));
    Ok(())
}

fn chain_path(owner: InsertOwner) -> DocPath {
    match owner {
        InsertOwner::Track(t) => track_path(t),
        InsertOwner::Bus(b) => bus_path(b),
        InsertOwner::Master => DocPath::root().key("mixer").key("master"),
    }
    .key("inserts")
}

fn chain_mut(
    doc: &mut Document,
    owner: InsertOwner,
) -> Result<&mut imbl::Vector<Insert>, ValidationReason> {
    Ok(match owner {
        InsertOwner::Track(t) => {
            &mut doc
                .mixer
                .tracks
                .get_mut(&t)
                .ok_or(ValidationReason::DanglingId { id: t.cast() })?
                .inserts
        }
        InsertOwner::Bus(b) => {
            &mut doc
                .mixer
                .buses
                .get_mut(&b)
                .ok_or(ValidationReason::DanglingId { id: b.cast() })?
                .inserts
        }
        InsertOwner::Master => &mut doc.mixer.master.inserts,
    })
}

fn owner_any(owner: InsertOwner) -> Option<crate::AnyId> {
    match owner {
        InsertOwner::Track(t) => Some(any(t)),
        InsertOwner::Bus(b) => Some(any(b)),
        InsertOwner::Master => None,
    }
}

fn add_insert(
    doc: &mut Document,
    owner: InsertOwner,
    insert: &Value,
    index: Option<u32>,
    cx: &mut ApplyCx<'_>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let list = chain_path(owner);
    let (id, generated, ins, v): (InsertId, bool, Insert, Value) =
        decode_new(doc, insert, &list, cx, |_: &mut Insert| {})?;
    if !doc.graphs.contains_key(&ins.graph) {
        return Err(ValidationReason::DanglingId {
            id: ins.graph.cast(),
        });
    }
    let chain = chain_mut(doc, owner)?;
    let len = chain.len();
    let at = match index {
        Some(i) if uidx(i) > len => return Err(out_of_range(i, len)),
        Some(i) => uidx(i),
        None => len,
    };
    chain.insert(at, ins);
    if generated {
        a.created.push(any(id));
        a.forward = Some(Command::Mixer(MixerCommand::AddInsert {
            owner,
            insert: v,
            index,
        }));
    }
    a.inverse = smallvec![Command::Mixer(MixerCommand::RemoveInsert {
        owner,
        insert: id
    })];
    a.changes = smallvec![Change::ListInsert {
        list,
        index: idx(at),
    }];
    a.dirty = topology();
    a.touched.push(any(id));
    a.touched.extend(owner_any(owner));
    Ok(())
}

fn remove_insert(
    doc: &mut Document,
    owner: InsertOwner,
    insert: InsertId,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let list = chain_path(owner);
    let chain = chain_mut(doc, owner)?;
    let at = chain
        .iter()
        .position(|i| i.id == insert)
        .ok_or(ValidationReason::DanglingId { id: insert.cast() })?;
    let old = chain.remove(at);
    let old_json = view::to_json(&old, &list)?;
    a.inverse = smallvec![Command::Mixer(MixerCommand::AddInsert {
        owner,
        insert: old_json,
        index: Some(idx(at)),
    })];
    a.changes = smallvec![Change::ListRemove {
        list,
        index: idx(at),
    }];
    a.dirty = topology();
    a.touched.push(any(insert));
    a.touched.extend(owner_any(owner));
    Ok(())
}

fn track_mut(doc: &mut Document, id: TrackId) -> Result<&mut Track, ValidationReason> {
    doc.mixer
        .tracks
        .get_mut(&id)
        .ok_or(ValidationReason::DanglingId { id: id.cast() })
}

fn set_scope(
    doc: &mut Document,
    id: TrackId,
    scope: Option<&TrackScope>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let path = track_path(id).key("scope");
    if let Some(s) = scope
        && !(s.feather_m.is_finite() && s.feather_m >= 0.0)
    {
        return Err(ValidationReason::TypeMismatch {
            path: path.key("feather_m"),
            message: format!("feather {} must be a finite distance ≥ 0", s.feather_m),
        });
    }
    let t = track_mut(doc, id)?;
    let old = std::mem::replace(&mut t.scope, scope.cloned());
    a.inverse = smallvec![Command::Mixer(MixerCommand::SetScope {
        track: id,
        scope: old,
    })];
    a.changes = smallvec![Change::Upsert { path }];
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

/// Validates a clip for slot `at` of `track` (graph exists, clip id unique on the track).
fn check_slot_clip(
    doc: &Document,
    track: &Track,
    at: Option<usize>,
    clip: &SlotClip,
) -> Result<(), ValidationReason> {
    if !doc.graphs.contains_key(&clip.graph) {
        return Err(ValidationReason::DanglingId {
            id: clip.graph.cast(),
        });
    }
    let taken = track
        .clip_slots
        .iter()
        .enumerate()
        .any(|(i, s)| Some(i) != at && s.clip.as_ref().is_some_and(|c| c.clip == clip.clip));
    if taken {
        return Err(invariant(format!(
            "clip {} is already in another slot of track {}",
            clip.clip, track.id
        )));
    }
    Ok(())
}

fn add_clip_slot(
    doc: &mut Document,
    id: TrackId,
    slot: ClipSlot,
    index: Option<u32>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let list = track_path(id).key("clip_slots");
    let t = doc
        .mixer
        .tracks
        .get(&id)
        .ok_or(ValidationReason::DanglingId { id: id.cast() })?;
    if let Some(c) = &slot.clip {
        check_slot_clip(doc, t, None, c)?;
    }
    let t = track_mut(doc, id)?;
    let len = t.clip_slots.len();
    let at = match index {
        Some(i) if uidx(i) > len => return Err(out_of_range(i, len)),
        Some(i) => uidx(i),
        None => len,
    };
    t.clip_slots.insert(at, slot);
    let mut changes: SmallVec<[Change; 2]> = smallvec![Change::ListInsert {
        list,
        index: idx(at),
    }];
    if let Some(p) = t.autoplay.as_mut()
        && uidx(*p) >= at
    {
        *p += 1;
        changes.push(Change::Upsert {
            path: track_path(id).key("autoplay"),
        });
    }
    a.inverse = smallvec![Command::Mixer(MixerCommand::RemoveClipSlot {
        track: id,
        slot: idx(at),
    })];
    a.changes = changes.into_iter().collect();
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

fn remove_clip_slot(
    doc: &mut Document,
    id: TrackId,
    slot: u32,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let list = track_path(id).key("clip_slots");
    let autoplay_path = track_path(id).key("autoplay");
    let t = track_mut(doc, id)?;
    let len = t.clip_slots.len();
    if uidx(slot) >= len {
        return Err(out_of_range(slot, len));
    }
    let old = t.clip_slots.remove(uidx(slot));
    let old_autoplay = t.autoplay;
    t.autoplay = match t.autoplay {
        Some(p) if p == slot => None,
        Some(p) if p > slot => Some(p - 1),
        other => other,
    };
    let mut changes: SmallVec<[Change; 2]> = smallvec![Change::ListRemove { list, index: slot }];
    let mut inverse: SmallVec<[Command; 2]> =
        smallvec![Command::Mixer(MixerCommand::AddClipSlot {
            track: id,
            slot: Some(old),
            index: Some(slot),
        })];
    if t.autoplay != old_autoplay {
        changes.push(Change::Upsert {
            path: autoplay_path.clone(),
        });
        // Re-adding shifts a later autoplay back up by itself; only a cleared one needs an
        // explicit restore (after the re-add, so the slot exists again).
        if old_autoplay == Some(slot) {
            inverse.push(set(
                autoplay_path.clone(),
                view::to_json(&old_autoplay, &autoplay_path)?,
            ));
        }
    }
    a.inverse = inverse.into_iter().collect();
    a.changes = changes.into_iter().collect();
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

fn set_slot_clip(
    doc: &mut Document,
    id: TrackId,
    slot: u32,
    clip: Option<&SlotClip>,
    a: &mut Applied,
) -> Result<(), ValidationReason> {
    let t = doc
        .mixer
        .tracks
        .get(&id)
        .ok_or(ValidationReason::DanglingId { id: id.cast() })?;
    let len = t.clip_slots.len();
    if uidx(slot) >= len {
        return Err(out_of_range(slot, len));
    }
    if let Some(c) = clip {
        check_slot_clip(doc, t, Some(uidx(slot)), c)?;
    }
    let t = track_mut(doc, id)?;
    let s = t
        .clip_slots
        .get_mut(uidx(slot))
        .ok_or_else(|| out_of_range(slot, len))?;
    let old = std::mem::replace(&mut s.clip, clip.cloned());
    a.inverse = smallvec![Command::Mixer(MixerCommand::SetSlotClip {
        track: id,
        slot,
        clip: old,
    })];
    a.changes = smallvec![Change::Upsert {
        path: track_path(id).key("clip_slots").index(slot).key("clip"),
    }];
    a.dirty = topology();
    a.touched.push(any(id));
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::tests::{G1, TR1, TR2, apply_at, assert_same, cmd, origin, processor};
    use crate::testutil::AnyCatalog;
    use crate::undo::UndoScope;
    use crate::view;

    const GP: &str = "01JFG000000000000000GP0001";
    const BS1: &str = "01JFG000000000000000BS0001";
    const BS2: &str = "01JFG000000000000000BS0002";
    const NS1: &str = "01JFG000000000000000NS0001";
    const NS2: &str = "01JFG000000000000000NS0002";

    fn mixer(args: Value) -> Value {
        json!({"kind": "mixer", "args": args})
    }

    fn send(amount: f32, tap: &str) -> Value {
        json!({"amount": amount, "tap": tap, "enabled": true})
    }

    /// M1 mixer structure edits, each applicable in sequence to the demo document.
    fn steps() -> Vec<Value> {
        vec![
            mixer(json!({"op": "add_bus", "bus": {"id": BS1, "name": "Verb"}})),
            mixer(
                json!({"op": "add_bus", "bus": {"id": BS2, "name": "Pre", "sends": {BS1: send(0.5, "Post")}}, "index": 0}),
            ),
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR1}, "bus": BS1, "send": send(0.3, "Pre")}),
            ),
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR2}, "bus": BS2, "send": send(1.0, "Post")}),
            ),
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR1}, "bus": BS1, "send": send(0.6, "Post")}),
            ),
            mixer(
                json!({"op": "add_insert", "owner": {"kind": "track", "id": TR1}, "insert": {"id": NS1, "name": "fx", "graph": G1}}),
            ),
            mixer(
                json!({"op": "add_insert", "owner": {"kind": "master"}, "insert": {"id": NS2, "graph": G1, "mix": 0.5}}),
            ),
            json!({"kind": "set", "args": {"path": format!("/mixer/buses/{BS1}/mixer/opacity"), "value": 0.5}}),
            json!({"kind": "set", "args": {"path": "/mixer/session/launch_quantize", "value": {"Bars": 1}}}),
            mixer(
                json!({"op": "group_tracks", "group": {"id": GP, "name": "Grp"}, "tracks": [TR2, TR1]}),
            ),
            mixer(json!({"op": "ungroup", "group": GP})),
            mixer(
                json!({"op": "group_tracks", "group": {"id": GP, "name": "Grp"}, "tracks": [TR1]}),
            ),
            mixer(json!({"op": "remove_track", "track": TR1})),
            mixer(json!({"op": "ungroup", "group": GP})),
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR2}, "bus": BS2, "send": null}),
            ),
            mixer(json!({"op": "remove_bus", "bus": BS1})),
            mixer(json!({"op": "remove_insert", "owner": {"kind": "master"}, "insert": NS2})),
        ]
    }

    #[test]
    fn m1_mixer_edits_apply_patch_and_undo_exactly() {
        let mut p = processor();
        let mut mirror = view::snapshot(p.doc());
        let mut states = vec![p.doc().clone()];
        let mut now = Instant::now();
        for (i, c) in steps().into_iter().enumerate() {
            now += Duration::from_secs(2);
            let out = apply_at(&mut p, 1, i as u64 + 1, vec![cmd(c.clone())], now)
                .unwrap_or_else(|e| panic!("step {i} {c}: {e}"));
            out.patch
                .expect("patch")
                .apply(&mut mirror)
                .unwrap_or_else(|e| panic!("patch {i}: {e}"));
            assert_eq!(mirror, view::snapshot(p.doc()), "P1 after step {i} {c}");
            states.push(p.doc().clone());
        }
        let m = &p.doc().mixer;
        assert!(
            m.tracks
                .get(&TR1.parse::<lux_core::id::TrackId>().unwrap())
                .is_none()
        );
        assert_eq!(m.track_order.len(), 1);
        assert_eq!(m.buses.len(), 1, "BS2 left");
        assert!(
            m.buses.values().all(|b| b.sends.is_empty()),
            "send to BS1 dropped"
        );
        for i in (0..states.len() - 1).rev() {
            let out = p
                .undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
                .unwrap_or_else(|e| panic!("undo of {i}: {e}"));
            out.patch.unwrap().apply(&mut mirror).unwrap();
            assert_same(p.doc(), &states[i]);
            assert_eq!(mirror, view::snapshot(p.doc()));
        }
        for (i, state) in states.iter().enumerate().skip(1) {
            p.redo(&origin(1), &AnyCatalog, now)
                .unwrap_or_else(|e| panic!("redo {i}: {e}"));
            assert_same(p.doc(), state);
        }
    }

    #[test]
    fn grouping_keeps_position_and_order() {
        let mut p = processor();
        let order: Vec<String> = p
            .doc()
            .mixer
            .track_order
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(order, [TR1, TR2]);
        apply_at(
            &mut p,
            1,
            1,
            vec![cmd(mixer(
                json!({"op": "group_tracks", "group": {"id": GP}, "tracks": [TR2]}),
            ))],
            Instant::now(),
        )
        .unwrap();
        let m = &p.doc().mixer;
        let order: Vec<String> = m.track_order.iter().map(ToString::to_string).collect();
        assert_eq!(order, [TR1, GP]);
        let g = &m.tracks[&GP.parse::<lux_core::id::TrackId>().unwrap()];
        assert_eq!(g.children().unwrap().len(), 1);
    }

    fn rejects(steps: &[Value], bad: Value) {
        let mut p = processor();
        for (i, c) in steps.iter().enumerate() {
            apply_at(
                &mut p,
                1,
                i as u64 + 1,
                vec![cmd(c.clone())],
                Instant::now(),
            )
            .unwrap_or_else(|e| panic!("setup {i}: {e}"));
        }
        let before = p.doc().clone();
        let r = apply_at(&mut p, 1, 99, vec![cmd(bad.clone())], Instant::now());
        assert!(r.is_err(), "{bad} should be rejected");
        assert_same(p.doc(), &before);
    }

    #[test]
    fn invalid_structure_is_rejected() {
        let bus = |id: &str| mixer(json!({"op": "add_bus", "bus": {"id": id}}));
        // A bus may only send forward (M6).
        rejects(
            &[bus(BS1), bus(BS2)],
            mixer(
                json!({"op": "set_send", "owner": {"kind": "bus", "id": BS2}, "bus": BS1, "send": send(1.0, "Post")}),
            ),
        );
        rejects(
            &[bus(BS1)],
            mixer(
                json!({"op": "set_send", "owner": {"kind": "bus", "id": BS1}, "bus": BS1, "send": send(1.0, "Post")}),
            ),
        );
        // Unknown bus, bad amount.
        rejects(
            &[],
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR1}, "bus": BS1, "send": send(1.0, "Post")}),
            ),
        );
        rejects(
            &[bus(BS1)],
            mixer(
                json!({"op": "set_send", "owner": {"kind": "track", "id": TR1}, "bus": BS1, "send": send(1.5, "Post")}),
            ),
        );
        // Group members must be siblings; a non-empty group cannot be removed.
        let group = mixer(json!({"op": "group_tracks", "group": {"id": GP}, "tracks": [TR1]}));
        rejects(
            std::slice::from_ref(&group),
            mixer(json!({"op": "group_tracks", "group": {}, "tracks": [TR1, TR2]})),
        );
        rejects(
            std::slice::from_ref(&group),
            mixer(json!({"op": "remove_track", "track": GP})),
        );
        rejects(
            &[],
            mixer(json!({"op": "group_tracks", "group": {}, "tracks": []})),
        );
        // Inserts need an existing graph and a new id.
        rejects(
            &[],
            mixer(
                json!({"op": "add_insert", "owner": {"kind": "master"}, "insert": {"graph": "01JFG000000000000000GR0099"}}),
            ),
        );
        rejects(
            &[],
            mixer(
                json!({"op": "add_insert", "owner": {"kind": "master"}, "insert": {"id": TR1, "graph": G1}}),
            ),
        );
        // Generic writes that would break the bus order are caught by the invariant check.
        rejects(
            &[bus(BS1)],
            json!({"kind": "set", "args": {"path": "/mixer/master/bus_order", "value": [BS1, BS1]}}),
        );
    }

    const CP1: &str = "01JFG000000000000000CP0011";
    const CP2: &str = "01JFG000000000000000CP0012";

    /// Scope and clip-slot edits (05-12): each applies, patches the mirror and undoes / redoes
    /// exactly, including the `autoplay` bookkeeping of slot inserts and removals.
    #[test]
    fn scope_and_clip_slot_edits_undo_exactly() {
        let clip = |id: &str| json!({"clip": id, "graph": G1, "name": "c"});
        let steps = vec![
            mixer(
                json!({"op": "set_scope", "track": TR1, "scope": {"selection": {"Tag": "roof"}, "feather_m": 0.5}}),
            ),
            mixer(json!({"op": "add_clip_slot", "track": TR1})),
            mixer(json!({"op": "add_clip_slot", "track": TR1, "slot": {"clip": clip(CP1)}})),
            json!({"kind": "set", "args": {"path": format!("/mixer/tracks/{TR1}/autoplay"), "value": 1}}),
            // Inserting before the autoplay slot shifts it (1 → 2).
            mixer(
                json!({"op": "add_clip_slot", "track": TR1, "slot": {"clip": clip(CP2), "has_stop": false}, "index": 0}),
            ),
            // CP2 moves from slot 0 to slot 1 (an id lives in one slot at a time).
            mixer(json!({"op": "set_slot_clip", "track": TR1, "slot": 0, "clip": null})),
            mixer(json!({"op": "set_slot_clip", "track": TR1, "slot": 1, "clip": clip(CP2)})),
            // Removing the autoplay slot clears it; undo restores both.
            mixer(json!({"op": "remove_clip_slot", "track": TR1, "slot": 2})),
            mixer(json!({"op": "remove_clip_slot", "track": TR1, "slot": 0})),
            mixer(json!({"op": "set_scope", "track": TR1, "scope": null})),
        ];
        let mut p = processor();
        let mut mirror = view::snapshot(p.doc());
        let mut states = vec![p.doc().clone()];
        let mut now = Instant::now();
        for (i, c) in steps.into_iter().enumerate() {
            now += Duration::from_secs(2);
            let out = apply_at(&mut p, 1, i as u64 + 1, vec![cmd(c.clone())], now)
                .unwrap_or_else(|e| panic!("step {i} {c}: {e}"));
            out.patch.expect("patch").apply(&mut mirror).unwrap();
            assert_eq!(mirror, view::snapshot(p.doc()), "P1 after step {i} {c}");
            states.push(p.doc().clone());
        }
        let t = &p.doc().mixer.tracks[&TR1.parse::<lux_core::id::TrackId>().unwrap()];
        assert_eq!(t.clip_slots.len(), 1);
        assert_eq!(t.autoplay, None, "the autoplay slot was removed");
        assert!(t.scope.is_none());
        let after_shift = &states[5].mixer.tracks[&TR1.parse::<lux_core::id::TrackId>().unwrap()];
        assert_eq!(after_shift.autoplay, Some(2));
        for i in (0..states.len() - 1).rev() {
            let out = p
                .undo(UndoScope::Global, &origin(1), &AnyCatalog, now)
                .unwrap_or_else(|e| panic!("undo of {i}: {e}"));
            out.patch.unwrap().apply(&mut mirror).unwrap();
            assert_same(p.doc(), &states[i]);
            assert_eq!(mirror, view::snapshot(p.doc()));
        }
        for (i, state) in states.iter().enumerate().skip(1) {
            p.redo(&origin(1), &AnyCatalog, now)
                .unwrap_or_else(|e| panic!("redo {i}: {e}"));
            assert_same(p.doc(), state);
        }
    }

    #[test]
    fn invalid_scope_and_slot_edits_are_rejected() {
        let clip = |id: &str, g: &str| json!({"clip": id, "graph": g});
        let slot =
            mixer(json!({"op": "add_clip_slot", "track": TR1, "slot": {"clip": clip(CP1, G1)}}));
        rejects(
            &[],
            mixer(
                json!({"op": "set_scope", "track": TR1, "scope": {"selection": "All", "feather_m": -1.0}}),
            ),
        );
        rejects(
            &[],
            mixer(json!({"op": "set_scope", "track": GP, "scope": null})),
        );
        rejects(
            &[],
            mixer(
                json!({"op": "add_clip_slot", "track": TR1, "slot": {"clip": clip(CP1, "01JFG000000000000000GR0099")}}),
            ),
        );
        // A clip id appears once per track; slot indices must exist.
        rejects(std::slice::from_ref(&slot), slot.clone());
        rejects(
            std::slice::from_ref(&slot),
            mixer(json!({"op": "remove_clip_slot", "track": TR1, "slot": 1})),
        );
        rejects(
            std::slice::from_ref(&slot),
            mixer(json!({"op": "add_clip_slot", "track": TR1, "index": 3})),
        );
        rejects(
            &[],
            mixer(json!({"op": "set_slot_clip", "track": TR1, "slot": 0, "clip": clip(CP1, G1)})),
        );
    }

    #[test]
    fn generated_ids_are_reported_and_replayable() {
        let mut p = processor();
        let out = apply_at(
            &mut p,
            1,
            1,
            vec![cmd(mixer(
                json!({"op": "add_bus", "bus": {"name": "Auto"}}),
            ))],
            Instant::now(),
        )
        .unwrap();
        assert_eq!(out.result.created.len(), 1);
        assert_eq!(p.doc().mixer.master.bus_order.len(), 1);
    }
}
