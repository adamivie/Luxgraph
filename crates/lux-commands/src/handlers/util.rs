//! Helpers shared by the handlers: id allocation and global uniqueness (D2), payload limits,
//! L3 value policy and small constructors.

use std::hash::Hash;

use lux_core::{Diagnostic, Id};
use lux_model::Document;
use serde_json::{Map, Value};

use crate::envelope::AnyId;
use crate::handler::{ApplyCx, ValidationReason};
use crate::json;
use crate::path::DocPath;
use crate::undo::{CoalesceKey, CoalesceKind};

/// Diagnostic code of an L3 clamp warning (01 §6.4).
pub(crate) const CLAMPED: &str = "cmd.value_clamped";

/// Number of entities named `id` (01 D2: ids are unique across all kinds, so a consistent
/// document has at most one).
pub(crate) fn id_occurrences(doc: &Document, id: AnyId) -> usize {
    let u = id.to_u128();
    let count = |it: &mut dyn Iterator<Item = u128>| it.filter(|x| *x == u).count();
    usize::from(doc.project.id.to_u128() == u)
        + count(&mut doc.stage.props.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.controllers.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.selections.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.color_profiles.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.assemblies.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.groups.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.subprops.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.canvases.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.scenery.keys().map(|k| k.to_u128()))
        + count(&mut doc.stage.views.keys().map(|k| k.to_u128()))
        + doc
            .graphs
            .iter()
            .map(|(gid, g)| {
                usize::from(gid.to_u128() == u)
                    + count(&mut g.nodes.keys().map(|k| k.to_u128()))
                    + count(&mut g.edges.keys().map(|k| k.to_u128()))
            })
            .sum::<usize>()
        + doc
            .mixer
            .tracks
            .iter()
            .map(|(tid, t)| {
                usize::from(tid.to_u128() == u)
                    + usize::from(t.fixed_clip.as_ref().is_some_and(|c| c.clip.to_u128() == u))
                    + count(
                        &mut t
                            .clip_slots
                            .iter()
                            .filter_map(|s| s.clip.as_ref())
                            .map(|c| c.clip.to_u128()),
                    )
                    + count(&mut t.inserts.iter().map(|i| i.id.to_u128()))
            })
            .sum::<usize>()
        + doc
            .mixer
            .buses
            .iter()
            .map(|(bid, b)| {
                usize::from(bid.to_u128() == u)
                    + count(&mut b.inserts.iter().map(|i| i.id.to_u128()))
            })
            .sum::<usize>()
        + count(&mut doc.mixer.master.inserts.iter().map(|i| i.id.to_u128()))
        + count(&mut doc.assets.keys().map(|k| k.to_u128()))
        + count(&mut doc.project.node_presets.keys().map(|k| k.to_u128()))
}

/// `true` if `id` names any entity of the document.
pub(crate) fn id_exists(doc: &Document, id: AnyId) -> bool {
    id_occurrences(doc, id) > 0
}

/// D2 check for a client-supplied id.
pub(crate) fn ensure_new<T>(doc: &Document, id: Id<T>) -> Result<(), ValidationReason> {
    if id_exists(doc, id.cast()) {
        Err(ValidationReason::DuplicateId { id: id.cast() })
    } else {
        Ok(())
    }
}

/// The JSON object of an entity payload.
pub(crate) fn object<'v>(
    v: &'v mut Value,
    path: &DocPath,
) -> Result<&'v mut Map<String, Value>, ValidationReason> {
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message: "expected a JSON object".into(),
        }),
    }
}

/// Read the entity id from `obj["id"]`, or generate one (01 §6.1 rule 3) and write it back.
/// Returns the id and whether it was generated.
pub(crate) fn take_id<T>(
    obj: &mut Map<String, Value>,
    cx: &mut ApplyCx<'_>,
    path: &DocPath,
) -> Result<(Id<T>, bool), ValidationReason> {
    match obj.get("id") {
        None | Some(Value::Null) => {
            let id: Id<T> = cx.id_gen.next();
            obj.insert("id".into(), Value::String(id.to_string()));
            Ok((id, true))
        }
        Some(Value::String(s)) => {
            s.parse()
                .map(|id| (id, false))
                .map_err(|e: lux_core::IdParseError| ValidationReason::TypeMismatch {
                    path: path.clone().key("id"),
                    message: e.to_string(),
                })
        }
        Some(_) => Err(ValidationReason::TypeMismatch {
            path: path.clone().key("id"),
            message: "expected a ULID string".into(),
        }),
    }
}

/// L2 string-length limit over every string value of a payload (skipped when replaying
/// recorded commands, which only restore content the document already held).
pub(crate) fn check_strings(v: &Value, cx: &ApplyCx<'_>) -> Result<(), ValidationReason> {
    if cx.replay {
        return Ok(());
    }
    let max = usize::try_from(cx.limits.max_string_bytes).unwrap_or(usize::MAX);
    if json::longest_string(v) > max {
        return Err(ValidationReason::LimitExceeded {
            limit: "max_string_bytes".into(),
        });
    }
    Ok(())
}

/// L3 value policy for a numeric property with an inclusive range: clamp with a warning, or
/// reject in strict mode. Non-numbers are returned unchanged (the schema rejects them).
pub(crate) fn apply_range(
    value: Value,
    range: Option<(f64, f64)>,
    path: &DocPath,
    cx: &mut ApplyCx<'_>,
) -> Result<Value, ValidationReason> {
    let (Some((lo, hi)), Some(x)) = (range, value.as_f64()) else {
        return Ok(value);
    };
    if cx.replay || (lo..=hi).contains(&x) {
        return Ok(value);
    }
    if cx.strict {
        return Err(ValidationReason::OutOfRange { path: path.clone() });
    }
    let clamped = x.clamp(lo, hi);
    cx.warnings.push(
        Diagnostic::warning(
            CLAMPED,
            format!("value {x} is outside [{lo}, {hi}] and was clamped to {clamped}"),
        )
        .with_target(path.to_string()),
    );
    Ok(serde_json::Number::from_f64(clamped).map_or(value, Value::Number))
}

/// Coalescing key for `targets` (01 §6.6).
pub(crate) fn coalesce_key<I, T>(cx: &ApplyCx<'_>, kind: CoalesceKind, targets: I) -> CoalesceKey
where
    I: IntoIterator<Item = T>,
    T: Hash + ToString,
{
    let mut h = Vec::new();
    for t in targets {
        h.extend_from_slice(t.to_string().as_bytes());
        h.push(0);
    }
    CoalesceKey {
        client: cx.origin.client,
        kind,
        target: json::fnv1a64(&h),
    }
}

/// Position of an element in an `imbl::Vector`, if any (all positions, ascending).
pub(crate) fn positions<T: PartialEq + Clone>(v: &imbl::Vector<T>, x: &T) -> Vec<usize> {
    v.iter()
        .enumerate()
        .filter(|(_, e)| *e == x)
        .map(|(i, _)| i)
        .collect()
}

/// `u32` index for wire types (collections never exceed `u32::MAX` elements; saturates).
pub(crate) fn idx(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// `usize` from a wire index.
pub(crate) fn uidx(i: u32) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX)
}

/// Index-out-of-range reason.
pub(crate) fn out_of_range(index: u32, len: usize) -> ValidationReason {
    ValidationReason::IndexOutOfRange {
        index,
        len: idx(len),
    }
}
