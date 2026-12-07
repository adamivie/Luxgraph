//! Stage commands (03 §16, M1a subset for the M0 entities): props, transforms, models,
//! controllers, ports and port runs, with exact inverses and the dirt of 03 §16.2.

use std::collections::HashSet;
use std::ops::Range;

use lux_core::id::{ControllerId, PropId};
use lux_model::doc::stage::{Controller, EmitterId, Port, PortRun, Prop, PropModel, SelectionExpr};
use lux_model::{DirtySet, Document};
use serde_json::Value;
use smallvec::{SmallVec, smallvec};

use super::fail;
use super::set::validate_prop;
use super::util::{
    check_strings, coalesce_key, ensure_new, idx, object, out_of_range, positions, take_id, uidx,
};
use crate::command::{Command, ListOp, SetProperty, StageCommand};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::json;
use crate::path::DocPath;
use crate::schema::{self, any};
use crate::undo::CoalesceKind;
use crate::view;

/// Handler of [`Command::Stage`].
#[derive(Copy, Clone, Debug, Default)]
pub struct StageHandler;

impl CommandHandler for StageHandler {
    type Cmd = StageCommand;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &StageCommand,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_stage(doc, cmd, cx).map_err(fail)
    }
}

pub(super) fn stage() -> DocPath {
    DocPath::root().key("stage")
}
pub(super) fn prop_path(id: PropId) -> DocPath {
    stage().key("props").key(id.to_string())
}
fn controller_path(id: ControllerId) -> DocPath {
    stage().key("controllers").key(id.to_string())
}
pub(super) fn emitter_order() -> DocPath {
    stage().key("emitter_order")
}
fn controller_order() -> DocPath {
    stage().key("controller_order")
}

pub(super) fn dangling<T>(id: lux_core::Id<T>) -> ValidationReason {
    ValidationReason::DanglingId { id: id.cast() }
}

/// Port rules (03 §12.1): physical port numbers are unique within a controller.
pub(crate) fn validate_ports(ports: &[Port], controller: &DocPath) -> Result<(), ValidationReason> {
    let mut seen = HashSet::new();
    for (i, p) in ports.iter().enumerate() {
        if !seen.insert(p.index) {
            return Err(ValidationReason::TypeMismatch {
                path: controller.clone().key("ports").index(idx(i)).key("index"),
                message: format!("port number {} is used twice", p.index),
            });
        }
    }
    Ok(())
}

/// Number of strings of a prop model (wire order, 03 §5).
fn strings(model: &PropModel) -> u32 {
    match model {
        PropModel::Line(l) => l.strings.max(1),
        PropModel::Matrix(m) => m.layout.strings.max(1),
        // Future models: no string limit known here; the compiler validates (S08xx).
        _ => u32::MAX,
    }
}

/// Nodes on string `s` (Line: equal split with the remainder on the last string).
fn string_nodes(model: &PropModel, s: u32) -> u32 {
    match model {
        PropModel::Line(l) => {
            let n = l.strings.max(1);
            let per = l.nodes / n;
            if s + 1 == n { per + l.nodes % n } else { per }
        }
        PropModel::Matrix(m) => m.layout.nodes_per_string,
        _ => u32::MAX,
    }
}

/// Validate a port run against the stage (03 §16.4: string index < prop string count).
fn validate_run(doc: &Document, run: &PortRun, path: &DocPath) -> Result<(), ValidationReason> {
    match run {
        PortRun::String {
            emitter,
            string,
            nodes,
            ..
        } => {
            let prop = match emitter {
                EmitterId::Prop(p) => doc.stage.props.get(p).ok_or_else(|| dangling(*p))?,
                EmitterId::Fixture(f) => return Err(dangling(*f)),
            };
            let count = strings(&prop.model);
            if u32::from(*string) >= count {
                return Err(ValidationReason::IndexOutOfRange {
                    index: u32::from(*string),
                    len: count,
                });
            }
            if let Some(Range { start, end }) = nodes {
                let n = string_nodes(&prop.model, u32::from(*string));
                if start >= end || *end > n {
                    return Err(ValidationReason::TypeMismatch {
                        path: path.clone().key("nodes"),
                        message: format!(
                            "node range {start}..{end} is empty or exceeds the string's {n} nodes"
                        ),
                    });
                }
            }
            Ok(())
        }
        PortRun::Gap { .. } => Ok(()),
    }
}

/// Replace every reference to `prop` in a selection expression (the emitter, its strands,
/// slices and subprops) by `None`; returns whether anything changed.
fn strip_prop(e: &mut SelectionExpr, prop: PropId) -> bool {
    let me = EmitterId::Prop(prop);
    super::stage_org::strip_atoms(e, &|x| match x {
        SelectionExpr::Emitter(id) | SelectionExpr::Strand(id, _) => *id == me,
        SelectionExpr::Slice(s) => s.emitter == me,
        SelectionExpr::SubProp(p, _) => *p == prop,
        _ => false,
    })
}

/// Decode an entity payload with the "requested ⊆ stored" check.
pub(super) fn decode_entity<T: serde::Serialize + serde::de::DeserializeOwned>(
    v: Value,
    path: &DocPath,
) -> Result<(T, Value), ValidationReason> {
    let t: T = view::from_json(v.clone(), path)?;
    let stored = view::to_json(&t, path)?;
    if !json::subsumes(&v, &stored) {
        return Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message: "the payload has members or a shape the schema does not have".into(),
        });
    }
    Ok((t, stored))
}

/// Inverse commands that restore extra occurrences of an id in an order list (the first
/// occurrence is restored by the entity's `Add*` command).
pub(super) fn reinsert_extra(
    list: &DocPath,
    pos: &[usize],
    item: &Value,
) -> SmallVec<[Command; 1]> {
    pos.iter()
        .skip(1)
        .map(|p| {
            Command::ListOp(ListOp::Insert {
                list: list.clone(),
                index: idx(*p),
                item: item.clone(),
            })
        })
        .collect()
}

pub(super) fn remove_positions<T: Clone>(
    v: &mut imbl::Vector<T>,
    pos: &[usize],
    list: &DocPath,
    changes: &mut SmallVec<[Change; 4]>,
) {
    for p in pos.iter().rev() {
        v.remove(*p);
        changes.push(Change::ListRemove {
            list: list.clone(),
            index: idx(*p),
        });
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn apply_stage(
    doc: &mut Document,
    cmd: &StageCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        StageCommand::AddProp { prop, index } => {
            let mut v = prop.clone();
            let base = stage().key("props");
            let obj = object(&mut v, &base)?;
            let (id, generated): (PropId, bool) = take_id(obj, cx, &base)?;
            let path = prop_path(id);
            ensure_new(doc, id)?;
            if !cx.replay && doc.stage.props.len() >= uidx(cx.limits.max_props) {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_props".into(),
                });
            }
            check_strings(&v, cx)?;
            let (p, _): (Prop, _) = decode_entity(v.clone(), &path)?;
            validate_prop(doc, &p, cx)?;
            if let Some(i) = index
                && uidx(*i) > doc.stage.emitter_order.len()
            {
                return Err(out_of_range(*i, doc.stage.emitter_order.len()));
            }
            doc.stage.props.insert(id, p);
            a.changes.push(Change::Add { path });
            if let Some(i) = index {
                doc.stage
                    .emitter_order
                    .insert(uidx(*i), EmitterId::Prop(id));
                a.changes.push(Change::ListInsert {
                    list: emitter_order(),
                    index: *i,
                });
            }
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddProp {
                    prop: v,
                    index: *index,
                }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveProp { prop: id })];
            let mut d = schema::prop_topology_dirt(doc, id);
            d.stage.membership = true;
            a.dirty = d;
            a.touched.push(any(id));
        }
        StageCommand::RemoveProp { prop: id } => {
            let path = prop_path(*id);
            let old = doc.stage.props.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            let mut dirty = schema::prop_topology_dirt(doc, *id);
            // Order list.
            let emitter = EmitterId::Prop(*id);
            let pos = positions(&doc.stage.emitter_order, &emitter);
            let mut changes = SmallVec::new();
            // Port runs patching the prop (03 §16.1: captured for undo).
            let mut port_restores: SmallVec<[Command; 1]> = SmallVec::new();
            for cid in schema::controllers_patching(doc, *id) {
                let cpath = controller_path(cid).key("ports");
                let Some(c) = doc.stage.controllers.get_mut(&cid) else {
                    continue;
                };
                let old_ports = view::to_json(&c.ports, &cpath)?;
                for port in &mut c.ports {
                    port.runs.retain(|r| {
                        !matches!(r, PortRun::String { emitter: EmitterId::Prop(p), .. } if p == id)
                    });
                }
                port_restores.push(Command::Stage(StageCommand::SetPorts {
                    controller: cid,
                    ports: old_ports,
                }));
                changes.push(Change::Upsert { path: cpath });
                a.touched.push(any(cid));
            }
            // Selections naming the prop.
            let mut sel_restores: SmallVec<[Command; 1]> = SmallVec::new();
            let sel_ids: Vec<_> = doc.stage.selections.keys().copied().collect();
            for sid in sel_ids {
                let spath = stage().key("selections").key(sid.to_string()).key("expr");
                let Some(s) = doc.stage.selections.get_mut(&sid) else {
                    continue;
                };
                let before = s.expr.clone();
                if strip_prop(&mut s.expr, *id) {
                    sel_restores.push(Command::Set(SetProperty {
                        path: spath.clone(),
                        value: view::to_json(&before, &spath)?,
                        expect: None,
                    }));
                    changes.push(Change::Upsert { path: spath });
                    dirty.stage.membership = true;
                    a.touched.push(any(sid));
                }
            }
            remove_positions(
                &mut doc.stage.emitter_order,
                &pos,
                &emitter_order(),
                &mut changes,
            );
            doc.stage.props.remove(id);
            changes.push(Change::Remove { path });
            // M1e: subprops of the prop, group members and canvas members naming it.
            let org = super::stage_org::detach_prop(doc, *id, &mut changes)?;
            if org.touched_membership {
                dirty.stage.membership = true;
            }
            dirty.stage.canvases.extend(org.canvases.iter().copied());
            let item = view::to_json(&emitter, &emitter_order())?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddProp {
                    prop: old_json,
                    index: pos.first().map(|p| idx(*p)),
                })];
            inverse.extend(reinsert_extra(&emitter_order(), &pos, &item));
            inverse.extend(org.readd);
            inverse.extend(port_restores);
            inverse.extend(sel_restores);
            inverse.extend(org.restores);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::SetModel { prop: id, model } => {
            let path = prop_path(*id).key("model");
            let p = doc.stage.props.get(id).ok_or_else(|| dangling(*id))?;
            let old = view::to_json(&p.model, &path)?;
            check_strings(model, cx)?;
            let (m, _): (PropModel, _) = decode_entity(model.clone(), &path)?;
            let dirty = schema::prop_topology_dirt(doc, *id);
            if let Some(p) = doc.stage.props.get_mut(id) {
                p.model = m;
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetModel {
                prop: *id,
                model: old
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::SetTransform { props, transforms } => {
            if props.len() != transforms.len() {
                return Err(ValidationReason::TypeMismatch {
                    path: stage().key("props"),
                    message: format!("{} props but {} transforms", props.len(), transforms.len()),
                });
            }
            let mut old = Vec::with_capacity(props.len());
            for id in props {
                old.push(
                    doc.stage
                        .props
                        .get(id)
                        .ok_or_else(|| dangling(*id))?
                        .transform,
                );
            }
            let mut dirty = DirtySet::default();
            for (id, t) in props.iter().zip(transforms) {
                let p = doc.stage.props.get_mut(id).ok_or_else(|| dangling(*id))?;
                p.transform = *t;
                let snapshot = p.clone();
                validate_prop(doc, &snapshot, cx)?;
                dirty.merge(&schema::prop_geometry_dirt(*id));
                a.changes.push(Change::Upsert {
                    path: prop_path(*id).key("transform"),
                });
                a.touched.push(any(*id));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetTransform {
                props: props.clone(),
                transforms: old
            })];
            a.dirty = dirty;
            let mut ids: Vec<String> = props.iter().map(ToString::to_string).collect();
            ids.sort_unstable();
            ids.dedup();
            a.coalesce_key = Some(coalesce_key(cx, CoalesceKind::MovePropTransform, ids));
        }
        StageCommand::AddController { controller, index } => {
            let mut v = controller.clone();
            let base = stage().key("controllers");
            let obj = object(&mut v, &base)?;
            let (id, generated): (ControllerId, bool) = take_id(obj, cx, &base)?;
            let path = controller_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (c, _): (Controller, _) = decode_entity(v.clone(), &path)?;
            validate_ports(&c.ports, &path)?;
            for (pi, port) in c.ports.iter().enumerate() {
                for (ri, run) in port.runs.iter().enumerate() {
                    validate_run(
                        doc,
                        run,
                        &path
                            .clone()
                            .key("ports")
                            .index(idx(pi))
                            .key("runs")
                            .index(idx(ri)),
                    )?;
                }
            }
            if let Some(i) = index
                && uidx(*i) > doc.stage.controller_order.len()
            {
                return Err(out_of_range(*i, doc.stage.controller_order.len()));
            }
            doc.stage.controllers.insert(id, c);
            a.changes.push(Change::Add { path });
            if let Some(i) = index {
                doc.stage.controller_order.insert(uidx(*i), id);
                a.changes.push(Change::ListInsert {
                    list: controller_order(),
                    index: *i,
                });
            }
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddController {
                    controller: v,
                    index: *index,
                }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveController {
                controller: id
            })];
            a.dirty = schema::controller_dirt(id);
            a.touched.push(any(id));
        }
        StageCommand::RemoveController { controller: id } => {
            let path = controller_path(*id);
            let old = doc.stage.controllers.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            let pos = positions(&doc.stage.controller_order, id);
            let mut changes = SmallVec::new();
            remove_positions(
                &mut doc.stage.controller_order,
                &pos,
                &controller_order(),
                &mut changes,
            );
            doc.stage.controllers.remove(id);
            changes.push(Change::Remove { path });
            let item = view::to_json(id, &controller_order())?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddController {
                    controller: old_json,
                    index: pos.first().map(|p| idx(*p)),
                })];
            inverse.extend(reinsert_extra(&controller_order(), &pos, &item));
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = schema::controller_dirt(*id);
            a.touched.push(any(*id));
        }
        StageCommand::SetPorts {
            controller: id,
            ports,
        } => {
            let path = controller_path(*id).key("ports");
            let c = doc.stage.controllers.get(id).ok_or_else(|| dangling(*id))?;
            let old = view::to_json(&c.ports, &path)?;
            check_strings(ports, cx)?;
            let (new, _): (Vec<Port>, _) = decode_entity(ports.clone(), &path)?;
            validate_ports(&new, &controller_path(*id))?;
            for (pi, port) in new.iter().enumerate() {
                for (ri, run) in port.runs.iter().enumerate() {
                    validate_run(
                        doc,
                        run,
                        &path.clone().index(idx(pi)).key("runs").index(idx(ri)),
                    )?;
                }
            }
            if let Some(c) = doc.stage.controllers.get_mut(id) {
                c.ports = new;
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetPorts {
                controller: *id,
                ports: old
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = schema::controller_dirt(*id);
            a.touched.push(any(*id));
        }
        StageCommand::PatchRun {
            controller: id,
            port,
            index,
            run,
        } => {
            let c = doc.stage.controllers.get(id).ok_or_else(|| dangling(*id))?;
            let pos = c
                .ports
                .iter()
                .position(|p| p.index == *port)
                .ok_or_else(|| ValidationReason::NoSuchPath {
                    path: controller_path(*id).key("ports").key(port.to_string()),
                })?;
            let runs = controller_path(*id)
                .key("ports")
                .index(idx(pos))
                .key("runs");
            let len = c.ports.get(pos).map_or(0, |p| p.runs.len());
            if uidx(*index) > len {
                return Err(out_of_range(*index, len));
            }
            check_strings(run, cx)?;
            let (r, _): (PortRun, _) = decode_entity(run.clone(), &runs.clone().index(*index))?;
            validate_run(doc, &r, &runs.clone().index(*index))?;
            if let Some(p) = doc
                .stage
                .controllers
                .get_mut(id)
                .and_then(|c| c.ports.get_mut(pos))
            {
                p.runs.insert(uidx(*index), r);
            }
            a.inverse = smallvec![Command::Stage(StageCommand::UnpatchRun {
                controller: *id,
                port: *port,
                index: *index,
            })];
            a.changes = smallvec![Change::ListInsert {
                list: runs,
                index: *index
            }];
            a.dirty = schema::controller_dirt(*id);
            a.touched.push(any(*id));
        }
        StageCommand::UnpatchRun {
            controller: id,
            port,
            index,
        } => {
            let c = doc.stage.controllers.get(id).ok_or_else(|| dangling(*id))?;
            let pos = c
                .ports
                .iter()
                .position(|p| p.index == *port)
                .ok_or_else(|| ValidationReason::NoSuchPath {
                    path: controller_path(*id).key("ports").key(port.to_string()),
                })?;
            let runs = controller_path(*id)
                .key("ports")
                .index(idx(pos))
                .key("runs");
            let len = c.ports.get(pos).map_or(0, |p| p.runs.len());
            let old = c
                .ports
                .get(pos)
                .and_then(|p| p.runs.get(uidx(*index)))
                .ok_or_else(|| out_of_range(*index, len))?;
            let old = view::to_json(old, &runs)?;
            if let Some(p) = doc
                .stage
                .controllers
                .get_mut(id)
                .and_then(|c| c.ports.get_mut(pos))
            {
                p.runs.remove(uidx(*index));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::PatchRun {
                controller: *id,
                port: *port,
                index: *index,
                run: old,
            })];
            a.changes = smallvec![Change::ListRemove {
                list: runs,
                index: *index
            }];
            a.dirty = schema::controller_dirt(*id);
            a.touched.push(any(*id));
        }
        other => return super::stage_m1e::apply(doc, other, cx),
    }
    Ok(a)
}
