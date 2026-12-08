//! The prepared-shader caches stay bounded over the API (M1c-B1 audit). Each distinct shader
//! source an editor reflects (`shader.reflect`, typically per keystroke) or applies
//! (`set_shader_source`) is prepared and cached (~40 KB each). The control service keeps at
//! most 64 types beyond those the document uses. A trimmed type is prepared again from source
//! when an edit or an undo brings it back.
//!
//! The cache is process-global, so this binary has one test: the counts are exact.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TempDir;
use common::ws::{Client, Served, backend_options};
use common::{copy_dir, example_dir};
use lux_graph::shader;
use lux_graph::shader_node::shader_type_ref;
use serde_json::{Value, json};

const G_FREE: &str = "01JSC000000000000000GR0001";
const NODE: &str = "01JSC000000000000000ND0001";
/// The control service's slack (`SHADER_CACHE_SLACK`).
const SLACK: usize = 64;

/// A distinct valid Field shader per `k`.
fn source(k: usize) -> String {
    format!(
        "//! lux.param gain : f32 = 0.5 range(0, 2)\n\
         struct Params {{ gain: f32 }}\n\
         @group(0) @binding(0) var<uniform> params: Params;\n\
         fn field(ctx: LuxCtx) -> vec4<f32> {{\n    return vec4<f32>(ctx.pos_norm.x * params.gain * {k}.0);\n}}\n"
    )
}

fn graph_cmd(seq: u64, args: Value) -> Value {
    json!({"seq": seq, "commands": [{"kind": "graph", "args": args}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn shader_caches_stay_bounded_and_trimmed_types_come_back() {
    let home = TempDir::new("shader-cache-bound");
    let project = home.path().join("first-light");
    copy_dir(&example_dir(), &project);
    let served = Served::start(backend_options(&project, home.path()));
    let mut c = Client::connect(served.addr, &served.token).await;

    // An editor reflecting 300 distinct sources: the cache never exceeds the slack.
    let mut peak = 0;
    for k in 0..300 {
        let r = c.ok("shader.reflect", json!({ "source": source(k) })).await;
        assert_eq!(r["ty"], json!(shader_type_ref(&source(k))), "{r}");
        peak = peak.max(shader::cached_len());
    }
    assert!(peak <= SLACK + 1, "peak {peak}");
    assert!(shader::cached_len() <= SLACK, "{}", shader::cached_len());

    // A shader node, then 200 applied edits: the cache stays within the document's types
    // plus the slack.
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [{"kind": "graph", "args": {
            "op": "add_graph",
            "graph": { "schema": "luxgraph/graph@1.0.0", "id": G_FREE, "name": "Free",
                       "nodes": {}, "edges": {} }
        }}]}),
    )
    .await;
    c.ok(
        "cmd.apply",
        graph_cmd(
            2,
            json!({"op": "add_shader_node", "graph": G_FREE, "id": NODE,
                   "source": source(0), "pos": [0.0, 0.0]}),
        ),
    )
    .await;
    let mut seq = 3;
    peak = 0;
    for k in 1..=200 {
        c.ok(
            "cmd.apply",
            graph_cmd(
                seq,
                json!({"op": "set_shader_source", "graph": G_FREE, "node": NODE,
                       "source": source(k)}),
            ),
        )
        .await;
        seq += 1;
        peak = peak.max(shader::cached_len());
    }
    // One type in the document; one more may be prepared between trims.
    assert!(peak <= 1 + SLACK + 1, "peak {peak}");

    // Undo far past the slack: each restored source is prepared again, and the node's type
    // matches its source (no E0701 at the node).
    for _ in 0..150 {
        c.ok("undo", json!({})).await;
    }
    let path = format!("/graphs/{G_FREE}/nodes/{NODE}");
    let n = c.ok("doc.get", json!({ "path": path })).await["value"].clone();
    assert_eq!(n["params"]["source"], json!(source(50)));
    assert_eq!(n["ty"], json!(shader_type_ref(&source(50))));
    let r = c.ok("graph.diagnostics", json!({ "graph": G_FREE })).await;
    let codes: Vec<&str> = r["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["diagnostic"]["severity"] == "Error")
        .map(|d| d["diagnostic"]["code"].as_str().unwrap())
        .collect();
    // CPU backend: the GPU-only node is E0501, nothing else.
    assert_eq!(codes, ["E0501"], "{r}");
    assert!(shader::cached(&shader_type_ref(&source(50))).is_some());
    assert!(shader::cached_len() <= 1 + SLACK + 1);

    drop(c);
    served.stop();
}
