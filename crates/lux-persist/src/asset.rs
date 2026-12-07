//! Content-addressed asset store (06 §16.7).
//!
//! Blobs live at `assets/blobs/sha256/<h[0..2]>/<h>.<ext>` and are immutable and write-once.
//! The Document's `assets` map (persisted as `assets/index.json` by the store's codec) holds
//! one [`AssetRef`] per registered asset.
//!
//! **Import** streams the source into `assets/.incoming/<ulid>.part` while hashing; if a blob
//! with that hash exists the part is deleted (dedupe), otherwise it is fsynced, renamed into
//! place, marked read-only (best effort) and the shard directory is fsynced. Registering the
//! returned `AssetRef` is a separate command (`Asset::Register`); a blob written but never
//! registered (a crash in between) is GC-eligible.
//!
//! External (in-place) assets of 06 §16.9 are supported for completeness: `path_hint` is
//! relative to the project's parent directory when the file lives under it, absolute
//! otherwise, and a [`QuickId`] (sha256 over the first and last 16 MiB plus the size)
//! identifies the file for relinking.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use lux_core::IdGen;
use lux_model::doc::asset::{
    AssetKind, AssetMeta, AssetRef, AssetSource, AssetStorage, QuickId, Sha256,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256 as Sha256Hasher};

use crate::fsutil;
use crate::layout;

/// Head/tail window of a [`QuickId`] (16 MiB each).
pub const QUICK_ID_WINDOW: u64 = 16 * 1024 * 1024;

/// Copy buffer size for streaming imports and verification.
const CHUNK: usize = 256 * 1024;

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
    /// Move to the project's `.backup/trash/` instead of unlinking.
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
    /// Size mismatch found by a quick verification (`W0812`).
    #[error("asset {hash} has {actual} bytes on disk, expected {expected}")]
    SizeMismatch {
        /// Recorded hash.
        hash: Sha256,
        /// Recorded size.
        expected: u64,
        /// Size on disk.
        actual: u64,
    },
    /// I/O.
    #[error("asset I/O at {path}: {source}")]
    Io {
        /// Path.
        path: PathBuf,
        /// Cause.
        #[source]
        source: io::Error,
    },
}

impl AssetError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_owned(),
            source,
        }
    }

    /// The 06 §24 diagnostic code for this failure.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Missing(_) => "W0810",
            Self::HashMismatch { .. } | Self::SizeMismatch { .. } => "W0812",
            Self::Io { .. } => "W0811",
        }
    }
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
    /// Search for a missing asset in `search` (recursively, bounded depth).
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
    ids: Arc<Mutex<IdGen>>,
}

impl FsAssetStore {
    /// Store for the project at `project_root`.
    #[must_use]
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        Self::with_id_gen(project_root, IdGen::new())
    }

    /// Store with a specific id generator (deterministic tests).
    #[must_use]
    pub fn with_id_gen(project_root: impl Into<PathBuf>, ids: IdGen) -> Self {
        Self {
            root: project_root.into(),
            ids: Arc::new(Mutex::new(ids)),
        }
    }

    /// Project root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn next_ulid(&self) -> lux_core::Id<()> {
        let mut g = self
            .ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.next()
    }

    /// Absolute path of an embedded blob.
    #[must_use]
    pub fn blob_path(&self, hash: &Sha256, ext: &str) -> PathBuf {
        fsutil::join_rel(&self.root, &layout::blob_path(&hash.to_hex(), ext))
    }

    /// Absolute path of an asset's bytes (blob or resolved external path).
    #[must_use]
    pub fn path_of(&self, a: &AssetRef) -> PathBuf {
        match &a.storage {
            AssetStorage::Embedded => self.blob_path(&a.sha256, &a.ext),
            AssetStorage::External { path_hint, .. } => {
                let p = Path::new(path_hint);
                if p.is_absolute() {
                    p.to_owned()
                } else {
                    // External media may legitimately live beside the project
                    // (`../media/x.mov`): a plain join, unlike the contained `join_rel`.
                    let base = self.root.parent().unwrap_or(&self.root);
                    base.join(path_hint)
                }
            }
        }
    }

    /// Removes leftovers of interrupted imports (`assets/.incoming/*`). Returns the count.
    ///
    /// # Errors
    /// I/O errors other than a missing directory.
    pub fn clean_incoming(&self) -> io::Result<usize> {
        let dir = fsutil::join_rel(&self.root, layout::ASSET_INCOMING);
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut n = 0;
        for e in entries {
            let p = e?.path();
            if p.is_file() {
                fs::remove_file(&p)?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Every blob present on disk: `(hash, path, size)`.
    ///
    /// # Errors
    /// I/O errors walking the blob tree.
    pub fn list_blobs(&self) -> io::Result<Vec<(Sha256, PathBuf, u64)>> {
        let base = fsutil::join_rel(&self.root, layout::ASSET_BLOBS);
        let mut out = Vec::new();
        let shards = match fs::read_dir(&base) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e),
        };
        for shard in shards {
            let shard = shard?;
            if !shard.file_type()?.is_dir() {
                continue;
            }
            for blob in fs::read_dir(shard.path())? {
                let blob = blob?;
                if !blob.file_type()?.is_file() {
                    continue;
                }
                let name = blob.file_name();
                let Some(name) = name.to_str() else { continue };
                let stem = name.split('.').next().unwrap_or("");
                if let Ok(hash) = stem.parse::<Sha256>() {
                    out.push((hash, blob.path(), blob.metadata()?.len()));
                }
            }
        }
        out.sort_by_key(|a| a.0);
        Ok(out)
    }
}

/// Lower-case, alphanumeric extension of `name` (≤ 16 chars), or empty.
#[must_use]
pub fn extension_of(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 16
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            ext.to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

/// MIME type guess for common extensions.
#[must_use]
pub fn mime_of(ext: &str) -> Option<String> {
    let m = match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "exr" => "image/x-exr",
        "svg" => "image/svg+xml",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "ogg" => "audio/ogg",
        "aac" | "m4a" => "audio/aac",
        "wgsl" => "text/wgsl",
        "wasm" => "application/wasm",
        "fs" | "isf" => "text/x-isf",
        "json" => "application/json",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff2" => "font/woff2",
        "cube" => "text/x-cube-lut",
        _ => return None,
    };
    Some(m.to_owned())
}

/// Streams `src` into `dst` while hashing; returns `(hash, size)`.
fn copy_hashing(src: &mut dyn Read, dst: &mut dyn Write) -> io::Result<(Sha256, u64)> {
    let mut h = Sha256Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut size = 0u64;
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        h.update(&buf[..n]);
        dst.write_all(&buf[..n])?;
        size += n as u64;
    }
    Ok((finish(h), size))
}

fn finish(h: Sha256Hasher) -> Sha256 {
    let out = h.finalize();
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    Sha256(d)
}

/// sha256 of a whole file.
fn hash_file(path: &Path) -> io::Result<(Sha256, u64)> {
    let mut f = File::open(path)?;
    copy_hashing(&mut f, &mut io::sink())
}

/// `QuickId` of a file: sha256(first 16 MiB ‖ last 16 MiB ‖ size_le) (06 §16.7).
///
/// # Errors
/// I/O errors.
pub fn quick_id(path: &Path) -> io::Result<QuickId> {
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let mut h = Sha256Hasher::new();
    let mut buf = vec![0u8; CHUNK];
    let mut feed = |f: &mut File, from: u64, len: u64, h: &mut Sha256Hasher| -> io::Result<()> {
        f.seek(SeekFrom::Start(from))?;
        let mut left = len;
        while left > 0 {
            let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
            let n = f.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "file shrank while computing its quick id",
                ));
            }
            h.update(&buf[..n]);
            left -= n as u64;
        }
        Ok(())
    };
    let head = size.min(QUICK_ID_WINDOW);
    feed(&mut f, 0, head, &mut h)?;
    let tail = size.min(QUICK_ID_WINDOW);
    feed(&mut f, size - tail, tail, &mut h)?;
    h.update(size.to_le_bytes());
    Ok(QuickId {
        size,
        head_tail_sha256: finish(h),
    })
}

/// Best effort: make a blob read-only.
fn set_read_only(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perm = meta.permissions();
        perm.set_readonly(true);
        let _ = fs::set_permissions(path, perm);
    }
}

impl AssetStore for FsAssetStore {
    fn import(
        &self,
        src: &mut dyn Read,
        name: &str,
        kind: AssetKind,
    ) -> Result<AssetRef, AssetError> {
        let incoming = fsutil::join_rel(&self.root, layout::ASSET_INCOMING);
        fs::create_dir_all(&incoming).map_err(|e| AssetError::io(&incoming, e))?;
        let part = incoming.join(format!("{}.part", self.next_ulid()));
        let result = (|| {
            let mut f = File::create(&part).map_err(|e| AssetError::io(&part, e))?;
            let (hash, size) = copy_hashing(src, &mut f).map_err(|e| AssetError::io(&part, e))?;
            let ext = extension_of(name);
            let dest = self.blob_path(&hash, &ext);
            if dest.is_file() {
                // Dedupe: identical content already stored.
                drop(f);
                fs::remove_file(&part).map_err(|e| AssetError::io(&part, e))?;
            } else {
                f.sync_all().map_err(|e| AssetError::io(&part, e))?;
                drop(f);
                let shard = dest
                    .parent()
                    .ok_or_else(|| AssetError::io(&dest, io::Error::other("no parent")))?;
                fs::create_dir_all(shard).map_err(|e| AssetError::io(shard, e))?;
                fs::rename(&part, &dest).map_err(|e| AssetError::io(&dest, e))?;
                fsutil::sync_dir(shard).map_err(|e| AssetError::io(shard, e))?;
                set_read_only(&dest);
            }
            Ok(AssetRef {
                id: self.next_ulid().cast(),
                sha256: hash,
                kind,
                name: name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned(),
                mime: mime_of(&ext),
                ext,
                size,
                storage: AssetStorage::Embedded,
                meta: AssetMeta::default(),
                source: Some(AssetSource::Import {
                    path_hint: name.to_owned(),
                }),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(&part);
        }
        result
    }

    fn import_external(&self, path: &Path, kind: AssetKind) -> Result<AssetRef, AssetError> {
        let abs = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir()
                .map_err(|e| AssetError::io(path, e))?
                .join(path)
        };
        let (hash, size) = hash_file(&abs).map_err(|e| AssetError::io(&abs, e))?;
        let quick = quick_id(&abs).map_err(|e| AssetError::io(&abs, e))?;
        let base = self.root.parent().unwrap_or(&self.root);
        let path_hint =
            fsutil::rel_of(base, &abs).unwrap_or_else(|| abs.to_string_lossy().into_owned());
        let name = abs
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = extension_of(&name);
        Ok(AssetRef {
            id: self.next_ulid().cast(),
            sha256: hash,
            kind,
            mime: mime_of(&ext),
            name,
            ext,
            size,
            storage: AssetStorage::External {
                path_hint: path_hint.clone(),
                quick_id: quick,
            },
            meta: AssetMeta::default(),
            source: Some(AssetSource::Import { path_hint }),
        })
    }

    fn open(&self, a: &AssetRef) -> Result<AssetReader, AssetError> {
        let p = self.path_of(a);
        match File::open(&p) {
            Ok(f) => Ok(Box::new(f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(AssetError::Missing(a.sha256)),
            Err(e) => Err(AssetError::io(&p, e)),
        }
    }

    fn local_path(&self, a: &AssetRef) -> Option<PathBuf> {
        let p = self.path_of(a);
        p.is_file().then_some(p)
    }

    fn verify(&self, a: &AssetRef, mode: VerifyMode) -> Result<(), AssetError> {
        let p = self.path_of(a);
        let meta = match fs::metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(AssetError::Missing(a.sha256));
            }
            Err(e) => return Err(AssetError::io(&p, e)),
        };
        if meta.len() != a.size {
            return Err(AssetError::SizeMismatch {
                hash: a.sha256,
                expected: a.size,
                actual: meta.len(),
            });
        }
        match mode {
            VerifyMode::Quick => {
                if let AssetStorage::External { quick_id: q, .. } = &a.storage {
                    let now = quick_id(&p).map_err(|e| AssetError::io(&p, e))?;
                    if now != *q {
                        return Err(AssetError::HashMismatch {
                            expected: q.head_tail_sha256,
                            actual: now.head_tail_sha256,
                        });
                    }
                }
                Ok(())
            }
            VerifyMode::Full => {
                let (actual, _) = hash_file(&p).map_err(|e| AssetError::io(&p, e))?;
                if actual == a.sha256 {
                    Ok(())
                } else {
                    Err(AssetError::HashMismatch {
                        expected: a.sha256,
                        actual,
                    })
                }
            }
        }
    }

    fn relink(&self, a: &AssetRef, search: &[PathBuf]) -> Result<Option<PathBuf>, AssetError> {
        const MAX_DEPTH: usize = 6;
        let quick = match &a.storage {
            AssetStorage::External { quick_id, .. } => Some(*quick_id),
            AssetStorage::Embedded => None,
        };
        let mut stack: Vec<(PathBuf, usize)> = search.iter().map(|p| (p.clone(), 0)).collect();
        while let Some((dir, depth)) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => continue,
                Err(e) => return Err(AssetError::io(&dir, e)),
            };
            let mut subdirs = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| AssetError::io(&dir, e))?;
                let ft = entry.file_type().map_err(|e| AssetError::io(&dir, e))?;
                let path = entry.path();
                if ft.is_dir() {
                    if depth < MAX_DEPTH {
                        subdirs.push(path);
                    }
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                let len = entry
                    .metadata()
                    .map_err(|e| AssetError::io(&path, e))?
                    .len();
                if len != a.size {
                    continue;
                }
                let matches = match quick {
                    Some(q) => quick_id(&path).map_err(|e| AssetError::io(&path, e))? == q,
                    None => hash_file(&path).map_err(|e| AssetError::io(&path, e))?.0 == a.sha256,
                };
                if matches {
                    return Ok(Some(path));
                }
            }
            subdirs.sort();
            stack.extend(subdirs.into_iter().rev().map(|d| (d, depth + 1)));
        }
        Ok(None)
    }

    fn gc(&self, live: &HashSet<Sha256>, policy: &GcPolicy) -> Result<GcReport, AssetError> {
        let blobs = self
            .list_blobs()
            .map_err(|e| AssetError::io(&self.root, e))?;
        let min_age = Duration::from_secs(u64::from(policy.min_age_days) * 86_400);
        let now = SystemTime::now();
        let mut report = GcReport::default();
        for (hash, path, size) in blobs {
            if live.contains(&hash) {
                continue;
            }
            let modified = fs::metadata(&path)
                .and_then(|m| m.modified())
                .map_err(|e| AssetError::io(&path, e))?;
            let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
            if age < min_age {
                continue;
            }
            if !policy.dry_run {
                if policy.use_trash {
                    let rel = fsutil::rel_of(&self.root, &path).unwrap_or_else(|| hash.to_hex());
                    let dest =
                        fsutil::join_rel(&fsutil::join_rel(&self.root, layout::TRASH_DIR), &rel);
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent).map_err(|e| AssetError::io(parent, e))?;
                    }
                    fs::rename(&path, &dest).map_err(|e| AssetError::io(&path, e))?;
                } else {
                    fsutil::remove_file_force(&path).map_err(|e| AssetError::io(&path, e))?;
                }
                if let Some(rel) = fsutil::rel_of(&self.root, &path) {
                    fsutil::prune_empty_dirs(&self.root, &rel);
                }
            }
            report.deleted.push(hash);
            report.bytes += size;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, FsAssetStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = FsAssetStore::with_id_gen(dir.path().join("show.lux"), IdGen::deterministic(3, 5));
        (dir, s)
    }

    #[test]
    fn import_hash_matches_sha256sum_and_dedupes() {
        let (_d, s) = store();
        let a = s
            .import(&mut &b"abc"[..], "Logo.PNG", AssetKind::Image)
            .unwrap();
        // sha256("abc")
        assert_eq!(
            a.sha256.to_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!((a.ext.as_str(), a.size), ("png", 3));
        assert_eq!(a.mime.as_deref(), Some("image/png"));
        let blob = s.blob_path(&a.sha256, "png");
        assert!(blob.is_file());
        assert!(fs::metadata(&blob).unwrap().permissions().readonly());
        let b = s
            .import(&mut &b"abc"[..], "copy.png", AssetKind::Image)
            .unwrap();
        assert_eq!(a.sha256, b.sha256);
        assert_ne!(a.id, b.id);
        assert_eq!(s.list_blobs().unwrap().len(), 1);
        assert_eq!(s.clean_incoming().unwrap(), 0, "no leftover parts");
        let mut text = String::new();
        s.open(&a).unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, "abc");
        s.verify(&a, VerifyMode::Quick).unwrap();
        s.verify(&a, VerifyMode::Full).unwrap();
        assert_eq!(s.local_path(&a), Some(blob));
    }

    #[test]
    fn verify_detects_missing_and_bit_rot() {
        let (_d, s) = store();
        let a = s
            .import(&mut &b"hello"[..], "x.bin", AssetKind::Other)
            .unwrap();
        let blob = s.blob_path(&a.sha256, "bin");
        let mut perm = fs::metadata(&blob).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        fs::set_permissions(&blob, perm).unwrap();
        fs::write(&blob, b"hellO").unwrap();
        s.verify(&a, VerifyMode::Quick).unwrap();
        let err = s.verify(&a, VerifyMode::Full).unwrap_err();
        assert_eq!(err.code(), "W0812");
        fs::write(&blob, b"hi").unwrap();
        assert!(matches!(
            s.verify(&a, VerifyMode::Quick),
            Err(AssetError::SizeMismatch { .. })
        ));
        fs::remove_file(&blob).unwrap();
        assert!(matches!(
            s.verify(&a, VerifyMode::Quick),
            Err(AssetError::Missing(_))
        ));
        assert!(matches!(s.open(&a), Err(AssetError::Missing(_))));
    }

    #[test]
    fn gc_respects_live_set_age_and_dry_run() {
        let (_d, s) = store();
        let keep = s
            .import(&mut &b"keep"[..], "k.txt", AssetKind::Other)
            .unwrap();
        let drop_ = s
            .import(&mut &b"drop"[..], "d.txt", AssetKind::Other)
            .unwrap();
        let live: HashSet<Sha256> = [keep.sha256].into_iter().collect();
        // Too young under the default policy.
        let r = s.gc(&live, &GcPolicy::default()).unwrap();
        assert!(r.deleted.is_empty());
        let now = GcPolicy {
            min_age_days: 0,
            use_trash: true,
            dry_run: true,
        };
        let r = s.gc(&live, &now).unwrap();
        assert_eq!(r.deleted, vec![drop_.sha256]);
        assert_eq!(s.list_blobs().unwrap().len(), 2, "dry run");
        let r = s
            .gc(
                &live,
                &GcPolicy {
                    dry_run: false,
                    ..now
                },
            )
            .unwrap();
        assert_eq!((r.deleted.len(), r.bytes), (1, 4));
        let left: Vec<_> = s.list_blobs().unwrap().into_iter().map(|b| b.0).collect();
        assert_eq!(left, vec![keep.sha256]);
        assert!(s.root().join(".backup/trash").is_dir());
    }

    #[test]
    fn external_assets_and_relink() {
        let (d, s) = store();
        fs::create_dir_all(s.root()).unwrap();
        let media = d.path().join("media/clip.mov");
        fs::create_dir_all(media.parent().unwrap()).unwrap();
        fs::write(&media, vec![7u8; 1000]).unwrap();
        let a = s.import_external(&media, AssetKind::Video).unwrap();
        let AssetStorage::External {
            path_hint,
            quick_id: q,
        } = &a.storage
        else {
            panic!("external")
        };
        assert_eq!(path_hint, "media/clip.mov");
        assert_eq!(q.size, 1000);
        s.verify(&a, VerifyMode::Quick).unwrap();
        s.verify(&a, VerifyMode::Full).unwrap();
        // Move it; relink finds it by quick id.
        let moved = d.path().join("elsewhere/deep/renamed.mov");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&media, &moved).unwrap();
        assert!(matches!(
            s.verify(&a, VerifyMode::Quick),
            Err(AssetError::Missing(_))
        ));
        let found = s.relink(&a, &[d.path().join("elsewhere")]).unwrap();
        assert_eq!(found, Some(moved));
    }

    #[test]
    fn quick_id_covers_head_tail_and_size() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        fs::write(&p, b"0123456789").unwrap();
        let q1 = quick_id(&p).unwrap();
        fs::write(&p, b"0123456788").unwrap();
        assert_ne!(quick_id(&p).unwrap(), q1);
        assert_eq!(q1.size, 10);
    }

    #[test]
    fn extensions() {
        assert_eq!(extension_of("a/b/Photo.JPG"), "jpg");
        assert_eq!(extension_of(".hidden"), "");
        assert_eq!(extension_of("noext"), "");
        assert_eq!(extension_of("x.t a r"), "");
    }
}
