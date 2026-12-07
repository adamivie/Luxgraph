//! [`ProjectStore`]: open / save / snapshot (06 §18).
//!
//! All methods are blocking and run on a Worker (the [`PersistWorker`](crate::PersistWorker)
//! thread or a rayon pool); Control never blocks on them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lux_core::{Diagnostic, DocRev};
use lux_model::Document;
use serde::{Deserialize, Serialize};

use crate::asset::AssetStore;
use crate::canon::Digest;
use crate::lock::LockHolder;
use crate::migrate::{MigrationRegistry, MigrationReport};
use crate::recovery::RecoveryCandidate;

/// Where a project lives.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjectLocation {
    /// A `.lux` directory.
    Dir {
        /// Path.
        path: PathBuf,
    },
    /// A zipped `.lux` file extracted into a working directory (06 §16.10).
    Zip {
        /// The zip file.
        file: PathBuf,
        /// Extracted working copy.
        workdir: PathBuf,
    },
}

impl ProjectLocation {
    /// Directory that holds the working files.
    #[must_use]
    pub fn root(&self) -> &Path {
        match self {
            Self::Dir { path } => path,
            Self::Zip { workdir, .. } => workdir,
        }
    }
}

/// Open options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenOpts {
    /// Take over a fresh lock held by another engine (`--force`).
    pub force: bool,
    /// Open read-only regardless of lock / permissions.
    pub read_only: bool,
    /// Verify every embedded blob's sha256 in the background (default: quick size check only).
    pub full_verify: bool,
}

/// Save options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveOpts {
    /// Run asset GC after the save (`gc_on_save`).
    pub gc: bool,
    /// Write `.gitignore` / `.gitattributes` if absent.
    pub vcs_files: bool,
    /// Rewrite every file even if its digest is unchanged.
    pub force_all: bool,
}

/// C-9 project digest: sha256 over sorted `(relative_path, file_digest)` plus the per-file map
/// (kept by Control to skip unchanged files on the next save).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectDigest {
    /// Whole-project digest.
    pub project: Option<Digest>,
    /// Per-file digests.
    pub files: std::collections::BTreeMap<String, Digest>,
}

/// What open found and repaired.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadReport {
    /// Migrations applied.
    pub migrations: MigrationReport,
    /// Repairs, missing assets, unknown files, newer-minor warnings, interrupted save (W0830).
    pub diagnostics: Vec<Diagnostic>,
}

/// An opened project (06 §18.1).
#[derive(Clone, Debug)]
pub struct LoadedProject {
    /// The document (rev 0).
    pub doc: Document,
    /// Location.
    pub location: ProjectLocation,
    /// Report.
    pub report: LoadReport,
    /// Digests of the files as read.
    pub digest: ProjectDigest,
    /// Set when an autosave is newer than the saved project.
    pub recovery: Option<RecoveryCandidate>,
    /// Location not writable or locked by another engine.
    pub read_only: bool,
}

/// Result of a save.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SaveReport {
    /// Save id (ULID).
    pub save_id: lux_commands::AnyId,
    /// Rev that was saved.
    pub rev: DocRev,
    /// Files written (changed).
    pub files_written: u32,
    /// Files deleted.
    pub files_deleted: u32,
    /// Bytes written.
    pub bytes: u64,
    /// Wall time.
    pub duration: Duration,
    /// New per-file digests (Control replaces its cached digest).
    #[serde(skip)]
    pub digest: ProjectDigest,
}

/// Fatal open error (06 §18.4). Mapped into `LuxError::ProjectLoad` at the API boundary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoadError {
    /// Not a project.
    #[error("not a LuxGraph project: {path}")]
    NotAProject {
        /// Path.
        path: String,
    },
    /// `app.min_version` too new.
    #[error("project requires LuxGraph >= {required}")]
    TooNew {
        /// Required app version.
        required: String,
        /// `(kind, version)` pairs that are too new.
        kinds: Vec<(String, String)>,
    },
    /// Newer major version of a kind.
    #[error("{kind}@{version} is newer than supported {supported}")]
    NewerMajor {
        /// Kind.
        kind: String,
        /// Version.
        version: String,
        /// Supported.
        supported: String,
    },
    /// No migration path.
    #[error("no migration path for {kind} from {from}")]
    NoMigration {
        /// Kind.
        kind: String,
        /// From.
        from: String,
    },
    /// JSON error in an essential file.
    #[error("JSON error in {file} at {pointer}: {msg}")]
    Json {
        /// File.
        file: String,
        /// JSON pointer.
        pointer: String,
        /// Message.
        msg: String,
    },
    /// Limit exceeded.
    #[error("limit exceeded: {what}")]
    Limit {
        /// What.
        what: String,
    },
    /// Container error (zip slip, bomb, corrupt zip).
    #[error("container error: {msg}")]
    Container {
        /// Message.
        msg: String,
    },
    /// Locked by another engine (open read-only or pass `force`).
    #[error("project is locked by {holder}")]
    Locked {
        /// Holder.
        holder: LockHolder,
    },
    /// I/O.
    #[error("I/O: {msg} ({path})")]
    Io {
        /// Path.
        path: String,
        /// Message.
        msg: String,
    },
}

/// Save failure. Existing project files are untouched (only `.tmp` files may remain).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SaveError {
    /// I/O failure (disk full, permission denied).
    #[error("I/O: {msg} ({path})")]
    Io {
        /// Path.
        path: String,
        /// Message.
        msg: String,
    },
    /// Canonical serialization failed (`E0803` non-finite float …).
    #[error("serialization failed for {file}: {msg}")]
    Serialize {
        /// File.
        file: String,
        /// Message.
        msg: String,
    },
    /// The project was opened read-only.
    #[error("project is read-only")]
    ReadOnly,
}

/// The persistence entry point (06 §18.1).
pub struct ProjectStore {
    assets: Arc<dyn AssetStore>,
    registry: &'static MigrationRegistry,
}

impl std::fmt::Debug for ProjectStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectStore")
            .field("registry", self.registry)
            .finish_non_exhaustive()
    }
}

impl ProjectStore {
    /// New store over an asset store and migration registry.
    #[must_use]
    pub fn new(assets: Arc<dyn AssetStore>, registry: &'static MigrationRegistry) -> Self {
        Self { assets, registry }
    }

    /// Asset store.
    #[must_use]
    pub fn assets(&self) -> &Arc<dyn AssetStore> {
        &self.assets
    }

    /// Open a project (06 §18.2).
    ///
    /// # Errors
    /// [`LoadError`] only for unrecoverable containers / versions / essential files.
    pub fn open(&self, path: &Path, opts: &OpenOpts) -> Result<LoadedProject, LoadError> {
        let _ = (path, opts);
        unimplemented!("owner: persistence agent")
    }

    /// Create a new empty project at `path` and open it.
    ///
    /// # Errors
    /// [`SaveError`] if the directory cannot be created.
    pub fn create(&self, path: &Path, name: &str) -> Result<LoadedProject, SaveError> {
        let _ = (path, name);
        unimplemented!("owner: persistence agent")
    }

    /// Save (06 §18.3): canonical files, digest diff, `saving.json` marker, atomic renames.
    ///
    /// # Errors
    /// [`SaveError`].
    pub fn save(
        &self,
        doc: &Document,
        target: &ProjectLocation,
        last: &ProjectDigest,
        opts: &SaveOpts,
    ) -> Result<SaveReport, SaveError> {
        let _ = (doc, target, last, opts);
        unimplemented!("owner: persistence agent")
    }

    /// Save to a new directory (`project.save_as`, directory format in M1).
    ///
    /// # Errors
    /// [`SaveError`].
    pub fn save_as(
        &self,
        doc: &Document,
        path: &Path,
        opts: &SaveOpts,
    ) -> Result<SaveReport, SaveError> {
        let _ = (doc, path, opts);
        unimplemented!("owner: persistence agent")
    }

    /// Write an autosave snapshot (06 §19.1) into the autosave directory.
    ///
    /// # Errors
    /// [`SaveError`].
    pub fn write_snapshot(
        &self,
        doc: &Document,
        autosave_dir: &Path,
    ) -> Result<PathBuf, SaveError> {
        let _ = (doc, autosave_dir);
        unimplemented!("owner: persistence agent")
    }

    /// Read a snapshot directory back.
    ///
    /// # Errors
    /// [`LoadError`].
    pub fn read_snapshot(&self, dir: &Path) -> Result<Document, LoadError> {
        let _ = dir;
        unimplemented!("owner: persistence agent")
    }

    /// Recovery candidates for a location (06 §19.4).
    #[must_use]
    pub fn recovery_candidates(&self, loc: &ProjectLocation) -> Vec<RecoveryCandidate> {
        let _ = loc;
        unimplemented!("owner: persistence agent")
    }
}
