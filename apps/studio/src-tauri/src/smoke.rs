//! Headless launch check (feature `smoke`, docs/dev/M1c-B3.md §4.9): with
//! `LUX_STUDIO_SMOKE=1` the app exits 0 once the webview reports a live engine session
//! (`smoke_report { ok: true, detail }`), or 1 on `ok: false` / after 60 s. CI runs it under
//! `xvfb-run` (Linux) and on the macOS / Windows runners' desktops (`scripts/smoke.mjs`).
//!
//! Smoke mode marks the page (`globalThis.__LUX_STUDIO_SMOKE__`, an initialization script) so
//! the Studio knows to report, and grants `smoke_report` with a runtime capability: no shipped
//! capability grants it, and the command does not exist without the feature.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::ipc::CapabilityBuilder;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager as _, Wry};

/// Environment switch.
pub const ENV: &str = "LUX_STUDIO_SMOKE";

/// Overall deadline.
pub const TIMEOUT: Duration = Duration::from_secs(60);

static FINISHED: AtomicBool = AtomicBool::new(false);

/// `true` when `LUX_STUDIO_SMOKE=1`.
#[must_use]
pub fn enabled() -> bool {
    std::env::var_os(ENV).is_some_and(|v| v == "1")
}

/// The plugin that marks the page before any of its scripts run.
#[must_use]
pub fn plugin() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("lux-smoke")
        .js_init_script(
            "Object.defineProperty(globalThis, '__LUX_STUDIO_SMOKE__', { value: true });",
        )
        .build()
}

/// Grants `smoke_report` to the main window and arms the deadline.
///
/// # Errors
/// The capability could not be added.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    app.add_capability(
        CapabilityBuilder::new("smoke")
            .window(crate::MAIN_WINDOW)
            .permission("allow-smoke-report"),
    )?;
    let app = app.clone();
    std::thread::Builder::new()
        .name("lux-smoke-deadline".to_owned())
        .spawn(move || {
            std::thread::sleep(TIMEOUT);
            finish(
                &app,
                false,
                &format!("no report within {} s", TIMEOUT.as_secs()),
            );
        })?;
    Ok(())
}

/// Prints the result, stops the engine this shell spawned and exits (once).
fn finish(app: &AppHandle, ok: bool, detail: &str) {
    if FINISHED.swap(true, Ordering::SeqCst) {
        return;
    }
    let verdict = if ok { "ok" } else { "FAILED" };
    // The one line CI reads (stdout is the smoke script's channel).
    println!("lux-studio smoke: {verdict}: {detail}");
    let shell = app.state::<crate::Shell>();
    if !shell.manager.stop_and_wait(Duration::ZERO) {
        tracing::warn!("smoke: the engine did not stop in time");
    }
    crate::exit_now(app, i32::from(!ok));
}

/// `smoke_report { ok, detail }` from the webview.
#[tauri::command]
pub fn smoke_report(app: AppHandle, ok: bool, detail: String) {
    if !enabled() {
        return;
    }
    // Leave the IPC handler at once; stopping the engine takes a moment.
    let spawned = std::thread::Builder::new()
        .name("lux-smoke-finish".to_owned())
        .spawn({
            let app = app.clone();
            let detail = detail.clone();
            move || finish(&app, ok, &detail)
        });
    if spawned.is_err() {
        finish(&app, ok, &detail);
    }
}
