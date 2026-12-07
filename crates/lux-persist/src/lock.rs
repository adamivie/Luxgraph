//! Project lock (06 §18.5): `.autosave/lock.json`, heartbeat every 10 s, fresh if < 30 s old.
//!
//! The lock protects a project directory against two engines writing it (desktop plus a
//! headless install on a NAS share). It is advisory: an engine that finds a **fresh** lock of
//! another engine opens the project read-only unless forced (`--force-unlock`). A **stale**
//! lock (heartbeat older than [`STALE_AFTER`], or held by a dead process on this host, 01 §2.4)
//! is taken over and reported. The same engine instance re-acquiring its own lock succeeds.
//!
//! Lock records are written atomically (temp file + rename); first creation uses
//! `create_new`, so two engines racing for an unlocked project cannot both win.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use lux_core::IdGen;
use serde::{Deserialize, Serialize};

use crate::fsutil;
use crate::layout;

/// Heartbeat period (06 §18.5).
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(10);
/// A lock whose heartbeat is older than this is stale (06 §18.5).
pub const STALE_AFTER: Duration = Duration::from_secs(30);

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

impl LockHolder {
    /// A record for this engine instance, now.
    #[must_use]
    pub fn current() -> Self {
        let now = fsutil::unix_ms(SystemTime::now());
        Self {
            engine_instance_id: engine_instance_id().to_owned(),
            pid: std::process::id(),
            host: fsutil::host_name(),
            started_ms: now,
            heartbeat_ms: now,
        }
    }

    /// `true` if this record belongs to this engine instance.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        self.engine_instance_id == engine_instance_id()
    }

    /// `true` if the lock must be considered stale at `now_ms`: the heartbeat is older than
    /// [`STALE_AFTER`] (or in the future by more than that: a clock jump), or the holder is a
    /// dead process on this host.
    #[must_use]
    pub fn is_stale(&self, now_ms: u64) -> bool {
        let stale_ms = u64::try_from(STALE_AFTER.as_millis()).unwrap_or(u64::MAX);
        if now_ms.abs_diff(self.heartbeat_ms) >= stale_ms {
            return true;
        }
        self.host == fsutil::host_name() && fsutil::pid_alive(self.pid) == Some(false)
    }
}

/// The id of this engine process (a ULID, generated once per process).
#[must_use]
pub fn engine_instance_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| IdGen::new().next::<()>().to_string())
}

/// Lock acquisition outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockOutcome {
    /// Acquired (possibly taking over a stale lock, or a fresh one when forced; reported).
    Acquired {
        /// The previous holder that was taken over.
        took_over: Option<LockHolder>,
    },
    /// A fresh lock is held by another engine → open read-only (unless forced).
    HeldBy(LockHolder),
}

/// A held project lock. Released (file removed) by [`ProjectLock::release`] or, best effort,
/// on drop.
#[derive(Debug)]
pub struct ProjectLock {
    path: PathBuf,
    holder: LockHolder,
    released: bool,
}

/// Path of the lock file for a project (or zip cache) root.
#[must_use]
pub fn lock_path(root: &Path) -> PathBuf {
    fsutil::join_rel(root, layout::LOCK_FILE)
}

/// Reads the lock record at `root`, if any (unparsable records count as absent).
#[must_use]
pub fn read_holder(root: &Path) -> Option<LockHolder> {
    let bytes = fs::read(lock_path(root)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_holder(path: &Path, holder: &LockHolder) -> io::Result<()> {
    let bytes = crate::canon::to_canonical_bytes(holder).map_err(io::Error::other)?;
    fsutil::atomic_write(path, &bytes, &holder.engine_instance_id)
}

impl ProjectLock {
    /// Try to acquire the lock of the project at `root`.
    ///
    /// Returns `(Some(lock), Acquired { .. })` on success and `(None, HeldBy(holder))` when a
    /// fresh lock of another engine exists and `force` is false.
    ///
    /// # Errors
    /// I/O errors creating `.autosave/` or writing the lock file (e.g. a read-only location).
    pub fn acquire(root: &Path, force: bool) -> io::Result<(Option<Self>, LockOutcome)> {
        let path = lock_path(root);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let me = LockHolder::current();
        // Two attempts: the second covers a racing engine deleting a stale lock between our
        // read and our create.
        for _ in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let bytes = crate::canon::to_canonical_bytes(&me).map_err(io::Error::other)?;
                    f.write_all(&bytes)?;
                    f.sync_all()?;
                    if let Some(dir) = path.parent() {
                        fsutil::sync_dir(dir)?;
                    }
                    return Ok((
                        Some(Self {
                            path,
                            holder: me,
                            released: false,
                        }),
                        LockOutcome::Acquired { took_over: None },
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let existing = match fs::read(&path) {
                // Released between our create and our read: try creating again.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
                Ok(b) => serde_json::from_slice::<LockHolder>(&b).ok(),
            };
            let Some(existing) = existing else {
                // Unreadable or corrupt record: treat as stale and take over.
                write_holder(&path, &me)?;
                return Ok((
                    Some(Self {
                        path,
                        holder: me,
                        released: false,
                    }),
                    LockOutcome::Acquired { took_over: None },
                ));
            };
            if existing.is_ours() {
                let mut holder = me;
                holder.started_ms = existing.started_ms;
                write_holder(&path, &holder)?;
                return Ok((
                    Some(Self {
                        path,
                        holder,
                        released: false,
                    }),
                    LockOutcome::Acquired { took_over: None },
                ));
            }
            let now = fsutil::unix_ms(SystemTime::now());
            if existing.is_stale(now) || force {
                write_holder(&path, &me)?;
                return Ok((
                    Some(Self {
                        path,
                        holder: me,
                        released: false,
                    }),
                    LockOutcome::Acquired {
                        took_over: Some(existing),
                    },
                ));
            }
            return Ok((None, LockOutcome::HeldBy(existing)));
        }
        Err(io::Error::other("could not acquire the project lock"))
    }

    /// Refresh the heartbeat (every [`HEARTBEAT_EVERY`] from a Worker).
    ///
    /// # Errors
    /// I/O errors, or [`io::ErrorKind::PermissionDenied`]-style `Other` error if another engine
    /// took the lock over (forced); the caller must then treat the project as read-only.
    pub fn heartbeat(&mut self) -> io::Result<()> {
        if let Ok(bytes) = fs::read(&self.path)
            && let Ok(current) = serde_json::from_slice::<LockHolder>(&bytes)
            && current.engine_instance_id != self.holder.engine_instance_id
        {
            self.released = true; // never delete someone else's lock
            return Err(io::Error::other(format!(
                "the project lock was taken over by {current}"
            )));
        }
        self.holder.heartbeat_ms = fsutil::unix_ms(SystemTime::now());
        write_holder(&self.path, &self.holder)
    }

    /// Release (remove the file if it is still ours).
    ///
    /// # Errors
    /// I/O errors removing the file.
    pub fn release(mut self) -> io::Result<()> {
        self.released = true;
        self.remove_if_ours()
    }

    fn remove_if_ours(&self) -> io::Result<()> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                let ours = serde_json::from_slice::<LockHolder>(&bytes)
                    .is_ok_and(|h| h.engine_instance_id == self.holder.engine_instance_id);
                if ours {
                    fs::remove_file(&self.path)?;
                }
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Holder record.
    #[must_use]
    pub fn holder(&self) -> &LockHolder {
        &self.holder
    }

    /// Lock file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ProjectLock {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.remove_if_ours();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn foreign(heartbeat_ms: u64) -> LockHolder {
        LockHolder {
            engine_instance_id: "01JFG000000000000000OTHER0".into(),
            pid: 1,
            host: "some-other-host".into(),
            started_ms: heartbeat_ms,
            heartbeat_ms,
        }
    }

    #[test]
    fn acquire_reacquire_release() {
        let dir = tempfile::tempdir().unwrap();
        let (lock, outcome) = ProjectLock::acquire(dir.path(), false).unwrap();
        assert_eq!(outcome, LockOutcome::Acquired { took_over: None });
        let mut lock = lock.unwrap();
        assert!(read_holder(dir.path()).unwrap().is_ours());
        // Same engine instance: re-entrant.
        let (again, outcome) = ProjectLock::acquire(dir.path(), false).unwrap();
        assert_eq!(outcome, LockOutcome::Acquired { took_over: None });
        drop(again); // removes the (shared) record; the heartbeat rewrites it
        assert!(read_holder(dir.path()).is_none());
        lock.heartbeat().unwrap();
        assert!(read_holder(dir.path()).unwrap().is_ours());
        lock.release().unwrap();
        assert!(read_holder(dir.path()).is_none());
    }

    #[test]
    fn fresh_foreign_lock_is_respected_unless_forced() {
        let dir = tempfile::tempdir().unwrap();
        let now = fsutil::unix_ms(SystemTime::now());
        write_holder(&lock_path(dir.path()), &foreign(now)).unwrap();
        let (lock, outcome) = ProjectLock::acquire(dir.path(), false).unwrap();
        assert!(lock.is_none());
        assert!(matches!(outcome, LockOutcome::HeldBy(h) if h.pid == 1));
        let (lock, outcome) = ProjectLock::acquire(dir.path(), true).unwrap();
        assert!(lock.is_some());
        assert!(matches!(
            outcome,
            LockOutcome::Acquired { took_over: Some(_) }
        ));
    }

    #[test]
    fn stale_lock_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let now = fsutil::unix_ms(SystemTime::now());
        write_holder(&lock_path(dir.path()), &foreign(now - 31_000)).unwrap();
        let (lock, outcome) = ProjectLock::acquire(dir.path(), false).unwrap();
        assert!(lock.is_some());
        assert!(matches!(outcome, LockOutcome::Acquired { took_over: Some(h) } if h.pid == 1));
        drop(lock);
        assert!(read_holder(dir.path()).is_none(), "drop releases");
    }

    #[test]
    fn heartbeat_detects_takeover() {
        let dir = tempfile::tempdir().unwrap();
        let (lock, _) = ProjectLock::acquire(dir.path(), false).unwrap();
        let mut lock = lock.unwrap();
        let now = fsutil::unix_ms(SystemTime::now());
        write_holder(&lock_path(dir.path()), &foreign(now)).unwrap();
        assert!(lock.heartbeat().is_err());
        drop(lock);
        // The foreign lock survives our drop.
        assert_eq!(read_holder(dir.path()).unwrap().pid, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dead_pid_on_this_host_is_stale() {
        let now = fsutil::unix_ms(SystemTime::now());
        let mut h = foreign(now);
        h.host = fsutil::host_name();
        h.pid = u32::MAX - 7; // no such process
        assert!(h.is_stale(now));
        h.pid = std::process::id();
        assert!(!h.is_stale(now));
    }
}
