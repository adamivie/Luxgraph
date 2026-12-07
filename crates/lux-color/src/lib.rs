//! # lux-color
//!
//! The colour pipeline (04 §5), M0 scope, CPU only:
//! output brightness → Native calibration → Preserve gamut → explicit-W merge and greedy W
//! extraction (RGBW) → Linear / ReceiverGamma encode → 8-bit quantize and pack in colour order.
//!
//! Input is a borrowed [`LinearPlanes`] view (premultiplied linear RGBW of the master frame,
//! already intensity-scaled by the mixer, errata E8), so this crate depends only on `lux-core`,
//! `lux-ic` and the output doc types in `lux-model` (errata E3).
//!
//! **Owner:** output agent (colour).

pub mod kernel;
pub mod program;

pub use kernel::{
    LinearPlanes, SegmentLive, encode_code8, encode_pixel, encode_pixel_live, encode_segment,
    encode_segment_live, gamut_map, pixel_duties, pixel_duties_live,
};
pub use program::{ColorCompileError, ColorProgram, EncodeRt, ExtractPlan, compile_color_program};
