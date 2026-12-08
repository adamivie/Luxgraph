//! Event names and payloads between the shell and the webview. The TypeScript side mirrors
//! them in `apps/studio/src/platform/tauri.ts` (`DESKTOP_EVENTS`); a unit test there and one
//! here pin the names.
//!
//! Owner: desktop agent.

use serde::Serialize;

/// Sidecar status changes (`lux_sidecar::machine::SidecarEvent`).
pub const SIDECAR_EVENT: &str = "sidecar://event";
/// A native menu item was chosen ([`MenuCommand`]).
pub const MENU_COMMAND: &str = "menu://command";
/// The user asked to quit (window close, Cmd+Q, menu Quit): the webview must answer with
/// `quit_decision` within [`crate::quit::DECISION_TIMEOUT`].
pub const QUIT_REQUESTED: &str = "app://quit-requested";

/// Payload of [`MENU_COMMAND`]: a Studio command id (`apps/studio/src/shell/commands`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MenuCommand {
    /// Command id, e.g. `edit.undo`, `project.save`, `view.mode.content`.
    pub id: String,
}

/// Payload of [`QUIT_REQUESTED`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct QuitRequested {
    /// Whether this shell spawned the engine (only then can "Stop engine and quit" stop it).
    pub spawned_by_us: bool,
}
