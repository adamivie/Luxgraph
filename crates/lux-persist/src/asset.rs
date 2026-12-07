//! Content-addressed asset store (06 §16.7).

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use lux_model::doc::asset::{AssetKind, AssetRef, Sha256};
use serde::{Deserialize, Serialize};

/// Verification depth.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyMode {
    /// Size (and quick id for externals).
    Quick,
    /// Full sha256.
    Full,
}

/// GC policy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GcPolicy {
    /// Minimum blob age before deletion (default 7 days).
    pub min_age_days: u32,
    /// Move to the OS trash instead of unlinking, when available.
    pub use_trash: bool,
    /// Report only.
    pub dry_run: bool,
}

impl Default for GcPolicy {
    fn default() -> Self {
        Self {
            min_age_days: 7,
            use_trash: true,
            dry_run: false,
        }
    }
}

/// GC result.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    /// Blobs deleted (or that would be, for dry runs).
    pub deleted: Vec<Sha256>,
    /// Bytes reclaimed.
    pub bytes: u64,
}

/// Asset store failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AssetError {
    /// Blob missing (`W0810`).
    #[error("asset blob {0} is missing")]
    Missing(Sha256),
    /// Hash mismatch (`W0812` bit rot / tampering).
    #[error("asset {expected} failed verification (got {actual})")]
    HashMismatch {
        /// Recorded hash.
        expected: Sha256,
        /// Computed hash.
        actual: Sha256,
    },
    /// I/O.
    #[error("asset I/O at {path}: {source}")]
    Io {
        /// Path.
        path: PathBuf,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
}

/// A readable asset (file handle; mmap is the store's choice).
pub type AssetReader = Box<dyn Read + Send>;

/// The asset store interface (06 §16.7).
pub trait AssetStore: Send + Sync {
    /// Stream `src` into the store while hashing; dedupes by hash.
    ///
    /// # Errors
    /// [`AssetError::Io`].
    fn import(
        &self,
        src: &mut dyn Read,
        name: &str,
        kind: AssetKind,
    ) -> Result<AssetRef, AssetError>;
    /// Reference a large external file in place (06 §16.9).
    ///
    /// # Errors
    /// [`AssetError::Io`].
    fn import_external(&self, path: &Path, kind: AssetKind) -> Result<AssetRef, AssetError>;
    /// Open for reading.
    ///
    /// # Errors
    /// [`AssetError::Missing`], [`AssetError::Io`].
    fn open(&self, a: &AssetRef) -> Result<AssetReader, AssetError>;
    /// Local path for decoders that want one.
    fn local_path(&self, a: &AssetRef) -> Option<PathBuf>;
    /// Verify presence / integrity.
    ///
    /// # Errors
    /// [`AssetError`].
    fn verify(&self, a: &AssetRef, mode: VerifyMode) -> Result<(), AssetError>;
    /// Search for a missing external asset.
    ///
    /// # Errors
    /// [`AssetError::Io`].
    fn relink(&self, a: &AssetRef, search: &[PathBuf]) -> Result<Option<PathBuf>, AssetError>;
    /// Delete unreferenced blobs.
    ///
    /// # Errors
    /// [`AssetError::Io`].
    fn gc(&self, live: &HashSet<Sha256>, policy: &GcPolicy) -> Result<GcReport, AssetError>;
}

/// Filesystem store rooted at a project directory (`assets/blobs/sha256/…`).
#[derive(Clone, Debug)]
pub struct FsAssetStore {
    root: PathBuf,
}

impl FsAssetStore {
    /// Store for the project at `project_root`.
    #[must_use]
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        Self {
            root: project_root.into(),
        }
    }

    /// Project root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl AssetStore for FsAssetStore {
    fn import(
        &self,
        src: &mut dyn Read,
        name: &str,
        kind: AssetKind,
    ) -> Result<AssetRef, AssetError> {
        let _ = (src, name, kind);
        unimplemented!("owner: persistence agent")
    }
    fn import_external(&self, path: &Path, kind: AssetKind) -> Result<AssetRef, AssetError> {
        let _ = (path, kind);
        unimplemented!("owner: persistence agent")
    }
    fn open(&self, a: &AssetRef) -> Result<AssetReader, AssetError> {
        let _ = a;
        unimplemented!("owner: persistence agent")
    }
    fn local_path(&self, a: &AssetRef) -> Option<PathBuf> {
        let _ = a;
        unimplemented!("owner: persistence agent")
    }
    fn verify(&self, a: &AssetRef, mode: VerifyMode) -> Result<(), AssetError> {
        let _ = (a, mode);
        unimplemented!("owner: persistence agent")
    }
    fn relink(&self, a: &AssetRef, search: &[PathBuf]) -> Result<Option<PathBuf>, AssetError> {
        let _ = (a, search);
        unimplemented!("owner: persistence agent")
    }
    fn gc(&self, live: &HashSet<Sha256>, policy: &GcPolicy) -> Result<GcReport, AssetError> {
        let _ = (live, policy);
        unimplemented!("owner: persistence agent")
    }
}
