//! The neon-garden shader graphs (M1c-B1 §1.2, §10.3): the "Shader sketch" graph (GR0008)
//! embeds `shaders/pulse.wgsl` (a Pixel shader) and the "Shader projector" graph (GR0009)
//! embeds `shaders/kaleido.wgsl` (an Image shader inside a texture chain) verbatim; each node's
//! type ref is the sha256 of its source, and the sources reflect without errors in the
//! `//! lux.*` grammar.
//!
//! `LUX_UPDATE_GEN=1 cargo test -p lux-graph --test neon_garden_shader` rewrites the graphs'
//! embedded sources and type refs from the files (the refs are never edited by hand).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use lux_graph::shader::Flavour;
use lux_graph::shader_node::{reflect_source, shader_type_ref};
use serde_json::Value;

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/neon-garden")
}

/// Checks (or with `LUX_UPDATE_GEN`, regenerates) node `node` of graph `graph` against the
/// shader file `file` (project-relative); returns the reflected flavour.
fn embeds(graph: &str, node: &str, file: &str) -> Flavour {
    let source = std::fs::read_to_string(example().join(file)).unwrap();
    let report = reflect_source(&source);
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(errors.is_empty(), "{file}: {errors:?}");
    assert!(
        !source.contains("//! @"),
        "{file} still uses the legacy grammar"
    );

    let path = example().join(format!("content/graphs/{graph}.json"));
    let text = std::fs::read_to_string(&path).unwrap();
    let mut doc: Value = serde_json::from_str(&text).unwrap();
    let want_ty = shader_type_ref(&source);
    if std::env::var_os("LUX_UPDATE_GEN").is_some() {
        // Textual replacement keeps the file's key order (serde_json would sort it).
        let n = &doc["nodes"][node];
        let old_ty = serde_json::to_string(&n["ty"]).unwrap();
        let old_src = serde_json::to_string(&n["params"]["source"]).unwrap();
        let out = text
            .replace(&old_ty, &serde_json::to_string(&want_ty).unwrap())
            .replace(&old_src, &serde_json::to_string(&source).unwrap());
        if out != text {
            std::fs::write(&path, &out).unwrap();
            doc = serde_json::from_str(&out).unwrap();
        }
    }
    let n = &doc["nodes"][node];
    assert_eq!(
        n["params"]["source"].as_str(),
        Some(source.as_str()),
        "{graph} embeds a stale copy of {file} (LUX_UPDATE_GEN=1 to regenerate)"
    );
    assert_eq!(
        n["ty"].as_str(),
        Some(want_ty.as_str()),
        "{graph}'s type ref is not the sha256 of its source (LUX_UPDATE_GEN=1 to regenerate)"
    );
    assert_eq!(n["params"]["file"].as_str(), Some(file));
    report.node_type.as_ref().expect("reflected type").flavour
}

#[test]
fn pulse_graph_embeds_the_migrated_source() {
    let flavour = embeds(
        "01JNG000000000000000GR0008",
        "01JNG000000000000000ND0801",
        "shaders/pulse.wgsl",
    );
    assert_eq!(flavour, Flavour::Pixel);
}

#[test]
fn kaleido_graph_embeds_its_image_shader() {
    let flavour = embeds(
        "01JNG000000000000000GR0009",
        "01JNG000000000000000ND0905",
        "shaders/kaleido.wgsl",
    );
    assert_eq!(flavour, Flavour::Image);
}
