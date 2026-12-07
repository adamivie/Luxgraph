//! 05 mixer document (`performance/mixer.json`, schema `luxgraph/mixer@1`), M1 scope: content
//! and group tracks, channel strips (incl. solo / `solo_safe`), insert chains, sends to return
//! buses, track scopes, simple clip slots, and a master with insert chain, bus order, flash and
//! fade-to-black. Re-exported as `lux_mixer::model`.
//!
//! Every field added after M0 is `#[serde(default)]`, so M0 documents load unchanged (05-2).
//! Live paths (05 §3.1, SC-05-2):
//!
//! | Path | Slot |
//! |---|---|
//! | `/tracks/{t}/mixer/{opacity,intensity,blend,mute,solo}` | strip fields |
//! | `/tracks/{t}/mixer/send/{bus}` | send amount |
//! | `/tracks/{t}/flash` | momentary track flash |
//! | `/tracks/{t}/session/slot` | playing clip slot + 1 (0 = stopped); a change launches |
//! | `/tracks/{t}/inserts/{i}/{bypass,mix}` | insert bypass and dry/wet |
//! | `/buses/{b}/mixer/…`, `/buses/{b}/inserts/{i}/…` | the same for buses |
//! | `/master/intensity`, `/master/flash`, `/master/ftb`, `/master/inserts/{i}/…` | master |
//!
//! **Owner:** mixer agent.

use compact_str::CompactString;
use lux_core::id::{BusId, CanvasId, ClipId, GraphId, IdMap, InsertId, TrackId};
use serde::{Deserialize, Serialize};

use super::graph::BlendMode;
use super::stage::SelectionExpr;
use crate::schema::SchemaTag;

/// Deepest allowed group nesting (05 invariant M2).
pub const MAX_GROUP_DEPTH: usize = 8;

/// The mixer part of the Document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MixerDoc {
    /// `"luxgraph/mixer@1.0.0"`.
    pub schema: SchemaTag,
    /// Tracks (content and group).
    #[serde(default)]
    pub tracks: IdMap<TrackId, Track>,
    /// Top-level layer order (see `Master.layer_order`); group children are listed in their
    /// group (invariant M1: every track appears exactly once in this tree).
    #[serde(default)]
    pub track_order: imbl::Vector<TrackId>,
    /// Return buses (processing order in `master.bus_order`).
    #[serde(default)]
    pub buses: IdMap<BusId, Bus>,
    /// Master.
    #[serde(default)]
    pub master: Master,
    /// Session (clip launch) settings.
    #[serde(default)]
    pub session: SessionSettings,
}

impl Default for MixerDoc {
    fn default() -> Self {
        Self {
            schema: SchemaTag::new("luxgraph/mixer", 1, 0, 0),
            tracks: IdMap::new(),
            track_order: imbl::Vector::new(),
            buses: IdMap::new(),
            master: Master::default(),
            session: SessionSettings::default(),
        }
    }
}

impl MixerDoc {
    /// The group whose `children` list `track`, if any (`None`: top level or not listed).
    #[must_use]
    pub fn parent_of(&self, track: TrackId) -> Option<TrackId> {
        self.tracks.iter().find_map(|(id, t)| match &t.kind {
            TrackKind::Group { children, .. } if children.contains(&track) => Some(*id),
            _ => None,
        })
    }
}

/// Kind of track (05 §3.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum TrackKind {
    /// Content track (plays clips).
    #[default]
    Content,
    /// Group: its children are composited (bottom first) into the group accumulator, which
    /// then runs through the group's scope, inserts, gain and sends like a track.
    Group {
        /// Children in layer order (same orientation as `track_order`).
        #[serde(default)]
        children: imbl::Vector<TrackId>,
        /// UI: folded in the mixer view.
        #[serde(default)]
        folded: bool,
    },
}

/// M0 stand-in for the clip slot grid: one clip playing from load, whose content is `graph`.
/// The graph instance owner is `GraphOwner::Clip { track, clip, voice: 0 }` (05 §21 M0).
/// Ignored when the track has [`Track::clip_slots`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedClip {
    /// Clip identity (stable instance key and param paths).
    pub clip: ClipId,
    /// Content graph.
    pub graph: GraphId,
}

/// A track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    /// Id.
    pub id: TrackId,
    /// Name.
    #[serde(default)]
    pub name: CompactString,
    /// UI colour.
    #[serde(default)]
    pub color: [u8; 3],
    /// Kind.
    #[serde(default)]
    pub kind: TrackKind,
    /// Channel strip.
    #[serde(default)]
    pub mixer: ChannelStrip,
    /// M0 fixed clip (used only when `clip_slots` is empty).
    #[serde(default)]
    pub fixed_clip: Option<FixedClip>,
    /// Insert FX chain, in processing order (05 §6.2).
    #[serde(default)]
    pub inserts: imbl::Vector<Insert>,
    /// Sends to return buses (05 §6.3).
    #[serde(default)]
    pub sends: IdMap<BusId, Send>,
    /// Scope (`None` = whole stage; 05 §6.1).
    #[serde(default)]
    pub scope: Option<TrackScope>,
    /// Clip slots (05-14; M1: launch on the global/track quantize grid, Cut transitions).
    #[serde(default)]
    pub clip_slots: imbl::Vector<ClipSlot>,
    /// Launch quantize of this track (`None` = `session.launch_quantize`).
    #[serde(default)]
    pub launch_quantize: Option<Quantize>,
    /// Clip slot playing at load (`None` = stopped).
    #[serde(default)]
    pub autoplay: Option<u32>,
}

impl Track {
    /// A content track with default strip and nothing else.
    #[must_use]
    pub fn content(id: TrackId, name: &str) -> Self {
        Self {
            id,
            name: name.into(),
            color: [0; 3],
            kind: TrackKind::Content,
            mixer: ChannelStrip::default(),
            fixed_clip: None,
            inserts: imbl::Vector::new(),
            sends: IdMap::new(),
            scope: None,
            clip_slots: imbl::Vector::new(),
            launch_quantize: None,
            autoplay: None,
        }
    }

    /// Children of a group track (empty for content tracks).
    #[must_use]
    pub fn children(&self) -> Option<&imbl::Vector<TrackId>> {
        match &self.kind {
            TrackKind::Group { children, .. } => Some(children),
            TrackKind::Content => None,
        }
    }

    /// The `(clip, graph)` pairs this track can play, in slot order: the clip slots, or the M0
    /// fixed clip as the single slot 0 when there are none.
    pub fn playable(&self) -> impl Iterator<Item = (u32, ClipId, GraphId)> + '_ {
        let fixed = self
            .clip_slots
            .is_empty()
            .then_some(self.fixed_clip.as_ref())
            .flatten()
            .map(|f| (0, f.clip, f.graph));
        let slots = self.clip_slots.iter().enumerate().filter_map(|(i, s)| {
            let c = s.clip.as_ref()?;
            Some((u32::try_from(i).ok()?, c.clip, c.graph))
        });
        fixed.into_iter().chain(slots)
    }
}

/// Which of opacity/intensity the "main fader" controls (UI/controller hint, 05 §5.2).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FaderTarget {
    /// Opacity.
    #[default]
    Opacity,
    /// Intensity.
    Intensity,
}

/// Channel strip (05 §3.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelStrip {
    /// `[0,1]`, default 1.
    #[serde(default = "one")]
    pub opacity: f32,
    /// `[0,4]`, default 1 (>1 = HDR boost).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Blend into the parent, default Add.
    #[serde(default)]
    pub blend: BlendMode,
    /// Mute.
    #[serde(default)]
    pub mute: bool,
    /// Solo (solo-in-place, 05 §4.2).
    #[serde(default)]
    pub solo: bool,
    /// Never implicitly muted by another strip's solo (document only).
    #[serde(default)]
    pub solo_safe: bool,
    /// Main fader target (UI hint).
    #[serde(default)]
    pub fader_target: FaderTarget,
    /// Keep evaluating the track's graphs while it is inaudible (feedback stays warm).
    #[serde(default)]
    pub evaluate_when_muted: bool,
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            intensity: 1.0,
            blend: BlendMode::Add,
            mute: false,
            solo: false,
            solo_safe: false,
            fader_target: FaderTarget::Opacity,
            evaluate_when_muted: false,
        }
    }
}

/// One insert effect (05 §3.1, §6.2): an `Effect` graph instance (`GraphOwner::Insert`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Insert {
    /// Stable id (insert paths use it, SC-05-1).
    pub id: InsertId,
    /// Name.
    #[serde(default)]
    pub name: CompactString,
    /// Effect graph.
    pub graph: GraphId,
    /// Bypass (live): the effect is not evaluated.
    #[serde(default)]
    pub bypass: bool,
    /// Dry/wet `[0, 1]` (live), default 1.
    #[serde(default = "one")]
    pub mix: f32,
}

/// Owner of an insert chain.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum InsertOwner {
    /// A track (content or group).
    Track(TrackId),
    /// A return bus.
    Bus(BusId),
    /// The master.
    Master,
}

/// Owner of a send.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SendOwner {
    /// A track (content or group).
    Track(TrackId),
    /// A bus (may send only to buses later in `master.bus_order`, invariant M6).
    Bus(BusId),
}

/// Send tap point (05 §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SendTap {
    /// After scope and inserts, before the gain stage (still silenced by mute/solo).
    Pre,
    /// The gained frame.
    #[default]
    Post,
}

/// A send to a return bus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Send {
    /// Amount `[0, 1]` (live `/…/mixer/send/{bus}`).
    #[serde(default = "one")]
    pub amount: f32,
    /// Tap point.
    #[serde(default)]
    pub tap: SendTap,
    /// Disabled sends are not compiled.
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Default for Send {
    fn default() -> Self {
        Self {
            amount: 1.0,
            tap: SendTap::Post,
            enabled: true,
        }
    }
}

/// Where the scope mask applies relative to the inserts (05 §6.1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeStage {
    /// Before the insert chain.
    PreInserts,
    /// After the insert chain (default: inserts that spread light cannot leak).
    #[default]
    PostInserts,
}

/// Track scope (05 §6.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrackScope {
    /// Selection (03 §7.4).
    pub selection: SelectionExpr,
    /// Invert the selection.
    #[serde(default)]
    pub invert: bool,
    /// Spatial feather in metres (distance to the nearest pixel outside the selection).
    #[serde(default)]
    pub feather_m: f32,
    /// Default canvas for graphs on this track (M1e).
    #[serde(default)]
    pub canvas: Option<CanvasId>,
    /// Mask before or after the inserts.
    #[serde(default)]
    pub stage: ScopeStage,
}

/// A clip in a slot (M1 simple clip: its content graph plays from launch).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotClip {
    /// Clip identity (graph instance `GraphOwner::Clip { track, clip, voice: 0 }`).
    pub clip: ClipId,
    /// Content graph.
    pub graph: GraphId,
    /// Name.
    #[serde(default)]
    pub name: CompactString,
}

/// A clip slot (05 §3.1 `Slot`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipSlot {
    /// The clip, if any.
    #[serde(default)]
    pub clip: Option<SlotClip>,
    /// The slot shows a stop button (launching an empty slot with a stop button stops the
    /// track).
    #[serde(default = "yes")]
    pub has_stop: bool,
}

impl Default for ClipSlot {
    fn default() -> Self {
        Self {
            clip: None,
            has_stop: true,
        }
    }
}

/// Note division of a beat-based quantize grid (05 §3.5).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BeatDiv {
    /// Half note (2 beats).
    Half,
    /// Quarter note (1 beat).
    Quarter,
    /// Eighth.
    Eighth,
    /// Sixteenth.
    Sixteenth,
    /// Thirty-second.
    ThirtySecond,
    /// Quarter-note triplet.
    QuarterTriplet,
    /// Eighth-note triplet.
    EighthTriplet,
}

/// Launch quantization (05 §3.5).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Quantize {
    /// Immediate.
    #[default]
    None,
    /// `n` bars of the current time signature.
    Bars(u8),
    /// A note division.
    Beats(BeatDiv),
}

impl Quantize {
    /// Grid size in quarter-note beats for a `num/den` time signature (`None` = immediate or
    /// a degenerate grid).
    #[must_use]
    pub fn grid_beats(self, num: u8, den: u8) -> Option<f64> {
        let bar = f64::from(num) * 4.0 / f64::from(den.max(1));
        let g = match self {
            Self::None => return None,
            Self::Bars(n) => f64::from(n) * bar,
            Self::Beats(d) => match d {
                BeatDiv::Half => 2.0,
                BeatDiv::Quarter => 1.0,
                BeatDiv::Eighth => 0.5,
                BeatDiv::Sixteenth => 0.25,
                BeatDiv::ThirtySecond => 0.125,
                BeatDiv::QuarterTriplet => 2.0 / 3.0,
                BeatDiv::EighthTriplet => 1.0 / 3.0,
            },
        };
        (g.is_finite() && g > 0.0).then_some(g)
    }
}

/// Session settings of the mixer (05 §3.2 `SessionSettings`, M1 subset).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionSettings {
    /// Global launch quantize (M1 default: immediate).
    #[serde(default)]
    pub launch_quantize: Quantize,
}

/// How incoming sends accumulate into a bus (05 §3.2, §6.3).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BusInputMode {
    /// Premultiplied add, α union.
    #[default]
    Add,
    /// Per-channel max (HTP).
    Max,
    /// Normal-over in send (track) order.
    Over,
}

/// A return bus (05 §3.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bus {
    /// Id.
    pub id: BusId,
    /// Name.
    #[serde(default)]
    pub name: CompactString,
    /// UI colour.
    #[serde(default)]
    pub color: [u8; 3],
    /// Input accumulation.
    #[serde(default)]
    pub input: BusInputMode,
    /// Insert chain.
    #[serde(default)]
    pub inserts: imbl::Vector<Insert>,
    /// Strip (blend into master, opacity, intensity, mute, solo).
    #[serde(default)]
    pub mixer: ChannelStrip,
    /// Sends to later buses (invariant M6).
    #[serde(default)]
    pub sends: IdMap<BusId, Send>,
}

impl Bus {
    /// A bus with default settings.
    #[must_use]
    pub fn new(id: BusId, name: &str) -> Self {
        Self {
            id,
            name: name.into(),
            color: [0; 3],
            input: BusInputMode::Add,
            inserts: imbl::Vector::new(),
            mixer: ChannelStrip::default(),
            sends: IdMap::new(),
        }
    }
}

/// Stacking order of tracks.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerOrder {
    /// `track_order[0]` is composited first (bottom).
    #[default]
    FirstIsBottom,
    /// `track_order[0]` is on top.
    FirstIsTop,
}

/// Track flash behaviour (05 §16.4).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackFlashMode {
    /// A flashed strip runs at opacity and intensity 1.
    #[default]
    FullOn,
    /// As `FullOn`, and every strip that is not flashed (nor an ancestor/descendant of a
    /// flashed one) is silenced while any flash is held.
    FullOnSolo,
}

/// Flash settings (05 §16.4; instant attack/release in M1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FlashSettings {
    /// Master flash colour, linear RGBW.
    #[serde(default = "white")]
    pub master_color: [f32; 4],
    /// Master flash level `[0, 1]` (opacity of the flash colour).
    #[serde(default = "one")]
    pub master_level: f32,
    /// Track flash behaviour.
    #[serde(default)]
    pub track_mode: TrackFlashMode,
}

impl Default for FlashSettings {
    fn default() -> Self {
        Self {
            master_color: white(),
            master_level: 1.0,
            track_mode: TrackFlashMode::FullOn,
        }
    }
}

/// Fade to black (soft DBO, 05 §16.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FadeToBlackSettings {
    /// Ramp time in seconds (both directions); 0 = instant.
    #[serde(default = "one")]
    pub time_s: f32,
}

impl Default for FadeToBlackSettings {
    fn default() -> Self {
        Self { time_s: 1.0 }
    }
}

/// Master (05 §3.2). The epilogue is grand master → fade to black → flash → sanitize; there is
/// no strobe limiter (09 D7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Master {
    /// Grand master `[0,1]` (`/master/intensity`).
    #[serde(default = "one")]
    pub intensity: f32,
    /// Layer order.
    #[serde(default)]
    pub layer_order: LayerOrder,
    /// Master insert chain (runs before the grand master).
    #[serde(default)]
    pub inserts: imbl::Vector<Insert>,
    /// Processing order of the return buses.
    #[serde(default)]
    pub bus_order: imbl::Vector<BusId>,
    /// Flash.
    #[serde(default)]
    pub flash: FlashSettings,
    /// Fade to black.
    #[serde(default)]
    pub fade_to_black: FadeToBlackSettings,
    /// Strip/master meters (05 §6.4; off saves one pass per strip on small machines).
    #[serde(default = "yes")]
    pub meters: bool,
}

impl Default for Master {
    fn default() -> Self {
        Self {
            intensity: 1.0,
            layer_order: LayerOrder::FirstIsBottom,
            inserts: imbl::Vector::new(),
            bus_order: imbl::Vector::new(),
            flash: FlashSettings::default(),
            fade_to_black: FadeToBlackSettings::default(),
            meters: true,
        }
    }
}

fn one() -> f32 {
    1.0
}

fn yes() -> bool {
    true
}

fn white() -> [f32; 4] {
    [1.0, 1.0, 1.0, 0.0]
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;

    use super::*;

    #[test]
    fn minimal_mixer_json() {
        let m: MixerDoc = serde_json::from_str(r#"{"schema":"luxgraph/mixer@1.0.0"}"#).unwrap();
        assert_eq!(m.master.intensity, 1.0);
        assert!(m.master.meters);
        assert_eq!(m.session.launch_quantize, Quantize::None);
        let s: ChannelStrip = serde_json::from_str("{}").unwrap();
        assert_eq!(s, ChannelStrip::default());
        assert_eq!(s.blend, BlendMode::Add);
    }

    #[test]
    fn m0_track_json_still_loads() {
        let t: Track = serde_json::from_str(
            r#"{"id":"01JFG000000000000000TR0001","name":"a",
                "mixer":{"opacity":1.0,"intensity":1.0,"blend":"Add"},
                "fixed_clip":{"clip":"01JFG000000000000000CP0001","graph":"01JFG000000000000000GR0001"}}"#,
        )
        .unwrap();
        assert_eq!(t.kind, TrackKind::Content);
        assert!(t.inserts.is_empty() && t.sends.is_empty() && t.clip_slots.is_empty());
        let p: Vec<_> = t.playable().collect();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, 0);
    }

    fn full_doc() -> MixerDoc {
        let tid = |n: u128| -> TrackId { Id::from_u128(n) };
        let bus: BusId = Id::from_u128(50);
        let mut d = MixerDoc::default();
        let mut c = Track::content(tid(1), "content");
        c.mixer.solo_safe = true;
        c.inserts.push_back(Insert {
            id: Id::from_u128(60),
            name: "blur".into(),
            graph: Id::from_u128(70),
            bypass: true,
            mix: 0.5,
        });
        c.sends.insert(
            bus,
            Send {
                amount: 0.25,
                tap: SendTap::Pre,
                enabled: true,
            },
        );
        c.scope = Some(TrackScope {
            selection: SelectionExpr::Tag("roof".into()),
            invert: true,
            feather_m: 0.5,
            canvas: None,
            stage: ScopeStage::PreInserts,
        });
        c.clip_slots.push_back(ClipSlot::default());
        c.clip_slots.push_back(ClipSlot {
            clip: Some(SlotClip {
                clip: Id::from_u128(80),
                graph: Id::from_u128(81),
                name: "c".into(),
            }),
            has_stop: false,
        });
        c.launch_quantize = Some(Quantize::Beats(BeatDiv::EighthTriplet));
        c.autoplay = Some(1);
        let mut g = Track::content(tid(2), "group");
        g.kind = TrackKind::Group {
            children: imbl::vector![tid(1)],
            folded: true,
        };
        d.tracks.insert(tid(1), c);
        d.tracks.insert(tid(2), g);
        d.track_order.push_back(tid(2));
        let mut b = Bus::new(bus, "fx");
        b.input = BusInputMode::Over;
        d.buses.insert(bus, b);
        d.master.bus_order.push_back(bus);
        d.master.flash.track_mode = TrackFlashMode::FullOnSolo;
        d.master.fade_to_black.time_s = 2.0;
        d.master.meters = false;
        d.session.launch_quantize = Quantize::Bars(2);
        d
    }

    #[test]
    fn full_document_round_trips() {
        let d = full_doc();
        let j = serde_json::to_string(&d).unwrap();
        let back: MixerDoc = serde_json::from_str(&j).unwrap();
        assert_eq!(back, d);
        assert_eq!(d.parent_of(Id::from_u128(1)), Some(Id::from_u128(2)));
        assert_eq!(d.parent_of(Id::from_u128(2)), None);
        let t = &d.tracks[&Id::from_u128(1)];
        let p: Vec<_> = t.playable().map(|(i, c, _)| (i, c.to_u128())).collect();
        assert_eq!(p, vec![(1, 80)]);
    }

    #[test]
    fn owners_have_tagged_json() {
        let j = serde_json::to_value(InsertOwner::Master).unwrap();
        assert_eq!(j, serde_json::json!({"kind": "master"}));
        let t: TrackId = Id::from_u128(1);
        let j = serde_json::to_value(SendOwner::Track(t)).unwrap();
        assert_eq!(j["kind"], "track");
        assert_eq!(
            serde_json::from_value::<SendOwner>(j).unwrap(),
            SendOwner::Track(t)
        );
    }

    #[test]
    fn quantize_grid() {
        assert_eq!(Quantize::None.grid_beats(4, 4), None);
        assert_eq!(Quantize::Bars(2).grid_beats(4, 4), Some(8.0));
        assert_eq!(Quantize::Bars(1).grid_beats(6, 8), Some(3.0));
        assert_eq!(Quantize::Beats(BeatDiv::Eighth).grid_beats(4, 4), Some(0.5));
        assert_eq!(Quantize::Bars(0).grid_beats(4, 4), None);
        assert_eq!(Quantize::Bars(1).grid_beats(0, 4), None);
    }
}
