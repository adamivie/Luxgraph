//! Event names and payloads between the shell and the webview. The TypeScript side mirrors
//! them in `apps/studio/src/platform/events.ts` (`DESKTOP_EVENTS`); a unit test there and one
//! here pin the names.

use serde::Serialize;

/// Sidecar status changes (`lux_sidecar::SidecarNotice`: `{event, status}`).
pub const SIDECAR_EVENT: &str = "sidecar://event";
/// A native menu item was chosen ([`MenuCommand`]).
pub const MENU_COMMAND: &str = "menu://command";
/// The user asked to quit (window close, Cmd+Q, menu Quit): the webview must answer with
/// `quit_decision` within [`crate::quit::DECISION_TIMEOUT`].
pub const QUIT_REQUESTED: &str = "app://quit-requested";

/// Payload of [`MENU_COMMAND`]: a Studio command id (`apps/studio/src/shell/commands`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MenuCommand {
    /// Command id, e.g. `edit.undo`, `file.save`, `mode.content`.
    pub id: String,
}

/// Payload of [`QUIT_REQUESTED`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuitRequested {
    /// Whether this shell spawned the engine (only then can "Stop engine and quit" stop it).
    pub spawned_by_us: bool,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    /// The TypeScript mirror uses the same names and command list.
    #[test]
    fn names_match_the_typescript_mirror() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let ts = std::fs::read_to_string(root.join("../src/platform/events.ts")).unwrap();
        for name in [SIDECAR_EVENT, MENU_COMMAND, QUIT_REQUESTED] {
            assert!(ts.contains(&format!("'{name}'")), "{name}");
        }
        let build = std::fs::read_to_string(root.join("build.rs")).unwrap();
        for cmd in [
            "engine_endpoint",
            "engine_status",
            "engine_restart",
            "engine_stop",
            "engine_logs_tail",
            "engine_connect_remote",
            "engine_pair",
            "quit_decision",
            "menu_sync",
        ] {
            assert!(ts.contains(&format!("'{cmd}'")), "{cmd} in events.ts");
            assert!(build.contains(&format!("\"{cmd}\"")), "{cmd} in build.rs");
        }
    }

    #[test]
    fn payloads_serialize_as_the_webview_expects() {
        assert_eq!(
            serde_json::to_value(QuitRequested {
                spawned_by_us: true
            })
            .unwrap(),
            serde_json::json!({"spawnedByUs": true})
        );
        assert_eq!(
            serde_json::to_value(MenuCommand {
                id: "edit.undo".to_owned()
            })
            .unwrap(),
            serde_json::json!({"id": "edit.undo"})
        );
    }
}
