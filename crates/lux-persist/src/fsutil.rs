//! Small filesystem helpers shared by the store, the asset store, the journal and the lock.
//!
//! Atomic replacement follows 06 §18.3: write `path.tmp-<id>`, `fsync` it, `rename` it over
//! `path` (atomic on POSIX and on NTFS, where `std::fs::rename` uses `MoveFileExW` with
//! `MOVEFILE_REPLACE_EXISTING`), then `fsync` the parent directory once per directory.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Joins a `/`-separated relative path onto `root` component by component.
///
/// The result never leaves `root`: segments that are not a single plain file name (`.`,
/// `..`, roots, drive prefixes, or names that contain a platform separator such as `\` on
/// Windows) are dropped. Relative paths come from project files and from client-supplied
/// records (asset `ext`, snapshot listings), so they are untrusted.
pub(crate) fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        let mut comps = Path::new(seg).components();
        if let (Some(Component::Normal(name)), None) = (comps.next(), comps.next()) {
            p.push(name);
        }
    }
    p
}

/// `/`-separated relative path of `path` under `root` (`None` if outside or not UTF-8).
pub(crate) fn rel_of(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut out = String::new();
    for c in rel.components() {
        let Component::Normal(s) = c else {
            return None;
        };
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(s.to_str()?);
    }
    Some(out)
}

/// `fsync` a directory (no-op where directories cannot be opened, e.g. Windows).
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Writes `bytes` to `tmp`, fsyncs it and renames it over `dest`. Does not fsync the parent
/// directory (callers batch that per directory). Removes `tmp` on failure.
pub(crate) fn write_replace(dest: &Path, tmp: &Path, bytes: &[u8]) -> io::Result<()> {
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(tmp, dest)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// Atomically replaces `dest` with `bytes` (temp file in the same directory, fsync, rename,
/// fsync of the directory). `tag` makes the temp name unique (`<name>.tmp-<tag>`).
pub(crate) fn atomic_write(dest: &Path, bytes: &[u8], tag: &str) -> io::Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("destination has no parent directory"))?;
    fs::create_dir_all(parent)?;
    let tmp = tmp_path(dest, tag);
    write_replace(dest, &tmp, bytes)?;
    sync_dir(parent)
}

/// `<dest>.tmp-<tag>`.
pub(crate) fn tmp_path(dest: &Path, tag: &str) -> PathBuf {
    let mut name = dest
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".tmp-");
    name.push(tag);
    dest.with_file_name(name)
}

/// `true` for leftover temp files of interrupted writes (`*.tmp-*`).
pub(crate) fn is_tmp_name(name: &str) -> bool {
    name.contains(".tmp-")
}

/// Reads a file, refusing files larger than `limit`.
pub(crate) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, ReadError> {
    let f = File::open(path).map_err(ReadError::Io)?;
    let size = f.metadata().map_err(ReadError::Io)?.len();
    if size > limit {
        return Err(ReadError::TooLarge { size, limit });
    }
    let mut buf = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    f.take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(ReadError::Io)?;
    if buf.len() as u64 > limit {
        return Err(ReadError::TooLarge {
            size: buf.len() as u64,
            limit,
        });
    }
    Ok(buf)
}

/// Failure of [`read_limited`].
#[derive(Debug)]
pub(crate) enum ReadError {
    Io(io::Error),
    TooLarge { size: u64, limit: u64 },
}

/// Every regular file under `root` (recursive), as sorted `/`-separated relative paths,
/// skipping top-level directories whose names are in `skip_top`. Symlinks are not followed.
pub(crate) fn walk_files(root: &Path, skip_top: &[&str]) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound && dir != root => continue,
            Err(e) => return Err(e),
        };
        for entry in entries {
            let entry = entry?;
            let ft = entry.file_type()?;
            let path = entry.path();
            if dir == root {
                let name = entry.file_name();
                if skip_top.iter().any(|s| name == *s) {
                    continue;
                }
            }
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file()
                && let Some(rel) = rel_of(root, &path)
            {
                out.push(rel);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Removes a file, clearing a read-only attribute first if needed (Windows refuses to delete
/// read-only files; blobs are marked read-only).
pub(crate) fn remove_file_force(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(first) => {
            let meta = fs::metadata(path)?;
            let mut perm = meta.permissions();
            if !perm.readonly() {
                return Err(first);
            }
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            fs::set_permissions(path, perm)?;
            fs::remove_file(path)
        }
    }
}

/// Removes `rel`'s now-empty parent directories up to (excluding) `root`.
pub(crate) fn prune_empty_dirs(root: &Path, rel: &str) {
    let mut p = join_rel(root, rel);
    while p.pop() && p != root && p.starts_with(root) {
        if fs::remove_dir(&p).is_err() {
            break;
        }
    }
}

/// Directories (relative to `root`) touched by writing the given relative files.
pub(crate) fn parent_dirs<'a>(
    root: &Path,
    rels: impl IntoIterator<Item = &'a str>,
) -> Vec<PathBuf> {
    let set: BTreeSet<PathBuf> = rels
        .into_iter()
        .filter_map(|r| join_rel(root, r).parent().map(Path::to_path_buf))
        .collect();
    set.into_iter().collect()
}

/// Milliseconds since the Unix epoch.
pub(crate) fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// RFC 3339 UTC timestamp with millisecond precision, e.g. `2026-12-07T19:03:11.120Z`.
pub(crate) fn rfc3339_ms(t: SystemTime) -> String {
    let ms = unix_ms(t);
    let secs = ms / 1000;
    let (y, mo, d) = civil_from_days(i64::try_from(secs / 86_400).unwrap_or(0));
    let sod = secs % 86_400;
    format!(
        "{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        sod / 3600,
        (sod / 60) % 60,
        sod % 60,
        ms % 1000
    )
}

/// RFC 3339 UTC timestamp with second precision, e.g. `2026-11-02T18:00:00Z`.
pub(crate) fn rfc3339_s(t: SystemTime) -> String {
    let mut s = rfc3339_ms(t);
    // `…SS.mmmZ` → `…SSZ`
    s.truncate(s.len() - 5);
    s.push('Z');
    s
}

/// Compact UTC stamp for file names: `yyyymmdd-hhmmss`.
pub(crate) fn file_stamp(t: SystemTime) -> String {
    let s = rfc3339_s(t);
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    format!("{}-{}", &digits[..8], &digits[8..14])
}

/// Parses the timestamps written by [`rfc3339_ms`] / [`rfc3339_s`] (UTC `Z`, optional
/// fraction). Returns `None` for anything else.
pub(crate) fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut dp = date.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let mo: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut tp = hms.split(':');
    let h: u64 = tp.next()?.parse().ok()?;
    let mi: u64 = tp.next()?.parse().ok()?;
    let sec: u64 = tp.next()?.parse().ok()?;
    if tp.next().is_some() || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    let mut ms = 0u64;
    if !frac.is_empty() {
        if !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let f3: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = f3.parse().ok()?;
    }
    let days = days_from_civil(y, mo, d);
    let secs = u64::try_from(days).ok()? * 86_400 + h * 3600 + mi * 60 + sec;
    UNIX_EPOCH.checked_add(Duration::from_millis(secs * 1000 + ms))
}

/// Howard Hinnant's `civil_from_days`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// Howard Hinnant's `days_from_civil`.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Host name for lock records (best effort, no `unsafe`).
pub(crate) fn host_name() -> String {
    #[cfg(target_os = "linux")]
    if let Ok(s) = fs::read_to_string("/proc/sys/kernel/hostname") {
        let s = s.trim();
        if !s.is_empty() {
            return s.to_owned();
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return v.trim().to_owned();
        }
    }
    "localhost".to_owned()
}

/// Whether process `pid` is alive on this host: `Some` where it can be determined (Linux via
/// `/proc`), `None` otherwise.
pub(crate) fn pid_alive(pid: u32) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        Some(Path::new("/proc").join(pid.to_string()).exists())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_round_trip() {
        let t = UNIX_EPOCH + Duration::from_millis(1_796_670_191_120);
        let s = rfc3339_ms(t);
        assert_eq!(s, "2026-12-07T19:03:11.120Z");
        assert_eq!(parse_rfc3339(&s), Some(t));
        assert_eq!(rfc3339_s(t), "2026-12-07T19:03:11Z");
        assert_eq!(file_stamp(t), "20261207-190311");
        assert_eq!(rfc3339_ms(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            parse_rfc3339("2000-02-29T00:00:00Z"),
            Some(UNIX_EPOCH + Duration::from_secs(951_782_400))
        );
        assert_eq!(parse_rfc3339("2000-13-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339("yesterday"), None);
        for days in [-1000i64, 0, 1, 59, 60, 365, 10_957, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn rel_paths() {
        let root = Path::new("/a/b");
        assert_eq!(join_rel(root, "x/y.json"), Path::new("/a/b/x/y.json"));
        // Untrusted relative paths never escape the root.
        assert_eq!(
            join_rel(root, "assets/blobs/ab/h.x/../../../../etc/passwd"),
            Path::new("/a/b/assets/blobs/ab/h.x/etc/passwd")
        );
        assert_eq!(
            join_rel(root, "/etc/./passwd"),
            Path::new("/a/b/etc/passwd")
        );
        assert_eq!(join_rel(root, ".."), Path::new("/a/b"));
        assert_eq!(
            rel_of(root, Path::new("/a/b/x/y.json")).as_deref(),
            Some("x/y.json")
        );
        assert_eq!(rel_of(root, Path::new("/a/c")), None);
        assert_eq!(
            tmp_path(Path::new("/a/f.json"), "X"),
            Path::new("/a/f.json.tmp-X")
        );
        assert!(is_tmp_name("f.json.tmp-01ABC"));
    }

    #[test]
    fn atomic_write_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/f.json");
        atomic_write(&p, b"hello", "t1").unwrap();
        atomic_write(&p, b"world", "t2").unwrap();
        assert_eq!(fs::read(&p).unwrap(), b"world");
        assert!(matches!(
            read_limited(&p, 3),
            Err(ReadError::TooLarge { size: 5, limit: 3 })
        ));
        assert_eq!(read_limited(&p, 5).unwrap(), b"world");
        assert_eq!(walk_files(dir.path(), &[]).unwrap(), vec!["sub/f.json"]);
        fs::remove_file(&p).unwrap();
        prune_empty_dirs(dir.path(), "sub/f.json");
        assert!(!dir.path().join("sub").exists());
    }
}
