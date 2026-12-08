//! Engine processes: detached spawn (01 §2.1: the engine outlives the Studio when the show
//! must keep running), liveness and stop.
//!
//! * Unix: `process_group(0)` (own process group, so a terminal Ctrl+C or the Studio's group
//!   never reaches it); stdin null; stdout/stderr appended to the spawn's log file (never a
//!   pipe: a pipe would break when the Studio quits and the engine keeps running).
//! * Windows: `CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW`.
//! * Stop: SIGTERM, then SIGKILL after a grace period (Unix; SIGTERM is the engine's clean
//!   shutdown with the clean marker). Windows has no graceful signal for a windowless
//!   process: `TerminateProcess` at once, and the autosave journal recovers the edits. A
//!   graceful stop on every OS is the Studio's `sys.shutdown` followed by [`EngineChild::
//!   wait_exit`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::SidecarError;

/// Poll period while waiting for a child to exit.
const EXIT_POLL: Duration = Duration::from_millis(25);

/// How to start the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnSpec {
    /// The bundled `lux-engine` (next to the shell executable; `externalBin`).
    pub engine_bin: PathBuf,
    /// Project to open (`--project`); `None` = the engine's default project.
    pub project: Option<PathBuf>,
    /// `--safe-mode`.
    pub safe_mode: bool,
    /// Log file for stdout + stderr.
    pub log_file: PathBuf,
    /// Extra arguments (tests: `--gpu off`).
    pub extra_args: Vec<OsString>,
    /// Extra environment (tests: redirected runtime/data/config dirs).
    pub env: Vec<(OsString, OsString)>,
}

impl SpawnSpec {
    /// `studio --sidecar --port 0 [--project P] [--safe-mode] <extra>`: the `studio` command
    /// resolves the default project (seeded from First Light on first launch) and, with
    /// `--sidecar`, writes the runtime file and announces on stdout without serving the web
    /// app (the shell bundles the Studio).
    #[must_use]
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["studio", "--sidecar", "--port", "0"]
            .into_iter()
            .map(OsString::from)
            .collect();
        if let Some(p) = &self.project {
            a.push("--project".into());
            a.push(p.as_os_str().to_owned());
        }
        if self.safe_mode {
            a.push("--safe-mode".into());
        }
        a.extend(self.extra_args.iter().cloned());
        a
    }
}

/// A spawned engine.
#[derive(Debug)]
pub struct EngineChild {
    child: std::process::Child,
    /// Cached exit, once observed.
    exited: Option<Option<i32>>,
}

impl EngineChild {
    /// Spawns the engine detached.
    ///
    /// # Errors
    /// [`SidecarError::EngineMissing`] / [`SidecarError::SpawnFailed`].
    pub fn spawn(spec: &SpawnSpec) -> Result<Self, SidecarError> {
        if !spec.engine_bin.is_file() {
            return Err(SidecarError::EngineMissing(
                spec.engine_bin.display().to_string(),
            ));
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&spec.log_file)
            .map_err(|e| SidecarError::Io(format!("{}: {e}", spec.log_file.display())))?;
        let log_err = log
            .try_clone()
            .map_err(|e| SidecarError::Io(format!("{}: {e}", spec.log_file.display())))?;
        let mut cmd = Command::new(&spec.engine_bin);
        cmd.args(spec.args())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        detach(&mut cmd);
        match cmd.spawn() {
            Ok(child) => Ok(Self {
                child,
                exited: None,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(SidecarError::EngineMissing(
                spec.engine_bin.display().to_string(),
            )),
            Err(e) => Err(SidecarError::SpawnFailed(e.to_string())),
        }
    }

    /// Pid.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Non-blocking exit check: `Some(code)` once exited (`None` inside = signal).
    ///
    /// # Errors
    /// I/O errors from the OS.
    pub fn try_exit(&mut self) -> std::io::Result<Option<Option<i32>>> {
        if let Some(e) = self.exited {
            return Ok(Some(e));
        }
        let r = self.child.try_wait()?.map(|s| s.code());
        if r.is_some() {
            self.exited = r;
        }
        Ok(r)
    }

    /// Waits up to `timeout` for the process to exit by itself (after `sys.shutdown`).
    ///
    /// # Errors
    /// I/O errors from the OS.
    pub fn wait_exit(&mut self, timeout: Duration) -> std::io::Result<Option<Option<i32>>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(code) = self.try_exit()? {
                return Ok(Some(code));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            std::thread::sleep(EXIT_POLL.min(deadline - now));
        }
    }

    /// Stop: SIGTERM then SIGKILL after `grace` (Unix); `TerminateProcess` (Windows). Returns
    /// the exit code (`None` = killed by a signal).
    ///
    /// # Errors
    /// I/O errors from the OS.
    pub fn terminate(&mut self, grace: Duration) -> std::io::Result<Option<i32>> {
        if let Some(code) = self.try_exit()? {
            return Ok(code);
        }
        #[cfg(unix)]
        {
            if let Ok(pid) = libc::pid_t::try_from(self.child.id()) {
                // SAFETY: plain syscall on our own child's pid (not yet reaped, so the pid
                // cannot have been reused); no memory is touched.
                let _ = unsafe { libc::kill(pid, libc::SIGTERM) };
            }
            if let Some(code) = self.wait_exit(grace)? {
                return Ok(code);
            }
        }
        #[cfg(not(unix))]
        let _ = grace;
        match self.child.kill() {
            Ok(()) => {}
            // Exited between the check and the kill.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
            Err(e) => return Err(e),
        }
        let code = self.child.wait()?.code();
        self.exited = Some(code);
        Ok(code)
    }
}

#[cfg(unix)]
fn detach(cmd: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    cmd.process_group(0);
}

#[cfg(windows)]
fn detach(cmd: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // DETACHED_PROCESS and CREATE_NO_WINDOW are both documented for console processes;
    // DETACHED_PROCESS wins and the engine has no console (its output goes to the log file).
    cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW);
}

#[cfg(not(any(unix, windows)))]
fn detach(_cmd: &mut Command) {}

/// `true` if a process with `pid` exists (Unix `kill(pid, 0)`, Windows `OpenProcess`). Where
/// liveness cannot be determined the answer is `true`; the `/health` probe decides then.
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    imp::pid_alive(pid)
}

#[cfg(unix)]
mod imp {
    pub(super) fn pid_alive(pid: u32) -> bool {
        // pid 0 and negative pids address process groups in kill(2), never one process.
        let Ok(p) = libc::pid_t::try_from(pid) else {
            return false;
        };
        if p <= 0 {
            return false;
        }
        // SAFETY: signal 0 performs only the existence / permission check; nothing is
        // delivered and no memory is touched.
        if unsafe { libc::kill(p, 0) } == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    pub(super) fn pid_alive(pid: u32) -> bool {
        // SAFETY: OpenProcess takes plain values and returns null on failure.
        let h = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if h.is_null() {
            // Access denied means it exists (another user's or a protected process).
            // SAFETY: no preconditions.
            return unsafe { GetLastError() } != ERROR_INVALID_PARAMETER;
        }
        // SAFETY: `h` is a valid process handle with SYNCHRONIZE access; a zero timeout only
        // polls its state (signalled once the process has exited).
        let state = unsafe { WaitForSingleObject(h, 0) };
        // SAFETY: `h` was opened above and is closed exactly once.
        unsafe { CloseHandle(h) };
        state != WAIT_OBJECT_0
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub(super) fn pid_alive(_pid: u32) -> bool {
        true
    }
}

/// The engine executable name on this OS.
#[must_use]
pub fn engine_file_name() -> String {
    format!("lux-engine{}", std::env::consts::EXE_SUFFIX)
}

/// The bundled engine next to `shell_exe` (`lux-engine` / `lux-engine.exe`, as the Tauri
/// bundler places `externalBin`), or `LUX_ENGINE_BIN` when set (dev and tests).
#[must_use]
pub fn bundled_engine(shell_exe: &Path) -> PathBuf {
    bundled_engine_from(shell_exe, std::env::var_os("LUX_ENGINE_BIN"))
}

fn bundled_engine_from(shell_exe: &Path, env: Option<OsString>) -> PathBuf {
    if let Some(p) = env.filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    shell_exe
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(engine_file_name())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
mod tests {
    use super::*;

    fn spec() -> SpawnSpec {
        SpawnSpec {
            engine_bin: PathBuf::from("/nonexistent/lux-engine"),
            project: None,
            safe_mode: false,
            log_file: PathBuf::from("/nonexistent/log"),
            extra_args: Vec::new(),
            env: Vec::new(),
        }
    }

    #[test]
    fn args_for_the_default_project() {
        assert_eq!(
            spec().args(),
            ["studio", "--sidecar", "--port", "0"].map(OsString::from)
        );
    }

    #[test]
    fn args_with_project_safe_mode_and_extras() {
        let s = SpawnSpec {
            project: Some(PathBuf::from("/shows/tonight")),
            safe_mode: true,
            extra_args: vec!["--gpu".into(), "off".into()],
            ..spec()
        };
        assert_eq!(
            s.args(),
            [
                "studio",
                "--sidecar",
                "--port",
                "0",
                "--project",
                "/shows/tonight",
                "--safe-mode",
                "--gpu",
                "off"
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn a_missing_binary_is_reported_as_such() {
        let err = EngineChild::spawn(&spec()).unwrap_err();
        assert_eq!(
            err,
            SidecarError::EngineMissing("/nonexistent/lux-engine".to_owned())
        );
    }

    #[test]
    fn bundled_engine_sits_next_to_the_shell_or_comes_from_the_env() {
        let exe = Path::new("/opt/LuxGraph/lux-studio");
        assert_eq!(
            bundled_engine_from(exe, None),
            Path::new("/opt/LuxGraph").join(engine_file_name())
        );
        assert_eq!(
            bundled_engine_from(exe, Some(OsString::new())),
            Path::new("/opt/LuxGraph").join(engine_file_name())
        );
        assert_eq!(
            bundled_engine_from(exe, Some("/dev/engine".into())),
            PathBuf::from("/dev/engine")
        );
    }

    #[test]
    fn own_pid_is_alive_and_impossible_pids_are_not() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0x7fff_fff0));
    }

    /// A real child: spawn, observe it alive, terminate it, observe the exit.
    #[cfg(unix)]
    #[test]
    fn terminate_and_exit_of_a_real_child() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-engine");
        std::fs::write(&bin, "#!/bin/sh\nexec sleep 30\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let s = SpawnSpec {
            engine_bin: bin,
            log_file: dir.path().join("engine.log"),
            ..spec()
        };
        let mut child = EngineChild::spawn(&s).unwrap();
        assert!(pid_alive(child.pid()));
        assert_eq!(child.try_exit().unwrap(), None);
        assert_eq!(child.wait_exit(Duration::from_millis(50)).unwrap(), None);
        // `sleep` dies from SIGTERM: no exit code.
        assert_eq!(child.terminate(Duration::from_secs(5)).unwrap(), None);
        assert_eq!(child.try_exit().unwrap(), Some(None));
        assert!(!pid_alive(child.pid()));
    }

    #[cfg(unix)]
    #[test]
    fn exit_codes_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake-engine");
        std::fs::write(&bin, "#!/bin/sh\necho \"started $*\"\nexit 4\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let log = dir.path().join("engine.log");
        let s = SpawnSpec {
            engine_bin: bin,
            log_file: log.clone(),
            ..spec()
        };
        let mut child = EngineChild::spawn(&s).unwrap();
        assert_eq!(
            child.wait_exit(Duration::from_secs(10)).unwrap(),
            Some(Some(4))
        );
        assert_eq!(child.terminate(Duration::from_secs(1)).unwrap(), Some(4));
        let text = std::fs::read_to_string(log).unwrap();
        assert!(text.contains("started studio --sidecar --port 0"), "{text}");
    }
}
