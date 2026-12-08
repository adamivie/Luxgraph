//! Track preview taps (M1c A2 E7, 07 §12.3): live clip thumbnails read one mixer track's
//! output through a `pixels` stream with `tap: "track"`.
//!
//! - Control's [`TrackTapRegistry`] binds up to [`TRACK_SLOTS`] preview buffers to track ids,
//!   reference counted per stream (several streams of one track share a buffer). A stream of
//!   a ninth distinct track is refused with `Busy`.
//! - The binding travels to the Preview thread ([`PreviewCmd::BindTrack`]), which publishes it
//!   in [`PreviewTaps`] (lock-free seqlock) before the stream opens.
//! - Render resolves each wanted slot's track id to its mixer strip **every tick** against the
//!   installed program ([`TrackTapWriter::new`]), so a stream follows its track across
//!   recompiles, reorders and renames without any rebinding. The mixer hands the strip's
//!   output (after inserts and scope, scaled by opacity × intensity, before it is blended into
//!   its destination) to the writer ([`lux_mixer::StripTap`]), which copies it into the
//!   preallocated frame: no allocation, no lock. A bound strip that produced nothing this
//!   frame (stopped, muted) is published as black.
//! - A removed track ends its streams: Control finds them with [`TrackTapRegistry::vanished`]
//!   after each document change, frees the buffer and sends `stream.closed`
//!   (`target_removed`, naming the track; M1c-C1, A2 deviation 12).

use std::collections::HashMap;

use lux_api::LuxError;
use lux_api::proto::PixelsStreamParams;
use lux_api::stream::pixels::PixelTap;
use lux_commands::ClientId;
use lux_core::id::TrackId;
use lux_core::{Epoch, FrameIndex, MonoNs};
use lux_graph::FrameRef;
use lux_mixer::{MixerProgram, StripTap};
use lux_model::Document;
use lux_model::doc::mixer::TrackKind;

use crate::preview_bus::{PreviewInput, PreviewTap, TRACK_SLOTS, TrackBinding};

/// Number of track slots as an array length.
const SLOTS: usize = TRACK_SLOTS as usize;

/// One bound slot.
#[derive(Copy, Clone, Debug)]
struct SlotUse {
    binding: TrackBinding,
    refs: u32,
}

/// What [`TrackTapRegistry::open`] granted a stream.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TrackTapGrant {
    /// Preview buffer (`PreviewTap::Track(slot)`).
    pub slot: u16,
    /// Track and binding generation.
    pub binding: TrackBinding,
}

/// Control-side registry of track preview taps: at most [`TRACK_SLOTS`] distinct tracks
/// across all sessions.
#[derive(Debug, Default)]
pub struct TrackTapRegistry {
    slots: [Option<SlotUse>; SLOTS],
    streams: HashMap<(ClientId, u16), u16>,
    next_generation: u32,
}

impl TrackTapRegistry {
    /// Binds stream `(client, stream_id)` to `track` (replacing what it read before) and
    /// returns its slot. A track already bound shares its slot.
    ///
    /// # Errors
    /// `Busy` (with a message naming the tracks shown, via `name_of`) when all
    /// [`TRACK_SLOTS`] slots show other tracks; the stream's previous binding is kept in that
    /// case.
    pub fn open(
        &mut self,
        client: ClientId,
        stream_id: u16,
        track: TrackId,
        name_of: &dyn Fn(TrackId) -> String,
    ) -> Result<TrackTapGrant, LuxError> {
        let previous = self.streams.get(&(client, stream_id)).copied();
        if let Some(slot) = previous
            && let Some(Some(u)) = self.slots.get(usize::from(slot))
            && u.binding.track == track
        {
            return Ok(TrackTapGrant {
                slot,
                binding: u.binding,
            });
        }
        let shared = self
            .slots
            .iter()
            .position(|s| s.is_some_and(|u| u.binding.track == track));
        // The stream's own slot counts as free when it is its only reader.
        let own_free = previous.filter(|p| {
            self.slots
                .get(usize::from(*p))
                .and_then(|s| *s)
                .is_some_and(|u| u.refs == 1)
        });
        let free = self.slots.iter().position(Option::is_none);
        let target = match (shared, free, own_free) {
            (Some(i), _, _) | (None, Some(i), _) => i,
            (None, None, Some(p)) => usize::from(p),
            (None, None, None) => {
                let shown: Vec<String> = self
                    .slots
                    .iter()
                    .flatten()
                    .map(|u| name_of(u.binding.track))
                    .collect();
                return Err(LuxError::busy_because(
                    1000,
                    format!(
                        "all {TRACK_SLOTS} track preview buffers are in use ({})",
                        shown.join(", ")
                    ),
                ));
            }
        };
        if previous.is_some() {
            self.close(client, stream_id);
        }
        let slot = u16::try_from(target).unwrap_or(0);
        let entry = self
            .slots
            .get_mut(target)
            .ok_or_else(|| LuxError::internal("track preview slot out of range"))?;
        let binding = match entry {
            Some(u) => {
                u.refs += 1;
                u.binding
            }
            None => {
                self.next_generation = self.next_generation.wrapping_add(1).max(1);
                let binding = TrackBinding {
                    track,
                    generation: self.next_generation,
                };
                *entry = Some(SlotUse { binding, refs: 1 });
                binding
            }
        };
        self.streams.insert((client, stream_id), slot);
        Ok(TrackTapGrant { slot, binding })
    }

    /// Releases the binding of `(client, stream_id)`; `true` if it was a track tap.
    pub fn close(&mut self, client: ClientId, stream_id: u16) -> bool {
        let Some(slot) = self.streams.remove(&(client, stream_id)) else {
            return false;
        };
        if let Some(entry) = self.slots.get_mut(usize::from(slot)) {
            match entry {
                Some(u) if u.refs > 1 => u.refs -= 1,
                _ => *entry = None,
            }
        }
        true
    }

    /// Releases every binding of `client`; returns how many.
    pub fn close_client(&mut self, client: ClientId) -> usize {
        let ids: Vec<u16> = self
            .streams
            .keys()
            .filter(|(c, _)| *c == client)
            .map(|(_, s)| *s)
            .collect();
        for id in &ids {
            self.close(client, *id);
        }
        ids.len()
    }

    /// The slot of `(client, stream_id)`, if it is a track tap.
    #[must_use]
    pub fn get(&self, client: ClientId, stream_id: u16) -> Option<u16> {
        self.streams.get(&(client, stream_id)).copied()
    }

    /// The streams whose track is no longer in `doc`, as `(client, stream_id, track)`, in a
    /// stable order.
    #[must_use]
    pub fn vanished(&self, doc: &Document) -> Vec<(ClientId, u16, TrackId)> {
        let mut out: Vec<(ClientId, u16, TrackId)> = self
            .streams
            .iter()
            .filter_map(|(&(client, stream_id), &slot)| {
                let track = self.slots.get(usize::from(slot))?.as_ref()?.binding.track;
                (!doc.mixer.tracks.contains_key(&track)).then_some((client, stream_id, track))
            })
            .collect();
        out.sort_by_key(|(c, s, _)| (c.0, *s));
        out
    }

    /// Number of distinct tracks bound.
    #[must_use]
    pub fn bound(&self) -> usize {
        self.slots.iter().flatten().count()
    }
}

/// The track a `tap: "track"` stream reads: `track_id` if given, else the content track at
/// position `track` (default 0) in document order (the layer tree, groups expanded in
/// place).
///
/// # Errors
/// `InvalidParams` (path `track_id` / `track`) for a malformed id or an index past the
/// content tracks, `NotFound` for an unknown id, `InvalidParams` for a group track.
pub fn resolve_track(doc: &Document, params: &PixelsStreamParams) -> Result<TrackId, LuxError> {
    let mixer = &doc.mixer;
    if let Some(s) = params.track_id.as_deref() {
        let id: TrackId = s.parse().map_err(|e| LuxError::InvalidParams {
            message: format!("{s:?} is not a track id: {e}"),
            path: Some("track_id".to_owned()),
        })?;
        let t = mixer.tracks.get(&id).ok_or_else(|| LuxError::NotFound {
            what: "track".to_owned(),
            id: id.to_string(),
        })?;
        if !matches!(t.kind, TrackKind::Content) {
            return Err(LuxError::InvalidParams {
                message: format!(
                    "track {:?} is a group track; track previews show content tracks",
                    t.name.as_str()
                ),
                path: Some("track_id".to_owned()),
            });
        }
        return Ok(id);
    }
    let index = usize::from(params.track.unwrap_or(0));
    let content = content_tracks(doc);
    content
        .get(index)
        .copied()
        .ok_or_else(|| LuxError::InvalidParams {
            message: format!(
                "track {} does not exist; the show has {} content track(s)",
                index + 1,
                content.len()
            ),
            path: Some("track".to_owned()),
        })
}

/// Content tracks in document order (the layer tree, groups expanded in place).
#[must_use]
pub fn content_tracks(doc: &Document) -> Vec<TrackId> {
    fn walk<'a, I>(doc: &'a Document, ids: I, out: &mut Vec<TrackId>, depth: u8)
    where
        I: IntoIterator<Item = &'a TrackId>,
    {
        for id in ids {
            match doc.mixer.tracks.get(id).map(|t| &t.kind) {
                Some(TrackKind::Content) => out.push(*id),
                Some(TrackKind::Group { children, .. }) if depth < 16 => {
                    walk(doc, children, out, depth + 1);
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(doc, &doc.mixer.track_order, &mut out, 0);
    out
}

/// `true` if `params` asks for a track tap.
#[must_use]
pub fn is_track_tap(params: &PixelsStreamParams) -> bool {
    params.tap == PixelTap::Track
}

/// One resolved slot for this tick.
#[derive(Copy, Clone, Debug)]
struct Resolved {
    strip: u16,
    generation: u32,
}

/// Render's [`StripTap`]: copies the strips of wanted, bound track slots into the preview bus.
#[derive(Debug)]
pub struct TrackTapWriter<'a> {
    preview: &'a mut PreviewInput,
    slots: [Option<Resolved>; SLOTS],
    hit: u16,
    epoch: Epoch,
    frame: FrameIndex,
    frame_time: MonoNs,
}

impl<'a> TrackTapWriter<'a> {
    /// Resolves every wanted track slot to its strip in `program` (`None` when no slot is
    /// wanted or bound to a track of this program). Real-time safe: atomics and a bounded
    /// scan of the strip table.
    #[must_use]
    pub fn new(
        preview: &'a mut PreviewInput,
        program: &MixerProgram,
        stamp: (Epoch, FrameIndex, MonoNs),
    ) -> Option<Self> {
        let mut slots = [None; SLOTS];
        let mut any = false;
        for (slot, out) in (0..TRACK_SLOTS).zip(slots.iter_mut()) {
            if !preview.wants(PreviewTap::Track(slot)) {
                continue;
            }
            let Some(b) = preview.track_binding(slot) else {
                continue;
            };
            let Some(strip) = program
                .strips
                .iter()
                .position(|s| s.track == Some(b.track))
                .and_then(|i| u16::try_from(i).ok())
            else {
                continue;
            };
            *out = Some(Resolved {
                strip,
                generation: b.generation,
            });
            any = true;
        }
        any.then_some(Self {
            preview,
            slots,
            hit: 0,
            epoch: stamp.0,
            frame: stamp.1,
            frame_time: stamp.2,
        })
    }

    /// Wanted, bound slots resolved this tick: `(slot, strip, generation)`.
    pub fn resolved(&self) -> impl Iterator<Item = (u16, u16, u32)> + '_ {
        (0..TRACK_SLOTS)
            .zip(self.slots.iter())
            .filter_map(|(slot, r)| r.map(|r| (slot, r.strip, r.generation)))
    }

    /// Publishes `src` scaled by `gain` (the strip's `opacity × intensity`) as the frame of
    /// track slot `slot`. Real-time safe.
    pub fn publish(&mut self, slot: u16, src: FrameRef<'_>, gain: f32) {
        let Some(r) = self.slots.get(usize::from(slot)).copied().flatten() else {
            return;
        };
        let (epoch, frame, frame_time) = (self.epoch, self.frame, self.frame_time);
        let gain = if gain.is_finite() { gain.max(0.0) } else { 0.0 };
        self.hit |= 1 << slot;
        self.preview.write(PreviewTap::Track(slot), |f| {
            stamp(f, epoch, frame, frame_time, r.generation);
            let n = src.r.len().min(f.rgba.len());
            let at = |plane: &[f32], i: usize| plane.get(i).copied().unwrap_or(0.0) * gain;
            for (i, px) in f.rgba.iter_mut().enumerate().take(n) {
                *px = [at(src.r, i), at(src.g, i), at(src.b, i), at(src.w, i)];
            }
            f.len = u32::try_from(n).unwrap_or(u32::MAX);
        });
    }

    /// Publishes `pixels` black pixels as the frame of track slot `slot` (its track produced
    /// nothing: stopped or muted). Real-time safe.
    pub fn publish_black(&mut self, slot: u16, pixels: usize) {
        let Some(r) = self.slots.get(usize::from(slot)).copied().flatten() else {
            return;
        };
        let (epoch, frame, frame_time) = (self.epoch, self.frame, self.frame_time);
        self.hit |= 1 << slot;
        self.preview.write(PreviewTap::Track(slot), |f| {
            stamp(f, epoch, frame, frame_time, r.generation);
            let n = pixels.min(f.rgba.len());
            for px in f.rgba.iter_mut().take(n) {
                *px = [0.0; 4];
            }
            f.len = u32::try_from(n).unwrap_or(u32::MAX);
        });
    }

    /// Publishes black for every resolved slot whose strip produced nothing this frame
    /// (stopped or muted track), so thumbnails never freeze on a stale picture (CPU backend:
    /// every tapped strip is offered every frame).
    pub fn finish(mut self, pixels: usize) {
        for slot in 0..TRACK_SLOTS {
            if self
                .slots
                .get(usize::from(slot))
                .is_some_and(Option::is_some)
                && self.hit & (1 << slot) == 0
            {
                self.publish_black(slot, pixels);
            }
        }
    }
}

fn stamp(
    f: &mut crate::preview_bus::PreviewFrame,
    epoch: Epoch,
    frame: FrameIndex,
    frame_time: MonoNs,
    generation: u32,
) {
    f.epoch = epoch;
    f.frame = frame;
    f.frame_time = frame_time;
    f.frozen = false;
    f.node_scalar = false;
    f.node_generation = generation;
}

impl StripTap for TrackTapWriter<'_> {
    fn wants(&self, strip: u16) -> bool {
        self.slots.iter().flatten().any(|r| r.strip == strip)
    }

    fn strip(&mut self, strip: u16, src: FrameRef<'_>, gain: f32) {
        for slot in 0..TRACK_SLOTS {
            if self
                .slots
                .get(usize::from(slot))
                .copied()
                .flatten()
                .is_some_and(|r| r.strip == strip)
            {
                self.publish(slot, src, gain);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview_bus::PreviewTaps;

    fn id(n: u128) -> TrackId {
        TrackId::from_u128(n)
    }

    fn tname(t: TrackId) -> String {
        format!("track \"T{}\"", t.to_u128())
    }

    #[test]
    fn shares_slots_per_track_and_refuses_a_ninth_track() {
        let mut r = TrackTapRegistry::default();
        let a = r.open(ClientId(1), 1, id(1), &tname).unwrap();
        let b = r.open(ClientId(2), 1, id(1), &tname).unwrap();
        assert_eq!(a, b, "two streams of one track share a slot");
        for n in 2..=8 {
            r.open(ClientId(1), u16::try_from(n).unwrap(), id(n), &tname)
                .unwrap();
        }
        assert_eq!(r.bound(), 8);
        let err = r.open(ClientId(3), 1, id(9), &tname).unwrap_err();
        match &err {
            LuxError::Busy {
                message: Some(m), ..
            } => {
                assert!(m.contains("all 8 track preview buffers"), "{m}");
                assert!(
                    m.contains("track \"T1\"") && m.contains("track \"T8\""),
                    "{m}"
                );
            }
            other => panic!("{other:?}"),
        }
        // A ninth stream of an already bound track still fits.
        assert_eq!(
            r.open(ClientId(3), 2, id(5), &tname).unwrap().binding.track,
            id(5)
        );
        // Releasing one reader keeps the slot; releasing the last frees it.
        assert!(r.close(ClientId(1), 1));
        assert_eq!(r.bound(), 8);
        assert!(r.close(ClientId(2), 1));
        assert_eq!(r.bound(), 7);
        let c = r.open(ClientId(3), 1, id(9), &tname).unwrap();
        assert_eq!(c.slot, a.slot);
        assert_ne!(c.binding.generation, a.binding.generation);
        assert_eq!(r.close_client(ClientId(3)), 2);
        assert!(!r.close(ClientId(3), 1));
    }

    #[test]
    fn streams_of_removed_tracks_are_found() {
        let root =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let mut doc = lux_model::load_project(&root).unwrap().document;
        let tracks: Vec<TrackId> = doc.mixer.tracks.keys().copied().collect();
        let mut r = TrackTapRegistry::default();
        r.open(ClientId(1), 4, tracks[0], &tname).unwrap();
        r.open(ClientId(2), 7, tracks[0], &tname).unwrap();
        r.open(ClientId(1), 5, tracks[1], &tname).unwrap();
        assert!(r.vanished(&doc).is_empty());
        doc.mixer.tracks.remove(&tracks[0]);
        assert_eq!(
            r.vanished(&doc),
            vec![(ClientId(1), 4, tracks[0]), (ClientId(2), 7, tracks[0])]
        );
    }

    #[test]
    fn retargeting_a_sole_reader_reuses_its_slot_when_full() {
        let mut r = TrackTapRegistry::default();
        for n in 1..=8 {
            r.open(ClientId(1), u16::try_from(n).unwrap(), id(n), &tname)
                .unwrap();
        }
        let before = r.get(ClientId(1), 3).unwrap();
        let g = r.open(ClientId(1), 3, id(42), &tname).unwrap();
        assert_eq!(g.slot, before);
        assert_eq!(g.binding.track, id(42));
        assert_eq!(r.bound(), 8);
        // Same track again: unchanged grant.
        assert_eq!(r.open(ClientId(1), 3, id(42), &tname).unwrap(), g);
    }

    #[test]
    fn bindings_round_trip_through_the_taps() {
        let taps = PreviewTaps::default();
        assert_eq!(taps.track(0), None);
        let b = TrackBinding {
            track: id(0x0123_4567_89ab_cdef_0011_2233_4455_6677),
            generation: 7,
        };
        taps.bind_track(3, b);
        assert_eq!(taps.track(3), Some(b));
        assert_eq!(taps.track(TRACK_SLOTS), None);
    }
}
