//! Tauri build script: generates the context (config, capabilities, icons), stages the
//! `externalBin` sidecar (`binaries/lux-engine-<target-triple>`, `scripts/stage-engine.mjs`)
//! and declares the app's IPC commands, so each one is denied unless a capability grants
//! its `allow-<command>` permission (`capabilities/main.json`).

/// Every IPC command of the shell (`src/commands.rs`). `smoke_report` exists only with the
/// `smoke` feature (headless launch check) and is granted by no shipped capability.
const COMMANDS: &[&str] = &[
    "engine_endpoint",
    "engine_status",
    "engine_restart",
    "engine_stop",
    "engine_logs_tail",
    "engine_connect_remote",
    "engine_pair",
    "quit_decision",
    "menu_sync",
    "device_name",
    "smoke_report",
];

fn main() {
    let attrs = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(e) = tauri_build::try_build(attrs) {
        // Build scripts report failures by panicking; there is no other channel.
        #[allow(clippy::panic)]
        {
            panic!("tauri build failed: {e:#}");
        }
    }
}
