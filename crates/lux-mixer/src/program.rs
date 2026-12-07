//! Compiled mixer program (05 §4.3, M0 subset).
//!
//! The program is a linear op list over a small set of mixer-owned frames. In M0 it always has
//! the shape
//!
//! ```text
//! Clear { acc }
//! (EvalTrack { strip } Composite { strip, dst: acc })*   // content strips, bottom layer first
//! MasterOut { strip: master, acc }
//! ```
//!
//! **Source lifetime rule.** `EvalTrack { strip }` produces the strip's *source* frame, which is
//! borrowed directly from the graph instance's output (05 §4.4 zero-copy aliasing). That source
//! is valid only for the `Composite` ops of the same strip that immediately follow the
//! `EvalTrack`; [`MixerProgram::validate`] checks this, and the executor ignores any `Composite`
//! without a live source.

use lux_core::id::TrackId;
use lux_core::rt::{SlotId, SlotState};
use lux_render::BlendMode;

/// Largest number of strips a program may hold (05 §4.2 `MAX_STRIPS`).
pub const MAX_STRIPS: usize = 512;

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

/// Kind of strip.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StripKind {
    /// Content track.
    Content,
    /// Master.
    Master,
}

/// Values of a channel strip for one frame (05 §3.1 `ChannelStrip`, M0 live fields).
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
}

impl StripValues {
    /// Neutral strip: opacity 1, intensity 1, Add, unmuted (05 `ChannelStrip::default`).
    pub const NEUTRAL: Self = Self {
        opacity: 1.0,
        intensity: 1.0,
        blend: BlendMode::Add,
        mute: false,
    };
}

impl Default for StripValues {
    fn default() -> Self {
        Self::NEUTRAL
    }
}

/// Runtime info of one strip; all live values are read from 01 slots (errata E6).
#[derive(Clone, Debug, PartialEq)]
pub struct StripRt {
    /// Kind.
    pub kind: StripKind,
    /// Track (None for master).
    pub track: Option<TrackId>,
    /// `/…/mixer/opacity` (None: master).
    pub slot_opacity: Option<SlotId>,
    /// `/…/mixer/intensity` (master: `/master/intensity`).
    pub slot_intensity: Option<SlotId>,
    /// `/…/mixer/blend` (enum index of `BlendMode`; None: master).
    pub slot_blend: Option<SlotId>,
    /// `/…/mixer/mute` (None: master).
    pub slot_mute: Option<SlotId>,
    /// Index of the track's graph instance in `CompiledShow.instances` (None = nothing plays).
    pub instance: Option<u32>,
    /// Compile-time document values; used for fields without a slot (and if a slot id is
    /// ever out of range, which the swap protocol rules out).
    pub doc: StripValues,
}

impl StripRt {
    /// Resolves this frame's values from `slots[..].resolved` (RT-safe, no allocation).
    ///
    /// Values are sanitized defensively even though step 3 already clamps them: opacity to
    /// `[0, 1]`, intensity to `[0, 4]` (`[0, 1]` for the master), non-finite → 0; an unknown
    /// blend index keeps the document blend; mute is `value ≥ 0.5`.
    #[must_use]
    pub fn resolve(&self, slots: &[SlotState]) -> StripValues {
        let read = |slot: Option<SlotId>| {
            slot.and_then(|s| slots.get(s.index()))
                .map(|s| s.resolved[0])
        };
        let unit = |x: f32, max: f32| {
            if x.is_finite() {
                x.clamp(0.0, max)
            } else {
                0.0
            }
        };
        let intensity_max = match self.kind {
            StripKind::Master => 1.0,
            StripKind::Content => 4.0,
        };
        let blend = read(self.slot_blend)
            .filter(|x| x.is_finite() && *x >= 0.0)
            .and_then(|x| BlendMode::from_index(x.round().min(f32::from(u16::MAX)) as u16))
            .unwrap_or(self.doc.blend);
        StripValues {
            opacity: unit(read(self.slot_opacity).unwrap_or(self.doc.opacity), 1.0),
            intensity: unit(
                read(self.slot_intensity).unwrap_or(self.doc.intensity),
                intensity_max,
            ),
            blend,
            mute: read(self.slot_mute).map_or(self.doc.mute, |m| m >= 0.5),
        }
    }
}

/// One mixer op (05 §4.3, M0 subset).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MixOp {
    /// Zero an accumulator (premultiplied transparent black).
    Clear {
        /// Accumulator.
        acc: FrameSlot,
    },
    /// Evaluate the strip's playing instance; its output frame becomes the strip source for
    /// the `Composite` ops that directly follow. Muted strips are not evaluated (05 §4.2).
    EvalTrack {
        /// Strip index.
        strip: u16,
    },
    /// Gain (opacity, intensity, 05 §5.2) + blend the strip source into `dst` (05 §5.3).
    Composite {
        /// Strip index.
        strip: u16,
        /// Destination accumulator.
        dst: FrameSlot,
    },
    /// Master epilogue (05 §16.3, M0: linear grand master + sanitize) in place on `acc`.
    MasterOut {
        /// Master strip index.
        strip: u16,
        /// Master accumulator (the program's output frame).
        acc: FrameSlot,
    },
}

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
    /// A `Composite` is not directly preceded by its strip's `EvalTrack` (source lifetime rule).
    #[error("op {op}: Composite of strip {strip} has no live source")]
    OrphanComposite {
        /// Op index.
        op: usize,
        /// Strip index.
        strip: u16,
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
}

/// The mixer program of one epoch. Immutable; `Arc`-shared in `CompiledShow.mixer`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MixerProgram {
    /// Strips (content tracks in layer order, bottom first, then master last).
    pub strips: Box<[StripRt]>,
    /// Ops in evaluation order.
    pub ops: Box<[MixOp]>,
    /// Number of mixer-owned frames.
    pub frames: u16,
    /// The frame holding the final master output after `run`.
    pub out: FrameSlot,
}

impl MixerProgram {
    /// Checks the structural invariants documented on this module.
    ///
    /// # Errors
    /// The first [`ProgramError`] found.
    pub fn validate(&self) -> Result<(), ProgramError> {
        if self.strips.len() > MAX_STRIPS {
            return Err(ProgramError::TooManyStrips(self.strips.len()));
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
        let strip_ok = |op: usize, strip: u16| {
            if usize::from(strip) < self.strips.len() {
                Ok(())
            } else {
                Err(ProgramError::StripOutOfRange {
                    op,
                    strip,
                    strips: self.strips.len(),
                })
            }
        };
        // Strip whose source is live at the current op.
        let mut live: Option<u16> = None;
        for (i, op) in self.ops.iter().enumerate() {
            match *op {
                MixOp::Clear { acc } => {
                    frame_ok(i, acc)?;
                    live = None;
                }
                MixOp::EvalTrack { strip } => {
                    strip_ok(i, strip)?;
                    live = Some(strip);
                }
                MixOp::Composite { strip, dst } => {
                    strip_ok(i, strip)?;
                    frame_ok(i, dst)?;
                    if live != Some(strip) {
                        return Err(ProgramError::OrphanComposite { op: i, strip });
                    }
                }
                MixOp::MasterOut { strip, acc } => {
                    strip_ok(i, strip)?;
                    frame_ok(i, acc)?;
                    live = None;
                }
            }
        }
        match self.ops.last() {
            Some(MixOp::MasterOut { acc, .. }) if *acc == self.out => Ok(()),
            _ => Err(ProgramError::MissingMasterOut { out: self.out.0 }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(slots: [Option<u32>; 4]) -> StripRt {
        StripRt {
            kind: StripKind::Content,
            track: None,
            slot_opacity: slots[0].map(SlotId),
            slot_intensity: slots[1].map(SlotId),
            slot_blend: slots[2].map(SlotId),
            slot_mute: slots[3].map(SlotId),
            instance: Some(0),
            doc: StripValues::NEUTRAL,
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
                mute: true
            }
        );
        let v = s.resolve(&[slot(f32::NAN), slot(9.0), slot(17.0), slot(0.4)]);
        assert_eq!(v.opacity, 0.0);
        assert_eq!(v.intensity, 4.0);
        assert_eq!(v.blend, BlendMode::Add, "unknown index keeps the doc blend");
        assert!(!v.mute);
        let v = s.resolve(&[slot(-1.0), slot(f32::INFINITY), slot(-2.0), slot(0.0)]);
        assert_eq!(
            (v.opacity, v.intensity, v.blend),
            (0.0, 0.0, BlendMode::Add)
        );
        // Missing slots fall back to the document values.
        assert_eq!(s.resolve(&[]), StripValues::NEUTRAL);
        let mut m = strip([None, Some(0), None, None]);
        m.kind = StripKind::Master;
        assert_eq!(m.resolve(&[slot(3.0)]).intensity, 1.0, "master is [0,1]");
    }

    #[test]
    fn validate_catches_structure_errors() {
        let ok = MixerProgram {
            strips: vec![strip([None; 4]), strip([None; 4])].into_boxed_slice(),
            ops: vec![
                MixOp::Clear { acc: FrameSlot(0) },
                MixOp::EvalTrack { strip: 0 },
                MixOp::Composite {
                    strip: 0,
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
        };
        assert_eq!(ok.validate(), Ok(()));

        let mut p = ok.clone();
        p.frames = 0;
        assert!(matches!(
            p.validate(),
            Err(ProgramError::FrameOutOfRange { .. })
        ));
        let mut p = ok.clone();
        p.ops[1] = MixOp::EvalTrack { strip: 9 };
        assert!(matches!(
            p.validate(),
            Err(ProgramError::StripOutOfRange { .. })
        ));
        let mut p = ok.clone();
        p.ops[1] = MixOp::EvalTrack { strip: 1 };
        assert!(matches!(
            p.validate(),
            Err(ProgramError::OrphanComposite { op: 2, strip: 0 })
        ));
        let mut p = ok.clone();
        p.out = FrameSlot(1);
        p.frames = 2;
        assert!(matches!(
            p.validate(),
            Err(ProgramError::MissingMasterOut { .. })
        ));
        assert!(matches!(
            MixerProgram::default().validate(),
            Err(ProgramError::MissingMasterOut { .. })
        ));
    }
}
