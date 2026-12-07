//! The committed JSON Schemas in `docs/schema/` must equal the generated ones (06 §16.5).
//! Regenerate with `LUX_BLESS_SCHEMAS=1 cargo test -p lux-model --test json_schema`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use lux_model::json_schema::file_schemas;

#[test]
fn committed_schemas_are_current() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/schema");
    let bless = std::env::var_os("LUX_BLESS_SCHEMAS").is_some();
    if bless {
        std::fs::create_dir_all(&dir).unwrap();
    }
    let mut stale = Vec::new();
    for f in file_schemas() {
        let mut text = serde_json::to_string_pretty(&f.schema).unwrap();
        text.push('\n');
        let path = dir.join(&f.file_name);
        if bless {
            std::fs::write(&path, &text).unwrap();
        } else if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            stale.push(f.file_name);
        }
    }
    assert!(
        stale.is_empty(),
        "stale schemas {stale:?}; run LUX_BLESS_SCHEMAS=1 cargo test -p lux-model --test json_schema"
    );
}

#[test]
fn demo_files_satisfy_the_tag_patterns() {
    // Cheap structural check without a validator dependency: every demo file's tag matches the
    // pattern its schema declares.
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo.lux");
    let files = [
        ("luxgraph/project", "project.json"),
        ("luxgraph/stage", "stage/stage.json"),
        ("luxgraph/props", "stage/props.json"),
        ("luxgraph/controllers", "stage/controllers.json"),
        ("luxgraph/mixer", "performance/mixer.json"),
    ];
    for (kind, rel) in files {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(demo.join(rel)).unwrap()).unwrap();
        let tag = v["schema"].as_str().unwrap();
        let (k, ver) = tag.rsplit_once('@').unwrap();
        assert_eq!(k, kind);
        assert!(ver.starts_with("1."));
    }
}
