//! # lux-engine
//!
//! The engine process (01), M0 scope: Control (load + one synchronous full compile + live
//! `--set` values), Render (tick order of 01 §8.1 / errata E19), the rayon render pool, Output,
//! Supervisor (heartbeat logging), signals, telemetry summaries, and the CLI
//! (`run`, `render-frames`).
//!
//! The runtime aggregate types that reference every subsystem live here: [`CompiledShow`],
//! [`ShowSwap`], [`RtState`](render::RtState).
//!
//! **Owner:** engine agent. Skeleton by Foundation (CLI parsing implemented by Foundation).
#![allow(clippy::unimplemented)] // skeleton: owner removes once all bodies are filled

pub mod cli;
pub mod compile;
pub mod control;
pub mod output_thread;
pub mod render;
pub mod show;
pub mod signals;
pub mod supervisor;

pub use show::{CompiledShow, ProgramInstance, ShowSwap};
