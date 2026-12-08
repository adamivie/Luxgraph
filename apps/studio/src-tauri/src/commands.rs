//! IPC commands (07 §2.2). Every command is declared in `build.rs` and granted in
//! `capabilities/main.json`; nothing else is reachable from the webview.
//!
//! Owner: desktop agent.

use serde::{Deserialize, Serialize};

use lux_sidecar::machine::StatusView;

/// 07 §2.2 `EndpointInfo`: only ever returned to the local main window; the token never goes
/// into a URL, storage or logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct EndpointInfo {
    /// `ws://127.0.0.1:<port>/ws`.
    pub url: String,
    /// Local owner token.
    pub token: String,
    /// Spawned by this shell.
    pub spawned_by_us: bool,
}

/// The webview's answer to `app://quit-requested`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitChoice {
    /// Keep the dialog open / stay.
    Cancel,
    /// Quit the Studio, leave the engine running (default when outputs are armed or the
    /// transport plays).
    KeepEngine,
    /// The Studio already sent `sys.shutdown`; the shell waits for the spawned engine to
    /// exit (terminating it after a grace period) and quits.
    StopEngine,
}

/// Error text returned to the webview.
pub type CmdResult<T> = Result<T, String>;

/// `engine_endpoint`: the endpoint when attached, else an error carrying the status.
///
/// # Errors
/// The status as JSON text when not attached.
#[tauri::command]
pub fn engine_endpoint() -> CmdResult<EndpointInfo> {
    unimplemented!("owner: desktop agent")
}

/// `engine_status`: the status for the engine chip.
#[tauri::command]
pub fn engine_status() -> StatusView {
    unimplemented!("owner: desktop agent")
}

/// `engine_restart { safeMode }`.
#[tauri::command]
pub fn engine_restart(safe_mode: bool) {
    let _ = safe_mode;
    unimplemented!("owner: desktop agent")
}

/// `engine_stop`: terminate a spawned engine (fallback when `sys.shutdown` did not end it).
#[tauri::command]
pub fn engine_stop() {
    unimplemented!("owner: desktop agent")
}

/// `engine_logs_tail { lines }`.
///
/// # Errors
/// I/O errors as text.
#[tauri::command]
pub fn engine_logs_tail(lines: u32) -> CmdResult<String> {
    let _ = lines;
    unimplemented!("owner: desktop agent")
}

/// `engine_connect_remote { url }`: switch to `External` (validated `ws(s)://host[:port]/ws`).
///
/// # Errors
/// An invalid URL.
#[tauri::command]
pub fn engine_connect_remote(url: String) -> CmdResult<()> {
    let _ = url;
    unimplemented!("owner: desktop agent")
}

/// `engine_pair { url, code, deviceName }`: `POST /api/v1/pair` from Rust (the webview's
/// origin is not the engine's, and the engine sends no CORS headers), returning the device
/// token to the webview's encrypted store.
///
/// # Errors
/// Pairing failures as text (`invalid_code`, `locked_out`, …).
#[tauri::command]
pub fn engine_pair(url: String, code: String, device_name: String) -> CmdResult<String> {
    let _ = (url, code, device_name);
    unimplemented!("owner: desktop agent")
}

/// `quit_decision { choice }`: the webview's answer to `app://quit-requested`.
#[tauri::command]
pub fn quit_decision(choice: QuitChoice) {
    let _ = choice;
    unimplemented!("owner: desktop agent")
}

/// `menu_sync { state }`: enable/check native menu items from the Studio's state (undo
/// availability, show mode, connection).
#[tauri::command]
pub fn menu_sync(state: crate::menu::MenuState) {
    let _ = state;
    unimplemented!("owner: desktop agent")
}

/// The invoke handler with every command.
#[must_use]
pub fn handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    #[cfg(not(feature = "smoke"))]
    {
        tauri::generate_handler![
            engine_endpoint,
            engine_status,
            engine_restart,
            engine_stop,
            engine_logs_tail,
            engine_connect_remote,
            engine_pair,
            quit_decision,
            menu_sync
        ]
    }
    #[cfg(feature = "smoke")]
    {
        tauri::generate_handler![
            engine_endpoint,
            engine_status,
            engine_restart,
            engine_stop,
            engine_logs_tail,
            engine_connect_remote,
            engine_pair,
            quit_decision,
            menu_sync,
            crate::smoke::smoke_report
        ]
    }
}
