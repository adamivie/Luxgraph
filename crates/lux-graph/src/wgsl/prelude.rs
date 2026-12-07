//! WGSL prelude: the GPU twins of [`crate::ir::math`] and the frame pack/unpack helpers.
//! Every generated kernel starts with [`source`].
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

/// WGSL text of the prelude (`hash_u32`, `unit`, `hash2`, `noise3`, `hsv2rgb`, `load_rgbwa`,
/// `store_rgbwa`, `sanitize`). Must match `ir::math` bit-for-bit on integer hashing and within
/// 1e-5 on float helpers (golden-tested).
#[must_use]
pub fn source() -> &'static str {
    unimplemented!("owner: graph agent")
}
