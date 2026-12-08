//! Engine log files: one per spawn in `<log_dir>/engine-<yyyymmdd-hhmmss>-<pid>.log`, the last
//! 10 kept; [`tail`] serves `engine_logs_tail` and the failure screen (07 §2.2).
//!
//! Owner: desktop agent.

use std::path::{Path, PathBuf};

/// Path of a new log file in `dir` (created `0700` / `0600` on Unix).
///
/// # Errors
/// I/O errors.
pub fn new_log_file(dir: &Path) -> std::io::Result<PathBuf> {
    let _ = dir;
    unimplemented!("owner: desktop agent")
}

/// The last `lines` lines of `file` (lossy UTF-8; at most 256 KiB read from the end).
///
/// # Errors
/// I/O errors.
pub fn tail(file: &Path, lines: u32) -> std::io::Result<String> {
    let _ = (file, lines);
    unimplemented!("owner: desktop agent")
}

/// Deletes all but the newest `keep` engine logs in `dir`.
///
/// # Errors
/// I/O errors.
pub fn prune(dir: &Path, keep: usize) -> std::io::Result<()> {
    let _ = (dir, keep);
    unimplemented!("owner: desktop agent")
}
