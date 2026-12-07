//! End-to-end: load the demo project with `lux_model::load_project`, compile the stage and
//! check counts, patch, selections, and the golden layout file.
//!
//! Regenerate the golden files with `LUX_BLESS=1 cargo test -p lux-stage --test demo`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};

use lux_model::load::load_project;
use lux_stage::export::{LayoutJson, export_layout, layout_schema};
use lux_stage::patch::PatchSegment;
use lux_stage::selection::{PixelSet, Range32};
use lux_stage::{StageCompiler, parse_selection, resolve};

fn demo_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../lux-model/tests/fixtures/demo.lux")
}

fn bless() -> bool {
    std::env::var_os("LUX_BLESS").is_some()
}

/// Compares `text` with the committed file (or writes it when blessing).
fn golden(path: &Path, text: &str) {
    if bless() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        committed == text,
        "{} is stale; run LUX_BLESS=1 cargo test -p lux-stage --test demo",
        path.display()
    );
}

#[test]
fn demo_compiles_patches_and_exports() {
    let loaded = load_project(&demo_dir()).unwrap();
    let stage = &loaded.document.stage;
    let mut compiler = StageCompiler::new();
    let compiled = compiler.compile(stage);
    let t = compiled.table();

    assert_eq!(t.len, 128 + 64 + 50 + 50 + 60);
    assert_eq!(t.padded_len, 384);
    assert_eq!(t.emitters.len(), 5);
    let lens: Vec<u32> = t.emitters.iter().map(|e| e.len).collect();
    assert_eq!(lens, [128, 64, 50, 50, 60]);
    assert!(
        compiled
            .diagnostics
            .iter()
            .all(|d| d.code.as_ref() != "S0801"),
        "{:?}",
        compiled.diagnostics
    );

    // Every enabled pixel is output exactly once across all ports.
    let mut hits = vec![0u32; t.len as usize];
    for c in &*compiled.patch.controllers {
        for p in &*c.ports {
            let total: u32 = p.segments.iter().map(PatchSegment::nodes).sum();
            assert_eq!(total, p.wire_nodes);
            for s in &*p.segments {
                if let PatchSegment::Pixels { len, .. } = *s {
                    for k in 0..len {
                        hits[s.pixel_at(k).unwrap() as usize] += 1;
                    }
                }
            }
        }
    }
    assert!(hits.iter().all(|&h| h == 1), "{hits:?}");
    // CT03 port 1: one null, then the two Path strings.
    let ddp = &compiled.patch.controllers[2];
    assert_eq!(ddp.ports[1].segments[0], PatchSegment::Dark { nodes: 1 });
    assert_eq!(ddp.ports[1].wire_nodes, 61);
    // CT03 port 0: Roof Left, a 3-node gap, Roof Right.
    assert_eq!(ddp.ports[0].wire_nodes, 103);

    // Selections.
    let ranges = |text: &str| -> Vec<(u32, u32)> {
        let e = parse_selection(text, stage).unwrap();
        match resolve(&e, stage, t) {
            PixelSet::Empty => Vec::new(),
            PixelSet::All { n } => vec![(0, n)],
            PixelSet::Ranges(r) => r
                .iter()
                .map(|Range32 { start, len }| (*start, *len))
                .collect(),
            other => panic!("unexpected {other:?}"),
        }
    };
    assert_eq!(ranges("all"), [(0, 352)]);
    assert_eq!(ranges("tag:matrix"), [(0, 192)]);
    assert_eq!(ranges("tag:roof/*"), [(192, 100)]);
    assert_eq!(ranges("tag:matrix & !tag:door"), [(0, 128)]);
    assert_eq!(ranges(r#"prop:"Roof Right" | tag:ground"#), [(242, 110)]);
    assert_eq!(ranges("!all"), []);

    // Recompiling an unchanged stage reuses the patch controllers.
    let again = compiler.compile(stage);
    for (a, b) in compiled
        .patch
        .controllers
        .iter()
        .zip(again.patch.controllers.iter())
    {
        assert!(std::sync::Arc::ptr_eq(a, b));
    }
    assert_eq!(again.table().topo_version, t.topo_version);
    assert_eq!(again.table().geom_version, t.geom_version);

    // Golden layout.
    let layout = export_layout(stage, t, &compiled.patch);
    assert_eq!(layout.pixel_count, 352);
    assert_eq!(layout.pos.len(), 352);
    let mut text = serde_json::to_string_pretty(&layout).unwrap();
    text.push('\n');
    let back: LayoutJson = serde_json::from_str(&text).unwrap();
    assert_eq!(back, layout);
    golden(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/demo-layout.json"),
        &text,
    );
}

#[test]
fn committed_layout_schema_is_current() {
    let mut text = serde_json::to_string_pretty(&layout_schema()).unwrap();
    text.push('\n');
    golden(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema/layout-1.json"),
        &text,
    );
}
