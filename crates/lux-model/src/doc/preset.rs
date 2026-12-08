//! Project-level node presets (02 §16.1 `NodePreset`, M1c-C1 X4).
//!
//! A node preset is a named set of param values for one node type. In M1 the library lives in
//! the project (`project.json` member `node_presets`, document path
//! `/project/node_presets/{id}`), so presets travel with the show and are shared by every
//! Studio connected to the engine. They are written only through the
//! `save_node_preset` / `delete_node_preset` project commands (exact inverses, undoable) and
//! applied to a node with the graph command `apply_node_preset`.
//!
//! The data is additive and `#[serde(default)]`: a project written before C1 has no member and
//! loads with an empty library; an empty library is not written, so the bytes of such a
//! project do not change on save.

use std::collections::BTreeMap;

use lux_core::id::PresetId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::json_schema as js;

/// Longest node preset name in bytes (longer names are rejected by the save command).
pub const NODE_PRESET_NAME_MAX: usize = 256;

/// One node preset (02 §16.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodePreset {
    /// Id (equals its key in [`crate::ProjectMeta::node_presets`]).
    #[schemars(with = "js::Ulid")]
    pub id: PresetId,
    /// Node type id the preset belongs to (e.g. `"gen.plasma"`, or `"user.shader:<sha256>"`).
    pub ty: String,
    /// Display name.
    pub name: String,
    /// Free tags for the preset browser.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Values by param key, in the canonical JSON of each param kind. `null` resets the param
    /// to its default when the preset is applied (same meaning as `apply_node_preset`).
    #[serde(default)]
    pub values: BTreeMap<String, Option<serde_json::Value>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults() {
        let p: NodePreset = serde_json::from_str(
            r#"{"id":"01JD8V7Q9H2N4K6M8P0R2T4V6X","ty":"gen.plasma","name":"Slow",
                "values":{"speed":0.25,"scale":null}}"#,
        )
        .unwrap();
        assert!(p.tags.is_empty());
        assert_eq!(p.values.len(), 2);
        assert_eq!(p.values["scale"], None);
        let back = serde_json::to_value(&p).unwrap();
        assert!(back.get("tags").is_none());
        assert_eq!(serde_json::from_value::<NodePreset>(back).unwrap(), p);
    }
}
