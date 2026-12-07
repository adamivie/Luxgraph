//! Runtime discovery file (01 §2.3) and the `--sidecar` announce line (01 §18.3, 07 §2.2).
//!
//! On a successful bind the engine writes `<runtime_dir>/luxgraph/engine-<port>.json`
//! (mode `0600`, written atomically) holding the port and the **local owner token**; Studio
//! reads it to attach. It is deleted on clean shutdown; a file whose pid is no longer alive is
//! stale and ignored / overwritten. In sidecar mode the engine additionally prints one JSON
//! line on stdout ([`SidecarAnnounce`]) so the desktop shell learns the port chosen by
//! `--port 0`.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// `schema` of the runtime file.
pub const RUNTIME_SCHEMA: &str = "luxgraph/runtime@1.0.0";

/// Contents of the runtime file.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeFile {
    /// Always [`RUNTIME_SCHEMA`].
    pub schema: String,
    /// Engine pid.
    pub pid: u32,
    /// Bound port.
    pub port: u16,
    /// Bound IP.
    pub bind: String,
    /// Local owner token (base64url, role `admin`).
    pub token: String,
    /// Start time, RFC 3339 UTC.
    pub started: String,
    /// Open project, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl std::fmt::Debug for RuntimeFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeFile")
            .field("pid", &self.pid)
            .field("port", &self.port)
            .field("bind", &self.bind)
            .field("token", &"<redacted>")
            .field("started", &self.started)
            .field("project", &self.project)
            .finish()
    }
}

impl RuntimeFile {
    /// Describe this process listening on `addr`.
    #[must_use]
    pub fn new(addr: SocketAddr, token: &str, project: Option<&Path>) -> Self {
        Self {
            schema: RUNTIME_SCHEMA.to_owned(),
            pid: std::process::id(),
            port: addr.port(),
            bind: addr.ip().to_string(),
            token: token.to_owned(),
            started: rfc3339_utc(SystemTime::now()),
            project: project.map(|p| p.display().to_string()),
        }
    }

    /// File path for `port` below `dir` (the `luxgraph` runtime directory).
    #[must_use]
    pub fn path_in(dir: &Path, port: u16) -> PathBuf {
        dir.join(format!("engine-{port}.json"))
    }

    /// Write atomically (temp file + rename) with mode `0600`, creating `dir` (`0700`).
    ///
    /// # Errors
    /// I/O errors.
    pub fn write(&self, dir: &Path) -> std::io::Result<PathBuf> {
        create_private_dir(dir)?;
        let path = Self::path_in(dir, self.port);
        let tmp = dir.join(format!(".engine-{}.{}.tmp", self.port, self.pid));
        let json = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        {
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            let mut f = opts.open(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// Read one file.
    ///
    /// # Errors
    /// I/O or JSON errors.
    pub fn read(path: &Path) -> std::io::Result<Self> {
        let b = std::fs::read(path)?;
        serde_json::from_slice(&b).map_err(std::io::Error::other)
    }

    /// Every runtime file in `dir` whose engine is still alive (stale files are skipped).
    #[must_use]
    pub fn live_in(dir: &Path) -> Vec<(PathBuf, Self)> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out: Vec<(PathBuf, Self)> = rd
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("engine-") && n.ends_with(".json"))
            })
            .filter_map(|p| Self::read(&p).ok().map(|f| (p, f)))
            .filter(|(_, f)| f.schema == RUNTIME_SCHEMA && pid_alive(f.pid))
            .collect();
        out.sort_by_key(|(_, f)| f.port);
        out
    }

    /// `true` if an existing file at this port belongs to a live, different process.
    #[must_use]
    pub fn taken_by_other(dir: &Path, port: u16) -> bool {
        Self::read(&Self::path_in(dir, port))
            .is_ok_and(|f| f.pid != std::process::id() && pid_alive(f.pid))
    }

    /// Remove our file (clean shutdown). Leaves files of other live processes alone.
    ///
    /// # Errors
    /// I/O errors other than "not found".
    pub fn remove(dir: &Path, port: u16) -> std::io::Result<()> {
        let path = Self::path_in(dir, port);
        match Self::read(&path) {
            Ok(f) if f.pid != std::process::id() && pid_alive(f.pid) => Ok(()),
            _ => match std::fs::remove_file(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                r => r,
            },
        }
    }
}

/// Create `dir` (`0700`) or verify an existing one: it must be a real directory (not a
/// symlink) owned by the effective user, and group/other permission bits are cleared. This
/// matters for the temp-dir fallbacks, where another local user could pre-create the
/// directory to read or redirect the files written there.
///
/// # Errors
/// I/O errors; [`std::io::ErrorKind::PermissionDenied`] if the directory is not ours.
pub(crate) fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = std::fs::symlink_metadata(dir)?;
        // SAFETY: `geteuid` has no preconditions, touches no memory and cannot fail.
        let me = unsafe { libc::geteuid() };
        if !meta.is_dir() || meta.uid() != me {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{} is not a directory owned by the current user",
                    dir.display()
                ),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

/// The platform runtime directory for discovery files (`…/luxgraph` or `…/LuxGraph/run`).
#[must_use]
pub fn runtime_dir() -> PathBuf {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(target_os = "macos") {
        if let Some(home) = env("HOME") {
            return home.join("Library/Application Support/LuxGraph/run");
        }
    } else if cfg!(windows) {
        if let Some(d) = env("LOCALAPPDATA") {
            return d.join("LuxGraph").join("run");
        }
    } else if let Some(d) = env("XDG_RUNTIME_DIR") {
        return d.join("luxgraph");
    }
    // No per-user runtime dir: a per-user directory in the temp dir (created 0700).
    let user = env("USER")
        .or_else(|| env("USERNAME"))
        .map_or_else(|| "user".to_owned(), |u| u.display().to_string());
    std::env::temp_dir().join(format!("luxgraph-{user}"))
}

/// `true` if a process with `pid` exists.
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(unix)]
    {
        let Ok(p) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: `kill` with signal 0 only checks for existence / permission; no signal is
        // delivered and no memory is touched.
        let r = unsafe { libc::kill(p, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        win::pid_alive(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        // Without a liveness probe on this platform, treat the file as live; the bind check
        // (one engine per port) still detects a dead engine when its port is free.
        let _ = pid;
        true
    }
}

/// Windows process liveness: open the process and test whether its handle is signalled
/// (a process handle becomes signalled when the process exits, so this is exact even for
/// processes whose exit code happens to equal `STILL_ACTIVE`).
#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    type Bool = i32;

    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const ERROR_ACCESS_DENIED: u32 = 5;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> Handle;
        fn WaitForSingleObject(handle: Handle, millis: u32) -> u32;
        fn CloseHandle(handle: Handle) -> Bool;
        fn GetLastError() -> u32;
    }

    pub(super) fn pid_alive(pid: u32) -> bool {
        // SAFETY: OpenProcess takes plain values and returns null on failure.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
        if h.is_null() {
            // A process we may not open (another user's, protected) still exists; any other
            // failure (ERROR_INVALID_PARAMETER) means there is no such process.
            // SAFETY: no preconditions.
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        // SAFETY: `h` is a valid process handle opened above with SYNCHRONIZE access; a zero
        // timeout only polls its state.
        let alive = unsafe { WaitForSingleObject(h, 0) } == WAIT_TIMEOUT;
        // SAFETY: `h` was opened above and is closed exactly once.
        unsafe { CloseHandle(h) };
        alive
    }
}

/// The JSON line a `--sidecar` engine prints on stdout once listening.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarAnnounce {
    /// Always `"listening"`.
    pub event: String,
    /// Pid.
    pub pid: u32,
    /// Port.
    pub port: u16,
    /// `ws://…/ws` endpoint.
    pub url: String,
    /// Runtime file path (holds the token; the token itself is never printed).
    pub runtime_file: Option<String>,
}

impl SidecarAnnounce {
    /// Announce for `addr`.
    #[must_use]
    pub fn new(addr: SocketAddr, runtime_file: Option<&Path>) -> Self {
        let host = if addr.ip().is_unspecified() {
            "127.0.0.1".to_owned()
        } else if addr.is_ipv6() {
            format!("[{}]", addr.ip())
        } else {
            addr.ip().to_string()
        };
        Self {
            event: "listening".to_owned(),
            pid: std::process::id(),
            port: addr.port(),
            url: format!("ws://{host}:{}/ws", addr.port()),
            runtime_file: runtime_file.map(|p| p.display().to_string()),
        }
    }

    /// The single stdout line (JSON + `\n`).
    #[must_use]
    pub fn line(&self) -> String {
        let mut s = serde_json::to_string(self).unwrap_or_default();
        s.push('\n');
        s
    }
}

/// RFC 3339 UTC timestamp with second precision.
#[must_use]
pub fn rfc3339_utc(t: SystemTime) -> String {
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
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;

    #[test]
    fn timestamps() {
        assert_eq!(rfc3339_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            rfc3339_utc(UNIX_EPOCH + Duration::from_secs(1_796_637_600)),
            "2026-12-07T10:00:00Z"
        );
        assert_eq!(
            rfc3339_utc(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00Z"
        );
    }

    #[test]
    fn write_read_remove() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().join("luxgraph");
        let f = RuntimeFile::new(SocketAddr::from(([127, 0, 0, 1], 7700)), "tok", None);
        let p = f.write(&d).unwrap();
        assert_eq!(p, d.join("engine-7700.json"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(&d).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(RuntimeFile::read(&p).unwrap(), f);
        assert_eq!(RuntimeFile::live_in(&d).len(), 1);
        assert!(!RuntimeFile::taken_by_other(&d, 7700));
        assert!(!format!("{f:?}").contains("tok\""));
        RuntimeFile::remove(&d, 7700).unwrap();
        assert!(!p.exists());
        RuntimeFile::remove(&d, 7700).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_is_tightened_and_symlinks_are_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        // A pre-existing, world-writable directory of ours is tightened to 0700.
        let open = tmp.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        create_private_dir(&open).unwrap();
        assert_eq!(
            std::fs::metadata(&open).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // A symlink planted where the directory should be is refused.
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&open, &link).unwrap();
        let err = create_private_dir(&link).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        let f = RuntimeFile::new(SocketAddr::from(([127, 0, 0, 1], 7701)), "tok", None);
        assert!(f.write(&link).is_err());
    }

    /// Child-process helper for [`pid_liveness_probe`]: blocks until its stdin closes. Ignored
    /// so it only runs when that test starts it explicitly.
    #[test]
    #[ignore = "helper process for pid_liveness_probe"]
    fn helper_block_until_stdin_closes() {
        let mut sink = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink).unwrap();
    }

    #[test]
    fn pid_liveness_probe() {
        use std::process::{Command, Stdio};
        assert!(pid_alive(std::process::id()));
        // A child (this test binary, running the blocking helper) is alive until its stdin
        // closes, and gone once it has exited and been reaped.
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "discovery::tests::helper_block_until_stdin_closes",
                "--ignored",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(pid_alive(pid), "a running child is alive");
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(!pid_alive(pid), "an exited, reaped child is gone");
        assert!(!pid_alive(u32::MAX - 7));
    }

    #[test]
    fn stale_files_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut f = RuntimeFile::new(SocketAddr::from(([127, 0, 0, 1], 7701)), "t", None);
        f.pid = u32::MAX - 7; // no such process
        f.write(dir.path()).unwrap();
        assert!(RuntimeFile::live_in(dir.path()).is_empty());
        assert!(!RuntimeFile::taken_by_other(dir.path(), 7701));
    }

    #[test]
    fn announce_line() {
        let a = SidecarAnnounce::new(SocketAddr::from(([0, 0, 0, 0], 4321)), None);
        let l = a.line();
        assert!(l.ends_with('\n'));
        let v: serde_json::Value = serde_json::from_str(l.trim()).unwrap();
        assert_eq!(v["url"], "ws://127.0.0.1:4321/ws");
        assert_eq!(v["event"], "listening");
    }
}
