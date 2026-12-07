//! Crash recovery candidates (06 §19.4).

use std::path::PathBuf;
use std::time::SystemTime;

use lux_core::DocRev;

/// An autosave that may be newer than the saved project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveryCandidate {
    /// Snapshot directory.
    pub snapshot_dir: PathBuf,
    /// Snapshot rev.
    pub snapshot_rev: DocRev,
    /// Valid journal lines after the snapshot.
    pub journal_lines: u32,
    /// Time of the last journaled edit.
    pub last_at: SystemTime,
    /// Has edits after the last save (or no save at all).
    pub newer_than_saved: bool,
    /// A save was interrupted (`saving.json` present).
    pub interrupted_save: bool,
}

/// Recovery choice (Studio dialog / `project.recover`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryChoice {
    /// Replay snapshot + journal.
    Recover,
    /// Ignore the autosave.
    OpenSaved,
    /// Recover into a copy next to the project.
    KeepBoth,
}
