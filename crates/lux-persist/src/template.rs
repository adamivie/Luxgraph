//! Project templates (06 §16.11). M1 ships the built-in `Blank` template.

use std::time::SystemTime;

use lux_core::IdGen;
use lux_model::Document;
use lux_model::doc::mixer::MixerDoc;
use lux_model::doc::stage::Stage;
use lux_model::document::{AppInfo, ProjectMeta, ProjectSettings};

use crate::fsutil;
use crate::layout::{self, kind};

/// Name of the built-in empty template.
pub const BLANK: &str = "Blank";

/// Names of the built-in templates.
pub const BUILT_IN: &[&str] = &[BLANK];

/// A new, empty project (`Blank`): no props, graphs or tracks; default settings
/// (60 Hz, 120 BPM, `vcs_files` on). The project id is drawn from `ids`.
#[must_use]
pub fn blank(name: &str, ids: &mut IdGen, now: SystemTime) -> Document {
    Document {
        rev: lux_core::DocRev(0),
        project: ProjectMeta {
            schema: layout::tag(kind::PROJECT),
            id: ids.next(),
            name: name.to_owned(),
            description: String::new(),
            author: String::new(),
            created: fsutil::rfc3339_s(now),
            app: AppInfo::default(),
            kinds: std::collections::BTreeMap::new(),
            settings: ProjectSettings::default(),
            extensions: serde_json::Value::Object(serde_json::Map::new()),
            node_presets: Default::default(),
        },
        stage: Stage::default(),
        graphs: lux_core::id::IdMap::new(),
        mixer: MixerDoc::default(),
        assets: lux_core::id::IdMap::new(),
    }
}

/// Instantiates a built-in template by name.
#[must_use]
pub fn instantiate(
    template: &str,
    name: &str,
    ids: &mut IdGen,
    now: SystemTime,
) -> Option<Document> {
    match template {
        BLANK => Some(blank(name, ids, now)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn blank_encodes_and_decodes() {
        let mut ids = IdGen::deterministic(7, 1_700_000_000_000);
        let doc = blank("Show", &mut ids, SystemTime::UNIX_EPOCH);
        let files = codec::encode_document(&doc, "0.1.0").unwrap();
        assert!(files.contains_key(layout::PROJECT_JSON));
        assert!(files.contains_key(layout::STAGE_JSON));
        assert!(files.contains_key(layout::MIXER_JSON));
        let mut tree = crate::migrate::ProjectTree::default();
        for (rel, bytes) in &files {
            let v: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            tree.files
                .insert(rel.clone(), crate::migrate::FileEntry::json(v));
        }
        let back = codec::decode_document(&tree).unwrap();
        assert!(back.diagnostics.is_empty(), "{:?}", back.diagnostics);
        assert_eq!(back.doc.project.name, "Show");
        assert_eq!(back.doc.project.id, doc.project.id);
        assert!(instantiate("Nope", "x", &mut ids, SystemTime::UNIX_EPOCH).is_none());
    }
}
