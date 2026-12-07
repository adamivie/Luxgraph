//! Schema migration framework (06 §17.2).
//!
//! File migrations step one kind one `major.minor` at a time; project migrations restructure
//! across files and run interleaved, each at most once, respecting `after`. Migrations are
//! pure: no clock, no RNG (ids derived deterministically with [`derive_id`]), no I/O.
//!
//! In M1 every kind is at 1.0.0 and [`MigrationRegistry::builtin`] is empty: M0 projects (all
//! kinds at 1.0.0) open without any step and lose nothing. The framework is exercised by tests
//! with synthetic kinds and migration chains.
//!
//! # Algorithm (06 §17.2)
//!
//! ```text
//! refuse any file whose major is newer than the current major of its kind (E0822)
//! loop:
//!     for every tagged file older than current: apply the one step registered for its exact
//!         major.minor (none → E0823), update the tag and the "schema" member, mark dirty
//!     run, in topological `after` order, every project migration that applies and has not run
//!     stop when nothing progressed
//! ```

use std::collections::{BTreeMap, BTreeSet};

use lux_core::{Id, IdGen};
use lux_model::SchemaTag;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

/// Relative path of a file inside the project (forward slashes).
pub type RelPath = String;

/// Upper bound on migration loop iterations (a registry bug must not hang an open).
const MAX_ROUNDS: usize = 10_000;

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

impl FileEntry {
    /// A JSON file: the tag is read from its `"schema"` member if present and well formed.
    #[must_use]
    pub fn json(value: serde_json::Value) -> Self {
        let tag = value
            .get("schema")
            .and_then(serde_json::Value::as_str)
            .and_then(|s| s.parse().ok());
        Self {
            tag,
            value,
            raw: None,
            dirty: false,
        }
    }
}

/// All versioned files of a project, parsed but untyped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectTree {
    /// Files by relative path.
    pub files: BTreeMap<RelPath, FileEntry>,
}

impl ProjectTree {
    /// Version of the first file of `kind` (`None` if absent).
    #[must_use]
    pub fn kind_version(&self, kind: &str) -> Option<(u64, u64)> {
        self.files
            .values()
            .filter_map(|f| f.tag.as_ref())
            .find(|t| t.kind == kind)
            .map(|t| (u64::from(t.major), u64::from(t.minor)))
    }

    /// Paths of all files of `kind`.
    pub fn paths_of_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a RelPath> + 'a {
        self.files
            .iter()
            .filter(move |(_, f)| f.tag.as_ref().is_some_and(|t| t.kind == kind))
            .map(|(p, _)| p)
    }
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
    /// The registry itself is inconsistent (a step that does not advance, a cycle in `after`,
    /// a duplicate step). A programming error, reported instead of looping forever.
    #[error("invalid migration registry: {0}")]
    InvalidRegistry(String),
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
    /// Rewrite the tree. Files it changes must be marked `dirty`.
    ///
    /// # Errors
    /// [`MigrateError`].
    fn migrate(&self, tree: &mut ProjectTree, cx: &mut MigrateCx<'_>) -> Result<(), MigrateError>;
    /// Ids that must run first (when they apply).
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

fn ver(v: (u64, u64)) -> String {
    format!("{}.{}", v.0, v.1)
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

    /// Number of registered `(file, project)` migrations.
    #[must_use]
    pub fn len(&self) -> (usize, usize) {
        (self.file.len(), self.project.len())
    }

    /// `true` if nothing is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.file.is_empty() && self.project.is_empty()
    }

    /// Checks the registry: every step advances, no two steps share `(kind, from)`, project
    /// migration ids are unique and `after` has no cycle.
    ///
    /// # Errors
    /// [`MigrateError::InvalidRegistry`].
    pub fn validate(&self) -> Result<(), MigrateError> {
        let mut seen = BTreeSet::new();
        for m in &self.file {
            if m.to() <= m.from() {
                return Err(MigrateError::InvalidRegistry(format!(
                    "{} step {} → {} does not advance",
                    m.kind(),
                    ver(m.from()),
                    ver(m.to())
                )));
            }
            if !seen.insert((m.kind(), m.from())) {
                return Err(MigrateError::InvalidRegistry(format!(
                    "two steps for {} from {}",
                    m.kind(),
                    ver(m.from())
                )));
            }
        }
        self.project_order().map(|_| ())
    }

    /// Project migrations in a topological order of `after` (stable: registration order among
    /// independent migrations). `after` ids that are not registered are ignored.
    fn project_order(&self) -> Result<Vec<&'static dyn ProjectMigration>, MigrateError> {
        let ids: Vec<&str> = self.project.iter().map(|m| m.id()).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        if unique.len() != ids.len() {
            return Err(MigrateError::InvalidRegistry(
                "duplicate project migration id".into(),
            ));
        }
        let mut done: BTreeSet<&str> = BTreeSet::new();
        let mut order = Vec::with_capacity(self.project.len());
        while order.len() < self.project.len() {
            let next = self.project.iter().find(|m| {
                !done.contains(m.id())
                    && m.after()
                        .iter()
                        .all(|dep| !unique.contains(dep) || done.contains(dep))
            });
            let Some(m) = next else {
                return Err(MigrateError::InvalidRegistry(
                    "cycle in project migration `after` constraints".into(),
                ));
            };
            done.insert(m.id());
            order.push(*m);
        }
        Ok(order)
    }

    fn file_step(&self, kind: &str, from: (u64, u64)) -> Option<&'static dyn FileMigration> {
        self.file
            .iter()
            .copied()
            .find(|m| m.kind() == kind && m.from() == from)
    }

    /// Run the 06 §17.2 algorithm until no step applies. `current` maps kind → current
    /// `(major, minor)` (see [`crate::layout::current_version`]). Files of unknown kinds and
    /// untagged files are left alone. Files of a newer *minor* are left alone too (the loader
    /// reports `W0821`).
    ///
    /// # Errors
    /// [`MigrateError::NewerMajor`] (`E0822`) before anything is changed,
    /// [`MigrateError::NoPath`] (`E0823`), [`MigrateError::Malformed`] from a step,
    /// [`MigrateError::InvalidRegistry`].
    pub fn migrate_project(
        &self,
        tree: &mut ProjectTree,
        current: &dyn Fn(&str) -> Option<(u64, u64)>,
        cx: &mut MigrateCx<'_>,
    ) -> Result<(), MigrateError> {
        // 1. Refuse newer majors before touching anything.
        for f in tree.files.values() {
            let Some(tag) = &f.tag else { continue };
            let Some(cur) = current(&tag.kind) else {
                continue;
            };
            if u64::from(tag.major) > cur.0 {
                return Err(MigrateError::NewerMajor {
                    kind: tag.kind.clone(),
                    version: format!("{}.{}.{}", tag.major, tag.minor, tag.patch),
                    supported: format!("{}.{}", cur.0, cur.1),
                });
            }
        }
        let project_order = self.project_order()?;
        let mut applied: BTreeSet<&'static str> = BTreeSet::new();

        for _ in 0..MAX_ROUNDS {
            let mut progressed = false;

            // 2. One file step per outdated file.
            let paths: Vec<RelPath> = tree.files.keys().cloned().collect();
            for path in paths {
                let Some(entry) = tree.files.get_mut(&path) else {
                    continue;
                };
                let Some(tag) = entry.tag.clone() else {
                    continue;
                };
                let Some(cur) = current(&tag.kind) else {
                    continue;
                };
                let have = (u64::from(tag.major), u64::from(tag.minor));
                if have >= cur {
                    continue;
                }
                let m = self
                    .file_step(&tag.kind, have)
                    .ok_or_else(|| MigrateError::NoPath {
                        kind: tag.kind.clone(),
                        from: format!("{}.{}.{}", tag.major, tag.minor, tag.patch),
                    })?;
                let to = m.to();
                if to <= have {
                    return Err(MigrateError::InvalidRegistry(format!(
                        "{} step {} → {} does not advance",
                        tag.kind,
                        ver(have),
                        ver(to)
                    )));
                }
                let step = format!("{} {} → {}", tag.kind, ver(have), ver(to));
                m.migrate(&mut entry.value, cx).map_err(|e| match e {
                    MigrateError::Malformed { message, .. } => MigrateError::Malformed {
                        step: step.clone(),
                        file: path.clone(),
                        message,
                    },
                    other => other,
                })?;
                let (major, minor) = (
                    u32::try_from(to.0).map_err(|_| {
                        MigrateError::InvalidRegistry(format!("{step}: major out of range"))
                    })?,
                    u32::try_from(to.1).map_err(|_| {
                        MigrateError::InvalidRegistry(format!("{step}: minor out of range"))
                    })?,
                );
                let new_tag = SchemaTag::new(tag.kind.clone(), major, minor, 0);
                set_schema_member(&mut entry.value, &new_tag.to_string());
                entry.tag = Some(new_tag);
                entry.dirty = true;
                cx.report.steps.push((step, path.clone()));
                progressed = true;
            }

            // 3. Project migrations, in `after` order, each at most once.
            for pm in &project_order {
                if applied.contains(pm.id()) || !pm.applies(tree) {
                    continue;
                }
                pm.migrate(tree, cx)?;
                applied.insert(pm.id());
                cx.report
                    .steps
                    .push((pm.id().to_owned(), "project migration".to_owned()));
                progressed = true;
            }

            if !progressed {
                return Ok(());
            }
        }
        Err(MigrateError::InvalidRegistry(format!(
            "migration did not converge after {MAX_ROUNDS} rounds"
        )))
    }
}

/// Sets `"schema"` as the first member of an object value (F-1). With serde_json's default
/// (sorted) maps the member order is not observable in the value; typed deserialization and the
/// canonical writer restore declaration order on save.
fn set_schema_member(v: &mut serde_json::Value, tag: &str) {
    if let Some(obj) = v.as_object_mut() {
        obj.insert(
            "schema".to_owned(),
            serde_json::Value::String(tag.to_owned()),
        );
    }
}

/// Deterministic id derivation for migrations and load repairs (06 §17.2: ids derived from
/// `hash(old id ‖ step id)`, ULID-shaped). The 48-bit timestamp of `old` is kept so the derived
/// id sorts next to its origin; the 80 random bits come from `sha256(old ‖ salt)`.
#[must_use]
pub fn derive_id<T, U>(old: Id<T>, salt: &str) -> Id<U> {
    let mut h = Sha256Hasher::new();
    h.update(old.to_u128().to_be_bytes());
    h.update(salt.as_bytes());
    let digest = h.finalize();
    let mut rand = [0u8; 16];
    rand[6..].copy_from_slice(&digest[..10]);
    let random80 = u128::from_be_bytes(rand);
    let ts = old.to_u128() >> 80;
    Id::from_u128((ts << 80) | random80)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    const KIND: &str = "test/widget";

    /// Step `from → to` that appends its own name to the `trail` array.
    struct Step {
        from: (u64, u64),
        to: (u64, u64),
    }

    impl FileMigration for Step {
        fn kind(&self) -> &'static str {
            KIND
        }
        fn from(&self) -> (u64, u64) {
            self.from
        }
        fn to(&self) -> (u64, u64) {
            self.to
        }
        fn migrate(
            &self,
            v: &mut serde_json::Value,
            _cx: &mut MigrateCx<'_>,
        ) -> Result<(), MigrateError> {
            let trail = v
                .get_mut("trail")
                .and_then(serde_json::Value::as_array_mut)
                .ok_or_else(|| MigrateError::Malformed {
                    step: String::new(),
                    file: String::new(),
                    message: "missing trail".into(),
                })?;
            trail.push(json!(format!("{}.{}", self.to.0, self.to.1)));
            Ok(())
        }
    }

    static S10: Step = Step {
        from: (1, 0),
        to: (1, 1),
    };
    static S11: Step = Step {
        from: (1, 1),
        to: (1, 2),
    };
    static S12: Step = Step {
        from: (1, 2),
        to: (2, 0),
    };
    static S20: Step = Step {
        from: (2, 0),
        to: (2, 1),
    };
    static CHAIN: [&Step; 4] = [&S10, &S11, &S12, &S20];

    fn current_21(kind: &str) -> Option<(u64, u64)> {
        (kind == KIND).then_some((2, 1))
    }

    fn registry(steps: &[&'static Step]) -> MigrationRegistry {
        let mut r = MigrationRegistry::new();
        for s in steps {
            r.add_file(*s);
        }
        r
    }

    fn widget(version: &str) -> FileEntry {
        FileEntry::json(json!({"schema": format!("{KIND}@{version}"), "trail": []}))
    }

    fn run(
        r: &MigrationRegistry,
        tree: &mut ProjectTree,
        current: &dyn Fn(&str) -> Option<(u64, u64)>,
    ) -> Result<MigrationReport, MigrateError> {
        let mut report = MigrationReport::default();
        let mut ids = IdGen::deterministic(1, 1);
        let mut cx = MigrateCx {
            report: &mut report,
            id_gen: &mut ids,
        };
        r.migrate_project(tree, current, &mut cx)?;
        Ok(report)
    }

    #[test]
    fn chain_runs_every_step_in_order() {
        let r = registry(&CHAIN);
        r.validate().unwrap();
        let mut tree = ProjectTree::default();
        tree.files.insert("w.json".into(), widget("1.0.0"));
        let report = run(&r, &mut tree, &current_21).unwrap();
        let f = &tree.files["w.json"];
        assert!(f.dirty);
        assert_eq!(f.tag.as_ref().unwrap().to_string(), "test/widget@2.1.0");
        assert_eq!(f.value["schema"], json!("test/widget@2.1.0"));
        assert_eq!(f.value["trail"], json!(["1.1", "1.2", "2.0", "2.1"]));
        assert_eq!(report.steps.len(), 4);
    }

    #[test]
    fn current_files_are_untouched_and_m1_builtin_is_empty() {
        let mut tree = ProjectTree::default();
        tree.files.insert("w.json".into(), widget("2.1.0"));
        tree.files
            .insert("newer-minor.json".into(), widget("2.5.0"));
        let before = tree.clone();
        let report = run(&registry(&CHAIN), &mut tree, &current_21).unwrap();
        assert!(report.is_empty());
        assert_eq!(tree, before);
        assert!(MigrationRegistry::builtin().is_empty());
    }

    #[test]
    fn newer_major_is_refused_before_any_change() {
        let mut tree = ProjectTree::default();
        tree.files.insert("a.json".into(), widget("1.0.0"));
        tree.files.insert("b.json".into(), widget("3.0.0"));
        let before = tree.clone();
        let err = run(&registry(&CHAIN), &mut tree, &current_21).unwrap_err();
        assert!(matches!(err, MigrateError::NewerMajor { .. }));
        assert_eq!(tree, before);
    }

    #[test]
    fn missing_step_is_no_path() {
        let mut tree = ProjectTree::default();
        tree.files.insert("a.json".into(), widget("1.0.0"));
        let err = run(&registry(&[&S10, &S12]), &mut tree, &current_21).unwrap_err();
        assert_eq!(
            err,
            MigrateError::NoPath {
                kind: KIND.into(),
                from: "1.1.0".into()
            }
        );
    }

    #[test]
    fn malformed_input_names_step_and_file() {
        let mut tree = ProjectTree::default();
        tree.files.insert(
            "bad.json".into(),
            FileEntry::json(json!({"schema": format!("{KIND}@1.0.0")})),
        );
        let err = run(&registry(&CHAIN), &mut tree, &current_21).unwrap_err();
        let MigrateError::Malformed { step, file, .. } = err else {
            panic!("expected Malformed")
        };
        assert_eq!(file, "bad.json");
        assert_eq!(step, "test/widget 1.0 → 1.1");
    }

    #[test]
    fn invalid_registries_are_reported() {
        static BACK: Step = Step {
            from: (1, 1),
            to: (1, 0),
        };
        assert!(matches!(
            registry(&[&BACK]).validate(),
            Err(MigrateError::InvalidRegistry(_))
        ));
        assert!(matches!(
            registry(&[&S10, &S10]).validate(),
            Err(MigrateError::InvalidRegistry(_))
        ));
    }

    /// Project migration that splits `trail` into a new file once the widget reached 2.0.
    struct Split;
    impl ProjectMigration for Split {
        fn id(&self) -> &'static str {
            "split"
        }
        fn applies(&self, tree: &ProjectTree) -> bool {
            tree.kind_version(KIND).is_some_and(|v| v >= (2, 0))
                && !tree.files.contains_key("split.json")
        }
        fn migrate(
            &self,
            tree: &mut ProjectTree,
            cx: &mut MigrateCx<'_>,
        ) -> Result<(), MigrateError> {
            let id: Id<()> = derive_id(Id::<()>::from_u128(7), self.id());
            let _ = cx.id_gen.next_ulid();
            let mut f =
                FileEntry::json(json!({"schema": "test/split@1.0.0", "id": id.to_string()}));
            f.dirty = true;
            tree.files.insert("split.json".into(), f);
            Ok(())
        }
        fn after(&self) -> &'static [&'static str] {
            &["mark"]
        }
    }

    struct Mark;
    impl ProjectMigration for Mark {
        fn id(&self) -> &'static str {
            "mark"
        }
        fn applies(&self, tree: &ProjectTree) -> bool {
            tree.kind_version(KIND).is_some_and(|v| v >= (2, 0))
        }
        fn migrate(
            &self,
            tree: &mut ProjectTree,
            _: &mut MigrateCx<'_>,
        ) -> Result<(), MigrateError> {
            for f in tree.files.values_mut() {
                if f.tag.as_ref().is_some_and(|t| t.kind == KIND) {
                    f.value["marked"] = json!(true);
                    f.dirty = true;
                }
            }
            Ok(())
        }
        fn after(&self) -> &'static [&'static str] {
            &[]
        }
    }

    static SPLIT: Split = Split;
    static MARK: Mark = Mark;

    #[test]
    fn project_migrations_interleave_once_in_after_order() {
        let mut r = registry(&CHAIN);
        r.add_project(&SPLIT); // registered first, but runs after `mark`
        r.add_project(&MARK);
        r.validate().unwrap();
        let mut tree = ProjectTree::default();
        tree.files.insert("w.json".into(), widget("1.0.0"));
        let report = run(&r, &mut tree, &current_21).unwrap();
        let ids: Vec<&str> = report.steps.iter().map(|s| s.0.as_str()).collect();
        let mark = ids.iter().position(|s| *s == "mark").unwrap();
        let split = ids.iter().position(|s| *s == "split").unwrap();
        assert!(mark < split);
        assert_eq!(ids.iter().filter(|s| **s == "mark").count(), 1);
        assert!(tree.files.contains_key("split.json"));
        assert_eq!(tree.files["w.json"].value["marked"], json!(true));
        // Interleaved: `mark` ran as soon as the widget reached 2.0, before the 2.0 → 2.1 step.
        let step_21 = ids.iter().position(|s| s.ends_with("2.0 → 2.1")).unwrap();
        assert!(mark < step_21);
    }

    #[test]
    fn after_cycles_are_rejected() {
        struct A;
        struct B;
        impl ProjectMigration for A {
            fn id(&self) -> &'static str {
                "a"
            }
            fn applies(&self, _: &ProjectTree) -> bool {
                true
            }
            fn migrate(
                &self,
                _: &mut ProjectTree,
                _: &mut MigrateCx<'_>,
            ) -> Result<(), MigrateError> {
                Ok(())
            }
            fn after(&self) -> &'static [&'static str] {
                &["b"]
            }
        }
        impl ProjectMigration for B {
            fn id(&self) -> &'static str {
                "b"
            }
            fn applies(&self, _: &ProjectTree) -> bool {
                true
            }
            fn migrate(
                &self,
                _: &mut ProjectTree,
                _: &mut MigrateCx<'_>,
            ) -> Result<(), MigrateError> {
                Ok(())
            }
            fn after(&self) -> &'static [&'static str] {
                &["a"]
            }
        }
        static AA: A = A;
        static BB: B = B;
        let mut r = MigrationRegistry::new();
        r.add_project(&AA);
        r.add_project(&BB);
        assert!(matches!(
            r.validate(),
            Err(MigrateError::InvalidRegistry(_))
        ));
    }

    #[test]
    fn derived_ids_are_deterministic_and_keep_the_timestamp() {
        let old: Id<()> = Id::from_u128((12345u128 << 80) | 99);
        let a: Id<()> = derive_id(old, "step");
        let b: Id<()> = derive_id(old, "step");
        let c: Id<()> = derive_id(old, "other");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.timestamp_ms(), old.timestamp_ms());
    }

    proptest! {
        /// 06 §17.3: migrating vN → current equals vN → vN+1 → … → current (no step skipping),
        /// for every start point of the chain and any number of files.
        #[test]
        fn chain_equals_stepwise(start in 0usize..4, files in 1usize..5) {
            let versions = ["1.0.0", "1.1.0", "1.2.0", "2.0.0"];
            let r = registry(&CHAIN);
            let mut direct = ProjectTree::default();
            for i in 0..files {
                direct.files.insert(format!("w{i}.json"), widget(versions[start]));
            }
            let mut stepwise = direct.clone();
            run(&r, &mut direct, &current_21).unwrap();
            // Stepwise: raise the "current" version one step at a time.
            let targets = [(1, 1), (1, 2), (2, 0), (2, 1)];
            for t in &targets[start..] {
                let t = *t;
                run(&r, &mut stepwise, &move |k: &str| (k == KIND).then_some(t)).unwrap();
            }
            prop_assert_eq!(&direct, &stepwise);
            for f in direct.files.values() {
                prop_assert_eq!(f.value["trail"].as_array().unwrap().len(), 4 - start);
            }
        }
    }
}
