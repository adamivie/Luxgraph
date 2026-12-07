//! Loader integration tests: the bundled demo project and the failure/repair policy.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lux_core::Severity;
use lux_model::doc::stage::{EmitterId, PropModel};
use lux_model::{LoadError, SchemaError, load_project};

fn demo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demo.lux")
}

/// A scratch copy of the demo project, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "lux-model-load-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&demo(), &dir);
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn edit(&self, rel: &str, from: &str, to: &str) {
        let p = self.0.join(rel);
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.contains(from), "{rel} does not contain {from:?}");
        std::fs::write(p, s.replacen(from, to, 1)).unwrap();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), target).unwrap();
        }
    }
}

#[test]
fn demo_project_loads_cleanly() {
    let p = load_project(&demo()).unwrap();
    let d = &p.document;
    assert!(
        p.diagnostics.iter().all(|d| d.severity == Severity::Info),
        "{:#?}",
        p.diagnostics
    );
    assert_eq!(d.project.name, "M0 demo");
    assert_eq!(d.settings().render_hz, 40.0);
    assert_eq!(d.settings().bpm, 128.0);
    assert_eq!(d.stage.props.len(), 5);
    assert_eq!(d.stage.emitter_order.len(), 5);
    assert_eq!(d.stage.controllers.len(), 3);
    assert_eq!(d.stage.controller_order.len(), 3);
    assert_eq!(d.stage.settings.max_pixels, 100_000);
    assert_eq!(d.graphs.len(), 2);
    assert_eq!(d.mixer.tracks.len(), 2);
    assert_eq!(d.mixer.track_order.len(), 2);
    let first = d.stage.emitter_order[0];
    let EmitterId::Prop(pid) = first else {
        panic!("prop expected")
    };
    let prop = &d.stage.props[&pid];
    assert_eq!(prop.name, "Matrix Garage");
    assert!(matches!(prop.model, PropModel::Matrix(_)));
}

#[test]
fn missing_project_json_is_not_a_project() {
    let s = Scratch::new();
    std::fs::remove_file(s.0.join("project.json")).unwrap();
    assert!(matches!(load_project(&s.0), Err(LoadError::NotAProject(_))));
}

#[test]
fn a_file_is_not_a_directory() {
    let p = demo().join("project.json");
    assert!(matches!(load_project(&p), Err(LoadError::NotADirectory(_))));
}

#[test]
fn newer_major_is_refused_with_e0822() {
    let s = Scratch::new();
    s.edit(
        "stage/props.json",
        "luxgraph/props@1.0.0",
        "luxgraph/props@2.0.0",
    );
    let err = load_project(&s.0).unwrap_err();
    assert!(matches!(
        &err,
        LoadError::Schema {
            source: SchemaError::UnsupportedMajor {
                found: 2,
                supported: 1,
                ..
            },
            ..
        }
    ));
    let msg = err.to_string();
    assert!(msg.contains("props.json") && msg.contains("E0822"), "{msg}");
}

#[test]
fn newer_major_graph_refuses_the_project() {
    let s = Scratch::new();
    s.edit(
        "content/graphs/01JDA00000000000000000GR01.json",
        "graph@1.0.0",
        "graph@3.1.0",
    );
    assert!(matches!(load_project(&s.0), Err(LoadError::Schema { .. })));
}

#[test]
fn newer_minor_loads_with_w0821() {
    let s = Scratch::new();
    s.edit(
        "stage/stage.json",
        "luxgraph/stage@1.0.0",
        "luxgraph/stage@1.4.0",
    );
    s.edit(
        "stage/stage.json",
        "\"settings\"",
        "\"future_field\": 7, \"settings\"",
    );
    let p = load_project(&s.0).unwrap();
    assert!(p.diagnostics.iter().any(|d| d.code == "W0821"));
}

#[test]
fn wrong_kind_and_missing_tag() {
    let s = Scratch::new();
    s.edit(
        "stage/props.json",
        "luxgraph/props@1.0.0",
        "luxgraph/stage@1.0.0",
    );
    let err = load_project(&s.0).unwrap_err();
    assert!(
        matches!(
            &err,
            LoadError::Schema {
                source: SchemaError::WrongKind { .. },
                ..
            }
        ),
        "{err}"
    );

    let s = Scratch::new();
    s.edit(
        "performance/mixer.json",
        "\"schema\": \"luxgraph/mixer@1.0.0\",",
        "",
    );
    let err = load_project(&s.0).unwrap_err();
    assert!(matches!(err, LoadError::MissingSchema { .. }), "{err}");
    assert!(err.to_string().contains("luxgraph/mixer@1"));
}

#[test]
fn shape_errors_name_file_pointer_and_position() {
    let s = Scratch::new();
    s.edit(
        "stage/props.json",
        "\"type\": \"Matrix\"",
        "\"type\": \"Matrx\"",
    );
    let err = load_project(&s.0).unwrap_err();
    let LoadError::Json {
        path,
        pointer,
        line,
        ..
    } = &err
    else {
        panic!("{err}")
    };
    assert!(path.ends_with("stage/props.json"));
    assert!(pointer.starts_with("/props/0/model"), "{pointer}");
    assert!(*line > 0);
    let msg = err.to_string();
    assert!(
        msg.contains("Matrx") && msg.contains("/props/0/model"),
        "{msg}"
    );

    let s = Scratch::new();
    s.edit(
        "stage/controllers.json",
        "\"index\": 1,",
        "\"index\": \"one\",",
    );
    let err = load_project(&s.0).unwrap_err();
    let LoadError::Json { pointer, .. } = &err else {
        panic!("{err}")
    };
    assert_eq!(pointer, "/controllers/0/ports/1/index");
}

#[test]
fn syntax_errors_and_trailing_garbage() {
    let s = Scratch::new();
    s.write(
        "stage/stage.json",
        "{ \"schema\": \"luxgraph/stage@1.0.0\", ",
    );
    assert!(matches!(load_project(&s.0), Err(LoadError::Json { .. })));

    let s = Scratch::new();
    s.write(
        "stage/stage.json",
        "{ \"schema\": \"luxgraph/stage@1.0.0\" } x",
    );
    assert!(matches!(load_project(&s.0), Err(LoadError::Json { .. })));
}

#[test]
fn corrupt_graph_is_skipped_and_dangling_ref_reported() {
    let s = Scratch::new();
    s.write(
        "content/graphs/01JDA00000000000000000GR02.json",
        "{ \"schema\": \"luxgraph/graph@1.0.0\", \"id\": 12 }",
    );
    let p = load_project(&s.0).unwrap();
    assert_eq!(p.document.graphs.len(), 1);
    let codes: Vec<&str> = p.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert!(codes.contains(&"E0807"), "{codes:?}");
    assert!(codes.contains(&"E0806"), "{codes:?}");
}

#[test]
fn graph_file_name_mismatch_and_duplicate_ids() {
    let s = Scratch::new();
    let body = std::fs::read_to_string(s.0.join("content/graphs/01JDA00000000000000000GR01.json"))
        .unwrap();
    s.write("content/graphs/zz-copy.json", &body);
    let p = load_project(&s.0).unwrap();
    assert_eq!(p.document.graphs.len(), 2);
    let codes: Vec<&str> = p.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert!(codes.contains(&"W0801"), "{codes:?}");
    assert!(codes.contains(&"E0805"), "{codes:?}");
}

#[test]
fn order_lists_are_repaired() {
    let s = Scratch::new();
    // Drop PR05 from emitter_order, add an unknown prop and a duplicate.
    s.edit(
        "stage/stage.json",
        "    { \"Prop\": \"01JDA00000000000000000PR05\" }",
        "    { \"Prop\": \"01JDA00000000000000000PR01\" },\n    { \"Prop\": \"01JDA00000000000000000ZZ99\" }",
    );
    let p = load_project(&s.0).unwrap();
    let order = &p.document.stage.emitter_order;
    assert_eq!(order.len(), 5);
    let codes: Vec<&str> = p.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert!(codes.contains(&"E0806") && codes.contains(&"E0805") && codes.contains(&"I0804"));
    // PR05 appended last.
    assert_eq!(
        order[4],
        EmitterId::Prop("01JDA00000000000000000PR05".parse().unwrap())
    );
}

#[test]
fn duplicate_prop_ids_and_names() {
    let s = Scratch::new();
    s.edit(
        "stage/props.json",
        "\"name\": \"Roof Right\"",
        "\"name\": \"roof left\"",
    );
    s.edit(
        "stage/props.json",
        "\"id\": \"01JDA00000000000000000PR05\"",
        "\"id\": \"01JDA00000000000000000PR04\"",
    );
    let p = load_project(&s.0).unwrap();
    assert_eq!(p.document.stage.props.len(), 4);
    let codes: Vec<&str> = p.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert!(
        codes.contains(&"E0805") && codes.contains(&"S0101"),
        "{codes:?}"
    );
}

#[test]
fn optional_files_may_be_absent_and_unknown_files_are_reported() {
    let s = Scratch::new();
    std::fs::remove_dir_all(s.0.join("stage")).unwrap();
    std::fs::remove_dir_all(s.0.join("performance")).unwrap();
    s.write("README.md", "notes");
    s.write("content/library/x.json", "{}");
    let p = load_project(&s.0).unwrap();
    assert!(p.document.stage.props.is_empty());
    assert!(p.document.mixer.tracks.is_empty());
    assert!(p.diagnostics.iter().all(|d| d.severity != Severity::Error));
    let codes: Vec<&str> = p.diagnostics.iter().map(|d| d.code.as_ref()).collect();
    assert!(
        codes.contains(&"I0802") && codes.contains(&"I0803"),
        "{codes:?}"
    );
}
