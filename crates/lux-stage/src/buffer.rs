//! Buffer tables (03 §9): how each emitter, group and subprop is presented as a 2D integer
//! buffer to topology effects. Built on the Compiler thread; consumed by the graph compiler
//! (buffer-space nodes) and uploaded by M1d as per-target `(x, y)` columns.
//!
//! Semantics (`y` grows upwards, like native buffers):
//!
//! | base | `(u, v)` before rasterising | size |
//! |---|---|---|
//! | `Native` | the model's native cell (03 §5) | native `W × H` |
//! | `Front` | world `(x, y)` (viewer on +z) | rasterised (below) |
//! | `Top` | world `(x, −z)` (viewer above, front of stage at the bottom) | rasterised |
//! | `Side` | world `(−z, y)` (viewer on +x) | rasterised |
//! | `Single` | `x` = wire index (hidden nodes leave gaps), `y = 0` | `node_count × 1` |
//!
//! Rasterising (03 §9.3) uses square cells: `CellSize::Auto` = `max(0.9 · median
//! nearest-neighbour distance, extent / 4096)` (sampled over ≤ 4096 pixels),
//! `Metres { m }` = `m`, `Grid { w, h }` = `extent / w` × `extent / h` (exactly `w × h`).
//! `W = min(⌊extent / cell⌋ + 1, 4096)`; collisions are allowed.
//!
//! Transforms are applied last: `Rotate90` is a quarter turn counter-clockwise
//! (`(x, y) → (H−1−y, x)`, size `H × W`), `Rotate180`, `Rotate270` (clockwise), `FlipH`
//! (mirror `x`), `FlipV` (mirror `y`).
//!
//! Groups (03 §9.4; nested groups flattened, a member reached twice is used once):
//! `Default` = `Front` over the union; `Style { style }` = that style over the union, where
//! `Native` overlays every member's native buffer centred in `max W × max H` and `Single`
//! concatenates members in member order; `HorizontalPerMember` = row per member (first member
//! at `y = 0`), `x` = index within the member; `VerticalPerMember` = column per member, `y` =
//! index within the member. A pixel in two members keeps its first cell.
//!
//! Subprops: `ParentCrop` = the parent emitter's buffer (its effective style) cropped to the
//! subprop's bounding cells; `Line` = `x` = index within the subprop in wire order;
//! `Style { style }` = that style over the subprop's pixels (`Native` behaves as `ParentCrop`
//! of the native buffer, `Single` as `Line`).

use std::collections::{HashMap, HashSet};

use lux_core::id::{GroupId, PropId};

use crate::doc::{
    BufferBase, BufferStyle, BufferTransform, CellSize, EmitterId, GroupBufferStyle, Stage,
    SubPropBuffer, SubPropId,
};
use crate::nn2d;
use crate::org::{FlatMember, flatten_group, member_pixels};
use crate::pixel_table::PixelTable;

/// Largest rasterised buffer side.
pub const MAX_BUFFER_SIDE: u32 = 4096;

/// What a buffer is for.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BufferTarget {
    /// An emitter.
    Emitter(EmitterId),
    /// A group.
    Group(GroupId),
    /// A subprop.
    SubProp(PropId, SubPropId),
}

/// Cache key of a buffer: the target and the effective style.
#[derive(Clone, Debug, PartialEq)]
pub struct BufferKey {
    /// Target.
    pub target: BufferTarget,
    /// Effective style.
    pub style: BufferStyle,
}

/// Per-pixel buffer coordinates of one target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BufferColumns {
    /// Buffer width.
    pub w: u32,
    /// Buffer height.
    pub h: u32,
    /// Member pixels (table indices, ascending).
    pub pixels: Box<[u32]>,
    /// `(x, y)` per member pixel (same order).
    pub xy: Box<[[u32; 2]]>,
}

impl BufferColumns {
    /// Cell of table pixel `px`, if it is in this buffer.
    #[must_use]
    pub fn cell_of(&self, px: u32) -> Option<[u32; 2]> {
        self.pixels
            .binary_search(&px)
            .ok()
            .and_then(|i| self.xy.get(i).copied())
    }
}

/// Per-pixel topology columns derived from buffers (strand position, normalised index).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopoColumns {
    /// Index along the strand, normalised to `[0, 1]`.
    pub strand_t: Box<[f32]>,
    /// Index along the emitter, normalised to `[0, 1]`.
    pub emitter_t: Box<[f32]>,
}

/// All buffers of a compiled stage.
#[derive(Clone, Debug, Default)]
pub struct BufferTables {
    /// Buffers by target (the default set: each target in its own style).
    pub by_target: HashMap<BufferTarget, BufferColumns>,
    /// Topology columns.
    pub topo: TopoColumns,
    /// Extra sets requested by graph programs ([`crate::StageRequests`]), in request order.
    pub requested: Vec<crate::requests::RequestedBuffers>,
}

impl BufferTables {
    /// The compiled answer to `request`, if it was part of the compile's requests.
    #[must_use]
    pub fn requested(
        &self,
        request: &crate::requests::BufferRequest,
    ) -> Option<&crate::requests::RequestedBuffers> {
        self.requested.iter().find(|r| r.request == *request)
    }
}

/// Builds the buffer tables of every emitter, group and subprop of `stage`.
#[must_use]
pub fn build_buffers(stage: &Stage, table: &PixelTable) -> BufferTables {
    let mut by_target = HashMap::new();
    for id in &table.emitter_ids {
        let target = BufferTarget::Emitter(*id);
        let style = effective_style(stage, *id);
        by_target.insert(
            target,
            buffer_for(stage, table, &BufferKey { target, style }),
        );
    }
    for gid in stage.groups.keys() {
        by_target.insert(BufferTarget::Group(*gid), group_buffer(stage, table, *gid));
    }
    for (sid, sp) in &stage.subprops {
        by_target.insert(
            BufferTarget::SubProp(sp.prop, *sid),
            subprop_buffer(stage, table, sp.prop, *sid),
        );
    }
    BufferTables {
        by_target,
        topo: topo_columns(table),
        requested: Vec::new(),
    }
}

/// The emitter's own style (`Prop.buffer_style`, default native).
#[must_use]
pub fn effective_style(stage: &Stage, e: EmitterId) -> BufferStyle {
    match e {
        EmitterId::Prop(p) => stage
            .props
            .get(&p)
            .and_then(|p| p.buffer_style)
            .unwrap_or_default(),
        EmitterId::Fixture(_) => BufferStyle::default(),
    }
}

/// Buffer of `key.target` with `key.style` (style overrides, 02 `buffer_style_override`). For
/// group targets the style is applied as `GroupBufferStyle::Style`; for subprops as
/// `SubPropBuffer::Style`.
#[must_use]
pub fn buffer_for(stage: &Stage, table: &PixelTable, key: &BufferKey) -> BufferColumns {
    match key.target {
        BufferTarget::Emitter(e) => {
            let pixels = member_pixels(stage, table, FlatMember::Emitter(e));
            let (w, h, xy) = styled(table, std::slice::from_ref(&pixels), key.style);
            finish(pixels, w, h, xy)
        }
        BufferTarget::Group(g) => {
            let members = group_member_pixels(stage, table, g);
            let (w, h, xy) = styled(table, &members, key.style);
            finish(members.concat(), w, h, xy)
        }
        BufferTarget::SubProp(p, s) => subprop_styled(
            stage,
            table,
            p,
            s,
            &SubPropBuffer::Style { style: key.style },
        ),
    }
}

/// Member pixel lists of a group; a pixel already used by an earlier member is dropped.
fn group_member_pixels(stage: &Stage, table: &PixelTable, g: GroupId) -> Vec<Vec<u32>> {
    let mut used = HashSet::new();
    flatten_group(stage, g)
        .into_iter()
        .map(|m| {
            member_pixels(stage, table, m)
                .into_iter()
                .filter(|p| used.insert(*p))
                .collect::<Vec<u32>>()
        })
        .filter(|v| !v.is_empty())
        .collect()
}

fn group_buffer(stage: &Stage, table: &PixelTable, g: GroupId) -> BufferColumns {
    let style = stage
        .groups
        .get(&g)
        .map(|g| g.buffer.clone())
        .unwrap_or_default();
    let members = group_member_pixels(stage, table, g);
    let (w, h, xy) = match style {
        GroupBufferStyle::Default => styled(
            table,
            &members,
            BufferStyle {
                base: BufferBase::Front,
                ..BufferStyle::default()
            },
        ),
        GroupBufferStyle::Style { style } => styled(table, &members, style),
        GroupBufferStyle::HorizontalPerMember | GroupBufferStyle::VerticalPerMember => {
            let horizontal = matches!(style, GroupBufferStyle::HorizontalPerMember);
            let long = members.iter().map(Vec::len).max().unwrap_or(0);
            let long = u32::try_from(long).unwrap_or(u32::MAX).max(1);
            let count = u32::try_from(members.len()).unwrap_or(u32::MAX).max(1);
            let mut xy = Vec::new();
            for (m, px) in members.iter().enumerate() {
                let m = u32::try_from(m).unwrap_or(u32::MAX);
                for k in 0..px.len() {
                    let k = u32::try_from(k).unwrap_or(u32::MAX);
                    xy.push(if horizontal { [k, m] } else { [m, k] });
                }
            }
            if horizontal {
                (long, count, xy)
            } else {
                (count, long, xy)
            }
        }
    };
    finish(members.concat(), w, h, xy)
}

fn subprop_buffer(stage: &Stage, table: &PixelTable, p: PropId, s: SubPropId) -> BufferColumns {
    let mode = stage
        .subprops
        .get(&s)
        .map(|sp| sp.buffer.clone())
        .unwrap_or_default();
    subprop_styled(stage, table, p, s, &mode)
}

fn subprop_styled(
    stage: &Stage,
    table: &PixelTable,
    p: PropId,
    s: SubPropId,
    mode: &SubPropBuffer,
) -> BufferColumns {
    let pixels = member_pixels(stage, table, FlatMember::SubProp(p, s));
    let line = |pixels: Vec<u32>| {
        let n = u32::try_from(pixels.len()).unwrap_or(u32::MAX);
        let xy = (0..n).map(|k| [k, 0]).collect();
        finish(pixels, n.max(1), 1, xy)
    };
    let crop = |parent: BufferStyle, transform: BufferTransform| {
        let e = EmitterId::Prop(p);
        let parent_px = member_pixels(stage, table, FlatMember::Emitter(e));
        let (_, _, pxy) = styled(
            table,
            std::slice::from_ref(&parent_px),
            BufferStyle {
                transform: BufferTransform::None,
                ..parent
            },
        );
        let cell: HashMap<u32, [u32; 2]> = parent_px.into_iter().zip(pxy).collect();
        let xy: Vec<[u32; 2]> = pixels
            .iter()
            .map(|px| cell.get(px).copied().unwrap_or([0, 0]))
            .collect();
        let (w, h, xy) = crop_to(xy);
        let (w, h, xy) = transform_cells(w, h, xy, transform);
        finish(pixels.clone(), w, h, xy)
    };
    match mode {
        SubPropBuffer::Line => line(pixels),
        SubPropBuffer::ParentCrop => {
            let parent = effective_style(stage, EmitterId::Prop(p));
            crop(parent, parent.transform)
        }
        SubPropBuffer::Style { style } => match style.base {
            BufferBase::Native => crop(
                BufferStyle {
                    base: BufferBase::Native,
                    ..*style
                },
                style.transform,
            ),
            BufferBase::Single => {
                let c = line(pixels);
                let (w, h, xy) = transform_cells(c.w, c.h, c.xy.into_vec(), style.transform);
                // `line` already sorted by pixel; keep that order.
                BufferColumns {
                    w,
                    h,
                    pixels: c.pixels,
                    xy: xy.into(),
                }
            }
            _ => {
                let (w, h, xy) = styled(table, std::slice::from_ref(&pixels), *style);
                finish(pixels, w, h, xy)
            }
        },
    }
}

/// Cells of `members` (concatenated in order) under `style`.
fn styled(
    table: &PixelTable,
    members: &[Vec<u32>],
    style: BufferStyle,
) -> (u32, u32, Vec<[u32; 2]>) {
    let all: Vec<u32> = members.concat();
    let (w, h, xy) = match style.base {
        BufferBase::Native => native_overlay(table, members),
        BufferBase::Single => {
            if members.len() == 1 {
                // One emitter (or subprop): x = wire index.
                let xs: Vec<u32> = all
                    .iter()
                    .map(|p| table.identity.get(*p as usize).map_or(0, |id| id.wire))
                    .collect();
                let w = all
                    .first()
                    .and_then(|p| table.identity.get(*p as usize))
                    .and_then(|id| table.emitters.get(id.emitter as usize))
                    .map_or(1, |r| r.node_count.max(1));
                let w = w.max(xs.iter().max().map_or(1, |m| m + 1));
                (w, 1, xs.into_iter().map(|x| [x, 0]).collect())
            } else {
                let n = u32::try_from(all.len()).unwrap_or(u32::MAX);
                (n.max(1), 1, (0..n).map(|k| [k, 0]).collect())
            }
        }
        BufferBase::Front | BufferBase::Top | BufferBase::Side => {
            let uv: Vec<[f32; 2]> = all
                .iter()
                .map(|p| {
                    let q = table.position(*p).unwrap_or([0.0; 3]);
                    match style.base {
                        BufferBase::Top => [q[0], -q[2]],
                        BufferBase::Side => [-q[2], q[1]],
                        _ => [q[0], q[1]],
                    }
                })
                .collect();
            rasterize(&uv, style.cell)
        }
    };
    transform_cells(w, h, xy, style.transform)
}

/// Every member's native buffer centred in `max W × max H`.
fn native_overlay(table: &PixelTable, members: &[Vec<u32>]) -> (u32, u32, Vec<[u32; 2]>) {
    let size_of = |px: u32| {
        table
            .identity
            .get(px as usize)
            .and_then(|id| table.emitters.get(id.emitter as usize))
            .map_or([1, 1], |r| [r.native_w.max(1), r.native_h.max(1)])
    };
    let mut w = 1;
    let mut h = 1;
    for &p in members.iter().flatten() {
        let s = size_of(p);
        w = w.max(s[0]);
        h = h.max(s[1]);
    }
    let xy = members
        .iter()
        .flatten()
        .map(|&p| {
            let s = size_of(p);
            let c = table.native_xy.get(p as usize).copied().unwrap_or([0, 0]);
            [
                (c[0] + (w - s[0]) / 2).min(w - 1),
                (c[1] + (h - s[1]) / 2).min(h - 1),
            ]
        })
        .collect();
    (w, h, xy)
}

/// Rasterises planar points with square (or grid) cells (03 §9.3).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub(crate) fn rasterize(uv: &[[f32; 2]], cell: CellSize) -> (u32, u32, Vec<[u32; 2]>) {
    if uv.is_empty() {
        return (1, 1, Vec::new());
    }
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in uv {
        for a in 0..2 {
            let c = f64::from(p[a]);
            if c.is_finite() {
                lo[a] = lo[a].min(c);
                hi[a] = hi[a].max(c);
            }
        }
    }
    if !lo[0].is_finite() || !lo[1].is_finite() {
        return (1, 1, vec![[0, 0]; uv.len()]);
    }
    let ext = [hi[0] - lo[0], hi[1] - lo[1]];
    let span = ext[0].max(ext[1]);
    let max_side = f64::from(MAX_BUFFER_SIDE);
    let auto = || {
        nn2d::median_nn(uv, false, 4096)
            .map_or(span.max(1e-9), |d| {
                (f64::from(d) * 0.9).max(span / max_side)
            })
            .max(1e-9)
    };
    let (cu, cv, fixed) = match cell {
        CellSize::Grid { w, h } if w > 0 && h > 0 => {
            let w = w.min(MAX_BUFFER_SIDE);
            let h = h.min(MAX_BUFFER_SIDE);
            let cu = if ext[0] > 0.0 {
                ext[0] / f64::from(w)
            } else {
                1.0
            };
            let cv = if ext[1] > 0.0 {
                ext[1] / f64::from(h)
            } else {
                1.0
            };
            (cu, cv, Some([w, h]))
        }
        CellSize::Metres { m } if m.is_finite() && m > 0.0 => {
            let c = f64::from(m).max(span / max_side);
            (c, c, None)
        }
        _ => {
            let c = auto();
            (c, c, None)
        }
    };
    let [w, h] = fixed.unwrap_or_else(|| {
        [
            ((ext[0] / cu).floor() as u32)
                .saturating_add(1)
                .min(MAX_BUFFER_SIDE),
            ((ext[1] / cv).floor() as u32)
                .saturating_add(1)
                .min(MAX_BUFFER_SIDE),
        ]
    });
    let xy = uv
        .iter()
        .map(|p| {
            let x = (f64::from(p[0]) - lo[0]) / cu;
            let y = (f64::from(p[1]) - lo[1]) / cv;
            let cx = if x.is_finite() {
                x.floor().max(0.0) as u32
            } else {
                0
            };
            let cy = if y.is_finite() {
                y.floor().max(0.0) as u32
            } else {
                0
            };
            [cx.min(w - 1), cy.min(h - 1)]
        })
        .collect();
    (w, h, xy)
}

/// Applies a buffer transform to cells of a `w × h` buffer.
#[must_use]
pub fn transform_cells(
    w: u32,
    h: u32,
    xy: Vec<[u32; 2]>,
    t: BufferTransform,
) -> (u32, u32, Vec<[u32; 2]>) {
    let (w, h) = (w.max(1), h.max(1));
    let map = |f: &dyn Fn([u32; 2]) -> [u32; 2]| xy.iter().map(|c| f(*c)).collect::<Vec<_>>();
    let cl = |c: [u32; 2]| [c[0].min(w - 1), c[1].min(h - 1)];
    match t {
        BufferTransform::None => (w, h, xy),
        BufferTransform::Rotate90 => (
            h,
            w,
            map(&|c| {
                let c = cl(c);
                [h - 1 - c[1], c[0]]
            }),
        ),
        BufferTransform::Rotate180 => (
            w,
            h,
            map(&|c| {
                let c = cl(c);
                [w - 1 - c[0], h - 1 - c[1]]
            }),
        ),
        BufferTransform::Rotate270 => (
            h,
            w,
            map(&|c| {
                let c = cl(c);
                [c[1], w - 1 - c[0]]
            }),
        ),
        BufferTransform::FlipH => (
            w,
            h,
            map(&|c| {
                let c = cl(c);
                [w - 1 - c[0], c[1]]
            }),
        ),
        BufferTransform::FlipV => (
            w,
            h,
            map(&|c| {
                let c = cl(c);
                [c[0], h - 1 - c[1]]
            }),
        ),
    }
}

/// Shifts cells so the minimum is `(0, 0)`; returns the bounding size.
fn crop_to(xy: Vec<[u32; 2]>) -> (u32, u32, Vec<[u32; 2]>) {
    if xy.is_empty() {
        return (1, 1, xy);
    }
    let min = [0, 1].map(|a| xy.iter().map(|c| c[a]).min().unwrap_or(0));
    let max = [0, 1].map(|a| xy.iter().map(|c| c[a]).max().unwrap_or(0));
    let out = xy.iter().map(|c| [c[0] - min[0], c[1] - min[1]]).collect();
    (max[0] - min[0] + 1, max[1] - min[1] + 1, out)
}

/// Sorts `(pixel, cell)` by pixel (first occurrence of a pixel wins).
fn finish(pixels: Vec<u32>, w: u32, h: u32, xy: Vec<[u32; 2]>) -> BufferColumns {
    let mut pairs: Vec<(u32, [u32; 2])> = pixels.into_iter().zip(xy).collect();
    pairs.sort_by_key(|p| p.0); // stable: first occurrence first
    pairs.dedup_by_key(|p| p.0);
    let (pixels, xy): (Vec<u32>, Vec<[u32; 2]>) = pairs.into_iter().unzip();
    BufferColumns {
        w: w.max(1),
        h: h.max(1),
        pixels: pixels.into(),
        xy: xy.into(),
    }
}

/// Normalised strand / emitter positions per pixel (`len` long).
#[must_use]
pub fn topo_columns(table: &PixelTable) -> TopoColumns {
    let n = table.len as usize;
    let mut strand_t = vec![0.0f32; n];
    let mut emitter_t = vec![0.0f32; n];
    for i in 0..n {
        let Some(t) = table.topo.get(i) else { continue };
        if let Some(s) = table.strands.get(t[2] as usize)
            && s.len > 1
        {
            #[allow(clippy::cast_precision_loss)]
            {
                strand_t[i] = t[3] as f32 / (s.len - 1) as f32;
            }
        }
        if let Some(e) = table.emitters.get(t[0] as usize)
            && e.node_count > 1
        {
            #[allow(clippy::cast_precision_loss)]
            {
                emitter_t[i] = t[1] as f32 / (e.node_count - 1) as f32;
            }
        }
    }
    TopoColumns {
        strand_t: strand_t.into(),
        emitter_t: emitter_t.into(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use lux_core::id::GroupId;
    use smallvec::smallvec;

    use super::*;
    use crate::StageCompiler;
    use crate::doc::{Group, GroupMember, NodeRangeSet, SubProp, SubPropNodes};
    use crate::test_util::{line, matrix, pid};

    /// A 3 × 2 matrix (pixels 0..6) and a 4-node line 1 m long (pixels 6..10).
    fn stage() -> Stage {
        crate::test_util::stage(vec![matrix(1, "M", 2, 3, 1), line(2, "L", 4, 1, &[])])
    }

    fn compile(s: &Stage) -> std::sync::Arc<crate::CompiledStage> {
        StageCompiler::new().compile(s)
    }

    fn cells(c: &BufferColumns) -> Vec<[u32; 2]> {
        c.xy.to_vec()
    }

    #[test]
    fn transforms_golden() {
        // 3 × 2 buffer: (0,0) (2,0) (0,1).
        let xy = vec![[0, 0], [2, 0], [0, 1]];
        let t = |t| transform_cells(3, 2, xy.clone(), t);
        assert_eq!(t(BufferTransform::None), (3, 2, xy.clone()));
        assert_eq!(
            t(BufferTransform::Rotate90),
            (2, 3, vec![[1, 0], [1, 2], [0, 0]])
        );
        assert_eq!(
            t(BufferTransform::Rotate180),
            (3, 2, vec![[2, 1], [0, 1], [2, 0]])
        );
        assert_eq!(
            t(BufferTransform::Rotate270),
            (2, 3, vec![[0, 2], [0, 0], [1, 2]])
        );
        assert_eq!(
            t(BufferTransform::FlipH),
            (3, 2, vec![[2, 0], [0, 0], [2, 1]])
        );
        assert_eq!(
            t(BufferTransform::FlipV),
            (3, 2, vec![[0, 1], [2, 1], [0, 0]])
        );
    }

    #[test]
    fn rasterize_goldens() {
        let pts = [[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [0.0, 1.0]];
        // Auto: median NN 1 → cell 0.9 → W = ⌊2/0.9⌋+1 = 3, H = 2.
        assert_eq!(
            rasterize(&pts, CellSize::Auto),
            (3, 2, vec![[0, 0], [1, 0], [2, 0], [0, 1]])
        );
        assert_eq!(
            rasterize(&pts, CellSize::Metres { m: 2.0 }),
            (2, 1, vec![[0, 0], [0, 0], [1, 0], [0, 0]])
        );
        assert_eq!(
            rasterize(&pts, CellSize::Grid { w: 4, h: 4 }),
            (4, 4, vec![[0, 0], [2, 0], [3, 0], [0, 3]])
        );
        assert_eq!(
            rasterize(&[[5.0, 5.0]], CellSize::Auto),
            (1, 1, vec![[0, 0]])
        );
    }

    #[test]
    fn emitter_bases_golden() {
        let mut s = stage();
        let c = compile(&s);
        let b = build_buffers(&s, c.table());
        let m = &b.by_target[&BufferTarget::Emitter(EmitterId::Prop(pid(1)))];
        assert_eq!((m.w, m.h), (3, 2));
        let expect: Vec<[u32; 2]> = (0..6).map(|i| c.table().native_xy[i]).collect();
        assert_eq!(cells(m), expect);
        let l = &b.by_target[&BufferTarget::Emitter(EmitterId::Prop(pid(2)))];
        assert_eq!((l.w, l.h), (4, 1));
        assert_eq!(cells(l), vec![[0, 0], [1, 0], [2, 0], [3, 0]]);

        // Front of the line: one row, four cells; Single: wire index; Top: one row too.
        for (base, w, h) in [
            (BufferBase::Front, 4, 1),
            (BufferBase::Single, 4, 1),
            (BufferBase::Top, 4, 1),
            (BufferBase::Side, 1, 1),
        ] {
            s.props.get_mut(&pid(2)).unwrap().buffer_style = Some(BufferStyle {
                base,
                ..BufferStyle::default()
            });
            let b = build_buffers(&s, c.table());
            let l = &b.by_target[&BufferTarget::Emitter(EmitterId::Prop(pid(2)))];
            assert_eq!((l.w, l.h), (w, h), "{base:?}");
        }
        // Rotated single line: a column.
        s.props.get_mut(&pid(2)).unwrap().buffer_style = Some(BufferStyle {
            base: BufferBase::Single,
            transform: BufferTransform::Rotate90,
            ..BufferStyle::default()
        });
        let b = build_buffers(&s, c.table());
        let l = &b.by_target[&BufferTarget::Emitter(EmitterId::Prop(pid(2)))];
        assert_eq!((l.w, l.h), (1, 4));
        assert_eq!(cells(l), vec![[0, 0], [0, 1], [0, 2], [0, 3]]);
    }

    #[test]
    fn group_styles_golden() {
        let mut s = stage();
        let g = GroupId::from_u128(10);
        let inner = GroupId::from_u128(11);
        s.groups.insert(
            inner,
            Group {
                id: inner,
                name: "inner".into(),
                members: vec![
                    GroupMember::Emitter {
                        id: EmitterId::Prop(pid(1)),
                    },
                    GroupMember::Group { id: g }, // cycle: ignored
                ],
                buffer: GroupBufferStyle::Default,
                tags: smallvec![],
            },
        );
        s.groups.insert(
            g,
            Group {
                id: g,
                name: "g".into(),
                members: vec![
                    GroupMember::Emitter {
                        id: EmitterId::Prop(pid(2)),
                    },
                    GroupMember::Group { id: inner },
                    GroupMember::Emitter {
                        id: EmitterId::Prop(pid(2)),
                    },
                ],
                buffer: GroupBufferStyle::HorizontalPerMember,
                tags: smallvec![],
            },
        );
        let c = compile(&s);
        let b = build_buffers(&s, c.table());
        let gb = &b.by_target[&BufferTarget::Group(g)];
        // Members: L (4 px) then M (6 px); the matrix owns the first table rows.
        assert_eq!((gb.w, gb.h), (6, 2));
        assert_eq!(gb.pixels.len(), 10);
        assert_eq!(gb.cell_of(0), Some([0, 1]));
        assert_eq!(gb.cell_of(6), Some([0, 0]));
        assert_eq!(gb.cell_of(9), Some([3, 0]));

        s.groups.get_mut(&g).unwrap().buffer = GroupBufferStyle::VerticalPerMember;
        let gb = &build_buffers(&s, c.table()).by_target[&BufferTarget::Group(g)];
        assert_eq!((gb.w, gb.h), (2, 6));
        assert_eq!(gb.cell_of(9), Some([0, 3]));

        s.groups.get_mut(&g).unwrap().buffer = GroupBufferStyle::Style {
            style: BufferStyle {
                base: BufferBase::Single,
                ..BufferStyle::default()
            },
        };
        let gb = &build_buffers(&s, c.table()).by_target[&BufferTarget::Group(g)];
        assert_eq!((gb.w, gb.h), (10, 1));
        assert_eq!(gb.cell_of(6), Some([0, 0]));
        assert_eq!(gb.cell_of(0), Some([4, 0]));

        s.groups.get_mut(&g).unwrap().buffer = GroupBufferStyle::Style {
            style: BufferStyle::default(),
        };
        let gb = &build_buffers(&s, c.table()).by_target[&BufferTarget::Group(g)];
        // Native overlay: max(3, 4) × max(2, 1); the line is centred vertically (offset 0).
        assert_eq!((gb.w, gb.h), (4, 2));
        assert_eq!(gb.cell_of(9), Some([3, 0]));
    }

    #[test]
    fn subprop_styles_golden() {
        let mut s = stage();
        let sid = SubPropId::from_u128(20);
        s.subprops.insert(
            sid,
            SubProp {
                id: sid,
                prop: pid(2),
                name: "tail".into(),
                nodes: SubPropNodes::Ranges {
                    nodes: NodeRangeSet(smallvec![2..4]),
                },
                buffer: SubPropBuffer::ParentCrop,
            },
        );
        let c = compile(&s);
        let b = build_buffers(&s, c.table());
        let sb = &b.by_target[&BufferTarget::SubProp(pid(2), sid)];
        assert_eq!(&*sb.pixels, &[8, 9]);
        assert_eq!((sb.w, sb.h), (2, 1));
        assert_eq!(cells(sb), vec![[0, 0], [1, 0]]);
        s.subprops.get_mut(&sid).unwrap().buffer = SubPropBuffer::Style {
            style: BufferStyle {
                base: BufferBase::Single,
                transform: BufferTransform::FlipH,
                ..BufferStyle::default()
            },
        };
        let sb = &build_buffers(&s, c.table()).by_target[&BufferTarget::SubProp(pid(2), sid)];
        assert_eq!(cells(sb), vec![[1, 0], [0, 0]]);
    }

    #[test]
    fn topo_columns_normalise() {
        let s = stage();
        let c = compile(&s);
        let t = topo_columns(c.table());
        assert_eq!(t.emitter_t[6], 0.0);
        assert_eq!(t.emitter_t[9], 1.0);
        assert!(t.strand_t.iter().all(|v| (0.0..=1.0).contains(v)));
    }
}
