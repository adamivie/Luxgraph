//! IPC commands (07 §2.2). Every command is declared in `build.rs` and granted in
//! `capabilities/main.json`; nothing else is reachable from the webview. Commands that may
//! block (file reads, network) are `async`, so they run off the main thread.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use lux_sidecar::StatusView;
use lux_sidecar::pair::PairError;

use crate::Shell;
use crate::menu::MenuState;

/// 07 §2.2 `EndpointInfo`: only ever returned to the local main window; the token never goes
/// into a URL, storage or logs.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointInfo {
    /// `ws://127.0.0.1:<port>/ws`.
    pub url: String,
    /// Local owner token.
    pub token: String,
    /// Spawned by this shell.
    pub spawned_by_us: bool,
}

impl std::fmt::Debug for EndpointInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EndpointInfo")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("spawned_by_us", &self.spawned_by_us)
            .finish()
    }
}

/// The webview's answer to `app://quit-requested`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitChoice {
    /// The webview shows its dialog and the user is deciding: the native fallback is not
    /// needed (the page is alive). Not a decision.
    Asking,
    /// Stay: do not quit.
    Cancel,
    /// Quit the Studio, leave the engine running (default when outputs are armed or the
    /// transport plays).
    KeepEngine,
    /// The Studio already sent `sys.shutdown`; the shell waits for the spawned engine to
    /// exit (terminating it after a grace period) and quits.
    StopEngine,
}

/// Longest engine log tail served (lines).
const MAX_LOG_LINES: u32 = 5000;

/// `engine_endpoint`: the endpoint when attached, else the status as the error.
///
/// # Errors
/// The status when not attached.
#[tauri::command]
pub fn engine_endpoint(shell: State<'_, Shell>) -> Result<EndpointInfo, StatusView> {
    let (ep, spawned_by_us) = shell.manager.endpoint()?;
    Ok(EndpointInfo {
        url: ep.url,
        token: ep.token.expose().to_owned(),
        spawned_by_us,
    })
}

/// `engine_status`: the status for the engine chip.
#[tauri::command]
pub fn engine_status(shell: State<'_, Shell>) -> StatusView {
    shell.manager.status()
}

/// `engine_restart { safeMode }`: restart the spawned engine (or start one when stopped or
/// failed; reconnect when the engine is not ours).
#[tauri::command]
pub fn engine_restart(shell: State<'_, Shell>, safe_mode: bool) {
    shell.manager.restart(safe_mode);
}

/// `engine_stop`: terminate a spawned engine (fallback when `sys.shutdown` did not end it).
#[tauri::command]
pub fn engine_stop(shell: State<'_, Shell>) {
    shell.manager.stop();
}

/// `engine_logs_tail { lines }` (at most 5000).
///
/// # Errors
/// I/O errors as text.
#[tauri::command]
pub async fn engine_logs_tail(app: AppHandle, lines: u32) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager as _;
        let shell = app.state::<Shell>();
        shell
            .manager
            .logs_tail(lines.min(MAX_LOG_LINES))
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Validates a remote engine address: `ws(s)://host[:port]/path`, no credentials.
///
/// # Errors
/// What is wrong, as user-facing text.
pub fn validate_remote_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "The engine address must start with ws:// or wss://.".to_owned())?;
    if scheme != "ws" && scheme != "wss" {
        return Err("The engine address must start with ws:// or wss://.".to_owned());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err("The engine address has no host.".to_owned());
    }
    if authority.contains('@') {
        return Err("Do not put credentials in the address.".to_owned());
    }
    if url.chars().any(char::is_whitespace) || url.len() > 2048 {
        return Err("That is not a valid address.".to_owned());
    }
    Ok(url.to_owned())
}

/// `engine_connect_remote { url }`: switch to `External` (validated `ws(s)://host[:port]/ws`).
/// An empty URL returns to the local engine (probe, attach or spawn).
///
/// # Errors
/// An invalid URL.
#[tauri::command]
pub fn engine_connect_remote(shell: State<'_, Shell>, url: String) -> Result<(), String> {
    if url.trim().is_empty() {
        shell.manager.reconnect();
        return Ok(());
    }
    let url = validate_remote_url(&url)?;
    shell.manager.connect_remote(url);
    Ok(())
}

/// `engine_pair { url, code, deviceName }`: `POST /api/v1/pair` from Rust (the webview's
/// origin is not the engine's, and the engine sends no CORS headers), returning the device
/// token to the webview's encrypted store.
///
/// # Errors
/// Pairing failures (`invalid_code`, `rejected`, `locked_out`, `network`, `bad_response`,
/// `unsupported`).
#[tauri::command]
pub async fn engine_pair(
    url: String,
    code: String,
    device_name: String,
) -> Result<String, PairError> {
    tauri::async_runtime::spawn_blocking(move || lux_sidecar::pair::pair(&url, &code, &device_name))
        .await
        .map_err(|e| PairError {
            reason: "network",
            message: e.to_string(),
        })?
}

/// `quit_decision { choice }`: the webview's answer to `app://quit-requested`.
#[tauri::command]
pub fn quit_decision(app: AppHandle, choice: QuitChoice) {
    crate::quit::decide(&app, choice);
}

/// `menu_sync { state }`: enable native menu items from the Studio's state (undo
/// availability, show mode, connection).
///
/// # Errors
/// Tauri menu errors as text.
#[tauri::command]
pub fn menu_sync(shell: State<'_, Shell>, state: MenuState) -> Result<(), String> {
    let bar = shell
        .menu
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match bar.as_ref() {
        Some(bar) => bar.sync(state).map_err(|e| e.to_string()),
        None => Ok(()),
    }
}

/// The invoke handler with every command.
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

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn remote_urls() {
        assert_eq!(
            validate_remote_url(" ws://192.168.1.20:7700/ws ").unwrap(),
            "ws://192.168.1.20:7700/ws"
        );
        assert!(validate_remote_url("wss://foh.example/ws").is_ok());
        assert!(validate_remote_url("http://foh/ws").is_err());
        assert!(validate_remote_url("foh:7700").is_err());
        assert!(validate_remote_url("ws:///ws").is_err());
        assert!(validate_remote_url("ws://me:pw@foh/ws").is_err());
        assert!(validate_remote_url("ws://foh/w s").is_err());
    }

    #[test]
    fn quit_choices_parse_from_the_webview() {
        for (text, choice) in [
            ("\"asking\"", QuitChoice::Asking),
            ("\"cancel\"", QuitChoice::Cancel),
            ("\"keep_engine\"", QuitChoice::KeepEngine),
            ("\"stop_engine\"", QuitChoice::StopEngine),
        ] {
            assert_eq!(serde_json::from_str::<QuitChoice>(text).unwrap(), choice);
        }
        assert!(serde_json::from_str::<QuitChoice>("\"exit\"").is_err());
    }

    #[test]
    fn endpoint_info_is_camel_case_and_debug_redacts_the_token() {
        let info = EndpointInfo {
            url: "ws://127.0.0.1:1/ws".to_owned(),
            token: "secret-token".to_owned(),
            spawned_by_us: true,
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["spawnedByUs"], true);
        assert!(!format!("{info:?}").contains("secret-token"));
    }
}
