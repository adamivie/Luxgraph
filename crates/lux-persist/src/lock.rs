//! Project lock (06 §18.5): `.autosave/lock.json`, heartbeat every 10 s, fresh if < 30 s old.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Contents of `lock.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockHolder {
    /// Engine instance id (ULID text).
    pub engine_instance_id: String,
    /// Process id.
    pub pid: u32,
    /// Host name.
    pub host: String,
    /// Unix ms at acquisition.
    pub started_ms: u64,
    /// Unix ms of the last heartbeat.
    pub heartbeat_ms: u64,
}

impl fmt::Display for LockHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (pid {}) on {}",
            self.engine_instance_id, self.pid, self.host
        )
    }
}

/// Lock acquisition outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockOutcome {
    /// Acquired (possibly taking over a stale lock, reported).
    Acquired {
        /// The stale holder that was taken over.
        took_over: Option<LockHolder>,
    },
    /// A fresh lock is held by another engine → open read-only (unless forced).
    HeldBy(LockHolder),
}

/// A held project lock. Released (file removed) by [`ProjectLock::release`].
#[derive(Debug)]
pub struct ProjectLock {
    path: PathBuf,
    holder: LockHolder,
}

impl ProjectLock {
    /// Try to acquire the lock of the project at `root`.
    ///
    /// # Errors
    /// I/O errors writing the lock file.
    pub fn acquire(root: &Path, force: bool) -> std::io::Result<(Option<Self>, LockOutcome)> {
        let _ = (root, force);
        unimplemented!("owner: persistence agent")
    }

    /// Refresh the heartbeat (every 10 s from a Worker).
    ///
    /// # Errors
    /// I/O errors.
    pub fn heartbeat(&mut self) -> std::io::Result<()> {
        unimplemented!("owner: persistence agent")
    }

    /// Release (remove the file).
    ///
    /// # Errors
    /// I/O errors.
    pub fn release(self) -> std::io::Result<()> {
        let _ = (&self.path, &self.holder);
        unimplemented!("owner: persistence agent")
    }

    /// Holder record.
    #[must_use]
    pub fn holder(&self) -> &LockHolder {
        &self.holder
    }
}
