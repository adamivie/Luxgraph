//! Compiled mixer program (05 §4.3).
//!
//! The program is a linear op list over a small set of mixer-owned frames, in the deterministic
//! evaluation order of 05 §4.1: the track tree depth-first, post-order, in layer order (groups
//! composite their children into a group accumulator), then the return buses in
//! `master.bus_order`, then the master chain. Per strip the ops are, in order and only when
//! needed:
//!
//! ```text
//! EvalTrack { strip, out }            // content strips: the playing clip's frame
//! Scope / Inserts                     // in scope_stage order; on a mixer-owned frame
//! SendsPre { strip, src }             // pre-fader sends into bus inputs
//! Composite { strip, src, dst }       // gain + post sends + blend + meter, fused
//! ```
//!
//! and the program always ends with `[Inserts { master }] MasterOut { strip: master, acc: out }`.
//!
//! **Source lifetime rule.** `EvalTrack { out: Src::Live }` borrows the graph instance's
//! output directly (05 §4.4 zero-copy aliasing). That source is valid only for the ops of the
//! same strip that immediately follow (`SendsPre`, `Composite`); a strip with a scope or inserts
//! evaluates into a mixer-owned scratch frame instead (exported slots are never mutated).
//! [`MixerProgram::validate`] checks this and every frame/strip/table index; the executor
//! tolerates violations anyway (it skips the op).

use std::ops::Range;
use std::sync::Arc;

use lux_core::id::{BusId, TrackId};
use lux_core::rt::{SlotId, SlotState};
use lux_model::doc::mixer::{Quantize, ScopeStage};
use lux_render::BlendMode;

use crate::routing::RoutingTables;
use crate::solo::StripBits;

/// Largest number of strips a program may hold (05 §4.2 `MAX_STRIPS`).
pub const MAX_STRIPS: usize = 512;

/// "No parent" in [`StripRt::parent`] (top-level strips and buses blend into the master
/// accumulator; the master itself has none).
pub const NO_PARENT: u16 = u16::MAX;

/// Index into the mixer's frame plan: an accumulator/scratch buffer owned by the mixer.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FrameSlot(pub u16);

impl FrameSlot {
    /// As an index into the mixer's frames.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Source frame of a strip op.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Src {
    /// The strip's playing instance output, borrowed (zero-copy; see the module docs).
    Live,
    /// A mixer-owned frame.
    Frame(FrameSlot),
}

/// Kind of strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StripKind {
    /// Content track.
    Content,
    /// Group track (its source is its accumulator).
    Group,
    /// Return bus (its source is its input accumulator).
    Bus,
    /// Master.
    Master,
}

/// Values of a channel strip for one frame (05 §3.1 live fields).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StripValues {
    /// Opacity `[0, 1]`: scales colour and α.
    pub opacity: f32,
    /// Intensity `[0, 4]` (master: `[0, 1]`): scales colour only.
    pub intensity: f32,
    /// Blend into the parent.
    pub blend: BlendMode,
    /// Muted strips are neither evaluated nor composited.
    pub mute: bool,
    /// Soloed (solo-in-place, 05 §4.2).
    pub solo: bool,
    /// Track flash held (05 §16.4; master: master flash).
    pub flash: bool,
}

impl StripValues {
    /// Neutral strip: opacity 1, intensity 1, Add, no mute/solo/flash (05
    /// `ChannelStrip::default`).
    pub const NEUTRAL: Self = Self {
        opacity: 1.0,
        intensity: 1.0,
        blend: BlendMode::Add,
        mute: false,
        solo: false,
        flash: false,
    };
}

impl Default for StripValues {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// A contiguous range of a routing table (`start..start + len`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    /// First index.
    pub start: u32,
    /// Length.
    pub len: u32,
}

impl Span {
    /// As a `usize` range.
    #[inline]
    #[must_use]
    pub fn range(self) -> Range<usize> {
        let s = self.start as usize;
        s..s.saturating_add(self.len as usize)
    }
}

/// Clip playback of a content strip (05-14: simple clip slots).
///
/// The live enum slot `/tracks/{t}/session/slot` holds the *requested* slot + 1 (0 = stop).
/// When it changes, the executor launches the request on the quantize grid ([`Quantize::None`]
/// = immediately, Cut transition): it becomes the *playing* slot at the next grid line of the
/// transport beat. Empty slots stop the track if they have a stop button and are ignored
/// otherwise.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayRt {
    /// Launch slot (`None`: the document default always plays).
    pub slot_launch: Option<SlotId>,
    /// Graph instance per clip slot (`None`: empty slot or its graph failed to compile).
    pub instances: Box<[Option<u32>]>,
    /// Whether an empty slot stops the track when launched, per slot.
    pub has_stop: Box<[bool]>,
    /// Whether slot `i` holds a clip (an instance may still be missing).
    pub has_clip: Box<[bool]>,
    /// Encoded slot playing at load (slot + 1, 0 = stopped).
    pub default_value: u16,
    /// Launch quantize.
    pub quantize: Quantize,
}

impl PlayRt {
    /// Instance of encoded value `v` (slot + 1), if it plays something.
    #[must_use]
    pub fn instance(&self, v: u16) -> Option<u32> {
        let i = usize::from(v.checked_sub(1)?);
        self.instances.get(i).copied().flatten()
    }

    /// Normalises a raw requested value: out of range → `None` (ignored); an empty slot →
    /// stop (0) if it has a stop button, else `None`.
    #[must_use]
    pub fn normalize(&self, raw: u16) -> Option<u16> {
        if raw == 0 {
            return Some(0);
        }
        let i = usize::from(raw - 1);
        match (self.has_clip.get(i), self.has_stop.get(i)) {
            (Some(true), _) => Some(raw),
            (Some(false), Some(true)) => Some(0),
            _ => None,
        }
    }
}

/// Runtime info of one strip; all live values are read from 01 slots (errata E6).
#[derive(Clone, Debug, PartialEq)]
pub struct StripRt {
    /// Kind.
    pub kind: StripKind,
    /// Track (content and group strips).
    pub track: Option<TrackId>,
    /// Bus (bus strips).
    pub bus: Option<BusId>,
    /// `/…/mixer/opacity` (None: master).
    pub slot_opacity: Option<SlotId>,
    /// `/…/mixer/intensity` (master: `/master/intensity`).
    pub slot_intensity: Option<SlotId>,
    /// `/…/mixer/blend` (enum index of `BlendMode`; None: master).
    pub slot_blend: Option<SlotId>,
    /// `/…/mixer/mute` (None: master).
    pub slot_mute: Option<SlotId>,
    /// `/…/mixer/solo` (None: master).
    pub slot_solo: Option<SlotId>,
    /// `/tracks/{t}/flash` (master: `/master/flash`; None: buses).
    pub slot_flash: Option<SlotId>,
    /// Clip playback (content strips).
    pub play: Option<PlayRt>,
    /// Parent strip index ([`NO_PARENT`]: master accumulator).
    pub parent: u16,
    /// Keep evaluating while inaudible.
    pub evaluate_when_muted: bool,
    /// Sends in `RoutingTables::sends`.
    pub sends: Span,
    /// Inserts in `RoutingTables::inserts`.
    pub inserts: Span,
    /// Scope mask index in `RoutingTables::scopes`.
    pub scope: Option<u16>,
    /// Where the scope applies.
    pub scope_stage: ScopeStage,
    /// Compile-time document values; used for fields without a slot (and if a slot id is
    /// ever out of range, which the swap protocol rules out).
    pub doc: StripValues,
}

impl StripRt {
    /// A strip of `kind` with no slots, no routing and neutral document values.
    #[must_use]
    pub fn new(kind: StripKind) -> Self {
        Self {
            kind,
            track: None,
            bus: None,
            slot_opacity: None,
            slot_intensity: None,
            slot_blend: None,
            slot_mute: None,
            slot_solo: None,
            slot_flash: None,
            play: None,
            parent: NO_PARENT,
            evaluate_when_muted: false,
            sends: Span::default(),
            inserts: Span::default(),
            scope: None,
            scope_stage: ScopeStage::PostInserts,
            doc: StripValues::NEUTRAL,
        }
    }

    /// Resolves this frame's values from `slots[..].resolved` (RT-safe, no allocation).
    ///
    /// Values are sanitized defensively even though step 3 already clamps them: opacity to
    /// `[0, 1]`, intensity to `[0, 4]` (`[0, 1]` for the master), non-finite → 0; an unknown
    /// blend index keeps the document blend; booleans are `value ≥ 0.5`.
    #[must_use]
    pub fn resolve(&self, slots: &[SlotState]) -> StripValues {
        let unit = |x: f32, max: f32| {
            if x.is_finite() {
                x.clamp(0.0, max)
            } else {
                0.0
            }
        };
        let intensity_max = match self.kind {
            StripKind::Master => 1.0,
            _ => 4.0,
        };
        let blend = read_slot(slots, self.slot_blend)
            .filter(|x| x.is_finite() && *x >= 0.0)
            .and_then(|x| BlendMode::from_index(x.round().min(f32::from(u16::MAX)) as u16))
            .unwrap_or(self.doc.blend);
        let flag =
            |slot: Option<SlotId>, doc: bool| read_slot(slots, slot).map_or(doc, |m| m >= 0.5);
        StripValues {
            opacity: unit(
                read_slot(slots, self.slot_opacity).unwrap_or(self.doc.opacity),
                1.0,
            ),
            intensity: unit(
                read_slot(slots, self.slot_intensity).unwrap_or(self.doc.intensity),
                intensity_max,
            ),
            blend,
            mute: flag(self.slot_mute, self.doc.mute),
            solo: flag(self.slot_solo, self.doc.solo),
            flash: flag(self.slot_flash, self.doc.flash),
        }
    }
}

/// `slots[slot].resolved[0]`, if the slot exists.
#[inline]
pub(crate) fn read_slot(slots: &[SlotState], slot: Option<SlotId>) -> Option<f32> {
    slot.and_then(|s| slots.get(s.index()))
        .map(|s| s.resolved[0])
}

/// One mixer op (05 §4.3). Meter reductions are fused into `Composite` and `MasterOut`
/// (05 §4.3 allows it), so there is no separate `Meter` op.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MixOp {
    /// Mark an accumulator empty (premultiplied transparent black; zeroed lazily on first
    /// write, so unused buses and silent groups cost nothing).
    Clear {
        /// Accumulator.
        acc: FrameSlot,
    },
    /// Produce the content strip's frame from its playing instance. `Src::Live` aliases the
    /// instance output; `Src::Frame` copies it into a mixer-owned frame. Inaudible strips are
    /// not evaluated (unless `evaluate_when_muted`); nothing playing ⇒ the strip is empty.
    EvalTrack {
        /// Strip index.
        strip: u16,
        /// Where the frame goes.
        out: Src,
    },
    /// Multiply by the strip's scope mask (colour and α).
    Scope {
        /// Strip index.
        strip: u16,
        /// Frame masked in place.
        io: FrameSlot,
        /// Mask index in `RoutingTables::scopes`.
        scope: u16,
    },
    /// Insert chain: each insert instance Frame → Frame with bypass and dry/wet (05 §6.2).
    Inserts {
        /// Strip index.
        strip: u16,
        /// Frame processed in place.
        io: FrameSlot,
        /// Scratch frame receiving each effect's output.
        tmp: FrameSlot,
    },
    /// Pre-fader sends (05 §6.3).
    SendsPre {
        /// Strip index.
        strip: u16,
        /// Source.
        src: Src,
    },
    /// Fused: gain (opacity, intensity, flash) + post sends + blend into `dst` + meter.
    Composite {
        /// Strip index.
        strip: u16,
        /// Source.
        src: Src,
        /// Destination accumulator.
        dst: FrameSlot,
    },
    /// Master epilogue in place on `acc`: grand master → fade to black → flash → sanitize
    /// (09 D7: no limiter), with the pre-/post-epilogue meters.
    MasterOut {
        /// Master strip index.
        strip: u16,
        /// Master accumulator (the program's output frame).
        acc: FrameSlot,
    },
}

impl MixOp {
    /// Strip the op belongs to (`None` for `Clear`).
    #[must_use]
    pub fn strip(&self) -> Option<u16> {
        match *self {
            Self::Clear { .. } => None,
            Self::EvalTrack { strip, .. }
            | Self::Scope { strip, .. }
            | Self::Inserts { strip, .. }
            | Self::SendsPre { strip, .. }
            | Self::Composite { strip, .. }
            | Self::MasterOut { strip, .. } => Some(strip),
        }
    }
}

/// Master epilogue settings (05 §16.3–16.4; 09 D7: no limiter stage exists).
#[derive(Clone, Debug, PartialEq)]
pub struct MasterRt {
    /// `/master/ftb` (fade to black held).
    pub slot_ftb: Option<SlotId>,
    /// Fade-to-black ramp time in seconds (0 = instant).
    pub ftb_time_s: f32,
    /// Master flash colour (linear RGBW).
    pub flash_color: [f32; 4],
    /// Master flash level `[0, 1]`.
    pub flash_level: f32,
    /// Track flash silences every non-flashed strip (`TrackFlashMode::FullOnSolo`).
    pub flash_solo: bool,
    /// Meters on.
    pub meters: bool,
}

impl Default for MasterRt {
    fn default() -> Self {
        Self {
            slot_ftb: None,
            ftb_time_s: 1.0,
            flash_color: [1.0, 1.0, 1.0, 0.0],
            flash_level: 1.0,
            flash_solo: false,
            meters: true,
        }
    }
}

/// The stages of the master epilogue, in order (09 D7: there is no limiter stage).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EpilogueStage {
    /// Linear grand master `/master/intensity` (colour only).
    GrandMaster,
    /// Fade to black (soft DBO) ramp.
    FadeToBlack,
    /// Master flash layer (Normal-over of an opaque colour at the flash level).
    Flash,
    /// NaN → 0, colour to `[0, FRAME_MAX]`, α to `[0, 1]`.
    Sanitize,
}

/// The master epilogue (05 §16.3 as amended by 09 Part D). Both executors implement exactly
/// these stages in this order; the 09-1 test asserts it.
pub const MASTER_EPILOGUE: [EpilogueStage; 4] = [
    EpilogueStage::GrandMaster,
    EpilogueStage::FadeToBlack,
    EpilogueStage::Flash,
    EpilogueStage::Sanitize,
];

/// Structural error in a [`MixerProgram`] (a compiler bug; the executor tolerates it anyway).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProgramError {
    /// An op references a frame slot `>= frames`.
    #[error("op {op} references frame {frame} but the program has {frames} frames")]
    FrameOutOfRange {
        /// Op index.
        op: usize,
        /// Frame slot.
        frame: u16,
        /// Frame count.
        frames: u16,
    },
    /// An op references a strip that does not exist.
    #[error("op {op} references strip {strip} but the program has {strips} strips")]
    StripOutOfRange {
        /// Op index.
        op: usize,
        /// Strip index.
        strip: u16,
        /// Strip count.
        strips: usize,
    },
    /// An op reads `Src::Live` without the strip's `EvalTrack { out: Live }` directly before
    /// it (source lifetime rule).
    #[error("op {op}: strip {strip} reads a live source it does not hold")]
    OrphanLive {
        /// Op index.
        op: usize,
        /// Strip index.
        strip: u16,
    },
    /// An op reads and writes the same frame where that is not allowed, or names a scope,
    /// send or insert that does not exist.
    #[error("op {op}: invalid routing ({what})")]
    BadRouting {
        /// Op index.
        op: usize,
        /// What is wrong.
        what: &'static str,
    },
    /// The program does not end with `MasterOut` on `out`.
    #[error("the program must end with MasterOut on its output frame {out}")]
    MissingMasterOut {
        /// Output frame.
        out: u16,
    },
    /// More strips than [`MAX_STRIPS`].
    #[error("{0} strips exceed the limit of {MAX_STRIPS}")]
    TooManyStrips(usize),
    /// A routing table does not have one entry per strip.
    #[error("routing table `{0}` does not have one entry per strip")]
    TableLength(&'static str),
}

/// The mixer program of one epoch. Immutable; `Arc`-shared in `CompiledShow.mixer`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MixerProgram {
    /// Strips in evaluation order (children before their group, tracks before buses, master
    /// last).
    pub strips: Box<[StripRt]>,
    /// Ops in evaluation order.
    pub ops: Box<[MixOp]>,
    /// Number of mixer-owned frames.
    pub frames: u16,
    /// The frame holding the final master output after `run`.
    pub out: FrameSlot,
    /// Sends, inserts, scopes and the solo topology.
    pub routing: RoutingTables,
    /// Master epilogue settings.
    pub master: MasterRt,
}

impl MixerProgram {
    /// Index of the master strip (the last one), if the program has strips.
    #[must_use]
    pub fn master_strip(&self) -> Option<u16> {
        self.strips
            .len()
            .checked_sub(1)
            .and_then(|i| u16::try_from(i).ok())
            .filter(|&i| self.strips[usize::from(i)].kind == StripKind::Master)
    }

    /// Strip of track `t`, if mixed.
    #[must_use]
    pub fn strip_of_track(&self, t: TrackId) -> Option<u16> {
        self.strips
            .iter()
            .position(|s| s.track == Some(t))
            .and_then(|i| u16::try_from(i).ok())
    }

    /// Strip of bus `b`, if mixed.
    #[must_use]
    pub fn strip_of_bus(&self, b: BusId) -> Option<u16> {
        self.strips
            .iter()
            .position(|s| s.bus == Some(b))
            .and_then(|i| u16::try_from(i).ok())
    }

    /// The mixer frame the insert chain holding effect instance `instance` processes in place
    /// (the effect's input; `None`: no insert runs that instance).
    #[must_use]
    pub fn insert_io(&self, instance: u32) -> Option<FrameSlot> {
        self.ops.iter().find_map(|op| match *op {
            MixOp::Inserts { strip, io, .. } => {
                let span = self.strips.get(usize::from(strip))?.inserts.range();
                self.routing
                    .inserts
                    .get(span)?
                    .iter()
                    .any(|i| i.instance == Some(instance))
                    .then_some(io)
            }
            _ => None,
        })
    }

    /// Checks the structural invariants documented on this module.
    ///
    /// # Errors
    /// The first [`ProgramError`] found.
    pub fn validate(&self) -> Result<(), ProgramError> {
        let n = self.strips.len();
        if n > MAX_STRIPS {
            return Err(ProgramError::TooManyStrips(n));
        }
        let r = &self.routing;
        for (name, len) in [
            ("ancestors", r.ancestors.len()),
            ("descendants", r.descendants.len()),
        ] {
            if len != n {
                return Err(ProgramError::TableLength(name));
            }
        }
        let frame_ok = |op: usize, f: FrameSlot| {
            if f.0 < self.frames {
                Ok(())
            } else {
                Err(ProgramError::FrameOutOfRange {
                    op,
                    frame: f.0,
                    frames: self.frames,
                })
            }
        };
        let bad = |op: usize, what: &'static str| Err(ProgramError::BadRouting { op, what });
        // Strip whose live source is valid at the current op.
        let mut live: Option<u16> = None;
        for (i, op) in self.ops.iter().enumerate() {
            let strip = op.strip();
            if let Some(s) = strip {
                if usize::from(s) >= n {
                    return Err(ProgramError::StripOutOfRange {
                        op: i,
                        strip: s,
                        strips: n,
                    });
                }
                if live.is_some() && live != Some(s) {
                    live = None;
                }
            } else {
                live = None;
            }
            let src_ok = |src: Src, s: u16| match src {
                Src::Live if live == Some(s) => Ok(()),
                Src::Live => Err(ProgramError::OrphanLive { op: i, strip: s }),
                Src::Frame(f) => frame_ok(i, f),
            };
            match *op {
                MixOp::Clear { acc } => frame_ok(i, acc)?,
                MixOp::EvalTrack { strip, out } => {
                    if self.strips[usize::from(strip)].play.is_none() {
                        return bad(i, "EvalTrack on a strip without clip playback");
                    }
                    match out {
                        Src::Live => live = Some(strip),
                        Src::Frame(f) => {
                            frame_ok(i, f)?;
                            live = None;
                        }
                    }
                }
                MixOp::Scope { io, scope, .. } => {
                    frame_ok(i, io)?;
                    if usize::from(scope) >= r.scopes.len() {
                        return bad(i, "scope index out of range");
                    }
                }
                MixOp::Inserts { strip, io, tmp } => {
                    frame_ok(i, io)?;
                    frame_ok(i, tmp)?;
                    if io == tmp {
                        return bad(i, "insert io and scratch are the same frame");
                    }
                    if self.strips[usize::from(strip)].inserts.range().end > r.inserts.len() {
                        return bad(i, "insert span out of range");
                    }
                }
                MixOp::SendsPre { strip, src } => {
                    src_ok(src, strip)?;
                    self.check_sends(i, strip, src, None)?;
                }
                MixOp::Composite { strip, src, dst } => {
                    src_ok(src, strip)?;
                    frame_ok(i, dst)?;
                    if src == Src::Frame(dst) {
                        return bad(i, "composite source and destination are the same frame");
                    }
                    self.check_sends(i, strip, src, Some(dst))?;
                }
                MixOp::MasterOut { acc, .. } => frame_ok(i, acc)?,
            }
        }
        match self.ops.last() {
            Some(MixOp::MasterOut { acc, strip })
                if *acc == self.out && Some(*strip) == self.master_strip() =>
            {
                Ok(())
            }
            _ => Err(ProgramError::MissingMasterOut { out: self.out.0 }),
        }
    }

    fn check_sends(
        &self,
        op: usize,
        strip: u16,
        src: Src,
        dst: Option<FrameSlot>,
    ) -> Result<(), ProgramError> {
        let bad = |what| Err(ProgramError::BadRouting { op, what });
        let span = self.strips[usize::from(strip)].sends.range();
        let Some(sends) = self.routing.sends.get(span) else {
            return bad("send span out of range");
        };
        for s in sends {
            if s.frame.0 >= self.frames {
                return bad("send targets a missing frame");
            }
            if Src::Frame(s.frame) == src || Some(s.frame) == dst {
                return bad("send targets its own source or destination");
            }
        }
        Ok(())
    }
}

/// Shared scope mask: one weight in `[0, 1]` per stage pixel (05 §6.1).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeMask {
    /// Per-pixel weight.
    pub weights: Arc<[f32]>,
}

/// Strips whose bit is set in `bits` (helper for tests and readback).
pub fn strips_in(bits: &StripBits, n: usize) -> impl Iterator<Item = u16> + '_ {
    (0..n.min(MAX_STRIPS))
        .filter_map(|i| u16::try_from(i).ok())
        .filter(move |i| bits.get(*i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(slots: [Option<u32>; 4]) -> StripRt {
        StripRt {
            slot_opacity: slots[0].map(SlotId),
            slot_intensity: slots[1].map(SlotId),
            slot_blend: slots[2].map(SlotId),
            slot_mute: slots[3].map(SlotId),
            play: Some(PlayRt::default()),
            ..StripRt::new(StripKind::Content)
        }
    }

    fn slot(v: f32) -> SlotState {
        SlotState::with_doc([v, 0.0, 0.0, 0.0])
    }

    #[test]
    fn resolve_reads_and_sanitizes() {
        let s = strip([Some(0), Some(1), Some(2), Some(3)]);
        let v = s.resolve(&[slot(0.25), slot(2.0), slot(3.0), slot(1.0)]);
        assert_eq!(
            v,
            StripValues {
                opacity: 0.25,
                intensity: 2.0,
                blend: BlendMode::Screen,
                mute: true,
                ..StripValues::NEUTRAL
            }
        );
        let v = s.resolve(&[slot(f32::NAN), slot(9.0), slot(99.0), slot(0.4)]);
        assert_eq!(v.opacity, 0.0);
        assert_eq!(v.intensity, 4.0);
        assert_eq!(v.blend, BlendMode::Add, "unknown index keeps the doc blend");
        assert!(!v.mute);
        let v = s.resolve(&[slot(-1.0), slot(f32::INFINITY), slot(-2.0), slot(0.0)]);
        assert_eq!(
            (v.opacity, v.intensity, v.blend),
            (0.0, 0.0, BlendMode::Add)
        );
        let v = s.resolve(&[slot(1.0), slot(1.0), slot(16.0), slot(0.0)]);
        assert_eq!(v.blend, BlendMode::Ltp, "every M1 index resolves");
        // Missing slots fall back to the document values.
        assert_eq!(s.resolve(&[]), StripValues::NEUTRAL);
        let mut m = strip([None, Some(0), None, None]);
        m.kind = StripKind::Master;
        assert_eq!(m.resolve(&[slot(3.0)]).intensity, 1.0, "master is [0,1]");
    }

    fn program() -> MixerProgram {
        MixerProgram {
            strips: vec![strip([None; 4]), StripRt::new(StripKind::Master)].into_boxed_slice(),
            ops: vec![
                MixOp::Clear { acc: FrameSlot(0) },
                MixOp::EvalTrack {
                    strip: 0,
                    out: Src::Live,
                },
                MixOp::Composite {
                    strip: 0,
                    src: Src::Live,
                    dst: FrameSlot(0),
                },
                MixOp::MasterOut {
                    strip: 1,
                    acc: FrameSlot(0),
                },
            ]
            .into_boxed_slice(),
            frames: 1,
            out: FrameSlot(0),
            routing: RoutingTables::for_strips(2),
            master: MasterRt::default(),
        }
    }

    #[test]
    fn validate_catches_structure_errors() {
        let ok = program();
        assert_eq!(ok.validate(), Ok(()));

        let mut p = ok.clone();
        p.frames = 0;
        assert!(matches!(
            p.validate(),
            Err(ProgramError::FrameOutOfRange { .. })
        ));
        let mut p = ok.clone();
        p.ops[1] = MixOp::EvalTrack {
            strip: 9,
            out: Src::Live,
        };
        assert!(matches!(
            p.validate(),
            Err(ProgramError::StripOutOfRange { .. })
        ));
        let mut p = ok.clone();
        p.ops[1] = MixOp::Clear { acc: FrameSlot(0) };
        assert!(matches!(
            p.validate(),
            Err(ProgramError::OrphanLive { op: 2, strip: 0 })
        ));
        let mut p = ok.clone();
        p.ops[2] = MixOp::Composite {
            strip: 0,
            src: Src::Frame(FrameSlot(0)),
            dst: FrameSlot(0),
        };
        assert!(matches!(p.validate(), Err(ProgramError::BadRouting { .. })));
        let mut p = ok.clone();
        p.out = FrameSlot(1);
        p.frames = 2;
        assert!(matches!(
            p.validate(),
            Err(ProgramError::MissingMasterOut { .. })
        ));
        let mut p = ok.clone();
        p.routing.ancestors = Box::new([]);
        assert!(matches!(p.validate(), Err(ProgramError::TableLength(_))));
        assert!(matches!(
            MixerProgram::default().validate(),
            Err(ProgramError::MissingMasterOut { .. })
        ));
    }

    #[test]
    fn play_normalize() {
        let p = PlayRt {
            instances: vec![Some(3), None, None].into_boxed_slice(),
            has_stop: vec![true, true, false].into_boxed_slice(),
            has_clip: vec![true, false, false].into_boxed_slice(),
            ..PlayRt::default()
        };
        assert_eq!(p.normalize(0), Some(0));
        assert_eq!(p.normalize(1), Some(1));
        assert_eq!(p.normalize(2), Some(0), "empty slot with stop button stops");
        assert_eq!(p.normalize(3), None, "empty slot without stop is ignored");
        assert_eq!(p.normalize(9), None);
        assert_eq!(p.instance(1), Some(3));
        assert_eq!(p.instance(0), None);
        assert_eq!(p.instance(2), None);
    }

    #[test]
    fn epilogue_has_no_limiter_stage() {
        // 09 D7 / 09-1: the master epilogue is exactly these four stages.
        assert_eq!(
            MASTER_EPILOGUE,
            [
                EpilogueStage::GrandMaster,
                EpilogueStage::FadeToBlack,
                EpilogueStage::Flash,
                EpilogueStage::Sanitize
            ]
        );
    }
}
