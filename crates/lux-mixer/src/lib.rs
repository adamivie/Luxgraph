//! # lux-mixer
//!
//! The mixer (05), M0 scope: content tracks each with one fixed clip graph, channel strips
//! (opacity, intensity, mute, blend with the 5 M0 modes) and a linear master intensity.
//! [`compile`] builds the [`MixerProgram`] (ops `Clear` / `EvalTrack` / `Composite` /
//! `MasterOut`) and allocates the strip slots in the `ParamTable`; [`exec`] runs it on the CPU,
//! zero-alloc in steady state.
//!
//! Semantics (normative, 05 §5): frames are premultiplied linear RGBW + α (SC-05-3). Per strip,
//! opacity scales colour and α, intensity scales colour only (05 §5.2); the strip then blends
//! into the master accumulator with its `BlendMode` (default Add) through the shared
//! `lux_render::blend` kernels. `track_order[0]` is the bottom layer by default (SC-05-8). The
//! master scales colour by `/master/intensity` and sanitizes; that frame goes to 04's colour
//! pipeline unchanged (errata E8).
//!
//! M1d (skeletons, `docs/dev/M1d-interfaces.md`): [`solo`] masks, [`meters`], [`routing`]
//! tables (groups, buses, inserts, sends, scope) and the GPU recorder ([`gpu`]).
//!
//! **Owner:** mixer agent.

pub mod compile;
pub mod exec;
pub mod gpu;
pub mod meters;
pub mod program;
pub mod routing;
pub mod solo;

/// 05 mixer document types (defined in `lux_model::doc::mixer`).
pub mod model {
    pub use lux_model::doc::mixer::*;
}

pub use compile::{MixerCompileOutput, compile_mixer};
pub use exec::{MixerRt, TrackSource};
pub use program::{FrameSlot, MixOp, MixerProgram, ProgramError, StripKind, StripRt, StripValues};
