//! Project commands (06 §5.1): settings and descriptive metadata.

use lux_model::{DirtyClass, DirtySet, Document, ProjectSettings};
use serde_json::{Map, Value};
use smallvec::{SmallVec, smallvec};

use super::fail;
use super::util::{check_strings, coalesce_key};
use crate::command::{Command, ProjectCommand};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::json;
use crate::path::DocPath;
use crate::schema;
use crate::undo::CoalesceKind;
use crate::view;

/// Handler of [`Command::Project`].
#[derive(Copy, Clone, Debug, Default)]
pub struct ProjectHandler;

impl CommandHandler for ProjectHandler {
    type Cmd = ProjectCommand;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &ProjectCommand,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_project(doc, cmd, cx).map_err(fail)
    }
}

fn project_path() -> DocPath {
    DocPath::root().key("project")
}

/// Settings rules beyond the schema: the render rate must be a positive finite number and the
/// tempo positive and finite.
pub(crate) fn validate_settings(s: &ProjectSettings) -> Result<(), ValidationReason> {
    let path = project_path().key("settings");
    if !(s.render_hz.is_finite() && s.render_hz > 0.0) {
        return Err(ValidationReason::OutOfRange {
            path: path.key("render_hz"),
        });
    }
    if !(s.bpm.is_finite() && s.bpm > 0.0) {
        return Err(ValidationReason::OutOfRange {
            path: path.key("bpm"),
        });
    }
    Ok(())
}

/// RFC 7386 JSON merge patch.
pub(crate) fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(p) = patch else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Value::Object(t) = target {
        for (k, v) in p {
            if v.is_null() {
                t.remove(k);
            } else {
                merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
    }
}

fn replace_settings(
    doc: &mut Document,
    new: Value,
    requested: &Value,
) -> Result<Value, ValidationReason> {
    let path = project_path().key("settings");
    let old = view::to_json(&doc.project.settings, &path)?;
    let settings: ProjectSettings = view::from_json(new, &path)?;
    let stored = view::to_json(&settings, &path)?;
    if !json::subsumes(requested, &stored) {
        return Err(ValidationReason::TypeMismatch {
            path,
            message: "settings have members or a shape the schema does not have".into(),
        });
    }
    validate_settings(&settings)?;
    doc.project.settings = settings;
    Ok(old)
}

fn settings_dirt() -> DirtySet {
    DirtySet {
        classes: DirtyClass::SETTINGS,
        ..DirtySet::default()
    }
}

fn apply_project(
    doc: &mut Document,
    cmd: &ProjectCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let touched = schema::any(doc.project.id);
    let mut applied = Applied {
        touched: smallvec![touched],
        ..Applied::default()
    };
    match cmd {
        ProjectCommand::ReplaceSettings { settings } => {
            check_strings(settings, cx)?;
            let old = replace_settings(doc, settings.clone(), settings)?;
            applied.inverse = smallvec![Command::Project(ProjectCommand::ReplaceSettings {
                settings: old
            })];
            applied.changes = smallvec![Change::Upsert {
                path: project_path().key("settings")
            }];
            applied.dirty = settings_dirt();
        }
        ProjectCommand::SetSettings { patch } => {
            let path = project_path().key("settings");
            if !patch.is_object() {
                return Err(ValidationReason::TypeMismatch {
                    path,
                    message: "a settings merge patch must be a JSON object".into(),
                });
            }
            check_strings(patch, cx)?;
            let mut merged = view::to_json(&doc.project.settings, &path)?;
            merge_patch(&mut merged, patch);
            // Only the non-null members of the patch must appear as written.
            let mut requested = patch.clone();
            strip_nulls(&mut requested);
            let old = replace_settings(doc, merged, &requested)?;
            applied.inverse = smallvec![Command::Project(ProjectCommand::ReplaceSettings {
                settings: old
            })];
            applied.changes = smallvec![Change::Upsert { path }];
            applied.dirty = settings_dirt();
        }
        ProjectCommand::Rename { name } => {
            check_strings(&Value::String(name.clone()), cx)?;
            let old = std::mem::replace(&mut doc.project.name, name.clone());
            applied.inverse = smallvec![Command::Project(ProjectCommand::Rename { name: old })];
            let path = project_path().key("name");
            applied.coalesce_key = Some(coalesce_key(cx, CoalesceKind::Rename, [&path]));
            applied.changes = smallvec![Change::Upsert { path }];
        }
        ProjectCommand::SetMeta {
            name,
            author,
            description,
        } => {
            let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
            let mut set = |slot: &mut String, new: &Option<String>, key: &str| {
                new.as_ref().map(|v| {
                    changes.push(Change::Upsert {
                        path: project_path().key(key),
                    });
                    std::mem::replace(slot, v.clone())
                })
            };
            for v in [name, author, description].into_iter().flatten() {
                check_strings(&Value::String(v.clone()), cx)?;
            }
            let p = &mut doc.project;
            let old_name = set(&mut p.name, name, "name");
            let old_author = set(&mut p.author, author, "author");
            let old_description = set(&mut p.description, description, "description");
            applied.inverse = smallvec![Command::Project(ProjectCommand::SetMeta {
                name: old_name,
                author: old_author,
                description: old_description,
            })];
            applied.changes = changes;
        }
        #[expect(
            clippy::unimplemented,
            reason = "M1c-C1 skeleton, implemented by the engine agent (docs/dev/M1c-C1.md)"
        )]
        ProjectCommand::SaveNodePreset { preset, index } => {
            let _ = (preset, index);
            unimplemented!("owner: engine agent (M1c-C1 X4: save_node_preset)")
        }
        #[expect(
            clippy::unimplemented,
            reason = "M1c-C1 skeleton, implemented by the engine agent (docs/dev/M1c-C1.md)"
        )]
        ProjectCommand::DeleteNodePreset { preset } => {
            let _ = preset;
            unimplemented!("owner: engine agent (M1c-C1 X4: delete_node_preset)")
        }
    }
    Ok(applied)
}

fn strip_nulls(v: &mut Value) {
    if let Value::Object(m) = v {
        m.retain(|_, x| !x.is_null());
        for x in m.values_mut() {
            strip_nulls(x);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rfc7386_examples() {
        let mut t = json!({"a": "b", "c": {"d": "e", "f": "g"}});
        merge_patch(&mut t, &json!({"a": "z", "c": {"f": null}}));
        assert_eq!(t, json!({"a": "z", "c": {"d": "e"}}));
        let mut t = json!({"a": [1]});
        merge_patch(&mut t, &json!({"a": {"b": "c"}}));
        assert_eq!(t, json!({"a": {"b": "c"}}));
    }
}
