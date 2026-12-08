//! Headless launch check (feature `smoke`, docs/dev/M1c-B3.md §4.9): with
//! `LUX_STUDIO_SMOKE=1` the app exits 0 once the webview reports a live engine session
//! (`smoke_report { ok: true, detail }`), or 1 on `ok: false` / after 60 s. CI runs it under
//! `xvfb-run` (Linux) and on the macOS / Windows runners' desktops.
//!
//! Owner: desktop agent.

/// `smoke_report { ok, detail }` from the webview.
#[tauri::command]
pub fn smoke_report(ok: bool, detail: String) {
    let _ = (ok, detail);
    unimplemented!("owner: desktop agent")
}
