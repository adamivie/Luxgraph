//! Generic property writes: [`SetProperty`] (01 §6.1, §6.2). The inverse is `Set` with the
//! old value. Writes to live properties (mixer strips, master, output brightness, live node
//! params) are flagged `VALUE_ONLY` with their [`ParamPath`](lux_model::ParamPath) so Control
//! takes the value-only fast path (01 §7.3) instead of a compile.

use lux_core::id::ControllerId;
use lux_model::doc::stage::Prop;
use lux_model::{DirtyClass, Document};
use serde_json::Value;
use smallvec::smallvec;

use super::util::{apply_range, check_strings, coalesce_key};
use super::{fail, graph};
use crate::command::{Command, SetProperty};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::json;
use crate::path::{DocPath, Seg};
use crate::schema;
use crate::view::{self, Anchor};

/// Handler of [`Command::Set`].
#[derive(Copy, Clone, Debug, Default)]
pub struct SetHandler;

impl CommandHandler for SetHandler {
    type Cmd = SetProperty;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &SetProperty,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_set(doc, cmd, cx).map_err(fail)
    }
}

/// Maximum prop name length (03 §4.1).
pub(crate) const MAX_PROP_NAME: usize = 128;

/// `true` if `a` and `b` are the same JSON value (numbers up to `f32` precision).
pub(crate) fn same_value(a: &Value, b: &Value) -> bool {
    json::subsumes(a, b) && json::subsumes(b, a)
}

fn apply_set(
    doc: &mut Document,
    cmd: &SetProperty,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let path = &cmd.path;
    let Some(resolved) = view::resolve(path)? else {
        return Err(if view::exists(doc, path) {
            ValidationReason::ReadOnly { path: path.clone() }
        } else {
            ValidationReason::NoSuchPath { path: path.clone() }
        });
    };
    // Node params are an open map with catalog-typed values: dedicated semantics (absent =
    // default, `null` resets) shared with `GraphCommand::SetParam`.
    if let (Anchor::Node(g, n), [Seg::Key(params), Seg::Key(key)]) =
        (resolved.anchor, resolved.rest)
        && params == "params"
    {
        let value = (!cmd.value.is_null()).then_some(&cmd.value);
        return graph::set_param(doc, g, n, key, value, cmd.expect.as_ref(), cx);
    }
    // Existence before read-only, so a typo is reported as such.
    let current = view::get(doc, path, None)?;
    if view::is_read_only(resolved.anchor, resolved.rest) {
        return Err(ValidationReason::ReadOnly { path: path.clone() });
    }
    if let Some(expect) = &cmd.expect
        && !same_value(expect, &current)
    {
        return Err(ValidationReason::ExpectFailed { path: path.clone() });
    }
    let class = schema::classify(doc, resolved.anchor, resolved.rest);
    check_strings(&cmd.value, cx)?;
    let value = apply_range(cmd.value.clone(), class.range, path, cx)?;
    let (old, stored) = view::write_at(doc, resolved, path, value, false)?;
    let old = old.ok_or_else(|| ValidationReason::NoSuchPath { path: path.clone() })?;
    validate_anchor(doc, resolved.anchor, cx)?;

    let mut dirty = class.dirty;
    if let Some(live) = &class.live {
        match live.update(&stored) {
            Some(u) => dirty.value_updates.push(u),
            // Not encodable as a slot value: let the compiler pick it up.
            None => dirty.classes.remove(DirtyClass::VALUE_ONLY),
        }
    }
    Ok(Applied {
        forward: None,
        inverse: smallvec![Command::Set(SetProperty {
            path: path.clone(),
            value: old,
            expect: None,
        })],
        dirty,
        changes: smallvec![Change::Upsert { path: path.clone() }],
        created: smallvec![],
        coalesce_key: Some(coalesce_key(cx, class.coalesce, [path])),
        touched: smallvec![class.touched],
    })
}

/// Entity-level rules a generic write must keep (beyond the type schema).
fn validate_anchor(
    doc: &Document,
    anchor: Anchor,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    match anchor {
        Anchor::Prop(id) => {
            if let Some(p) = doc.stage.props.get(&id) {
                validate_prop(doc, p, cx)?;
            }
        }
        Anchor::Controller(id) => {
            if let Some(c) = doc.stage.controllers.get(&id) {
                super::stage::validate_ports(&c.ports, &controller_path(id))?;
            }
        }
        Anchor::Project => super::project::validate_settings(&doc.project.settings)?,
        Anchor::Assembly(_)
        | Anchor::Group(_)
        | Anchor::SubProp(_)
        | Anchor::Canvas(_)
        | Anchor::Scenery(_)
        | Anchor::View(_) => super::stage_org::validate_m1e_anchor(doc, anchor, cx)?,
        Anchor::Track(id) => {
            // A track's fixed clip id must stay globally unique (D2).
            if let Some(fc) = doc
                .mixer
                .tracks
                .get(&id)
                .and_then(|t| t.fixed_clip.as_ref())
                && super::util::id_occurrences(doc, fc.clip.cast()) > 1
            {
                return Err(ValidationReason::DuplicateId { id: fc.clip.cast() });
            }
        }
        _ => {}
    }
    Ok(())
}

fn controller_path(id: ControllerId) -> DocPath {
    DocPath::root()
        .key("stage")
        .key("controllers")
        .key(id.to_string())
}

/// Prop rules of 03 §4.1 / §16.4: unique (case-insensitive) name of at most 128 characters,
/// `lights_per_node ≥ 1`, `|scale| ≥ 1e-6`, finite transform.
pub(crate) fn validate_prop(
    doc: &Document,
    p: &Prop,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = DocPath::root()
        .key("stage")
        .key("props")
        .key(p.id.to_string());
    let mismatch = |field: &str, message: &str| ValidationReason::TypeMismatch {
        path: path.clone().key(field),
        message: message.to_owned(),
    };
    let t = &p.transform;
    let finite = t
        .translation
        .iter()
        .chain(&t.rotation)
        .chain(&t.scale)
        .all(|x| x.is_finite());
    if !finite {
        return Err(mismatch("transform", "transform components must be finite"));
    }
    if t.scale.iter().any(|s| s.abs() < 1e-6) {
        return Err(mismatch(
            "transform",
            "scale components must satisfy |s| >= 1e-6",
        ));
    }
    if p.lights_per_node == 0 {
        return Err(mismatch(
            "lights_per_node",
            "lights_per_node must be at least 1",
        ));
    }
    if cx.replay {
        return Ok(());
    }
    if p.name.chars().count() > MAX_PROP_NAME {
        return Err(ValidationReason::LimitExceeded {
            limit: "prop_name_chars".into(),
        });
    }
    let lower = p.name.to_lowercase();
    if let Some(other) = doc
        .stage
        .props
        .iter()
        .find(|(id, q)| **id != p.id && q.name.to_lowercase() == lower)
        .map(|(id, _)| *id)
    {
        return Err(ValidationReason::DuplicateName {
            path: path.key("name"),
            other: other.cast(),
        });
    }
    Ok(())
}
