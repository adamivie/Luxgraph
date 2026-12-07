//! On-disk shapes of the M0 stage files (03 §19, 06 §16.1). They are thin envelopes: each one
//! carries its `schema` tag and the data the loader moves into the [`Document`](crate::Document).
//!
//! | File | Type | Kind |
//! |---|---|---|
//! | `project.json` | [`ProjectMeta`](crate::ProjectMeta) | `luxgraph/project@1` |
//! | `stage/stage.json` | [`StageFile`] | `luxgraph/stage@1` |
//! | `stage/props.json` | [`PropsFile`] | `luxgraph/props@1` |
//! | `stage/controllers.json` | [`ControllersFile`] | `luxgraph/controllers@1` |
//!
//! Collections are arrays (props in emitter order, controllers in patch order) so diffs stay
//! readable; the loader turns them into `IdMap`s. Unknown fields are ignored so that files of a
//! newer minor version still load (06 §17.1).

use lux_core::id::ControllerId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::doc::stage::{Controller, EmitterId, Prop, StageSettings};
use crate::json_schema as js;
use crate::schema::{SchemaTag, kinds};

/// `stage/stage.json`: global stage settings and the two order lists (03 §19).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "stage")]
pub struct StageFile {
    /// `"luxgraph/stage@1.0.0"`.
    pub schema: SchemaTag,
    /// Stage settings.
    #[serde(default)]
    pub settings: StageSettings,
    /// PixelTable order (03 K3). Props missing from the list are appended in `props.json`
    /// order by the loader.
    #[serde(default)]
    pub emitter_order: Vec<EmitterId>,
    /// Patch precedence / send order of controllers. Controllers missing from the list are
    /// appended in `controllers.json` order by the loader.
    #[serde(default)]
    #[schemars(with = "Vec<js::Ulid>")]
    pub controller_order: Vec<ControllerId>,
}

impl Default for StageFile {
    fn default() -> Self {
        Self {
            schema: SchemaTag::new(kinds::STAGE.0, kinds::STAGE.1, 0, 0),
            settings: StageSettings::default(),
            emitter_order: Vec::new(),
            controller_order: Vec::new(),
        }
    }
}

/// `stage/props.json`: the props, in emitter order (03 §19).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "props")]
pub struct PropsFile {
    /// `"luxgraph/props@1.0.0"`.
    pub schema: SchemaTag,
    /// Props.
    #[serde(default)]
    pub props: Vec<Prop>,
}

/// `stage/controllers.json`: controllers with ports, runs and embedded 04 payloads (03 §19).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "controllers")]
pub struct ControllersFile {
    /// `"luxgraph/controllers@1.0.0"`.
    pub schema: SchemaTag,
    /// Controllers.
    #[serde(default)]
    pub controllers: Vec<Controller>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_file_defaults() {
        let f: StageFile = serde_json::from_str(r#"{"schema":"luxgraph/stage@1.0.0"}"#).unwrap();
        assert_eq!(f.settings.max_pixels, 2_000_000);
        assert!(f.emitter_order.is_empty());
        assert_eq!(f.schema, StageFile::default().schema);
    }

    #[test]
    fn emitter_ids_are_externally_tagged() {
        let f: StageFile = serde_json::from_str(
            r#"{"schema":"luxgraph/stage@1.0.0",
                "emitter_order":[{"Prop":"01JD8V7Q9H2N4K6M8P0R2T4V6X"}]}"#,
        )
        .unwrap();
        assert!(matches!(f.emitter_order[0], EmitterId::Prop(_)));
    }
}
