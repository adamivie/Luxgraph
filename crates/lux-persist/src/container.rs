//! Zip containers (06 §16.10): a `show.lux` *file* is a zip of the project directory.
//!
//! * **Detection:** the ZIP local-file magic `PK\x03\x04`.
//! * **Opening:** entries are validated and extracted into a working directory; the project is
//!   then handled as a directory project.
//! * **Packing:** deterministic. Entries are the regular files of the working directory sorted
//!   by path, with `/` separators, a fixed timestamp (1980-01-01 00:00:00), fixed permissions
//!   (0644), Deflate for text and Stored for blobs, Zip64 where needed. `.autosave/`, `.cache/`,
//!   `.backup/`, `.user/`, `.git/` and leftover temp files are excluded. Identical trees produce
//!   identical bytes. The archive is written to `<file>.tmp-<id>`, fsynced and renamed over the
//!   original.
//! * **Security** (01 §15.1): entries with absolute paths, `..`, drive letters, backslashes or
//!   NUL bytes are rejected, as are symlinks and other non-regular entries. Limits: total
//!   uncompressed size, entry count, per-entry Deflate ratio (zip bombs) and per-file JSON size.
//!   Declared sizes are not trusted: extraction stops at the declared size + 1 byte.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::fsutil;
use crate::layout;
use crate::store::{LoadError, LoadLimits};

/// Top-level directories never packed into a zip (06 §16.10).
pub const EXCLUDED_TOP: &[&str] = &[".autosave", ".cache", ".backup", ".user", ".git"];

/// `true` if `path` is a file starting with the ZIP local-file magic.
#[must_use]
pub fn is_zip(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == *b"PK\x03\x04"
}

fn container(msg: impl Into<String>) -> LoadError {
    LoadError::Container { msg: msg.into() }
}

/// Validates an entry name: relative, `/`-separated, no `..`, no drive letters, no
/// backslashes, no NUL, no empty segments.
fn check_entry_name(name: &str) -> Result<(), LoadError> {
    let bad = |why: &str| container(format!("rejected zip entry {name:?}: {why}"));
    if name.is_empty() {
        return Err(bad("empty name"));
    }
    if name.starts_with('/') {
        return Err(bad("absolute path"));
    }
    if name.contains('\\') {
        return Err(bad("backslash in path"));
    }
    if name.contains('\0') {
        return Err(bad("NUL in path"));
    }
    let first = name.split('/').next().unwrap_or("");
    if first.len() >= 2 && first.as_bytes()[1] == b':' {
        return Err(bad("drive letter"));
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(bad("empty, '.' or '..' segment"));
        }
    }
    Ok(())
}

/// Reads `project.json` from the archive (≤ the project.json limit).
///
/// # Errors
/// [`LoadError::Container`] for corrupt archives, [`LoadError::NotAProject`] without
/// `project.json`, [`LoadError::Limit`].
pub fn read_project_json(file: &Path, limits: &LoadLimits) -> Result<Vec<u8>, LoadError> {
    let f = File::open(file).map_err(|e| LoadError::Io {
        path: file.display().to_string(),
        msg: e.to_string(),
    })?;
    let mut archive =
        ZipArchive::new(BufReader::new(f)).map_err(|e| container(format!("corrupt zip: {e}")))?;
    let mut entry = archive
        .by_name(layout::PROJECT_JSON)
        .map_err(|_| LoadError::NotAProject {
            path: file.display().to_string(),
        })?;
    if entry.size() > limits.max_project_json_bytes {
        return Err(LoadError::Limit {
            what: format!(
                "project.json is {} bytes (limit {})",
                entry.size(),
                limits.max_project_json_bytes
            ),
        });
    }
    let mut buf = Vec::new();
    (&mut entry)
        .take(limits.max_project_json_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| container(format!("corrupt zip entry project.json: {e}")))?;
    if buf.len() as u64 > limits.max_project_json_bytes {
        return Err(LoadError::Limit {
            what: "project.json exceeds its limit".into(),
        });
    }
    Ok(buf)
}

/// Extracts `file` into `workdir` (created; must not exist or be empty) after validating
/// every entry.
///
/// # Errors
/// [`LoadError::Container`] for rejected entries or corrupt data, [`LoadError::Limit`],
/// [`LoadError::Io`].
pub fn extract(file: &Path, workdir: &Path, limits: &LoadLimits) -> Result<u64, LoadError> {
    let io_err = |p: &Path, e: io::Error| LoadError::Io {
        path: p.display().to_string(),
        msg: e.to_string(),
    };
    let f = File::open(file).map_err(|e| io_err(file, e))?;
    let mut archive =
        ZipArchive::new(BufReader::new(f)).map_err(|e| container(format!("corrupt zip: {e}")))?;
    if archive.len() > limits.max_zip_entries {
        return Err(LoadError::Limit {
            what: format!(
                "zip has {} entries (limit {})",
                archive.len(),
                limits.max_zip_entries
            ),
        });
    }
    // Pass 1: validate names, types and declared sizes before writing anything.
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| container(format!("corrupt zip entry {i}: {e}")))?;
        let name = entry
            .name()
            .map_err(|e| container(format!("zip entry {i} has an undecodable name: {e}")))?
            .into_owned();
        check_entry_name(&name)?;
        if entry.is_symlink() {
            return Err(container(format!("rejected zip entry {name:?}: symlink")));
        }
        if let Some(mode) = entry.unix_mode() {
            let kind = mode & 0o170_000;
            if kind != 0 && kind != 0o100_000 && kind != 0o040_000 {
                return Err(container(format!(
                    "rejected zip entry {name:?}: not a regular file or directory"
                )));
            }
        }
        if entry.is_dir() {
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > limits.max_project_bytes {
            return Err(LoadError::Limit {
                what: format!(
                    "zip expands to more than {} bytes",
                    limits.max_project_bytes
                ),
            });
        }
        if entry.compression() != CompressionMethod::Stored {
            let ratio_limit = limits
                .max_zip_ratio
                .saturating_mul(entry.compressed_size().max(1));
            if entry.size() > ratio_limit {
                return Err(LoadError::Limit {
                    what: format!(
                        "zip entry {name:?} has a compression ratio above {}:1",
                        limits.max_zip_ratio
                    ),
                });
            }
        }
        if name.ends_with(".json") && entry.size() > limits.max_file_bytes {
            return Err(LoadError::Limit {
                what: format!("{name} is larger than {} bytes", limits.max_file_bytes),
            });
        }
    }
    fs::create_dir_all(workdir).map_err(|e| io_err(workdir, e))?;
    // Pass 2: extract, never trusting declared sizes.
    let mut written: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| container(format!("corrupt zip entry {i}: {e}")))?;
        let name = entry
            .name()
            .map_err(|e| container(format!("zip entry {i} has an undecodable name: {e}")))?
            .into_owned();
        let top = name.split('/').next().unwrap_or("");
        if EXCLUDED_TOP.contains(&top) {
            continue;
        }
        let dest = fsutil::join_rel(workdir, &name);
        if entry.is_dir() {
            fs::create_dir_all(&dest).map_err(|e| io_err(&dest, e))?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
        }
        let declared = entry.size();
        let mut out = File::create(&dest).map_err(|e| io_err(&dest, e))?;
        let n = io::copy(&mut (&mut entry).take(declared + 1), &mut out)
            .map_err(|e| container(format!("corrupt zip entry {name:?}: {e}")))?;
        if n != declared {
            return Err(container(format!(
                "zip entry {name:?} does not match its declared size"
            )));
        }
        out.sync_all().map_err(|e| io_err(&dest, e))?;
        written += n;
    }
    Ok(written)
}

/// Files of `root` that belong in a zip, sorted.
///
/// # Errors
/// I/O errors walking the tree.
pub fn packable_files(root: &Path) -> io::Result<Vec<String>> {
    Ok(fsutil::walk_files(root, EXCLUDED_TOP)?
        .into_iter()
        .filter(|rel| {
            !rel.starts_with(&format!("{}/", layout::ASSET_INCOMING))
                && !rel.rsplit('/').next().is_some_and(fsutil::is_tmp_name)
        })
        .collect())
}

/// Writes a deterministic zip of `files` (relative to `root`) to `out`.
fn write_zip<W: Write + io::Seek>(root: &Path, files: &[String], out: W) -> io::Result<W> {
    let mut zip = ZipWriter::new(out);
    let base = SimpleFileOptions::default()
        .last_modified_time(DateTime::default())
        .unix_permissions(0o644);
    let blobs_prefix = format!("{}/", layout::ASSET_BLOBS);
    for rel in files {
        let path = fsutil::join_rel(root, rel);
        let size = fs::metadata(&path)?.len();
        let method = if rel.starts_with(&blobs_prefix) {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let opts = base
            .compression_method(method)
            .large_file(size >= u64::from(u32::MAX));
        zip.start_file(rel.as_str(), opts)
            .map_err(io::Error::other)?;
        let mut f = File::open(&path)?;
        io::copy(&mut f, &mut zip)?;
    }
    zip.finish().map_err(io::Error::other)
}

/// Packs `root` into `dest` atomically (temp file, fsync, rename, fsync of the directory).
/// Returns the archive size.
///
/// # Errors
/// I/O errors; `dest` is untouched on failure.
pub fn pack(root: &Path, dest: &Path, tag: &str) -> io::Result<u64> {
    let files = packable_files(root)?;
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("zip destination has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let tmp = fsutil::tmp_path(dest, tag);
    let result = (|| {
        let f = File::create(&tmp)?;
        let w = write_zip(root, &files, BufWriter::new(f))?;
        let f = w.into_inner().map_err(io::IntoInnerError::into_error)?;
        f.sync_all()?;
        let len = f.metadata()?.len();
        drop(f);
        fs::rename(&tmp, dest)?;
        fsutil::sync_dir(parent)?;
        Ok(len)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Packs the given files of `root` into an in-memory zip (pre-migration backups).
///
/// # Errors
/// I/O errors.
pub fn pack_to_vec(root: &Path, files: &[String]) -> io::Result<Vec<u8>> {
    let cursor = write_zip(root, files, io::Cursor::new(Vec::new()))?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> LoadLimits {
        LoadLimits::default()
    }

    fn tree(root: &Path) {
        fs::create_dir_all(root.join("content/graphs")).unwrap();
        fs::create_dir_all(root.join("assets/blobs/sha256/ab")).unwrap();
        fs::create_dir_all(root.join(".autosave")).unwrap();
        fs::write(
            root.join("project.json"),
            b"{\"schema\":\"luxgraph/project@1.0.0\"}\n",
        )
        .unwrap();
        fs::write(root.join("content/graphs/g.json"), b"{}\n").unwrap();
        fs::write(root.join("assets/blobs/sha256/ab/abcd.png"), vec![1u8; 100]).unwrap();
        fs::write(root.join(".autosave/clean"), b"x").unwrap();
        fs::write(root.join("project.json.tmp-X"), b"partial").unwrap();
    }

    #[test]
    fn pack_is_deterministic_and_extracts() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        tree(&a);
        let z1 = d.path().join("one.lux");
        let z2 = d.path().join("two.lux");
        pack(&a, &z1, "t1").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        pack(&a, &z2, "t2").unwrap();
        assert_eq!(fs::read(&z1).unwrap(), fs::read(&z2).unwrap());
        assert!(is_zip(&z1));
        assert!(!is_zip(&a.join("project.json")));
        let w = d.path().join("work");
        extract(&z1, &w, &limits()).unwrap();
        let files = fsutil::walk_files(&w, &[]).unwrap();
        assert_eq!(
            files,
            vec![
                "assets/blobs/sha256/ab/abcd.png",
                "content/graphs/g.json",
                "project.json"
            ]
        );
        assert_eq!(
            read_project_json(&z1, &limits()).unwrap(),
            fs::read(a.join("project.json")).unwrap()
        );
    }

    fn zip_with(entries: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
        for (name, bytes, m) in entries {
            zip.start_file(*name, SimpleFileOptions::default().compression_method(*m))
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn hostile_entries_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        for name in [
            "/etc/passwd",
            "../evil",
            "a/../../evil",
            "C:/x",
            "a\\b",
            "a//b",
        ] {
            let p = d.path().join("bad.lux");
            fs::write(&p, zip_with(&[(name, b"x", CompressionMethod::Stored)])).unwrap();
            let err = extract(&p, &d.path().join("w"), &limits()).unwrap_err();
            assert!(
                matches!(err, LoadError::Container { .. }),
                "{name}: {err:?}"
            );
        }
        assert!(!d.path().join("evil").exists());
    }

    #[test]
    fn zip_bombs_and_entry_limits() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("bomb.lux");
        let zeros = vec![0u8; 4 * 1024 * 1024];
        fs::write(
            &p,
            zip_with(&[("big.bin", &zeros, CompressionMethod::Deflated)]),
        )
        .unwrap();
        let err = extract(&p, &d.path().join("w"), &limits()).unwrap_err();
        assert!(matches!(err, LoadError::Limit { .. }), "{err:?}");
        let small = LoadLimits {
            max_zip_entries: 1,
            ..LoadLimits::default()
        };
        fs::write(
            &p,
            zip_with(&[
                ("a", b"1", CompressionMethod::Stored),
                ("b", b"2", CompressionMethod::Stored),
            ]),
        )
        .unwrap();
        assert!(matches!(
            extract(&p, &d.path().join("w2"), &small),
            Err(LoadError::Limit { .. })
        ));
        let tiny = LoadLimits {
            max_project_bytes: 1,
            ..LoadLimits::default()
        };
        assert!(matches!(
            extract(&p, &d.path().join("w3"), &tiny),
            Err(LoadError::Limit { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_entries_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let mut zip = ZipWriter::new(io::Cursor::new(Vec::new()));
        zip.add_symlink("link", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        let bytes = zip.finish().unwrap().into_inner();
        let p = d.path().join("s.lux");
        fs::write(&p, bytes).unwrap();
        assert!(matches!(
            extract(&p, &d.path().join("w"), &limits()),
            Err(LoadError::Container { .. })
        ));
    }
}
