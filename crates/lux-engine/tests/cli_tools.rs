//! The M1 command line end to end: `doctor` output, `token` lifecycle, `check` / `project`
//! exit codes, `run --port 0 --sidecar` with the runtime discovery file and `ctl`, the project
//! lock (exit 4), and a crash loop in `boot.json` booting into safe mode (outputs disarmed).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Capture, TempDir, demo_project, example_dir};
use serde_json::Value;

/// The binary with every per-user directory redirected under `home`.
fn bin(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lux-engine"));
    c.env("LUXGRAPH_CONFIG_DIR", home.join("config"))
        .env("LUXGRAPH_DATA_DIR", home.join("data"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("LUX_NO_RTKIT", "1")
        .env_remove("LUX_TOKEN")
        .env("LUX_LOG", "warn");
    c
}

fn code(out: &std::process::Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

#[test]
fn doctor_reports_every_section() {
    let home = TempDir::new("doctor");
    let out = bin(home.path())
        .args(["doctor", "--jitter-ms", "50"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        code(&out),
        0,
        "{text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for section in ["system:", "rt:", "timing:", "network:", "state:", "api:"] {
        assert!(text.contains(section), "missing {section}:\n{text}");
    }
    assert!(text.contains("Render (Rt):"), "{text}");
    assert!(text.contains("sleep jitter (50 ms sample"), "{text}");
    assert!(text.contains("running engines: none"), "{text}");
    assert!(
        text.lines().last().unwrap().ends_with("failure(s)"),
        "{text}"
    );

    let out = bin(home.path())
        .args(["doctor", "--json", "--jitter-ms", "0"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = v["checks"].as_array().unwrap();
    assert!(checks.iter().any(|c| c["name"] == "boot journal"));
    assert!(
        !checks
            .iter()
            .any(|c| c["name"].as_str().unwrap().starts_with("sleep jitter"))
    );
}

#[test]
fn token_lifecycle() {
    let home = TempDir::new("tokens");
    let out = bin(home.path())
        .args(["token", "create", "iPad FOH", "--role", "operator"])
        .output()
        .unwrap();
    assert_eq!(code(&out), 0);
    let secret = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert_eq!(secret.len(), 43, "32 random bytes, base64url: {secret}");

    let list = bin(home.path()).args(["token", "list"]).output().unwrap();
    let text = String::from_utf8_lossy(&list.stdout);
    assert!(text.starts_with("iPad FOH\toperator\tcreated "), "{text}");
    assert!(!text.contains(&secret));
    let file = std::fs::read_to_string(home.path().join("config/tokens.json")).unwrap();
    assert!(!file.contains(&secret), "only the salted hash is stored");

    let dup = bin(home.path())
        .args(["token", "create", "iPad FOH"])
        .output()
        .unwrap();
    assert_eq!(code(&dup), 2, "usage error");
    let bad_role = bin(home.path())
        .args(["token", "create", "x", "--role", "root"])
        .output()
        .unwrap();
    assert_eq!(code(&bad_role), 2);

    assert_eq!(
        code(
            &bin(home.path())
                .args(["token", "revoke", "iPad FOH"])
                .output()
                .unwrap()
        ),
        0
    );
    assert_eq!(
        code(
            &bin(home.path())
                .args(["token", "revoke", "iPad FOH"])
                .output()
                .unwrap()
        ),
        2
    );
}

#[test]
fn check_and_project_tools_exit_codes() {
    let home = TempDir::new("check");
    let proj = home.path().join("show");
    common::copy_dir(&example_dir(), &proj);

    let out = bin(home.path()).arg("check").arg(&proj).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(code(&out), 0, "{text}");
    assert!(
        text.contains("812 pixel(s)") && text.contains("0 error(s)"),
        "{text}"
    );

    let json = bin(home.path())
        .args(["check", "--json"])
        .arg(&proj)
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(v["errors"], 0);

    let missing = bin(home.path())
        .args(["check", "/nonexistent/lux-project"])
        .output()
        .unwrap();
    assert_eq!(code(&missing), 5, "load failure");

    // fmt makes the project canonical; project check is then clean.
    let fmt = bin(home.path())
        .args(["project", "fmt"])
        .arg(&proj)
        .output()
        .unwrap();
    assert_eq!(code(&fmt), 0, "{}", String::from_utf8_lossy(&fmt.stderr));
    let pc = bin(home.path())
        .args(["project", "check"])
        .arg(&proj)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&pc.stdout);
    assert_eq!(code(&pc), 0, "{text}");
    assert!(text.trim_end().ends_with(": clean"), "{text}");
    // …and still compiles to the same show.
    let out = bin(home.path()).arg("check").arg(&proj).output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("812 pixel(s)"));
}

#[test]
fn sidecar_announces_writes_the_runtime_file_and_answers_ctl() {
    let home = TempDir::new("sidecar");
    let cap = Capture::start();
    let proj = demo_project(home.path(), cap.ports);
    let mut child = bin(home.path())
        .args([
            "run",
            "--port",
            "0",
            "--sidecar",
            "--duration",
            "4",
            "--project",
        ])
        .arg(&proj)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let announce: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(announce["event"], "listening");
    let port = announce["port"].as_u64().unwrap();
    assert_ne!(port, 0);
    let runtime = std::path::PathBuf::from(announce["runtime_file"].as_str().unwrap());
    let file: Value = serde_json::from_slice(&std::fs::read(&runtime).unwrap()).unwrap();
    assert_eq!(file["schema"], "luxgraph/runtime@1.0.0");
    assert_eq!(file["port"], port);
    assert!(file["token"].as_str().unwrap().len() >= 43);
    assert!(
        !line.contains(file["token"].as_str().unwrap()),
        "the token is never printed"
    );

    // A second engine on the same project is refused: exit code 4.
    let locked = bin(home.path())
        .args(["run", "--duration", "1", "--project"])
        .arg(&proj)
        .output()
        .unwrap();
    assert_eq!(
        code(&locked),
        4,
        "{}",
        String::from_utf8_lossy(&locked.stderr)
    );

    // ctl finds the engine through the runtime file and authenticates with its token.
    let out = bin(home.path())
        .args(["ctl", "sys.ping", r#"{"t":7}"#])
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stderr));
    let pong: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(pong["t"], 7.0);
    let bad = bin(home.path())
        .args(["ctl", "sys.ping", "[1]"])
        .output()
        .unwrap();
    assert_eq!(code(&bad), 2);

    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < deadline, "engine did not stop");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    assert!(!runtime.exists(), "runtime file removed on clean shutdown");
    let boot: Value =
        serde_json::from_slice(&std::fs::read(home.path().join("data/state/boot.json")).unwrap())
            .unwrap();
    assert_eq!(
        boot["boots"].as_array().unwrap().last().unwrap()["clean_exit"],
        true
    );
    drop(cap);
}

#[test]
fn crash_loop_boots_into_safe_mode_with_outputs_disarmed() {
    let home = TempDir::new("crashloop");
    let cap = Capture::start();
    let proj = demo_project(home.path(), cap.ports);
    // Three unclean boots in the last two minutes.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let boots: Vec<Value> = (1..=3)
        .map(|i| {
            serde_json::json!({
                "started_ms": now - i * 5_000,
                "clean_exit": false,
                "crash_signature": "render.rs:1:1",
            })
        })
        .collect();
    let state = home.path().join("data/state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("boot.json"),
        serde_json::json!({"schema": "luxgraph/boot@1.0.0", "boots": boots}).to_string(),
    )
    .unwrap();

    let out = bin(home.path())
        .env("LUX_LOG", "info")
        .args(["run", "--arm", "--play", "--duration", "1", "--project"])
        .arg(&proj)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code(&out), 0, "{log}");
    assert!(log.contains("SAFE MODE"), "{log}");
    assert!(log.contains("CrashLoop"), "{log}");
    assert!(cap.finish().is_empty(), "--arm is overridden in safe mode");

    // The safe boot was clean, so the next boot is normal again… after the window; the
    // journal now holds the clean safe-mode boot last.
    let boot: Value =
        serde_json::from_slice(&std::fs::read(state.join("boot.json")).unwrap()).unwrap();
    let boots = boot["boots"].as_array().unwrap();
    assert_eq!(boots.len(), 4);
    assert_eq!(boots[3]["clean_exit"], true);
}
