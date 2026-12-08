//! Engine log files: one per spawn in `<log_dir>/engine-<yyyymmdd-hhmmss>-<n>.log`, the last
//! 10 kept; [`tail`] serves `engine_logs_tail` and the failure screen (07 §2.2).

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Engine logs kept in the log dir.
pub const KEEP_LOGS: usize = 10;

/// At most this much of a log is read for a tail.
const TAIL_BYTES: u64 = 256 * 1024;

/// Creates `dir` (`0700` on Unix).
fn create_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// `yyyymmdd-hhmmss` (UTC) for `t`.
fn stamp(t: SystemTime) -> String {
    let secs = t
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (H. Hinnant), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}",
        rem / 3600,
        (rem / 60) % 60,
        rem % 60
    )
}

fn is_engine_log(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("engine-") && n.ends_with(".log"))
}

/// Path of a new log file in `dir` (the directory is created `0700`, the file `0600` on Unix).
///
/// # Errors
/// I/O errors.
pub fn new_log_file(dir: &Path) -> std::io::Result<PathBuf> {
    create_dir(dir)?;
    let base = format!("engine-{}", stamp(SystemTime::now()));
    for n in 0u32..1000 {
        let path = dir.join(format!("{base}-{n}.log"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many engine logs in one second"))
}

/// Removes ANSI escape sequences (`ESC [ … final`) so the tail reads as plain text.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The last `lines` lines of `file` (lossy UTF-8, ANSI colours removed; at most 256 KiB
/// read from the end).
///
/// # Errors
/// I/O errors.
pub fn tail(file: &Path, lines: u32) -> std::io::Result<String> {
    let mut f = std::fs::File::open(file)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    // A read starting mid-file begins with a partial line: drop it.
    let text = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    let all: Vec<&str> = text.lines().collect();
    let n = usize::try_from(lines).unwrap_or(usize::MAX);
    let from = all.len().saturating_sub(n);
    let mut out = all
        .get(from..)
        .unwrap_or_default()
        .iter()
        .map(|l| strip_ansi(l))
        .collect::<Vec<_>>()
        .join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// The newest engine log in `dir`, if any.
#[must_use]
pub fn latest(dir: &Path) -> Option<PathBuf> {
    sorted_logs(dir).ok()?.pop()
}

/// Engine logs in `dir`, oldest first (names sort by time, then by sequence).
fn sorted_logs(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| is_engine_log(p))
        .collect();
    logs.sort_by_key(|p| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // `engine-<stamp>-<n>.log`: order by stamp, then numerically by n.
        let stem = name.trim_end_matches(".log");
        let (head, n) = stem.rsplit_once('-').unwrap_or((stem, "0"));
        (head.to_owned(), n.parse::<u32>().unwrap_or(0))
    });
    Ok(logs)
}

/// Deletes all but the newest `keep` engine logs in `dir`.
///
/// # Errors
/// I/O errors.
pub fn prune(dir: &Path, keep: usize) -> std::io::Result<()> {
    let logs = match sorted_logs(dir) {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let excess = logs.len().saturating_sub(keep);
    for p in logs.iter().take(excess) {
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stamp_is_utc_civil_time() {
        assert_eq!(stamp(UNIX_EPOCH), "19700101-000000");
        // 2026-12-08T13:22:23Z
        let t = UNIX_EPOCH + Duration::from_secs(1_796_736_143);
        assert_eq!(stamp(t), "20261208-132223");
        // Leap day.
        let t = UNIX_EPOCH + Duration::from_secs(951_782_400);
        assert_eq!(stamp(t), "20000229-000000");
    }

    #[test]
    fn new_files_are_unique_and_private() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("engine");
        let a = new_log_file(&logs).unwrap();
        let b = new_log_file(&logs).unwrap();
        assert_ne!(a, b);
        assert!(a.is_file() && b.is_file());
        assert!(is_engine_log(&a));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&a).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let mode = std::fs::metadata(&logs).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(latest(&logs), Some(b));
    }

    #[test]
    fn tail_returns_the_last_lines_without_colours() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("engine-x-0.log");
        std::fs::write(
            &f,
            "one\ntwo\n\u{1b}[2m2026\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m three\nfour\n",
        )
        .unwrap();
        assert_eq!(tail(&f, 2).unwrap(), "2026  INFO three\nfour\n");
        assert_eq!(tail(&f, 100).unwrap().lines().count(), 4);
        assert_eq!(tail(&f, 0).unwrap(), "");
        let empty = dir.path().join("empty.log");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(tail(&empty, 5).unwrap(), "");
        assert!(tail(&dir.path().join("missing.log"), 5).is_err());
    }

    #[test]
    fn tail_of_a_large_file_reads_only_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big.log");
        let mut s = String::new();
        for i in 0..40_000 {
            s.push_str(&format!("line {i} with some padding text\n"));
        }
        std::fs::write(&f, &s).unwrap();
        let t = tail(&f, 3).unwrap();
        assert_eq!(
            t,
            "line 39997 with some padding text\nline 39998 with some padding text\nline 39999 with some padding text\n"
        );
        // Asking for everything never yields a partial first line.
        let all = tail(&f, u32::MAX).unwrap();
        assert!(all.starts_with("line "), "{}", &all[..40]);
    }

    #[test]
    fn prune_keeps_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "engine-20261201-000000-0.log",
            "engine-20261202-000000-0.log",
            "engine-20261202-000000-2.log",
            "engine-20261202-000000-10.log",
            "engine-20261203-000000-0.log",
            "other.log",
        ] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        prune(dir.path(), 2).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "engine-20261202-000000-10.log",
                "engine-20261203-000000-0.log",
                "other.log"
            ]
        );
        prune(&dir.path().join("missing"), 2).unwrap();
    }
}
