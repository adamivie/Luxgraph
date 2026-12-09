//! # lux-engine
//!
//! The engine process (01), M0 scope: Control (load + one synchronous full compile + live
//! `--set` values), Render (tick order of 01 §8.1 / errata E19), the rayon render pool, Output,
//! Supervisor (heartbeat logging), signals, telemetry summaries, and the CLI
//! (`run`, `render-frames`, `validate`).
//!
//! The runtime aggregate types that reference every subsystem live here: [`CompiledShow`],
//! [`ShowSwap`], [`RtState`](render::RtState). [`Engine`] is the library form of
//! `lux-engine run`; [`Offline`] drives the same Render tick from the calling thread.

pub mod adapter_profile;
pub mod backend;
pub mod bench;
pub mod cli;
pub mod compile;
pub mod compiler;
pub mod control;
pub mod ctl;
pub mod devices;
pub mod doctor;
pub mod engine;
pub mod gpu_backend;
pub mod gpu_color;
pub mod gpu_recovery;
pub mod gpu_shader;
pub mod gpu_show;
pub mod graph_fixes;
pub mod names;
pub mod node_tap;
pub mod offline;
pub mod origins;
pub mod output_thread;
pub mod params;
pub mod patch_service;
pub mod power_health;
pub mod preview;
pub mod preview_bus;
pub mod preview_pack;
pub mod readback;
pub mod recent;
pub mod remap;
pub mod render;
pub mod serve;
pub mod service;
pub mod shader_guard;
pub mod shader_watch;
pub mod show;
pub mod signals;
pub mod stage_service;
pub mod studio;
pub mod supervisor;
pub mod telemetry;
pub mod tokens;
pub mod track_tap;
pub mod watchdog;
pub mod workers;

pub use engine::{
    Engine, EngineError, EngineOptions, GpuMode, Prepared, RestartRequest, RunReport, prepare,
};
pub use offline::Offline;
pub use show::{CompiledShow, ProgramInstance, ShowSwap};
