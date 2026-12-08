//! Project commands (06 §5.1): settings and descriptive metadata.

use lux_core::id::PresetId;
use lux_model::doc::graph::{
    Graph, ParamKey, SHADER_SOURCE_PARAM, SHADER_TYPE_PREFIX, SubgraphRef,
};
use lux_model::doc::preset::{NODE_PRESET_NAME_MAX, NodePreset};
use lux_model::{DirtyClass, DirtySet, Document, ProjectSettings};
use serde_json::{Map, Value};
use smallvec::{SmallVec, smallvec};

use super::fail;
use super::util::{
    check_strings, coalesce_key, ensure_new, idx, object, out_of_range, take_id, uidx,
};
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
        ProjectCommand::SaveNodePreset { preset, index } => {
            return save_node_preset(doc, preset, *index, cx);
        }
        ProjectCommand::DeleteNodePreset { preset } => {
            let path = presets_path().key(preset.to_string());
            let lib = &doc.project.node_presets;
            let (i, _, p) = lib.get_full(preset).ok_or(ValidationReason::DanglingId {
                id: preset.cast(),
            })?;
            let old = view::to_json(p, &path)?;
            let before = lib.len();
            doc.project.node_presets.shift_remove(preset);
            applied.inverse = smallvec![Command::Project(ProjectCommand::SaveNodePreset {
                preset: old,
                index: Some(idx(i)),
            })];
            applied.changes = smallvec![library_change(&preset.to_string(), before, before - 1)];
            applied.touched.push(schema::any(*preset));
        }
    }
    Ok(applied)
}

fn presets_path() -> DocPath {
    project_path().key("node_presets")
}

/// Patch change for one member of the node preset library, which is omitted from
/// `project.json` while empty: creating or emptying the library changes the member itself.
fn library_change(key: &str, before: usize, after: usize) -> Change {
    let base = presets_path();
    match (before, after) {
        (0, _) => Change::Add { path: base },
        (_, 0) => Change::Remove { path: base },
        (b, a) if a > b => Change::Add {
            path: base.key(key),
        },
        (b, a) if a < b => Change::Remove {
            path: base.key(key),
        },
        _ => Change::Upsert {
            path: base.key(key),
        },
    }
}

/// The WGSL source of a shader node of type `ty` anywhere in the document (inline subgraphs
/// included), so a preset of a `user.shader:` type can be validated against its params.
fn shader_source_of<'d>(doc: &'d Document, ty: &str) -> Option<&'d str> {
    fn find<'g>(g: &'g Graph, ty: &str) -> Option<&'g str> {
        g.nodes.values().find_map(|n| {
            if n.ty.0 == ty {
                return n
                    .params
                    .get(&ParamKey(SHADER_SOURCE_PARAM.into()))
                    .and_then(|v| v.0.as_str());
            }
            match &n.subgraph {
                Some(SubgraphRef::Inline(inner)) => find(inner, ty),
                _ => None,
            }
        })
    }
    doc.graphs.values().find_map(|g| find(g, ty))
}

/// `save_node_preset` (M1c-C1 X4): validate the preset against its node type (L2/L3 through
/// the catalog, never clamped beyond the param's own range policy) and store it.
fn save_node_preset(
    doc: &mut Document,
    preset: &Value,
    index: Option<u32>,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let base = presets_path();
    check_strings(preset, cx)?;
    let mut v = preset.clone();
    let obj = object(&mut v, &base)?;
    let (id, generated): (PresetId, bool) = take_id(obj, cx, &base)?;
    let path = base.clone().key(id.to_string());
    let mut p: NodePreset = super::graph::decode_entity(v.clone(), &path)?;
    if !cx.replay {
        if p.name.is_empty() || p.name.len() > NODE_PRESET_NAME_MAX {
            return Err(ValidationReason::TypeMismatch {
                path: path.key("name"),
                message: format!("a preset name has 1 to {NODE_PRESET_NAME_MAX} bytes"),
            });
        }
        if p.ty.starts_with(SHADER_TYPE_PREFIX) && !cx.catalog.has_type(&p.ty) {
            // A shader type is known once its source was prepared (02 §10).
            let source = shader_source_of(doc, &p.ty).ok_or_else(|| {
                ValidationReason::UnknownNodeType {
                    type_id: p.ty.clone(),
                }
            })?;
            cx.catalog
                .prepare_shader(source)
                .map_err(|message| ValidationReason::TypeMismatch {
                    path: path.clone().key("ty"),
                    message,
                })?;
        }
        if !cx.catalog.has_type(&p.ty) {
            return Err(ValidationReason::UnknownNodeType {
                type_id: p.ty.clone(),
            });
        }
        let ty = p.ty.clone();
        for (key, value) in &mut p.values {
            let vpath = path.clone().key("values").key(key.as_str());
            match value {
                Some(x) => {
                    let (stored, _) =
                        super::graph::check_param_value(cx, &ty, key, x, &vpath)?;
                    *x = stored;
                }
                None => {
                    if cx.catalog.param_default(&ty, key).is_none() {
                        return Err(ValidationReason::NoSuchPath { path: vpath });
                    }
                }
            }
        }
    }
    let stored = view::to_json(&p, &path)?;
    let lib = &doc.project.node_presets;
    let old = lib
        .get_full(&id)
        .map(|(i, _, o)| view::to_json(o, &path).map(|j| (i, j)))
        .transpose()?;
    // A generated id is new by construction; a given new one must not name another entity.
    if old.is_none() && !generated {
        ensure_new(doc, id)?;
    }
    let before = lib.len();
    let len = before - usize::from(old.is_some());
    let at = match index {
        Some(i) if uidx(i) > len => return Err(out_of_range(i, len)),
        Some(i) => uidx(i),
        None => old.as_ref().map_or(len, |(i, _)| *i),
    };
    let lib = &mut doc.project.node_presets;
    lib.shift_remove(&id);
    lib.shift_insert(at, id, p);
    let mut applied = Applied {
        touched: smallvec![schema::any(id)],
        ..Applied::default()
    };
    if generated || stored != v {
        applied.forward = Some(Command::Project(ProjectCommand::SaveNodePreset {
            preset: stored,
            index,
        }));
    }
    if generated {
        applied.created.push(schema::any(id));
    }
    applied.inverse = match old {
        Some((i, j)) => smallvec![Command::Project(ProjectCommand::SaveNodePreset {
            preset: j,
            index: Some(idx(i)),
        })],
        None => smallvec![Command::Project(ProjectCommand::DeleteNodePreset { preset: id })],
    };
    applied.changes = smallvec![library_change(&id.to_string(), before, lib.len())];
    // Presets are UI data: no compile (02 §4.7); the document is still dirty for save.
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
