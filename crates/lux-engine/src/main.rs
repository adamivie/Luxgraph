//! `lux-engine` binary.

use std::process::ExitCode;

use clap::Parser;
use lux_core::rt::RtGuardAlloc;
use lux_engine::cli::{Cli, Command};
use tracing_subscriber::EnvFilter;

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

fn main() -> ExitCode {
    let cli = Cli::parse();
    let filter = EnvFilter::try_new(&cli.log).unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    lux_core::rt::alloc::configure_from_env();

    let result = match &cli.command {
        Command::Run(args) => lux_engine::control::run(args),
        Command::RenderFrames(args) => lux_engine::control::render_frames(args),
        Command::Validate(args) => lux_engine::control::validate(args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}
