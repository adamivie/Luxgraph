//! Dark native chrome (C1 polish; M1c-B3 verification: the GTK menu bar used the light
//! system theme and had low contrast against the dark Studio).
//!
//! * Every platform: the window theme is `Dark` (`tauri.conf.json` and
//!   [`tauri::WebviewWindow::set_theme`]); macOS and Windows draw the title bar and menus in
//!   their native dark appearance.
//! * Linux (GTK): the menu bar follows the GTK theme, not the window theme. When the user has
//!   not chosen a theme for the process (`GTK_THEME` unset), the shell asks GTK for the dark
//!   variant of the current theme (`<theme>:dark`) before GTK starts.

/// The `GTK_THEME` value that selects the dark variant of `current` (the desktop's GTK
/// theme name, as `gsettings` prints it, quotes included or not), or `None` when the user
/// already set `GTK_THEME` (their choice wins). A theme that is already a dark variant
/// (`Adwaita-dark`) is reduced to its base name; an unknown theme falls back to `Adwaita`.
pub fn dark_gtk_theme(user_setting: Option<&str>, current: Option<&str>) -> Option<String> {
    if user_setting.is_some_and(|v| !v.trim().is_empty()) {
        return None;
    }
    let name = current
        .map(|c| c.trim().trim_matches(|ch| ch == '\'' || ch == '"').trim())
        .unwrap_or_default();
    let base = name
        .strip_suffix("-dark")
        .or_else(|| name.strip_suffix("-Dark"))
        .unwrap_or(name);
    let valid = !base.is_empty()
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | ' '));
    Some(format!("{}:dark", if valid { base } else { "Adwaita" }))
}

/// The desktop's GTK theme name (`gsettings get org.gnome.desktop.interface gtk-theme`), when
/// the tool is there and answers.
#[cfg(target_os = "linux")]
fn current_gtk_theme() -> Option<String> {
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "gtk-theme"])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Linux: sets `GTK_THEME` to the dark variant before GTK initialises. Must run first thing
/// in `main`, before any thread exists (it changes the process environment).
#[cfg(target_os = "linux")]
pub fn prefer_dark_gtk() {
    let user = std::env::var("GTK_THEME").ok();
    let Some(theme) = dark_gtk_theme(user.as_deref(), current_gtk_theme().as_deref()) else {
        return;
    };
    // SAFETY: called at the start of `run()` from `main`, before the Tauri builder, the
    // tracing subscriber or any other code has started a thread, so no other thread can read
    // or write the environment concurrently.
    unsafe {
        std::env::set_var("GTK_THEME", theme);
    }
}

/// Other platforms use the native dark appearance from the window theme alone.
#[cfg(not(target_os = "linux"))]
pub fn prefer_dark_gtk() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_choice_wins() {
        assert_eq!(dark_gtk_theme(Some("HighContrast"), Some("'Yaru'")), None);
    }

    #[test]
    fn the_dark_variant_of_the_current_theme() {
        assert_eq!(
            dark_gtk_theme(None, Some("'Yaru'\n")).as_deref(),
            Some("Yaru:dark")
        );
        assert_eq!(
            dark_gtk_theme(Some(" "), Some("Adwaita-dark")).as_deref(),
            Some("Adwaita:dark")
        );
        assert_eq!(
            dark_gtk_theme(None, Some("\"Arc-Dark\"")).as_deref(),
            Some("Arc:dark")
        );
    }

    #[test]
    fn unknown_or_odd_themes_fall_back_to_adwaita() {
        assert_eq!(dark_gtk_theme(None, None).as_deref(), Some("Adwaita:dark"));
        assert_eq!(
            dark_gtk_theme(None, Some("''")).as_deref(),
            Some("Adwaita:dark")
        );
        assert_eq!(
            dark_gtk_theme(None, Some("bad;theme$(x)")).as_deref(),
            Some("Adwaita:dark")
        );
    }
}
