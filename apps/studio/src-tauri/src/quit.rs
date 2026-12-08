//! Quit-with-show-running (07 §2.2). Window close / Cmd+Q / menu Quit are intercepted
//! (`prevent_close` / `prevent_exit`) and become `app://quit-requested`. The webview (which
//! knows `engine.status`: armed, playing) shows the dialog: "Quit Studio, keep show running"
//! (default when armed or playing) / "Stop engine and quit" / Cancel, and answers with
//! `quit_decision`. If the webview does not answer within [`DECISION_TIMEOUT`] (hung page),
//! the shell asks natively (tauri-plugin-dialog) with the same choices; "Stop engine" then
//! terminates the spawned engine (SIGTERM → clean shutdown) since the page cannot send
//! `sys.shutdown`. An engine this shell did not spawn is never stopped by quitting.
//!
//! Owner: desktop agent.

use std::time::Duration;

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
    /// Waiting for the spawned engine to exit after "Stop engine and quit".
    StoppingEngine,
    /// Exiting.
    Exiting,
}
