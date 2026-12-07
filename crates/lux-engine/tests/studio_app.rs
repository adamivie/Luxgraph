//! `lux-engine studio` as a user runs it: one process serves the Studio web build and the
//! API on one port, prints the URL, creates the default project on first launch, lets the
//! page it served get a local session (01 §15.3), pairs other devices with `lux-engine pair`,
//! and reopens the saved project on the next launch.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::TempDir;
use common::ws::Client;
use serde_json::{Value, json};

fn bin(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lux-engine"));
    c.env("LUXGRAPH_CONFIG_DIR", home.join("config"))
        .env("LUXGRAPH_DATA_DIR", home.join("data"))
        .env("LUXGRAPH_CACHE_DIR", home.join("cache"))
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .env("LUX_NO_RTKIT", "1")
        .env("LUX_LOG", "warn")
        .env_remove("LUX_TOKEN");
    c
}

fn fake_dist(home: &Path) -> std::path::PathBuf {
    let dist = home.join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><title>LuxGraph</title>",
    )
    .unwrap();
    std::fs::write(dist.join("assets/index-0a1b2c3d.js"), "export {}").unwrap();
    dist
}

/// Starts `studio --port 0`; returns the child and the URL it printed.
fn launch(home: &Path, dist: &Path) -> (Child, String) {
    let mut child = bin(home)
        .args(["studio", "--port", "0", "--studio-dir"])
        .arg(dist)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    let url = loop {
        line.clear();
        assert!(out.read_line(&mut line).unwrap() > 0, "no URL printed");
        if let Some(u) = line.trim().strip_prefix("Open:") {
            break u.trim().to_owned();
        }
    };
    // Keep draining stdout so the engine never blocks on a full pipe.
    std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
    (child, url)
}

fn addr_of(url: &str) -> SocketAddr {
    let rest = url.strip_prefix("http://").unwrap();
    let host = rest.split(['/', '#']).next().unwrap();
    host.parse().unwrap()
}

/// Blocking HTTP/1.1 request; returns status, lower-case headers and body.
fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> (u16, Vec<(String, String)>, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    if !body.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    let mut lines = head.lines();
    let status = lines.next().unwrap()[9..12].parse().unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    (status, headers, body.to_owned())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Sends SIGTERM and waits for a clean exit.
fn stop(mut child: Child) {
    let ok = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        let _ = child.kill();
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            assert!(!ok || s.success(), "engine exited with {s}");
            return;
        }
        assert!(Instant::now() < deadline, "engine did not stop");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A browser token for the page at `addr`: a local session where the platform can verify
/// the browser's user, else a pairing code from `lux-engine pair`.
fn browser_token(addr: SocketAddr, url: &str) -> String {
    let origin = format!("http://{addr}");
    let (status, headers, body) = http(
        addr,
        "POST",
        "/api/v1/pair/local",
        &[("Origin", &origin), ("Sec-Fetch-Site", "same-origin")],
        r#"{"device_name":"e2e browser"}"#,
    );
    if lux_api::pairing::same_user_check_available() {
        assert!(!url.contains("#pair="), "no code needed: {url}");
        assert_eq!(status, 200, "{body}");
        assert_eq!(header(&headers, "cache-control"), Some("no-store"));
        let v: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["session"], true);
        return v["token"].as_str().unwrap().to_owned();
    }
    assert_eq!(status, 403);
    let code = url
        .split("#pair=")
        .nth(1)
        .expect("launch link carries a code");
    let (status, _, body) = http(
        addr,
        "POST",
        "/api/v1/pair",
        &[("Origin", &origin)],
        &json!({"code": code}).to_string(),
    );
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    v["token"].as_str().unwrap().to_owned()
}

#[test]
fn studio_serves_the_app_pairs_browsers_and_reopens_the_default_project() {
    let home = TempDir::new("studio-app");
    let dist = fake_dist(home.path());
    let default_project = home.path().join("data/projects/first-light");

    // First launch: the default project is created from First Light.
    let (child, url) = launch(home.path(), &dist);
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(default_project.join("project.json").is_file());
    let addr = addr_of(&url);

    // The page, with cross-origin isolation, and its hashed assets.
    let (status, headers, body) = http(addr, "GET", "/", &[], "");
    assert_eq!(status, 200);
    assert!(body.contains("<title>LuxGraph</title>"));
    assert_eq!(
        header(&headers, "cross-origin-opener-policy"),
        Some("same-origin")
    );
    assert_eq!(
        header(&headers, "cross-origin-embedder-policy"),
        Some("require-corp")
    );
    let (status, headers, _) = http(addr, "GET", "/assets/index-0a1b2c3d.js", &[], "");
    assert_eq!(status, 200);
    assert!(
        header(&headers, "cache-control")
            .unwrap()
            .contains("immutable")
    );
    let (status, _, body) = http(addr, "GET", "/settings/output", &[], "");
    assert_eq!(
        (status, body.contains("LuxGraph")),
        (200, true),
        "SPA route"
    );

    let token = browser_token(addr, &url);

    // `lux-engine pair` prints a code for another device; the code gives it a stored token.
    let out = bin(home.path())
        .args(["pair", "--role", "viewer", "--port"])
        .arg(addr.port().to_string())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let code = text
        .split("Pairing code: ")
        .nth(1)
        .and_then(|t| t.get(..6))
        .unwrap_or_else(|| panic!("no code in {text}"))
        .to_owned();
    let (status, _, body) = http(
        addr,
        "POST",
        "/api/v1/pair",
        &[],
        &json!({"code": code, "device_name": "tablet"}).to_string(),
    );
    assert_eq!(status, 200, "{body}");
    let tokens = std::fs::read_to_string(home.path().join("config/tokens.json")).unwrap();
    assert!(
        tokens.contains("tablet") && tokens.contains("viewer"),
        "{tokens}"
    );

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut c = Client::connect(addr, &token).await;
        let name = c.ok("doc.get", json!({"path": "/project/name"})).await;
        assert_eq!(name["value"], "First Light", "{name}");
        let recent = c.ok("project.list_recent", json!({})).await;
        let items = recent["items"].as_array().unwrap();
        assert!(
            items
                .iter()
                .any(|i| i["path"].as_str().unwrap().ends_with("first-light")),
            "{recent}"
        );
        c.ok(
            "cmd.apply",
            json!({"seq": 1, "commands": [{"kind": "set",
                   "args": {"path": "/project/name", "value": "My First Show"}}]}),
        )
        .await;
        let u = c.ok("undo", json!({})).await;
        assert!(u.is_object(), "{u}");
        c.ok("redo", json!({})).await;
        c.ok("project.save", json!({})).await;
    });
    stop(child);

    // Second launch reopens the saved default project; the session token died with the
    // engine and the browser simply gets a new one.
    let (child, url) = launch(home.path(), &dist);
    let addr = addr_of(&url);
    let token = browser_token(addr, &url);
    rt.block_on(async {
        let mut c = Client::connect(addr, &token).await;
        let name = c.ok("doc.get", json!({"path": "/project/name"})).await;
        assert_eq!(name["value"], "My First Show", "{name}");
    });
    stop(child);
}

#[test]
fn studio_without_a_web_build_explains_how_to_get_one() {
    let home = TempDir::new("studio-nodist");
    let run = |dir: &Path| {
        let out = bin(home.path())
            .args(["studio", "--port", "0", "--studio-dir"])
            .arg(dir)
            .output()
            .unwrap();
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let missing = home.path().join("nothing-here");
    let err = run(&missing);
    assert!(err.contains("nothing-here"), "{err}");
    let empty = home.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let err = run(&empty);
    assert!(err.contains("index.html"), "{err}");
}
