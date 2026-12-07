//! WGSL twins of [`crate::blend`] (05 §5.3–5.5): one WGSL function per `BlendMode`, used by the
//! mixer's fused `Composite` kernel and by `comp.blend` in graph codegen. Parity with the CPU
//! kernels is pinned by the 05 §5.5 golden values (1e-5 f32 / 2e-3 f16).
//!
//! **Owner:** mixer agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use crate::blend::BlendMode;

/// WGSL source of all blend functions
/// (`fn blend_<mode>(dst: vec4<f32>, dw: f32, src: vec4<f32>, sw: f32) -> ...`).
#[must_use]
pub fn wgsl_library() -> &'static str {
    unimplemented!("owner: mixer agent")
}

/// WGSL function name for `mode` (e.g. `"blend_add"`).
#[must_use]
pub fn wgsl_fn(mode: BlendMode) -> &'static str {
    let _ = mode;
    unimplemented!("owner: mixer agent")
}
