//! Handlers of the M1e stage-organisation commands (03 §6, §10, §14, §16.1): transforms
//! (nudge, mirror, align, re-parent), point editing, emitter order and duplication,
//! assemblies, groups, subprops, tags, saved selections, canvases, scenery, views and inline
//! imports.
//!
//! Every handler returns an **exact** inverse: values are restored from captured JSON or typed
//! copies, never recomputed (`f32` arithmetic does not round-trip, so `NudgeTransform` is
//! undone with `SetTransform` of the old transforms rather than a `−delta` nudge). Removals
//! first remove the entity, then strip every reference to it (selection atoms, canvas members,
//! group members) and record one restore command per touched referrer; the inverse re-adds
//! the entity before restoring the referrers. Dirt follows `schema` (geometry-only for pure
//! transform/position edits, topology when the pixel index space changes, membership for
//! groups/tags/selections, canvas detail for canvases, none for preview-only scenery/views).

use std::collections::{BTreeSet, HashSet};

use lux_core::id::{AssemblyId, CanvasId, GroupId, PropId, SelectionId};
use lux_model::doc::canvas::{Canvas, CanvasBounds};
use lux_model::doc::stage::{
    EmitterId, NamedSelection, NodeRangeSet, Prop, PropModel, SelectionExpr, Tag, Transform3,
};
use lux_model::doc::stage_models::{PointCloudParams, PointData, PointNative, PointProvenance};
use lux_model::doc::stage_org::{
    Assembly, Group, GroupMember, Scenery, SceneryId, SubProp, SubPropId, SubPropNodes, View,
    ViewId,
};
use lux_model::{DirtyClass, DirtySet, Document};
use lux_stage::geometry::{StrandNodes, generate};
use lux_stage::models::MAX_INLINE_POINTS;
use lux_stage::transform::{Affine3, MAX_ASSEMBLY_DEPTH, is_valid, resolve_assemblies, to_affine};
use serde_json::Value;
use smallvec::{SmallVec, smallvec};

use super::set::validate_prop;
use super::stage::{
    dangling, decode_entity, emitter_order, prop_path, reinsert_extra, remove_positions, stage,
};
use super::util::{
    check_strings, coalesce_key, ensure_new, idx, object, out_of_range, positions, take_id, uidx,
};
use crate::command::{Command, SetProperty, StageCommand};
use crate::handler::{Applied, ApplyCx, Change, ValidationReason};
use crate::path::DocPath;
use crate::schema::{self, any};
use crate::stage_ops::{AlignMode, ImportFormat, Plane, TaggableId, TransformTarget};
use crate::undo::CoalesceKind;
use crate::view;

/// Largest inline `Import` payload (larger files go through an asset).
pub(crate) const MAX_INLINE_IMPORT_BYTES: usize = 1 << 20;

/// Longest entity name (props use the same limit, 03 §4.1).
const MAX_NAME_CHARS: usize = 128;

// ---- paths ----------------------------------------------------------------------------------

fn entity_path(map: &str, id: impl ToString) -> DocPath {
    stage().key(map).key(id.to_string())
}
fn assembly_path(id: AssemblyId) -> DocPath {
    entity_path("assemblies", id)
}
fn group_path(id: GroupId) -> DocPath {
    entity_path("groups", id)
}
fn subprop_path(id: SubPropId) -> DocPath {
    entity_path("subprops", id)
}
fn selection_path(id: SelectionId) -> DocPath {
    entity_path("selections", id)
}
fn canvas_path(id: CanvasId) -> DocPath {
    entity_path("canvases", id)
}
fn scenery_path(id: SceneryId) -> DocPath {
    entity_path("scenery", id)
}
fn view_path(id: ViewId) -> DocPath {
    entity_path("views", id)
}
fn canvas_order() -> DocPath {
    stage().key("canvas_order")
}

fn mismatch(path: DocPath, message: impl Into<String>) -> ValidationReason {
    ValidationReason::TypeMismatch {
        path,
        message: message.into(),
    }
}

fn set_cmd(path: DocPath, value: Value) -> Command {
    Command::Set(SetProperty {
        path,
        value,
        expect: None,
    })
}

// ---- reference stripping --------------------------------------------------------------------

/// Replace every leaf atom of `e` for which `hit` holds by `None`; returns whether anything
/// changed. Combinators (`Not`, `And`, `Or`, `Diff`) are kept, so the expression's shape and
/// the meaning of its other atoms are unchanged.
pub(crate) fn strip_atoms(e: &mut SelectionExpr, hit: &dyn Fn(&SelectionExpr) -> bool) -> bool {
    match e {
        SelectionExpr::Not(x) => strip_atoms(x, hit),
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            let mut any = false;
            for x in v {
                any |= strip_atoms(x, hit);
            }
            any
        }
        SelectionExpr::Diff(a, b) => {
            let x = strip_atoms(a, hit);
            let y = strip_atoms(b, hit);
            x || y
        }
        leaf => {
            if hit(leaf) {
                *leaf = SelectionExpr::None;
                true
            } else {
                false
            }
        }
    }
}

/// What stripping references touched.
#[derive(Debug, Default)]
pub(crate) struct Detached {
    /// Commands that restore the referrers (apply after the entity is re-added).
    pub(crate) restores: SmallVec<[Command; 1]>,
    /// Commands that re-add dependent entities (apply right after the entity itself).
    pub(crate) readd: SmallVec<[Command; 1]>,
    /// A selection, group or canvas membership changed.
    pub(crate) touched_membership: bool,
    /// Canvases whose members changed.
    pub(crate) canvases: BTreeSet<CanvasId>,
}

/// Strip references from saved selections, canvas members and group members.
fn detach_refs(
    doc: &mut Document,
    expr_hit: &dyn Fn(&SelectionExpr) -> bool,
    member_hit: &dyn Fn(&GroupMember) -> bool,
    sel_too: bool,
    changes: &mut SmallVec<[Change; 4]>,
    out: &mut Detached,
) -> Result<(), ValidationReason> {
    if sel_too {
        let ids: Vec<SelectionId> = doc.stage.selections.keys().copied().collect();
        for sid in ids {
            let path = selection_path(sid).key("expr");
            let Some(s) = doc.stage.selections.get_mut(&sid) else {
                continue;
            };
            let before = s.expr.clone();
            if strip_atoms(&mut s.expr, expr_hit) {
                out.restores
                    .push(set_cmd(path.clone(), view::to_json(&before, &path)?));
                changes.push(Change::Upsert { path });
                out.touched_membership = true;
            }
        }
    }
    let ids: Vec<CanvasId> = doc.stage.canvases.keys().copied().collect();
    for cid in ids {
        let path = canvas_path(cid).key("members");
        let Some(c) = doc.stage.canvases.get_mut(&cid) else {
            continue;
        };
        let before = c.members.clone();
        if strip_atoms(&mut c.members, expr_hit) {
            out.restores
                .push(set_cmd(path.clone(), view::to_json(&before, &path)?));
            changes.push(Change::Upsert { path });
            out.touched_membership = true;
            out.canvases.insert(cid);
        }
    }
    let ids: Vec<GroupId> = doc.stage.groups.keys().copied().collect();
    for gid in ids {
        let path = group_path(gid).key("members");
        let Some(g) = doc.stage.groups.get_mut(&gid) else {
            continue;
        };
        if !g.members.iter().any(member_hit) {
            continue;
        }
        let before = view::to_json(&g.members, &path)?;
        g.members.retain(|m| !member_hit(m));
        out.restores
            .push(Command::Stage(StageCommand::SetGroupMembers {
                group: gid,
                members: before,
            }));
        changes.push(Change::Upsert { path });
        out.touched_membership = true;
    }
    Ok(())
}

/// M1e part of `RemoveProp`: removes the prop's subprops and strips group and canvas members
/// naming the prop or its subprops (saved selections are stripped by the M0 handler). Call
/// after the prop itself was removed.
pub(crate) fn detach_prop(
    doc: &mut Document,
    prop: PropId,
    changes: &mut SmallVec<[Change; 4]>,
) -> Result<Detached, ValidationReason> {
    let mut out = Detached::default();
    let subs: Vec<SubPropId> = doc
        .stage
        .subprops
        .iter()
        .filter(|(_, s)| s.prop == prop)
        .map(|(id, _)| *id)
        .collect();
    for sid in subs {
        let path = subprop_path(sid);
        if let Some(old) = doc.stage.subprops.remove(&sid) {
            out.readd.push(Command::Stage(StageCommand::AddSubProp {
                subprop: view::to_json(&old, &path)?,
            }));
            changes.push(Change::Remove { path });
            out.touched_membership = true;
        }
    }
    let me = EmitterId::Prop(prop);
    detach_refs(
        doc,
        &|x| match x {
            SelectionExpr::Emitter(id) | SelectionExpr::Strand(id, _) => *id == me,
            SelectionExpr::Slice(s) => s.emitter == me,
            SelectionExpr::SubProp(p, _) => *p == prop,
            _ => false,
        },
        &|m| match m {
            GroupMember::Emitter { id } => *id == me,
            GroupMember::SubProp { prop: p, .. } => *p == prop,
            GroupMember::Group { .. } => false,
        },
        false,
        changes,
        &mut out,
    )?;
    Ok(out)
}

// ---- validation -----------------------------------------------------------------------------

fn check_name(name: &str, path: &DocPath, cx: &ApplyCx<'_>) -> Result<(), ValidationReason> {
    if cx.replay {
        return Ok(());
    }
    if name.trim().is_empty() {
        return Err(mismatch(
            path.clone().key("name"),
            "the name must not be empty",
        ));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ValidationReason::LimitExceeded {
            limit: "name_chars".into(),
        });
    }
    Ok(())
}

/// `true` if another entry of `names` (id ≠ `me`) has `name` (case-insensitive).
fn name_taken<'a, I, T>(names: I, me: T, name: &str) -> Option<T>
where
    I: IntoIterator<Item = (T, &'a str)>,
    T: PartialEq + Copy,
{
    let lower = name.to_lowercase();
    names
        .into_iter()
        .find(|(id, n)| *id != me && n.to_lowercase() == lower)
        .map(|(id, _)| id)
}

fn check_transform(t: &Transform3, path: &DocPath) -> Result<(), ValidationReason> {
    if is_valid(t) {
        Ok(())
    } else {
        Err(mismatch(
            path.clone().key("transform"),
            "transform components must be finite, |scale| >= 1e-6 and the rotation non-zero",
        ))
    }
}

fn check_parent(
    doc: &Document,
    parent: Option<AssemblyId>,
    path: &DocPath,
) -> Result<(), ValidationReason> {
    match parent {
        Some(a) if !doc.stage.assemblies.contains_key(&a) => Err(dangling(a)),
        Some(a) if chain_len(doc, Some(a)) >= MAX_ASSEMBLY_DEPTH => Err(mismatch(
            path.clone().key("parent"),
            format!("assembly nesting is limited to {MAX_ASSEMBLY_DEPTH} levels"),
        )),
        _ => Ok(()),
    }
}

/// Number of assemblies on the parent chain starting at `p` (stops at a cycle).
fn chain_len(doc: &Document, mut p: Option<AssemblyId>) -> usize {
    let mut n = 0;
    while let Some(a) = p {
        n += 1;
        if n > doc.stage.assemblies.len() {
            break;
        }
        p = doc.stage.assemblies.get(&a).and_then(|x| x.parent);
    }
    n
}

/// `true` if `a` is on the parent chain starting at `p`.
fn on_chain(doc: &Document, mut p: Option<AssemblyId>, a: AssemblyId) -> bool {
    let mut steps = 0;
    while let Some(x) = p {
        if x == a {
            return true;
        }
        steps += 1;
        if steps > doc.stage.assemblies.len() {
            return false;
        }
        p = doc.stage.assemblies.get(&x).and_then(|y| y.parent);
    }
    false
}

fn validate_assembly(
    doc: &Document,
    a: &Assembly,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = assembly_path(a.id);
    check_name(&a.name, &path, cx)?;
    check_transform(&a.transform, &path)?;
    check_parent(doc, a.parent, &path)?;
    if on_chain(doc, a.parent, a.id) {
        return Err(mismatch(
            path.key("parent"),
            "assembly parent chain forms a cycle",
        ));
    }
    Ok(())
}

fn tags_of(tags: &[String], path: &DocPath) -> Result<Vec<Tag>, ValidationReason> {
    let mut out: Vec<Tag> = Vec::with_capacity(tags.len());
    for (i, t) in tags.iter().enumerate() {
        let ok = !t.is_empty()
            && t.len() <= MAX_NAME_CHARS
            && t.bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'/' | b'.'));
        if !ok {
            return Err(mismatch(
                path.clone().index(idx(i)),
                format!("tag {t:?} must match [a-z0-9_\\-/.]+"),
            ));
        }
        if !out.iter().any(|x| x.0 == t.as_str()) {
            out.push(Tag(t.as_str().into()));
        }
    }
    Ok(out)
}

fn check_tags(tags: &[Tag], path: &DocPath) -> Result<(), ValidationReason> {
    let strings: Vec<String> = tags.iter().map(|t| t.0.to_string()).collect();
    tags_of(&strings, &path.clone().key("tags")).map(|_| ())
}

/// `true` if group `g` (possibly not yet stored) reaches itself through nested groups.
fn group_cycle(doc: &Document, g: &Group) -> bool {
    let mut stack: Vec<GroupId> = Vec::new();
    let mut seen: HashSet<GroupId> = HashSet::new();
    let push_members = |members: &[GroupMember], stack: &mut Vec<GroupId>| {
        for m in members {
            if let GroupMember::Group { id } = m {
                stack.push(*id);
            }
        }
    };
    push_members(&g.members, &mut stack);
    while let Some(x) = stack.pop() {
        if x == g.id {
            return true;
        }
        if !seen.insert(x) {
            continue;
        }
        if let Some(other) = doc.stage.groups.get(&x) {
            push_members(&other.members, &mut stack);
        }
    }
    false
}

/// Group rules (03 §6.2): unique name, members exist, no cycles, valid tags.
pub(crate) fn validate_group(
    doc: &Document,
    g: &Group,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = group_path(g.id);
    check_name(&g.name, &path, cx)?;
    check_tags(&g.tags, &path)?;
    if group_cycle(doc, g) {
        return Err(mismatch(
            path.key("members"),
            "S0131: a group cannot contain itself (directly or through nested groups)",
        ));
    }
    for m in &g.members {
        match m {
            GroupMember::Emitter {
                id: EmitterId::Prop(p),
            } if !doc.stage.props.contains_key(p) => return Err(dangling(*p)),
            GroupMember::Emitter {
                id: EmitterId::Fixture(f),
            } => return Err(dangling(*f)),
            GroupMember::SubProp { prop, sub }
                if doc.stage.subprops.get(sub).is_none_or(|s| s.prop != *prop) =>
            {
                return Err(dangling(*sub));
            }
            GroupMember::Group { id } if !doc.stage.groups.contains_key(id) && *id != g.id => {
                return Err(dangling(*id));
            }
            _ => {}
        }
    }
    if cx.replay {
        return Ok(());
    }
    if let Some(other) = name_taken(
        doc.stage
            .groups
            .iter()
            .map(|(id, x)| (*id, x.name.as_str())),
        g.id,
        &g.name,
    ) {
        return Err(ValidationReason::DuplicateName {
            path: path.key("name"),
            other: other.cast(),
        });
    }
    Ok(())
}

/// Subprop rules (03 §6.3): the parent exists, the name is unique within it, node ranges are
/// non-empty.
pub(crate) fn validate_subprop(
    doc: &Document,
    s: &SubProp,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = subprop_path(s.id);
    check_name(&s.name, &path, cx)?;
    if !doc.stage.props.contains_key(&s.prop) {
        return Err(dangling(s.prop));
    }
    if let SubPropNodes::Ranges { nodes } = &s.nodes
        && nodes.0.iter().any(|r| r.start >= r.end)
    {
        return Err(mismatch(path.key("nodes"), "node ranges must be non-empty"));
    }
    if cx.replay {
        return Ok(());
    }
    if let Some(other) = name_taken(
        doc.stage
            .subprops
            .iter()
            .filter(|(_, x)| x.prop == s.prop)
            .map(|(id, x)| (*id, x.name.as_str())),
        s.id,
        &s.name,
    ) {
        return Err(ValidationReason::DuplicateName {
            path: path.key("name"),
            other: other.cast(),
        });
    }
    Ok(())
}

/// Canvas rules (03 §10): unique name, finite fixed bounds with `min < max`.
pub(crate) fn validate_canvas(
    doc: &Document,
    c: &Canvas,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = canvas_path(c.id);
    check_name(&c.name, &path, cx)?;
    if let CanvasBounds::Fixed { min, max } = c.bounds
        && !(0..2).all(|a| min[a].is_finite() && max[a].is_finite() && min[a] < max[a])
    {
        return Err(mismatch(
            path.key("bounds"),
            "fixed bounds must be finite with min < max on both axes",
        ));
    }
    if cx.replay {
        return Ok(());
    }
    if let Some(other) = name_taken(
        doc.stage
            .canvases
            .iter()
            .map(|(id, x)| (*id, x.name.as_str())),
        c.id,
        &c.name,
    ) {
        return Err(ValidationReason::DuplicateName {
            path: path.key("name"),
            other: other.cast(),
        });
    }
    Ok(())
}

/// Scenery rules (03 §6.5): valid transform and parent, opacity in `[0, 1]`.
pub(crate) fn validate_scenery(
    doc: &Document,
    s: &Scenery,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    let path = scenery_path(s.id);
    check_name(&s.name, &path, cx)?;
    check_transform(&s.transform, &path)?;
    check_parent(doc, s.parent, &path)?;
    if !(0.0..=1.0).contains(&s.opacity) {
        return Err(ValidationReason::OutOfRange {
            path: path.key("opacity"),
        });
    }
    Ok(())
}

/// View rules (03 §6.6): a finite camera.
pub(crate) fn validate_view(v: &View, cx: &ApplyCx<'_>) -> Result<(), ValidationReason> {
    let path = view_path(v.id);
    check_name(&v.name, &path, cx)?;
    let c = &v.camera;
    let finite = c
        .eye
        .iter()
        .chain(&c.target)
        .chain(&c.up)
        .chain(c.fov_deg.iter())
        .chain(std::iter::once(&c.ortho_half_height_m))
        .all(|x| x.is_finite());
    if !finite {
        return Err(mismatch(path.key("camera"), "camera values must be finite"));
    }
    Ok(())
}

/// Entity rules a generic `Set` on an M1e anchor must keep.
pub(crate) fn validate_m1e_anchor(
    doc: &Document,
    anchor: view::Anchor,
    cx: &ApplyCx<'_>,
) -> Result<(), ValidationReason> {
    match anchor {
        view::Anchor::Assembly(id) => {
            if let Some(a) = doc.stage.assemblies.get(&id) {
                validate_assembly(doc, a, cx)?;
            }
        }
        view::Anchor::Group(id) => {
            if let Some(g) = doc.stage.groups.get(&id) {
                validate_group(doc, g, cx)?;
            }
        }
        view::Anchor::SubProp(id) => {
            if let Some(s) = doc.stage.subprops.get(&id) {
                validate_subprop(doc, s, cx)?;
            }
        }
        view::Anchor::Canvas(id) => {
            if let Some(c) = doc.stage.canvases.get(&id) {
                validate_canvas(doc, c, cx)?;
            }
        }
        view::Anchor::Scenery(id) => {
            if let Some(s) = doc.stage.scenery.get(&id) {
                validate_scenery(doc, s, cx)?;
            }
        }
        view::Anchor::View(id) => {
            if let Some(v) = doc.stage.views.get(&id) {
                validate_view(v, cx)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ---- world-space helpers --------------------------------------------------------------------

/// Unique ids in first-occurrence order; every one must be a prop.
fn unique_props(doc: &Document, props: &[PropId]) -> Result<Vec<PropId>, ValidationReason> {
    let mut out: Vec<PropId> = Vec::with_capacity(props.len());
    for p in props {
        if !doc.stage.props.contains_key(p) {
            return Err(dangling(*p));
        }
        if !out.contains(p) {
            out.push(*p);
        }
    }
    Ok(out)
}

/// World-space bounding box of a prop's visible nodes (its origin when the geometry is
/// unavailable, e.g. an asset-backed model, or has no visible node).
fn world_bbox(prop: &Prop, chain: &Affine3) -> ([f64; 3], [f64; 3]) {
    let w = chain.then_after(&to_affine(&prop.transform));
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    if let Ok(g) = lux_stage::prop_geometry(prop) {
        for p in g
            .local_pos
            .iter()
            .filter(|p| p.iter().all(|c| c.is_finite()))
        {
            let q = w.apply(p.map(f64::from));
            for a in 0..3 {
                lo[a] = lo[a].min(q[a]);
                hi[a] = hi[a].max(q[a]);
            }
        }
    }
    if !lo[0].is_finite() {
        let o = w.apply([0.0; 3]);
        return (o, o);
    }
    (lo, hi)
}

/// Converts a world-space displacement into the prop's parent frame and adds it to the
/// prop's local translation.
#[allow(clippy::cast_possible_truncation)]
fn shifted(t: &Transform3, chain: &Affine3, d: [f64; 3]) -> Option<Transform3> {
    let local = chain.inverse()?.apply_vector(d);
    let mut out = *t;
    for (c, l) in out.translation.iter_mut().zip(local) {
        *c = (f64::from(*c) + l) as f32;
    }
    is_valid(&out).then_some(out)
}

/// Apply new transforms to props (validated), geometry dirt, inverse `SetTransform` of the
/// old ones.
fn store_transforms(
    doc: &mut Document,
    a: &mut Applied,
    cx: &ApplyCx<'_>,
    updates: Vec<(PropId, Transform3)>,
) -> Result<(), ValidationReason> {
    let mut old_ids = Vec::with_capacity(updates.len());
    let mut old_ts = Vec::with_capacity(updates.len());
    let mut dirty = DirtySet::default();
    for (id, t) in updates {
        let p = doc.stage.props.get_mut(&id).ok_or_else(|| dangling(id))?;
        old_ids.push(id);
        old_ts.push(p.transform);
        p.transform = t;
        let snapshot = p.clone();
        validate_prop(doc, &snapshot, cx)?;
        dirty.merge(&schema::prop_geometry_dirt(id));
        a.changes.push(Change::Upsert {
            path: prop_path(id).key("transform"),
        });
        a.touched.push(any(id));
    }
    a.inverse = smallvec![Command::Stage(StageCommand::SetTransform {
        props: old_ids,
        transforms: old_ts,
    })];
    a.dirty = dirty;
    Ok(())
}

/// A unique copy name: `"<name> copy"`, `"<name> copy 2"`, …
fn copy_name(doc: &Document, name: &str) -> String {
    let base: String = name.chars().take(MAX_NAME_CHARS - 12).collect();
    let taken = |n: &str| {
        let lower = n.to_lowercase();
        doc.stage
            .props
            .values()
            .any(|p| p.name.to_lowercase() == lower)
    };
    let first = format!("{base} copy");
    if !taken(&first) {
        return first;
    }
    (2u32..)
        .map(|i| format!("{base} copy {i}"))
        .find(|n| !taken(n))
        .unwrap_or(first)
}

fn unique_prop_name(doc: &Document, base: &str) -> String {
    let taken = |n: &str| {
        let lower = n.to_lowercase();
        doc.stage
            .props
            .values()
            .any(|p| p.name.to_lowercase() == lower)
    };
    if !taken(base) {
        return base.to_owned();
    }
    (2u32..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !taken(n))
        .unwrap_or_else(|| base.to_owned())
}

/// Bakes a parametric model into an equivalent inline point cloud (same wire order).
fn bake_point_cloud(
    model: &PropModel,
    path: &DocPath,
) -> Result<PointCloudParams, ValidationReason> {
    if matches!(model, PropModel::PointCloud(_)) {
        return Err(mismatch(path.clone(), "the prop is already a point cloud"));
    }
    let g = generate(model).map_err(|e| mismatch(path.clone(), e.to_string()))?;
    if g.local_pos.len() > MAX_INLINE_POINTS {
        return Err(ValidationReason::LimitExceeded {
            limit: "max_inline_points".into(),
        });
    }
    let points: Vec<Option<[f32; 3]>> = g
        .local_pos
        .iter()
        .map(|p| p.iter().all(|c| c.is_finite()).then_some(*p))
        .collect();
    let strings: Vec<u32> = if g.strings.len() > 1 {
        g.strings.iter().map(|s| s.len).collect()
    } else {
        Vec::new()
    };
    // Strands are kept when they tile the wire order front to back; otherwise auto.
    let mut next = 0u32;
    let mut lens = Vec::with_capacity(g.strands.len());
    let mut contiguous = true;
    for s in &g.strands {
        match &s.nodes {
            StrandNodes::Range { first, len, step } if *step == 1 && *first == next => {
                lens.push(*len);
                next += *len;
            }
            _ => {
                contiguous = false;
                break;
            }
        }
    }
    let strands = (contiguous && next == g.node_count && !lens.is_empty()).then_some(lens);
    Ok(PointCloudParams {
        points: PointData::Inline(points),
        normals: None,
        strands,
        strings,
        native: PointNative::Explicit(g.native.xy.to_vec()),
        provenance: PointProvenance::Manual,
    })
}

// ---- the handler ----------------------------------------------------------------------------

/// Applies an M1e organisation command (everything except the patch agent's
/// `SetStartAddress` / `MoveRun`).
#[allow(clippy::too_many_lines)]
pub(super) fn apply(
    doc: &mut Document,
    cmd: &StageCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied::default();
    match cmd {
        StageCommand::NudgeTransform { props, delta } => {
            if !delta.iter().all(|d| d.is_finite()) {
                return Err(mismatch(stage().key("props"), "delta must be finite"));
            }
            let ids = unique_props(doc, props)?;
            let mut updates = Vec::with_capacity(ids.len());
            for id in &ids {
                let p = doc.stage.props.get(id).ok_or_else(|| dangling(*id))?;
                let mut t = p.transform;
                for (c, d) in t.translation.iter_mut().zip(delta) {
                    *c += *d;
                }
                updates.push((*id, t));
            }
            store_transforms(doc, &mut a, cx, updates)?;
            let mut keys: Vec<String> = ids.iter().map(ToString::to_string).collect();
            keys.sort_unstable();
            a.coalesce_key = Some(coalesce_key(cx, CoalesceKind::MovePropTransform, keys));
        }
        StageCommand::SetPixelPositions { prop, positions } => {
            let path = prop_path(*prop).key("model");
            let p = doc.stage.props.get(prop).ok_or_else(|| dangling(*prop))?;
            let PropModel::PointCloud(pc) = &p.model else {
                return Err(mismatch(path, "the prop is not a point cloud"));
            };
            let PointData::Inline(old) = &pc.points else {
                return Err(mismatch(
                    path,
                    "the point cloud is stored in an asset; edit the asset instead",
                ));
            };
            if !cx.replay && positions.len() > MAX_INLINE_POINTS {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_inline_points".into(),
                });
            }
            if positions
                .iter()
                .flatten()
                .any(|q| !q.iter().all(|c| c.is_finite()))
            {
                return Err(mismatch(path, "positions must be finite"));
            }
            let same_shape = old.len() == positions.len()
                && old
                    .iter()
                    .zip(positions)
                    .all(|(x, y)| x.is_some() == y.is_some());
            let old = old.clone();
            let dirty = if same_shape {
                schema::prop_geometry_dirt(*prop)
            } else {
                schema::prop_topology_dirt(doc, *prop)
            };
            if let Some(PropModel::PointCloud(pc)) =
                doc.stage.props.get_mut(prop).map(|p| &mut p.model)
            {
                pc.points = PointData::Inline(positions.clone());
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetPixelPositions {
                prop: *prop,
                positions: old,
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = dirty;
            a.touched.push(any(*prop));
        }
        StageCommand::SetHiddenNodes { prop, hidden } => {
            let path = prop_path(*prop).key("hidden_nodes");
            let p = doc
                .stage
                .props
                .get_mut(prop)
                .ok_or_else(|| dangling(*prop))?;
            if hidden.0.iter().any(|r| r.start > r.end) {
                return Err(mismatch(path, "node ranges must have start <= end"));
            }
            let old: NodeRangeSet = std::mem::replace(&mut p.hidden_nodes, hidden.clone());
            a.inverse = smallvec![Command::Stage(StageCommand::SetHiddenNodes {
                prop: *prop,
                hidden: old,
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = schema::prop_topology_dirt(doc, *prop);
            a.touched.push(any(*prop));
        }
        StageCommand::ReorderEmitters { order } => {
            if !cx.replay {
                let mut seen = HashSet::new();
                for (i, e) in order.iter().enumerate() {
                    let exists = match e {
                        EmitterId::Prop(p) => doc.stage.props.contains_key(p),
                        EmitterId::Fixture(_) => false,
                    };
                    if !exists {
                        return Err(mismatch(
                            emitter_order().index(idx(i)),
                            format!("{e:?} is not an emitter of the stage"),
                        ));
                    }
                    if !seen.insert(*e) {
                        return Err(mismatch(
                            emitter_order().index(idx(i)),
                            format!("{e:?} is listed twice"),
                        ));
                    }
                }
            }
            let old: Vec<EmitterId> = doc.stage.emitter_order.iter().copied().collect();
            doc.stage.emitter_order = order.iter().copied().collect();
            a.inverse = smallvec![Command::Stage(StageCommand::ReorderEmitters { order: old })];
            a.changes = smallvec![Change::Upsert {
                path: emitter_order()
            }];
            let mut d = DirtySet {
                classes: DirtyClass::STAGE,
                ..DirtySet::default()
            };
            d.stage.topology = true;
            a.dirty = d;
            a.touched.push(schema::pseudo("stage/emitter_order"));
        }
        StageCommand::DuplicateEmitters { props, offset, ids } => {
            if !offset.iter().all(|d| d.is_finite()) {
                return Err(mismatch(stage().key("props"), "offset must be finite"));
            }
            let sources = unique_props(doc, props)?;
            if !cx.replay && doc.stage.props.len() + sources.len() > uidx(cx.limits.max_props) {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_props".into(),
                });
            }
            let mut new_ids: Vec<PropId> = Vec::with_capacity(sources.len());
            let mut generated = false;
            let mut dirty = DirtySet::default();
            for (i, src) in sources.iter().enumerate() {
                let id = if let Some(id) = ids.get(i) {
                    *id
                } else {
                    generated = true;
                    cx.id_gen.next()
                };
                ensure_new(doc, id)?;
                let original = doc.stage.props.get(src).ok_or_else(|| dangling(*src))?;
                let mut copy = original.clone();
                copy.id = id;
                copy.name = copy_name(doc, &original.name);
                for (c, d) in copy.transform.translation.iter_mut().zip(offset) {
                    *c += *d;
                }
                validate_prop(doc, &copy, cx)?;
                let pos = positions(&doc.stage.emitter_order, &EmitterId::Prop(*src));
                doc.stage.props.insert(id, copy);
                a.changes.push(Change::Add {
                    path: prop_path(id),
                });
                if let Some(p) = pos.first() {
                    let at = p + 1;
                    doc.stage.emitter_order.insert(at, EmitterId::Prop(id));
                    a.changes.push(Change::ListInsert {
                        list: emitter_order(),
                        index: idx(at),
                    });
                }
                let mut d = schema::prop_topology_dirt(doc, id);
                d.stage.membership = true;
                dirty.merge(&d);
                a.created.push(any(id));
                a.touched.push(any(id));
                new_ids.push(id);
            }
            a.inverse = new_ids
                .iter()
                .rev()
                .map(|id| Command::Stage(StageCommand::RemoveProp { prop: *id }))
                .collect();
            if generated {
                a.forward = Some(Command::Stage(StageCommand::DuplicateEmitters {
                    props: props.clone(),
                    offset: *offset,
                    ids: new_ids,
                }));
            }
            a.dirty = dirty;
        }
        StageCommand::Mirror { props, plane } => {
            let ids = unique_props(doc, props)?;
            let world = resolve_assemblies(&doc.stage.assemblies);
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            let mut items = Vec::with_capacity(ids.len());
            for id in &ids {
                let p = doc.stage.props.get(id).ok_or_else(|| dangling(*id))?;
                let chain = world.chain(p.parent);
                let (l, h) = world_bbox(p, &chain);
                for k in 0..3 {
                    lo[k] = lo[k].min(l[k]);
                    hi[k] = hi[k].max(h[k]);
                }
                items.push((*id, chain, p.transform));
            }
            let axis = match plane {
                Plane::Yz => 0,
                Plane::Xz => 1,
                Plane::Xy => 2,
            };
            let centre = if lo[axis].is_finite() {
                (lo[axis] + hi[axis]) * 0.5
            } else {
                0.0
            };
            // Reflection x_axis ↦ 2c − x_axis as an affine map.
            let mut f = Affine3::IDENTITY;
            f.m[axis][axis] = -1.0;
            f.m[axis][3] = 2.0 * centre;
            let mut updates = Vec::with_capacity(items.len());
            for (id, chain, t) in items {
                let w = f.then_after(&chain.then_after(&to_affine(&t)));
                let local = chain
                    .inverse()
                    .map(|inv| inv.then_after(&w))
                    .and_then(|m| m.decompose())
                    .filter(is_valid)
                    .ok_or_else(|| {
                        mismatch(
                            prop_path(id).key("transform"),
                            "the mirrored transform is degenerate",
                        )
                    })?;
                updates.push((id, local));
            }
            store_transforms(doc, &mut a, cx, updates)?;
        }
        StageCommand::Align { props, mode } => {
            let ids = unique_props(doc, props)?;
            let world = resolve_assemblies(&doc.stage.assemblies);
            let mut items = Vec::with_capacity(ids.len());
            for id in &ids {
                let p = doc.stage.props.get(id).ok_or_else(|| dangling(*id))?;
                let chain = world.chain(p.parent);
                let bb = world_bbox(p, &chain);
                items.push((*id, chain, p.transform, bb));
            }
            let shifts = align_shifts(&items.iter().map(|x| x.3).collect::<Vec<_>>(), *mode);
            let mut updates = Vec::with_capacity(items.len());
            for ((id, chain, t, _), d) in items.into_iter().zip(shifts) {
                let nt = shifted(&t, &chain, d).ok_or_else(|| {
                    mismatch(
                        prop_path(id).key("transform"),
                        "the aligned transform is degenerate",
                    )
                })?;
                updates.push((id, nt));
            }
            store_transforms(doc, &mut a, cx, updates)?;
        }
        StageCommand::ConvertToPointCloud { prop } => {
            let path = prop_path(*prop).key("model");
            let p = doc.stage.props.get(prop).ok_or_else(|| dangling(*prop))?;
            let old = view::to_json(&p.model, &path)?;
            let baked = bake_point_cloud(&p.model, &path)?;
            let dirty = schema::prop_topology_dirt(doc, *prop);
            if let Some(p) = doc.stage.props.get_mut(prop) {
                p.model = PropModel::PointCloud(baked);
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetModel {
                prop: *prop,
                model: old,
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = dirty;
            a.touched.push(any(*prop));
        }
        StageCommand::AddAssembly { assembly } => {
            let mut v = assembly.clone();
            let base = stage().key("assemblies");
            let (id, generated): (AssemblyId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = assembly_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (x, _): (Assembly, _) = decode_entity(v.clone(), &path)?;
            validate_assembly(doc, &x, cx)?;
            doc.stage.assemblies.insert(id, x);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddAssembly { assembly: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveAssembly {
                assembly: id
            })];
            a.dirty = schema::membership_dirt(None);
            a.touched.push(any(id));
        }
        StageCommand::RemoveAssembly { assembly: id } => {
            let path = assembly_path(*id);
            let old = doc
                .stage
                .assemblies
                .get(id)
                .ok_or_else(|| dangling(*id))?
                .clone();
            let old_json = view::to_json(&old, &path)?;
            let mut dirty = schema::assembly_dirt(doc, *id, true);
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddAssembly {
                    assembly: old_json
                })];
            // Children move to the removed assembly's parent, keeping their world transforms.
            let children: Vec<TransformTarget> = doc
                .stage
                .props
                .iter()
                .filter(|(_, p)| p.parent == Some(*id))
                .map(|(k, _)| TransformTarget::Prop(*k))
                .chain(
                    doc.stage
                        .assemblies
                        .iter()
                        .filter(|(_, x)| x.parent == Some(*id))
                        .map(|(k, _)| TransformTarget::Assembly(*k)),
                )
                .chain(
                    doc.stage
                        .scenery
                        .iter()
                        .filter(|(_, x)| x.parent == Some(*id))
                        .map(|(k, _)| TransformTarget::Scenery(*k)),
                )
                .collect();
            let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
            for child in children {
                let restore = reparent(doc, child, old.parent, true, cx, &mut changes)?;
                inverse.extend(restore);
                a.touched.push(target_any(child));
            }
            doc.stage.assemblies.remove(id);
            changes.push(Change::Remove { path });
            let mut det = Detached::default();
            let me = *id;
            detach_refs(
                doc,
                &|x| matches!(x, SelectionExpr::Assembly(y) if *y == me),
                &|_| false,
                true,
                &mut changes,
                &mut det,
            )?;
            inverse.extend(det.restores);
            dirty.stage.canvases.extend(det.canvases);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::SetParent {
            target,
            parent,
            keep_world,
        } => {
            let dirty = match target {
                TransformTarget::Prop(p) => {
                    if !doc.stage.props.contains_key(p) {
                        return Err(dangling(*p));
                    }
                    let mut d = schema::prop_geometry_dirt(*p);
                    d.stage.membership = true;
                    d
                }
                TransformTarget::Assembly(x) => {
                    if !doc.stage.assemblies.contains_key(x) {
                        return Err(dangling(*x));
                    }
                    if on_chain(doc, *parent, *x) {
                        return Err(mismatch(
                            assembly_path(*x).key("parent"),
                            "assembly parent chain forms a cycle",
                        ));
                    }
                    schema::assembly_dirt(doc, *x, true)
                }
                TransformTarget::Scenery(s) => {
                    if !doc.stage.scenery.contains_key(s) {
                        return Err(dangling(*s));
                    }
                    DirtySet::default()
                }
            };
            check_parent(doc, *parent, &target_path(*target))?;
            let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
            a.inverse = reparent(doc, *target, *parent, *keep_world, cx, &mut changes)?;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(target_any(*target));
        }
        StageCommand::AddGroup { group } => {
            let mut v = group.clone();
            let base = stage().key("groups");
            let (id, generated): (GroupId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = group_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (g, _): (Group, _) = decode_entity(v.clone(), &path)?;
            validate_group(doc, &g, cx)?;
            doc.stage.groups.insert(id, g);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddGroup { group: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveGroup { group: id })];
            a.dirty = schema::membership_dirt(None);
            a.touched.push(any(id));
        }
        StageCommand::RemoveGroup { group: id } => {
            let path = group_path(*id);
            let old = doc.stage.groups.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            doc.stage.groups.remove(id);
            let mut changes: SmallVec<[Change; 4]> = smallvec![Change::Remove { path }];
            let mut det = Detached::default();
            let me = *id;
            detach_refs(
                doc,
                &|x| matches!(x, SelectionExpr::Group(y) if *y == me),
                &|m| matches!(m, GroupMember::Group { id: y } if *y == me),
                true,
                &mut changes,
                &mut det,
            )?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddGroup { group: old_json })];
            inverse.extend(det.restores);
            let mut dirty = schema::membership_dirt(None);
            dirty.stage.canvases.extend(det.canvases);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::SetGroupMembers { group, members } => {
            let path = group_path(*group).key("members");
            let g = doc
                .stage
                .groups
                .get(group)
                .ok_or_else(|| dangling(*group))?;
            let old = view::to_json(&g.members, &path)?;
            check_strings(members, cx)?;
            let (new, _): (Vec<GroupMember>, _) = decode_entity(members.clone(), &path)?;
            let mut candidate = g.clone();
            candidate.members = new;
            validate_group(doc, &candidate, cx)?;
            if let Some(g) = doc.stage.groups.get_mut(group) {
                *g = candidate;
            }
            a.inverse = smallvec![Command::Stage(StageCommand::SetGroupMembers {
                group: *group,
                members: old,
            })];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = schema::membership_dirt(None);
            a.touched.push(any(*group));
        }
        StageCommand::AddSubProp { subprop } => {
            let mut v = subprop.clone();
            let base = stage().key("subprops");
            let (id, generated): (SubPropId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = subprop_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (s, _): (SubProp, _) = decode_entity(v.clone(), &path)?;
            validate_subprop(doc, &s, cx)?;
            let prop = s.prop;
            doc.stage.subprops.insert(id, s);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddSubProp { subprop: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveSubProp { subprop: id })];
            a.dirty = schema::membership_dirt(Some(prop));
            a.touched.push(any(id));
        }
        StageCommand::RemoveSubProp { subprop: id } => {
            let path = subprop_path(*id);
            let old = doc.stage.subprops.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            let prop = old.prop;
            doc.stage.subprops.remove(id);
            let mut changes: SmallVec<[Change; 4]> = smallvec![Change::Remove { path }];
            let mut det = Detached::default();
            let me = *id;
            detach_refs(
                doc,
                &|x| matches!(x, SelectionExpr::SubProp(_, y) if *y == me),
                &|m| matches!(m, GroupMember::SubProp { sub, .. } if *sub == me),
                true,
                &mut changes,
                &mut det,
            )?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddSubProp {
                    subprop: old_json
                })];
            inverse.extend(det.restores);
            let mut dirty = schema::membership_dirt(Some(prop));
            dirty.stage.canvases.extend(det.canvases);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::SetTags { target, tags } => {
            let (path, old, dirty, touched) = match target {
                TaggableId::Prop(p) => {
                    let path = prop_path(*p).key("tags");
                    let new = tags_of(tags, &path)?;
                    let x = doc.stage.props.get_mut(p).ok_or_else(|| dangling(*p))?;
                    let old = std::mem::replace(&mut x.tags, new.into_iter().collect());
                    let old: Vec<String> = old.iter().map(|t| t.0.to_string()).collect();
                    (path, old, schema::membership_dirt(Some(*p)), any(*p))
                }
                TaggableId::Group(g) => {
                    let path = group_path(*g).key("tags");
                    let new = tags_of(tags, &path)?;
                    let x = doc.stage.groups.get_mut(g).ok_or_else(|| dangling(*g))?;
                    let old = std::mem::replace(&mut x.tags, new.into_iter().collect());
                    let old: Vec<String> = old.iter().map(|t| t.0.to_string()).collect();
                    (path, old, schema::membership_dirt(None), any(*g))
                }
                TaggableId::Controller(c) => {
                    let path = entity_path("controllers", *c).key("tags");
                    let new = tags_of(tags, &path)?;
                    let x = doc
                        .stage
                        .controllers
                        .get_mut(c)
                        .ok_or_else(|| dangling(*c))?;
                    let old = std::mem::replace(&mut x.tags, new.into_iter().collect());
                    let old: Vec<String> = old.iter().map(|t| t.0.to_string()).collect();
                    (path, old, DirtySet::default(), any(*c))
                }
            };
            a.inverse = smallvec![Command::Stage(StageCommand::SetTags {
                target: *target,
                tags: old,
            })];
            // Tags may be omitted from the JSON when empty: upsert the whole entity.
            let entity = path.parent().unwrap_or(path);
            a.changes = smallvec![Change::Upsert { path: entity }];
            a.dirty = dirty;
            a.touched.push(touched);
        }
        StageCommand::SaveSelection { selection } => {
            let mut v = selection.clone();
            let base = stage().key("selections");
            let (id, generated): (SelectionId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = selection_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (s, _): (NamedSelection, _) = decode_entity(v.clone(), &path)?;
            check_name(&s.name, &path, cx)?;
            if !cx.replay
                && let Some(other) = name_taken(
                    doc.stage
                        .selections
                        .iter()
                        .map(|(k, x)| (*k, x.name.as_str())),
                    id,
                    &s.name,
                )
            {
                return Err(ValidationReason::DuplicateName {
                    path: path.key("name"),
                    other: other.cast(),
                });
            }
            doc.stage.selections.insert(id, s);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::SaveSelection { selection: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveSelection {
                selection: id
            })];
            a.dirty = schema::membership_dirt(None);
            a.touched.push(any(id));
        }
        StageCommand::RemoveSelection { selection: id } => {
            let path = selection_path(*id);
            let old = doc.stage.selections.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            doc.stage.selections.remove(id);
            let mut changes: SmallVec<[Change; 4]> = smallvec![Change::Remove { path }];
            let mut det = Detached::default();
            let me = *id;
            detach_refs(
                doc,
                &|x| matches!(x, SelectionExpr::Saved(y) if *y == me),
                &|_| false,
                true,
                &mut changes,
                &mut det,
            )?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::SaveSelection {
                    selection: old_json
                })];
            inverse.extend(det.restores);
            let mut dirty = schema::membership_dirt(None);
            dirty.stage.canvases.extend(det.canvases);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::AddCanvas { canvas, index } => {
            let mut v = canvas.clone();
            let base = stage().key("canvases");
            let (id, generated): (CanvasId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = canvas_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (c, _): (Canvas, _) = decode_entity(v.clone(), &path)?;
            validate_canvas(doc, &c, cx)?;
            if let Some(i) = index
                && uidx(*i) > doc.stage.canvas_order.len()
            {
                return Err(out_of_range(*i, doc.stage.canvas_order.len()));
            }
            doc.stage.canvases.insert(id, c);
            a.changes.push(Change::Add { path });
            if let Some(i) = index {
                doc.stage.canvas_order.insert(uidx(*i), id);
                a.changes.push(Change::ListInsert {
                    list: canvas_order(),
                    index: *i,
                });
            }
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddCanvas {
                    canvas: v,
                    index: *index,
                }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveCanvas { canvas: id })];
            a.dirty = schema::canvas_order_dirt(doc);
            a.touched.push(any(id));
        }
        StageCommand::RemoveCanvas { canvas: id } => {
            let path = canvas_path(*id);
            let old = doc.stage.canvases.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            let dirty = schema::canvas_order_dirt(doc);
            let pos = positions(&doc.stage.canvas_order, id);
            let mut changes: SmallVec<[Change; 4]> = SmallVec::new();
            remove_positions(
                &mut doc.stage.canvas_order,
                &pos,
                &canvas_order(),
                &mut changes,
            );
            doc.stage.canvases.remove(id);
            changes.push(Change::Remove { path });
            let mut det = Detached::default();
            if doc.stage.settings.default_canvas == Some(*id) {
                // `default_canvas` is omitted from the JSON when `None`: restore the whole
                // settings object.
                let spath = stage().key("settings");
                det.restores.push(set_cmd(
                    spath.clone(),
                    view::to_json(&doc.stage.settings, &spath)?,
                ));
                doc.stage.settings.default_canvas = None;
                changes.push(Change::Upsert {
                    path: stage().key("settings"),
                });
            }
            let me = *id;
            detach_refs(
                doc,
                &|x| matches!(x, SelectionExpr::Canvas(y) if *y == me),
                &|_| false,
                true,
                &mut changes,
                &mut det,
            )?;
            let item = view::to_json(id, &canvas_order())?;
            let mut inverse: SmallVec<[Command; 1]> =
                smallvec![Command::Stage(StageCommand::AddCanvas {
                    canvas: old_json,
                    index: pos.first().map(|p| idx(*p)),
                })];
            inverse.extend(reinsert_extra(&canvas_order(), &pos, &item));
            inverse.extend(det.restores);
            a.inverse = inverse;
            a.changes = changes;
            a.dirty = dirty;
            a.touched.push(any(*id));
        }
        StageCommand::FitCanvasToMembers { canvas: id } => {
            let path = canvas_path(*id).key("bounds");
            let c = doc.stage.canvases.get(id).ok_or_else(|| dangling(*id))?;
            let old = view::to_json(&c.bounds, &path)?;
            let compiled = lux_stage::StageCompiler::new().compile(&doc.stage);
            let slot = compiled
                .canvases
                .slots
                .iter()
                .find(|s| s.id == *id)
                .ok_or_else(|| dangling(*id))?;
            let [min, max] = slot.fit_bounds;
            let bounds = CanvasBounds::Fixed { min, max };
            let mut candidate = c.clone();
            candidate.bounds = bounds;
            validate_canvas(doc, &candidate, cx)?;
            if let Some(c) = doc.stage.canvases.get_mut(id) {
                c.bounds = bounds;
            }
            a.inverse = smallvec![set_cmd(path.clone(), old)];
            a.changes = smallvec![Change::Upsert { path }];
            a.dirty = schema::canvas_dirt(*id);
            a.touched.push(any(*id));
        }
        StageCommand::AddScenery { scenery } => {
            let mut v = scenery.clone();
            let base = stage().key("scenery");
            let (id, generated): (SceneryId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = scenery_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (s, _): (Scenery, _) = decode_entity(v.clone(), &path)?;
            validate_scenery(doc, &s, cx)?;
            doc.stage.scenery.insert(id, s);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddScenery { scenery: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveScenery { scenery: id })];
            a.touched.push(any(id));
        }
        StageCommand::RemoveScenery { scenery: id } => {
            let path = scenery_path(*id);
            let old = doc.stage.scenery.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            doc.stage.scenery.remove(id);
            a.inverse = smallvec![Command::Stage(StageCommand::AddScenery {
                scenery: old_json
            })];
            a.changes = smallvec![Change::Remove { path }];
            a.touched.push(any(*id));
        }
        StageCommand::AddView { view: v } => {
            let mut v = v.clone();
            let base = stage().key("views");
            let (id, generated): (ViewId, bool) = take_id(object(&mut v, &base)?, cx, &base)?;
            let path = view_path(id);
            ensure_new(doc, id)?;
            check_strings(&v, cx)?;
            let (x, _): (View, _) = decode_entity(v.clone(), &path)?;
            validate_view(&x, cx)?;
            doc.stage.views.insert(id, x);
            a.changes.push(Change::Add { path });
            if generated {
                a.created.push(any(id));
                a.forward = Some(Command::Stage(StageCommand::AddView { view: v }));
            }
            a.inverse = smallvec![Command::Stage(StageCommand::RemoveView { view: id })];
            a.touched.push(any(id));
        }
        StageCommand::RemoveView { view: id } => {
            let path = view_path(*id);
            let old = doc.stage.views.get(id).ok_or_else(|| dangling(*id))?;
            let old_json = view::to_json(old, &path)?;
            doc.stage.views.remove(id);
            a.inverse = smallvec![Command::Stage(StageCommand::AddView { view: old_json })];
            a.changes = smallvec![Change::Remove { path }];
            a.touched.push(any(*id));
        }
        StageCommand::Import { format, data } => {
            if !cx.replay && data.len() > MAX_INLINE_IMPORT_BYTES {
                return Err(ValidationReason::LimitExceeded {
                    limit: "max_inline_import_bytes".into(),
                });
            }
            let path = stage().key("props");
            match format {
                ImportFormat::Points => {
                    let params = lux_stage::points::parse_points(data)
                        .map_err(|e| mismatch(path.clone(), format!("S0120: {e}")))?;
                    let model = view::to_json(&PropModel::PointCloud(params), &path)?;
                    let name = unique_prop_name(doc, "Imported points");
                    let prop = serde_json::json!({ "name": name, "model": model });
                    let mut added = super::stage::apply_stage(
                        doc,
                        &StageCommand::AddProp { prop, index: None },
                        cx,
                    )?;
                    // Journal the deterministic expansion (with its generated id).
                    if added.forward.is_none() {
                        return Err(ValidationReason::Invariant {
                            message: "import did not produce an AddProp".into(),
                        });
                    }
                    added.coalesce_key = None;
                    return Ok(added);
                }
                ImportFormat::XlightsXmodel
                | ImportFormat::XlightsRgbEffects
                | ImportFormat::XlightsNetworks => {
                    return Err(mismatch(
                        path,
                        "xLights imports are not supported by this build (03 §14: \
                         importer pending); use a points CSV/JSON import",
                    ));
                }
            }
        }
        // `SetStartAddress` / `MoveRun` (patch agent) and the M0 variants are dispatched
        // before this module is reached.
        other => {
            return Err(ValidationReason::Invariant {
                message: format!("stage command {other:?} was routed to the wrong handler"),
            });
        }
    }
    Ok(a)
}

/// Untyped id of a transform target.
fn target_any(t: TransformTarget) -> crate::envelope::AnyId {
    match t {
        TransformTarget::Prop(p) => any(p),
        TransformTarget::Assembly(x) => any(x),
        TransformTarget::Scenery(s) => any(s),
    }
}

fn target_path(t: TransformTarget) -> DocPath {
    match t {
        TransformTarget::Prop(p) => prop_path(p),
        TransformTarget::Assembly(x) => assembly_path(x),
        TransformTarget::Scenery(s) => scenery_path(s),
    }
}

/// Re-parents `target` (optionally keeping its world transform) and returns the commands that
/// restore the old parent and local transform exactly.
fn reparent(
    doc: &mut Document,
    target: TransformTarget,
    parent: Option<AssemblyId>,
    keep_world: bool,
    cx: &ApplyCx<'_>,
    changes: &mut SmallVec<[Change; 4]>,
) -> Result<SmallVec<[Command; 1]>, ValidationReason> {
    let path = target_path(target);
    let (old_parent, old_t) = match target {
        TransformTarget::Prop(p) => {
            let x = doc.stage.props.get(&p).ok_or_else(|| dangling(p))?;
            (x.parent, x.transform)
        }
        TransformTarget::Assembly(id) => {
            let x = doc.stage.assemblies.get(&id).ok_or_else(|| dangling(id))?;
            (x.parent, x.transform)
        }
        TransformTarget::Scenery(s) => {
            let x = doc.stage.scenery.get(&s).ok_or_else(|| dangling(s))?;
            (x.parent, x.transform)
        }
    };
    let new_t = if keep_world && parent != old_parent {
        let world = resolve_assemblies(&doc.stage.assemblies);
        let w = world.chain(old_parent).then_after(&to_affine(&old_t));
        world
            .chain(parent)
            .inverse()
            .map(|inv| inv.then_after(&w))
            .and_then(|m| m.decompose())
            .filter(is_valid)
            .ok_or_else(|| {
                mismatch(
                    path.clone().key("transform"),
                    "the transform cannot be expressed under the new parent",
                )
            })?
    } else {
        old_t
    };
    match target {
        TransformTarget::Prop(p) => {
            let x = doc.stage.props.get_mut(&p).ok_or_else(|| dangling(p))?;
            x.parent = parent;
            x.transform = new_t;
            let snapshot = x.clone();
            validate_prop(doc, &snapshot, cx)?;
        }
        TransformTarget::Assembly(id) => {
            let x = doc
                .stage
                .assemblies
                .get_mut(&id)
                .ok_or_else(|| dangling(id))?;
            x.parent = parent;
            x.transform = new_t;
        }
        TransformTarget::Scenery(s) => {
            let x = doc.stage.scenery.get_mut(&s).ok_or_else(|| dangling(s))?;
            x.parent = parent;
            x.transform = new_t;
        }
    }
    // `parent` may be omitted from the JSON when `None`: upsert the whole entity.
    changes.push(Change::Upsert { path: path.clone() });
    let mut restore: SmallVec<[Command; 1]> = smallvec![Command::Stage(StageCommand::SetParent {
        target,
        parent: old_parent,
        keep_world: false,
    })];
    if new_t != old_t {
        let tpath = path.key("transform");
        restore.push(match target {
            TransformTarget::Prop(p) => Command::Stage(StageCommand::SetTransform {
                props: vec![p],
                transforms: vec![old_t],
            }),
            _ => set_cmd(tpath.clone(), view::to_json(&old_t, &tpath)?),
        });
    }
    Ok(restore)
}

/// World-space displacement per prop for an align / distribute mode. `boxes` are world
/// bounding boxes; the first prop is the anchor of the align modes.
/// A world-space bounding box `(min, max)`.
type Bbox = ([f64; 3], [f64; 3]);

fn align_shifts(boxes: &[Bbox], mode: AlignMode) -> Vec<[f64; 3]> {
    let n = boxes.len();
    let mut out = vec![[0.0; 3]; n];
    let Some(anchor) = boxes.first() else {
        return out;
    };
    let centre = |b: &Bbox, k: usize| (b.0[k] + b.1[k]) * 0.5;
    let align = |out: &mut Vec<[f64; 3]>, k: usize, key: &dyn Fn(&Bbox) -> f64| {
        let target = key(anchor);
        for (o, b) in out.iter_mut().zip(boxes) {
            o[k] = target - key(b);
        }
    };
    match mode {
        AlignMode::Left => align(&mut out, 0, &|b| b.0[0]),
        AlignMode::Right => align(&mut out, 0, &|b| b.1[0]),
        AlignMode::Bottom => align(&mut out, 1, &|b| b.0[1]),
        AlignMode::Top => align(&mut out, 1, &|b| b.1[1]),
        AlignMode::Back => align(&mut out, 2, &|b| b.0[2]),
        AlignMode::Front => align(&mut out, 2, &|b| b.1[2]),
        AlignMode::CenterX => align(&mut out, 0, &|b| centre(b, 0)),
        AlignMode::CenterY => align(&mut out, 1, &|b| centre(b, 1)),
        AlignMode::CenterZ => align(&mut out, 2, &|b| centre(b, 2)),
        AlignMode::DistributeX | AlignMode::DistributeY | AlignMode::DistributeZ => {
            let k = match mode {
                AlignMode::DistributeX => 0,
                AlignMode::DistributeY => 1,
                _ => 2,
            };
            if n < 3 {
                return out;
            }
            let mut order: Vec<usize> = (0..n).collect();
            order.sort_by(|&i, &j| centre(&boxes[i], k).total_cmp(&centre(&boxes[j], k)));
            let (Some(&first), Some(&last)) = (order.first(), order.last()) else {
                return out;
            };
            let span = boxes[last].1[k] - boxes[first].0[k];
            let sizes: f64 = order.iter().map(|&i| boxes[i].1[k] - boxes[i].0[k]).sum();
            #[allow(clippy::cast_precision_loss)]
            let gap = (span - sizes) / (n - 1) as f64;
            let mut cursor = boxes[first].1[k] + gap;
            for &i in &order[1..n - 1] {
                out[i][k] = cursor - boxes[i].0[k];
                cursor += boxes[i].1[k] - boxes[i].0[k] + gap;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_left_and_distribute() {
        let b = |x0: f64, x1: f64| ([x0, 0.0, 0.0], [x1, 1.0, 0.0]);
        let s = align_shifts(&[b(1.0, 2.0), b(3.0, 5.0), b(-1.0, 0.0)], AlignMode::Left);
        assert_eq!(
            s.iter().map(|d| d[0]).collect::<Vec<_>>(),
            vec![0.0, -2.0, 2.0]
        );
        // 0..1, 7..8 (middle), 10..12: span 12, sizes 4, gap 4 → middle at 5..6.
        let s = align_shifts(
            &[b(0.0, 1.0), b(7.0, 8.0), b(10.0, 12.0)],
            AlignMode::DistributeX,
        );
        assert_eq!(
            s.iter().map(|d| d[0]).collect::<Vec<_>>(),
            vec![0.0, -2.0, 0.0]
        );
    }

    #[test]
    fn strip_atoms_keeps_shape() {
        let mut e = SelectionExpr::Diff(
            Box::new(SelectionExpr::Or(vec![
                SelectionExpr::Tag("a".into()),
                SelectionExpr::All,
            ])),
            Box::new(SelectionExpr::Tag("a".into())),
        );
        assert!(strip_atoms(&mut e, &|x| matches!(x, SelectionExpr::Tag(_))));
        assert_eq!(
            e,
            SelectionExpr::Diff(
                Box::new(SelectionExpr::Or(vec![
                    SelectionExpr::None,
                    SelectionExpr::All
                ])),
                Box::new(SelectionExpr::None),
            )
        );
    }
}
