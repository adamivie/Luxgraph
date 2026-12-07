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
//! **Owner:** render agent (blend kernels shared with the mixer agent). Skeleton by Foundation.

pub mod blend;
pub mod pool;
pub mod runtime;
pub mod state_store;
pub mod vm;

pub use blend::{BlendMode, Frame};
pub use runtime::GraphRuntime;
pub use state_store::StateStore;
