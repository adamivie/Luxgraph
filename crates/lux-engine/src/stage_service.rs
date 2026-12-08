//! Stage mode on the Control thread (M1c, `docs/dev/M1c-frontend.md` §5 B1–B5): read-only
//! answers from the installed show's compiled stage.
//!
//! | Request | Work |
//! |---|---|
//! | `stage.pixel_geometry` | [`pixel_geometry`]: the LXPG blob with the emitter table's bulb size and design colour, prop-local positions and wire nodes (from the compiled geometry), native cells and one canvas' uv (B2) |
//! | `stage.emitters` | [`emitters`]: the compiled emitter table (B1); `Conflict` on a stale `topo` |
//! | `stage.selection.resolve` | [`selection_resolve`]: parse (or take) a selection, resolve it against the table (B3) |
//! | `stage.canvases` | [`canvases`]: the compiled canvases (B4) |
//! | `stage.buffer_map` | [`buffer_map`]: one target's buffer cells as LXBM (B5) |
//! | `stage.export_points` | [`export_points`]: 03 §20 `csv_points` with addresses from the plan's address map |
//!
//! Names come from the current document; geometry, pixels and canvases from the show (the two
//! agree once the pending compile installs).

use lux_api::LuxError;
use lux_api::lxpg::{EmitterEntry, LxpgFields, PixelGeometry};
use lux_api::stage::{
    BufferMapParams, BufferMapTarget, CanvasInfo, DEFAULT_RANGES_LIMIT, SelectionErrorInfo,
    SelectionRejected, SelectionResolveParams, SelectionResolveResult, SelectionResolved,
    StageCanvasesResult, StageEmitterInfo, StageEmitterKind, StageEmittersParams,
    StageEmittersResult, StageExportPointsResult, encode_lxbm,
};
use lux_core::id::CanvasId;
use lux_model::Document;
use lux_model::doc::canvas::BufferStyle;
use lux_model::doc::stage::{ColorModel, EmitterId, SelectionExpr, Stage};
use lux_output::address::{AddressMap, CsvAddresses};
use lux_stage::buffer::{BufferKey, BufferTarget, buffer_for, effective_style};
use lux_stage::{PixelSet, PixelTable, parse_selection, render_selection, resolve};

use crate::show::CompiledShow;

/// Default bulb diameter (m) for emitters whose node spacing is unknown (single nodes).
pub const DEFAULT_BULB_M: f32 = 0.035;
/// Bulb diameter bounds (m): half the node spacing, clamped.
const BULB_M_RANGE: (f32, f32) = (0.004, 0.25);

/// `stage.pixel_geometry` of `show` (07 R2, M1c B2): the requested sections of the LXPG blob.
/// `canvas` selects the canvas of the `uv` section (pixels outside it are NaN).
///
/// # Errors
/// `NotFound` for an unknown `canvas` when `uv` is requested.
pub fn pixel_geometry(
    show: &CompiledShow,
    doc: &Document,
    fields: LxpgFields,
    canvas: Option<CanvasId>,
) -> Result<PixelGeometry, LuxError> {
    let stage = &show.stage;
    let table = stage.table();
    let len = table.len as usize;
    let pos: Vec<[f32; 3]> = table
        .pos
        .iter()
        .take(len)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut emitter = vec![u32::MAX; len];
    for (i, e) in table.emitters.iter().enumerate() {
        let idx = u32::try_from(i).unwrap_or(u32::MAX);
        let first = e.first as usize;
        let end = first.saturating_add(e.len as usize).min(len);
        if let Some(range) = emitter.get_mut(first.min(end)..end) {
            range.fill(idx);
        }
    }
    let flags: Vec<u8> = table.flags.iter().take(len).copied().collect();
    let node: Vec<u32> = table.identity.iter().take(len).map(|i| i.wire).collect();
    let pos_local: Vec<[f32; 3]> = if fields.has(LxpgFields::POS_LOCAL) {
        table
            .identity
            .iter()
            .take(len)
            .map(|id| {
                table
                    .emitter_ids
                    .get(id.emitter as usize)
                    .and_then(|e| stage.geometry.get(e))
                    .and_then(|g| g.local_pos.get(id.wire as usize))
                    .copied()
                    .unwrap_or([f32::NAN; 3])
            })
            .collect()
    } else {
        Vec::new()
    };
    let native_xy: Vec<[u32; 2]> = if fields.has(LxpgFields::NATIVE_XY) {
        table.native_xy.iter().take(len).copied().collect()
    } else {
        Vec::new()
    };
    let uv = if fields.has(LxpgFields::UV) {
        let id =
            canvas.ok_or_else(|| LuxError::invalid_params("the `uv` section needs a `canvas`"))?;
        let slot = stage
            .canvases
            .slots
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| LuxError::NotFound {
                what: "compiled canvas".to_owned(),
                id: id.to_string(),
            })?;
        let mut uv = vec![[f32::NAN; 2]; len];
        for (px, v) in slot.pixels.iter().zip(slot.uv.iter()) {
            if let Some(dst) = uv.get_mut(*px as usize) {
                *dst = *v;
            }
        }
        uv
    } else {
        Vec::new()
    };
    let emitters = table
        .emitters
        .iter()
        .zip(table.emitter_ids.iter())
        .map(|(e, id)| EmitterEntry {
            first: e.first,
            len: e.len,
            bulb_m: bulb_m(show, id),
            color_rgb: design_color(&doc.stage, id),
            kind: e.kind,
        })
        .collect();
    Ok(PixelGeometry {
        topo_version: table.topo_version,
        geom_version: table.geom_version,
        pos,
        pos_local,
        emitter,
        flags,
        node,
        native_xy,
        uv,
        emitters,
    })
}

/// Bulb diameter of an emitter: half the median distance between wire-consecutive nodes of
/// its compiled geometry (prop-local metres), clamped to a visible range; [`DEFAULT_BULB_M`]
/// for single nodes.
fn bulb_m(show: &CompiledShow, id: &EmitterId) -> f32 {
    let Some(g) = show.stage.geometry.get(id) else {
        return DEFAULT_BULB_M;
    };
    let mut d: Vec<f32> = g
        .local_pos
        .windows(2)
        .filter_map(|w| {
            let [a, b] = [w.first()?, w.get(1)?];
            let s = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
            (s.is_finite() && s > 0.0).then_some(s)
        })
        .collect();
    if d.is_empty() {
        return DEFAULT_BULB_M;
    }
    let mid = d.len() / 2;
    let (_, median, _) = d.select_nth_unstable_by(mid, f32::total_cmp);
    (*median * 0.5).clamp(BULB_M_RANGE.0, BULB_M_RANGE.1)
}

/// Design colour of an emitter (`0xRRGGBB`, sRGB): a single-colour prop's emitted colour,
/// white otherwise.
fn design_color(stage: &Stage, id: &EmitterId) -> u32 {
    let EmitterId::Prop(p) = id else {
        return 0x00FF_FFFF;
    };
    match stage.props.get(p).map(|p| &p.color_model) {
        Some(ColorModel::Single { color }) => {
            let peak = color.iter().copied().fold(0.0f32, f32::max);
            let scale = if peak > 1.0 { 1.0 / peak } else { 1.0 };
            color.iter().fold(0u32, |acc, c| {
                (acc << 8) | u32::from(srgb8((c * scale).clamp(0.0, 1.0)))
            })
        }
        _ => 0x00FF_FFFF,
    }
}

/// Linear `0..=1` → 8-bit sRGB.
fn srgb8(c: f32) -> u8 {
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..=255
    let v = (s * 255.0).round().clamp(0.0, 255.0) as u8;
    v
}

/// `stage.emitters` (B1).
///
/// # Errors
/// `Conflict` if `p.topo` differs from the installed table's topology version.
pub fn emitters(
    show: &CompiledShow,
    p: &StageEmittersParams,
) -> Result<StageEmittersResult, LuxError> {
    let table = show.stage.table();
    check_topo(table, p.topo)?;
    Ok(StageEmittersResult {
        epoch: show.epoch.0,
        topo_version: table.topo_version,
        geom_version: table.geom_version,
        emitters: table
            .emitters
            .iter()
            .zip(table.emitter_ids.iter())
            .enumerate()
            .map(|(i, (e, id))| StageEmitterInfo {
                index: u32::try_from(i).unwrap_or(u32::MAX),
                kind: match id {
                    EmitterId::Prop(_) => StageEmitterKind::Prop,
                    EmitterId::Fixture(_) => StageEmitterKind::Fixture,
                },
                prop: match id {
                    EmitterId::Prop(p) => Some(*p),
                    EmitterId::Fixture(_) => None,
                },
                first: e.first,
                len: e.len,
                node_count: e.node_count,
                strand_first: e.strand_first,
                strand_count: e.strand_count,
                native: [e.native_w, e.native_h],
                bounds_min: [0, 1, 2].map(|k| finite(e.bounds_min[k])),
                bounds_max: [0, 1, 2].map(|k| finite(e.bounds_max[k])),
            })
            .collect(),
    })
}

/// `Conflict` unless the expected topology / geometry versions match the installed table.
///
/// # Errors
/// `Conflict` with [`lux_api::error::ConflictDetail::Stage`].
pub fn check_versions(
    table: &PixelTable,
    topo: Option<u64>,
    geom: Option<u64>,
) -> Result<(), LuxError> {
    check_topo(table, topo)?;
    match geom {
        Some(g) if g != table.geom_version => Err(LuxError::Conflict {
            detail: lux_api::error::ConflictDetail::Stage {
                expected: g,
                current: table.geom_version,
            },
        }),
        _ => Ok(()),
    }
}

fn check_topo(table: &PixelTable, topo: Option<u64>) -> Result<(), LuxError> {
    match topo {
        Some(t) if t != table.topo_version => Err(LuxError::Conflict {
            detail: lux_api::error::ConflictDetail::Stage {
                expected: t,
                current: table.topo_version,
            },
        }),
        _ => Ok(()),
    }
}

/// True if `expr` has atoms whose pixels follow the stage (03 Q12): name globs, tags, model
/// types, regions, saved selections and canvas references.
#[must_use]
pub fn is_dynamic(expr: &SelectionExpr) -> bool {
    match expr {
        SelectionExpr::NameGlob(_)
        | SelectionExpr::Tag(_)
        | SelectionExpr::ModelType(_)
        | SelectionExpr::Region { .. }
        | SelectionExpr::Saved(_)
        | SelectionExpr::Canvas(_) => true,
        SelectionExpr::Not(e) => is_dynamic(e),
        SelectionExpr::And(v) | SelectionExpr::Or(v) => v.iter().any(is_dynamic),
        _ => false,
    }
}

/// `stage.selection.resolve` (B3). A query that does not parse is an `ok: false` answer, not
/// an error.
///
/// # Errors
/// `InvalidParams` for neither or both of `text` / `expr`, or an `expr` that is not a
/// `SelectionExpr`.
pub fn selection_resolve(
    show: &CompiledShow,
    doc: &Document,
    p: &SelectionResolveParams,
) -> Result<SelectionResolveResult, LuxError> {
    p.validate()?;
    let stage = &doc.stage;
    let expr = match (&p.text, &p.expr) {
        (Some(text), _) => match parse_selection(text, stage) {
            Ok(e) => e,
            Err(e) => {
                let offset = e.pos.min(text.len());
                let len = text
                    .get(offset..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(0, char::len_utf8);
                // Columns are counted in characters (what the user sees), not bytes.
                let char_offset = text.get(..offset).map_or(0, |head| head.chars().count());
                return Ok(SelectionResolveResult::Err(SelectionRejected {
                    ok: false,
                    error: SelectionErrorInfo {
                        offset: u32::try_from(offset).unwrap_or(u32::MAX),
                        len: u32::try_from(len).unwrap_or(0),
                        char_offset: u32::try_from(char_offset).unwrap_or(u32::MAX),
                        char_len: u32::from(len > 0),
                        message: e.message,
                    },
                }));
            }
        },
        (None, Some(v)) => serde_json::from_value::<SelectionExpr>(v.clone()).map_err(|e| {
            LuxError::InvalidParams {
                message: format!("`expr` is not a selection: {e}"),
                path: Some("expr".to_owned()),
            }
        })?,
        (None, None) => return Err(LuxError::invalid_params("missing `text` or `expr`")),
    };
    let table = show.stage.table();
    let set = resolve(&expr, stage, table);
    let limit = p.ranges_limit.unwrap_or(DEFAULT_RANGES_LIMIT) as usize;
    let all = set_ranges(&set);
    let truncated = all.len() > limit;
    let emitters = table
        .emitters
        .iter()
        .filter(|e| {
            let (lo, hi) = (e.first, e.first.saturating_add(e.len));
            let k = all.partition_point(|r| r[1] <= lo);
            all.get(k).is_some_and(|r| r[0] < hi)
        })
        .count();
    Ok(SelectionResolveResult::Ok(SelectionResolved {
        ok: true,
        canonical: render_selection(&expr, stage),
        expr: serde_json::to_value(&expr).map_err(LuxError::internal)?,
        count: set.len(),
        emitters: u32::try_from(emitters).unwrap_or(u32::MAX),
        ranges: all.into_iter().take(limit).collect(),
        truncated,
        dynamic: is_dynamic(&expr),
        epoch: show.epoch.0,
    }))
}

/// Half-open ranges of a pixel set, ascending.
fn set_ranges(set: &PixelSet) -> Vec<[u32; 2]> {
    match set {
        PixelSet::Empty => Vec::new(),
        PixelSet::All { n } => {
            if *n == 0 {
                Vec::new()
            } else {
                vec![[0, *n]]
            }
        }
        PixelSet::Ranges(r) => r.iter().map(|r| [r.start, r.end()]).collect(),
        PixelSet::Bitset { n, .. } => {
            let mut out: Vec<[u32; 2]> = Vec::new();
            for i in 0..*n {
                if !set.contains(i) {
                    continue;
                }
                match out.last_mut() {
                    Some(last) if last[1] == i => last[1] = i + 1,
                    _ => out.push([i, i + 1]),
                }
            }
            out
        }
    }
}

/// `stage.canvases` (B4).
#[must_use]
pub fn canvases(show: &CompiledShow, doc: &Document) -> StageCanvasesResult {
    StageCanvasesResult {
        epoch: show.epoch.0,
        canvases: show
            .stage
            .canvases
            .slots
            .iter()
            .map(|s| {
                let b = s.sampling.params.bounds;
                let span = |inv: f32| if inv != 0.0 { 1.0 / inv } else { 0.0 };
                let min = [b[0], b[1]];
                let max = [b[0] + span(b[2]), b[1] + span(b[3])];
                CanvasInfo {
                    id: s.id,
                    slot: s.sampling.slot,
                    projection: doc
                        .stage
                        .canvases
                        .get(&s.id)
                        .and_then(|c| serde_json::to_value(&c.projection).ok())
                        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
                        .unwrap_or_default(),
                    resolution: s.sampling.size,
                    bounds: [min.map(finite), max.map(finite)],
                    fit_bounds: s.fit_bounds.map(|c| c.map(finite)),
                    members: u32::try_from(s.pixels.len()).unwrap_or(u32::MAX),
                    invalid: u32::try_from(
                        s.uv.iter()
                            .filter(|v| !(v[0].is_finite() && v[1].is_finite()))
                            .count(),
                    )
                    .unwrap_or(u32::MAX),
                }
            })
            .collect(),
    }
}

/// `stage.buffer_map` (B5): the target's buffer cells with `p.style` (absent = the target's
/// effective style) as an LXBM blob.
///
/// # Errors
/// `NotFound` for an unknown target, `InvalidParams` for a style that is not a `BufferStyle`.
pub fn buffer_map(
    show: &CompiledShow,
    doc: &Document,
    p: &BufferMapParams,
) -> Result<Vec<u8>, LuxError> {
    let stage = &doc.stage;
    let table = show.stage.table();
    let not_found = |what: &str, id: String| LuxError::NotFound {
        what: what.to_owned(),
        id,
    };
    let target = match &p.target {
        BufferMapTarget::Prop(id) => {
            let e = EmitterId::Prop(*id);
            if table.emitter_index(&e).is_none() {
                return Err(not_found("compiled prop", id.to_string()));
            }
            BufferTarget::Emitter(e)
        }
        BufferMapTarget::Group(id) => {
            if !stage.groups.contains_key(id) {
                return Err(not_found("group", id.to_string()));
            }
            BufferTarget::Group(*id)
        }
        BufferMapTarget::Subprop(id) => {
            let prop = stage
                .subprops
                .get(id)
                .map(|s| s.prop)
                .ok_or_else(|| not_found("subprop", id.to_string()))?;
            BufferTarget::SubProp(prop, *id)
        }
    };
    let style: BufferStyle = match &p.style {
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| LuxError::InvalidParams {
            message: format!("`style` is not a buffer style: {e}"),
            path: Some("style".to_owned()),
        })?,
        None => match target {
            BufferTarget::Emitter(e) => effective_style(stage, e),
            BufferTarget::Group(_) | BufferTarget::SubProp(..) => {
                // The precompiled buffer carries the effective group / subprop style.
                if let Some(cols) = show.stage.buffers.by_target.get(&target) {
                    let cells: Vec<(u32, [u32; 2])> = cols
                        .pixels
                        .iter()
                        .copied()
                        .zip(cols.xy.iter().copied())
                        .collect();
                    return Ok(encode_lxbm(cols.w, cols.h, &cells));
                }
                BufferStyle::default()
            }
        },
    };
    let cols = buffer_for(stage, table, &BufferKey { target, style });
    let cells: Vec<(u32, [u32; 2])> = cols
        .pixels
        .iter()
        .copied()
        .zip(cols.xy.iter().copied())
        .collect();
    Ok(encode_lxbm(cols.w, cols.h, &cells))
}

/// `stage.export_points` (03 §20 `csv_points`), addresses from `map`.
#[must_use]
pub fn export_points(
    show: &CompiledShow,
    doc: &Document,
    map: &AddressMap,
) -> StageExportPointsResult {
    StageExportPointsResult {
        epoch: show.epoch.0,
        csv: lux_stage::points::csv_points(
            &doc.stage,
            show.stage.table(),
            &CsvAddresses::new(map, &doc.stage),
        ),
    }
}

/// JSON has no NaN or infinity (`serde_json` writes `null`): report non-finite bounds as 0 so
/// the generated `number` types hold.
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}
