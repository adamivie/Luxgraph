//! Shared integration-test harness: temporary project directories, a hand-checkable two-track
//! "golden" project, loopback receivers with a packet capture, and the demo project retargeted
//! to those receivers.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use lux_output::decode::Protocol;
use serde_json::{Value, json};

/// A directory removed on drop.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    /// New empty directory under the system temp dir.
    pub(crate) fn new(tag: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let p = std::env::temp_dir().join(format!(
            "lux-engine-{tag}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    /// Path.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `examples/first-light`.
pub(crate) fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light")
}

/// Recursive copy.
pub(crate) fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let to = dst.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to);
        } else {
            std::fs::copy(e.path(), &to).unwrap();
        }
    }
}

fn write_json(path: &Path, v: &Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_string_pretty(v).unwrap()).unwrap();
}

/// Destination ports of the three loopback receivers.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Ports {
    /// Art-Net.
    pub(crate) artnet: u16,
    /// sACN.
    pub(crate) sacn: u16,
    /// DDP.
    pub(crate) ddp: u16,
}

/// Rewrites a project's controllers to send to `ports` on 127.0.0.1 (Art-Net sourced from
/// 127.0.0.1 so the engine never binds the wildcard 6454).
pub(crate) fn retarget(project: &Path, ports: Ports) {
    let path = project.join("stage/controllers.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for c in v["controllers"].as_array_mut().unwrap() {
        let port = match c["output"]["protocol"]["type"].as_str().unwrap() {
            "ArtNet" => {
                c["output"]["interface"] = json!({ "ByIp": "127.0.0.1" });
                ports.artnet
            }
            "Sacn" => ports.sacn,
            "Ddp" => ports.ddp,
            other => panic!("unexpected protocol {other}"),
        };
        c["transport"] = json!({ "Udp": { "ip": "127.0.0.1", "port": port } });
    }
    write_json(&path, &v);
}

/// Copies the demo project into `dir` and retargets it to `ports`.
pub(crate) fn demo_project(dir: &Path, ports: Ports) -> PathBuf {
    let p = dir.join("first-light");
    copy_dir(&example_dir(), &p);
    retarget(&p, ports);
    p
}

pub(crate) mod ws;

/// Ids of the golden project.
pub(crate) mod ids {
    /// Line prop.
    pub(crate) const LINE: &str = "01JGD0000000000000000PR001";
    /// Matrix prop.
    pub(crate) const MATRIX: &str = "01JGD0000000000000000PR002";
    /// Track 1 (solid warm, bottom).
    pub(crate) const TRACK1: &str = "01JGD0000000000000000TR001";
    /// Track 2 (solid blue masked to the matrix).
    pub(crate) const TRACK2: &str = "01JGD0000000000000000TR002";
    /// sACN controller (line).
    pub(crate) const C_SACN: &str = "01JGD0000000000000000CT001";
    /// Art-Net controller (matrix string 1, GRB).
    pub(crate) const C_ARTNET: &str = "01JGD0000000000000000CT002";
    /// DDP controller (matrix string 0, RGBW).
    pub(crate) const C_DDP: &str = "01JGD0000000000000000CT003";
}

/// Pixels of the golden line prop.
pub(crate) const GOLDEN_LINE_PX: usize = 10;
/// Pixels of the golden matrix prop (2 strings × 4 nodes).
pub(crate) const GOLDEN_MATRIX_PX: usize = 8;

/// Expected display colour (W folded into RGB) of each golden pixel, in stage order.
///
/// Track 1 is a solid (0.4, 0.2, 0.0) on every pixel (Normal, opacity 1). Track 2 is a solid
/// (0, 0, 1) masked to the matrix, composited with Add at opacity 0.6. Linear encode, 8 bit:
/// 0.4 → 102, 0.2 → 51, 0.6 → 153. The RGBW (sk6812) string extracts W = min = 0.2, so its wire
/// carries R 51, G 0, B 102, W 51, which folds back to (102, 51, 153).
pub(crate) fn golden_expected() -> Vec<[u8; 3]> {
    let mut v = vec![[102, 51, 0]; GOLDEN_LINE_PX];
    v.extend(std::iter::repeat_n([102, 51, 153], GOLDEN_MATRIX_PX));
    v
}

fn node(id: &str, ty: &str, params: Value) -> (String, Value) {
    (
        id.to_owned(),
        json!({ "id": id, "ty": ty, "params": params, "pos": [0, 0] }),
    )
}

fn edge(id: &str, from: (&str, &str), to: (&str, &str)) -> (String, Value) {
    (
        id.to_owned(),
        json!({
            "id": id,
            "from": { "node": from.0, "port": { "Out": from.1 } },
            "to": { "node": to.0, "port": { "In": to.1 } }
        }),
    )
}

/// Writes the two-track golden project into `dir` (see [`golden_expected`]). With
/// `receiver_gamma`, the sACN controller encodes with `ReceiverGamma(2.2)` (the golden values
/// then no longer apply to the line; used by the zero-allocation test for coverage).
pub(crate) fn golden_project(dir: &Path, ports: Ports, receiver_gamma: bool) -> PathBuf {
    use ids::*;
    let p = dir.join("golden");
    write_json(
        &p.join("project.json"),
        &json!({
            "schema": "luxgraph/project@1.0.0",
            "id": "01JGD0000000000000000PJ001",
            "name": "Golden two-track",
            "settings": { "render_hz": 50, "bpm": 120.0 }
        }),
    );
    write_json(
        &p.join("stage/stage.json"),
        &json!({
            "schema": "luxgraph/stage@1.0.0",
            "emitter_order": [{ "Prop": LINE }, { "Prop": MATRIX }],
            "controller_order": [C_SACN, C_ARTNET, C_DDP]
        }),
    );
    write_json(
        &p.join("stage/props.json"),
        &json!({
            "schema": "luxgraph/props@1.0.0",
            "props": [
                {
                    "id": LINE, "name": "Line",
                    "model": { "type": "Line", "nodes": GOLDEN_LINE_PX, "length_m": 1.0 },
                    "color_model": "Rgb", "tags": ["line"]
                },
                {
                    "id": MATRIX, "name": "Matrix",
                    "model": {
                        "type": "Matrix",
                        "layout": { "strings": 2, "nodes_per_string": 4, "strands_per_string": 1 },
                        "orientation": "Horizontal", "start": "BottomLeft", "zigzag": false,
                        "size_m": [0.4, 0.2]
                    },
                    "transform": { "translation": [0.0, -0.5, 0.0] },
                    "color_model": "Rgb", "tags": ["mat"]
                }
            ]
        }),
    );
    let mut sacn_out = json!({ "protocol": { "type": "Sacn", "transport": "Unicast" } });
    if receiver_gamma {
        sacn_out["color_default"] = json!({ "Inline": { "encode": { "ReceiverGamma": 2.2 } } });
    }
    write_json(
        &p.join("stage/controllers.json"),
        &json!({
            "schema": "luxgraph/controllers@1.0.0",
            "controllers": [
                {
                    "id": C_SACN, "name": "Line sACN",
                    "transport": { "Udp": { "ip": "127.0.0.1", "port": ports.sacn } },
                    "output": sacn_out,
                    "ports": [{
                        "index": 0,
                        "addressing": { "Absolute": { "universe": 7, "start_channel": 1 } },
                        "ic": "ws2811",
                        "runs": [{ "String": { "emitter": { "Prop": LINE }, "string": 0 } }]
                    }]
                },
                {
                    "id": C_ARTNET, "name": "Matrix Art-Net",
                    "transport": { "Udp": { "ip": "127.0.0.1", "port": ports.artnet } },
                    "output": {
                        "protocol": { "type": "ArtNet", "sync": true },
                        "interface": { "ByIp": "127.0.0.1" }
                    },
                    "ports": [{
                        "index": 0,
                        "addressing": { "Absolute": { "universe": 3, "start_channel": 1 } },
                        "ic": "ws2812b",
                        "color_order": "Grb",
                        "runs": [{ "String": { "emitter": { "Prop": MATRIX }, "string": 1 } }]
                    }]
                },
                {
                    "id": C_DDP, "name": "Matrix DDP RGBW",
                    "transport": { "Udp": { "ip": "127.0.0.1", "port": ports.ddp } },
                    "output": { "protocol": { "type": "Ddp" } },
                    "ports": [{
                        "index": 0,
                        "addressing": "PortNative",
                        "ic": "sk6812_rgbw",
                        "runs": [{ "String": { "emitter": { "Prop": MATRIX }, "string": 0 } }]
                    }]
                }
            ]
        }),
    );
    let g1 = "01JGD0000000000000000GR001";
    let g2 = "01JGD0000000000000000GR002";
    let (n1, n2) = ("01JGD0000000000000000ND001", "01JGD0000000000000000ND002");
    write_json(
        &p.join(format!("content/graphs/{g1}.json")),
        &json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": g1, "name": "Warm",
            "nodes": Value::Object([
                node(n1, "lux.gen.solid@1", json!({ "color": [0.4, 0.2, 0.0] })),
                node(n2, "lux.struct.graph_output@1", json!({})),
            ].into_iter().collect()),
            "edges": Value::Object([
                edge("01JGD0000000000000000ED001", (n1, "out"), (n2, "in")),
            ].into_iter().collect())
        }),
    );
    let (m1, m2, m3, m4) = (
        "01JGD0000000000000000ND011",
        "01JGD0000000000000000ND012",
        "01JGD0000000000000000ND013",
        "01JGD0000000000000000ND014",
    );
    write_json(
        &p.join(format!("content/graphs/{g2}.json")),
        &json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": g2, "name": "Blue on matrix",
            "nodes": Value::Object([
                node(m1, "lux.gen.solid@1", json!({ "color": [0.0, 0.0, 1.0] })),
                node(m2, "lux.sel.by_tag@1", json!({ "tag": "mat" })),
                node(m3, "lux.comp.selection_mask@1", json!({})),
                node(m4, "lux.struct.graph_output@1", json!({})),
            ].into_iter().collect()),
            "edges": Value::Object([
                edge("01JGD0000000000000000ED011", (m1, "out"), (m3, "in")),
                edge("01JGD0000000000000000ED012", (m2, "out"), (m3, "selection")),
                edge("01JGD0000000000000000ED013", (m3, "out"), (m4, "in")),
            ].into_iter().collect())
        }),
    );
    write_json(
        &p.join("performance/mixer.json"),
        &json!({
            "schema": "luxgraph/mixer@1.0.0",
            "tracks": {
                TRACK1: {
                    "id": TRACK1, "name": "Warm",
                    "mixer": { "opacity": 1.0, "intensity": 1.0, "blend": "Normal" },
                    "fixed_clip": { "clip": "01JGD0000000000000000CP001", "graph": g1 }
                },
                TRACK2: {
                    "id": TRACK2, "name": "Blue",
                    "mixer": { "opacity": 0.6, "intensity": 1.0, "blend": "Add" },
                    "fixed_clip": { "clip": "01JGD0000000000000000CP002", "graph": g2 }
                }
            },
            "track_order": [TRACK1, TRACK2],
            "master": { "intensity": 1.0 }
        }),
    );
    p
}

/// Three loopback receiver sockets capturing every datagram until stopped.
pub(crate) struct Capture {
    /// Destination ports.
    pub(crate) ports: Ports,
    rx: mpsc::Receiver<(Protocol, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Capture {
    /// Binds 127.0.0.1:0 three times and starts one reader thread per socket.
    pub(crate) fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let mut ports = [0u16; 3];
        let mut threads = Vec::new();
        for (i, proto) in [Protocol::ArtNet, Protocol::Sacn, Protocol::Ddp]
            .into_iter()
            .enumerate()
        {
            let sock = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
            sock.set_read_timeout(Some(Duration::from_millis(20)))
                .unwrap();
            ports[i] = sock.local_addr().unwrap().port();
            let tx = tx.clone();
            let stop = Arc::clone(&stop);
            threads.push(std::thread::spawn(move || {
                let mut buf = [0u8; 2048];
                while !stop.load(Ordering::Acquire) {
                    if let Ok(n) = sock.recv(&mut buf)
                        && tx.send((proto, buf[..n].to_vec())).is_err()
                    {
                        break;
                    }
                }
            }));
        }
        Self {
            ports: Ports {
                artnet: ports[0],
                sacn: ports[1],
                ddp: ports[2],
            },
            rx,
            stop,
            threads,
        }
    }

    /// Next captured datagram, waiting up to `timeout`.
    pub(crate) fn next(&self, timeout: Duration) -> Option<(Protocol, Vec<u8>)> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Everything captured so far.
    pub(crate) fn drain(&self) -> Vec<(Protocol, Vec<u8>)> {
        self.rx.try_iter().collect()
    }

    /// Stops the readers and returns what is left.
    pub(crate) fn finish(mut self) -> Vec<(Protocol, Vec<u8>)> {
        // Let in-flight datagrams arrive first.
        std::thread::sleep(Duration::from_millis(100));
        self.stop.store(true, Ordering::Release);
        for t in self.threads.drain(..) {
            t.join().unwrap();
        }
        self.rx.try_iter().collect()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
