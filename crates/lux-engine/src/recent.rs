//! Recently used projects (`project.list_recent`, 01 §10.3).
//!
//! The serving engine records every project it opens, creates or saves under a new name in
//! `<config_dir>/recent.json` (newest first, at most [`MAX_RECENT`] entries, written
//! atomically with user-only permissions). Listing drops entries whose path no longer
//! exists. A missing or unreadable file is an empty list (logged), never an error: the list
//! is a convenience.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lux_api::proto::{ProjectListRecentResult, RecentProject};
use serde::{Deserialize, Serialize};

use crate::tokens::config_dir;
use crate::watchdog::write_atomic;

/// `schema` of the file.
pub const RECENT_SCHEMA: &str = "luxgraph/recent@1.0.0";
/// Entries kept.
pub const MAX_RECENT: usize = 20;

/// Default location: `<config_dir>/recent.json`.
#[must_use]
pub fn default_recent_path() -> PathBuf {
    config_dir().join("recent.json")
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RecentFile {
    schema: String,
    items: Vec<RecentProject>,
}

/// The recent-projects list stored at one path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentProjects {
    path: PathBuf,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl RecentProjects {
    /// The list stored at `path`.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn load(&self) -> Vec<RecentProject> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(e) => {
                tracing::warn!(path = %self.path.display(), error = %e, "recent projects unreadable");
                return Vec::new();
            }
        };
        match serde_json::from_slice::<RecentFile>(&bytes) {
            Ok(f) if f.schema == RECENT_SCHEMA => f.items,
            Ok(f) => {
                tracing::warn!(schema = %f.schema, "recent projects file has an unknown schema");
                Vec::new()
            }
            Err(e) => {
                tracing::warn!(path = %self.path.display(), error = %e, "recent projects file is corrupt");
                Vec::new()
            }
        }
    }

    /// Entries whose path still exists, newest first.
    #[must_use]
    pub fn list(&self) -> ProjectListRecentResult {
        ProjectListRecentResult {
            items: self
                .load()
                .into_iter()
                .filter(|r| Path::new(&r.path).exists())
                .collect(),
        }
    }

    /// Moves `project` to the front (adds it if new).
    pub fn touch(&self, project: &Path, name: &str) {
        let path = std::path::absolute(project).unwrap_or_else(|_| project.to_owned());
        let text = path.display().to_string();
        let mut items = self.load();
        items.retain(|r| r.path != text);
        items.insert(
            0,
            RecentProject {
                path: text,
                name: name.to_owned(),
                opened_ms: unix_ms(),
            },
        );
        items.truncate(MAX_RECENT);
        let file = RecentFile {
            schema: RECENT_SCHEMA.to_owned(),
            items,
        };
        let written = serde_json::to_vec_pretty(&file)
            .map_err(std::io::Error::other)
            .and_then(|mut b| {
                b.push(b'\n');
                write_atomic(&self.path, &b)
            });
        if let Err(e) = written {
            tracing::warn!(path = %self.path.display(), error = %e, "recent projects not updated");
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn touch_orders_dedupes_bounds_and_filters_missing() {
        let dir = tempfile::tempdir().unwrap();
        let recent = RecentProjects::new(dir.path().join("cfg/recent.json"));
        assert!(recent.list().items.is_empty(), "missing file is empty");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        recent.touch(&a, "A");
        recent.touch(&b, "B");
        recent.touch(&a, "A2");
        let items = recent.list().items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "A2");
        assert_eq!(items[1].name, "B");
        std::fs::remove_dir(&b).unwrap();
        assert_eq!(recent.list().items.len(), 1, "missing paths are hidden");
        for i in 0..30 {
            let p = dir.path().join(format!("p{i}"));
            std::fs::create_dir_all(&p).unwrap();
            recent.touch(&p, &i.to_string());
        }
        assert_eq!(recent.list().items.len(), MAX_RECENT);
        assert_eq!(recent.list().items[0].name, "29");
        std::fs::write(dir.path().join("cfg/recent.json"), "{not json").unwrap();
        assert!(recent.list().items.is_empty(), "corrupt file is empty");
        recent.touch(&a, "A");
        assert_eq!(recent.list().items.len(), 1, "rewritten after corruption");
    }
}
