//! [`PersistWorker`]: the save/autosave worker thread (01 §16.6, 06 §18.3/§19).
//!
//! Control sends [`PersistJob`]s over a bounded crossbeam channel (`try_send`; Control never
//! blocks) and receives [`PersistEvent`]s on another, which it `select!`s alongside C5.
//! Saves are latest-wins: at most one queued save, holding the newest snapshot.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender};
use lux_core::DocRev;
use lux_model::Document;

use crate::journal::JournalLine;
use crate::store::{
    LoadError, LoadedProject, OpenOpts, ProjectDigest, ProjectLocation, ProjectStore, SaveError,
    SaveOpts, SaveReport,
};

/// Work for the persistence thread.
#[derive(Debug)]
#[non_exhaustive]
pub enum PersistJob {
    /// Open a project.
    Open {
        /// Path.
        path: PathBuf,
        /// Options.
        opts: OpenOpts,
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
    /// Write an autosave snapshot and rotate the journal.
    Snapshot {
        /// Snapshot.
        doc: Box<Document>,
        /// Autosave directory.
        dir: PathBuf,
    },
    /// Append journal lines (batched by Control).
    Journal(Vec<JournalLine>),
    /// Clean shutdown: write the clean marker, release the lock, exit.
    Shutdown,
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
    /// Autosave snapshot written at `rev`.
    Snapshotted {
        /// Rev.
        rev: DocRev,
    },
    /// Non-fatal persistence warning (journal fsync failure, autosave fallback location …).
    Warning(lux_core::Diagnostic),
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
        let _ = (store, capacity);
        unimplemented!("owner: persistence agent")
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
        let _ = self.jobs.send(PersistJob::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
