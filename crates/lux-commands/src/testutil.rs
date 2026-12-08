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

    /// Accepts any source containing `fn `; the type is `user.shader:` + its FNV-1a hash.
    fn prepare_shader(&self, source: &str) -> Result<String, String> {
        if source.contains("fn ") {
            Ok(format!(
                "{}{:016x}",
                lux_model::doc::graph::SHADER_TYPE_PREFIX,
                crate::json::fnv1a64(source.as_bytes())
            ))
        } else {
            Err("no entry point".into())
        }
    }
}
