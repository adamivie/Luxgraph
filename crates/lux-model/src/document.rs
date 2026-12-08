//! The Document (01 §5.1), M0 subset: project metadata and settings, stage, graphs, mixer.
//!
//! Collections are `imbl` so snapshots are O(1) clones with structural sharing; the Compiler
//! works from an immutable snapshot.

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;
use lux_core::id::{AssetId, GraphId, IdMap, PresetId, ProjectId};
use lux_core::time::DocRev;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::doc::asset::AssetRef;
use crate::doc::graph::Graph;
use crate::doc::mixer::MixerDoc;
use crate::doc::preset::NodePreset;
use crate::doc::stage::Stage;
use crate::schema::SchemaTag;

/// The whole show document.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// Revision (0 at load; M1 command layer bumps it per batch).
    pub rev: DocRev,
    /// `project.json`.
    pub project: ProjectMeta,
    /// Stage (03 + 04 output payloads).
    pub stage: Stage,
    /// Graphs (02), one file each.
    pub graphs: IdMap<GraphId, Arc<Graph>>,
    /// Mixer (05).
    pub mixer: MixerDoc,
    /// Registered assets (06 §16.7, `assets/index.json`). Empty until the M1 asset store.
    pub assets: IdMap<AssetId, AssetRef>,
}

impl Document {
    /// Project settings shortcut.
    #[must_use]
    pub fn settings(&self) -> &ProjectSettings {
        &self.project.settings
    }
}

/// Application compatibility info in `project.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AppInfo {
    /// `"luxgraph"`.
    #[serde(default)]
    pub name: String,
    /// Oldest app version that can open the project.
    #[serde(default)]
    pub min_version: String,
    /// App version that last saved.
    #[serde(default)]
    pub saved_by: String,
}

/// Project settings (06 §16.3). Unknown keys are preserved in `other`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectSettings {
    /// Render rate (Hz), default 60.
    #[serde(default = "default_hz")]
    pub render_hz: f32,
    /// Session tempo when no tempo map (M0 transport), default 120.
    #[serde(default = "default_bpm")]
    pub bpm: f64,
    /// Other settings (later milestones).
    #[serde(flatten)]
    pub other: BTreeMap<String, serde_json::Value>,
}

fn default_hz() -> f32 {
    60.0
}
fn default_bpm() -> f64 {
    120.0
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            render_hz: default_hz(),
            bpm: default_bpm(),
            other: BTreeMap::new(),
        }
    }
}

/// `project.json` (06 §16.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "project")]
pub struct ProjectMeta {
    /// `"luxgraph/project@1.0.0"`.
    pub schema: SchemaTag,
    /// Project id.
    #[schemars(with = "crate::json_schema::Ulid")]
    pub id: ProjectId,
    /// Name.
    #[serde(default)]
    pub name: String,
    /// Description.
    #[serde(default)]
    pub description: String,
    /// Author.
    #[serde(default)]
    pub author: String,
    /// Creation time (RFC 3339 text, informational).
    #[serde(default)]
    pub created: String,
    /// App compatibility.
    #[serde(default)]
    pub app: AppInfo,
    /// Kind versions written (informational).
    #[serde(default)]
    pub kinds: BTreeMap<String, String>,
    /// Settings.
    #[serde(default)]
    pub settings: ProjectSettings,
    /// Extension data.
    #[serde(default)]
    pub extensions: serde_json::Value,
    /// Project node preset library (02 §16.1, M1c-C1 X4), in UI order; document path
    /// `/project/node_presets/{id}`. Not written while empty.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    #[schemars(with = "BTreeMap<String, NodePreset>")]
    pub node_presets: IndexMap<PresetId, NodePreset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_json() {
        let p: ProjectMeta = serde_json::from_str(
            r#"{"schema":"luxgraph/project@1.0.0","id":"01JD8V7Q9H2N4K6M8P0R2T4V6X",
                "settings":{"render_hz":40,"timeline_mode":"Musical"}}"#,
        )
        .unwrap();
        assert_eq!(p.settings.render_hz, 40.0);
        assert_eq!(p.settings.bpm, 120.0);
        assert!(p.settings.other.contains_key("timeline_mode"));
        assert!(p.node_presets.is_empty());
        // An empty library is not written: pre-C1 project bytes stay unchanged.
        assert!(
            serde_json::to_value(&p)
                .unwrap()
                .get("node_presets")
                .is_none()
        );
    }

    #[test]
    fn node_presets_keep_their_order() {
        let p: ProjectMeta = serde_json::from_str(
            r#"{"schema":"luxgraph/project@1.0.0","id":"01JD8V7Q9H2N4K6M8P0R2T4V6X",
                "node_presets":{
                  "01JD8V7Q9H2N4K6M8P0R2T4V6Z":{"id":"01JD8V7Q9H2N4K6M8P0R2T4V6Z","ty":"gen.plasma","name":"B"},
                  "01JD8V7Q9H2N4K6M8P0R2T4V6Y":{"id":"01JD8V7Q9H2N4K6M8P0R2T4V6Y","ty":"gen.plasma","name":"A"}}}"#,
        )
        .unwrap();
        let names: Vec<&str> = p.node_presets.values().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["B", "A"]);
        let back: ProjectMeta = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(back, p);
    }
}
