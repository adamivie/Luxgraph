//! Compiled canvases (03 §10): slots, resolved members, bounds, resolution and the
//! precomputed per-pixel uv column. The projection math and WGSL seam are in
//! [`crate::canvas_wgsl`].
//!
//! Compile steps per canvas (slot order = `Stage.canvas_order`, then the remaining canvases in
//! id order):
//!
//! 1. **Members**: `Canvas.members` resolved against the table (ascending pixels).
//! 2. **Raw projection** `(s, t, valid)` of every member with [`raw_cpu`] (`Custom`: the native
//!    buffer cell centre `((x + ½)/W, (y + ½)/H)` or the explicit uv list in member order).
//! 3. **Bounds**: `Fixed { min, max }` as given; `Fit { margin }` = the valid members' raw
//!    extent grown by `margin × extent` on each side. The periodic `s` of cylindrical,
//!    spherical and polar projections is always `[0, 1]`; `Custom` is always `[0, 1]²`.
//!    Extents below 1 cm grow to 1 cm around their centre (`S0602`, info).
//! 4. **Resolution**: `Fixed { w, h }`, or `Auto { max }` = `clamp(⌈2 · extent / spacing⌉, 8,
//!    max)` per axis, where `spacing` is the median nearest-neighbour distance of the members
//!    in raw space (oversample 2, 03 §10.2). **Hysteresis** (03 L10/Q9): when the previous
//!    compile had the same canvas definition (members, projection, bounds, resolution and
//!    aspect; see [`CanvasHistory`]), its adopted size is kept unless the fresh size differs
//!    from it by more than [`AUTO_HYSTERESIS`] (25 %) on an axis. Any edit of the definition,
//!    including `FitCanvasToMembers` (which freezes the bounds), adopts the fresh size.
//! 5. **Aspect**: `Fit` grows the shorter bounds axis so `extent_s / extent_t = w / h`
//!    (letterbox); `Fill` shrinks the longer one (crop: some members fall outside `[0, 1]` and
//!    follow `edge`); `Stretch` leaves the bounds alone. Periodic axes are never changed.
//! 6. **uv** = [`project_cpu`] with the final bounds; invalid projections (behind a
//!    perspective eye) are `NaN` and counted in `S0601` (info).
//! 7. **Footprint** (uv units): `Knn` = median distance to the 4 nearest members in uv
//!    (wrap-aware for periodic `u`), clamped to `[1 / max(w, h), 0.25]`; `Fixed { r }` = `r`.
//!
//! Projection errors (degenerate basis, unsupported mapping) keep the slot with every uv `NaN`
//! and report `S0603` (error), so slot numbers never depend on parameter validity.

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::CanvasId;

use crate::canvas_wgsl::{CanvasParams, CanvasSamplingDesc, ProjKind, project_cpu, raw_cpu};
use crate::doc::{
    AspectPolicy, Canvas, CanvasBounds, CanvasProjection, CanvasResolution, CustomUvSource,
    EmitterId, FootprintMode, ProjFilter, Stage,
};
use crate::geometry::PropGeometry;
use crate::nn2d;
use crate::pixel_table::PixelTable;
use crate::selection::resolve;

/// A canvas' texture-array slot.
pub type CanvasSlot = u32;

/// Generated geometry of the compiled emitters (wire order), for `MeshUv` canvases.
pub type GeometryMap = HashMap<EmitterId, Arc<PropGeometry>>;

/// Smallest canvas extent in raw units (1 cm for metric projections).
pub const MIN_EXTENT: f32 = 0.01;
/// Largest canvas texture side.
pub const MAX_CANVAS_SIDE: u32 = 16_384;
/// Auto-resolution oversampling (03 §10.2).
pub const OVERSAMPLE: f32 = 2.0;
/// Neighbours of the kNN footprint (03 §10.4).
pub const FOOTPRINT_K: usize = 4;
/// Relative change of the fresh Auto size, per axis, above which it replaces the adopted one
/// (03 L10, Q9).
pub const AUTO_HYSTERESIS: f32 = 0.25;

/// Compiled data of one canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasSlotData {
    /// Canvas id.
    pub id: CanvasId,
    /// Sampling description (params, size, filter, WGSL).
    pub sampling: CanvasSamplingDesc,
    /// Member pixels (ascending table indices).
    pub pixels: Box<[u32]>,
    /// uv per member pixel; `NaN` for invalid projections (sampled as transparent).
    pub uv: Box<[[f32; 2]]>,
    /// Footprint radius per member pixel in uv units (area filter).
    pub footprint: Box<[f32]>,
    /// Projection-space bounds `[min, max]` after step 3 (before the periodic override,
    /// degenerate widening and aspect): what `FitCanvasToMembers` freezes into
    /// `CanvasBounds::Fixed` so the compiled canvas does not change.
    pub fit_bounds: [[f32; 2]; 2],
    /// Stable hash of the definition fields that shape the texture (members, projection,
    /// bounds, resolution, aspect): the hysteresis key of [`CanvasHistory`].
    pub def_hash: u64,
    /// For `Auto` resolution: the size computed from this compile's members alone. The
    /// adopted size (`sampling.size`) equals it, or is within [`AUTO_HYSTERESIS`] of it.
    pub auto_fresh: Option<[u32; 2]>,
}

/// All canvases of a compiled stage, in slot order (`Stage.canvas_order`, then id order).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasTables {
    /// Slots.
    pub slots: Vec<CanvasSlotData>,
}

/// The state a compile carries into the next one: the adopted Auto resolution per canvas and
/// the definition it was adopted for (03 L10). It is the *only* history the canvas compile
/// reads, so `compile(stage, history)` is a pure function: an incremental compile equals a
/// fresh full compile given the same history (the stage's incremental proptest).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CanvasHistory {
    entries: Vec<(CanvasId, u64, [u32; 2])>,
}

impl CanvasHistory {
    /// No history (a first compile adopts every fresh size).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// The adopted Auto size of `id` if it was adopted for the definition `def_hash`.
    #[must_use]
    pub fn adopted(&self, id: CanvasId, def_hash: u64) -> Option<[u32; 2]> {
        self.entries
            .iter()
            .find(|(c, h, _)| *c == id && *h == def_hash)
            .map(|(_, _, size)| *size)
    }

    /// Number of remembered canvases.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if nothing is remembered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Size adopted by the hysteresis rule: `previous` unless `fresh` differs from it by more than
/// [`AUTO_HYSTERESIS`] on an axis.
#[must_use]
pub fn adopt_auto_size(previous: Option<[u32; 2]>, fresh: [u32; 2]) -> [u32; 2] {
    let Some(prev) = previous else {
        return fresh;
    };
    #[allow(clippy::cast_precision_loss)] // texture sides ≤ 16 384
    let far = |p: u32, f: u32| (f as f32 - p as f32).abs() > AUTO_HYSTERESIS * p as f32;
    if far(prev[0], fresh[0]) || far(prev[1], fresh[1]) {
        fresh
    } else {
        prev
    }
}

/// Stable hash of the fields of `c` that decide its texture: members, projection, bounds,
/// resolution and aspect (not the name, filter, footprint or edge).
#[must_use]
pub fn canvas_def_hash(c: &Canvas) -> u64 {
    let bytes = serde_json::to_vec(&(
        &c.members,
        &c.projection,
        &c.bounds,
        &c.resolution,
        &c.aspect,
    ))
    .unwrap_or_default();
    let mut h = crate::hash::StableHasher::new();
    h.bytes(&bytes);
    h.finish()
}

impl CanvasTables {
    /// The hysteresis state for the next compile.
    #[must_use]
    pub fn history(&self) -> CanvasHistory {
        CanvasHistory {
            entries: self
                .slots
                .iter()
                .filter(|s| s.auto_fresh.is_some())
                .map(|s| (s.id, s.def_hash, s.sampling.size))
                .collect(),
        }
    }

    /// Slot of a canvas.
    #[must_use]
    pub fn slot_of(&self, id: CanvasId) -> Option<CanvasSlot> {
        self.slots
            .iter()
            .position(|s| s.id == id)
            .and_then(|i| u32::try_from(i).ok())
    }
}

/// Canvas ids in slot order: `canvas_order` (existing, first occurrence), then the rest by id.
#[must_use]
pub fn slot_order(stage: &Stage) -> Vec<CanvasId> {
    let mut out: Vec<CanvasId> = Vec::with_capacity(stage.canvases.len());
    for id in &stage.canvas_order {
        if stage.canvases.contains_key(id) && !out.contains(id) {
            out.push(*id);
        }
    }
    for id in stage.canvases.keys() {
        if !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// Compiles every canvas. Geometry-only edits re-run this (uv and `Fit` bounds change) but
/// never change slot assignment or member sets. `history` is the previous compile's
/// [`CanvasTables::history`] (Auto resolution hysteresis); [`CanvasHistory::new`] adopts every
/// fresh size.
#[must_use]
pub fn compile_canvases(
    stage: &Stage,
    table: &PixelTable,
    history: &CanvasHistory,
    geometry: &GeometryMap,
    diags: &mut Vec<Diagnostic>,
) -> CanvasTables {
    let filter_default = stage.settings.default_projection_filter;
    let slots = slot_order(stage)
        .into_iter()
        .enumerate()
        .filter_map(|(slot, id)| {
            let c = stage.canvases.get(&id)?;
            let slot = u32::try_from(slot).ok()?;
            Some(compile_one(
                stage,
                table,
                c,
                slot,
                filter_default,
                history,
                geometry,
                diags,
            ))
        })
        .collect();
    CanvasTables { slots }
}

fn periodic(kind: ProjKind) -> bool {
    matches!(
        kind,
        ProjKind::Cylindrical | ProjKind::SphericalEquirect | ProjKind::Polar
    )
}

#[allow(clippy::too_many_lines)]
fn compile_one(
    stage: &Stage,
    table: &PixelTable,
    c: &Canvas,
    slot: u32,
    filter_default: ProjFilter,
    history: &CanvasHistory,
    geometry: &GeometryMap,
    diags: &mut Vec<Diagnostic>,
) -> CanvasSlotData {
    let target = format!("/stage/canvases/{}", c.id);
    let def_hash = canvas_def_hash(c);
    let members = resolve(&c.members, stage, table);
    let pixels: Vec<u32> = members
        .iter_ranges()
        .flat_map(|r| r.start..r.start + r.len)
        .collect();
    let filter = c.filter.unwrap_or(filter_default);
    let base = match CanvasParams::new(&c.projection, [0.0; 2], [1.0; 2]) {
        Ok(p) => p,
        Err(e) => {
            diags.push(
                Diagnostic::error(
                    "S0603",
                    format!("canvas {:?}: {e}; it samples nothing", c.name),
                )
                .with_target(target),
            );
            let fallback = CanvasParams::new(&CanvasProjection::default(), [0.0; 2], [1.0; 2])
                .unwrap_or(CanvasParams {
                    m: [[0.0; 4]; 4],
                    a: [0.0; 4],
                    b: [0.0; 4],
                    bounds: [0.0, 0.0, 1.0, 1.0],
                });
            let n = pixels.len();
            return CanvasSlotData {
                id: c.id,
                sampling: CanvasSamplingDesc::new(
                    slot,
                    fallback,
                    [1, 1],
                    filter,
                    c.footprint,
                    c.edge,
                ),
                pixels: pixels.into(),
                uv: vec![[f32::NAN; 2]; n].into(),
                footprint: vec![0.0; n].into(),
                fit_bounds: [[0.0; 2], [1.0; 2]],
                def_hash,
                auto_fresh: None,
            };
        }
    };
    let kind = base.kind();

    // 2. Raw projection.
    let raw: Vec<Option<[f32; 2]>> = match &c.projection {
        CanvasProjection::Custom { source } => custom_raw(table, &pixels, source, geometry),
        _ => pixels
            .iter()
            .map(|&px| {
                let p = table.position(px)?;
                let [s, t, ok] = raw_cpu(&base, p);
                (ok > 0.5 && s.is_finite() && t.is_finite()).then_some([s, t])
            })
            .collect(),
    };

    // 3. Bounds.
    let (mut min, mut max) = match (c.bounds, kind) {
        (_, ProjKind::Custom) => ([0.0, 0.0], [1.0, 1.0]),
        (CanvasBounds::Fixed { min, max }, _) => (min, max),
        (CanvasBounds::Fit { margin }, _) => {
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            for p in raw.iter().flatten() {
                for a in 0..2 {
                    lo[a] = lo[a].min(p[a]);
                    hi[a] = hi[a].max(p[a]);
                }
            }
            if !lo[0].is_finite() {
                lo = [0.0; 2];
                hi = [1.0; 2];
            }
            let margin = if margin.is_finite() {
                margin.max(0.0)
            } else {
                0.0
            };
            for a in 0..2 {
                let grow = (hi[a] - lo[a]) * margin;
                lo[a] -= grow;
                hi[a] += grow;
            }
            (lo, hi)
        }
    };
    let fit_bounds = [min, max];
    if periodic(kind) {
        min[0] = 0.0;
        max[0] = 1.0;
    }
    let mut degenerate = false;
    for a in 0..2 {
        let extent = max[a] - min[a];
        if extent.is_nan() || extent < MIN_EXTENT {
            let mid = if (min[a] + max[a]).is_finite() {
                (min[a] + max[a]) * 0.5
            } else {
                0.0
            };
            min[a] = mid - MIN_EXTENT * 0.5;
            max[a] = mid + MIN_EXTENT * 0.5;
            degenerate = true;
        }
    }
    if degenerate && kind != ProjKind::Custom && !pixels.is_empty() {
        diags.push(
            Diagnostic::info(
                "S0602",
                format!(
                    "canvas {:?}: members span less than 1 cm on an axis; the bounds were widened",
                    c.name
                ),
            )
            .with_target(target.clone()),
        );
    }

    // 4. Resolution.
    let ext = [max[0] - min[0], max[1] - min[1]];
    let mut auto_fresh = None;
    let size = match c.resolution {
        CanvasResolution::Fixed { w, h } => {
            [w.clamp(1, MAX_CANVAS_SIDE), h.clamp(1, MAX_CANVAS_SIDE)]
        }
        CanvasResolution::Auto { max: cap } => {
            let cap = cap.clamp(8, MAX_CANVAS_SIDE);
            let pts: Vec<[f32; 2]> = raw.iter().flatten().copied().collect();
            let spacing = nn2d::median_nn(&pts, periodic(kind), 4096);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let side = |e: f32| match spacing {
                Some(d) if d > 0.0 => ((e / d * OVERSAMPLE).ceil() as u32).clamp(8, cap),
                _ => 8,
            };
            let fresh = [side(ext[0]), side(ext[1])];
            auto_fresh = Some(fresh);
            adopt_auto_size(history.adopted(c.id, def_hash), fresh)
        }
    };

    // 5. Aspect.
    if kind != ProjKind::Custom && !periodic(kind) {
        #[allow(clippy::cast_precision_loss)]
        let want = size[0] as f32 / size[1] as f32;
        let have = ext[0] / ext[1];
        let grow_s = match c.aspect {
            AspectPolicy::Stretch => None,
            AspectPolicy::Fit => Some(have < want),
            AspectPolicy::Fill => Some(have > want),
        };
        match grow_s {
            Some(true) => {
                let mid = (min[0] + max[0]) * 0.5;
                let half = ext[1] * want * 0.5;
                min[0] = mid - half;
                max[0] = mid + half;
            }
            Some(false) => {
                let mid = (min[1] + max[1]) * 0.5;
                let half = ext[0] / want * 0.5;
                min[1] = mid - half;
                max[1] = mid + half;
            }
            None => {}
        }
    }

    // 6. uv.
    let params = CanvasParams::new(&c.projection, min, max).unwrap_or(base);
    let uv: Vec<[f32; 2]> = match &c.projection {
        CanvasProjection::Custom { .. } => raw.iter().map(|p| p.unwrap_or([f32::NAN; 2])).collect(),
        _ => pixels
            .iter()
            .zip(&raw)
            .map(|(&px, r)| match (r, table.position(px)) {
                (Some(_), Some(p)) => {
                    let [u, v, ok] = project_cpu(&params, p);
                    if ok > 0.5 { [u, v] } else { [f32::NAN; 2] }
                }
                _ => [f32::NAN; 2],
            })
            .collect(),
    };
    let invalid = uv.iter().filter(|p| p[0].is_nan()).count();
    if invalid > 0 {
        diags.push(
            Diagnostic::info(
                "S0601",
                format!(
                    "canvas {:?}: {invalid} member pixel(s) project outside the canvas",
                    c.name
                ),
            )
            .with_target(target),
        );
    }

    // 7. Footprint.
    #[allow(clippy::cast_precision_loss)]
    let lo_fp = 1.0 / size[0].max(size[1]) as f32;
    let footprint: Vec<f32> = match c.footprint {
        FootprintMode::Fixed { r } => vec![r; uv.len()],
        FootprintMode::Knn => nn2d::knn_distances(&uv, FOOTPRINT_K, periodic(kind))
            .into_iter()
            .map(|d| {
                d.get(d.len().saturating_sub(1) / 2)
                    .copied()
                    .unwrap_or(0.25)
                    .clamp(lo_fp, 0.25)
            })
            .collect(),
    };

    CanvasSlotData {
        id: c.id,
        sampling: CanvasSamplingDesc::new(slot, params, size, filter, c.footprint, c.edge),
        pixels: pixels.into(),
        uv: uv.into(),
        footprint: footprint.into(),
        fit_bounds,
        def_hash,
        auto_fresh,
    }
}

fn custom_raw(
    table: &PixelTable,
    pixels: &[u32],
    source: &CustomUvSource,
    geometry: &GeometryMap,
) -> Vec<Option<[f32; 2]>> {
    match source {
        CustomUvSource::MeshUv { emitter } => {
            let index = table.emitter_ids.iter().position(|e| e == emitter);
            let uv = geometry.get(emitter).and_then(|g| g.uv.as_deref());
            pixels
                .iter()
                .map(|&px| {
                    let id = table.identity.get(px as usize)?;
                    if Some(id.emitter as usize) != index {
                        return None;
                    }
                    uv?.get(id.wire as usize)
                        .copied()
                        .filter(|p| p.iter().all(|c| c.is_finite()))
                })
                .collect()
        }
        CustomUvSource::NativeBuffer => pixels
            .iter()
            .map(|&px| {
                let id = table.identity.get(px as usize)?;
                let e = table.emitters.get(id.emitter as usize)?;
                let c = table.native_xy.get(px as usize)?;
                #[allow(clippy::cast_precision_loss)]
                let uv = [
                    (c[0] as f32 + 0.5) / e.native_w.max(1) as f32,
                    (c[1] as f32 + 0.5) / e.native_h.max(1) as f32,
                ];
                Some(uv)
            })
            .collect(),
        CustomUvSource::Explicit { uv } => (0..pixels.len())
            .map(|i| {
                uv.get(i)
                    .copied()
                    .filter(|p| p.iter().all(|c| c.is_finite()))
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::float_cmp)]

    use super::*;
    use crate::StageCompiler;
    use crate::doc::{EdgeMode, SelectionExpr, SphereMapping, ViewBasis};
    use crate::test_util::{line, matrix, stage};

    fn cid(n: u128) -> CanvasId {
        CanvasId::from_u128(n)
    }

    fn canvas(id: u128, projection: CanvasProjection) -> Canvas {
        Canvas {
            id: cid(id),
            name: format!("c{id}"),
            members: SelectionExpr::All,
            projection,
            bounds: CanvasBounds::Fit { margin: 0.0 },
            resolution: CanvasResolution::Auto { max: 1024 },
            aspect: AspectPolicy::Stretch,
            filter: None,
            footprint: FootprintMode::Knn,
            edge: EdgeMode::Clamp,
        }
    }

    /// One 5-node line from x = −0.4 to 0.4 at y = 1 (pixels 0..5).
    fn base() -> Stage {
        stage(vec![line(1, "L", 5, 1, &[])])
    }

    fn compile(s: &Stage) -> (CanvasTables, Vec<Diagnostic>) {
        let c = StageCompiler::new().compile(s);
        let mut d = Vec::new();
        (
            compile_canvases(
                s,
                c.table(),
                &CanvasHistory::new(),
                &GeometryMap::new(),
                &mut d,
            ),
            d,
        )
    }

    fn close(a: [f32; 2], b: [f32; 2]) {
        assert!(
            (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn planar_fit_golden() {
        let mut s = base();
        s.canvases
            .insert(cid(1), canvas(1, CanvasProjection::default()));
        let (t, d) = compile(&s);
        let c = &t.slots[0];
        assert_eq!(&*c.pixels, &[0, 1, 2, 3, 4]);
        // s ∈ [0.1, 0.9]; t degenerate → widened to 1 cm around y = 1 (S0602).
        close(c.uv[0], [0.0, 0.5]);
        close(c.uv[2], [0.5, 0.5]);
        close(c.uv[4], [1.0, 0.5]);
        assert!(d.iter().any(|d| d.code == "S0602"));
        // spacing 0.2 → w = ⌈0.8 / 0.2 · 2⌉ = 8; h = 8 (minimum).
        assert_eq!(c.sampling.size, [8, 8]);
        // Footprint: median of the 4 neighbours, clamped to 1/8.
        assert!(c.footprint.iter().all(|f| (0.125..=0.25).contains(f)));
        assert_eq!(t.slot_of(cid(1)), Some(0));
    }

    #[test]
    fn fixed_bounds_fixed_resolution_and_aspect() {
        let mut s = base();
        let mut c = canvas(1, CanvasProjection::default());
        c.bounds = CanvasBounds::Fixed {
            min: [0.0, 0.0],
            max: [1.0, 2.0],
        };
        c.resolution = CanvasResolution::Fixed { w: 100, h: 100 };
        s.canvases.insert(cid(1), c.clone());
        let (t, _) = compile(&s);
        close(t.slots[0].uv[0], [-0.4, 0.5]);
        // Fit grows s to the texture aspect 1:1 → s ∈ [−0.5, 1.5].
        c.aspect = AspectPolicy::Fit;
        s.canvases.insert(cid(1), c.clone());
        let (t, _) = compile(&s);
        close(t.slots[0].uv[0], [0.05, 0.5]);
        // Fill shrinks t instead → t ∈ [0.5, 1.5].
        c.aspect = AspectPolicy::Fill;
        s.canvases.insert(cid(1), c);
        let (t, _) = compile(&s);
        close(t.slots[0].uv[0], [-0.4, 0.5]);
    }

    #[test]
    fn perspective_behind_eye_is_nan() {
        let mut s = base();
        s.canvases.insert(
            cid(1),
            canvas(
                1,
                CanvasProjection::Perspective {
                    eye: [0.0, 1.0, 0.0],
                    target: [0.0, 1.0, -1.0],
                    up: [0.0, 1.0, 0.0],
                    fov_deg: 90.0,
                },
            ),
        );
        let (t, d) = compile(&s);
        // Every pixel lies in the eye plane (z = 0): invalid.
        assert!(t.slots[0].uv.iter().all(|p| p[0].is_nan()));
        assert!(d.iter().any(|d| d.code == "S0601"));
    }

    #[test]
    fn cylindrical_and_spherical_goldens() {
        let mut s = base();
        s.canvases.insert(
            cid(1),
            canvas(
                1,
                CanvasProjection::Cylindrical {
                    origin: [0.0, 0.0, 0.0],
                    axis: [0.0, 1.0, 0.0],
                    zero: [1.0, 0.0, 0.0],
                },
            ),
        );
        s.canvases.insert(
            cid(2),
            canvas(
                2,
                CanvasProjection::Spherical {
                    center: [0.1, 1.0, 0.0],
                    mapping: SphereMapping::Equirect,
                },
            ),
        );
        let (t, _) = compile(&s);
        let cyl = &t.slots[0];
        // x > 0 → angle 0; x < 0 → angle π → u = 0.5. Height degenerate → v = 0.5.
        close(cyl.uv[4], [0.0, 0.5]);
        close(cyl.uv[0], [0.5, 0.5]);
        let sph = &t.slots[1];
        // On the equator: t = acos(0)/π = 0.5 (widened to 1 cm around 0.5); s is periodic.
        close(sph.uv[4], [0.0, 0.5]);
        close(sph.uv[0], [0.5, 0.5]);
    }

    struct OneAsset(Arc<[u8]>);

    impl crate::geometry::AssetSource for OneAsset {
        fn asset_bytes(&self, _id: lux_core::id::AssetId) -> Option<Arc<[u8]>> {
            Some(self.0.clone())
        }
    }

    #[test]
    fn custom_mesh_uv_takes_vertex_coordinates() {
        use lux_model::doc::stage::{
            EmitterId, MeshPixelMode, MeshPropParams, PropModel, VertexOrder,
        };
        // Three vertices; the third has no texture coordinate.
        let obj = b"v 0 0 0\nv 1 0 0\nv 2 0 0\nvt 0.1 0.2\nvt 0.9 0.8\nf 1/1 2/2 3\n";
        let mut mesh = line(1, "Mesh", 1, 1, &[]);
        mesh.model = PropModel::Mesh(MeshPropParams {
            asset: lux_core::id::AssetId::from_u128(5),
            mesh_index: 0,
            mode: MeshPixelMode::Vertices {
                order: VertexOrder::FileOrder,
            },
            unit_scale: 1.0,
        });
        let mut s = stage(vec![mesh, line(2, "L", 2, 1, &[])]);
        let emitter = EmitterId::Prop(crate::test_util::pid(1));
        s.canvases.insert(
            cid(1),
            canvas(
                1,
                CanvasProjection::Custom {
                    source: CustomUvSource::MeshUv { emitter },
                },
            ),
        );
        let mut c = StageCompiler::new();
        c.set_assets(Arc::new(OneAsset(Arc::from(&obj[..]))));
        let out = c.compile(&s);
        let slot = &out.canvases.slots[0];
        assert_eq!(slot.pixels.len(), 5);
        let uv: Vec<[f32; 2]> = slot.uv.to_vec();
        assert_eq!(uv[0], [0.1, 0.2]);
        assert_eq!(uv[1], [0.9, 0.8]);
        // No coordinate in the file, and the pixels of the other prop: invalid.
        assert!(
            uv[2..].iter().all(|p| p[0].is_nan() && p[1].is_nan()),
            "{uv:?}"
        );
        // A reversed prop keeps each pixel's coordinate with its vertex.
        s.props.get_mut(&crate::test_util::pid(1)).unwrap().reverse = true;
        let out = c.compile(&s);
        let uv = &out.canvases.slots[0].uv;
        assert!(uv[0][0].is_nan());
        assert_eq!(&uv[1..3], &[[0.9, 0.8], [0.1, 0.2]]);
        // Without UVs in the file every member is invalid, never a panic.
        let mut c = StageCompiler::new();
        c.set_assets(Arc::new(OneAsset(Arc::from(&b"v 0 0 0\nv 1 0 0\n"[..]))));
        let out = c.compile(&s);
        assert!(out.canvases.slots[0].uv.iter().all(|p| p[0].is_nan()));
    }

    #[test]
    fn custom_native_and_slot_order() {
        let mut s = stage(vec![matrix(1, "M", 2, 2, 1)]);
        s.canvases.insert(
            cid(2),
            canvas(
                2,
                CanvasProjection::Custom {
                    source: CustomUvSource::NativeBuffer,
                },
            ),
        );
        s.canvases.insert(
            cid(1),
            canvas(
                1,
                CanvasProjection::Polar {
                    basis: ViewBasis {
                        origin: [0.0; 3],
                        u: [1.0, 0.0, 0.0],
                        v: [0.0, 1.0, 0.0],
                    },
                },
            ),
        );
        s.canvas_order.push_back(cid(2));
        let (t, _) = compile(&s);
        assert_eq!(t.slot_of(cid(2)), Some(0));
        assert_eq!(t.slot_of(cid(1)), Some(1));
        let c = &t.slots[0];
        let table = StageCompiler::new().compile(&s);
        for (i, uv) in c.uv.iter().enumerate() {
            let xy = table.table().native_xy[i];
            #[allow(clippy::cast_precision_loss)]
            close(
                *uv,
                [(xy[0] as f32 + 0.5) / 2.0, (xy[1] as f32 + 0.5) / 2.0],
            );
        }
    }

    #[test]
    fn adopt_rule_is_a_strict_25_percent_band() {
        assert_eq!(adopt_auto_size(None, [40, 8]), [40, 8]);
        assert_eq!(adopt_auto_size(Some([100, 8]), [125, 8]), [100, 8]);
        assert_eq!(adopt_auto_size(Some([100, 8]), [75, 8]), [100, 8]);
        assert_eq!(adopt_auto_size(Some([100, 8]), [126, 8]), [126, 8]);
        assert_eq!(adopt_auto_size(Some([100, 8]), [74, 8]), [74, 8]);
        // Either axis beyond the band adopts both fresh axes.
        assert_eq!(adopt_auto_size(Some([100, 8]), [110, 11]), [110, 11]);
    }

    fn set_nodes(s: &mut Stage, n: u32) {
        if let crate::doc::PropModel::Line(l) =
            &mut s.props.get_mut(&crate::test_util::pid(1)).unwrap().model
        {
            l.nodes = n;
        }
    }

    #[test]
    fn auto_resolution_hysteresis() {
        let mut s = stage(vec![line(1, "L", 100, 1, &[])]);
        s.canvases
            .insert(cid(1), canvas(1, CanvasProjection::default()));
        let size = |c: &Arc<crate::CompiledStage>| c.canvases.slots[0].sampling.size;
        let fresh = |c: &Arc<crate::CompiledStage>| c.canvases.slots[0].auto_fresh;
        // History-free sizes for n nodes (≈ 2 · n: spacing 1/n over an extent of ≈ 1 m).
        let alone = |s: &Stage, n: u32| {
            let mut s = s.clone();
            set_nodes(&mut s, n);
            size(&StageCompiler::new().compile(&s))
        };
        let (w100, w110, w120, w140) = (
            alone(&s, 100),
            alone(&s, 110),
            alone(&s, 120),
            alone(&s, 140),
        );
        assert!((197..=200).contains(&w100[0]), "{w100:?}");
        let mut c = StageCompiler::new();
        assert_eq!(size(&c.compile(&s)), w100);
        // +10 % nodes: fresh within 25 % of the adopted size, which stays.
        set_nodes(&mut s, 110);
        let b = c.compile(&s);
        assert_eq!(fresh(&b), Some(w110));
        assert_eq!(size(&b), w100);
        // +40 %: beyond the band, the fresh size is adopted.
        set_nodes(&mut s, 140);
        assert_eq!(size(&c.compile(&s)), w140);
        // Back to 110 nodes: ≈ 21 % below the adopted size, so it stays.
        set_nodes(&mut s, 110);
        assert_eq!(size(&c.compile(&s)), w140);
        // A definition edit (FitCanvasToMembers freezes the bounds) adopts the fresh size.
        let fit = c.previous().unwrap().canvases.slots[0].fit_bounds;
        s.canvases.get_mut(&cid(1)).unwrap().bounds = CanvasBounds::Fixed {
            min: fit[0],
            max: fit[1],
        };
        let after_fit = c.compile(&s);
        assert_eq!(size(&after_fit), w110);
        // Renaming is not a definition edit: +9 % keeps the size.
        set_nodes(&mut s, 120);
        s.canvases.get_mut(&cid(1)).unwrap().name = "Renamed".into();
        let e = c.compile(&s);
        assert_eq!(fresh(&e).map(|f| f[1]), Some(w120[1]));
        assert_eq!(size(&e), w110);
        // The history is exactly what the next compile reads.
        let seeded = StageCompiler::new()
            .with_canvas_history(e.canvases.history())
            .compile(&s);
        assert_eq!(seeded.canvases, e.canvases);
    }

    #[test]
    fn bad_projection_keeps_the_slot() {
        let mut s = base();
        s.canvases.insert(
            cid(1),
            canvas(
                1,
                CanvasProjection::Spherical {
                    center: [0.0; 3],
                    mapping: SphereMapping::Octahedral,
                },
            ),
        );
        let (t, d) = compile(&s);
        assert_eq!(t.slots.len(), 1);
        assert!(t.slots[0].uv.iter().all(|p| p[0].is_nan()));
        assert!(d.iter().any(|d| d.code == "S0603" && d.is_error()));
    }
}
