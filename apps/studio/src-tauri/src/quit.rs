//! Quit-with-show-running (07 §2.2). Window close / Cmd+Q / menu Quit are intercepted
//! (`prevent_close` / `prevent_exit`) and become `app://quit-requested`. The webview (which
//! knows `engine.status`: armed, playing) shows the dialog: "Quit Studio, keep show running"
//! (default when armed or playing) / "Stop engine and quit" / Cancel, and answers with
//! `quit_decision` (`asking` first when it shows its dialog, so the user can take their time).
//! If the webview does not answer or acknowledge within [`DECISION_TIMEOUT`] (hung page),
//! the shell asks natively (tauri-plugin-dialog) with the same choices; "Stop engine" then
//! terminates the spawned engine (SIGTERM → clean shutdown) since the page cannot send
//! `sys.shutdown`. An engine this shell did not spawn is never stopped by quitting.
//!
//! **System quits.** Quit requests from outside the app (macOS: Dock → Quit, the `quit` Apple
//! Event any process sends, a logout / restart / shutdown) come in through [`system_quit`]
//! (installed by `crate::macos`). An ordinary one runs exactly the flow above, like Cmd+Q. A
//! session ending ([`SystemQuit::SessionEnding`]) cannot wait for a user who may be gone and
//! cannot keep anything running past the session (the OS ends the user's processes, the engine
//! included): the shell stops its spawned engine at once (SIGTERM, the engine's clean shutdown,
//! bounded by the terminate grace) and exits, whatever dialog is up. An engine that is not ours
//! is still never touched. A cancelled flow reports [`QuitEffect::Cancelled`], so the sender of
//! a waiting request learns that the user cancelled (macOS: `userCanceledErr`).
//!
//! [`QuitFlow`] is the pure state machine (unit-tested); [`request`], [`system_quit`],
//! [`decide`] and the timeout / native-dialog callbacks drive it with the app.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tauri::{AppHandle, Emitter as _, Manager as _};
use tauri_plugin_dialog::{
    DialogExt as _, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

use crate::commands::QuitChoice;
use crate::events::{QUIT_REQUESTED, QuitRequested};

/// How long the webview has to answer a quit request.
pub const DECISION_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a spawned engine has to exit after `sys.shutdown` before it is terminated.
pub const STOP_GRACE: Duration = Duration::from_secs(10);

/// Quit flow phases (one at a time; a second request while one runs is ignored).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QuitPhase {
    /// No quit in progress.
    Idle,
    /// Waiting for the webview's `quit_decision`.
    AwaitingDecision,
    /// The webview acknowledged (`asking`): its dialog is up and the user decides, for as
    /// long as they need (no timeout).
    UserDeciding,
    /// The webview did not answer: the native dialog is open.
    NativeDialog,
    /// Waiting for the spawned engine to exit after "Stop engine and quit".
    StoppingEngine,
    /// Exiting.
    Exiting,
}

/// Who runs the engine when the user asks to quit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EngineOwner {
    /// This shell spawned the attached engine: the webview decides.
    OursAttached,
    /// This shell is starting or restarting its engine (no session yet, nothing can be live):
    /// stop it and quit.
    OursStarting,
    /// No engine of ours (an install engine, a remote one, none): just quit.
    NotOurs,
}

/// What happened.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QuitEvent {
    /// Window close, Cmd/Ctrl+Q, menu Quit, an ordinary system quit request.
    Requested(EngineOwner),
    /// The user's session is ending (logout, restart, shutdown): exit without asking.
    SessionEnding(EngineOwner),
    /// The webview's `quit_decision`.
    Decision(QuitChoice),
    /// [`DECISION_TIMEOUT`] passed without a decision.
    Timeout,
    /// The native dialog's answer.
    NativeChoice(QuitChoice),
    /// The engine stop finished.
    EngineStopped,
}

/// What the driver must do.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum QuitEffect {
    /// Emit `app://quit-requested` and arm the decision timeout.
    AskWebview,
    /// Bring the window forward (a repeated request while one runs).
    Focus,
    /// Open the native dialog.
    AskNative,
    /// Stop the spawned engine: wait this long for the exit `sys.shutdown` started, then
    /// terminate.
    StopEngine {
        /// Natural-exit wait.
        wait_exit: Duration,
    },
    /// Exit the app (the engine keeps running unless it was stopped).
    Exit,
    /// The user cancelled: answer the senders of waiting system quit requests "cancelled".
    Cancelled,
}

/// The quit state machine.
#[derive(Debug)]
pub struct QuitFlow {
    phase: QuitPhase,
}

impl Default for QuitFlow {
    fn default() -> Self {
        Self {
            phase: QuitPhase::Idle,
        }
    }
}

impl QuitFlow {
    /// Current phase.
    #[must_use]
    pub fn phase(&self) -> QuitPhase {
        self.phase
    }

    fn choose(&mut self, choice: QuitChoice, wait_exit: Duration) -> Vec<QuitEffect> {
        match choice {
            QuitChoice::Asking => Vec::new(),
            QuitChoice::Cancel => {
                self.phase = QuitPhase::Idle;
                vec![QuitEffect::Cancelled]
            }
            QuitChoice::KeepEngine => {
                self.phase = QuitPhase::Exiting;
                vec![QuitEffect::Exit]
            }
            QuitChoice::StopEngine => {
                self.phase = QuitPhase::StoppingEngine;
                vec![QuitEffect::StopEngine { wait_exit }]
            }
        }
    }

    /// Applies one event.
    pub fn on(&mut self, event: QuitEvent) -> Vec<QuitEffect> {
        match (self.phase, event) {
            (QuitPhase::Idle, QuitEvent::Requested(owner)) => match owner {
                EngineOwner::OursAttached => {
                    self.phase = QuitPhase::AwaitingDecision;
                    vec![QuitEffect::AskWebview]
                }
                EngineOwner::OursStarting => {
                    self.phase = QuitPhase::StoppingEngine;
                    vec![QuitEffect::StopEngine {
                        wait_exit: Duration::ZERO,
                    }]
                }
                EngineOwner::NotOurs => {
                    self.phase = QuitPhase::Exiting;
                    vec![QuitEffect::Exit]
                }
            },
            (
                QuitPhase::AwaitingDecision | QuitPhase::UserDeciding | QuitPhase::NativeDialog,
                QuitEvent::Requested(_),
            ) => vec![QuitEffect::Focus],
            // The page's dialog is up: no native fallback (the stale timeout finds this phase).
            (QuitPhase::AwaitingDecision, QuitEvent::Decision(QuitChoice::Asking)) => {
                self.phase = QuitPhase::UserDeciding;
                Vec::new()
            }
            (QuitPhase::UserDeciding, QuitEvent::Decision(c)) => self.choose(c, STOP_GRACE),
            // The page sent `sys.shutdown` before answering `stop_engine`.
            (QuitPhase::AwaitingDecision, QuitEvent::Decision(c)) => self.choose(c, STOP_GRACE),
            (QuitPhase::AwaitingDecision, QuitEvent::Timeout) => {
                self.phase = QuitPhase::NativeDialog;
                vec![QuitEffect::AskNative]
            }
            // A late webview answer while the native dialog is open still counts (the dialog's
            // own answer is then ignored).
            (QuitPhase::NativeDialog, QuitEvent::Decision(c)) => self.choose(c, STOP_GRACE),
            // The page is hung, so no `sys.shutdown` was sent: terminate at once (SIGTERM is
            // the engine's clean shutdown).
            (QuitPhase::NativeDialog, QuitEvent::NativeChoice(c)) => self.choose(c, Duration::ZERO),
            // The session ends: nobody may be there to answer and nothing outlives the session,
            // so whatever is in progress (even an open dialog) gives way to stop-and-exit. A
            // stop already under way finishes on its own (bounded); exiting is exiting.
            (
                QuitPhase::Idle
                | QuitPhase::AwaitingDecision
                | QuitPhase::UserDeciding
                | QuitPhase::NativeDialog,
                QuitEvent::SessionEnding(owner),
            ) => match owner {
                EngineOwner::OursAttached | EngineOwner::OursStarting => {
                    self.phase = QuitPhase::StoppingEngine;
                    vec![QuitEffect::StopEngine {
                        wait_exit: Duration::ZERO,
                    }]
                }
                EngineOwner::NotOurs => {
                    self.phase = QuitPhase::Exiting;
                    vec![QuitEffect::Exit]
                }
            },
            (QuitPhase::StoppingEngine, QuitEvent::EngineStopped) => {
                self.phase = QuitPhase::Exiting;
                vec![QuitEffect::Exit]
            }
            _ => Vec::new(),
        }
    }
}

/// The app's quit state: the flow and a generation that invalidates stale timeouts.
#[derive(Debug, Default)]
pub struct QuitState {
    inner: Mutex<(QuitFlow, u64)>,
}

impl QuitState {
    /// `true` once the app decided to exit (the exit hooks then let it through).
    #[must_use]
    pub fn exiting(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .phase()
            == QuitPhase::Exiting
    }

    /// Marks the app as exiting (a decision made outside the flow, e.g. a smoke verdict), so
    /// the exit hooks let the exit through and late quit events change nothing.
    pub fn begin_exit(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .phase = QuitPhase::Exiting;
    }

    /// The current phase.
    #[must_use]
    pub fn phase(&self) -> QuitPhase {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .phase()
    }

    fn apply(&self, event: QuitEvent) -> (Vec<QuitEffect>, u64) {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let effects = g.0.on(event);
        if effects.contains(&QuitEffect::AskWebview) {
            g.1 += 1;
        }
        (effects, g.1)
    }

    fn generation(&self) -> u64 {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).1
    }
}

fn owner(app: &AppHandle) -> EngineOwner {
    use lux_sidecar::StatusView;
    let shell = app.state::<crate::Shell>();
    match shell.manager.status() {
        StatusView::Attached {
            spawned_by_us: true,
            ..
        } => EngineOwner::OursAttached,
        StatusView::Spawning { .. } | StatusView::Restarting { .. } => EngineOwner::OursStarting,
        _ => EngineOwner::NotOurs,
    }
}

/// The user asked to quit.
pub fn request(app: &AppHandle) {
    let ev = QuitEvent::Requested(owner(app));
    drive(app, ev);
}

/// What kind of quit request came from outside the app.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SystemQuit {
    /// Dock → Quit, a script, another app: the same flow as Cmd+Q.
    Ordinary,
    /// Logout, restart or shutdown.
    SessionEnding,
}

impl SystemQuit {
    /// Classifies a macOS `quit` Apple Event by its `keyAEQuitReason` (`why?`) attribute:
    /// loginwindow sets it to the session-ending reason (`kAELogOut`, `kAEReallyLogOut`,
    /// `kAEShowRestartDialog`, `kAERestart`, `kAEShowShutdownDialog`, `kAEShutDown`); a quit
    /// from the Dock or a script carries none.
    #[must_use]
    pub fn from_quit_reason(reason: Option<u32>) -> Self {
        const SESSION_ENDING: [[u8; 4]; 6] =
            [*b"logo", *b"rlgo", *b"rrst", *b"rest", *b"rsdn", *b"shut"];
        let ends_session = reason.is_some_and(|code| SESSION_ENDING.contains(&code.to_be_bytes()));
        if ends_session {
            Self::SessionEnding
        } else {
            Self::Ordinary
        }
    }
}

/// A quit request from outside the app (see the module docs).
pub fn system_quit(app: &AppHandle, kind: SystemQuit) {
    let owner = owner(app);
    tracing::info!(?kind, ?owner, "the system asks the Studio to quit");
    let ev = match kind {
        SystemQuit::Ordinary => QuitEvent::Requested(owner),
        SystemQuit::SessionEnding => QuitEvent::SessionEnding(owner),
    };
    drive(app, ev);
}

/// The webview's answer.
pub fn decide(app: &AppHandle, choice: QuitChoice) {
    drive(app, QuitEvent::Decision(choice));
}

fn drive(app: &AppHandle, event: QuitEvent) {
    let shell = app.state::<crate::Shell>();
    let (effects, generation) = shell.quit.apply(event);
    for effect in effects {
        perform(app, effect, generation);
    }
}

fn perform(app: &AppHandle, effect: QuitEffect, generation: u64) {
    match effect {
        QuitEffect::AskWebview => {
            if let Err(e) = app.emit_to(
                crate::MAIN_WINDOW,
                QUIT_REQUESTED,
                QuitRequested {
                    spawned_by_us: true,
                },
            ) {
                tracing::error!(error = %e, "cannot ask the webview about quitting");
            }
            let timer_app = app.clone();
            let spawned = std::thread::Builder::new()
                .name("lux-quit-timeout".to_owned())
                .spawn(move || {
                    std::thread::sleep(DECISION_TIMEOUT);
                    let shell = timer_app.state::<crate::Shell>();
                    if shell.quit.generation() == generation {
                        drive(&timer_app, QuitEvent::Timeout);
                    }
                });
            if let Err(e) = spawned {
                tracing::error!(error = %e, "no quit timeout thread; asking natively now");
                // Fall back to the native dialog at once.
                let shell = app.state::<crate::Shell>();
                let (effects, generation) = shell.quit.apply(QuitEvent::Timeout);
                for effect in effects {
                    perform(app, effect, generation);
                }
            }
        }
        QuitEffect::Focus => crate::focus_main(app),
        QuitEffect::AskNative => {
            let app2 = app.clone();
            app.dialog()
                .message(
                    "The engine is running and may be playing or sending to outputs. Keep the \
                     show running after the Studio quits, or stop the engine?",
                )
                .title("Quit LuxGraph Studio")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::YesNoCancelCustom(
                    KEEP_LABEL.to_owned(),
                    STOP_LABEL.to_owned(),
                    "Cancel".to_owned(),
                ))
                .show_with_result(move |result| {
                    drive(&app2, QuitEvent::NativeChoice(native_choice(&result)));
                });
        }
        QuitEffect::StopEngine { wait_exit } => {
            let stopper = app.clone();
            let spawned = std::thread::Builder::new()
                .name("lux-quit-stop".to_owned())
                .spawn(move || {
                    let shell = stopper.state::<crate::Shell>();
                    if !shell.manager.stop_and_wait(wait_exit) {
                        tracing::error!("the engine did not stop in time; quitting anyway");
                    }
                    drive(&stopper, QuitEvent::EngineStopped);
                });
            if let Err(e) = spawned {
                tracing::error!(error = %e, "cannot stop the engine; quitting");
                crate::exit_now(app, 0);
            }
        }
        QuitEffect::Exit => crate::exit_now(app, 0),
        QuitEffect::Cancelled => {
            #[cfg(target_os = "macos")]
            if let Err(e) = app.run_on_main_thread(|| crate::macos::answer_pending(true)) {
                tracing::warn!(error = %e, "cannot answer the waiting quit requests");
            }
        }
    }
}

/// Native dialog labels.
const KEEP_LABEL: &str = "Quit Studio, keep show running";
const STOP_LABEL: &str = "Stop engine and quit";

/// Maps the native dialog's result to a choice (closing the dialog is Cancel).
#[must_use]
pub fn native_choice(result: &MessageDialogResult) -> QuitChoice {
    match result {
        MessageDialogResult::Yes => QuitChoice::KeepEngine,
        MessageDialogResult::No => QuitChoice::StopEngine,
        MessageDialogResult::Custom(label) if label == KEEP_LABEL => QuitChoice::KeepEngine,
        MessageDialogResult::Custom(label) if label == STOP_LABEL => QuitChoice::StopEngine,
        _ => QuitChoice::Cancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(ms: u64) -> QuitEffect {
        QuitEffect::StopEngine {
            wait_exit: Duration::from_millis(ms),
        }
    }

    #[test]
    fn our_attached_engine_asks_the_webview() {
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursAttached)),
            [QuitEffect::AskWebview]
        );
        assert_eq!(f.phase(), QuitPhase::AwaitingDecision);
        // A second request only focuses the window.
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursAttached)),
            [QuitEffect::Focus]
        );
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::KeepEngine)),
            [QuitEffect::Exit]
        );
        assert_eq!(f.phase(), QuitPhase::Exiting);
        // Nothing moves once exiting.
        assert!(f.on(QuitEvent::Timeout).is_empty());
        assert!(f.on(QuitEvent::Requested(EngineOwner::NotOurs)).is_empty());
    }

    #[test]
    fn begin_exit_lets_the_exit_through_and_freezes_the_flow() {
        let q = QuitState::default();
        assert!(!q.exiting());
        q.begin_exit();
        assert!(q.exiting());
        assert!(
            q.apply(QuitEvent::Requested(EngineOwner::OursAttached))
                .0
                .is_empty()
        );
        assert!(q.apply(QuitEvent::Timeout).0.is_empty());
        assert_eq!(q.phase(), QuitPhase::Exiting);
    }

    #[test]
    fn cancel_returns_to_idle_and_a_new_request_asks_again() {
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::Cancel)),
            [QuitEffect::Cancelled]
        );
        assert_eq!(f.phase(), QuitPhase::Idle);
        // A stale timeout after cancel does nothing.
        assert!(f.on(QuitEvent::Timeout).is_empty());
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursAttached)),
            [QuitEffect::AskWebview]
        );
    }

    #[test]
    fn stop_engine_waits_for_the_shutdown_then_exits() {
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::StopEngine)),
            [stop(10_000)]
        );
        assert_eq!(f.phase(), QuitPhase::StoppingEngine);
        assert!(f.on(QuitEvent::Decision(QuitChoice::KeepEngine)).is_empty());
        assert_eq!(f.on(QuitEvent::EngineStopped), [QuitEffect::Exit]);
    }

    #[test]
    fn an_acknowledged_dialog_waits_for_the_user_without_a_native_fallback() {
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        assert!(f.on(QuitEvent::Decision(QuitChoice::Asking)).is_empty());
        assert_eq!(f.phase(), QuitPhase::UserDeciding);
        assert!(f.on(QuitEvent::Timeout).is_empty());
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursAttached)),
            [QuitEffect::Focus]
        );
        assert!(f.on(QuitEvent::Decision(QuitChoice::Asking)).is_empty());
        assert_eq!(f.phase(), QuitPhase::UserDeciding);
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::StopEngine)),
            [stop(10_000)]
        );
        // Asking after a timeout (native dialog open) does not close the native dialog.
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        f.on(QuitEvent::Timeout);
        assert!(f.on(QuitEvent::Decision(QuitChoice::Asking)).is_empty());
        assert_eq!(f.phase(), QuitPhase::NativeDialog);
    }

    #[test]
    fn a_hung_page_gets_the_native_dialog() {
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        assert_eq!(f.on(QuitEvent::Timeout), [QuitEffect::AskNative]);
        assert_eq!(f.phase(), QuitPhase::NativeDialog);
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursAttached)),
            [QuitEffect::Focus]
        );
        // Native "Stop engine": terminate at once (the page sent no sys.shutdown).
        assert_eq!(
            f.on(QuitEvent::NativeChoice(QuitChoice::StopEngine)),
            [stop(0)]
        );

        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        f.on(QuitEvent::Timeout);
        // The page answered late: that answer wins, the dialog's is ignored.
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::KeepEngine)),
            [QuitEffect::Exit]
        );
        assert!(
            f.on(QuitEvent::NativeChoice(QuitChoice::StopEngine))
                .is_empty()
        );
    }

    #[test]
    fn engines_that_are_not_ours_are_never_stopped() {
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::NotOurs)),
            [QuitEffect::Exit]
        );
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::Requested(EngineOwner::OursStarting)),
            [stop(0)]
        );
        assert_eq!(f.on(QuitEvent::EngineStopped), [QuitEffect::Exit]);
    }

    #[test]
    fn a_session_end_stops_our_engine_and_exits_without_asking() {
        // From idle: no dialog, terminate at once.
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::SessionEnding(EngineOwner::OursAttached)),
            [stop(0)]
        );
        assert_eq!(f.phase(), QuitPhase::StoppingEngine);
        // A repeated session-end request or a late answer changes nothing.
        assert!(
            f.on(QuitEvent::SessionEnding(EngineOwner::OursAttached))
                .is_empty()
        );
        assert!(f.on(QuitEvent::Decision(QuitChoice::KeepEngine)).is_empty());
        assert_eq!(f.on(QuitEvent::EngineStopped), [QuitEffect::Exit]);
        assert!(
            f.on(QuitEvent::SessionEnding(EngineOwner::OursAttached))
                .is_empty()
        );

        // Over any open dialog (the page's, the native one, or one still being asked for).
        for prelude in [
            vec![],
            vec![QuitEvent::Decision(QuitChoice::Asking)],
            vec![QuitEvent::Timeout],
        ] {
            let mut f = QuitFlow::default();
            f.on(QuitEvent::Requested(EngineOwner::OursAttached));
            for ev in prelude {
                f.on(ev);
            }
            assert_eq!(
                f.on(QuitEvent::SessionEnding(EngineOwner::OursAttached)),
                [stop(0)]
            );
            // The dialog's answer comes too late.
            assert!(f.on(QuitEvent::NativeChoice(QuitChoice::Cancel)).is_empty());
            assert!(f.on(QuitEvent::Decision(QuitChoice::Cancel)).is_empty());
            assert_eq!(f.phase(), QuitPhase::StoppingEngine);
        }

        // An engine that is not ours is left alone; a starting one of ours is stopped.
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::SessionEnding(EngineOwner::NotOurs)),
            [QuitEffect::Exit]
        );
        let mut f = QuitFlow::default();
        assert_eq!(
            f.on(QuitEvent::SessionEnding(EngineOwner::OursStarting)),
            [stop(0)]
        );
        // A stop the user chose keeps its grace.
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::StopEngine)),
            [stop(10_000)]
        );
        assert!(
            f.on(QuitEvent::SessionEnding(EngineOwner::OursAttached))
                .is_empty()
        );
    }

    #[test]
    fn only_cancelling_answers_cancelled() {
        // From the page's dialog and from the native one.
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        f.on(QuitEvent::Decision(QuitChoice::Asking));
        assert_eq!(
            f.on(QuitEvent::Decision(QuitChoice::Cancel)),
            [QuitEffect::Cancelled]
        );
        let mut f = QuitFlow::default();
        f.on(QuitEvent::Requested(EngineOwner::OursAttached));
        f.on(QuitEvent::Timeout);
        assert_eq!(
            f.on(QuitEvent::NativeChoice(QuitChoice::Cancel)),
            [QuitEffect::Cancelled]
        );
        // A cancel nobody asked for (no flow running) answers nothing.
        let mut f = QuitFlow::default();
        assert!(f.on(QuitEvent::Decision(QuitChoice::Cancel)).is_empty());
    }

    #[test]
    fn quit_reasons_tell_a_session_end_from_an_ordinary_quit() {
        let code = |s: &[u8; 4]| Some(u32::from_be_bytes(*s));
        for r in [b"logo", b"rlgo", b"rrst", b"rest", b"rsdn", b"shut"] {
            assert_eq!(
                SystemQuit::from_quit_reason(code(r)),
                SystemQuit::SessionEnding
            );
        }
        assert_eq!(SystemQuit::from_quit_reason(None), SystemQuit::Ordinary);
        assert_eq!(SystemQuit::from_quit_reason(Some(0)), SystemQuit::Ordinary);
        assert_eq!(
            SystemQuit::from_quit_reason(code(b"quit")),
            SystemQuit::Ordinary
        );
    }

    #[test]
    fn native_results_map_to_choices() {
        assert_eq!(
            native_choice(&MessageDialogResult::Yes),
            QuitChoice::KeepEngine
        );
        assert_eq!(
            native_choice(&MessageDialogResult::No),
            QuitChoice::StopEngine
        );
        assert_eq!(
            native_choice(&MessageDialogResult::Custom(KEEP_LABEL.to_owned())),
            QuitChoice::KeepEngine
        );
        assert_eq!(
            native_choice(&MessageDialogResult::Custom(STOP_LABEL.to_owned())),
            QuitChoice::StopEngine
        );
        assert_eq!(
            native_choice(&MessageDialogResult::Cancel),
            QuitChoice::Cancel
        );
        assert_eq!(
            native_choice(&MessageDialogResult::Custom("Cancel".to_owned())),
            QuitChoice::Cancel
        );
    }
}
