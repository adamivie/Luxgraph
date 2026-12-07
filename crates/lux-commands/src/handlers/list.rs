//! Ordered-collection edits: [`ListOp`] (01 §6.1). Any JSON array of the canonical view that
//! is backed by a growable Rust collection (order lists, ports, port runs, tags, interface
//! ports …) can be edited; the element type is checked by decoding the containing anchor, so
//! a wrong item (or an array of fixed length such as a transform) is a type mismatch.
//!
//! Inverses: `Insert` ↔ `Remove` (the removed item is captured), `Move{from,to}` ↔
//! `Move{to,from}`.

use lux_model::Document;
use serde_json::Value;
use smallvec::smallvec;

use super::fail;
use super::util::{check_strings, out_of_range, uidx};
use crate::command::{Command, ListOp};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::json;
use crate::path::DocPath;
use crate::schema;
use crate::view::{self, Resolved};

/// Handler of [`Command::ListOp`].
#[derive(Copy, Clone, Debug, Default)]
pub struct ListHandler;

impl CommandHandler for ListHandler {
    type Cmd = ListOp;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &ListOp,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_list(doc, cmd, cx).map_err(fail)
    }
}

fn not_a_list(path: &DocPath) -> ValidationReason {
    ValidationReason::TypeMismatch {
        path: path.clone(),
        message: "not a list".into(),
    }
}

/// Resolve a list path to a writable anchor and its current array.
fn locate<'p>(
    doc: &Document,
    list: &'p DocPath,
) -> Result<(Resolved<'p>, Value), ValidationReason> {
    let Some(resolved) = view::resolve(list)? else {
        return Err(if view::exists(doc, list) {
            ValidationReason::ReadOnly { path: list.clone() }
        } else {
            ValidationReason::NoSuchPath { path: list.clone() }
        });
    };
    let whole = view::read_anchor(doc, resolved.anchor, list)?;
    match json::get(&whole, resolved.rest) {
        Some(Value::Array(_)) => {}
        Some(_) => return Err(not_a_list(list)),
        None => return Err(ValidationReason::NoSuchPath { path: list.clone() }),
    }
    // Entity roots are objects, so this only rejects read-only members (edge endpoints, asset
    // identity, schema tags …).
    if view::is_read_only(resolved.anchor, resolved.rest) {
        return Err(ValidationReason::ReadOnly { path: list.clone() });
    }
    Ok((resolved, whole))
}

/// Mutate the array at `resolved.rest` inside `whole` and store the anchor; `check` validates
/// the stored array.
fn store(
    doc: &mut Document,
    resolved: Resolved<'_>,
    list: &DocPath,
    mut whole: Value,
    edit: impl FnOnce(&mut Vec<Value>) -> Result<(), ValidationReason>,
    check: impl FnOnce(&[Value]) -> bool,
) -> Result<(), ValidationReason> {
    match json::get_mut(&mut whole, resolved.rest) {
        Some(Value::Array(a)) => edit(a)?,
        _ => return Err(not_a_list(list)),
    }
    view::write_anchor_checked(
        doc,
        resolved.anchor,
        whole,
        list,
        |stored| matches!(json::get(stored, resolved.rest), Some(Value::Array(a)) if check(a)),
    )?;
    Ok(())
}

fn element_id(v: &Value) -> Option<crate::envelope::AnyId> {
    let s = match v {
        Value::String(s) => s.as_str(),
        Value::Object(m) => match m.get("id") {
            Some(Value::String(s)) => s.as_str(),
            // Externally tagged id enums (`{"Prop": "01…"}`).
            _ if m.len() == 1 => m.values().next()?.as_str()?,
            _ => return None,
        },
        _ => return None,
    };
    s.parse().ok()
}

fn apply_list(
    doc: &mut Document,
    cmd: &ListOp,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let list = match cmd {
        ListOp::Insert { list, .. } | ListOp::Remove { list, .. } | ListOp::Move { list, .. } => {
            list
        }
    };
    let (resolved, whole) = locate(doc, list)?;
    let class = schema::classify(doc, resolved.anchor, resolved.rest);
    let len = match json::get(&whole, resolved.rest) {
        Some(Value::Array(a)) => a.len(),
        _ => return Err(not_a_list(list)),
    };
    let mut dirty = class.dirty;
    // A list edit is never a single live value.
    dirty.value_updates.clear();
    if dirty.classes.contains(lux_model::DirtyClass::VALUE_ONLY) {
        dirty.classes.remove(lux_model::DirtyClass::VALUE_ONLY);
    }
    let (inverse, change) = match cmd {
        ListOp::Insert { index, item, .. } => {
            let i = uidx(*index);
            if i > len {
                return Err(out_of_range(*index, len));
            }
            check_strings(item, cx)?;
            store(
                doc,
                resolved,
                list,
                whole,
                |a| {
                    a.insert(i, item.clone());
                    Ok(())
                },
                |a| a.len() == len + 1 && a.get(i).is_some_and(|s| json::subsumes(item, s)),
            )?;
            (
                Command::ListOp(ListOp::Remove {
                    list: list.clone(),
                    index: *index,
                    expect_id: None,
                }),
                Change::ListInsert {
                    list: list.clone(),
                    index: *index,
                },
            )
        }
        ListOp::Remove {
            index, expect_id, ..
        } => {
            let i = uidx(*index);
            let Some(Value::Array(a)) = json::get(&whole, resolved.rest) else {
                return Err(not_a_list(list));
            };
            let item = a.get(i).cloned().ok_or_else(|| out_of_range(*index, len))?;
            if let Some(expect) = expect_id
                && element_id(&item) != Some(*expect)
            {
                return Err(ValidationReason::ExpectFailed {
                    path: list.clone().index(*index),
                });
            }
            store(
                doc,
                resolved,
                list,
                whole,
                |a| {
                    a.remove(i);
                    Ok(())
                },
                |a| a.len() + 1 == len,
            )?;
            (
                Command::ListOp(ListOp::Insert {
                    list: list.clone(),
                    index: *index,
                    item,
                }),
                Change::ListRemove {
                    list: list.clone(),
                    index: *index,
                },
            )
        }
        ListOp::Move { from, to, .. } => {
            let (f, t) = (uidx(*from), uidx(*to));
            if f >= len {
                return Err(out_of_range(*from, len));
            }
            if t >= len {
                return Err(out_of_range(*to, len));
            }
            store(
                doc,
                resolved,
                list,
                whole,
                |a| {
                    let x = a.remove(f);
                    a.insert(t, x);
                    Ok(())
                },
                |a| a.len() == len,
            )?;
            (
                Command::ListOp(ListOp::Move {
                    list: list.clone(),
                    from: *to,
                    to: *from,
                }),
                Change::ListMove {
                    list: list.clone(),
                    from: *from,
                    to: *to,
                },
            )
        }
    };
    Ok(Applied {
        forward: None,
        inverse: smallvec![inverse],
        dirty,
        changes: smallvec![change],
        created: smallvec![],
        // Structural edits never coalesce implicitly (01 §6.6 rule 3 is for value sets).
        coalesce_key: None,
        touched: smallvec![class.touched],
    })
}
