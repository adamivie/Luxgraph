//! M1c engine API additions end to end on the golden project (`docs/dev/M1c-frontend.md` §5):
//! the stage queries (B1–B5, `stage.export_points`) and the LXPG extensions (B2), prop-target
//! test patterns (B6), the colour-order wizard's wire bytes and apply (B7) and the detailed
//! patch summary (B8), with the wire checked on loopback receivers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::ids::{C_ARTNET, C_DDP, C_SACN, LINE, MATRIX};
use common::ws::{Client, Served, backend_options};
use common::{Capture, GOLDEN_LINE_PX, GOLDEN_MATRIX_PX, TempDir, golden_project};
use lux_api::lxpg::{LxpgFields, PixelGeometry};
use lux_output::decode::{Decoded, Protocol, decode};
use serde_json::{Value, json};

const CANVAS: &str = "01JGD0000000000000000CV001";

/// Standard base64 (the WS encoding of byte results).
fn unbase64(s: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("bad base64 {c}"),
        }
    };
    let bytes: Vec<u8> = s.bytes().filter(|c| *c != b'=').collect();
    let mut out = Vec::new();
    for chunk in bytes.chunks(4) {
        let mut acc = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            acc |= val(*c) << (18 - 6 * i);
        }
        let n = chunk.len() * 6 / 8;
        out.extend((0..n).map(|i| (acc >> (16 - 8 * i)) as u8));
    }
    out
}

fn bytes_of(v: &Value) -> Vec<u8> {
    assert_eq!(v["encoding"], "base64", "{v}");
    unbase64(v["data"].as_str().unwrap())
}

/// Waits (up to 10 s) for a packet of `protocol` satisfying `want(universe, data)`.
fn wait_packet(cap: &Capture, what: &str, mut want: impl FnMut(Protocol, u16, &[u8]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let Some((p, b)) = cap.next(Duration::from_millis(50)) else {
            continue;
        };
        let ok = match decode(p, &b) {
            Ok(
                Decoded::SacnData { universe, data, .. } | Decoded::ArtDmx { universe, data, .. },
            ) => want(p, universe, data),
            _ => false,
        };
        if ok {
            return;
        }
    }
    panic!("no packet {what}");
}

async fn boot(tag: &str) -> (TempDir, Capture, Served, Client) {
    let home = TempDir::new(tag);
    let cap = Capture::start();
    let proj = golden_project(home.path(), cap.ports, false);
    let mut opts = backend_options(&proj, home.path());
    opts.engine.arm = true;
    let served = Served::start(opts);
    let c = Client::connect(served.addr, &served.token).await;
    (home, cap, served, c)
}

#[tokio::test(flavor = "multi_thread")]
async fn stage_queries() {
    let (_home, _cap, served, mut c) = boot("m1c-api-stage").await;
    let total = (GOLDEN_LINE_PX + GOLDEN_MATRIX_PX) as u64;

    // B1: the emitter table, and Conflict on a stale topology.
    let e = c.ok("stage.emitters", json!({})).await;
    let rows = e["emitters"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{e}");
    assert_eq!(rows[0]["kind"], "prop");
    assert_eq!(rows[0]["prop"], LINE);
    assert_eq!(rows[0]["len"], GOLDEN_LINE_PX as u64);
    assert_eq!(rows[1]["prop"], MATRIX);
    assert_eq!(rows[1]["native"], json!([4, 2]), "{e}");
    let topo = e["topo_version"].as_u64().unwrap();
    let stale = c.call("stage.emitters", json!({"topo": topo + 1})).await;
    assert_eq!(stale["error"]["code"], -32009, "{stale}");
    assert_eq!(stale["error"]["data"]["detail"]["kind"], "stage", "{stale}");

    // B2: LXPG with prop-local positions, wire nodes, native cells, bulb size and colour.
    let fields = "pos,emitter,flags,pos_local,node,native_xy";
    let blob = c
        .ok("stage.pixel_geometry", json!({"fields": fields}))
        .await;
    let (g, f) = PixelGeometry::decode(&bytes_of(&blob)).unwrap();
    assert_eq!(f, LxpgFields::parse(Some(fields)).unwrap());
    assert_eq!(g.len() as u64, total);
    assert_eq!(
        &g.node[..GOLDEN_LINE_PX],
        &(0..GOLDEN_LINE_PX as u32).collect::<Vec<_>>()[..]
    );
    assert!(
        g.emitters
            .iter()
            .all(|e| e.bulb_m > 0.0 && e.color_rgb == 0x00FF_FFFF)
    );
    // The line's local positions run along x around its own origin; its world positions are
    // offset by the prop transform (pos_local is not a copy of pos).
    assert!(
        g.pos_local[..GOLDEN_LINE_PX]
            .iter()
            .all(|p| p.iter().all(|c| c.is_finite()))
    );
    assert_ne!(g.pos_local, g.pos, "pos_local must be prop-local");
    assert!(
        g.native_xy[GOLDEN_LINE_PX..]
            .iter()
            .all(|xy| xy[0] < 4 && xy[1] < 2)
    );
    // A stale geometry version is refused.
    let stale = c
        .call("stage.pixel_geometry", json!({"geom": g.geom_version + 7}))
        .await;
    assert_eq!(stale["error"]["code"], -32009, "{stale}");

    // B3: selection resolve, canonical text, errors with offsets.
    let all = c
        .ok("stage.selection.resolve", json!({"text": "all"}))
        .await;
    assert_eq!(all["ok"], true);
    assert_eq!(all["count"], total);
    assert_eq!(all["emitters"], 2);
    assert_eq!(all["ranges"], json!([[0, total]]));
    assert_eq!(all["dynamic"], false);
    let tag = c
        .ok(
            "stage.selection.resolve",
            json!({"text": "tag:mat", "ranges_limit": 1}),
        )
        .await;
    assert_eq!(tag["dynamic"], true, "{tag}");
    assert_eq!(tag["count"], GOLDEN_MATRIX_PX as u64, "{tag}");
    let by_expr = c
        .ok(
            "stage.selection.resolve",
            json!({"expr": tag["expr"].clone()}),
        )
        .await;
    assert_eq!(by_expr["count"], tag["count"]);
    let bad = c
        .ok("stage.selection.resolve", json!({"text": "all | ("}))
        .await;
    assert_eq!(bad["ok"], false, "{bad}");
    assert!(bad["error"]["offset"].as_u64().unwrap() <= 7, "{bad}");
    // Columns count characters, not bytes (M1c A2 E9): `é` is two bytes, one character.
    let wide = c
        .ok(
            "stage.selection.resolve",
            json!({"text": "prop:\"é*\" & )"}),
        )
        .await;
    assert_eq!(wide["ok"], false, "{wide}");
    let e = &wide["error"];
    assert_eq!(e["offset"], 13, "byte offset of ')': {wide}");
    assert_eq!(e["char_offset"], 12, "character offset of ')': {wide}");
    assert_eq!(
        (e["len"].as_u64(), e["char_len"].as_u64()),
        (Some(1), Some(1))
    );
    assert!(
        !e["message"].as_str().unwrap().contains("13"),
        "the message embeds no byte position: {wide}"
    );

    // B4: a canvas added by command shows up compiled.
    let canvas = lux_model::doc::canvas::Canvas {
        id: CANVAS.parse().unwrap(),
        name: "Front".into(),
        members: lux_model::doc::stage::SelectionExpr::All,
        projection: lux_model::doc::canvas::CanvasProjection::default(),
        bounds: lux_model::doc::canvas::CanvasBounds::default(),
        resolution: lux_model::doc::canvas::CanvasResolution::Auto { max: 256 },
        aspect: lux_model::doc::canvas::AspectPolicy::default(),
        filter: None,
        footprint: lux_model::doc::canvas::FootprintMode::default(),
        edge: lux_model::doc::canvas::EdgeMode::default(),
    };
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [{"kind": "stage", "args": {
            "op": "add_canvas", "canvas": serde_json::to_value(&canvas).unwrap()
        }}]}),
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let cv = loop {
        let cv = c.ok("stage.canvases", json!({})).await;
        if cv["canvases"].as_array().is_some_and(|a| !a.is_empty()) {
            break cv;
        }
        assert!(Instant::now() < deadline, "canvas never compiled: {cv}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let info = &cv["canvases"][0];
    assert_eq!(info["id"], CANVAS);
    assert_eq!(info["projection"], "planar");
    assert_eq!(info["members"], total);
    assert!(info["resolution"][0].as_u64().unwrap() > 0, "{cv}");
    let uv = c
        .ok(
            "stage.pixel_geometry",
            json!({"fields": "uv", "canvas": CANVAS}),
        )
        .await;
    let (g, _) = PixelGeometry::decode(&bytes_of(&uv)).unwrap();
    assert_eq!(g.uv.len() as u64, total);
    let invalid = info["invalid"].as_u64().unwrap() as usize;
    assert_eq!(g.uv.iter().filter(|v| v[0].is_nan()).count(), invalid);

    // B5: the matrix buffer as LXBM (4 × 2 native), and an override style.
    let bm = c
        .ok("stage.buffer_map", json!({"target": {"prop": MATRIX}}))
        .await;
    let m = lux_api::stage::decode_lxbm(&bytes_of(&bm)).unwrap();
    assert_eq!((m.w, m.h, m.cells.len()), (4, 2, GOLDEN_MATRIX_PX));
    let line = c
        .ok(
            "stage.buffer_map",
            json!({"target": {"prop": LINE}, "style": {"kind": "single_line"}}),
        )
        .await;
    let l = lux_api::stage::decode_lxbm(&bytes_of(&line)).unwrap();
    assert_eq!(l.cells.len(), GOLDEN_LINE_PX);
    let missing = c
        .call("stage.buffer_map", json!({"target": {"group": CANVAS}}))
        .await;
    assert_eq!(missing["error"]["code"], -32004, "{missing}");

    // 03 §20 csv_points: universe addresses for sACN / Art-Net, stream bytes for DDP.
    let csv = c.ok("stage.export_points", json!({})).await;
    let text = csv["csv"].as_str().unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        "name,node,x,y,z,strand,controller,port,universe,channel"
    );
    assert_eq!(lines.len() as u64, total + 1);
    assert!(lines[1].ends_with(",0,7,1"), "{text}");
    assert!(
        lines.iter().any(|l| l.contains("Matrix DDP RGBW,0,,")),
        "{text}"
    );
    assert!(
        lines.iter().any(|l| l.contains("Matrix Art-Net,0,3,")),
        "{text}"
    );

    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn patch_mode_additions_on_the_wire() {
    let (_home, cap, served, mut c) = boot("m1c-api-patch").await;

    // B6: walk pixels over the line prop: only its wire node 2 is lit.
    c.ok(
        "output.test_pattern",
        json!({"pattern": {"kind": "single_node", "k": 2}, "target": {"prop": LINE}, "on": true}),
    )
    .await;
    wait_packet(&cap, "with line node 2 lit", |p, u, d| {
        p == Protocol::Sacn
            && u == 7
            && d.len() >= GOLDEN_LINE_PX * 3
            && d[..GOLDEN_LINE_PX * 3]
                .chunks(3)
                .enumerate()
                .all(|(i, px)| (i == 2) == (px != [0, 0, 0]))
    });
    let s = c.ok("engine.status", json!({})).await;
    assert!(
        s["overlays"]
            .as_array()
            .is_some_and(|a| a.iter().any(|o| o["prop"] == LINE)),
        "{s}"
    );
    c.ok("output.test_pattern", json!({"on": false})).await;

    // B7a: the Art-Net port is GRB: byte 0 is green, byte 1 red (only the port's first node
    // carries the overlay; the rest keeps the show).
    for (byte, want) in [(0u8, [255u8, 0, 0]), (1, [0, 255, 0])] {
        c.ok(
            "output.wire_byte",
            json!({"controller": C_ARTNET, "port": 0, "byte": byte, "on": true}),
        )
        .await;
        cap.drain();
        wait_packet(&cap, &format!("with wire byte {byte} lit"), |p, u, d| {
            p == Protocol::ArtNet && u == 3 && d.len() >= 3 && d[..3] == want
        });
    }
    let bad = c
        .call(
            "output.wire_byte",
            json!({"controller": C_SACN, "port": 0, "byte": 3, "on": true}),
        )
        .await;
    assert_eq!(bad["error"]["code"], -32602, "RGB has no byte 3: {bad}");
    // Blackout clears it.
    c.ok("output.blackout", json!({"on": true})).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = c.ok("engine.status", json!({})).await;
        if s["overlays"].as_array().is_none_or(Vec::is_empty) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "wire byte survived blackout: {s}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    c.ok("output.blackout", json!({"on": false})).await;

    // B7b: the answers become the colour order in one undo entry.
    let path =
        json!({"path": "/stage/controllers/".to_owned() + C_ARTNET + "/ports/0/color_order"});
    let before = c.ok("doc.get", path.clone()).await;
    assert_eq!(before["value"], "Grb", "{before}");
    let r = c
        .ok(
            "output.color_order.apply",
            json!({"controller": C_ARTNET, "port": 0, "answers": ["red", "green", "blue"], "seq": 9}),
        )
        .await;
    assert!(r.get("rev").is_some(), "{r}");
    assert_eq!(c.ok("doc.get", path.clone()).await["value"], "Rgb");
    c.ok("undo", json!({})).await;
    assert_eq!(c.ok("doc.get", path.clone()).await["value"], "Grb");
    let dup = c
        .call(
            "output.color_order.apply",
            json!({"controller": C_ARTNET, "port": 0, "answers": ["red", "red", "blue"], "seq": 10}),
        )
        .await;
    assert_eq!(dup["error"]["code"], -32602, "{dup}");
    assert_eq!(c.ok("doc.get", path).await["value"], "Grb");

    // B8: per-run rows and universe spans.
    let plain = c.ok("patch.summary", json!({"controller": C_SACN})).await;
    assert!(
        plain["controllers"][0]["ports"][0].get("runs").is_none(),
        "{plain}"
    );
    let s = c
        .ok(
            "patch.summary",
            json!({"controller": C_SACN, "detail": true}),
        )
        .await;
    let run = &s["controllers"][0]["ports"][0]["runs"][0];
    assert_eq!(run["kind"], "string", "{s}");
    assert_eq!(run["prop"], LINE);
    assert_eq!(run["nodes"], GOLDEN_LINE_PX as u64);
    assert_eq!(run["first"]["universe"], 7);
    assert_eq!(run["first"]["channel"], 1);
    assert_eq!(run["last"]["channel"], (GOLDEN_LINE_PX as u64 - 1) * 3 + 1);
    assert_eq!(run["start"]["kind"], "auto");
    assert_eq!(run["status"], "ok");
    let span = &s["controllers"][0]["universe_use"][0]["spans"][0];
    assert_eq!(span["first_channel"], 1, "{s}");
    assert_eq!(span["len"], GOLDEN_LINE_PX as u64 * 3);
    assert_eq!(span["conflict"], false);
    let ddp = c
        .ok(
            "patch.summary",
            json!({"controller": C_DDP, "detail": true}),
        )
        .await;
    let run = &ddp["controllers"][0]["ports"][0]["runs"][0];
    assert_eq!(run["byte_first"], 0, "{ddp}");
    assert_eq!(run["byte_last"], 3 * 4, "{ddp}");

    drop(c);
    let report = served.stop();
    assert_eq!(report.render_rt_violations + report.output_rt_violations, 0);
}
