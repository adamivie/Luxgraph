//! Test fixtures: the `examples/first-light` document and a permissive node catalog.

#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::sync::OnceLock;

use lux_model::Document;
use serde_json::Value;

use crate::handler::NodeCatalog;

/// The `examples/first-light` document (loaded once per test binary; O(1) clones).
pub(crate) fn demo_doc() -> Document {
    static DOC: OnceLock<Document> = OnceLock::new();
    DOC.get_or_init(|| {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        lux_model::load_project(&root)
            .expect("examples/first-light loads")
            .document
    })
    .clone()
}

/// Knows every node type; every parameter exists with default `0.0`.
#[derive(Debug, Default)]
pub(crate) struct AnyCatalog;

impl NodeCatalog for AnyCatalog {
    fn has_type(&self, _type_id: &str) -> bool {
        true
    }

    fn param_default(&self, _type_id: &str, _param: &str) -> Option<Value> {
        Some(Value::from(0.0))
    }
}
