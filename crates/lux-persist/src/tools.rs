//! `luxgraph project check` and `luxgraph project fmt` as library functions (06 §16.6, §18).
//!
//! The CLI wires these; they never prompt and never touch autosaves.

use std::fs;
use std::path::Path;

use lux_core::{Diagnostic, Severity};
use serde::Serialize;

use crate::fsutil;
use crate::store::{LoadError, OpenOpts, ProjectLocation, ProjectStore, SaveError, SaveOpts};

/// Result of [`check_project`].
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CheckReport {
    /// Everything open reported (repairs, migrations needed, assets, unknown files …).
    pub diagnostics: Vec<Diagnostic>,
    /// Managed files whose bytes differ from the canonical form this build writes, including
    /// files a save would delete (`project fmt` fixes these).
    pub non_canonical: Vec<String>,
    /// Canonical files a save would create.
    pub missing: Vec<String>,
    /// Migration steps open applied in memory (`step: note`); `project fmt` writes them.
    pub migrations: Vec<String>,
}

impl CheckReport {
    /// No errors and nothing to reformat.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.non_canonical.is_empty()
            && self.missing.is_empty()
            && self.migrations.is_empty()
            && !self.has_errors()
    }

    /// Any error-severity diagnostic.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| matches!(d.severity, Severity::Error))
    }
}

/// Result of [`fmt_project`].
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct FmtReport {
    /// Files rewritten into canonical form.
    pub files_written: u32,
    /// Files deleted (entities removed by repairs, quarantined files).
    pub files_deleted: u32,
    /// Diagnostics from open.
    pub diagnostics: Vec<Diagnostic>,
}

/// Errors of the project tools.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ToolError {
    /// The project could not be opened.
    #[error(transparent)]
    Load(#[from] LoadError),
    /// The project could not be written.
    #[error(transparent)]
    Save(#[from] SaveError),
}

/// Validates a project read-only: opens it with full asset verification and compares every
/// managed file against its canonical encoding. Writes nothing to the project.
///
/// # Errors
/// [`ToolError::Load`] if the project cannot be opened at all.
pub fn check_project(store: &ProjectStore, path: &Path) -> Result<CheckReport, ToolError> {
    let loaded = store.open(
        path,
        &OpenOpts {
            read_only: true,
            full_verify: true,
            force: false,
        },
    )?;
    let root = loaded.location.root().to_owned();
    let mut report = CheckReport {
        diagnostics: loaded.report.diagnostics.clone(),
        migrations: loaded
            .report
            .migrations
            .steps
            .iter()
            .map(|(step, note)| format!("{step}: {note}"))
            .collect(),
        ..CheckReport::default()
    };
    let result = store.encode(&loaded.doc);
    match result {
        Ok(files) => {
            for (rel, bytes) in &files {
                match fs::read(fsutil::join_rel(&root, rel)) {
                    Ok(disk) if disk == *bytes => {}
                    Ok(_) => report.non_canonical.push(rel.clone()),
                    Err(_) => report.missing.push(rel.clone()),
                }
            }
            for rel in loaded.digest.files.keys() {
                if !files.contains_key(rel) {
                    report.non_canonical.push(rel.clone());
                }
            }
            report
                .non_canonical
                .extend(loaded.digest.quarantine.iter().cloned());
            report.non_canonical.sort();
            report.non_canonical.dedup();
        }
        Err(e) => report.diagnostics.push(Diagnostic::error(
            "E0803",
            format!("the project cannot be written canonically: {e}"),
        )),
    }
    // Remove the throwaway working copy of a zip project.
    if let ProjectLocation::Zip { workdir, .. } = &loaded.location {
        let _ = fs::remove_dir_all(workdir);
    }
    Ok(report)
}

/// Rewrites a project into canonical form (applying open's repairs and migrations; a
/// pre-migration backup is written first when files are migrated). Only files whose bytes
/// change are written.
///
/// # Errors
/// [`ToolError::Load`] if the project cannot be opened; [`SaveError::ReadOnly`] if it is
/// locked by another engine; other [`SaveError`]s.
pub fn fmt_project(store: &ProjectStore, path: &Path) -> Result<FmtReport, ToolError> {
    let loaded = store.open(path, &OpenOpts::default())?;
    if loaded.read_only {
        return Err(SaveError::ReadOnly.into());
    }
    let save = store.save(
        &loaded.doc,
        &loaded.location,
        &loaded.digest,
        &SaveOpts::default(),
    )?;
    let _ = store.close(&loaded.location, &loaded.autosave_dir);
    Ok(FmtReport {
        files_written: save.files_written,
        files_deleted: save.files_deleted,
        diagnostics: loaded.report.diagnostics,
    })
}
