//! # lux-mixer
//!
//! The mixer (05), M1 scope: content and group tracks, return buses with sends (pre/post),
//! insert chains with bypass and dry/wet, track scopes, solo-in-place with `solo_safe`, meters,
//! simple clip slots launched on a quantize grid, track and master flash, fade to black, and
//! the master epilogue without a limiter (09 D7).
//!
//! * [`compile`] builds the [`MixerProgram`] (05 §4.3) and allocates every live mixer slot in
//!   the `ParamTable`;
//! * [`exec`] runs it on the CPU, zero-alloc in steady state (the reference implementation);
//! * [`gpu`] records the same program into the tick's wgpu encoder (05 §4.5);
//! * [`solo`], [`meters`], [`routing`] and [`scope`] hold the pieces.
//!
//! Semantics (normative, 05 §5): frames are premultiplied linear RGBW + α (SC-05-3). Per strip,
//! opacity scales colour and α, intensity scales colour only (05 §5.2); the strip then blends
//! into its parent accumulator with its `BlendMode` (default Add) through the shared
//! `lux_render::blend` kernels. `track_order[0]` is the bottom layer by default (SC-05-8);
//! buses composite above all tracks in `bus_order`. The master frame leaves the mixer scaled by
//! `/master/intensity` and the fade-to-black gain, flashed and sanitized; it goes to 04's colour
//! pipeline unchanged (errata E8).
//!
//! **Owner:** mixer agent.

pub mod compile;
pub mod exec;
pub mod gpu;
pub use gpu::{GpuStripTap, MixerGpu, MixerGpuError, MixerPipelines, NoGpuTap, SourcePlanes};
pub mod meters;
pub mod program;
pub mod routing;
pub mod scope;
pub mod solo;

/// 05 mixer document types (defined in `lux_model::doc::mixer`).
pub mod model {
    pub use lux_model::doc::mixer::*;
}

pub use compile::{
    InstanceLookup, MixerCompileCx, MixerCompileOutput, compile_mixer, compile_mixer_with,
};
pub use exec::{MixCx, MixerRt, NoTap, PlayState, StripTap, TrackSource, TransportCx};
pub use meters::{MeterBlock, StripMeter};
pub use program::{
    FrameSlot, MASTER_EPILOGUE, MixOp, MixerProgram, ProgramError, Src, StripKind, StripRt,
    StripValues,
};
pub use scope::{DefaultScopes, ScopeError, SelectionScopes, StageScopes, StageScopesProvider};
