//! Native menus (07 §2.1 `NativeMenu`): App (macOS), File, Edit, View, Engine, Window, Help.
//! Every item maps to a Studio command id ([`MENU_ITEMS`]) and is emitted as
//! `menu://command`; the Studio's command registry runs it, so menus and shortcuts can never
//! disagree. Accelerators are display-only where the webview owns the shortcut.
//!
//! Owner: desktop agent.

use serde::Deserialize;

/// One menu item: Studio command id, label, accelerator.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MenuItemSpec {
    /// Studio command id (`apps/studio/src/shell/commands`).
    pub id: &'static str,
    /// Menu label.
    pub label: &'static str,
    /// Tauri accelerator (`CmdOrCtrl+Z`), if any.
    pub accelerator: Option<&'static str>,
}

/// Menu state pushed by the webview (`menu_sync`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuState {
    /// Undo available.
    pub can_undo: bool,
    /// Redo available.
    pub can_redo: bool,
    /// Connected to an engine.
    pub connected: bool,
    /// Show mode is on.
    pub show_mode: bool,
}

/// The menu table (filled by the desktop agent from the Studio's command registry ids).
pub const MENU_ITEMS: &[MenuItemSpec] = &[];

/// Builds the menu bar for `app`.
///
/// # Errors
/// Tauri menu errors.
pub fn build(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    let _ = app;
    unimplemented!("owner: desktop agent")
}
