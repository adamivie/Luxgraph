//! `lux-engine` binary.

use std::process::ExitCode;

use clap::Parser;
use lux_core::rt::RtGuardAlloc;
use lux_engine::cli::{Cli, Command};
use lux_engine::engine::exit;
use tracing_subscriber::EnvFilter;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

fn main() -> ExitCode {
    let cli = Cli::parse();
    let filter = EnvFilter::try_new(&cli.log).unwrap_or_else(|_| EnvFilter::new("info"));
    // Logs go to stderr: stdout carries command output (ctl results, tokens, the sidecar
    // announce line).
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    lux_core::rt::alloc::configure_from_env();
    lux_engine::watchdog::install_panic_hook();

    let result = match &cli.command {
        Command::Studio(args) => {
            let _ = lux_core::rt::process_rt_setup();
            lux_engine::control::studio(args)
        }
        Command::Run(args) => {
            // Process-wide RT measures before any RT thread exists (01 §3.3).
            let _ = lux_core::rt::process_rt_setup();
            lux_engine::control::run(args)
        }
        Command::RenderFrames(args) => lux_engine::control::render_frames(args),
        Command::Validate(args) => lux_engine::control::validate(args),
        Command::Check(args) => lux_engine::control::check(args),
        Command::Ctl(args) => lux_engine::control::ctl(args),
        Command::Pair(args) => lux_engine::control::pair(args),
        Command::Doctor(args) => lux_engine::control::doctor(args),
        Command::Token(args) => lux_engine::control::token(args),
        Command::Project(args) => lux_engine::control::project(args),
        Command::ExportPoints(args) => lux_engine::control::export_points(args),
        Command::Bench(args) => {
            // Measured like `run`: process-wide RT measures before any RT thread exists.
            let rt = lux_core::rt::process_rt_setup();
            lux_engine::bench::bench(args, format!("{rt:?}"))
        }
    };
    match result {
        Ok(()) => ExitCode::from(exit::OK),
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::from(e.exit_code())
        }
    }
}
