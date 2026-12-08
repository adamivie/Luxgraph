//! LuxGraph Studio desktop shell (07 §2, M1-plan 07-4; design: docs/dev/M1c-B3.md §4).
//!
//! The shell wraps the bundled Studio web build (`../dist`, served on `tauri://localhost` /
//! `http://tauri.localhost`) and manages the engine sidecar. It never talks to the engine
//! beyond the runtime file, the process and `/health` (07 §2.1); the webview connects to the
//! engine's WebSocket itself with the owner token it gets from `engine_endpoint`.
//!
//! * [`commands`]: the IPC commands (each granted explicitly in `capabilities/main.json`).
//! * [`menu`]: native menus; items emit `menu://command` with a Studio command id.
//! * [`quit`]: quit-with-show-running (the webview decides, the shell enforces a timeout).
//! * [`events`]: event names and payloads shared with `src/platform/tauri.ts`.
//!
//! Owner: desktop agent.

#![expect(
    clippy::unimplemented,
    reason = "skeleton bodies; owner: desktop agent"
)]

pub mod commands;
pub mod events;
pub mod menu;
pub mod quit;
#[cfg(feature = "smoke")]
pub mod smoke;

use std::process::ExitCode;

/// Builds and runs the app: single-instance (focus the running window), window state,
/// dialog, the sidecar manager in managed state, native menus, the IPC handler, and the
/// close/exit hooks that route quitting through [`quit`].
#[must_use]
pub fn run() -> ExitCode {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|_app, _argv, _cwd| {}))
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(commands::handler());
    let _ = builder;
    unimplemented!("owner: desktop agent")
}
