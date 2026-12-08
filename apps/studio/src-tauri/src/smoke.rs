//! Headless launch checks (feature `smoke`, docs/dev/M1c-B3.md §4.9). With
//! `LUX_STUDIO_SMOKE=1` the app runs one [`Scenario`] (`LUX_STUDIO_SMOKE_SCENARIO`, default
//! `spawn`) against the real engine and prints one verdict line, `lux-studio smoke: ok: …`
//! or `lux-studio smoke: FAILED: …`; every live session the webview reports is also printed
//! as `lux-studio smoke: live: pid=<pid> spawned=<bool> …` so the driver
//! (`scripts/smoke.mjs`) can act on the engine (kill it) and check what is left after exit.
//! CI runs every scenario under `xvfb-run` (Linux) and on the macOS / Windows runners'
//! desktops.
//!
//! * `spawn`: the shell spawns its engine, the webview connects with the owner token and
//!   loads the document; the app stops the engine and exits 0.
//! * `attach`: an engine is already running (started by the driver); the shell attaches to
//!   it through the runtime file, never as its owner, and leaves it running on exit.
//! * `restart`: after the first live session the driver kills the engine; the shell restarts
//!   it (backoff) and the webview reconnects to the new process (a new pid).
//! * `quit-keep` / `quit-stop`: the spawned engine runs armed (`--arm`, a show running); a quit
//!   request must bring up the Studio's quit dialog (not the native fallback) listing the
//!   armed outputs; the check clicks "Quit Studio, keep show running" (the engine survives
//!   the app) or "Stop engine and quit" (the engine exits), and the app exits 0 through the
//!   real quit flow.
//!
//! Smoke mode marks the page (`globalThis.__LUX_STUDIO_SMOKE__`, an initialization script) so
//! the Studio knows to report, and grants `smoke_report` with a runtime capability: no shipped
//! capability grants it, and the command does not exist without the feature.

use std::ffi::OsString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::ipc::CapabilityBuilder;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager as _, Wry};

use crate::quit::QuitPhase;

/// Environment switch.
pub const ENV: &str = "LUX_STUDIO_SMOKE";

/// Scenario selector.
pub const SCENARIO_ENV: &str = "LUX_STUDIO_SMOKE_SCENARIO";

/// Overall deadline.
pub const TIMEOUT: Duration = Duration::from_secs(90);

/// How long the quit dialog may take to come up after the request.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(15);

static FINISHED: AtomicBool = AtomicBool::new(false);

/// What the check exercises.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// Spawn the engine, connect, stop it, exit.
    Spawn,
    /// Attach to a running engine, connect, leave it running, exit.
    Attach,
    /// Spawn, connect, survive an external kill (restart + reconnect), exit.
    Restart,
    /// Spawn armed, quit through the dialog keeping the engine running.
    QuitKeep,
    /// Spawn armed, quit through the dialog stopping the engine.
    QuitStop,
}

impl Scenario {
    /// Parses a scenario name (`spawn`, `attach`, `restart`, `quit-keep`, `quit-stop`).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "spawn" => Self::Spawn,
            "attach" => Self::Attach,
            "restart" => Self::Restart,
            "quit-keep" => Self::QuitKeep,
            "quit-stop" => Self::QuitStop,
            _ => return None,
        })
    }

    /// The scenario's name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Spawn => "spawn",
            Self::Attach => "attach",
            Self::Restart => "restart",
            Self::QuitKeep => "quit-keep",
            Self::QuitStop => "quit-stop",
        }
    }

    /// The scenario selected by [`SCENARIO_ENV`] (unset: `spawn`; unknown: `None`).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        match std::env::var(SCENARIO_ENV) {
            Ok(v) if !v.is_empty() => Self::parse(&v),
            _ => Some(Self::Spawn),
        }
    }

    /// Extra `lux-engine studio` arguments for engines the shell spawns.
    #[must_use]
    pub fn engine_args(self) -> Vec<OsString> {
        match self {
            // A show running: outputs armed from the start.
            Self::QuitKeep | Self::QuitStop => vec![OsString::from("--arm")],
            Self::Spawn | Self::Attach | Self::Restart => Vec::new(),
        }
    }

    /// The quit dialog button the check clicks.
    fn quit_button(self) -> Option<&'static str> {
        match self {
            Self::QuitKeep => Some("Quit Studio, keep show running"),
            Self::QuitStop => Some("Stop engine and quit"),
            Self::Spawn | Self::Attach | Self::Restart => None,
        }
    }
}

/// What a live-session report means for the scenario.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Wait for the next report.
    Wait,
    /// Passed: stop a spawned engine and exit with this detail.
    Pass(String),
    /// Failed with this detail.
    Fail(String),
    /// Ask to quit and drive the Studio's quit dialog.
    Quit,
}

/// The scenario's progress (pure: unit-tested without an app).
#[derive(Debug)]
pub struct Progress {
    scenario: Scenario,
    first_pid: Option<u32>,
    quitting: bool,
}

impl Progress {
    /// A fresh run of `scenario`.
    #[must_use]
    pub fn new(scenario: Scenario) -> Self {
        Self {
            scenario,
            first_pid: None,
            quitting: false,
        }
    }

    /// A live session on the engine `pid` (`spawned`: this shell started it).
    pub fn on_live(&mut self, pid: u32, spawned: bool) -> Step {
        let name = self.scenario.name();
        match self.scenario {
            Scenario::Spawn | Scenario::Restart | Scenario::QuitKeep | Scenario::QuitStop
                if !spawned =>
            {
                Step::Fail(format!(
                    "{name}: attached to engine {pid} the shell did not start"
                ))
            }
            Scenario::Attach if spawned => Step::Fail(format!(
                "attach: the shell spawned engine {pid} instead of attaching to the running one"
            )),
            Scenario::Spawn => Step::Pass(format!("spawn: engine {pid} started by the shell")),
            Scenario::Attach => Step::Pass(format!("attach: attached to running engine {pid}")),
            Scenario::Restart => match self.first_pid {
                None => {
                    self.first_pid = Some(pid);
                    Step::Wait
                }
                Some(first) if first == pid => Step::Wait,
                Some(first) => Step::Pass(format!(
                    "restart: engine {first} was killed, the shell restarted it as {pid} and the \
                     window reconnected"
                )),
            },
            Scenario::QuitKeep | Scenario::QuitStop => {
                if self.quitting {
                    Step::Wait
                } else {
                    self.quitting = true;
                    Step::Quit
                }
            }
        }
    }
}

static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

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

/// Grants `smoke_report` to the main window, selects the scenario and arms the deadline.
///
/// # Errors
/// The capability could not be added, or the deadline thread could not start.
pub fn install(app: &AppHandle) -> tauri::Result<()> {
    app.add_capability(
        CapabilityBuilder::new("smoke")
            .window(crate::MAIN_WINDOW)
            .permission("allow-smoke-report"),
    )?;
    let deadline_app = app.clone();
    match Scenario::from_env() {
        Some(scenario) => {
            *PROGRESS.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(Progress::new(scenario));
        }
        None => {
            let app = app.clone();
            std::thread::Builder::new()
                .name("lux-smoke-finish".to_owned())
                .spawn(move || finish(&app, false, &format!("unknown {SCENARIO_ENV}")))?;
        }
    }
    std::thread::Builder::new()
        .name("lux-smoke-deadline".to_owned())
        .spawn(move || {
            std::thread::sleep(TIMEOUT);
            finish(
                &deadline_app,
                false,
                &format!("no verdict within {} s", TIMEOUT.as_secs()),
            );
        })?;
    Ok(())
}

/// Prints the result, stops the engine this shell spawned and exits (once).
fn finish(app: &AppHandle, ok: bool, detail: &str) {
    if FINISHED.swap(true, Ordering::SeqCst) {
        return;
    }
    verdict(ok, detail);
    let shell = app.state::<crate::Shell>();
    if !shell.manager.stop_and_wait(Duration::ZERO) {
        tracing::warn!("smoke: the engine did not stop in time");
    }
    crate::exit_now(app, i32::from(!ok));
}

/// The one line CI reads (stdout is the smoke script's channel).
fn verdict(ok: bool, detail: &str) {
    let verdict = if ok { "ok" } else { "FAILED" };
    println!("lux-studio smoke: {verdict}: {detail}");
}

/// Finds the Studio's quit dialog, checks it lists the armed outputs, reports what it shows
/// (`smoke_report`) and clicks `button`. Retries for a few seconds while React renders it.
fn quit_dialog_script(button: &str) -> String {
    let button = serde_json::to_string(button).unwrap_or_else(|_| String::from("\"\""));
    format!(
        r#"(() => {{
  const started = Date.now();
  const report = (ok, detail) =>
    window.__TAURI_INTERNALS__.invoke('smoke_report', {{ ok, detail: 'quit dialog: ' + detail }});
  const tick = () => {{
    const dialog = [...document.querySelectorAll('[role="dialog"], [role="alertdialog"]')].find((d) =>
      (d.textContent ?? '').includes('Quit LuxGraph Studio?'),
    );
    const button = dialog && [...dialog.querySelectorAll('button')].find((b) => (b.textContent ?? '').trim() === {button});
    if (dialog === undefined || button === undefined) {{
      if (Date.now() - started > 5000) void report(false, 'not shown');
      else setTimeout(tick, 100);
      return;
    }}
    const text = (dialog.innerText ?? '').replace(/\s+/g, ' ').trim();
    if (!text.includes('Outputs are armed.')) {{
      void report(false, 'does not list the armed outputs: ' + text);
      return;
    }}
    void report(true, text).then(() => button.click());
  }};
  tick();
}})();"#
    )
}

/// Requests a quit and waits for the webview to take it (its dialog up, `asking`), then has
/// the dialog driven by [`quit_dialog_script`].
fn drive_quit(app: &AppHandle, scenario: Scenario) {
    let Some(button) = scenario.quit_button() else {
        return;
    };
    crate::quit::request(app);
    let deadline = Instant::now() + DIALOG_TIMEOUT;
    loop {
        match app.state::<crate::Shell>().quit.phase() {
            QuitPhase::UserDeciding => break,
            QuitPhase::AwaitingDecision if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            phase => {
                finish(
                    app,
                    false,
                    &format!("quit: the Studio did not show its quit dialog (phase {phase:?})"),
                );
                return;
            }
        }
    }
    let Some(window) = app.get_webview_window(crate::MAIN_WINDOW) else {
        finish(app, false, "quit: no main window");
        return;
    };
    if let Err(e) = window.eval(quit_dialog_script(button)) {
        finish(app, false, &format!("quit: cannot drive the dialog: {e}"));
    }
}

fn on_report(app: &AppHandle, ok: bool, detail: &str) {
    if !ok {
        finish(app, false, detail);
        return;
    }
    if let Some(rest) = detail.strip_prefix("quit dialog: ") {
        // The dialog is up and lists the armed outputs; the click follows and the real quit
        // flow exits the app (the driver checks the exit code and the engine afterwards).
        if !FINISHED.swap(true, Ordering::SeqCst) {
            verdict(true, &format!("quit dialog shown: {rest}"));
        }
        return;
    }
    let shell = app.state::<crate::Shell>();
    let Ok((endpoint, spawned)) = shell.manager.endpoint() else {
        finish(app, false, "a live session without an attached engine");
        return;
    };
    println!(
        "lux-studio smoke: live: pid={} spawned={spawned} {detail}",
        endpoint.pid
    );
    let step = {
        let mut g = PROGRESS.lock().unwrap_or_else(PoisonError::into_inner);
        match g.as_mut() {
            Some(p) => p.on_live(endpoint.pid, spawned),
            None => Step::Wait,
        }
    };
    match step {
        Step::Wait => {}
        Step::Pass(d) => finish(app, true, &format!("{d}; {detail}")),
        Step::Fail(d) => finish(app, false, &d),
        Step::Quit => {
            let scenario = PROGRESS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .map(|p| p.scenario);
            if let Some(scenario) = scenario {
                drive_quit(app, scenario);
            }
        }
    }
}

/// `smoke_report { ok, detail }` from the webview.
#[tauri::command]
pub fn smoke_report(app: AppHandle, ok: bool, detail: String) {
    if !enabled() {
        return;
    }
    // Leave the IPC handler at once; stopping the engine or quitting takes a moment.
    let spawned = std::thread::Builder::new()
        .name("lux-smoke-report".to_owned())
        .spawn({
            let app = app.clone();
            let detail = detail.clone();
            move || on_report(&app, ok, &detail)
        });
    if spawned.is_err() {
        on_report(&app, ok, &detail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenarios_parse_and_name_round_trip() {
        for s in [
            Scenario::Spawn,
            Scenario::Attach,
            Scenario::Restart,
            Scenario::QuitKeep,
            Scenario::QuitStop,
        ] {
            assert_eq!(Scenario::parse(s.name()), Some(s));
        }
        assert_eq!(Scenario::parse("nope"), None);
        assert_eq!(
            Scenario::QuitKeep.engine_args(),
            vec![OsString::from("--arm")]
        );
        assert!(Scenario::Restart.engine_args().is_empty());
    }

    #[test]
    fn spawn_and_attach_check_who_started_the_engine() {
        assert!(matches!(
            Progress::new(Scenario::Spawn).on_live(7, true),
            Step::Pass(_)
        ));
        assert!(matches!(
            Progress::new(Scenario::Spawn).on_live(7, false),
            Step::Fail(_)
        ));
        assert!(matches!(
            Progress::new(Scenario::Attach).on_live(7, false),
            Step::Pass(_)
        ));
        assert!(matches!(
            Progress::new(Scenario::Attach).on_live(7, true),
            Step::Fail(_)
        ));
    }

    #[test]
    fn restart_passes_on_a_new_pid_only() {
        let mut p = Progress::new(Scenario::Restart);
        assert_eq!(p.on_live(10, true), Step::Wait);
        assert_eq!(p.on_live(10, true), Step::Wait);
        assert!(
            matches!(p.on_live(11, true), Step::Pass(d) if d.contains("10") && d.contains("11"))
        );
    }

    #[test]
    fn quit_scenarios_ask_to_quit_once() {
        for s in [Scenario::QuitKeep, Scenario::QuitStop] {
            let mut p = Progress::new(s);
            assert_eq!(p.on_live(3, true), Step::Quit);
            assert_eq!(p.on_live(3, true), Step::Wait);
            assert!(s.quit_button().is_some());
        }
        assert!(matches!(
            Progress::new(Scenario::QuitKeep).on_live(3, false),
            Step::Fail(_)
        ));
    }

    #[test]
    fn the_dialog_script_names_the_button() {
        let js = quit_dialog_script("Stop engine and quit");
        assert!(js.contains("\"Stop engine and quit\""));
        assert!(js.contains("Outputs are armed."));
    }
}
