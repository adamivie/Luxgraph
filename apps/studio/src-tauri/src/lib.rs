//! LuxGraph Studio desktop shell (07 §2, M1-plan 07-4; design: docs/dev/M1c-B3.md §4).
//!
//! The shell wraps the bundled Studio web build (`../dist`, served on `tauri://localhost` /
//! `http://tauri.localhost`) and manages the engine sidecar. It never talks to the engine
//! beyond the runtime file, the process and `/health` (07 §2.1); the webview connects to the
//! engine's WebSocket itself with the owner token it gets from `engine_endpoint`.
//!
//! * [`commands`]: the IPC commands (each granted explicitly in `capabilities/main.json`).
//! * [`menu`]: native menus; items emit `menu://command` with a Studio command id.
//! * [`quit`]: quit-with-show-running (the webview decides, the shell enforces a timeout).
//! * `macos`: the macOS `quit` Apple Event (Dock, scripts, logout) routed into [`quit`].
//! * [`events`]: event names and payloads shared with `src/platform/events.ts`.
//! * [`theme`]: dark native chrome (window theme, GTK menu bar).

pub mod commands;
pub mod events;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod menu;
pub mod quit;
#[cfg(feature = "smoke")]
pub mod smoke;
pub mod theme;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use lux_sidecar::{SidecarConfig, SidecarManager, SidecarNotice};
use tauri::{AppHandle, Emitter as _, Manager as _, RunEvent, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_window_state::StateFlags;

use crate::events::{MENU_COMMAND, MenuCommand, SIDECAR_EVENT};
use crate::menu::MenuAction;

/// The one window (07 §2.1 multi-window is later).
pub const MAIN_WINDOW: &str = "main";

/// App state shared by commands, menus and the quit flow.
#[derive(Debug)]
pub struct Shell {
    /// The engine sidecar.
    pub manager: SidecarManager,
    /// Quit-with-show-running.
    pub quit: quit::QuitState,
    /// The native menu bar (once built).
    pub menu: Mutex<Option<menu::MenuBar>>,
}

/// Brings the main window forward (second instance, repeated quit request).
pub fn focus_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Exits now with `code` (bypasses the quit flow: the decision was already made).
///
/// On Linux the WebKitGTK web process of each window is terminated first. `AppHandle::exit`
/// alone ends the event loop and leaves that process running, re-parented to init, with the
/// whole Studio page still rendering (software GL) and reconnecting until WebKit's own
/// watchdog aborts it seconds later; back-to-back launches then pile up busy orphans. The
/// termination is queued on the main thread ahead of the exit, so it runs first.
pub fn exit_now(app: &AppHandle, code: i32) {
    // Closing the last window raises an exit request without a code; it must not re-enter
    // the quit flow.
    if let Some(shell) = app.try_state::<Shell>() {
        shell.quit.begin_exit();
    }
    #[cfg(target_os = "linux")]
    for (label, window) in app.webview_windows() {
        let queued = window.with_webview(|view| {
            use webkit2gtk::WebViewExt as _;
            view.inner().terminate_web_process();
        });
        if let Err(e) = queued {
            tracing::warn!(window = %label, error = %e, "cannot end the web process before exiting");
        }
    }
    app.exit(code);
}

/// The project to open: the first command-line argument that is not a flag
/// (`lux-studio ~/shows/tonight`), else `LUX_STUDIO_PROJECT`, else the engine's default.
fn project_arg() -> Option<PathBuf> {
    std::env::args_os()
        .skip(1)
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LUX_STUDIO_PROJECT")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .map(|p| std::path::absolute(&p).unwrap_or(p))
}

fn sidecar_config(app: &AppHandle) -> tauri::Result<SidecarConfig> {
    let exe = std::env::current_exe()?;
    let log_dir = app.path().app_log_dir()?.join("engine");
    let mut cfg = SidecarConfig::new(lux_sidecar::process::bundled_engine(&exe), log_dir);
    cfg.project = project_arg();
    #[cfg(feature = "smoke")]
    if smoke::enabled()
        && let Some(scenario) = smoke::Scenario::from_env()
    {
        cfg.extra_args.extend(scenario.engine_args());
    }
    Ok(cfg)
}

fn on_menu(app: &AppHandle, id: &str) {
    match menu::action_for(id) {
        Some(MenuAction::Studio(id)) => {
            if let Err(e) =
                app.emit_to(MAIN_WINDOW, MENU_COMMAND, MenuCommand { id: id.to_owned() })
            {
                tracing::error!(error = %e, "cannot forward a menu command");
            }
        }
        Some(MenuAction::Quit) => quit::request(app),
        Some(MenuAction::RestartEngine { safe_mode }) => {
            app.state::<Shell>().manager.restart(safe_mode);
        }
        // Predefined OS items (copy, paste, …) are handled natively.
        None => {}
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let emitter = handle.clone();
    let sink = Arc::new(move |n: &SidecarNotice| {
        if let Err(e) = emitter.emit_to(MAIN_WINDOW, SIDECAR_EVENT, n) {
            tracing::warn!(error = %e, "cannot publish the engine status");
        }
    });
    let manager = SidecarManager::start(sidecar_config(&handle)?, sink)?;
    app.manage(Shell {
        manager,
        quit: quit::QuitState::default(),
        menu: Mutex::new(None),
    });

    let bar = menu::build(&handle)?;
    app.set_menu(bar.menu.clone())?;
    *app.state::<Shell>()
        .menu
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bar);

    // Dock → Quit, scripts and logout send the `quit` Apple Event, which AppKit would turn
    // into a termination that skips the quit flow (and orphans the engine).
    #[cfg(target_os = "macos")]
    macos::install(&handle);

    #[cfg(feature = "smoke")]
    if smoke::enabled() {
        smoke::install(&handle)?;
    }

    // The window is created here, after the state it calls into is managed (`create: false`
    // in tauri.conf.json), hidden until the window-state plugin restored its geometry.
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN_WINDOW)
        .cloned()
        .ok_or("tauri.conf.json has no main window")?;
    let window = WebviewWindowBuilder::from_config(&handle, &config)?.build()?;
    // Dark native chrome (title bar, menus) whatever the system default (`theme`).
    if let Err(e) = window.set_theme(Some(tauri::Theme::Dark)) {
        tracing::warn!(error = %e, "cannot set the dark window theme");
    }
    window.show()?;
    Ok(())
}

/// Builds and runs the app: single-instance (focus the running window), window state,
/// dialog, the sidecar manager in managed state, native menus, the IPC handler, and the
/// close/exit hooks that route quitting through [`quit`].
pub fn run() -> ExitCode {
    // Before anything else (it changes the environment; no thread exists yet).
    theme::prefer_dark_gtk();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("LUX_STUDIO_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .try_init();

    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            focus_main(app);
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::all() - StateFlags::VISIBLE)
                .build(),
        )
        .plugin(tauri_plugin_dialog::init());
    #[cfg(feature = "smoke")]
    let builder = if smoke::enabled() {
        builder.plugin(smoke::plugin())
    } else {
        builder
    };
    let app = builder
        .invoke_handler(commands::handler())
        .on_menu_event(|app, event| on_menu(app, event.id().as_ref()))
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.label() == MAIN_WINDOW
            {
                let app = window.app_handle();
                if !app.state::<Shell>().quit.exiting() {
                    api.prevent_close();
                    quit::request(app);
                }
            }
        })
        .setup(setup)
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(e) => {
            eprintln!("LuxGraph Studio could not start: {e}");
            return ExitCode::FAILURE;
        }
    };
    let code = app.run_return(|app, event| match event {
        // The runtime asking to exit without a code (e.g. the last window went away): through
        // the quit flow. `app.exit(code)` from the flow carries a code and passes. (Cmd+Q is
        // the menu's Quit item; macOS system quits come through `macos`.)
        RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            if let Some(shell) = app.try_state::<Shell>()
                && !shell.quit.exiting()
            {
                api.prevent_exit();
                quit::request(app);
            }
        }
        RunEvent::Exit => {
            // The senders of system quit requests learn that the app quit.
            #[cfg(target_os = "macos")]
            macos::answer_pending(false);
            // The engine keeps running unless the quit decision stopped it.
            if let Some(shell) = app.try_state::<Shell>() {
                if !shell.quit.exiting() {
                    // Every exit of ours goes through `exit_now`: this one bypassed the quit
                    // flow (a termination path that is not routed into it), so nobody chose
                    // whether the engine keeps running.
                    tracing::warn!("exiting without a quit decision; the engine is left as it is");
                }
                shell.manager.shutdown();
            }
        }
        _ => {}
    });
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}
