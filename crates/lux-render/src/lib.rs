//! # lux-render
//!
//! CPU render backend (M0): the [`Frame`] buffer type and blend kernels
//! ([`blend`]), the per-instance graph runtime that executes `lux_graph::GraphProgram`s with
//! the Pixel VM and `catch_unwind` fault isolation ([`runtime`]), Render's indexed node
//! [`StateStore`] (errata E2) and the dedicated rayon render pool
//! ([`pool`]).
//!
//! Everything reachable from `GraphRuntime::eval` is RT code: no allocation, locks or I/O.
//!
//! M1d (skeletons, `docs/dev/M1d-interfaces.md`): the GPU backend ([`gpu`], gpu agent), the
//! CPU `Texture` representation and converter references ([`texture`], graph agent) and the WGSL
//! blend library ([`blend_gpu`], mixer agent).
//!
//! **Owner:** render agent (blend kernels shared with the mixer agent). Skeleton by Foundation.

pub mod blend;
pub mod blend_gpu;
pub mod gpu;
pub mod pool;
pub mod runtime;
pub mod state_store;
pub mod texture;
pub mod vm;

pub use blend::{BlendMode, Frame};
pub use runtime::GraphRuntime;
pub use state_store::StateStore;
