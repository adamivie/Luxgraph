//! The neon-garden shader migration (M1c-B1 §1.2): the "Shader sketch" graph (GR0008) embeds
//! `shaders/pulse.wgsl` verbatim, its type ref is the sha256 of that source, and the source
//! reflects without errors in the `//! lux.*` grammar.
//!
//! `LUX_UPDATE_GEN=1 cargo test -p lux-graph --test neon_garden_shader` rewrites the graph's
//! embedded source and type ref from the file (the ref is never edited by hand).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use lux_graph::shader_node::{reflect_source, shader_type_ref};
use serde_json::Value;

const NODE: &str = "01JNG000000000000000ND0801";

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/neon-garden")
}

#[test]
fn pulse_graph_embeds_the_migrated_source() {
    let source = std::fs::read_to_string(example().join("shaders/pulse.wgsl")).unwrap();
    let report = reflect_source(&source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(errors.is_empty(), "pulse.wgsl: {errors:?}");
    assert!(
        !source.contains("//! @"),
        "pulse.wgsl still uses the legacy grammar"
    );

    let path = example().join("content/graphs/01JNG000000000000000GR0008.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut graph: Value = serde_json::from_str(&text).unwrap();
    let want_ty = shader_type_ref(&source);
    if std::env::var_os("LUX_UPDATE_GEN").is_some() {
        // Textual replacement keeps the file's key order (serde_json would sort it).
        let node = &graph["nodes"][NODE];
        let old_ty = serde_json::to_string(&node["ty"]).unwrap();
        let old_src = serde_json::to_string(&node["params"]["source"]).unwrap();
        let out = text
            .replace(&old_ty, &serde_json::to_string(&want_ty).unwrap())
            .replace(&old_src, &serde_json::to_string(&source).unwrap());
        if out != text {
            std::fs::write(&path, &out).unwrap();
            graph = serde_json::from_str(&out).unwrap();
        }
    }
    let node = &graph["nodes"][NODE];
    assert_eq!(
        node["params"]["source"].as_str(),
        Some(source.as_str()),
        "GR0008 embeds a stale copy of pulse.wgsl (LUX_UPDATE_GEN=1 to regenerate)"
    );
    assert_eq!(
        node["ty"].as_str(),
        Some(want_ty.as_str()),
        "GR0008's type ref is not the sha256 of its source (LUX_UPDATE_GEN=1 to regenerate)"
    );
    assert_eq!(node["params"]["file"].as_str(), Some("shaders/pulse.wgsl"));
}
