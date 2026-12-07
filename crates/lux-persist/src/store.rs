//! [`ProjectStore`]: open / save / snapshot (06 §18).
//!
//! All methods are blocking and run on a Worker (the [`PersistWorker`](crate::PersistWorker)
//! thread or a rayon pool); Control never blocks on them.
//!
//! # Open (06 §18.2)
//!
//! 1. Resolve the container: a directory, or a zip extracted into
//!    `<cache_dir>/projects/<project_id>/<ulid>/` (stale working copies of cleanly closed
//!    sessions are removed; crashed ones are offered for recovery). Acquire the project lock
//!    (06 §18.5); a fresh lock of another engine opens read-only (`W0831`) unless forced.
//! 2. Read `project.json` (≤ 1 MiB) and refuse projects requiring a newer app (`E0824`).
//! 3. Read every managed JSON file of the §16.1 layout (limits: 256 MiB per file, depth 128,
//!    2 GiB in total); report later-milestone files (`I0803`) and unknown files (`I0802`),
//!    which are preserved untouched.
//! 4. Migrate (06 §17.2) and decode with repairs ([`crate::codec`]).
//! 5. Check assets (quick: size; full sha256 with [`OpenOpts::full_verify`]): `W0810`/`W0812`.
//! 6. Interrupted save (`saving.json`, `W0830`) and recovery candidates (06 §19.4).
//!
//! Open never fails for repairable content; it fails only for an unreadable container, a newer
//! major version, a corrupt essential file or exceeded limits.
//!
//! # Save (06 §18.3)
//!
//! Canonical files are diffed against the digests from open / the last save; only changed
//! files are written (`<file>.tmp-<save_id>` → fsync → rename → fsync of each touched
//! directory), framed by the `saving.json` marker. Files of removed entities are deleted,
//! corrupt files moved to quarantine, a pre-migration backup is written before the first save
//! of a migrated project, `.gitignore`/`.gitattributes` are generated when absent, and zip
//! projects are repacked atomically. Saving an unchanged project writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use lux_core::{Diagnostic, DocRev, IdGen};
use lux_model::Document;
use serde::{Deserialize, Serialize};

use crate::asset::{AssetStore, FsAssetStore, VerifyMode};
use crate::canon::{self, Digest};
use crate::codec::{self, FileSet, version_key};
use crate::container;
use crate::fsutil::{self, ReadError};
use crate::layout::{self, PathClass, autosave, kind};
use crate::lock::{LockHolder, LockOutcome, ProjectLock};
use crate::migrate::{
    FileEntry, MigrateCx, MigrateError, MigrationRegistry, MigrationReport, ProjectTree,
};
use crate::recovery::{self, RecoveryCandidate, RecoveryPlan, SnapshotInfo};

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

    /// The path the user knows the project by (directory or zip file).
    #[must_use]
    pub fn user_path(&self) -> &Path {
        match self {
            Self::Dir { path } => path,
            Self::Zip { file, .. } => file,
        }
    }

    /// Directory whose `.autosave/lock.json` guards the project (06 §18.5): the project
    /// directory, or for zips the per-project cache directory shared by all working copies
    /// (so two engines on this machine never edit the same zip).
    #[must_use]
    pub fn lock_root(&self) -> PathBuf {
        match self {
            Self::Dir { path } => path.clone(),
            Self::Zip { workdir, .. } => workdir
                .parent()
                .map_or_else(|| workdir.clone(), Path::to_path_buf),
        }
    }

    /// The default autosave directory of a writable project (06 §19.3).
    #[must_use]
    pub fn autosave_dir(&self) -> PathBuf {
        self.root().join(layout::AUTOSAVE_DIR)
    }
}

/// Container format for [`ProjectStore::save_as`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaveFormat {
    /// A `.lux` directory.
    #[default]
    Dir,
    /// A `.lux` zip file.
    Zip,
}

/// Open options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenOpts {
    /// Take over a fresh lock held by another engine (`--force`).
    pub force: bool,
    /// Open read-only regardless of lock / permissions.
    pub read_only: bool,
    /// Verify every embedded blob's sha256 (default: quick size check only).
    pub full_verify: bool,
}

/// Save options.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveOpts {
    /// Run asset GC after the save (`gc_on_save`).
    pub gc: bool,
    /// Write `.gitignore` / `.gitattributes` if absent even when `settings.vcs_files` is off.
    pub vcs_files: bool,
    /// Rewrite every file even if its digest is unchanged.
    pub force_all: bool,
    /// Container format for `save_as` (ignored by `save`).
    pub format: SaveFormat,
}

/// Load limits (06 §16.10, §18.2, 01 §15.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LoadLimits {
    /// Largest JSON file (256 MiB).
    pub max_file_bytes: u64,
    /// Largest `project.json` (1 MiB).
    pub max_project_json_bytes: u64,
    /// Total JSON read per open (2 GiB).
    pub max_total_json_bytes: u64,
    /// Total uncompressed size of a zip project (64 GiB, `max_project_bytes`).
    pub max_project_bytes: u64,
    /// Entries in a zip (100 000).
    pub max_zip_entries: usize,
    /// Largest Deflate ratio of a zip entry (200:1).
    pub max_zip_ratio: u64,
}

impl Default for LoadLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 256 * 1024 * 1024,
            max_project_json_bytes: 1024 * 1024,
            max_total_json_bytes: 2 * 1024 * 1024 * 1024,
            max_project_bytes: 64 * 1024 * 1024 * 1024,
            max_zip_entries: 100_000,
            max_zip_ratio: 200,
        }
    }
}

/// Store configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreConfig {
    /// App version written to `app.saved_by` and checked against `app.min_version`.
    pub app_version: String,
    /// `<data_dir>`: untitled and read-only autosaves live in `<data_dir>/autosave/` (06 §19.3).
    pub data_dir: PathBuf,
    /// `<cache_dir>`: zip working copies live in `<cache_dir>/projects/` (06 §16.10).
    pub cache_dir: PathBuf,
    /// Limits.
    pub limits: LoadLimits,
    /// Autosave snapshots retained (`autosave.keep`, default 10).
    pub autosave_keep: usize,
    /// Journal fsync policy (`autosave.journal_fsync_ms`, default 1000).
    pub journal_fsync_ms: u32,
}

impl Default for StoreConfig {
    fn default() -> Self {
        Self {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            data_dir: crate::dirs::data_dir(),
            cache_dir: crate::dirs::cache_dir(),
            limits: LoadLimits::default(),
            autosave_keep: 10,
            journal_fsync_ms: 1000,
        }
    }
}

/// C-9 project digest: sha256 over sorted `(relative_path, file_digest)` plus the per-file map
/// (kept by Control to skip unchanged files on the next save).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectDigest {
    /// Whole-project digest.
    pub project: Option<Digest>,
    /// Per-file digests.
    pub files: BTreeMap<String, Digest>,
    /// Corrupt managed files skipped at open; moved to `.backup/quarantine/` by the next save.
    pub quarantine: BTreeSet<String>,
    /// Set when open migrated files: the app version that last saved them. The next save writes
    /// a pre-migration backup first (06 §17.2).
    pub migrated_from: Option<String>,
}

impl ProjectDigest {
    fn from_files(files: BTreeMap<String, Digest>) -> Self {
        let project = Some(canon::project_digest(
            files.iter().map(|(k, v)| (k.as_str(), v)),
        ));
        Self {
            project,
            files,
            quarantine: BTreeSet::new(),
            migrated_from: None,
        }
    }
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
#[derive(Debug)]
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
    /// The project lock (held unless read-only). The persistence worker keeps it and refreshes
    /// its heartbeat; dropping it releases the lock.
    pub lock: Option<ProjectLock>,
    /// Where this project's autosaves go (06 §19.3).
    pub autosave_dir: PathBuf,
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
    /// `app.min_version` too new (`E0824`).
    #[error("project requires LuxGraph >= {required}")]
    TooNew {
        /// Required app version.
        required: String,
        /// `(kind, version)` pairs that are too new.
        kinds: Vec<(String, String)>,
    },
    /// Newer major version of a kind (`E0822`).
    #[error("{kind}@{version} is newer than supported {supported}")]
    NewerMajor {
        /// Kind.
        kind: String,
        /// Version.
        version: String,
        /// Supported.
        supported: String,
    },
    /// No migration path (`E0823`).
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
    /// Container error (zip slip, bomb, corrupt zip, corrupt snapshot).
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
    /// A migration failed or the migration registry is inconsistent.
    #[error("migration failed: {msg}")]
    Migration {
        /// Message.
        msg: String,
    },
}

impl LoadError {
    /// The 06 §24 diagnostic code, where one exists.
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::TooNew { .. } => Some("E0824"),
            Self::NewerMajor { .. } => Some("E0822"),
            Self::NoMigration { .. } => Some("E0823"),
            _ => None,
        }
    }

    fn io(path: &Path, e: &std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            msg: e.to_string(),
        }
    }
}

impl From<MigrateError> for LoadError {
    fn from(e: MigrateError) -> Self {
        match e {
            MigrateError::NewerMajor {
                kind,
                version,
                supported,
            } => Self::NewerMajor {
                kind,
                version,
                supported,
            },
            MigrateError::NoPath { kind, from } => Self::NoMigration { kind, from },
            MigrateError::Malformed {
                step,
                file,
                message,
            } => Self::Json {
                file,
                pointer: String::new(),
                msg: format!("migration {step}: {message}"),
            },
            other => Self::Migration {
                msg: other.to_string(),
            },
        }
    }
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
    /// The project was opened read-only, or another engine holds its lock.
    #[error("project is read-only")]
    ReadOnly,
    /// A newer save request replaced this one before it started (latest-wins, 06 §18.3).
    #[error("superseded by a newer save request")]
    Superseded,
    /// The save-as target exists and is not a LuxGraph project.
    #[error("{path} exists and is not a LuxGraph project")]
    TargetExists {
        /// Path.
        path: String,
    },
}

impl SaveError {
    fn io(path: &Path, e: &std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            msg: e.to_string(),
        }
    }
}

impl From<codec::EncodeError> for SaveError {
    fn from(e: codec::EncodeError) -> Self {
        let code = match e.source {
            canon::CanonError::NonFinite { .. } => "E0803: ",
            _ => "",
        };
        Self::Serialize {
            file: e.file,
            msg: format!("{code}{}", e.source),
        }
    }
}

/// `.autosave/saving.json` (06 §18.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavingMarker {
    /// `"luxgraph/saving@1.0.0"`.
    pub schema: String,
    /// Save id.
    pub save_id: String,
    /// RFC 3339 start time.
    pub started: String,
    /// Changed files being written.
    pub files: Vec<String>,
    /// Files being deleted.
    pub deletes: Vec<String>,
}

/// The persistence entry point (06 §18.1).
///
/// One store serves every project: asset stores are bound per location
/// ([`ProjectStore::asset_store`]).
pub struct ProjectStore {
    registry: &'static MigrationRegistry,
    config: StoreConfig,
}

impl std::fmt::Debug for ProjectStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectStore")
            .field("registry", self.registry)
            .field("config", &self.config)
            .finish()
    }
}

/// What reading a project's files produced.
struct ReadTree {
    tree: ProjectTree,
    raw_digests: BTreeMap<String, Digest>,
    diagnostics: Vec<Diagnostic>,
    quarantine: BTreeSet<String>,
}

impl ProjectStore {
    /// New store with the default configuration.
    #[must_use]
    pub fn new(registry: &'static MigrationRegistry) -> Self {
        Self::with_config(registry, StoreConfig::default())
    }

    /// New store with an explicit configuration.
    #[must_use]
    pub fn with_config(registry: &'static MigrationRegistry, config: StoreConfig) -> Self {
        Self { registry, config }
    }

    /// Configuration.
    #[must_use]
    pub fn config(&self) -> &StoreConfig {
        &self.config
    }

    /// The asset store of a project location.
    #[must_use]
    pub fn asset_store(&self, loc: &ProjectLocation) -> Arc<dyn AssetStore> {
        Arc::new(FsAssetStore::new(loc.root()))
    }

    /// Autosave directory for an untitled project (06 §19.3), created.
    ///
    /// # Errors
    /// I/O errors creating the directory.
    pub fn new_untitled_autosave_dir(&self) -> std::io::Result<PathBuf> {
        let dir = self
            .config
            .data_dir
            .join("autosave")
            .join(format!("untitled-{}", IdGen::new().next::<()>()));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// Autosave directory used when the project location is read-only or locked (06 §19.3),
    /// and as the fallback when the primary location fails.
    #[must_use]
    pub fn fallback_autosave_dir(&self, project_id: lux_core::id::ProjectId) -> PathBuf {
        self.config
            .data_dir
            .join("autosave")
            .join(project_id.to_string())
    }

    /// Recovery candidates of untitled projects ("Recover untitled project"), newest first.
    #[must_use]
    pub fn untitled_candidates(&self) -> Vec<RecoveryCandidate> {
        let base = self.config.data_dir.join("autosave");
        let Ok(entries) = fs::read_dir(&base) else {
            return Vec::new();
        };
        let mut out: Vec<RecoveryCandidate> = entries
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("untitled-"))
            })
            .flat_map(|e| recovery::candidates(&e.path(), None).into_iter().take(1))
            .collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.last_at));
        out
    }

    // -----------------------------------------------------------------------------------------
    // Open
    // -----------------------------------------------------------------------------------------

    /// Open a project (06 §18.2).
    ///
    /// # Errors
    /// [`LoadError`] only for unrecoverable containers / versions / essential files.
    pub fn open(&self, path: &Path, opts: &OpenOpts) -> Result<LoadedProject, LoadError> {
        let meta = fs::metadata(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                LoadError::NotAProject {
                    path: path.display().to_string(),
                }
            } else {
                LoadError::io(path, &e)
            }
        })?;
        let mut diagnostics = Vec::new();
        let mut extra_candidates_dirs = Vec::new();
        let (location, lock_root) = if meta.is_dir() {
            (
                ProjectLocation::Dir {
                    path: path.to_owned(),
                },
                path.to_owned(),
            )
        } else if container::is_zip(path) {
            let (loc, proj_cache, crashed) = self.open_zip(path)?;
            extra_candidates_dirs = crashed;
            (loc, proj_cache)
        } else {
            return Err(LoadError::NotAProject {
                path: path.display().to_string(),
            });
        };
        let root = location.root().to_owned();
        if !root.join(layout::PROJECT_JSON).is_file() {
            return Err(LoadError::NotAProject {
                path: path.display().to_string(),
            });
        }

        // Lock (06 §18.5).
        let mut read_only = opts.read_only;
        let mut lock = None;
        if !read_only {
            match ProjectLock::acquire(&lock_root, opts.force) {
                Ok((l, LockOutcome::Acquired { took_over })) => {
                    if let Some(prev) = took_over {
                        diagnostics.push(
                            Diagnostic::warning(
                                "W0832",
                                format!("took over the project lock of {prev}"),
                            )
                            .with_target(layout::LOCK_FILE),
                        );
                    }
                    lock = l;
                }
                Ok((_, LockOutcome::HeldBy(holder))) => {
                    read_only = true;
                    diagnostics.push(
                        Diagnostic::warning(
                            "W0831",
                            format!(
                                "the project is open in another engine ({holder}); opened \
                                 read-only (use force to take over)"
                            ),
                        )
                        .with_target(layout::LOCK_FILE),
                    );
                }
                Err(e) => {
                    read_only = true;
                    diagnostics.push(
                        Diagnostic::warning(
                            "W0831",
                            format!("the project location is not writable ({e}); opened read-only"),
                        )
                        .with_target(layout::LOCK_FILE),
                    );
                }
            }
        }
        if !read_only {
            cleanup_temp_files(&root);
        }

        // Read, check app version, migrate, decode.
        let read = self.read_tree(&root)?;
        diagnostics.extend(read.diagnostics);
        let mut tree = read.tree;
        self.check_app_version(&tree)?;
        let saved_by = tree
            .files
            .get(layout::PROJECT_JSON)
            .and_then(|f| f.value.pointer("/app/saved_by"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let migrations = self.migrate(&mut tree)?;
        diagnostics.extend(newer_minor_diagnostics(&tree));
        let decoded = codec::decode_document(&tree)?;
        diagnostics.extend(decoded.diagnostics);
        let doc = decoded.doc;

        // Assets.
        let assets = FsAssetStore::new(&root);
        if !read_only {
            let _ = assets.clean_incoming();
        }
        diagnostics.extend(check_assets(&assets, &doc, opts.full_verify));

        // Interrupted save.
        let interrupted = root.join(layout::SAVING_MARKER).is_file();
        if interrupted {
            diagnostics.push(
                Diagnostic::warning(
                    "W0830",
                    "the previous save was interrupted; each file is either old or new, and \
                     references were repaired where needed",
                )
                .with_target(layout::SAVING_MARKER),
            );
        }

        // Digest and recovery.
        let mut quarantine = read.quarantine;
        quarantine.extend(decoded.quarantine);
        let mut digest = ProjectDigest::from_files(read.raw_digests);
        digest.quarantine = quarantine;
        if !migrations.is_empty() {
            digest.migrated_from = Some(saved_by);
        }
        let autosave_dir = if read_only {
            self.fallback_autosave_dir(doc.project.id)
        } else {
            location.autosave_dir()
        };
        let saved_canon = self.canonical_digest(&doc).ok();
        let mut cands = recovery::candidates(&location.autosave_dir(), saved_canon.as_ref());
        if read_only {
            cands.extend(recovery::candidates(&autosave_dir, saved_canon.as_ref()));
        }
        for dir in &extra_candidates_dirs {
            cands.extend(recovery::candidates(dir, saved_canon.as_ref()));
        }
        cands.retain(|c| c.newer_than_saved && c.project_id == doc.project.id);
        cands.sort_by_key(|c| std::cmp::Reverse(c.last_at));
        let recovery = cands.into_iter().next().map(|mut c| {
            c.interrupted_save |= interrupted;
            c
        });

        Ok(LoadedProject {
            doc,
            location,
            report: LoadReport {
                migrations,
                diagnostics,
            },
            digest,
            recovery,
            read_only,
            lock,
            autosave_dir,
        })
    }

    /// Opens a zip: reads the project id, removes cleanly closed working copies of the same
    /// project, collects crashed ones (for recovery) and extracts into a fresh working copy.
    fn open_zip(&self, file: &Path) -> Result<(ProjectLocation, PathBuf, Vec<PathBuf>), LoadError> {
        let limits = &self.config.limits;
        let pj = container::read_project_json(file, limits)?;
        #[derive(Deserialize)]
        struct IdOnly {
            id: lux_core::id::ProjectId,
        }
        let id: IdOnly = serde_json::from_slice(&pj).map_err(|e| LoadError::Json {
            file: layout::PROJECT_JSON.into(),
            pointer: "/id".into(),
            msg: e.to_string(),
        })?;
        let proj_cache = self
            .config
            .cache_dir
            .join("projects")
            .join(id.id.to_string());
        let mut crashed = Vec::new();
        if let Ok(entries) = fs::read_dir(&proj_cache) {
            for e in entries.filter_map(Result::ok) {
                let p = e.path();
                let is_workdir = e.file_type().is_ok_and(|t| t.is_dir())
                    && e.file_name().to_str().is_some_and(|n| !n.starts_with('.'));
                if !is_workdir {
                    continue;
                }
                let auto = p.join(layout::AUTOSAVE_DIR);
                if recovery::has_clean_marker(&auto) || !auto.exists() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    crashed.push(auto);
                }
            }
        }
        let workdir = proj_cache.join(IdGen::new().next::<()>().to_string());
        container::extract(file, &workdir, limits).inspect_err(|_| {
            let _ = fs::remove_dir_all(&workdir);
        })?;
        Ok((
            ProjectLocation::Zip {
                file: file.to_owned(),
                workdir,
            },
            proj_cache,
            crashed,
        ))
    }

    fn check_app_version(&self, tree: &ProjectTree) -> Result<(), LoadError> {
        let Some(pj) = tree.files.get(layout::PROJECT_JSON) else {
            return Ok(());
        };
        let Some(min) = pj
            .value
            .pointer("/app/min_version")
            .and_then(serde_json::Value::as_str)
        else {
            return Ok(());
        };
        if min.is_empty() || version_key(min) <= version_key(&self.config.app_version) {
            return Ok(());
        }
        let mut kinds = Vec::new();
        if let Some(map) = pj.value.get("kinds").and_then(serde_json::Value::as_object) {
            for (k, v) in map {
                let Some(v) = v.as_str() else { continue };
                let newer = match layout::kind_info(k) {
                    Some(info) => {
                        let ours = (
                            u64::from(info.version.0),
                            u64::from(info.version.1),
                            u64::from(info.version.2),
                        );
                        version_key(v) > ours
                    }
                    None => true,
                };
                if newer {
                    kinds.push((k.clone(), v.to_owned()));
                }
            }
        }
        Err(LoadError::TooNew {
            required: min.to_owned(),
            kinds,
        })
    }

    fn migrate(&self, tree: &mut ProjectTree) -> Result<MigrationReport, LoadError> {
        let mut report = MigrationReport::default();
        // Deterministic: migrations derive ids, they never draw from the clock or an RNG.
        let mut ids = IdGen::deterministic(0, 0);
        let mut cx = MigrateCx {
            report: &mut report,
            id_gen: &mut ids,
        };
        self.registry
            .migrate_project(tree, &layout::current_version, &mut cx)?;
        Ok(report)
    }

    /// Reads every managed file of the layout into a tree.
    fn read_tree(&self, root: &Path) -> Result<ReadTree, LoadError> {
        let limits = &self.config.limits;
        let files = fsutil::walk_files(root, container::EXCLUDED_TOP)
            .map_err(|e| LoadError::io(root, &e))?;
        let mut out = ReadTree {
            tree: ProjectTree::default(),
            raw_digests: BTreeMap::new(),
            diagnostics: Vec::new(),
            quarantine: BTreeSet::new(),
        };
        let mut total: u64 = 0;
        for rel in files {
            if rel.rsplit('/').next().is_some_and(fsutil::is_tmp_name) {
                continue;
            }
            match layout::classify(&rel) {
                PathClass::Managed(kind) => {
                    let path = fsutil::join_rel(root, &rel);
                    let limit = if rel == layout::PROJECT_JSON {
                        limits.max_project_json_bytes
                    } else {
                        limits.max_file_bytes
                    };
                    let bytes = fsutil::read_limited(&path, limit).map_err(|e| match e {
                        ReadError::Io(e) => LoadError::io(&path, &e),
                        ReadError::TooLarge { size, limit } => LoadError::Limit {
                            what: format!("{rel} is {size} bytes (limit {limit})"),
                        },
                    })?;
                    total = total.saturating_add(bytes.len() as u64);
                    if total > limits.max_total_json_bytes {
                        return Err(LoadError::Limit {
                            what: format!(
                                "the project has more than {} bytes of JSON",
                                limits.max_total_json_bytes
                            ),
                        });
                    }
                    match serde_json::from_slice::<serde_json::Value>(&bytes) {
                        Ok(value) => {
                            out.raw_digests
                                .insert(rel.clone(), canon::file_digest(&bytes));
                            out.tree.files.insert(rel, FileEntry::json(value));
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            if msg.contains("recursion limit") {
                                return Err(LoadError::Limit {
                                    what: format!("{rel} is nested deeper than 128 levels"),
                                });
                            }
                            if kind == kind::GRAPH {
                                out.diagnostics.push(
                                    Diagnostic::error(
                                        "E0807",
                                        format!(
                                            "{rel} is not valid JSON ({msg}); graph skipped \
                                             (clips using it render black); the file moves to \
                                             {} at the next save",
                                            layout::QUARANTINE_DIR
                                        ),
                                    )
                                    .with_target(rel.clone()),
                                );
                                out.quarantine.insert(rel);
                            } else {
                                return Err(LoadError::Json {
                                    file: rel,
                                    pointer: String::new(),
                                    msg,
                                });
                            }
                        }
                    }
                }
                PathClass::Later(kind) => out.diagnostics.push(
                    Diagnostic::info(
                        "I0803",
                        format!(
                            "{rel} ({kind}) is not read by this version (later milestone); it is \
                             preserved untouched"
                        ),
                    )
                    .with_target(rel),
                ),
                PathClass::Unknown => out.diagnostics.push(
                    Diagnostic::info(
                        "I0802",
                        format!("{rel} is not a project file; it is preserved untouched"),
                    )
                    .with_target(rel),
                ),
                PathClass::AssetStore | PathClass::Reserved => {}
            }
        }
        if !out.tree.files.contains_key(layout::PROJECT_JSON) {
            return Err(LoadError::NotAProject {
                path: root.display().to_string(),
            });
        }
        Ok(out)
    }

    /// C-9 digest of `doc` as this build would save it.
    ///
    /// # Errors
    /// [`SaveError::Serialize`].
    pub fn canonical_digest(&self, doc: &Document) -> Result<Digest, SaveError> {
        let files = codec::encode_document(doc, &self.config.app_version)?;
        let digests: BTreeMap<String, Digest> = files
            .iter()
            .map(|(k, v)| (k.clone(), canon::file_digest(v)))
            .collect();
        Ok(canon::project_digest(
            digests.iter().map(|(k, v)| (k.as_str(), v)),
        ))
    }

    /// Encodes `doc` into canonical files (what a save would write).
    ///
    /// # Errors
    /// [`SaveError::Serialize`].
    pub fn encode(&self, doc: &Document) -> Result<FileSet, SaveError> {
        Ok(codec::encode_document(doc, &self.config.app_version)?)
    }

    // -----------------------------------------------------------------------------------------
    // Create / save
    // -----------------------------------------------------------------------------------------

    /// Create a new project from the built-in `Blank` template at `path` (a directory that
    /// must not exist or be empty) and open it.
    ///
    /// # Errors
    /// [`SaveError`] if the directory cannot be created or written.
    pub fn create(&self, path: &Path, name: &str) -> Result<LoadedProject, SaveError> {
        let doc = crate::template::blank(name, &mut IdGen::new(), SystemTime::now());
        self.save_as(
            &doc,
            None,
            path,
            &SaveOpts {
                vcs_files: true,
                ..SaveOpts::default()
            },
        )?;
        self.open(path, &OpenOpts::default())
            .map_err(|e| SaveError::Io {
                path: path.display().to_string(),
                msg: format!("created but could not be reopened: {e}"),
            })
    }

    /// Save (06 §18.3): canonical files, digest diff, `saving.json` marker, atomic renames.
    ///
    /// # Errors
    /// [`SaveError`]; on error the existing project files are untouched (temp files may remain
    /// and are removed at the next open).
    pub fn save(
        &self,
        doc: &Document,
        target: &ProjectLocation,
        last: &ProjectDigest,
        opts: &SaveOpts,
    ) -> Result<SaveReport, SaveError> {
        let started = Instant::now();
        let save_id: lux_commands::AnyId = IdGen::new().next();
        let tag = save_id.to_string();
        let root = target.root();
        fs::create_dir_all(root).map_err(|e| SaveError::io(root, &e))?;
        if let Some(holder) = crate::lock::read_holder(&target.lock_root())
            && !holder.is_ours()
            && !holder.is_stale(fsutil::unix_ms(SystemTime::now()))
        {
            return Err(SaveError::ReadOnly);
        }

        // 1. Serialize.
        let files = codec::encode_document(doc, &self.config.app_version)?;
        let digests: BTreeMap<String, Digest> = files
            .iter()
            .map(|(k, v)| (k.clone(), canon::file_digest(v)))
            .collect();

        // 2. Diff.
        let changed: Vec<&String> = files
            .iter()
            .filter(|(rel, bytes)| {
                opts.force_all
                    || last.files.get(*rel) != digests.get(*rel)
                    || fs::metadata(fsutil::join_rel(root, rel))
                        .map_or(true, |m| m.len() != bytes.len() as u64)
            })
            .map(|(rel, _)| rel)
            .collect();
        let deletes: Vec<String> = last
            .files
            .keys()
            .filter(|rel| !files.contains_key(*rel))
            .filter(|rel| fsutil::join_rel(root, rel).exists())
            .cloned()
            .collect();
        let quarantine: Vec<String> = last
            .quarantine
            .iter()
            .filter(|rel| !files.contains_key(*rel) && fsutil::join_rel(root, rel).exists())
            .cloned()
            .collect();
        let vcs: Vec<(&str, String)> = if matches!(target, ProjectLocation::Dir { .. })
            && (opts.vcs_files || vcs_setting(doc))
        {
            [
                (layout::GITIGNORE, layout::GITIGNORE_CONTENT.to_owned()),
                (layout::GITATTRIBUTES, layout::gitattributes_content(false)),
            ]
            .into_iter()
            .filter(|(rel, _)| !root.join(rel).exists())
            .collect()
        } else {
            Vec::new()
        };
        let zip_missing = matches!(target, ProjectLocation::Zip { file, .. } if !file.is_file());
        let mut report = SaveReport {
            save_id,
            rev: doc.rev,
            files_written: 0,
            files_deleted: 0,
            bytes: 0,
            duration: Duration::ZERO,
            digest: ProjectDigest::from_files(digests.clone()),
        };
        if changed.is_empty()
            && deletes.is_empty()
            && quarantine.is_empty()
            && vcs.is_empty()
            && !zip_missing
        {
            report.duration = started.elapsed();
            return Ok(report);
        }

        // Pre-migration backup (06 §17.2), before anything is overwritten.
        if let Some(from) = &last.migrated_from {
            self.write_migration_backup(root, last, from)?;
        }

        // 3. Marker.
        let auto = root.join(layout::AUTOSAVE_DIR);
        fs::create_dir_all(&auto).map_err(|e| SaveError::io(&auto, &e))?;
        let marker = SavingMarker {
            schema: layout::tag_text(kind::SAVING),
            save_id: tag.clone(),
            started: fsutil::rfc3339_ms(SystemTime::now()),
            files: changed.iter().map(|s| (*s).clone()).collect(),
            deletes: deletes.clone(),
        };
        let marker_path = root.join(layout::SAVING_MARKER);
        let marker_bytes =
            canon::to_canonical_bytes(&marker).map_err(|e| SaveError::Serialize {
                file: layout::SAVING_MARKER.into(),
                msg: e.to_string(),
            })?;
        fsutil::atomic_write(&marker_path, &marker_bytes, &tag)
            .map_err(|e| SaveError::io(&marker_path, &e))?;

        // 4. Changed files: tmp → fsync → rename; then fsync each touched directory.
        for rel in &changed {
            let dest = fsutil::join_rel(root, rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| SaveError::io(parent, &e))?;
            }
            let bytes = &files[*rel];
            fsutil::write_replace(&dest, &fsutil::tmp_path(&dest, &tag), bytes)
                .map_err(|e| SaveError::io(&dest, &e))?;
            report.files_written += 1;
            report.bytes += bytes.len() as u64;
        }
        for dir in fsutil::parent_dirs(root, changed.iter().map(|s| s.as_str())) {
            fsutil::sync_dir(&dir).map_err(|e| SaveError::io(&dir, &e))?;
        }

        // 5. Deletes, quarantine, VCS files.
        for rel in &deletes {
            let p = fsutil::join_rel(root, rel);
            fsutil::remove_file_force(&p).map_err(|e| SaveError::io(&p, &e))?;
            fsutil::prune_empty_dirs(root, rel);
            report.files_deleted += 1;
        }
        for rel in &quarantine {
            let from = fsutil::join_rel(root, rel);
            let mut to = fsutil::join_rel(&root.join(layout::QUARANTINE_DIR), rel);
            if to.exists() {
                to = fsutil::tmp_path(&to, &tag).with_extension("quarantined");
            }
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent).map_err(|e| SaveError::io(parent, &e))?;
            }
            fs::rename(&from, &to).map_err(|e| SaveError::io(&from, &e))?;
            report.files_deleted += 1;
        }
        for (rel, content) in &vcs {
            let p = root.join(rel);
            fsutil::atomic_write(&p, content.as_bytes(), &tag)
                .map_err(|e| SaveError::io(&p, &e))?;
            report.files_written += 1;
            report.bytes += content.len() as u64;
        }
        if !deletes.is_empty() || !quarantine.is_empty() {
            for dir in
                fsutil::parent_dirs(root, deletes.iter().chain(&quarantine).map(String::as_str))
            {
                if dir.exists() {
                    fsutil::sync_dir(&dir).map_err(|e| SaveError::io(&dir, &e))?;
                }
            }
        }

        // 6. Remove the marker.
        fs::remove_file(&marker_path).map_err(|e| SaveError::io(&marker_path, &e))?;
        fsutil::sync_dir(&auto).map_err(|e| SaveError::io(&auto, &e))?;

        // 7. Zip container.
        if let ProjectLocation::Zip { file, workdir } = target {
            container::pack(workdir, file, &tag).map_err(|e| SaveError::io(file, &e))?;
        }

        // Asset GC (explicit opt-in).
        if opts.gc {
            let live = doc.assets.values().map(|a| a.sha256).collect();
            let _ = FsAssetStore::new(root).gc(&live, &crate::asset::GcPolicy::default());
        }

        // 8. Record and report.
        if let Some(d) = report.digest.project {
            let _ = recovery::record_save(&auto, &tag, doc.rev, d);
        }
        report.duration = started.elapsed();
        Ok(report)
    }

    fn write_migration_backup(
        &self,
        root: &Path,
        last: &ProjectDigest,
        from: &str,
    ) -> Result<(), SaveError> {
        let files: Vec<String> = last
            .files
            .keys()
            .filter(|rel| fsutil::join_rel(root, rel).is_file())
            .cloned()
            .collect();
        if files.is_empty() {
            return Ok(());
        }
        let bytes = container::pack_to_vec(root, &files).map_err(|e| SaveError::io(root, &e))?;
        let safe_from: String = from
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let name = format!(
            "pre-migrate-{safe_from}-{}.zip",
            fsutil::file_stamp(SystemTime::now())
        );
        let dest = root.join(layout::BACKUP_DIR).join(name);
        fsutil::atomic_write(&dest, &bytes, "backup").map_err(|e| SaveError::io(&dest, &e))
    }

    /// Save to a new location (`project.save_as`) as a directory or a zip
    /// ([`SaveOpts::format`]). Embedded asset blobs are copied from `from` (hard links where
    /// possible). The target must not exist, be an empty directory, or be an existing LuxGraph
    /// project (whose stale entity files are then removed). Returns the report and the new
    /// location; the caller opens / locks it.
    ///
    /// # Errors
    /// [`SaveError::TargetExists`], [`SaveError::Io`], [`SaveError::Serialize`].
    pub fn save_as(
        &self,
        doc: &Document,
        from: Option<&ProjectLocation>,
        path: &Path,
        opts: &SaveOpts,
    ) -> Result<(SaveReport, ProjectLocation), SaveError> {
        let target = match opts.format {
            SaveFormat::Dir => {
                if path.is_file() {
                    return Err(SaveError::TargetExists {
                        path: path.display().to_string(),
                    });
                }
                ProjectLocation::Dir {
                    path: path.to_owned(),
                }
            }
            SaveFormat::Zip => {
                // Never clobber a directory, or a file that is not a LuxGraph zip project
                // (same rule as the directory branch below: only projects are overwritten).
                if path.is_dir()
                    || (path.exists()
                        && container::read_project_json(path, &self.config.limits).is_err())
                {
                    return Err(SaveError::TargetExists {
                        path: path.display().to_string(),
                    });
                }
                let workdir = self
                    .config
                    .cache_dir
                    .join("projects")
                    .join(doc.project.id.to_string())
                    .join(IdGen::new().next::<()>().to_string());
                ProjectLocation::Zip {
                    file: path.to_owned(),
                    workdir,
                }
            }
        };
        let root = target.root().to_owned();
        let mut last = ProjectDigest::default();
        if root.is_dir()
            && fs::read_dir(&root)
                .map_err(|e| SaveError::io(&root, &e))?
                .next()
                .is_some()
        {
            if !root.join(layout::PROJECT_JSON).is_file() {
                return Err(SaveError::TargetExists {
                    path: path.display().to_string(),
                });
            }
            // Overwriting a project: everything we manage there is "last saved" so stale
            // entity files are deleted.
            let existing = fsutil::walk_files(&root, container::EXCLUDED_TOP)
                .map_err(|e| SaveError::io(&root, &e))?;
            for rel in existing {
                if matches!(layout::classify(&rel), PathClass::Managed(_)) {
                    let bytes = fs::read(fsutil::join_rel(&root, &rel))
                        .map_err(|e| SaveError::io(&root, &e))?;
                    last.files.insert(rel, canon::file_digest(&bytes));
                }
            }
        }
        fs::create_dir_all(&root).map_err(|e| SaveError::io(&root, &e))?;
        if let Some(src) = from
            && src.root() != root
        {
            copy_blobs(doc, src.root(), &root)?;
        }
        let report = self.save(
            doc,
            &target,
            &last,
            &SaveOpts {
                force_all: true,
                ..opts.clone()
            },
        )?;
        Ok((report, target))
    }

    /// Writes the clean marker for a project being closed. For zip projects the working copy
    /// is removed (its content was saved or deliberately discarded by the caller).
    ///
    /// # Errors
    /// I/O errors writing the marker.
    pub fn close(&self, loc: &ProjectLocation, autosave_dir: &Path) -> std::io::Result<()> {
        recovery::write_clean_marker(autosave_dir)?;
        if let ProjectLocation::Zip { workdir, .. } = loc {
            let _ = fs::remove_dir_all(workdir);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Snapshots and recovery
    // -----------------------------------------------------------------------------------------

    /// Write an autosave snapshot (06 §19.1) into the autosave directory: files are written to
    /// `snap-<rev>.tmp/` (unchanged files hard-linked from the newest previous snapshot when
    /// possible), fsynced, then the directory is renamed to `snap-<rev>/`. Older snapshots
    /// beyond `autosave_keep` are pruned with their journals. Writing the same rev twice in a
    /// session is a no-op.
    ///
    /// # Errors
    /// [`SaveError`].
    pub fn write_snapshot(
        &self,
        doc: &Document,
        autosave_dir: &Path,
    ) -> Result<PathBuf, SaveError> {
        let io = |p: &Path, e: std::io::Error| SaveError::io(p, &e);
        fs::create_dir_all(autosave_dir).map_err(|e| io(autosave_dir, e))?;
        let session = match recovery::read_session(autosave_dir) {
            Some(s) => s,
            None => recovery::begin_session(autosave_dir, Some(doc.project.id))
                .map_err(|e| io(autosave_dir, e))?,
        };
        let rev = doc.rev.0;
        let final_dir = autosave_dir.join(autosave::snapshot_dir_name(rev));
        if let Some(info) = recovery::read_snapshot_info(&final_dir)
            && info.session == session.session
        {
            return Ok(final_dir);
        }
        let files = codec::encode_document(doc, &self.config.app_version)?;
        let digests: BTreeMap<String, Digest> = files
            .iter()
            .map(|(k, v)| (k.clone(), canon::file_digest(v)))
            .collect();
        let previous = recovery::list_snapshots(autosave_dir)
            .into_iter()
            .filter(|(r, _)| *r != rev)
            .find_map(|(_, p)| recovery::read_snapshot_info(&p).map(|i| (p, i)));

        let tmp_dir = autosave_dir.join(format!("{}.tmp", autosave::snapshot_dir_name(rev)));
        if tmp_dir.exists() {
            fs::remove_dir_all(&tmp_dir).map_err(|e| io(&tmp_dir, e))?;
        }
        fs::create_dir_all(&tmp_dir).map_err(|e| io(&tmp_dir, e))?;
        let result = (|| {
            let mut dirs = BTreeSet::new();
            for (rel, bytes) in &files {
                let dest = fsutil::join_rel(&tmp_dir, rel);
                let parent = dest.parent().unwrap_or(&tmp_dir).to_path_buf();
                fs::create_dir_all(&parent).map_err(|e| io(&parent, e))?;
                let linked = previous.as_ref().is_some_and(|(pdir, pinfo)| {
                    pinfo.files.get(rel) == digests.get(rel)
                        && fs::hard_link(fsutil::join_rel(pdir, rel), &dest).is_ok()
                });
                if !linked {
                    fsutil::write_replace(&dest, &fsutil::tmp_path(&dest, "w"), bytes)
                        .map_err(|e| io(&dest, e))?;
                }
                dirs.insert(parent);
            }
            let info = SnapshotInfo {
                schema: layout::tag_text(kind::AUTOSAVE_SNAPSHOT),
                project_id: doc.project.id,
                session: session.session.clone(),
                doc_rev: doc.rev,
                base_save_id: session.last_save.as_ref().map(|s| s.save_id.clone()),
                created: fsutil::rfc3339_ms(SystemTime::now()),
                app: self.config.app_version.clone(),
                digest: canon::project_digest(digests.iter().map(|(k, v)| (k.as_str(), v))),
                files: digests.clone(),
            };
            let bytes = canon::to_canonical_bytes(&info).map_err(|e| SaveError::Serialize {
                file: autosave::SNAPSHOT_JSON.into(),
                msg: e.to_string(),
            })?;
            let sj = tmp_dir.join(autosave::SNAPSHOT_JSON);
            fsutil::write_replace(&sj, &fsutil::tmp_path(&sj, "w"), &bytes)
                .map_err(|e| io(&sj, e))?;
            dirs.insert(tmp_dir.clone());
            for d in dirs {
                fsutil::sync_dir(&d).map_err(|e| io(&d, e))?;
            }
            if final_dir.exists() {
                fs::remove_dir_all(&final_dir).map_err(|e| io(&final_dir, e))?;
            }
            fs::rename(&tmp_dir, &final_dir).map_err(|e| io(&final_dir, e))?;
            fsutil::sync_dir(autosave_dir).map_err(|e| io(autosave_dir, e))
        })();
        if let Err(e) = result {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
        recovery::prune_snapshots(autosave_dir, self.config.autosave_keep)
            .map_err(|e| io(autosave_dir, e))?;
        Ok(final_dir)
    }

    /// Read a snapshot directory back (verified against its `snapshot.json`; migrated like a
    /// project, so snapshots written by an older app recover too).
    ///
    /// # Errors
    /// [`LoadError::Container`] for a missing or inconsistent snapshot; other [`LoadError`]s as
    /// for [`ProjectStore::open`].
    pub fn read_snapshot(&self, dir: &Path) -> Result<Document, LoadError> {
        let info = recovery::read_snapshot_info(dir).ok_or_else(|| LoadError::Container {
            msg: format!("{} has no readable snapshot.json", dir.display()),
        })?;
        if !recovery::verify_snapshot(dir, &info) {
            return Err(LoadError::Container {
                msg: format!("{} does not match its recorded digests", dir.display()),
            });
        }
        let mut tree = ProjectTree::default();
        for rel in info.files.keys() {
            let path = fsutil::join_rel(dir, rel);
            let bytes = fsutil::read_limited(&path, self.config.limits.max_file_bytes).map_err(
                |e| match e {
                    ReadError::Io(e) => LoadError::io(&path, &e),
                    ReadError::TooLarge { size, limit } => LoadError::Limit {
                        what: format!("{rel} is {size} bytes (limit {limit})"),
                    },
                },
            )?;
            let value = serde_json::from_slice(&bytes).map_err(|e| LoadError::Json {
                file: rel.clone(),
                pointer: String::new(),
                msg: e.to_string(),
            })?;
            tree.files.insert(rel.clone(), FileEntry::json(value));
        }
        self.migrate(&mut tree)?;
        let mut doc = codec::decode_document(&tree)?.doc;
        doc.rev = info.doc_rev;
        Ok(doc)
    }

    /// Recovery candidates for a location (06 §19.4), newest first. Only candidates with edits
    /// newer than the saved project are returned.
    #[must_use]
    pub fn recovery_candidates(&self, loc: &ProjectLocation) -> Vec<RecoveryCandidate> {
        let saved = self
            .read_tree(loc.root())
            .ok()
            .and_then(|r| {
                let mut tree = r.tree;
                self.migrate(&mut tree).ok()?;
                codec::decode_document(&tree).ok()
            })
            .and_then(|d| self.canonical_digest(&d.doc).ok());
        recovery::candidates(&loc.autosave_dir(), saved.as_ref())
            .into_iter()
            .filter(|c| c.newer_than_saved)
            .collect()
    }

    /// Loads a candidate: the snapshot Document plus its valid journal lines (06 §19.4).
    ///
    /// # Errors
    /// [`LoadError`] if the snapshot cannot be read.
    pub fn load_recovery(&self, cand: &RecoveryCandidate) -> Result<RecoveryPlan, LoadError> {
        let snapshot = self.read_snapshot(&cand.snapshot_dir)?;
        let (lines, stopped) = match &cand.journal {
            Some(path) => match crate::journal::read_journal(path) {
                Ok((_, lines, stop)) => (
                    lines,
                    stop.map(|e| recovery::journal_stop_diagnostic(path, &e)),
                ),
                Err(e) => (
                    Vec::new(),
                    Some(recovery::journal_stop_diagnostic(path, &e)),
                ),
            },
            None => (Vec::new(), None),
        };
        Ok(RecoveryPlan {
            snapshot,
            lines,
            stopped,
        })
    }
}

/// `settings.vcs_files` (default true).
fn vcs_setting(doc: &Document) -> bool {
    doc.project
        .settings
        .other
        .get("vcs_files")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

/// W0821 for files written by a newer minor version.
fn newer_minor_diagnostics(tree: &ProjectTree) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (rel, f) in &tree.files {
        let Some(tag) = &f.tag else { continue };
        let Some(cur) = layout::current_version(&tag.kind) else {
            continue;
        };
        if u64::from(tag.major) == cur.0 && u64::from(tag.minor) > cur.1 {
            out.push(
                Diagnostic::warning(
                    "W0821",
                    format!(
                        "{rel} was written by a newer version ({tag}); fields unknown to this \
                         build are not preserved"
                    ),
                )
                .with_target(rel.clone()),
            );
        }
    }
    out
}

/// Quick (or full) verification of every registered asset at open (06 §18.2 step 7).
fn check_assets(store: &FsAssetStore, doc: &Document, full: bool) -> Vec<Diagnostic> {
    let mode = if full {
        VerifyMode::Full
    } else {
        VerifyMode::Quick
    };
    let mut out = Vec::new();
    for (id, a) in &doc.assets {
        if let Err(e) = store.verify(a, mode) {
            let code = match (&e, &a.storage) {
                (
                    crate::asset::AssetError::Missing(_),
                    lux_model::doc::asset::AssetStorage::External { .. },
                ) => "W0811",
                _ => e.code(),
            };
            out.push(
                Diagnostic::warning(
                    code,
                    format!(
                        "asset {:?} ({id}): {e}; media using it render a placeholder",
                        a.name
                    ),
                )
                .with_target(format!("/assets/{id}")),
            );
        }
    }
    out
}

/// Copies the embedded blobs referenced by `doc` from one project root to another.
fn copy_blobs(doc: &Document, from: &Path, to: &Path) -> Result<(), SaveError> {
    let src_store = FsAssetStore::new(from);
    let dst_store = FsAssetStore::new(to);
    for a in doc.assets.values() {
        if a.storage != lux_model::doc::asset::AssetStorage::Embedded {
            continue;
        }
        let src = src_store.blob_path(&a.sha256, &a.ext);
        let dst = dst_store.blob_path(&a.sha256, &a.ext);
        if dst.is_file() || !src.is_file() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| SaveError::io(parent, &e))?;
        }
        if fs::hard_link(&src, &dst).is_err() {
            let tmp = fsutil::tmp_path(&dst, "copy");
            fs::copy(&src, &tmp).map_err(|e| SaveError::io(&src, &e))?;
            fs::File::open(&tmp)
                .and_then(|f| f.sync_all())
                .map_err(|e| SaveError::io(&tmp, &e))?;
            fs::rename(&tmp, &dst).map_err(|e| SaveError::io(&dst, &e))?;
        }
    }
    Ok(())
}

/// Removes temp files of interrupted writes (`*.tmp-*`) from the project's versioned tree.
fn cleanup_temp_files(root: &Path) {
    let Ok(files) = fsutil::walk_files(root, &[".cache", ".user", ".git", ".backup"]) else {
        return;
    };
    for rel in files {
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        if fsutil::is_tmp_name(name) {
            let _ = fs::remove_file(fsutil::join_rel(root, &rel));
        }
    }
    // Interrupted snapshot directories.
    if let Ok(entries) = fs::read_dir(root.join(layout::AUTOSAVE_DIR)) {
        for e in entries.filter_map(Result::ok) {
            if e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("snap-") && n.ends_with(".tmp"))
            {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
}
