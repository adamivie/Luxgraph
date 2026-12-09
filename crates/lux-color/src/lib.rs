//! # lux-color
//!
//! The colour pipeline (04 §5):
//! output brightness → look curve → Native / Gains calibration → Preserve / Clip gamut →
//! explicit-W merge and greedy W extraction (RGBW) → power limiting (04 §6) → Linear /
//! ReceiverGamma encode → 8- or 16-bit quantize and pack in colour order.
//!
//! [`kernel`] and [`power`] are the CPU reference; [`gpu`] holds the WGSL of the GPU colour
//! path (04 §5.10) that mirrors them, and its record layouts.
//!
//! Input is a borrowed [`LinearPlanes`] view (premultiplied linear RGBW of the master frame,
//! already intensity-scaled by the mixer, errata E8), so this crate depends only on `lux-core`,
//! `lux-ic` and the output doc types in `lux-model` (errata E3).
//!
//! **Owner:** output agent (colour).

pub mod gpu;
pub mod kernel;
pub mod power;
pub mod program;

pub use kernel::{
    LinearPlanes, SegmentLive, encode_code8, encode_code16, encode_pixel, encode_pixel_live,
    encode_segment, encode_segment_live, gamut_map, limit_duties, pack_duties, pixel_duties,
    pixel_duties_live,
};
pub use power::{LimiterState, PowerPlan};
pub use program::{ColorCompileError, ColorProgram, EncodeRt, ExtractPlan, compile_color_program};
