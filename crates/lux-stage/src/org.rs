//! Resolution of the stage organisation (03 §6.2–§6.3): group membership (nested groups,
//! first occurrence wins, cycle-safe) and subprop node sets. Shared by buffer tables,
//! selections and the command validators.

use std::collections::HashSet;

use lux_core::id::{GroupId, PropId};

use crate::doc::{EmitterId, GroupMember, Stage, SubPropId, SubPropNodes};
use crate::pixel_table::PixelTable;

/// Maximum group nesting depth followed (deeper members are ignored; L2 reports cycles).
pub const MAX_GROUP_DEPTH: usize = 32;

/// A leaf member of a group after flattening nested groups.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FlatMember {
    /// A whole emitter.
    Emitter(EmitterId),
    /// A subprop.
    SubProp(PropId, SubPropId),
}

/// Leaf members of group `id` in member order (depth-first). A leaf reached twice is used once,
/// at its first occurrence (03 §9.4); a group that contains itself (directly or indirectly) is
/// not expanded again. Missing groups / props contribute nothing.
#[must_use]
pub fn flatten_group(stage: &Stage, id: GroupId) -> Vec<FlatMember> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut path = Vec::new();
    walk(stage, id, &mut path, &mut seen, &mut out);
    out
}

fn walk(
    stage: &Stage,
    id: GroupId,
    path: &mut Vec<GroupId>,
    seen: &mut HashSet<FlatMember>,
    out: &mut Vec<FlatMember>,
) {
    if path.contains(&id) || path.len() >= MAX_GROUP_DEPTH {
        return;
    }
    let Some(g) = stage.groups.get(&id) else {
        return;
    };
    path.push(id);
    for m in &g.members {
        let leaf = match m {
            GroupMember::Emitter { id } => FlatMember::Emitter(*id),
            GroupMember::SubProp { prop, sub } => FlatMember::SubProp(*prop, *sub),
            GroupMember::Group { id } => {
                walk(stage, *id, path, seen, out);
                continue;
            }
        };
        if seen.insert(leaf) {
            out.push(leaf);
        }
    }
    path.pop();
}

/// True if group `id` reaches itself through nested group members.
#[must_use]
pub fn group_has_cycle(stage: &Stage, id: GroupId) -> bool {
    fn reaches(stage: &Stage, from: GroupId, target: GroupId, seen: &mut HashSet<GroupId>) -> bool {
        let Some(g) = stage.groups.get(&from) else {
            return false;
        };
        g.members.iter().any(|m| match m {
            GroupMember::Group { id } => {
                *id == target || (seen.insert(*id) && reaches(stage, *id, target, seen))
            }
            _ => false,
        })
    }
    reaches(stage, id, id, &mut HashSet::new())
}

/// Groups reachable from `id` (including itself), for selection dependencies.
#[must_use]
pub fn groups_under(stage: &Stage, id: GroupId) -> Vec<GroupId> {
    let mut out = vec![id];
    let mut i = 0;
    while let Some(&g) = out.get(i) {
        i += 1;
        if let Some(group) = stage.groups.get(&g) {
            for m in &group.members {
                if let GroupMember::Group { id } = m
                    && !out.contains(id)
                {
                    out.push(*id);
                }
            }
        }
    }
    out
}

/// Wire nodes of subprop `sub` of `prop` in ascending wire order (deduplicated; nodes the
/// emitter does not have are dropped). Strands are taken from the compiled table, strings from
/// the emitter's wire layout.
#[must_use]
pub fn subprop_wire_nodes(
    stage: &Stage,
    table: &PixelTable,
    prop: PropId,
    sub: SubPropId,
) -> Vec<u32> {
    let Some(sp) = stage.subprops.get(&sub).filter(|s| s.prop == prop) else {
        return Vec::new();
    };
    let e = EmitterId::Prop(prop);
    let Some(ei) = table.emitter_index(&e) else {
        return Vec::new();
    };
    let (Some(range), Some(layout)) =
        (table.emitters.get(ei as usize), table.wire.get(ei as usize))
    else {
        return Vec::new();
    };
    let mut nodes: Vec<u32> = match &sp.nodes {
        SubPropNodes::Ranges { nodes } => nodes
            .0
            .iter()
            .flat_map(|r| r.start..r.end.min(range.node_count))
            .collect(),
        SubPropNodes::Strings { strings } => strings
            .iter()
            .filter_map(|s| layout.strings.get(*s as usize))
            .flat_map(|s| s.first_node..s.first_node.saturating_add(s.len).min(range.node_count))
            .collect(),
        SubPropNodes::Strands { strands } => strands
            .iter()
            .filter(|s| **s < range.strand_count)
            .flat_map(|s| strand_pixels(table, range.strand_first + s))
            .filter_map(|px| table.identity.get(px as usize).map(|id| id.wire))
            .collect(),
    };
    nodes.sort_unstable();
    nodes.dedup();
    nodes
}

/// Pixels of global strand `s` in visual order.
#[must_use]
pub fn strand_pixels(table: &PixelTable, s: u32) -> Vec<u32> {
    let Some(st) = table.strands.get(s as usize) else {
        return Vec::new();
    };
    if st.stride == 0 {
        let off = st.list_offset as usize;
        table
            .strand_list
            .get(off..off + st.len as usize)
            .map(<[u32]>::to_vec)
            .unwrap_or_default()
    } else {
        (0..st.len)
            .map(|k| {
                let d = i64::from(k) * i64::from(st.stride);
                u32::try_from(i64::from(st.first) + d).unwrap_or(u32::MAX)
            })
            .collect()
    }
}

/// Pixels of subprop `sub` of `prop` in ascending wire order (hidden nodes have no pixel).
#[must_use]
pub fn subprop_pixels(stage: &Stage, table: &PixelTable, prop: PropId, sub: SubPropId) -> Vec<u32> {
    let e = EmitterId::Prop(prop);
    let Some(layout) = table
        .emitter_index(&e)
        .and_then(|i| table.wire.get(i as usize))
    else {
        return Vec::new();
    };
    subprop_wire_nodes(stage, table, prop, sub)
        .into_iter()
        .filter_map(|w| layout.pixel_of(w))
        .collect()
}

/// Pixels of a flattened member (emitter rows in table order, subprop pixels in wire order).
#[must_use]
pub fn member_pixels(stage: &Stage, table: &PixelTable, m: FlatMember) -> Vec<u32> {
    match m {
        FlatMember::Emitter(e) => table
            .emitter(&e)
            .map(|r| (r.first..r.first + r.len).collect())
            .unwrap_or_default(),
        FlatMember::SubProp(p, s) => subprop_pixels(stage, table, p, s),
    }
}
