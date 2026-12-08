//! WGSL shader nodes over the WebSocket API (M1c-B1 §8, §10.3), on the CPU backend:
//! `shader.reflect` reports spans without changing anything; `cmd.apply` of `add_shader_node`
//! with a project-relative `file` gets its type computed by the engine; `graph.node_types`
//! includes the shader's descriptor; `graph.diagnostics` reports E0501 for the GPU-only node
//! of a graph that is not playing; `shader.enable` answers for unknown types; `shader.status`
//! (M1c-B3) reports the node as `cpu_backend` and refuses an unknown graph.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::TempDir;
use common::ws::{Client, Served, backend_options};
use common::{copy_dir, example_dir};
use lux_graph::shader_node::shader_type_ref;
use serde_json::{Value, json};

/// A graph of first-light that no track plays (created by the test).
const G_FREE: &str = "01JSA000000000000000GR0001";

const SHADER: &str = "//! lux.node name=\"Ramp\"
//! lux.param gain : f32 = 0.5 range(0, 2) label(\"Gain\")
struct Params { gain: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(ctx.pos_norm.x * params.gain);
}
";

fn graph_cmd(seq: u64, args: Value) -> Value {
    json!({"seq": seq, "commands": [{"kind": "graph", "args": args}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn shader_methods_over_the_api() {
    let home = TempDir::new("shader-api");
    let project = home.path().join("first-light");
    copy_dir(&example_dir(), &project);
    std::fs::create_dir_all(project.join("shaders")).unwrap();
    std::fs::write(project.join("shaders/ramp.wgsl"), SHADER).unwrap();
    let mut opts = backend_options(&project, home.path());
    opts.engine.play = true;
    let served = Served::start(opts);
    let mut c = Client::connect(served.addr, &served.token).await;

    // shader.reflect: no mutation, the type ref and descriptor of a valid source; errors with
    // spans (line/column of the offending directive) for an invalid one.
    let r = c.ok("shader.reflect", json!({ "source": SHADER })).await;
    assert_eq!(r["ty"], json!(shader_type_ref(SHADER)));
    assert_eq!(r["descriptor"]["ty"], r["ty"]);
    assert_eq!(r["descriptor"]["label"], json!("Ramp"));
    assert_eq!(r["descriptor"]["backends"], json!(["gpu"]));
    let gain = r["descriptor"]["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["key"] == "gain")
        .expect("gain param");
    assert_eq!(gain["label"], json!("Gain"));
    let bad = "fn field(ctx: LuxCtx) -> vec4<f32> {\n    return vec4<f32>(ctx.nope);\n}\n";
    let r = c.ok("shader.reflect", json!({ "source": bad })).await;
    assert!(r.get("ty").is_none(), "{r}");
    let d = &r["diagnostics"][0];
    assert_eq!(d["code"], json!("E0701"), "{r}");
    assert_eq!(d["span"]["line"], json!(2), "{r}");
    let r = c
        .ok(
            "shader.reflect",
            json!({ "source": "//! @param x: f32 = 1\nfn field(ctx: LuxCtx) -> f32 { return 1.0; }" }),
        )
        .await;
    let d = &r["diagnostics"][0];
    assert!(
        d["message"]
            .as_str()
            .unwrap()
            .contains("legacy directive '@param'"),
        "{r}"
    );
    assert_eq!(d["span"]["line"], json!(1));

    // A graph nobody plays, then a shader node from a project-relative file: the engine reads
    // the file and computes the type.
    c.ok(
        "cmd.apply",
        json!({"seq": 1, "commands": [{"kind": "graph", "args": {
            "op": "add_graph",
            "graph": { "schema": "luxgraph/graph@1.0.0", "id": G_FREE, "name": "Free",
                       "nodes": {}, "edges": {} }
        }}]}),
    )
    .await;
    let node = "01JSA000000000000000ND0001";
    c.ok(
        "cmd.apply",
        graph_cmd(
            2,
            json!({"op": "add_shader_node", "graph": G_FREE, "id": node,
                   "file": "shaders/ramp.wgsl", "pos": [0.0, 0.0]}),
        ),
    )
    .await;
    let n = c
        .ok(
            "doc.get",
            json!({ "path": format!("/graphs/{G_FREE}/nodes/{node}") }),
        )
        .await["value"]
        .clone();
    assert_eq!(n["ty"], json!(shader_type_ref(SHADER)));
    assert_eq!(n["params"]["source"], json!(SHADER));
    assert_eq!(n["params"]["file"], json!("shaders/ramp.wgsl"));
    // Paths outside the project are refused.
    let r = c
        .call(
            "cmd.apply",
            graph_cmd(
                3,
                json!({"op": "add_shader_node", "graph": G_FREE, "file": "../escape.wgsl"}),
            ),
        )
        .await;
    assert!(r.get("error").is_some(), "{r}");

    // graph.node_types: built-ins plus the graph's shader type.
    let r = c.ok("graph.node_types", json!({ "graph": G_FREE })).await;
    let types = r["types"].as_array().unwrap();
    assert!(types.iter().any(|t| t["ty"] == "lux.gen.solid@1"));
    assert!(
        types
            .iter()
            .any(|t| t["ty"] == json!(shader_type_ref(SHADER))),
        "the shader descriptor is listed"
    );
    let builtin = c.ok("graph.node_types", json!({})).await;
    assert_eq!(
        builtin["types"].as_array().unwrap().len() + 1,
        types.len(),
        "exactly one shader type added"
    );

    // graph.diagnostics of the graph that is not playing, on the CPU backend: E0501 at the
    // shader node.
    let r = c.ok("graph.diagnostics", json!({ "graph": G_FREE })).await;
    let target = format!("/graphs/{G_FREE}/nodes/{node}");
    assert!(
        r["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["diagnostic"]["code"] == "E0501"
                && d["diagnostic"]["target"] == json!(target)),
        "{r}"
    );

    // shader.enable: an unknown type is an invalid request; a known, non-suspect one reports
    // that it was not suspect.
    let r = c
        .call("shader.enable", json!({ "ty": "user.shader:00" }))
        .await;
    assert!(r.get("error").is_some(), "{r}");
    let r = c
        .ok("shader.enable", json!({ "ty": shader_type_ref(SHADER) }))
        .await;
    assert_eq!(r["was_suspect"], json!(false));

    // shader.status (M1c-B3): the CPU backend renders GPU-only shader nodes black.
    let r = c.ok("shader.status", json!({ "graph": G_FREE })).await;
    assert_eq!(r["backend"], json!("cpu"), "{r}");
    let nodes = r["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "{r}");
    assert_eq!(nodes[0]["node"], json!(node));
    assert_eq!(nodes[0]["ty"], json!(shader_type_ref(SHADER)));
    assert_eq!(nodes[0]["state"], json!("cpu_backend"));
    let r = c
        .call(
            "shader.status",
            json!({ "graph": "01JSA000000000000000GR0077" }),
        )
        .await;
    assert!(r.get("error").is_some(), "{r}");

    drop(c);
    served.stop();
}
