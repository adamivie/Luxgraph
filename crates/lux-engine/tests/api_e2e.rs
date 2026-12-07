//! End-to-end tests of the serving engine over a real WebSocket on loopback (M1a): commands
//! reach the document and the compiled show, the pixels stream shows the result, live values
//! take the fast path (no recompile), undo / redo, save → reopen byte identity, and recovery
//! of unsaved edits after a `kill -9`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::ids::TRACK2;
use common::ws::{Client, Pixels, Served, backend_options, project_files, srgb};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use serde_json::{Value, json};

const WARM: [f32; 3] = [0.4, 0.2, 0.0];
const MIXED: [f32; 3] = [0.4, 0.2, 0.6];
const EXTRA_PX: usize = 5;

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1)
}

fn all_close(px: &[[u8; 3]], want: [u8; 3]) -> bool {
    px.iter().all(|p| close(*p, want))
}

/// Golden output: warm line, warm + 0.6 blue matrix (then any extra warm pixels).
fn golden(p: &Pixels, extra: usize) -> bool {
    let line = GOLDEN_LINE_PX;
    let mat = line + GOLDEN_MATRIX_PX;
    p.rgb.len() == mat + extra
        && all_close(&p.rgb[..line], srgb(WARM))
        && all_close(&p.rgb[line..mat], srgb(MIXED))
        && all_close(&p.rgb[mat..], srgb(WARM))
}

fn add_prop(seq: u64) -> Value {
    json!({
        "seq": seq,
        "commands": [{
            "kind": "stage",
            "args": {
                "op": "add_prop",
                "index": 2,
                "prop": {
                    "name": "Extra",
                    "model": { "type": "Line", "nodes": EXTRA_PX, "length_m": 0.5 },
                    "color_model": "Rgb",
                    "tags": ["extra"]
                }
            }
        }]
    })
}

fn set_name(seq: u64, name: &str) -> Value {
    json!({"seq": seq, "commands": [{"kind": "set", "args": {"path": "/project/name", "value": name}}]})
}

/// The live path of a track's opacity, from `params.list`.
async fn opacity_path(c: &mut Client, track: &str) -> String {
    let list = c.ok("params.list", json!({})).await;
    let params = list["params"].as_array().expect("params array");
    params
        .iter()
        .filter_map(|p| p["path"].as_str())
        .find(|p| p.contains(track) && p.ends_with("/opacity"))
        .unwrap_or_else(|| panic!("no opacity param for {track} in {list}"))
        .to_owned()
}

/// Waits (up to 10 s) for `engine.status.dirty == want` (the status the API serves is
/// republished asynchronously after each change).
async fn wait_dirty(c: &mut Client, want: bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = c.ok("engine.status", json!({})).await;
        if status["dirty"] == want {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "dirty never became {want}: {status}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_live_values_and_history_reach_the_pixels_stream() {
    let home = TempDir::new("api-e2e");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("sub.add", json!({"topic": "doc.patch"})).await;
    let s = c
        .ok(
            "stream.open",
            json!({"kind": "pixels", "rate_hz": 60, "params": {"format": "rgb8"}}),
        )
        .await;
    assert!(s["stream_id"].as_u64().is_some(), "{s}");

    // The opened project renders the golden colours.
    let first = c.pixels_until(|p| golden(p, 0)).await;

    // cmd.apply AddProp → doc.patch → compile → a bigger stage with the new prop warm.
    let r = c.ok("cmd.apply", add_prop(1)).await;
    let rev = r["rev"].as_u64().unwrap();
    let patch = c.note("doc.patch").await;
    assert_eq!(patch["params"]["rev"].as_u64(), Some(rev), "{patch}");
    let grown = c.pixels_until(|p| golden(p, EXTRA_PX)).await;
    assert!(
        grown.epoch > first.epoch,
        "a structural edit installs a new epoch"
    );
    let layout = c.ok("stage.layout", json!({})).await;
    assert_eq!(
        layout["len"].as_u64(),
        Some((GOLDEN_LINE_PX + GOLDEN_MATRIX_PX + EXTRA_PX) as u64),
        "{layout}"
    );

    // live.set takes the value fast path: the matrix loses its blue, same epoch.
    let opacity = opacity_path(&mut c, TRACK2).await;
    c.ok("live.set", json!({"path": opacity, "value": 0.0}))
        .await;
    let live = c
        .pixels_until(|p| p.rgb.len() == 23 && all_close(&p.rgb, srgb(WARM)))
        .await;
    assert_eq!(live.epoch, grown.epoch, "live values never recompile");
    c.ok("live.release", json!({"path": opacity})).await;
    c.pixels_until(|p| golden(p, EXTRA_PX)).await;

    // Undo removes the prop again, redo restores it.
    c.ok("undo", json!({})).await;
    let undone = c.pixels_until(|p| golden(p, 0)).await;
    assert!(undone.epoch > grown.epoch);
    c.ok("redo", json!({})).await;
    c.pixels_until(|p| golden(p, EXTRA_PX)).await;

    wait_dirty(&mut c, true).await;
    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
    drop(cap);
}

#[tokio::test(flavor = "multi_thread")]
async fn save_then_reopen_round_trips_byte_identical_files() {
    let home = TempDir::new("api-save");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);

    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;
    c.ok("cmd.apply", set_name(1, "Saved show")).await;
    c.ok("cmd.apply", add_prop(2)).await;
    let saved = c.ok("project.save", json!({})).await;
    assert!(saved["rev"].as_u64().unwrap() >= 2, "{saved}");
    wait_dirty(&mut c, false).await;
    let files = project_files(&proj);
    assert!(!files.is_empty());
    drop(c);
    served.stop();

    // Reopen: same document, and rewriting every file reproduces the same bytes.
    let served = Served::start(backend_options(&proj, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;
    let name = c.ok("doc.get", json!({"path": "/project/name"})).await;
    assert_eq!(name["value"], "Saved show");
    c.ok("stream.open", json!({"kind": "pixels", "rate_hz": 60}))
        .await;
    c.pixels_until(|p| golden(p, EXTRA_PX)).await;
    c.ok("project.save", json!({"opts": {"force_all": true}}))
        .await;
    assert_eq!(
        project_files(&proj),
        files,
        "save → reopen → save is byte-identical"
    );
    drop(c);
    served.stop();
    drop(cap);
}

fn bin(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lux-engine"));
    c.env("LUXGRAPH_CONFIG_DIR", home.join("config"))
        .env("LUXGRAPH_DATA_DIR", home.join("data"))
        .env("LUXGRAPH_CACHE_DIR", home.join("cache"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("LUX_NO_RTKIT", "1")
        .env("LUX_LOG", "warn");
    c
}

/// Spawns `run --port 0 --sidecar`; returns the child, the port and the owner token.
fn spawn_sidecar(home: &Path, proj: &Path) -> (Child, std::net::SocketAddr, String) {
    let mut child = bin(home)
        .args(["run", "--port", "0", "--sidecar", "--project"])
        .arg(proj)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let announce: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"));
    let port = u16::try_from(announce["port"].as_u64().unwrap()).unwrap();
    let runtime = std::path::PathBuf::from(announce["runtime_file"].as_str().unwrap());
    let file: Value = serde_json::from_slice(&std::fs::read(runtime).unwrap()).unwrap();
    let token = file["token"].as_str().unwrap().to_owned();
    (
        child,
        std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        token,
    )
}

fn wait_exit(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        assert!(Instant::now() < deadline, "engine did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Journal lines under the project's autosave directory.
fn journal_lines(proj: &Path) -> usize {
    let dir = proj.join(".autosave");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    rd.filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains("journal"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .map(|t| t.lines().filter(|l| l.contains("\"commands\"")).count())
        .sum()
}

#[test]
fn kill_9_then_restart_recovers_unsaved_edits_from_the_journal() {
    let home = TempDir::new("api-crash");
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let (mut child, addr, token) = spawn_sidecar(home.path(), &proj);
    rt.block_on(async {
        let mut c = Client::connect(addr, &token).await;
        c.ok("cmd.apply", set_name(1, "Unsaved edit")).await;
        c.ok("cmd.apply", add_prop(2)).await;
    });
    // Every applied batch reaches the journal (flushed to the OS) within a few Control ticks.
    let deadline = Instant::now() + Duration::from_secs(10);
    while journal_lines(&proj) < 2 {
        assert!(Instant::now() < deadline, "edits were not journaled");
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap(); // SIGKILL: no clean marker, lock left behind.
    child.wait().unwrap();

    let (mut child, addr, token) = spawn_sidecar(home.path(), &proj);
    rt.block_on(async {
        let mut c = Client::connect(addr, &token).await;
        let name = c.ok("doc.get", json!({"path": "/project/name"})).await;
        assert_eq!(name["value"], "Unsaved edit", "recovered from the journal");
        // Recovered edits are unsaved.
        wait_dirty(&mut c, true).await;
        c.ok("stream.open", json!({"kind": "pixels", "rate_hz": 60}))
            .await;
        c.pixels_until(|p| golden(p, EXTRA_PX)).await;
        let _ = c.call("sys.shutdown", json!({})).await;
    });
    let status = wait_exit(&mut child);
    assert!(status.success(), "{status:?}");
    drop(cap);
}
