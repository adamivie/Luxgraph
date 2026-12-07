//! [`PersistWorker`]: the save/autosave worker thread (01 §16.6, 06 §18.3/§19).
//!
//! Control sends [`PersistJob`]s over a bounded crossbeam channel (`try_send`; Control never
//! blocks) and receives [`PersistEvent`]s on another, which it `select!`s alongside C5.
//!
//! * Saves are latest-wins: when a save starts, jobs already queued are drained; if a newer
//!   save is among them the older one is answered with [`SaveError::Superseded`].
//! * The worker owns the project lock of the open project (taken out of [`LoadedProject`] on
//!   open) and refreshes its heartbeat every [`HEARTBEAT_EVERY`].
//! * The worker owns the autosave journal: [`PersistJob::Snapshot`] writes a snapshot and
//!   starts a new journal continuing it; [`PersistJob::Journal`] appends lines, fsynced per
//!   `journal_fsync_ms`.
//! * Autosave failures never block anything: the worker falls back to
//!   `<data_dir>/autosave/<project_id>` and reports a [`PersistEvent::Warning`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use lux_core::id::ProjectId;
use lux_core::{Diagnostic, DocRev};
use lux_model::Document;

use crate::journal::{JournalHeader, JournalLine, JournalWriter};
use crate::layout::autosave;
use crate::lock::{HEARTBEAT_EVERY, LockOutcome, ProjectLock};
use crate::recovery::{self, RecoveryCandidate, RecoveryPlan};
use crate::store::{
    LoadError, LoadedProject, OpenOpts, ProjectDigest, ProjectLocation, ProjectStore, SaveError,
    SaveOpts, SaveReport,
};

/// Diagnostic code for autosave / journal / lock-maintenance failures (01 §19.6 `health`
/// warning; the engine keeps running).
pub const AUTOSAVE_WARNING: &str = "W0833";

/// Work for the persistence thread.
#[derive(Debug)]
#[non_exhaustive]
pub enum PersistJob {
    /// Open a project. On success the worker keeps the project lock and the event's
    /// [`LoadedProject::lock`] is `None`; any previously open project is closed first.
    Open {
        /// Path.
        path: PathBuf,
        /// Options.
        opts: OpenOpts,
        /// Correlation id echoed in the event.
        req: u64,
    },
    /// Create a new project from the built-in blank template at `path` (directory or `.zip`
    /// per its extension) and open it; answered with [`PersistEvent::Opened`].
    Create {
        /// Path.
        path: PathBuf,
        /// Project name.
        name: String,
        /// Correlation id echoed in the event.
        req: u64,
    },
    /// Save an O(1) snapshot of the document.
    Save {
        /// Snapshot.
        doc: Box<Document>,
        /// Target.
        target: ProjectLocation,
        /// Digests from open / last save.
        last: ProjectDigest,
        /// Options.
        opts: SaveOpts,
        /// Correlation id.
        req: u64,
    },
    /// Save to a new location; the worker then locks the new location.
    SaveAs {
        /// Snapshot.
        doc: Box<Document>,
        /// Current location (embedded blobs are copied from there); `None` for untitled.
        from: Option<ProjectLocation>,
        /// Target path (directory or zip per `opts.format`).
        path: PathBuf,
        /// Options.
        opts: SaveOpts,
        /// Correlation id.
        req: u64,
    },
    /// Start a new autosave session in `dir` (after open, create or save-as; untitled projects
    /// use [`ProjectStore::new_untitled_autosave_dir`]).
    BeginAutosave {
        /// Autosave directory.
        dir: PathBuf,
        /// Project id.
        project_id: ProjectId,
    },
    /// Write an autosave snapshot and rotate the journal.
    Snapshot {
        /// Snapshot.
        doc: Box<Document>,
        /// Autosave directory.
        dir: PathBuf,
    },
    /// Append journal lines (batched by Control).
    Journal(Vec<JournalLine>),
    /// Read an autosave snapshot and its journal ([`ProjectStore::load_recovery`]); answered
    /// with [`PersistEvent::RecoveryLoaded`]. Replaying it is the caller's job (it owns the
    /// command processor).
    LoadRecovery {
        /// The candidate (from [`LoadedProject::recovery`]).
        candidate: Box<RecoveryCandidate>,
        /// Correlation id echoed in the event.
        req: u64,
    },
    /// Close the open project: flush the journal, write the clean marker, release the lock.
    Close {
        /// Correlation id.
        req: u64,
    },
    /// Clean shutdown: close the open project (if any) and exit.
    Shutdown,
    /// Unclean stop (the engine restarts itself after a failure): flush and fsync the journal
    /// and release the lock, but write **no** clean marker, so the next open recovers the
    /// unsaved edits from the autosave; then exit.
    Suspend,
}

/// Results back to Control.
#[derive(Debug)]
#[non_exhaustive]
pub enum PersistEvent {
    /// Open finished.
    Opened {
        /// Correlation id.
        req: u64,
        /// Result.
        result: Result<Box<LoadedProject>, LoadError>,
    },
    /// Save finished (`project.saved` notification).
    Saved {
        /// Correlation id.
        req: u64,
        /// Result.
        result: Result<SaveReport, SaveError>,
    },
    /// Save-as finished.
    SavedAs {
        /// Correlation id.
        req: u64,
        /// Result: report and the new location.
        result: Result<(SaveReport, ProjectLocation), SaveError>,
    },
    /// Autosave snapshot written at `rev`.
    Snapshotted {
        /// Rev.
        rev: DocRev,
        /// Snapshot directory (may be the fallback location).
        dir: PathBuf,
    },
    /// A recovery plan was read.
    RecoveryLoaded {
        /// Correlation id.
        req: u64,
        /// Result.
        result: Result<Box<RecoveryPlan>, LoadError>,
    },
    /// The project was closed.
    Closed {
        /// Correlation id.
        req: u64,
    },
    /// Non-fatal persistence warning (journal fsync failure, autosave fallback location …).
    Warning(Diagnostic),
}

/// Handle to the persistence thread.
#[derive(Debug)]
pub struct PersistWorker {
    jobs: Sender<PersistJob>,
    events: Receiver<PersistEvent>,
    thread: Option<JoinHandle<()>>,
}

impl PersistWorker {
    /// Spawn the thread (`lux-persist`), with a job queue of `capacity`.
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn(store: Arc<ProjectStore>, capacity: usize) -> std::io::Result<Self> {
        let (jobs, job_rx) = crossbeam_channel::bounded(capacity.max(1));
        // Events are unbounded: Control drains them every tick and they are few.
        let (event_tx, events) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("lux-persist".into())
            .spawn(move || {
                let mut state = State::new(store, event_tx);
                state.run(&job_rx);
            })?;
        Ok(Self {
            jobs,
            events,
            thread: Some(thread),
        })
    }

    /// Submit a job without blocking.
    ///
    /// # Errors
    /// Gives the job back if the queue is full or the thread is gone.
    pub fn submit(&self, job: PersistJob) -> Result<(), Box<PersistJob>> {
        self.jobs
            .try_send(job)
            .map_err(|e| Box::new(e.into_inner()))
    }

    /// Event receiver (Control `select!`s it).
    #[must_use]
    pub fn events(&self) -> &Receiver<PersistEvent> {
        &self.events
    }

    /// Send `Shutdown` and join.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Send [`PersistJob::Suspend`] (no clean marker: the next open recovers) and join.
    pub fn suspend(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.jobs.send(PersistJob::Suspend);
            let _ = t.join();
        }
    }

    fn stop(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = self.jobs.send(PersistJob::Shutdown);
            let _ = t.join();
        }
    }
}

impl Drop for PersistWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Autosave state of the open project.
struct Autosave {
    dir: PathBuf,
    project_id: ProjectId,
    journal: Option<JournalWriter>,
    /// Lines dropped because no snapshot has been written yet (reported once).
    warned_no_journal: bool,
}

struct State {
    store: Arc<ProjectStore>,
    events: Sender<PersistEvent>,
    lock: Option<ProjectLock>,
    location: Option<ProjectLocation>,
    autosave: Option<Autosave>,
    next_heartbeat: Instant,
    backlog: VecDeque<PersistJob>,
}

impl State {
    fn new(store: Arc<ProjectStore>, events: Sender<PersistEvent>) -> Self {
        Self {
            store,
            events,
            lock: None,
            location: None,
            autosave: None,
            next_heartbeat: Instant::now() + HEARTBEAT_EVERY,
            backlog: VecDeque::new(),
        }
    }

    fn emit(&self, e: PersistEvent) {
        // Control gone: nothing to tell.
        let _ = self.events.send(e);
    }

    fn warn(&self, msg: String) {
        tracing::warn!(target: "lux_persist", "{msg}");
        self.emit(PersistEvent::Warning(Diagnostic::warning(
            AUTOSAVE_WARNING,
            msg,
        )));
    }

    fn next_deadline(&self) -> Instant {
        let mut d = self.next_heartbeat;
        if let Some(j) = self.autosave.as_ref().and_then(|a| a.journal.as_ref())
            && let Some(t) = j.next_sync_due()
        {
            d = d.min(t);
        }
        d
    }

    fn run(&mut self, rx: &Receiver<PersistJob>) {
        loop {
            let job = if let Some(j) = self.backlog.pop_front() {
                Some(j)
            } else {
                let timeout = self
                    .next_deadline()
                    .saturating_duration_since(Instant::now());
                match rx.recv_timeout(timeout) {
                    Ok(j) => Some(j),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => {
                        self.close_project();
                        return;
                    }
                }
            };
            if let Some(job) = job
                && !self.handle(job, rx)
            {
                return;
            }
            self.tick();
        }
    }

    /// Periodic work: lock heartbeat and journal fsync.
    fn tick(&mut self) {
        let now = Instant::now();
        if now >= self.next_heartbeat {
            self.next_heartbeat = now + HEARTBEAT_EVERY;
            if let Some(lock) = &mut self.lock
                && let Err(e) = lock.heartbeat()
            {
                self.lock = None;
                self.warn(format!(
                    "the project lock could not be refreshed ({e}); another engine may have \
                     taken over the project"
                ));
            }
        }
        let mut failure = None;
        if let Some(j) = self.autosave.as_mut().and_then(|a| a.journal.as_mut())
            && let Err(e) = j.sync_if_due(now)
        {
            failure = Some(e.to_string());
        }
        if let Some(msg) = failure {
            self.warn(format!("autosave journal fsync failed: {msg}"));
        }
    }

    /// Handles one job; returns `false` on shutdown.
    fn handle(&mut self, job: PersistJob, rx: &Receiver<PersistJob>) -> bool {
        match job {
            PersistJob::Open { path, opts, req } => self.open(&path, &opts, req),
            PersistJob::Create { path, name, req } => self.create(&path, &name, req),
            PersistJob::Save {
                doc,
                target,
                last,
                opts,
                req,
            } => {
                self.backlog.extend(rx.try_iter());
                let superseded = self
                    .backlog
                    .iter()
                    .any(|j| matches!(j, PersistJob::Save { target: t, .. } if *t == target));
                let result = if superseded {
                    Err(SaveError::Superseded)
                } else if self.lock.is_none() && self.location.as_ref() == Some(&target) {
                    Err(SaveError::ReadOnly)
                } else {
                    self.store.save(&doc, &target, &last, &opts)
                };
                self.emit(PersistEvent::Saved { req, result });
            }
            PersistJob::SaveAs {
                doc,
                from,
                path,
                opts,
                req,
            } => self.save_as(&doc, from.as_ref(), &path, &opts, req),
            PersistJob::BeginAutosave { dir, project_id } => self.begin_autosave(dir, project_id),
            PersistJob::Snapshot { doc, dir } => self.snapshot(&doc, dir),
            PersistJob::Journal(lines) => self.journal(&lines),
            PersistJob::LoadRecovery { candidate, req } => {
                let result = self.store.load_recovery(&candidate).map(Box::new);
                self.emit(PersistEvent::RecoveryLoaded { req, result });
            }
            PersistJob::Close { req } => {
                self.close_project();
                self.emit(PersistEvent::Closed { req });
            }
            PersistJob::Shutdown => {
                self.close_project();
                return false;
            }
            PersistJob::Suspend => {
                self.finish_journal();
                self.autosave = None;
                if let Some(lock) = self.lock.take()
                    && let Err(e) = lock.release()
                {
                    self.warn(format!("could not release the project lock: {e}"));
                }
                self.location = None;
                return false;
            }
        }
        true
    }

    fn open(&mut self, path: &Path, opts: &OpenOpts, req: u64) {
        let result = self.store.open(path, opts).map(|mut loaded| {
            self.close_project();
            self.lock = loaded.lock.take();
            self.location = Some(loaded.location.clone());
            self.next_heartbeat = Instant::now() + HEARTBEAT_EVERY;
            Box::new(loaded)
        });
        self.emit(PersistEvent::Opened { req, result });
    }

    fn create(&mut self, path: &Path, name: &str, req: u64) {
        let result = self
            .store
            .create(path, name)
            .map_err(|e| LoadError::Io {
                path: path.display().to_string(),
                msg: e.to_string(),
            })
            .map(|mut loaded| {
                self.close_project();
                self.lock = loaded.lock.take();
                self.location = Some(loaded.location.clone());
                self.next_heartbeat = Instant::now() + HEARTBEAT_EVERY;
                Box::new(loaded)
            });
        self.emit(PersistEvent::Opened { req, result });
    }

    fn save_as(
        &mut self,
        doc: &Document,
        from: Option<&ProjectLocation>,
        path: &Path,
        opts: &SaveOpts,
        req: u64,
    ) {
        let result = self.store.save_as(doc, from, path, opts);
        if let Ok((_, loc)) = &result {
            match ProjectLock::acquire(&loc.lock_root(), false) {
                Ok((Some(lock), LockOutcome::Acquired { .. })) => {
                    if let Some(old) = self.lock.take() {
                        let _ = old.release();
                    }
                    self.lock = Some(lock);
                }
                Ok((_, LockOutcome::HeldBy(holder))) => {
                    self.warn(format!(
                        "saved, but the new location is locked by {holder}; edits continue \
                         read-only there"
                    ));
                }
                Ok((None, _)) => {}
                Err(e) => self.warn(format!("saved, but the new location cannot be locked: {e}")),
            }
            self.location = Some(loc.clone());
        }
        self.emit(PersistEvent::SavedAs { req, result });
    }

    fn begin_autosave(&mut self, dir: PathBuf, project_id: ProjectId) {
        self.finish_journal();
        let dir = match recovery::begin_session(&dir, Some(project_id)) {
            Ok(_) => dir,
            Err(e) => {
                let fallback = self.store.fallback_autosave_dir(project_id);
                self.warn(format!(
                    "autosave location {} is not writable ({e}); using {}",
                    dir.display(),
                    fallback.display()
                ));
                if let Err(e) = recovery::begin_session(&fallback, Some(project_id)) {
                    self.warn(format!("autosave is unavailable: {e}"));
                }
                fallback
            }
        };
        self.autosave = Some(Autosave {
            dir,
            project_id,
            journal: None,
            warned_no_journal: false,
        });
    }

    fn snapshot(&mut self, doc: &Document, dir: PathBuf) {
        let project_id = doc.project.id;
        let same = self
            .autosave
            .as_ref()
            .is_some_and(|a| a.project_id == project_id && (a.dir == dir || a.journal.is_some()));
        if !same {
            self.begin_autosave(dir, project_id);
        }
        let Some(target) = self.autosave.as_ref().map(|a| a.dir.clone()) else {
            return;
        };
        let written = match self.store.write_snapshot(doc, &target) {
            Ok(d) => Some(d),
            Err(e) => {
                let fallback = self.store.fallback_autosave_dir(project_id);
                if fallback == target {
                    self.warn(format!("autosave snapshot failed: {e}"));
                    None
                } else {
                    self.warn(format!(
                        "autosave snapshot in {} failed ({e}); using {}",
                        target.display(),
                        fallback.display()
                    ));
                    self.begin_autosave(fallback.clone(), project_id);
                    match self.store.write_snapshot(doc, &fallback) {
                        Ok(d) => Some(d),
                        Err(e) => {
                            self.warn(format!("autosave snapshot failed: {e}"));
                            None
                        }
                    }
                }
            }
        };
        let Some(snap_dir) = written else { return };
        // Rotate the journal: the new one continues this snapshot.
        self.finish_journal();
        let fsync_ms = self.store.config().journal_fsync_ms;
        let app = self.store.config().app_version.clone();
        let mut failure = None;
        if let Some(a) = self.autosave.as_mut() {
            let path = a.dir.join(autosave::journal_file_name(doc.rev.0));
            match JournalWriter::create(
                &path,
                &JournalHeader::new(project_id, doc.rev, &app),
                fsync_ms,
            ) {
                Ok(j) => {
                    a.journal = Some(j);
                    a.warned_no_journal = false;
                }
                Err(e) => failure = Some(e.to_string()),
            }
        }
        if let Some(msg) = failure {
            self.warn(format!("autosave journal could not be created: {msg}"));
        }
        self.emit(PersistEvent::Snapshotted {
            rev: doc.rev,
            dir: snap_dir,
        });
    }

    fn journal(&mut self, lines: &[JournalLine]) {
        let now = Instant::now();
        let mut failure = None;
        let mut no_journal = false;
        match self.autosave.as_mut() {
            Some(a) => match a.journal.as_mut() {
                Some(j) => {
                    for line in lines {
                        if let Err(e) = j.append(line, now) {
                            failure = Some(e.to_string());
                            break;
                        }
                    }
                    // One write per batch: a crashed process loses nothing already
                    // journaled (the fsync policy covers power loss).
                    if failure.is_none()
                        && let Err(e) = j.flush()
                    {
                        failure = Some(e.to_string());
                    }
                }
                None => {
                    no_journal = !a.warned_no_journal;
                    a.warned_no_journal = true;
                }
            },
            None => no_journal = true,
        }
        if let Some(msg) = failure {
            if let Some(a) = self.autosave.as_mut() {
                a.journal = None;
            }
            self.warn(format!(
                "autosave journal write failed ({msg}); journaling resumes at the next snapshot"
            ));
        } else if no_journal && !lines.is_empty() {
            self.warn(
                "journal lines received before the first autosave snapshot; they are not \
                 recoverable"
                    .into(),
            );
        }
    }

    fn finish_journal(&mut self) {
        let mut failure = None;
        if let Some(j) = self.autosave.as_mut().and_then(|a| a.journal.as_mut())
            && let Err(e) = j.sync()
        {
            failure = Some(e.to_string());
        }
        if let Some(a) = self.autosave.as_mut() {
            a.journal = None;
        }
        if let Some(msg) = failure {
            self.warn(format!("autosave journal fsync failed: {msg}"));
        }
    }

    /// Flushes the journal, writes the clean marker and releases the lock.
    fn close_project(&mut self) {
        self.finish_journal();
        if let Some(a) = self.autosave.take()
            && let Err(e) = recovery::write_clean_marker(&a.dir)
        {
            self.warn(format!("could not write the autosave clean marker: {e}"));
        }
        if let Some(lock) = self.lock.take()
            && let Err(e) = lock.release()
        {
            self.warn(format!("could not release the project lock: {e}"));
        }
        self.location = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StoreConfig;
    use std::time::Duration;

    fn store(tmp: &Path) -> Arc<ProjectStore> {
        Arc::new(ProjectStore::with_config(
            crate::migrate::MigrationRegistry::builtin(),
            StoreConfig {
                data_dir: tmp.join("data"),
                cache_dir: tmp.join("cache"),
                ..StoreConfig::default()
            },
        ))
    }

    fn recv(w: &PersistWorker) -> PersistEvent {
        w.events()
            .recv_timeout(Duration::from_secs(20))
            .expect("event")
    }

    #[test]
    fn open_save_snapshot_close() {
        let tmp = tempfile::tempdir().unwrap();
        let st = store(tmp.path());
        let path = tmp.path().join("show.lux");
        let created = st.create(&path, "Show").unwrap();
        let loc = created.location.clone();
        let dir = created.autosave_dir.clone();
        drop(created);

        let w = PersistWorker::spawn(st.clone(), 8).unwrap();
        w.submit(PersistJob::Open {
            path: path.clone(),
            opts: OpenOpts::default(),
            req: 1,
        })
        .unwrap();
        let PersistEvent::Opened { req: 1, result } = recv(&w) else {
            panic!("expected Opened")
        };
        let loaded = result.unwrap();
        assert!(loaded.lock.is_none(), "the worker keeps the lock");
        assert!(!loaded.read_only);
        assert!(crate::lock::read_holder(&path).is_some_and(|h| h.is_ours()));

        w.submit(PersistJob::BeginAutosave {
            dir: dir.clone(),
            project_id: loaded.doc.project.id,
        })
        .unwrap();
        let mut doc = loaded.doc.clone();
        doc.rev = DocRev(3);
        w.submit(PersistJob::Snapshot {
            doc: Box::new(doc.clone()),
            dir: dir.clone(),
        })
        .unwrap();
        let PersistEvent::Snapshotted { rev, dir: snap } = recv(&w) else {
            panic!("expected Snapshotted")
        };
        assert_eq!(rev, DocRev(3));
        assert!(snap.join(autosave::SNAPSHOT_JSON).is_file());
        assert!(dir.join(autosave::journal_file_name(3)).is_file());

        doc.project.name = "Renamed".into();
        w.submit(PersistJob::Save {
            doc: Box::new(doc),
            target: loc,
            last: loaded.digest.clone(),
            opts: SaveOpts::default(),
            req: 2,
        })
        .unwrap();
        let PersistEvent::Saved { req: 2, result } = recv(&w) else {
            panic!("expected Saved")
        };
        assert_eq!(result.unwrap().files_written, 1);

        w.submit(PersistJob::Close { req: 3 }).unwrap();
        assert!(matches!(recv(&w), PersistEvent::Closed { req: 3 }));
        assert!(recovery::has_clean_marker(&dir));
        assert!(crate::lock::read_holder(&path).is_none());
        w.shutdown();
    }

    #[test]
    fn older_save_is_superseded() {
        let tmp = tempfile::tempdir().unwrap();
        let st = store(tmp.path());
        let path = tmp.path().join("a.lux");
        let created = st.create(&path, "A").unwrap();
        let loc = created.location.clone();
        let digest = created.digest.clone();
        let doc = created.doc.clone();
        drop(created);
        // Drive the loop on this thread with the queue pre-filled (deterministic).
        let (job_tx, job_rx) = crossbeam_channel::unbounded();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        for req in 1..=2 {
            let mut d = doc.clone();
            d.project.name = format!("v{req}");
            job_tx
                .send(PersistJob::Save {
                    doc: Box::new(d),
                    target: loc.clone(),
                    last: digest.clone(),
                    opts: SaveOpts::default(),
                    req,
                })
                .unwrap();
        }
        job_tx.send(PersistJob::Shutdown).unwrap();
        State::new(st, ev_tx).run(&job_rx);
        let saved: Vec<_> = ev_rx
            .try_iter()
            .filter_map(|e| match e {
                PersistEvent::Saved { req, result } => Some((req, result)),
                _ => None,
            })
            .collect();
        assert_eq!(saved.len(), 2);
        assert!(matches!(saved[0], (1, Err(SaveError::Superseded))));
        assert!(matches!(saved[1], (2, Ok(_))));
        let text = std::fs::read_to_string(path.join("project.json")).unwrap();
        assert!(text.contains("\"v2\""), "{text}");
    }
}
