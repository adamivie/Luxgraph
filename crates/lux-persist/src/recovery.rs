//! Autosave sessions, crash recovery candidates and journal replay (06 §19, 01 §16.6).
//!
//! # Autosave directory contents
//!
//! ```text
//! <autosave>/
//!   session.json                 luxgraph/autosave-session@1.0.0: session id, last successful save
//!   snap-<rev:020>/              luxgraph/autosave-snapshot@1.0.0 (snapshot.json) + versioned files
//!   journal-<rev:020>.ndjson     luxgraph/journal@1.0.0, continues snap-<rev>
//!   saving.json                  interrupted-save marker (06 §18.3)
//!   clean                        clean-shutdown marker (01 §16.6)
//!   lock.json                    project lock (06 §18.5)
//!   prev-session/                the previous session's snapshots and journals (one generation)
//! ```
//!
//! Revisions restart at 0 every time a project is opened, so snapshots and journals are only
//! comparable within one **session**. [`begin_session`] archives the previous session's
//! artifacts into `prev-session/`, removes the clean marker and writes a fresh `session.json`.
//!
//! # Recovery (06 §19.4)
//!
//! ```text
//! clean marker present          → no recovery
//! candidates = snapshots, newest first, whose snapshot.json parses and whose files match
//!              their recorded digests (others are skipped)
//! newer_than_saved:
//!     the last save happened in the snapshot's session → last journaled rev > saved rev
//!     otherwise                                       → journal has lines, or the snapshot
//!                                                        differs from the saved project
//! ```
//!
//! [`RecoveryPlan::replay`] re-applies journal lines through a caller-supplied function (the
//! engine applies each line as a `CommandEnvelope` through its `CommandProcessor`), stopping at
//! the first failing line with `W0840`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use lux_core::id::ProjectId;
use lux_core::{Diagnostic, DocRev, IdGen};
use lux_model::Document;
use serde::{Deserialize, Serialize};

use crate::canon::{self, Digest};
use crate::fsutil;
use crate::journal::{JournalError, JournalLine, JournalUndoTag, read_journal};
use crate::layout::{self, autosave, kind};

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
    /// The autosave directory the candidate lives in.
    pub autosave_dir: PathBuf,
    /// The journal continuing the snapshot, if present.
    pub journal: Option<PathBuf>,
    /// Project id recorded in the snapshot.
    pub project_id: ProjectId,
    /// Rev after the last valid journal line (the rev a full recovery reaches).
    pub last_rev: DocRev,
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

/// `snapshot.json` (06 §19.1, extended with the session id and per-file digests used for
/// hard-linking unchanged files and for verification).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    /// `"luxgraph/autosave-snapshot@1.0.0"`.
    pub schema: String,
    /// Project id.
    pub project_id: ProjectId,
    /// Autosave session the snapshot belongs to.
    pub session: String,
    /// Document rev of the snapshot.
    pub doc_rev: DocRev,
    /// Save id of the last successful save in this session at snapshot time.
    #[serde(default)]
    pub base_save_id: Option<String>,
    /// RFC 3339 creation time.
    pub created: String,
    /// App version.
    pub app: String,
    /// C-9 project digest of the snapshot's files.
    pub digest: Digest,
    /// Per-file digests (relative path → digest).
    pub files: std::collections::BTreeMap<String, Digest>,
}

/// The last successful save, recorded in `session.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastSave {
    /// Save id.
    pub save_id: String,
    /// Session the save happened in.
    pub session: String,
    /// Rev that was saved.
    pub rev: DocRev,
    /// C-9 digest of the saved files.
    pub digest: Digest,
    /// RFC 3339 time.
    pub at: String,
}

/// `session.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// `"luxgraph/autosave-session@1.0.0"`.
    pub schema: String,
    /// Session id (ULID text).
    pub session: String,
    /// Project id (`None` for untitled projects that have none yet).
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    /// RFC 3339 start time.
    pub started: String,
    /// Last successful save of the project (any session).
    #[serde(default)]
    pub last_save: Option<LastSave>,
}

/// Reads `session.json` of an autosave directory.
#[must_use]
pub fn read_session(dir: &Path) -> Option<SessionInfo> {
    let bytes = fs::read(dir.join(autosave::SESSION)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_session(dir: &Path, s: &SessionInfo) -> io::Result<()> {
    let bytes = canon::to_canonical_bytes(s).map_err(io::Error::other)?;
    fsutil::atomic_write(&dir.join(autosave::SESSION), &bytes, &s.session)
}

/// Starts a new autosave session in `dir`: archives the previous session's snapshots and
/// journals into `prev-session/` (replacing an older archive), removes the clean marker and
/// writes a fresh `session.json` that keeps the record of the last save.
///
/// # Errors
/// I/O errors.
pub fn begin_session(dir: &Path, project_id: Option<ProjectId>) -> io::Result<SessionInfo> {
    fs::create_dir_all(dir)?;
    let prev = dir.join(autosave::PREV_SESSION);
    let mut to_archive = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let is_snap = name.starts_with("snap-");
        let is_journal = autosave::parse_journal_file_name(name).is_some();
        if is_snap || is_journal {
            to_archive.push(entry.path());
        }
    }
    if !to_archive.is_empty() {
        if prev.exists() {
            fs::remove_dir_all(&prev)?;
        }
        fs::create_dir_all(&prev)?;
        for p in to_archive {
            if let Some(name) = p.file_name() {
                fs::rename(&p, prev.join(name))?;
            }
        }
    }
    match fs::remove_file(dir.join(autosave::CLEAN)) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let last_save = read_session(dir).and_then(|s| s.last_save);
    let info = SessionInfo {
        schema: layout::tag_text(kind::AUTOSAVE_SESSION),
        session: IdGen::new().next::<()>().to_string(),
        project_id,
        started: fsutil::rfc3339_ms(SystemTime::now()),
        last_save,
    };
    write_session(dir, &info)?;
    fsutil::sync_dir(dir)?;
    Ok(info)
}

/// Records a successful save in `session.json` of `dir` (no-op without a session).
///
/// # Errors
/// I/O errors.
pub fn record_save(dir: &Path, save_id: &str, rev: DocRev, digest: Digest) -> io::Result<()> {
    let Some(mut s) = read_session(dir) else {
        return Ok(());
    };
    s.last_save = Some(LastSave {
        save_id: save_id.to_owned(),
        session: s.session.clone(),
        rev,
        digest,
        at: fsutil::rfc3339_ms(SystemTime::now()),
    });
    write_session(dir, &s)
}

/// Writes the clean-shutdown marker (01 §16.6).
///
/// # Errors
/// I/O errors.
pub fn write_clean_marker(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fsutil::atomic_write(
        &dir.join(autosave::CLEAN),
        fsutil::rfc3339_ms(SystemTime::now()).as_bytes(),
        "clean",
    )
}

/// `true` if the clean-shutdown marker exists.
#[must_use]
pub fn has_clean_marker(dir: &Path) -> bool {
    dir.join(autosave::CLEAN).is_file()
}

/// Reads `snapshot.json` of a snapshot directory.
#[must_use]
pub fn read_snapshot_info(snap_dir: &Path) -> Option<SnapshotInfo> {
    let bytes = fs::read(snap_dir.join(autosave::SNAPSHOT_JSON)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Snapshot directories of `dir`, newest (highest rev) first, with their revs.
#[must_use]
pub fn list_snapshots(dir: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(u64, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let rev = autosave::parse_snapshot_dir_name(e.file_name().to_str()?)?;
            Some((rev, e.path()))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.0));
    out
}

/// Verifies a snapshot's files against `snapshot.json` (every listed file present with its
/// digest, no extra versioned files, project digest consistent).
#[must_use]
pub fn verify_snapshot(snap_dir: &Path, info: &SnapshotInfo) -> bool {
    let Ok(files) = fsutil::walk_files(snap_dir, &[]) else {
        return false;
    };
    let files: Vec<String> = files
        .into_iter()
        .filter(|f| f != autosave::SNAPSHOT_JSON)
        .collect();
    if files.len() != info.files.len() {
        return false;
    }
    for rel in &files {
        let Some(expected) = info.files.get(rel) else {
            return false;
        };
        let Ok(bytes) = fs::read(fsutil::join_rel(snap_dir, rel)) else {
            return false;
        };
        if canon::file_digest(&bytes) != *expected {
            return false;
        }
    }
    canon::project_digest(info.files.iter().map(|(k, v)| (k.as_str(), v))) == info.digest
}

/// Recovery candidates of an autosave directory, newest first (06 §19.4). `saved_digest` is
/// the C-9 digest of the saved project as it would be written now (the canonical encoding of
/// the loaded Document), used when the last save predates the snapshot's session.
#[must_use]
pub fn candidates(dir: &Path, saved_digest: Option<&Digest>) -> Vec<RecoveryCandidate> {
    if !dir.is_dir() || has_clean_marker(dir) {
        return Vec::new();
    }
    let session = read_session(dir);
    let interrupted_save = dir.join(autosave::SAVING).is_file();
    let mut out = Vec::new();
    for (rev, snap) in list_snapshots(dir) {
        let Some(info) = read_snapshot_info(&snap) else {
            continue;
        };
        if info.doc_rev.0 != rev || !verify_snapshot(&snap, &info) {
            continue;
        }
        let journal_path = dir.join(autosave::journal_file_name(rev));
        let (lines, journal) = if journal_path.is_file() {
            match read_journal(&journal_path) {
                Ok((header, lines, _stop)) if header.base_rev.0 == rev => {
                    (lines, Some(journal_path))
                }
                _ => (Vec::new(), None),
            }
        } else {
            (Vec::new(), None)
        };
        let last_line = lines.last();
        let last_rev = last_line.map_or(info.doc_rev, |l| l.rev);
        let last_at = last_line
            .and_then(|l| fsutil::parse_rfc3339(&l.at))
            .or_else(|| fsutil::parse_rfc3339(&info.created))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let last_save = session.as_ref().and_then(|s| s.last_save.as_ref());
        let newer_than_saved = match last_save {
            Some(ls) if ls.session == info.session => last_rev > ls.rev,
            _ => !lines.is_empty() || saved_digest.is_none_or(|d| *d != info.digest),
        };
        out.push(RecoveryCandidate {
            snapshot_dir: snap,
            snapshot_rev: info.doc_rev,
            journal_lines: u32::try_from(lines.len()).unwrap_or(u32::MAX),
            last_at,
            newer_than_saved,
            interrupted_save,
            autosave_dir: dir.to_owned(),
            journal,
            project_id: info.project_id,
            last_rev,
        });
    }
    out
}

/// A loaded recovery: the snapshot Document plus the valid journal lines to replay.
#[derive(Clone, Debug)]
pub struct RecoveryPlan {
    /// The snapshot (rev = snapshot rev).
    pub snapshot: Document,
    /// Valid journal lines, in order.
    pub lines: Vec<JournalLine>,
    /// Why reading stopped early (torn tail, CRC), if it did (`W0840`).
    pub stopped: Option<Diagnostic>,
}

/// Outcome of [`RecoveryPlan::replay`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplayReport {
    /// Lines applied.
    pub applied: u32,
    /// Rev after the last applied line (`None` if none applied).
    pub last_rev: Option<DocRev>,
    /// `W0840` when replay stopped early.
    pub diagnostics: Vec<Diagnostic>,
}

/// Builds the `W0840` diagnostic for a journal stop.
#[must_use]
pub fn journal_stop_diagnostic(path: &Path, err: &JournalError) -> Diagnostic {
    let line = err
        .line()
        .map_or_else(String::new, |l| format!(" at line {l}"));
    Diagnostic::warning(
        "W0840",
        format!("journal replay stopped{line}: {err}; later edits are not recovered"),
    )
    .with_target(path.to_string_lossy().into_owned())
}

impl RecoveryPlan {
    /// Re-applies the journal lines in order through `apply`, stopping at the first failure
    /// (`W0840` with the line number). `apply` receives each line and must apply its commands
    /// as one envelope with the undo policy of its tag.
    pub fn replay<F>(&self, mut apply: F) -> ReplayReport
    where
        F: FnMut(&JournalLine) -> Result<(), String>,
    {
        let mut report = ReplayReport::default();
        report.diagnostics.extend(self.stopped.clone());
        for (i, line) in self.lines.iter().enumerate() {
            if let Err(msg) = apply(line) {
                report.diagnostics.push(Diagnostic::warning(
                    "W0840",
                    format!(
                        "journal replay stopped at line {} (rev {}): {msg}; later edits are not recovered",
                        i + 2,
                        line.rev.0
                    ),
                ));
                break;
            }
            report.applied += 1;
            report.last_rev = Some(line.rev);
        }
        report
    }

    /// The journal tail that rebuilds the undo stack: the last `n` lines tagged
    /// `record`/`undo`/`redo` (`autosave.undo_restore`, default 200), in order.
    #[must_use]
    pub fn undo_tail(&self, n: usize) -> Vec<&JournalLine> {
        let mut tail: Vec<&JournalLine> = self
            .lines
            .iter()
            .rev()
            .filter(|l| l.undo != JournalUndoTag::Skip)
            .take(n)
            .collect();
        tail.reverse();
        tail
    }
}

/// Default number of journal entries restored into the undo log (06 §19.4).
pub const UNDO_RESTORE_DEFAULT: usize = 200;

/// Removes snapshots beyond the newest `keep` (and their journals) from `dir`.
///
/// # Errors
/// I/O errors.
pub fn prune_snapshots(dir: &Path, keep: usize) -> io::Result<usize> {
    let snaps = list_snapshots(dir);
    let mut removed = 0;
    for (rev, path) in snaps.into_iter().skip(keep.max(1)) {
        fs::remove_dir_all(&path)?;
        match fs::remove_file(dir.join(autosave::journal_file_name(rev))) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        removed += 1;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_archive_previous_artifacts() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join(".autosave");
        let s1 = begin_session(&dir, None).unwrap();
        fs::create_dir_all(dir.join(autosave::snapshot_dir_name(3))).unwrap();
        fs::write(dir.join(autosave::journal_file_name(3)), b"x").unwrap();
        record_save(&dir, "SAVE1", DocRev(3), canon::file_digest(b"")).unwrap();
        write_clean_marker(&dir).unwrap();
        assert!(has_clean_marker(&dir));
        let s2 = begin_session(&dir, None).unwrap();
        assert_ne!(s1.session, s2.session);
        assert!(!has_clean_marker(&dir));
        assert_eq!(s2.last_save.as_ref().unwrap().save_id, "SAVE1");
        assert!(list_snapshots(&dir).is_empty());
        assert!(
            dir.join("prev-session")
                .join(autosave::snapshot_dir_name(3))
                .is_dir()
        );
        assert!(
            dir.join("prev-session")
                .join(autosave::journal_file_name(3))
                .is_file()
        );
    }

    #[test]
    fn prune_keeps_newest() {
        let d = tempfile::tempdir().unwrap();
        for rev in [1u64, 5, 9, 12] {
            fs::create_dir_all(d.path().join(autosave::snapshot_dir_name(rev))).unwrap();
            fs::write(d.path().join(autosave::journal_file_name(rev)), b"").unwrap();
        }
        assert_eq!(prune_snapshots(d.path(), 2).unwrap(), 2);
        let left: Vec<u64> = list_snapshots(d.path()).into_iter().map(|s| s.0).collect();
        assert_eq!(left, vec![12, 9]);
        assert!(!d.path().join(autosave::journal_file_name(1)).exists());
    }

    #[test]
    fn clean_marker_suppresses_candidates() {
        let d = tempfile::tempdir().unwrap();
        write_clean_marker(d.path()).unwrap();
        assert!(candidates(d.path(), None).is_empty());
    }
}
