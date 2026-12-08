//! Native menus (07 §2.1 `NativeMenu`): App (macOS), File, Edit, View, Engine, Window, Help.
//! Every Studio item maps to a Studio command id ([`MENU_ITEMS`]) and is emitted as
//! `menu://command`; the Studio's command registry runs it, so menus and shortcuts can never
//! disagree. A few items are the shell's own ([`SHELL_ITEMS`]: quit, engine restart).
//!
//! **Accelerators.** Studio commands get no native accelerator: the webview's key resolver
//! owns those chords (focus-aware: Ctrl/Cmd+Z in a text field or the shader editor is text
//! undo, not engine undo; user rebinding, 07 §22.2). A native accelerator would consume the
//! key before the webview sees it on every OS, so it would fire twice or in the wrong place.
//! The Studio shows the effective chords itself (palette, `help.shortcuts`). Native
//! accelerators are used only where no Studio chord exists (Quit) and for the OS's own
//! predefined text items (cut / copy / paste / select all, which WKWebView needs in the Edit
//! menu for text fields to work at all).

use std::collections::HashMap;

use serde::Deserialize;
use tauri::menu::{Menu, MenuItem, MenuItemBuilder, SubmenuBuilder};
use tauri::{AppHandle, Wry};

/// Which state enables an item (`menu_sync`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Enable {
    /// Always enabled.
    Always,
    /// Needs a live engine session.
    Connected,
    /// Needs a session and something to undo.
    Undo,
    /// Needs a session and something to redo.
    Redo,
    /// Needs a session and the edit mode (not Show mode, 07 §14).
    Editing,
}

/// Top-level menu an item lives in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Group {
    /// File.
    File,
    /// Edit.
    Edit,
    /// View.
    View,
    /// Engine (transport, output, connection).
    Engine,
    /// Help.
    Help,
}

/// One Studio menu item: command id, label, where, when enabled. A `None` id is a separator.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MenuItemSpec {
    /// Studio command id (`apps/studio/src/shell/commands/builtins.ts`).
    pub id: &'static str,
    /// Menu label.
    pub label: &'static str,
    /// Menu.
    pub group: Group,
    /// Enablement rule.
    pub enable: Enable,
    /// Separator before this item.
    pub separator_before: bool,
}

/// Menu state pushed by the webview (`menu_sync`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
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

impl MenuState {
    /// Whether `rule` enables an item in this state.
    #[must_use]
    pub fn allows(self, rule: Enable) -> bool {
        match rule {
            Enable::Always => true,
            Enable::Connected => self.connected,
            Enable::Undo => self.connected && self.can_undo && !self.show_mode,
            Enable::Redo => self.connected && self.can_redo && !self.show_mode,
            Enable::Editing => self.connected && !self.show_mode,
        }
    }
}

const fn item(id: &'static str, label: &'static str, group: Group, enable: Enable) -> MenuItemSpec {
    MenuItemSpec {
        id,
        label,
        group,
        enable,
        separator_before: false,
    }
}

const fn after_separator(spec: MenuItemSpec) -> MenuItemSpec {
    MenuItemSpec {
        separator_before: true,
        ..spec
    }
}

/// The Studio command items, in menu order.
pub const MENU_ITEMS: &[MenuItemSpec] = &[
    item("file.new", "New Project…", Group::File, Enable::Connected),
    item("file.open", "Open Project…", Group::File, Enable::Connected),
    after_separator(item(
        "file.save",
        "Save Project",
        Group::File,
        Enable::Connected,
    )),
    item(
        "file.saveAs",
        "Save Project As…",
        Group::File,
        Enable::Connected,
    ),
    item(
        "file.recover",
        "Recover from Autosave…",
        Group::File,
        Enable::Connected,
    ),
    item("edit.undo", "Undo", Group::Edit, Enable::Undo),
    item("edit.redo", "Redo", Group::Edit, Enable::Redo),
    after_separator(item(
        "palette.open",
        "Search Commands…",
        Group::Edit,
        Enable::Always,
    )),
    item("mode.stage", "Stage", Group::View, Enable::Always),
    item("mode.content", "Content", Group::View, Enable::Always),
    item("mode.perform", "Perform", Group::View, Enable::Always),
    item("mode.arrange", "Arrange", Group::View, Enable::Always),
    item("mode.output", "Output", Group::View, Enable::Always),
    item("mode.show", "Show", Group::View, Enable::Always),
    after_separator(item(
        "view.toggleSidePanels",
        "Toggle Side Panels",
        Group::View,
        Enable::Always,
    )),
    item(
        "view.resetLayout",
        "Reset Panel Layout",
        Group::View,
        Enable::Always,
    ),
    item(
        "view.lowFx",
        "Low Effects Mode",
        Group::View,
        Enable::Always,
    ),
    item(
        "view.reducedMotion",
        "Reduced Motion",
        Group::View,
        Enable::Always,
    ),
    item(
        "transport.toggle",
        "Play / Stop",
        Group::Engine,
        Enable::Connected,
    ),
    item(
        "transport.tap",
        "Tap Tempo",
        Group::Engine,
        Enable::Connected,
    ),
    after_separator(item(
        "output.arm",
        "Arm / Disarm Outputs",
        Group::Engine,
        Enable::Connected,
    )),
    item(
        "output.blackout",
        "Blackout",
        Group::Engine,
        Enable::Connected,
    ),
    item(
        "output.panic",
        "Panic: Stop All Output",
        Group::Engine,
        Enable::Connected,
    ),
    after_separator(item(
        "engine.connection",
        "Engine Connection…",
        Group::Engine,
        Enable::Always,
    )),
    item(
        "engine.retry",
        "Reconnect Now",
        Group::Engine,
        Enable::Always,
    ),
    item(
        "help.shortcuts",
        "Keyboard Shortcuts",
        Group::Help,
        Enable::Always,
    ),
    item(
        "help.downloadSnapshot",
        "Download Document Snapshot",
        Group::Help,
        Enable::Connected,
    ),
];

/// The shell's own items (handled in Rust, never sent to the webview).
pub mod shell_ids {
    /// Quit (through the quit-with-show-running flow).
    pub const QUIT: &str = "shell.quit";
    /// Restart the spawned engine.
    pub const ENGINE_RESTART: &str = "shell.engine.restart";
    /// Restart the spawned engine in safe mode.
    pub const ENGINE_RESTART_SAFE: &str = "shell.engine.restartSafe";
}

/// `(id, label)` of the shell items in the Engine menu.
pub const SHELL_ITEMS: &[(&str, &str)] = &[
    (shell_ids::ENGINE_RESTART, "Restart Engine"),
    (
        shell_ids::ENGINE_RESTART_SAFE,
        "Restart Engine in Safe Mode",
    ),
];

/// The built menu bar and the items whose enablement follows [`MenuState`].
pub struct MenuBar {
    /// The menu.
    pub menu: Menu<Wry>,
    /// Studio items by command id.
    pub items: HashMap<&'static str, (MenuItem<Wry>, Enable)>,
}

impl std::fmt::Debug for MenuBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut ids: Vec<&str> = self.items.keys().copied().collect();
        ids.sort_unstable();
        f.debug_struct("MenuBar")
            .field("items", &ids)
            .finish_non_exhaustive()
    }
}

impl MenuBar {
    /// Applies a state from the webview.
    ///
    /// # Errors
    /// Tauri menu errors.
    pub fn sync(&self, state: MenuState) -> tauri::Result<()> {
        for (item, rule) in self.items.values() {
            item.set_enabled(state.allows(*rule))?;
        }
        Ok(())
    }
}

/// Builds the menu bar for `app` (Studio items start in their disconnected state).
///
/// # Errors
/// Tauri menu errors.
pub fn build(app: &AppHandle) -> tauri::Result<MenuBar> {
    let initial = MenuState::default();
    let mut items = HashMap::new();
    let mut submenu = |title: &str, group: Group| -> tauri::Result<_> {
        let mut b = SubmenuBuilder::new(app, title);
        for spec in MENU_ITEMS.iter().filter(|s| s.group == group) {
            if spec.separator_before {
                b = b.separator();
            }
            let it = MenuItemBuilder::with_id(spec.id, spec.label)
                .enabled(initial.allows(spec.enable))
                .build(app)?;
            b = b.item(&it);
            items.insert(spec.id, (it, spec.enable));
        }
        Ok(b)
    };
    let quit = MenuItemBuilder::with_id(shell_ids::QUIT, "Quit LuxGraph Studio")
        .accelerator("CmdOrCtrl+Q")
        .build(app)?;

    let file = submenu("File", Group::File)?;
    let edit = submenu("Edit", Group::Edit)?;
    let view = submenu("View", Group::View)?;
    let engine = submenu("Engine", Group::Engine)?;
    let help = submenu("Help", Group::Help)?;

    let file = if cfg!(target_os = "macos") {
        file.build()?
    } else {
        file.separator().item(&quit).build()?
    };
    let edit = edit.separator().cut().copy().paste().select_all().build()?;
    let view = view.separator().fullscreen().build()?;
    let mut engine = engine.separator();
    for (id, label) in SHELL_ITEMS {
        engine = engine.text(*id, *label);
    }
    let engine = engine.build()?;
    let window = SubmenuBuilder::new(app, "Window")
        .minimize()
        .maximize()
        .build()?;
    let help = if cfg!(target_os = "macos") {
        help.build()?
    } else {
        help.separator().about(None).build()?
    };

    let menu = if cfg!(target_os = "macos") {
        let app_menu = SubmenuBuilder::new(app, "LuxGraph Studio")
            .about(None)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        Menu::with_items(
            app,
            &[&app_menu, &file, &edit, &view, &engine, &window, &help],
        )?
    } else {
        Menu::with_items(app, &[&file, &edit, &view, &engine, &window, &help])?
    };
    Ok(MenuBar { menu, items })
}

/// What a menu click means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// Forward this Studio command id to the webview.
    Studio(&'static str),
    /// Start the quit flow.
    Quit,
    /// Restart the spawned engine (`safe_mode`).
    RestartEngine {
        /// `--safe-mode`.
        safe_mode: bool,
    },
}

/// Resolves a menu event id (predefined OS items have ids not in the table: `None`).
#[must_use]
pub fn action_for(id: &str) -> Option<MenuAction> {
    match id {
        shell_ids::QUIT => Some(MenuAction::Quit),
        shell_ids::ENGINE_RESTART => Some(MenuAction::RestartEngine { safe_mode: false }),
        shell_ids::ENGINE_RESTART_SAFE => Some(MenuAction::RestartEngine { safe_mode: true }),
        _ => MENU_ITEMS
            .iter()
            .find(|s| s.id == id)
            .map(|s| MenuAction::Studio(s.id)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_resolve() {
        let mut seen = std::collections::HashSet::new();
        for s in MENU_ITEMS {
            assert!(seen.insert(s.id), "duplicate {}", s.id);
            assert_eq!(action_for(s.id), Some(MenuAction::Studio(s.id)));
        }
        for (id, _) in SHELL_ITEMS {
            assert!(seen.insert(id), "duplicate {id}");
        }
        assert_eq!(action_for(shell_ids::QUIT), Some(MenuAction::Quit));
        assert_eq!(
            action_for(shell_ids::ENGINE_RESTART_SAFE),
            Some(MenuAction::RestartEngine { safe_mode: true })
        );
        assert_eq!(action_for("copy"), None);
    }

    /// Every Studio item names a command the Studio registers (`createBuiltinActions`):
    /// a literal `id: '<id>'` in builtins.ts, or a `mode.<m>` for a mode in modes.ts. The
    /// Studio's own test (`src/shell/desktop/menuBridge.test.ts`) checks the same table
    /// against the real registry.
    #[test]
    fn ids_exist_in_the_studio_registry() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/shell");
        let builtins = std::fs::read_to_string(root.join("commands/builtins.ts")).unwrap();
        let modes = std::fs::read_to_string(root.join("modes/modes.ts")).unwrap();
        assert!(builtins.contains("id: `mode.${m}`"));
        for s in MENU_ITEMS {
            if let Some(m) = s.id.strip_prefix("mode.") {
                assert!(modes.contains(&format!("{m}: {{ id: '{m}'")), "mode {m}");
            } else {
                assert!(builtins.contains(&format!("id: '{}'", s.id)), "{}", s.id);
            }
        }
    }

    #[test]
    fn enablement_follows_the_state() {
        let off = MenuState::default();
        assert!(off.allows(Enable::Always));
        assert!(!off.allows(Enable::Connected));
        let on = MenuState {
            connected: true,
            ..off
        };
        assert!(on.allows(Enable::Connected) && on.allows(Enable::Editing));
        assert!(!on.allows(Enable::Undo) && !on.allows(Enable::Redo));
        let undo = MenuState {
            can_undo: true,
            ..on
        };
        assert!(undo.allows(Enable::Undo) && !undo.allows(Enable::Redo));
        let show = MenuState {
            show_mode: true,
            can_redo: true,
            ..undo
        };
        assert!(!show.allows(Enable::Undo) && !show.allows(Enable::Redo));
        assert!(!show.allows(Enable::Editing) && show.allows(Enable::Connected));
    }

    #[test]
    fn menu_state_parses_the_webview_shape() {
        let s: MenuState = serde_json::from_str(
            r#"{"canUndo":true,"canRedo":false,"connected":true,"showMode":false}"#,
        )
        .unwrap();
        assert!(s.can_undo && s.connected && !s.can_redo && !s.show_mode);
    }
}
