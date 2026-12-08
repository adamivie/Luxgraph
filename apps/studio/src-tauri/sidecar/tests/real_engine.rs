//! SidecarManager against the real `lux-engine` binary (docs/dev/M1c-B3.md §4.9): spawn with
//! every per-user dir redirected, attach via the runtime file, an owner-token session and the
//! `tauri://localhost` origin accepted, survive a hard kill (restart with backoff, new pid),
//! clean stop through `sys.shutdown`, attach to an engine started independently (never
//! restarted by us, re-attached when it comes back), stale runtime files ignored, a crash
//! loop → `Failed`, a locked project → `Failed` without retries.
//!
//! The engine binary: `LUX_ENGINE_BIN`, else `<CARGO_TARGET_DIR or <repo>/target>/debug/
//! lux-engine[.exe]`. Without one the tests fail with instructions (CI builds it first);
//! they never silently skip.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration tests"
)]

use std::ffi::OsString;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lux_sidecar::machine::{SidecarEvent, StatusView};
use lux_sidecar::runtime_file::RuntimeFile;
use lux_sidecar::{EventSink, SidecarConfig, SidecarError, SidecarManager, SidecarNotice};

/// Generous: a debug engine on a loaded 4-core CI runner seeds and compiles First Light.
const WAIT: Duration = Duration::from_secs(60);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn engine_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("LUX_ENGINE_BIN").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(|| repo_root().join("target"), PathBuf::from);
    let bin = target
        .join("debug")
        .join(format!("lux-engine{}", std::env::consts::EXE_SUFFIX));
    assert!(
        bin.is_file(),
        "no lux-engine binary at {}: build it first (`cargo build -p lux-engine` at the repo \
         root with the same CARGO_TARGET_DIR) or set LUX_ENGINE_BIN",
        bin.display()
    );
    bin
}

/// Per-test isolated dirs: runtime, data, config, logs.
struct Sandbox {
    dir: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, sub: &str) -> PathBuf {
        let p = self.dir.path().join(sub);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// The runtime dir the engine writes to (`<runtime env>/luxgraph` on Linux).
    fn runtime_dir(&self) -> PathBuf {
        let base = self.path("run");
        if cfg!(target_os = "macos") {
            base.join("Library/Application Support/LuxGraph/run")
        } else if cfg!(windows) {
            base.join("LuxGraph").join("run")
        } else {
            base.join("luxgraph")
        }
    }

    /// Environment that points every per-user dir of the engine into the sandbox.
    fn env(&self) -> Vec<(OsString, OsString)> {
        let run = self.path("run").into_os_string();
        let mut env = vec![
            (
                "LUXGRAPH_DATA_DIR".into(),
                self.path("data").into_os_string(),
            ),
            (
                "LUXGRAPH_CONFIG_DIR".into(),
                self.path("config").into_os_string(),
            ),
            (
                "LUXGRAPH_CACHE_DIR".into(),
                self.path("cache").into_os_string(),
            ),
            ("LUX_GPU".into(), "0".into()),
        ];
        if cfg!(target_os = "macos") {
            env.push(("HOME".into(), run));
        } else if cfg!(windows) {
            env.push(("LOCALAPPDATA".into(), run));
        } else {
            env.push(("XDG_RUNTIME_DIR".into(), run));
        }
        env
    }

    fn config(&self) -> SidecarConfig {
        let mut cfg = SidecarConfig::new(engine_bin(), self.path("logs"));
        cfg.runtime_dir = self.runtime_dir();
        cfg.env = self.env();
        cfg.extra_args = vec!["--gpu".into(), "off".into(), "--threads".into(), "1".into()];
        cfg.machine.start_timeout = WAIT;
        cfg
    }

    /// A copy of `examples/first-light`.
    fn project(&self) -> PathBuf {
        let dst = self.path("project");
        copy_dir(&repo_root().join("examples/first-light"), &dst);
        dst
    }

    /// An engine started independently of the manager (as an install engine would be).
    fn independent_engine(&self, project: Option<&Path>) -> Child {
        let mut cmd = Command::new(engine_bin());
        cmd.args([
            "studio",
            "--sidecar",
            "--port",
            "0",
            "--gpu",
            "off",
            "--threads",
            "1",
        ]);
        if let Some(p) = project {
            cmd.arg("--project").arg(p);
        }
        for (k, v) in self.env() {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }
}

fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), to).unwrap();
        }
    }
}

type Seen = Arc<Mutex<Vec<SidecarNotice>>>;

fn collect() -> (EventSink, Seen) {
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let s = Arc::clone(&seen);
    (
        Arc::new(move |n: &SidecarNotice| s.lock().unwrap().push(n.clone())),
        seen,
    )
}

/// Waits until a notice after index `from` matches; returns its index.
fn wait_notice(
    seen: &Seen,
    from: usize,
    what: &str,
    pred: impl Fn(&SidecarNotice) -> bool,
) -> usize {
    let deadline = Instant::now() + WAIT;
    loop {
        {
            let all = seen.lock().unwrap();
            if let Some(i) = all.iter().skip(from).position(&pred) {
                return from + i;
            }
            if Instant::now() > deadline {
                panic!("timed out waiting for {what}; notices: {all:#?}");
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn attached(n: &SidecarNotice) -> Option<(u32, bool)> {
    match &n.status {
        StatusView::Attached {
            pid, spawned_by_us, ..
        } if matches!(n.event, Some(SidecarEvent::Attached { .. })) => Some((*pid, *spawned_by_us)),
        _ => None,
    }
}

/// `lux-engine ctl <method>` against the endpoint with the owner token (from the env, never
/// on the command line).
fn ctl(url: &str, token: &str, method: &str) -> Result<serde_json::Value, String> {
    let out = Command::new(engine_bin())
        .args(["ctl", "--url", url, "--timeout", "20", method])
        .env("LUX_TOKEN", token)
        .env("LUX_LOG", "error")
        .output()
        .unwrap();
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

/// The WebSocket upgrade status line for `/ws` with `origin` (raw HTTP: no client crate).
fn ws_upgrade_status(port: u16, origin: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    write!(
        s,
        "GET /ws HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Protocol: luxgraph.v1\r\nOrigin: {origin}\r\n\r\n"
    )
    .unwrap();
    let mut buf = [0u8; 512];
    let n = s.read(&mut buf).unwrap();
    String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned()
}

fn kill_hard(pid: u32) {
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).unwrap();
        // SAFETY: plain syscall on a pid this test started (through the manager).
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    }
    #[cfg(windows)]
    {
        let st = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
    }
}

#[test]
fn spawns_attaches_survives_a_kill_and_stops_cleanly() {
    let sb = Sandbox::new();
    let mut cfg = sb.config();
    cfg.machine.backoff = vec![Duration::from_millis(200)];
    let (sink, seen) = collect();
    let m = SidecarManager::start(cfg, sink).unwrap();

    // First start: the default project is seeded, the runtime file appears, attached.
    let i = wait_notice(&seen, 0, "attached", |n| attached(n).is_some());
    let (pid1, ours) = attached(&seen.lock().unwrap()[i]).unwrap();
    assert!(ours, "spawned by the manager");
    let (ep, spawned) = m.endpoint().unwrap();
    assert!(spawned);
    assert_eq!(ep.pid, pid1);
    assert!(
        ep.project
            .as_deref()
            .is_some_and(|p| p.contains("first-light")),
        "{:?}",
        ep.project
    );
    let rf = RuntimeFile::read(&RuntimeFile::path_in(&sb.runtime_dir(), ep.port)).unwrap();
    assert_eq!(rf.pid, pid1);
    assert_eq!(rf.ws_url(), ep.url);

    // The owner token opens a session; the desktop webview's origin is accepted, others not.
    let status = ctl(&ep.url, ep.token.expose(), "sys.status").unwrap();
    assert!(status.is_object(), "{status}");
    assert!(ws_upgrade_status(ep.port, "tauri://localhost").contains(" 101 "));
    assert!(ws_upgrade_status(ep.port, "http://tauri.localhost").contains(" 101 "));
    assert!(!ws_upgrade_status(ep.port, "https://evil.example").contains(" 101 "));
    assert!(ctl(&ep.url, "not-the-token", "sys.status").is_err());

    // A hard kill: Lost → Restarted(1) → Attached with a new pid and a new token.
    let mark = seen.lock().unwrap().len();
    kill_hard(pid1);
    wait_notice(&seen, mark, "lost", |n| {
        matches!(n.event, Some(SidecarEvent::Lost { .. }))
    });
    wait_notice(&seen, mark, "restarted", |n| {
        matches!(n.event, Some(SidecarEvent::Restarted { attempt: 1 }))
    });
    let i = wait_notice(&seen, mark, "re-attached", |n| attached(n).is_some());
    let (pid2, ours) = attached(&seen.lock().unwrap()[i]).unwrap();
    assert!(ours);
    assert_ne!(pid1, pid2);
    let (ep2, _) = m.endpoint().unwrap();
    assert_ne!(ep2.token, ep.token, "a new engine has a new owner token");
    ctl(&ep2.url, ep2.token.expose(), "sys.status").unwrap();
    assert!(m.logs_tail(200).unwrap().contains("listening"));

    // `sys.shutdown` from a client: clean exit 0 → Stopped, the runtime file is removed.
    let mark = seen.lock().unwrap().len();
    ctl(&ep2.url, ep2.token.expose(), "sys.shutdown").unwrap();
    wait_notice(&seen, mark, "stopped", |n| {
        matches!(n.event, Some(SidecarEvent::Stopped { code: Some(0) }))
    });
    assert_eq!(m.status(), StatusView::Stopped { code: Some(0) });
    assert!(RuntimeFile::live_in(&sb.runtime_dir()).is_empty());

    // "Start engine" again, then the quit flow's stop: sys.shutdown + wait.
    let mark = seen.lock().unwrap().len();
    m.restart(false);
    let i = wait_notice(&seen, mark, "attached again", |n| attached(n).is_some());
    let (pid3, _) = attached(&seen.lock().unwrap()[i]).unwrap();
    let (ep3, _) = m.endpoint().unwrap();
    ctl(&ep3.url, ep3.token.expose(), "sys.shutdown").unwrap();
    assert!(m.stop_and_wait(Duration::from_secs(20)));
    assert!(matches!(m.status(), StatusView::Stopped { .. }));
    assert!(!lux_sidecar::process::pid_alive(pid3));
    m.shutdown();
}

#[test]
fn user_stop_terminates_and_restart_in_safe_mode() {
    let sb = Sandbox::new();
    let mut cfg = sb.config();
    cfg.project = Some(sb.project());
    let (sink, seen) = collect();
    let m = SidecarManager::start(cfg, sink).unwrap();
    let i = wait_notice(&seen, 0, "attached", |n| attached(n).is_some());
    let (pid1, _) = attached(&seen.lock().unwrap()[i]).unwrap();
    let (ep, _) = m.endpoint().unwrap();
    assert!(
        ep.project
            .as_deref()
            .is_some_and(|p| p.ends_with("project")),
        "{:?}",
        ep.project
    );

    let mark = seen.lock().unwrap().len();
    m.restart(true);
    wait_notice(&seen, mark, "safe mode", |n| {
        matches!(n.event, Some(SidecarEvent::SafeMode))
    });
    let i = wait_notice(&seen, mark, "attached in safe mode", |n| {
        attached(n).is_some()
    });
    let (pid2, _) = attached(&seen.lock().unwrap()[i]).unwrap();
    assert_ne!(pid1, pid2);
    assert!(
        !lux_sidecar::process::pid_alive(pid1),
        "the old engine was terminated"
    );
    assert!(matches!(
        m.status(),
        StatusView::Attached {
            safe_mode: true,
            ..
        }
    ));

    let mark = seen.lock().unwrap().len();
    m.stop();
    wait_notice(&seen, mark, "stopped", |n| {
        matches!(n.event, Some(SidecarEvent::Stopped { .. }))
    });
    assert!(!lux_sidecar::process::pid_alive(pid2));
    m.shutdown();
}

#[test]
fn attaches_to_an_independent_engine_and_never_restarts_it() {
    let sb = Sandbox::new();
    let mut engine = sb.independent_engine(None);
    // Wait for its runtime file.
    let deadline = Instant::now() + WAIT;
    let first = loop {
        if let Some((_, f)) = RuntimeFile::live_in(&sb.runtime_dir()).into_iter().next() {
            break f;
        }
        assert!(
            Instant::now() < deadline,
            "the independent engine never wrote its runtime file"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(first.pid, engine.id());

    let (sink, seen) = collect();
    let m = SidecarManager::start(sb.config(), sink).unwrap();
    let i = wait_notice(&seen, 0, "attached", |n| attached(n).is_some());
    assert_eq!(
        attached(&seen.lock().unwrap()[i]),
        Some((engine.id(), false))
    );
    // Stop and restart are refused for it: stop is a no-op, restart reconnects to it.
    m.stop();
    let mark = seen.lock().unwrap().len();
    m.restart(false);
    let i = wait_notice(&seen, mark, "re-attached", |n| attached(n).is_some());
    assert_eq!(
        attached(&seen.lock().unwrap()[i]),
        Some((engine.id(), false))
    );
    assert!(lux_sidecar::process::pid_alive(engine.id()));

    // It dies: lost, then probing — no engine of our own within the re-attach window.
    let mark = seen.lock().unwrap().len();
    engine.kill().unwrap();
    engine.wait().unwrap();
    wait_notice(&seen, mark, "lost", |n| {
        matches!(n.event, Some(SidecarEvent::Lost { .. }))
    });
    assert_eq!(m.status(), StatusView::Probing);
    // It comes back (a service manager restarting it): re-attached, still not ours.
    let mut again = sb.independent_engine(None);
    let i = wait_notice(&seen, mark, "attached to the new engine", |n| {
        attached(n).is_some()
    });
    assert_eq!(
        attached(&seen.lock().unwrap()[i]),
        Some((again.id(), false))
    );
    assert!(
        !seen.lock().unwrap()[mark..]
            .iter()
            .any(|n| matches!(n.status, StatusView::Spawning { .. })),
        "the manager must not spawn while the install engine comes back"
    );
    m.shutdown();
    // The manager leaves an engine it did not start running.
    assert!(lux_sidecar::process::pid_alive(again.id()));
    again.kill().unwrap();
    again.wait().unwrap();
}

#[test]
fn stale_runtime_files_are_ignored() {
    let sb = Sandbox::new();
    let dir = sb.runtime_dir();
    std::fs::create_dir_all(&dir).unwrap();
    // A runtime file left by a crashed engine (its pid is gone).
    std::fs::write(
        RuntimeFile::path_in(&dir, 7799),
        r#"{"schema":"luxgraph/runtime@1.0.0","pid":2147483632,"port":7799,"bind":"127.0.0.1","token":"stale","started":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    let (sink, seen) = collect();
    let m = SidecarManager::start(sb.config(), sink).unwrap();
    let i = wait_notice(&seen, 0, "attached", |n| attached(n).is_some());
    let (pid, ours) = attached(&seen.lock().unwrap()[i]).unwrap();
    assert!(ours);
    assert_ne!(pid, 2_147_483_632);
    let (ep, _) = m.endpoint().unwrap();
    assert_ne!(ep.port, 7799);
    // Wait for the stop: `shutdown` alone ends the supervisor and leaves a spawned engine
    // running (the detached sidecar outlives the shell by design), which would leak it.
    assert!(m.stop_and_wait(Duration::ZERO));
    assert!(!lux_sidecar::process::pid_alive(pid));
    m.shutdown();
}

#[test]
fn an_engine_that_rejects_its_arguments_fails_without_retries() {
    let sb = Sandbox::new();
    let mut cfg = sb.config();
    // Rejected by the engine's argument parser at once (exit 2): retrying cannot help.
    cfg.extra_args = vec!["--no-such-flag".into()];
    cfg.machine.backoff = vec![Duration::from_millis(50)];
    let (sink, seen) = collect();
    let m = SidecarManager::start(cfg, sink).unwrap();
    wait_notice(&seen, 0, "usage failure", |n| {
        matches!(
            n.event,
            Some(SidecarEvent::Failed {
                error: SidecarError::ExitedEarly(Some(2))
            })
        )
    });
    let restarts = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|n| matches!(n.event, Some(SidecarEvent::Restarted { .. })))
        .count();
    assert_eq!(restarts, 0);
    assert!(m.logs_tail(20).unwrap().contains("--no-such-flag"));
    m.shutdown();
}

#[test]
fn a_locked_project_fails_without_retries() {
    let sb = Sandbox::new();
    let project = sb.project();
    // Another engine holds the project, announced in a runtime dir this manager does not read.
    let other = Sandbox::new();
    let mut holder = {
        let mut cmd = Command::new(engine_bin());
        cmd.args([
            "studio",
            "--sidecar",
            "--port",
            "0",
            "--gpu",
            "off",
            "--threads",
            "1",
            "--project",
        ])
        .arg(&project);
        for (k, v) in other.env() {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let deadline = Instant::now() + WAIT;
    while RuntimeFile::live_in(&other.runtime_dir()).is_empty() {
        assert!(Instant::now() < deadline, "the holder never started");
        std::thread::sleep(Duration::from_millis(50));
    }

    let mut cfg = sb.config();
    cfg.project = Some(project);
    let (sink, seen) = collect();
    let m = SidecarManager::start(cfg, sink).unwrap();
    wait_notice(&seen, 0, "locked", |n| {
        matches!(
            n.event,
            Some(SidecarEvent::Failed {
                error: SidecarError::ProjectLocked
            })
        )
    });
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|n| matches!(n.event, Some(SidecarEvent::Restarted { .. }))),
        "exit 4 is never retried"
    );
    m.shutdown();
    holder.kill().unwrap();
    holder.wait().unwrap();
}
