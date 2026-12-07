//! Schema migration framework (06 §17.2).
//!
//! File migrations step one kind one `major.minor` at a time; project migrations restructure
//! across files and run interleaved, each at most once, respecting `after`. Migrations are
//! pure: no clock, no RNG (ids derived deterministically), no I/O.

use std::collections::BTreeMap;

use lux_core::IdGen;
use lux_model::SchemaTag;
use serde::{Deserialize, Serialize};

/// Relative path of a file inside the project (forward slashes).
pub type RelPath = String;

/// One file of a [`ProjectTree`].
#[derive(Clone, Debug, PartialEq)]
pub struct FileEntry {
    /// Parsed schema tag (`None` for non-JSON / untagged files).
    pub tag: Option<SchemaTag>,
    /// Parsed JSON (`Null` for non-JSON files).
    pub value: serde_json::Value,
    /// Raw bytes for non-JSON files.
    pub raw: Option<Vec<u8>>,
    /// Modified by a migration (must be rewritten on save).
    pub dirty: bool,
}

/// All versioned files of a project, parsed but untyped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectTree {
    /// Files by relative path.
    pub files: BTreeMap<RelPath, FileEntry>,
}

/// Human-readable notes per migration step (shown in Studio).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    /// `(step id or "kind from→to", note)` in execution order.
    pub steps: Vec<(String, String)>,
}

impl MigrationReport {
    /// `true` if nothing was migrated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Context passed to migrations.
#[derive(Debug)]
pub struct MigrateCx<'a> {
    /// Report sink.
    pub report: &'a mut MigrationReport,
    /// Deterministic id generator for entities created by migrations.
    pub id_gen: &'a mut IdGen,
}

/// Migration failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MigrateError {
    /// A file's major version is newer than supported (`E0822`).
    #[error("{kind}@{version} is newer than supported {supported}")]
    NewerMajor {
        /// Kind.
        kind: String,
        /// Found version.
        version: String,
        /// Supported version.
        supported: String,
    },
    /// No step from this version (`E0823`).
    #[error("no migration path for {kind} from {from}")]
    NoPath {
        /// Kind.
        kind: String,
        /// Version.
        from: String,
    },
    /// The input JSON did not have the expected shape.
    #[error("migration {step} failed in {file}: {message}")]
    Malformed {
        /// Step id.
        step: String,
        /// File.
        file: RelPath,
        /// Detail.
        message: String,
    },
}

/// One `major.minor` step of one file kind.
pub trait FileMigration: Sync {
    /// Kind name, e.g. `"luxgraph/graph"`.
    fn kind(&self) -> &'static str;
    /// Exact `(major, minor)` this applies to.
    fn from(&self) -> (u64, u64);
    /// Resulting `(major, minor)`.
    fn to(&self) -> (u64, u64);
    /// Rewrite `v` in place (the framework updates the `schema` member afterwards).
    ///
    /// # Errors
    /// [`MigrateError::Malformed`].
    fn migrate(
        &self,
        v: &mut serde_json::Value,
        cx: &mut MigrateCx<'_>,
    ) -> Result<(), MigrateError>;
}

/// A cross-file restructuring.
pub trait ProjectMigration: Sync {
    /// Stable id, e.g. `"2027-03-move-envelopes-to-clip"`.
    fn id(&self) -> &'static str;
    /// Whether it applies (based on kind versions present).
    fn applies(&self, tree: &ProjectTree) -> bool;
    /// Rewrite the tree.
    ///
    /// # Errors
    /// [`MigrateError`].
    fn migrate(&self, tree: &mut ProjectTree, cx: &mut MigrateCx<'_>) -> Result<(), MigrateError>;
    /// Ids that must run first.
    fn after(&self) -> &'static [&'static str];
}

/// All registered migrations.
#[derive(Default)]
pub struct MigrationRegistry {
    file: Vec<&'static dyn FileMigration>,
    project: Vec<&'static dyn ProjectMigration>,
}

impl std::fmt::Debug for MigrationRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MigrationRegistry")
            .field("file", &self.file.len())
            .field("project", &self.project.len())
            .finish()
    }
}

impl MigrationRegistry {
    /// Empty registry.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            file: Vec::new(),
            project: Vec::new(),
        }
    }

    /// The built-in registry of this app version (empty in M1: every kind is at 1.0).
    #[must_use]
    pub fn builtin() -> &'static Self {
        static BUILTIN: MigrationRegistry = MigrationRegistry::new();
        &BUILTIN
    }

    /// Register a file migration.
    pub fn add_file(&mut self, m: &'static dyn FileMigration) {
        self.file.push(m);
    }

    /// Register a project migration.
    pub fn add_project(&mut self, m: &'static dyn ProjectMigration) {
        self.project.push(m);
    }

    /// Run the 06 §17.2 algorithm until no step applies. `current` maps kind → current
    /// `(major, minor)` (from `lux_model::schema`).
    ///
    /// # Errors
    /// [`MigrateError`].
    pub fn migrate_project(
        &self,
        tree: &mut ProjectTree,
        current: &dyn Fn(&str) -> Option<(u64, u64)>,
        cx: &mut MigrateCx<'_>,
    ) -> Result<(), MigrateError> {
        let _ = (tree, current, cx);
        unimplemented!("owner: persistence agent")
    }
}
