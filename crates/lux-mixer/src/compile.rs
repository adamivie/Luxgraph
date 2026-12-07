//! Mixer compile (Compiler thread; 05 §4, §21 M1): allocates the strip, send, insert, flash,
//! launch and master slots in the `ParamTable`, resolves scopes, and builds the op list and
//! the routing tables.
//!
//! Problems in the document never fail the compile (spine principle 3): they become
//! [`Diagnostic`]s and the affected strip renders black (or is left out) while the rest mixes.
//!
//! **Frame plan** (05 §4.4): frame 0 is the master accumulator (the output); one accumulator
//! per group nesting level (siblings are sequential, so a level's accumulator is reused); one
//! input accumulator per bus; one scratch frame for content strips with a scope or inserts; one
//! insert scratch frame. Content strips without scope and inserts alias their instance output.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::{BusId, ClipId, IdMap, InsertId, TrackId};
use lux_core::rt::SlotId;
use lux_model::doc::mixer::{
    Bus, ChannelStrip, Insert, LayerOrder, MAX_GROUP_DEPTH, MixerDoc, ScopeStage, Send, Track,
    TrackFlashMode, TrackKind, TrackScope,
};
use lux_model::path::MixerField;
use lux_model::{ParamMetaRt, ParamPath, ParamTableBuilder};
use lux_render::BlendMode;

use crate::program::{
    FrameSlot, MAX_STRIPS, MasterRt, MixOp, MixerProgram, NO_PARENT, PlayRt, ScopeMask, Span, Src,
    StripKind, StripRt, StripValues,
};
use crate::routing::{InsertRt, RoutingTables, SendRt, SendTap};
use crate::scope::{ScopeError, StageScopes};

/// Default dezipper time of continuous strip params (opacity, intensity, grand master, send
/// amounts, insert dry/wet), in ms (05 §7.1 uses the same 10 ms default for faders).
pub const FADER_SMOOTHING_MS: f32 = 10.0;

/// Diagnostic codes emitted by [`compile_mixer`] (05 §21.3 namespace).
pub mod codes {
    /// A track id appears more than once in the track tree (invariant M1); later copies
    /// ignored.
    pub const TRACK_ORDER_DUPLICATE: &str = "W05-TRACK-ORDER-DUP";
    /// `track_order` or a group names a track that does not exist; ignored.
    pub const TRACK_ORDER_UNKNOWN: &str = "W05-TRACK-ORDER-UNKNOWN";
    /// A track is missing from the track tree (invariant M1); it is mixed on top.
    pub const TRACK_ORDER_MISSING: &str = "W05-TRACK-ORDER-MISSING";
    /// The track kind is not supported in this milestone; the track is skipped.
    pub const TRACK_KIND_UNSUPPORTED: &str = "W05-TRACK-KIND";
    /// The track has no clip; it contributes nothing.
    pub const TRACK_EMPTY: &str = "I05-TRACK-EMPTY";
    /// A clip's graph instance is unavailable (graph failed to compile); renders black.
    pub const TRACK_NO_INSTANCE: &str = "W05-TRACK-NO-INSTANCE";
    /// A mixer param could not be registered; the strip (or master level) is not mixed.
    pub const PARAM: &str = "E05-PARAM";
    /// More strips than the mixer supports; the excess tracks are skipped.
    pub const TOO_MANY_STRIPS: &str = "E05-TOO-MANY-STRIPS";
    /// Group nesting deeper than 8 (invariant M2); the deeper tracks are skipped.
    pub const GROUP_DEPTH: &str = "E05-GROUP-DEPTH";
    /// A send targets a bus that does not exist; ignored.
    pub const SEND_UNKNOWN_BUS: &str = "W05-SEND-UNKNOWN";
    /// A bus sends to itself or to an earlier bus (invariant M6); ignored.
    pub const SEND_CYCLE: &str = "E05-SEND-CYCLE";
    /// `bus_order` names an unknown bus, lists one twice, or misses one (appended).
    pub const BUS_ORDER: &str = "W05-BUS-ORDER";
    /// An insert's effect instance is unavailable; the insert passes its input through.
    pub const INSERT_NO_INSTANCE: &str = "W05-INSERT-NO-INSTANCE";
    /// A scope selects no pixel; the strip contributes nothing.
    pub const SCOPE_EMPTY: &str = "W05-SCOPE-EMPTY";
    /// A scope could not be resolved; the strip contributes nothing (a scope never leaks).
    pub const SCOPE_UNRESOLVED: &str = "E05-SCOPE";
    /// `autoplay` names a slot without a clip; the track starts stopped.
    pub const AUTOPLAY: &str = "W05-AUTOPLAY";
}

/// Graph instances the mixer plays, by owner (indices into `CompiledShow.instances`).
pub trait InstanceLookup {
    /// Instance of clip `clip` on `track` (`GraphOwner::Clip { track, clip, voice: 0 }`).
    fn clip(&self, track: TrackId, clip: ClipId) -> Option<u32>;
    /// Instance of insert `insert` (`GraphOwner::Insert { insert }`).
    fn insert(&self, insert: InsertId) -> Option<u32>;
}

/// Inputs of [`compile_mixer_with`] besides the document.
#[derive(Clone, Copy)]
pub struct MixerCompileCx<'a> {
    /// Graph instances.
    pub instances: &'a dyn InstanceLookup,
    /// Scope resolution (`None`: scoped strips contribute nothing, with a diagnostic).
    pub scopes: Option<&'a dyn StageScopes>,
    /// Stage pixel count, when known: scope masks of another length are rejected (the strip
    /// is silent) instead of reaching the executor.
    pub pixels: Option<usize>,
}

impl std::fmt::Debug for MixerCompileCx<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MixerCompileCx")
            .field("scopes", &self.scopes.is_some())
            .field("pixels", &self.pixels)
            .finish_non_exhaustive()
    }
}

/// Result of compiling the mixer.
#[derive(Debug)]
pub struct MixerCompileOutput {
    /// Program (always structurally valid, see [`MixerProgram::validate`]).
    pub program: MixerProgram,
    /// Diagnostics (e.g. track without a graph).
    pub diagnostics: Vec<Diagnostic>,
}

/// M0 adapter: `instance_of(track)` is the instance of the track's fixed clip.
struct ByTrack<'a> {
    doc: &'a MixerDoc,
    instance_of: &'a dyn Fn(TrackId) -> Option<u32>,
}

impl InstanceLookup for ByTrack<'_> {
    fn clip(&self, track: TrackId, clip: ClipId) -> Option<u32> {
        let t = self.doc.tracks.get(&track)?;
        let (_, fixed, _) = t.playable().next()?;
        (t.clip_slots.is_empty() && fixed == clip)
            .then(|| (self.instance_of)(track))
            .flatten()
    }

    fn insert(&self, _insert: InsertId) -> Option<u32> {
        None
    }
}

/// Compiles the mixer document with the M0 instance callback: `instance_of(track)` returns the
/// index in `CompiledShow.instances` of the track's fixed-clip graph instance (compiled before
/// the mixer), or `None` if it failed to compile. Clip slots, inserts and scopes need
/// [`compile_mixer_with`]; here they render black / pass through / silence the strip, each
/// with a diagnostic.
pub fn compile_mixer(
    doc: &MixerDoc,
    params: &mut ParamTableBuilder,
    instance_of: &dyn Fn(TrackId) -> Option<u32>,
) -> MixerCompileOutput {
    let lookup = ByTrack { doc, instance_of };
    compile_mixer_with(
        doc,
        params,
        MixerCompileCx {
            instances: &lookup,
            scopes: None,
            pixels: None,
        },
    )
}

/// Compiles the mixer document (05 §4.3). Registers every live mixer path in `params` (see
/// `lux_model::doc::mixer` for the list).
pub fn compile_mixer_with(
    doc: &MixerDoc,
    params: &mut ParamTableBuilder,
    cx: MixerCompileCx<'_>,
) -> MixerCompileOutput {
    let mut c = Compiler::new(doc, params, cx);
    c.run();
    c.finish()
}

fn track_target(t: TrackId) -> String {
    format!("/tracks/{t}")
}

fn bus_target(b: BusId) -> String {
    format!("/buses/{b}")
}

fn scalar(v: f32) -> [f32; 4] {
    [v, 0.0, 0.0, 0.0]
}

fn flag(b: bool) -> [f32; 4] {
    scalar(f32::from(u8::from(b)))
}

/// Clamps document strip values the same way the slot metadata does, so `StripRt::doc` equals
/// the slots' initial doc values.
fn doc_values(m: &ChannelStrip, max_i: f32) -> StripValues {
    let c = |x: f32, max: f32| if x.is_nan() { 0.0 } else { x.clamp(0.0, max) };
    StripValues {
        opacity: c(m.opacity, 1.0),
        intensity: c(m.intensity, max_i),
        blend: m.blend,
        mute: m.mute,
        solo: m.solo,
        flash: false,
    }
}

fn unit(x: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) }
}

/// Where a strip's live paths live.
#[derive(Copy, Clone)]
enum Owner {
    Track(TrackId),
    Bus(BusId),
}

impl Owner {
    fn prefix(self) -> String {
        match self {
            Self::Track(t) => format!("/tracks/{t}"),
            Self::Bus(b) => format!("/buses/{b}"),
        }
    }

    fn target(self) -> String {
        self.prefix()
    }
}

/// Slots of one strip.
struct StripSlots {
    opacity: SlotId,
    intensity: SlotId,
    blend: SlotId,
    mute: SlotId,
    solo: SlotId,
    flash: Option<SlotId>,
}

/// A send waiting for its bus strip index.
struct PendingSend {
    bus_pos: usize,
    send: SendRt,
}

/// A strip under construction (`parent` and sends patched after the tree is laid out).
struct Pending {
    strip: StripRt,
    sends: Vec<PendingSend>,
}

struct Compiler<'d, 'p, 'c> {
    doc: &'d MixerDoc,
    params: &'p mut ParamTableBuilder,
    cx: MixerCompileCx<'c>,
    diagnostics: Vec<Diagnostic>,
    strips: Vec<Pending>,
    ops: Vec<MixOp>,
    inserts: Vec<InsertRt>,
    scopes: Vec<ScopeMask>,
    scope_keys: Vec<(TrackScope, u16)>,
    frames: u16,
    depth_acc: Vec<FrameSlot>,
    scratch: Option<FrameSlot>,
    tmp: Option<FrameSlot>,
    /// Buses in processing order with their input accumulators.
    buses: Vec<(BusId, FrameSlot)>,
    bus_pos: HashMap<BusId, usize>,
    seen: HashSet<TrackId>,
    /// Track flash silences non-flashed strips.
    flash_solo: bool,
    /// Master epilogue settings (set by `emit_master`).
    master: Option<MasterRt>,
}

const MASTER_ACC: FrameSlot = FrameSlot(0);

impl<'d, 'p, 'c> Compiler<'d, 'p, 'c> {
    fn new(doc: &'d MixerDoc, params: &'p mut ParamTableBuilder, cx: MixerCompileCx<'c>) -> Self {
        Self {
            doc,
            params,
            cx,
            diagnostics: Vec::new(),
            strips: Vec::with_capacity(doc.tracks.len() + doc.buses.len() + 1),
            ops: Vec::with_capacity(4 * doc.tracks.len() + 4),
            inserts: Vec::new(),
            scopes: Vec::new(),
            scope_keys: Vec::new(),
            frames: 1,
            depth_acc: Vec::new(),
            scratch: None,
            tmp: None,
            buses: Vec::new(),
            bus_pos: HashMap::new(),
            seen: HashSet::new(),
            flash_solo: doc.master.flash.track_mode == TrackFlashMode::FullOnSolo,
            master: None,
        }
    }

    fn alloc_frame(&mut self) -> FrameSlot {
        let f = FrameSlot(self.frames);
        self.frames = self.frames.saturating_add(1);
        f
    }

    fn scratch(&mut self) -> FrameSlot {
        match self.scratch {
            Some(f) => f,
            None => {
                let f = self.alloc_frame();
                self.scratch = Some(f);
                f
            }
        }
    }

    fn tmp(&mut self) -> FrameSlot {
        match self.tmp {
            Some(f) => f,
            None => {
                let f = self.alloc_frame();
                self.tmp = Some(f);
                f
            }
        }
    }

    /// Accumulator of a group at nesting level `depth` (1 = top level).
    fn depth_acc(&mut self, depth: usize) -> FrameSlot {
        while self.depth_acc.len() < depth {
            let f = self.alloc_frame();
            self.depth_acc.push(f);
        }
        self.depth_acc[depth - 1]
    }

    fn param(&mut self, path: &str, meta: ParamMetaRt, v: [f32; 4]) -> Result<SlotId, String> {
        let p = ParamPath::new(path).map_err(|e| e.to_string())?;
        self.params.insert(p, meta, v).map_err(|e| e.to_string())
    }

    fn register_strip(
        &mut self,
        owner: Owner,
        doc: StripValues,
        with_flash: bool,
    ) -> Result<StripSlots, String> {
        let pre = owner.prefix();
        let field = |f: &str| format!("{pre}/mixer/{f}");
        let (opacity, intensity, blend, mute) = match owner {
            Owner::Track(t) => {
                let p = |f| ParamPath::track_mixer(t, f);
                let ins = |s: &mut Self, f, meta, v| {
                    s.params.insert(p(f), meta, v).map_err(|e| e.to_string())
                };
                (
                    ins(
                        self,
                        MixerField::Opacity,
                        ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
                        scalar(doc.opacity),
                    )?,
                    ins(
                        self,
                        MixerField::Intensity,
                        ParamMetaRt::scalar(0.0, 4.0, FADER_SMOOTHING_MS),
                        scalar(doc.intensity),
                    )?,
                    ins(
                        self,
                        MixerField::Blend,
                        blend_meta(),
                        scalar(f32::from(doc.blend.index())),
                    )?,
                    ins(
                        self,
                        MixerField::Mute,
                        ParamMetaRt::boolean(),
                        flag(doc.mute),
                    )?,
                )
            }
            Owner::Bus(_) => (
                self.param(
                    &field("opacity"),
                    ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
                    scalar(doc.opacity),
                )?,
                self.param(
                    &field("intensity"),
                    ParamMetaRt::scalar(0.0, 4.0, FADER_SMOOTHING_MS),
                    scalar(doc.intensity),
                )?,
                self.param(
                    &field("blend"),
                    blend_meta(),
                    scalar(f32::from(doc.blend.index())),
                )?,
                self.param(&field("mute"), ParamMetaRt::boolean(), flag(doc.mute))?,
            ),
        };
        let solo = self.param(&field("solo"), ParamMetaRt::boolean(), flag(doc.solo))?;
        let flash = if with_flash {
            Some(self.param(&format!("{pre}/flash"), ParamMetaRt::boolean(), flag(false))?)
        } else {
            None
        };
        Ok(StripSlots {
            opacity,
            intensity,
            blend,
            mute,
            solo,
            flash,
        })
    }

    fn base_strip(&self, kind: StripKind, slots: &StripSlots, doc: StripValues) -> StripRt {
        StripRt {
            slot_opacity: Some(slots.opacity),
            slot_intensity: Some(slots.intensity),
            slot_blend: Some(slots.blend),
            slot_mute: Some(slots.mute),
            slot_solo: Some(slots.solo),
            slot_flash: slots.flash,
            doc,
            ..StripRt::new(kind)
        }
    }

    fn run(&mut self) {
        self.ops.push(MixOp::Clear { acc: MASTER_ACC });
        self.plan_buses();
        // Bus inputs start empty every frame.
        for i in 0..self.buses.len() {
            let acc = self.buses[i].1;
            self.ops.push(MixOp::Clear { acc });
        }
        for id in self.top_level() {
            self.emit_track(id, 1, MASTER_ACC);
        }
        let track_strips = self.strips.len();
        self.emit_buses();
        self.emit_master();
        self.link(track_strips);
    }

    /// Top-level tracks in compositing order (bottom first), plus tracks missing from the tree.
    fn top_level(&mut self) -> Vec<TrackId> {
        let doc = self.doc;
        let mut listed: HashSet<TrackId> = HashSet::new();
        let mut order: Vec<TrackId> = Vec::with_capacity(doc.track_order.len());
        for id in &doc.track_order {
            if !listed.insert(*id) {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::TRACK_ORDER_DUPLICATE,
                        format!(
                            "track {id} is listed more than once in track_order; using its first position"
                        ),
                    )
                    .with_target(track_target(*id)),
                );
                continue;
            }
            if doc.tracks.contains_key(id) {
                order.push(*id);
            } else {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::TRACK_ORDER_UNKNOWN,
                        format!("track_order names unknown track {id}; ignored"),
                    )
                    .with_target("/track_order"),
                );
            }
        }
        // Everything reachable from the listed tree.
        let mut in_tree: HashSet<TrackId> = HashSet::new();
        let mut stack: Vec<TrackId> = order.clone();
        while let Some(t) = stack.pop() {
            if in_tree.insert(t)
                && let Some(children) = doc.tracks.get(&t).and_then(Track::children)
            {
                stack.extend(children.iter().copied());
            }
        }
        // Invariant M1: every track appears in the tree. Keep the light on rather than
        // silently dropping content: missing tracks go on top, in id order.
        for id in doc.tracks.keys() {
            if !in_tree.contains(id) && doc.parent_of(*id).is_none() {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::TRACK_ORDER_MISSING,
                        format!("track {id} is missing from track_order; mixing it on top"),
                    )
                    .with_target(track_target(*id)),
                );
                order.push(*id);
            }
        }
        if doc.master.layer_order == LayerOrder::FirstIsTop {
            order.reverse();
        }
        order
    }

    fn children_in_order(&self, children: &imbl::Vector<TrackId>) -> Vec<TrackId> {
        let mut v: Vec<TrackId> = children.iter().copied().collect();
        if self.doc.master.layer_order == LayerOrder::FirstIsTop {
            v.reverse();
        }
        v
    }

    fn room_for_strip(&mut self, target: String, what: &str) -> bool {
        // Leave room for the buses and the master.
        if self.strips.len() + self.doc.buses.len() + 1 >= MAX_STRIPS {
            self.diagnostics.push(
                Diagnostic::error(
                    codes::TOO_MANY_STRIPS,
                    format!("more than {MAX_STRIPS} strips; {what} is not mixed"),
                )
                .with_target(target),
            );
            false
        } else {
            true
        }
    }

    /// Emits track `id` (and its subtree) compositing into `dst`. Returns its strip index.
    fn emit_track(&mut self, id: TrackId, depth: usize, dst: FrameSlot) -> Option<u16> {
        let doc = self.doc;
        let Some(track) = doc.tracks.get(&id) else {
            self.diagnostics.push(
                Diagnostic::warning(
                    codes::TRACK_ORDER_UNKNOWN,
                    format!("a group names unknown track {id}; ignored"),
                )
                .with_target(track_target(id)),
            );
            return None;
        };
        if !self.seen.insert(id) {
            self.diagnostics.push(
                Diagnostic::warning(
                    codes::TRACK_ORDER_DUPLICATE,
                    format!(
                        "track {id} appears more than once in the track tree; using its first position"
                    ),
                )
                .with_target(track_target(id)),
            );
            return None;
        }
        if depth > MAX_GROUP_DEPTH {
            self.diagnostics.push(
                Diagnostic::error(
                    codes::GROUP_DEPTH,
                    format!(
                        "track {id} is nested deeper than {MAX_GROUP_DEPTH} groups; it is not mixed"
                    ),
                )
                .with_target(track_target(id)),
            );
            return None;
        }
        if !self.room_for_strip(track_target(id), &format!("track {id}")) {
            return None;
        }
        match &track.kind {
            TrackKind::Content => self.emit_content(track, dst),
            TrackKind::Group { children, .. } => {
                let children = self.children_in_order(children);
                self.emit_group(track, &children, depth, dst)
            }
            #[allow(unreachable_patterns, reason = "TrackKind is non_exhaustive")]
            _ => {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::TRACK_KIND_UNSUPPORTED,
                        format!(
                            "track {id}: this track kind is not mixed in this version; skipped"
                        ),
                    )
                    .with_target(track_target(id)),
                );
                None
            }
        }
    }

    fn register_or_report(
        &mut self,
        owner: Owner,
        doc: StripValues,
        with_flash: bool,
    ) -> Option<StripSlots> {
        match self.register_strip(owner, doc, with_flash) {
            Ok(s) => Some(s),
            Err(e) => {
                let what = match owner {
                    Owner::Track(t) => format!("track {t}"),
                    Owner::Bus(b) => format!("bus {b}"),
                };
                self.diagnostics.push(
                    Diagnostic::error(codes::PARAM, format!("{what} is not mixed: {e}"))
                        .with_target(owner.target()),
                );
                None
            }
        }
    }

    fn play_rt(&mut self, track: &Track) -> Option<PlayRt> {
        let id = track.id;
        let slots_len = if track.clip_slots.is_empty() {
            usize::from(track.fixed_clip.is_some())
        } else {
            track.clip_slots.len()
        };
        let mut instances = vec![None; slots_len];
        let mut has_clip = vec![false; slots_len];
        let mut has_stop = vec![true; slots_len];
        for (i, s) in track.clip_slots.iter().enumerate() {
            has_stop[i] = s.has_stop;
        }
        for (slot, clip, graph) in track.playable() {
            let i = slot as usize;
            has_clip[i] = true;
            let inst = self.cx.instances.clip(id, clip);
            if inst.is_none() {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::TRACK_NO_INSTANCE,
                        format!(
                            "track {id}: graph {graph} of clip {clip} is unavailable; the clip renders black"
                        ),
                    )
                    .with_target(track_target(id))
                    .with_related(format!("/graphs/{graph}")),
                );
            }
            instances[i] = inst;
        }
        if slots_len == 0 || !has_clip.iter().any(|c| *c) {
            self.diagnostics.push(
                Diagnostic::info(codes::TRACK_EMPTY, format!("track {id} has no clip"))
                    .with_target(track_target(id)),
            );
        }
        // Default: the M0 fixed clip plays from load; clip slots play `autoplay`.
        let default_value: u16 = if track.clip_slots.is_empty() {
            u16::from(track.fixed_clip.is_some())
        } else {
            match track.autoplay {
                None => 0,
                Some(a) if has_clip.get(a as usize).copied().unwrap_or(false) => {
                    u16::try_from(a + 1).unwrap_or(0)
                }
                Some(a) => {
                    self.diagnostics.push(
                        Diagnostic::warning(
                            codes::AUTOPLAY,
                            format!("track {id}: autoplay slot {a} holds no clip; the track starts stopped"),
                        )
                        .with_target(track_target(id)),
                    );
                    0
                }
            }
        };
        // The launch slot exists only for real clip slots (an M0 fixed clip always plays).
        let slot_launch = if track.clip_slots.is_empty() {
            None
        } else {
            let n = u16::try_from(slots_len + 1).unwrap_or(u16::MAX);
            match self.param(
                &format!("/tracks/{id}/session/slot"),
                ParamMetaRt::enumeration(n),
                scalar(f32::from(default_value)),
            ) {
                Ok(s) => Some(s),
                Err(e) => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            codes::PARAM,
                            format!("track {id}: clips cannot be launched live: {e}"),
                        )
                        .with_target(track_target(id)),
                    );
                    None
                }
            }
        };
        Some(PlayRt {
            slot_launch,
            instances: instances.into_boxed_slice(),
            has_stop: has_stop.into_boxed_slice(),
            has_clip: has_clip.into_boxed_slice(),
            default_value,
            quantize: track
                .launch_quantize
                .unwrap_or(self.doc.session.launch_quantize),
        })
    }

    /// Resolves (and dedups) a scope; `Err(())` = the strip must stay silent.
    fn scope_index(&mut self, owner: TrackId, scope: &TrackScope) -> Result<u16, ()> {
        let mut key = scope.clone();
        key.canvas = None;
        key.stage = ScopeStage::PostInserts;
        if !key.feather_m.is_finite() || key.feather_m < 0.0 {
            key.feather_m = 0.0;
        }
        if let Some((_, i)) = self.scope_keys.iter().find(|(k, _)| *k == key) {
            return Ok(*i);
        }
        let Some(resolver) = self.cx.scopes else {
            self.diagnostics.push(
                Diagnostic::error(
                    codes::SCOPE_UNRESOLVED,
                    format!("track {owner}: scopes cannot be resolved here; the track is silent"),
                )
                .with_target(track_target(owner)),
            );
            return Err(());
        };
        let mask = resolver.mask(&key).and_then(|w| match self.cx.pixels {
            Some(want) if w.len() != want => Err(ScopeError::Length {
                got: w.len(),
                want,
            }),
            _ => Ok(w),
        });
        match mask {
            Ok(weights) => {
                if weights.iter().all(|w| *w <= 0.0) {
                    self.diagnostics.push(
                        Diagnostic::warning(
                            codes::SCOPE_EMPTY,
                            format!("track {owner}: the scope selects no pixel; the track contributes nothing"),
                        )
                        .with_target(track_target(owner)),
                    );
                    return Err(());
                }
                let i = u16::try_from(self.scopes.len()).map_err(|_| ())?;
                self.scopes.push(ScopeMask { weights });
                self.scope_keys.push((key, i));
                Ok(i)
            }
            Err(e) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        codes::SCOPE_UNRESOLVED,
                        format!(
                            "track {owner}: the scope cannot be resolved ({e}); the track is silent"
                        ),
                    )
                    .with_target(track_target(owner)),
                );
                Err(())
            }
        }
    }

    fn compile_inserts(
        &mut self,
        prefix: &str,
        chain: &imbl::Vector<Insert>,
        target: &str,
    ) -> Span {
        let start = u32::try_from(self.inserts.len()).unwrap_or(u32::MAX);
        for ins in chain {
            let instance = self.cx.instances.insert(ins.id);
            if instance.is_none() {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::INSERT_NO_INSTANCE,
                        format!(
                            "insert {} ({:?}): effect graph {} is unavailable; it passes its input through",
                            ins.id, ins.name.as_str(), ins.graph
                        ),
                    )
                    .with_target(target.to_owned())
                    .with_related(format!("/graphs/{}", ins.graph)),
                );
            }
            let base = format!("{prefix}/inserts/{}", ins.id);
            let bypass = self.param(
                &format!("{base}/bypass"),
                ParamMetaRt::boolean(),
                flag(ins.bypass),
            );
            let mix = self.param(
                &format!("{base}/mix"),
                ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
                scalar(unit(ins.mix)),
            );
            let (slot_bypass, slot_mix) = match (bypass, mix) {
                (Ok(b), Ok(m)) => (Some(b), Some(m)),
                (b, m) => {
                    let e = b.err().or(m.err()).unwrap_or_default();
                    self.diagnostics.push(
                        Diagnostic::error(
                            codes::PARAM,
                            format!("insert {}: live bypass/mix unavailable ({e}); document values apply", ins.id),
                        )
                        .with_target(target.to_owned()),
                    );
                    (None, None)
                }
            };
            self.inserts.push(InsertRt {
                insert: ins.id,
                instance,
                slot_bypass,
                slot_mix,
                doc_bypass: ins.bypass,
                doc_mix: unit(ins.mix),
            });
        }
        let len = u32::try_from(self.inserts.len()).unwrap_or(u32::MAX) - start;
        Span { start, len }
    }

    /// Sends of a strip; `from_bus` is the position of the sending bus (M6).
    fn compile_sends(
        &mut self,
        prefix: &str,
        sends: &IdMap<BusId, Send>,
        from_bus: Option<usize>,
        target: &str,
    ) -> Vec<PendingSend> {
        let mut out = Vec::new();
        for (bus, s) in sends {
            if !s.enabled {
                continue;
            }
            let Some(&pos) = self.bus_pos.get(bus) else {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::SEND_UNKNOWN_BUS,
                        format!("send to unknown bus {bus}; ignored"),
                    )
                    .with_target(target.to_owned()),
                );
                continue;
            };
            if from_bus.is_some_and(|f| pos <= f) {
                self.diagnostics.push(
                    Diagnostic::error(
                        codes::SEND_CYCLE,
                        format!(
                            "bus send to {bus} does not go to a later bus in bus_order; ignored"
                        ),
                    )
                    .with_target(target.to_owned()),
                );
                continue;
            }
            let slot = match self.param(
                &format!("{prefix}/mixer/send/{bus}"),
                ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
                scalar(unit(s.amount)),
            ) {
                Ok(s) => Some(s),
                Err(e) => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            codes::PARAM,
                            format!("send to {bus}: live amount unavailable ({e}); the document amount applies"),
                        )
                        .with_target(target.to_owned()),
                    );
                    None
                }
            };
            let accum = self.doc.buses.get(bus).map(|b| b.input).unwrap_or_default();
            out.push(PendingSend {
                bus_pos: pos,
                send: SendRt {
                    bus: 0,
                    frame: self.buses[pos].1,
                    slot_amount: slot,
                    doc_amount: unit(s.amount),
                    tap: s.tap,
                    accum,
                },
            });
        }
        out
    }

    /// Scope + inserts ops on `io` in the strip's stage order.
    fn emit_processing(
        &mut self,
        idx: u16,
        io: FrameSlot,
        scope: Option<u16>,
        stage: ScopeStage,
        inserts: Span,
    ) {
        let scope_op = scope.map(|s| MixOp::Scope {
            strip: idx,
            io,
            scope: s,
        });
        let inserts_op = (inserts.len > 0).then(|| {
            let tmp = self.tmp();
            MixOp::Inserts {
                strip: idx,
                io,
                tmp,
            }
        });
        let (first, second) = match stage {
            ScopeStage::PreInserts => (scope_op, inserts_op),
            ScopeStage::PostInserts => (inserts_op, scope_op),
        };
        self.ops.extend(first);
        self.ops.extend(second);
    }

    fn push_strip(&mut self, strip: StripRt, sends: Vec<PendingSend>) -> u16 {
        let idx = u16::try_from(self.strips.len()).unwrap_or(u16::MAX);
        self.strips.push(Pending { strip, sends });
        idx
    }

    fn emit_content(&mut self, track: &Track, dst: FrameSlot) -> Option<u16> {
        let id = track.id;
        let owner = Owner::Track(id);
        let doc_v = doc_values(&track.mixer, 4.0);
        let slots = self.register_or_report(owner, doc_v, true)?;
        let play = self.play_rt(track);
        let prefix = owner.prefix();
        let target = track_target(id);
        let inserts = self.compile_inserts(&prefix, &track.inserts, &target);
        let sends = self.compile_sends(&prefix, &track.sends, None, &target);
        let (scope, silent) = match &track.scope {
            None => (None, false),
            Some(s) => match self.scope_index(id, s) {
                Ok(i) => (Some(i), false),
                Err(()) => (None, true),
            },
        };
        let mut strip = self.base_strip(StripKind::Content, &slots, doc_v);
        strip.track = Some(id);
        strip.play = play;
        strip.evaluate_when_muted = track.mixer.evaluate_when_muted;
        strip.inserts = inserts;
        strip.scope = scope;
        strip.scope_stage = track
            .scope
            .as_ref()
            .map_or(ScopeStage::PostInserts, |s| s.stage);
        let has_pre = sends.iter().any(|s| s.send.tap == SendTap::Pre);
        let idx = self.push_strip(strip, sends);
        if silent {
            return Some(idx);
        }
        let out = if scope.is_some() || inserts.len > 0 {
            Src::Frame(self.scratch())
        } else {
            Src::Live
        };
        self.ops.push(MixOp::EvalTrack { strip: idx, out });
        if let Src::Frame(io) = out {
            self.emit_processing(
                idx,
                io,
                scope,
                self.strips[usize::from(idx)].strip.scope_stage,
                inserts,
            );
        }
        if has_pre {
            self.ops.push(MixOp::SendsPre {
                strip: idx,
                src: out,
            });
        }
        self.ops.push(MixOp::Composite {
            strip: idx,
            src: out,
            dst,
        });
        Some(idx)
    }

    fn emit_group(
        &mut self,
        track: &Track,
        children: &[TrackId],
        depth: usize,
        dst: FrameSlot,
    ) -> Option<u16> {
        let id = track.id;
        let owner = Owner::Track(id);
        let doc_v = doc_values(&track.mixer, 4.0);
        let slots = self.register_or_report(owner, doc_v, true)?;
        let prefix = owner.prefix();
        let target = track_target(id);
        let (scope, silent) = match &track.scope {
            None => (None, false),
            Some(s) => match self.scope_index(id, s) {
                Ok(i) => (Some(i), false),
                Err(()) => (None, true),
            },
        };
        let acc = self.depth_acc(depth);
        let ops_before = self.ops.len();
        self.ops.push(MixOp::Clear { acc });
        let mut kids = Vec::with_capacity(children.len());
        for c in children {
            if let Some(k) = self.emit_track(*c, depth + 1, acc) {
                kids.push(k);
            }
        }
        let inserts = self.compile_inserts(&prefix, &track.inserts, &target);
        let sends = self.compile_sends(&prefix, &track.sends, None, &target);
        let has_pre = sends.iter().any(|s| s.send.tap == SendTap::Pre);
        let mut strip = self.base_strip(StripKind::Group, &slots, doc_v);
        strip.track = Some(id);
        strip.evaluate_when_muted = track.mixer.evaluate_when_muted;
        strip.inserts = inserts;
        strip.scope = scope;
        strip.scope_stage = track
            .scope
            .as_ref()
            .map_or(ScopeStage::PostInserts, |s| s.stage);
        let stage = strip.scope_stage;
        let idx = self.push_strip(strip, sends);
        for k in kids {
            self.strips[usize::from(k)].strip.parent = idx;
        }
        if silent {
            // Children keep their params (live sets stay valid) but nothing is mixed.
            self.ops.truncate(ops_before);
            return Some(idx);
        }
        self.emit_processing(idx, acc, scope, stage, inserts);
        if has_pre {
            self.ops.push(MixOp::SendsPre {
                strip: idx,
                src: Src::Frame(acc),
            });
        }
        self.ops.push(MixOp::Composite {
            strip: idx,
            src: Src::Frame(acc),
            dst,
        });
        Some(idx)
    }

    fn plan_buses(&mut self) {
        let doc = self.doc;
        let mut order: Vec<BusId> = Vec::with_capacity(doc.buses.len());
        let mut seen = HashSet::new();
        for b in &doc.master.bus_order {
            if !doc.buses.contains_key(b) {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::BUS_ORDER,
                        format!("bus_order names unknown bus {b}; ignored"),
                    )
                    .with_target("/master/bus_order"),
                );
            } else if !seen.insert(*b) {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::BUS_ORDER,
                        format!("bus {b} is listed twice in bus_order"),
                    )
                    .with_target("/master/bus_order"),
                );
            } else {
                order.push(*b);
            }
        }
        for b in doc.buses.keys() {
            if !seen.contains(b) {
                self.diagnostics.push(
                    Diagnostic::warning(
                        codes::BUS_ORDER,
                        format!("bus {b} is missing from bus_order; processed last"),
                    )
                    .with_target(bus_target(*b)),
                );
                order.push(*b);
            }
        }
        // Keep room for the master; buses past the strip limit are dropped.
        order.truncate(MAX_STRIPS.saturating_sub(1));
        for (pos, b) in order.into_iter().enumerate() {
            let f = self.alloc_frame();
            self.buses.push((b, f));
            self.bus_pos.insert(b, pos);
        }
    }

    fn emit_buses(&mut self) {
        let doc = self.doc;
        for pos in 0..self.buses.len() {
            let (id, acc) = self.buses[pos];
            let Some(bus) = doc.buses.get(&id) else {
                continue;
            };
            self.emit_bus(bus, pos, acc);
        }
    }

    fn emit_bus(&mut self, bus: &Bus, pos: usize, acc: FrameSlot) {
        let owner = Owner::Bus(bus.id);
        let doc_v = doc_values(&bus.mixer, 4.0);
        let target = bus_target(bus.id);
        let Some(slots) = self.register_or_report(owner, doc_v, false) else {
            // The bus input still exists (sends accumulate into it) but is never mixed.
            let idx = self.push_strip(
                StripRt {
                    bus: Some(bus.id),
                    doc: StripValues {
                        mute: true,
                        ..doc_v
                    },
                    ..StripRt::new(StripKind::Bus)
                },
                Vec::new(),
            );
            let _ = idx;
            return;
        };
        let prefix = owner.prefix();
        let inserts = self.compile_inserts(&prefix, &bus.inserts, &target);
        let sends = self.compile_sends(&prefix, &bus.sends, Some(pos), &target);
        let has_pre = sends.iter().any(|s| s.send.tap == SendTap::Pre);
        let mut strip = self.base_strip(StripKind::Bus, &slots, doc_v);
        strip.bus = Some(bus.id);
        strip.inserts = inserts;
        let idx = self.push_strip(strip, sends);
        if inserts.len > 0 {
            let tmp = self.tmp();
            self.ops.push(MixOp::Inserts {
                strip: idx,
                io: acc,
                tmp,
            });
        }
        if has_pre {
            self.ops.push(MixOp::SendsPre {
                strip: idx,
                src: Src::Frame(acc),
            });
        }
        self.ops.push(MixOp::Composite {
            strip: idx,
            src: Src::Frame(acc),
            dst: MASTER_ACC,
        });
    }

    fn emit_master(&mut self) {
        let doc = self.doc;
        let m = &doc.master;
        let gm = unit(m.intensity);
        let master_slot = match self.params.insert(
            ParamPath::master_intensity(),
            ParamMetaRt::scalar(0.0, 1.0, FADER_SMOOTHING_MS),
            scalar(gm),
        ) {
            Ok(s) => Some(s),
            Err(e) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        codes::PARAM,
                        format!("the grand master is fixed at its document value: {e}"),
                    )
                    .with_target("/master/intensity"),
                );
                None
            }
        };
        let live =
            |s: &mut Self, path: &str| match s.param(path, ParamMetaRt::boolean(), flag(false)) {
                Ok(id) => Some(id),
                Err(e) => {
                    s.diagnostics.push(
                        Diagnostic::error(codes::PARAM, format!("{path} is unavailable: {e}"))
                            .with_target(path.to_owned()),
                    );
                    None
                }
            };
        let slot_flash = live(self, "/master/flash");
        let slot_ftb = live(self, "/master/ftb");
        let inserts = self.compile_inserts("/master", &m.inserts, "/master");
        let strip = StripRt {
            slot_intensity: master_slot,
            slot_flash,
            inserts,
            doc: StripValues {
                opacity: 1.0,
                intensity: gm,
                ..StripValues::NEUTRAL
            },
            ..StripRt::new(StripKind::Master)
        };
        let idx = self.push_strip(strip, Vec::new());
        if inserts.len > 0 {
            let tmp = self.tmp();
            self.ops.push(MixOp::Inserts {
                strip: idx,
                io: MASTER_ACC,
                tmp,
            });
        }
        self.ops.push(MixOp::MasterOut {
            strip: idx,
            acc: MASTER_ACC,
        });
        let ftb = m.fade_to_black.time_s;
        self.master = Some(MasterRt {
            slot_ftb,
            ftb_time_s: if ftb.is_finite() { ftb.max(0.0) } else { 0.0 },
            flash_color: m.flash.master_color.map(|c| {
                if c.is_finite() {
                    c.clamp(0.0, crate::exec::FRAME_MAX)
                } else {
                    0.0
                }
            }),
            flash_level: unit(m.flash.master_level),
            flash_solo: self.flash_solo,
            meters: m.meters,
        });
    }

    /// Patches send targets to bus strip indices (buses are pushed after the tracks).
    fn link(&mut self, track_strips: usize) {
        let bus_strip: Vec<u16> = (0..self.buses.len())
            .map(|p| u16::try_from(track_strips + p).unwrap_or(u16::MAX))
            .collect();
        for p in &mut self.strips {
            for s in &mut p.sends {
                s.send.bus = bus_strip.get(s.bus_pos).copied().unwrap_or(u16::MAX);
            }
        }
    }

    fn finish(mut self) -> MixerCompileOutput {
        let n = self.strips.len();
        let mut sends: Vec<SendRt> = Vec::new();
        let mut strips: Vec<StripRt> = Vec::with_capacity(n);
        for p in self.strips.drain(..) {
            let mut s = p.strip;
            let start = u32::try_from(sends.len()).unwrap_or(u32::MAX);
            sends.extend(p.sends.into_iter().map(|ps| ps.send));
            s.sends = Span {
                start,
                len: u32::try_from(sends.len()).unwrap_or(u32::MAX) - start,
            };
            strips.push(s);
        }
        let mut routing = RoutingTables::for_strips(n);
        for (i, s) in strips.iter().enumerate() {
            routing.parent[i] = s.parent;
            routing.scope[i] = s.scope.unwrap_or(u16::MAX);
            let Ok(iu) = u16::try_from(i) else { continue };
            match s.kind {
                StripKind::Bus => routing.is_bus.set(iu),
                StripKind::Master => routing.is_master.set(iu),
                _ => {}
            }
            if s.kind != StripKind::Master && self.doc_solo_safe(s) {
                routing.solo_safe.set(iu);
            }
            for send in &sends[s.sends.range()] {
                routing.send_targets[i].set(send.bus);
            }
            // Ancestors: walk the parent chain (depth ≤ 8).
            let mut p = s.parent;
            let mut guard = 0;
            while p != NO_PARENT && guard <= MAX_GROUP_DEPTH {
                routing.ancestors[i].set(p);
                p = strips.get(usize::from(p)).map_or(NO_PARENT, |s| s.parent);
                guard += 1;
            }
        }
        for i in 0..n {
            let anc = routing.ancestors[i];
            let Ok(iu) = u16::try_from(i) else { continue };
            for a in crate::program::strips_in(&anc, n) {
                routing.descendants[usize::from(a)].set(iu);
            }
        }
        routing.sends = sends.into_boxed_slice();
        routing.inserts = std::mem::take(&mut self.inserts).into_boxed_slice();
        routing.scopes = std::mem::take(&mut self.scopes).into_boxed_slice();
        let program = MixerProgram {
            strips: strips.into_boxed_slice(),
            ops: std::mem::take(&mut self.ops).into_boxed_slice(),
            frames: self.frames,
            out: MASTER_ACC,
            routing,
            master: self.master.take().unwrap_or_default(),
        };
        debug_assert_eq!(
            program.validate(),
            Ok(()),
            "mixer compiler produced an invalid program"
        );
        MixerCompileOutput {
            program,
            diagnostics: self.diagnostics,
        }
    }

    fn doc_solo_safe(&self, s: &StripRt) -> bool {
        let strip = match (s.track, s.bus) {
            (Some(t), _) => self.doc.tracks.get(&t).map(|t| &t.mixer),
            (None, Some(b)) => self.doc.buses.get(&b).map(|b| &b.mixer),
            _ => None,
        };
        strip.is_some_and(|m| m.solo_safe)
    }
}

fn blend_meta() -> ParamMetaRt {
    ParamMetaRt::enumeration(u16::try_from(BlendMode::ALL.len()).unwrap_or(u16::MAX))
}
