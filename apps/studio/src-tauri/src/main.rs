//! LuxGraph Studio desktop entry point (07 §2). Owner: desktop agent.

// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    lux_studio_lib::run()
}
