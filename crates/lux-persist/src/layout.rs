//! On-disk layout of a `.lux` project directory (06 §16.1, ERRATA E18).
//!
//! Path constants only; the M0 loader (`lux_model::files`) holds the read side of the same
//! layout and both must agree (the persistence owner unifies them).

/// `project.json`.
pub const PROJECT_JSON: &str = "project.json";
/// Asset index.
pub const ASSET_INDEX: &str = "assets/index.json";
/// Content-addressed blobs: `assets/blobs/sha256/<ab>/<hash>.<ext>`.
pub const ASSET_BLOBS: &str = "assets/blobs/sha256";
/// Streaming import staging directory.
pub const ASSET_INCOMING: &str = "assets/.incoming";
/// Autosave directory.
pub const AUTOSAVE_DIR: &str = ".autosave";
/// Clean-shutdown marker inside [`AUTOSAVE_DIR`].
pub const CLEAN_MARKER: &str = ".autosave/clean";
/// Interrupted-save marker inside [`AUTOSAVE_DIR`].
pub const SAVING_MARKER: &str = ".autosave/saving.json";
/// Project lock.
pub const LOCK_FILE: &str = ".autosave/lock.json";
/// Backups (pre-migration zips, quarantine).
pub const BACKUP_DIR: &str = ".backup";

/// Relative blob path for a hash and extension.
#[must_use]
pub fn blob_path(sha256_hex: &str, ext: &str) -> String {
    let shard = sha256_hex.get(..2).unwrap_or("00");
    if ext.is_empty() {
        format!("{ASSET_BLOBS}/{shard}/{sha256_hex}")
    } else {
        format!("{ASSET_BLOBS}/{shard}/{sha256_hex}.{ext}")
    }
}

/// Snapshot directory name for a rev (zero-padded so lexical order == rev order).
#[must_use]
pub fn snapshot_dir(rev: u64) -> String {
    format!("{AUTOSAVE_DIR}/snap-{rev:020}")
}

/// Journal file name for a snapshot rev.
#[must_use]
pub fn journal_file(snapshot_rev: u64) -> String {
    format!("{AUTOSAVE_DIR}/journal-{snapshot_rev:020}.ndjson")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(blob_path("abcd", "png"), "assets/blobs/sha256/ab/abcd.png");
        assert_eq!(snapshot_dir(42), ".autosave/snap-00000000000000000042");
        assert_eq!(
            journal_file(7),
            ".autosave/journal-00000000000000000007.ndjson"
        );
    }
}
