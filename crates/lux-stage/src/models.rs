//! M1e parametric model generators (03 §5.4–§5.17): one pure function per [`PropModel`]
//! variant added in M1e, each returning [`PropGeometry`] in *model* node order under the same
//! rules as the M0 generators in [`crate::geometry`]. [`crate::geometry::generate_with`]
//! dispatches here for every variant other than `Line` and plain `Matrix`.
//!
//! Conventions (03 §3, §5.1):
//!
//! * metres, right-handed, Y up, +Z towards the audience; planar models lie in the local XY
//!   plane;
//! * parametric models are centred on their nominal bounding box; point clouds and meshes keep
//!   their own coordinates (scans and CAD exports have a meaningful origin);
//! * trigonometry runs in `f64` through [`libm`] (a pure-Rust port of musl's libm), and results
//!   are rounded to `f32` once, so goldens are bit-identical on every platform (G6);
//! * strands list wire nodes in visual order; every visible node is on exactly one strand (G3);
//! * native buffers never map two visible nodes to the same cell (the M1e bijection
//!   obligation). Models whose native buffer is a rasterised preview (star, point-cloud
//!   `ProjectFront`) resolve collisions deterministically to the nearest free cell
//!   ([`raster_unique`]).
//!
//! Decisions where 03 leaves room (each is pinned by a golden test below):
//!
//! | model | decision |
//! |---|---|
//! | Arches | each arch is scaled to its `width_m × height_m` box for every `arc_deg`; `layers` concentric arcs per arch, outer first, layer `l` scaled by `(L − l)/L` about the arch's foot centre; one string per arch, one strand per layer; native `W = nodes_per_arch`, `H = arches · layers` |
//! | Circle / Wreath | one string; one closed strand per ring; native row `H − 1 − r` (outer ring on top) |
//! | Matrix panels | one string per panel (panels are physical units patched in chain order); odd quarter turns need square panels |
//! | Tree `Ribbon` | flat tree with strands evenly spaced in `x` (a flat `Round360` spaces them by `sin φ`) |
//! | Star | one string; one closed strand per layer; native `W = H = ceil(2·√N)` rasterised from the front |
//! | Icicles | `DownUp` drops get two native columns (down leg, up leg) and the up leg is offset by 15 % of the drop spacing so no two nodes share a position |
//! | Window frame | native grid `(max(top, bottom) + 2) × (sides + 2)` with the perimeter on its border |
//! | Candy cane | one string and one strand per cane; shaft height `H − r`, hook radius `r = hook_ratio·H/2` |
//! | Polyline | `Total`/`Pitch` are converted to per-segment counts (largest remainder by length); corner modes then apply per segment (`None`: centres; `Both`: endpoints; `Shared`: the corner node belongs to the following segment, the last segment of each lit chain also gets its end vertex) |
//! | Custom grid | layer 0 is the front layer (`+z`); a node in several cells sits at their centroid and its primary cell (first in layer, row, column order) is its native cell |
//! | Cube | strands run along `strand_axis`, strands of a layer stack along the remaining axis; `zigzag_strands` makes a continuous snake through the strand sequence, `zigzag_layers` reverses the strand order of odd layers |
//! | Sphere | one string; one closed strand per ring; longitude 0 faces +Z |

use std::f64::consts::PI;

use lux_model::doc::stage::{
    ArcParams, Axis, CandyCaneParams, CircleParams, CornerMode, CubeParams, CustomGridParams,
    DropPath, GridCells, IciclesParams, MatrixParams, MatrixWiring, MeshPixelMode, MeshPropParams,
    NodeAssignment, Orientation, PanelTiling, PointCloudParams, PointData, PointNative,
    PolylineParams, RingNodes, Spacing, SphereParams, SpinnerParams, StarParams, TreeKind,
    TreeParams, VertexOrder, VerticalStart, Winding, WindowFrameParams,
};
use lux_model::doc::stage::{Corner, StringLayout};
use smallvec::SmallVec;

use crate::geometry::{
    HIDDEN_XY, MAX_DIMENSION_M, MAX_NODES_PER_PROP, ModelError, NativeBuffer, PropGeometry,
    StrandNodes, StrandSpan, StringSpan, check_count, check_dim, invalid, matrix_size,
};

/// Largest number of cells of a `Dense` custom grid (03 §5.13).
pub const MAX_DENSE_CELLS: u64 = 4 * 1024 * 1024;
/// Largest number of inline point-cloud points (03 §5.16; larger clouds use an asset).
pub const MAX_INLINE_POINTS: usize = 4096;
/// Bézier flattening tolerance in metres (03 §5.12).
pub const BEZIER_TOLERANCE_M: f64 = 0.0005;

// ------------------------------------------------------------------------------------------
// Shared helpers
// ------------------------------------------------------------------------------------------

fn rad(deg: f32) -> f64 {
    f64::from(deg) * PI / 180.0
}

fn check_finite(what: &str, v: f32) -> Result<(), ModelError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(invalid(format!("{what} = {v} must be finite")))
    }
}

fn check_range(what: &str, v: f32, lo: f32, hi: f32) -> Result<(), ModelError> {
    if v.is_finite() && v >= lo && v <= hi {
        Ok(())
    } else {
        Err(invalid(format!("{what} = {v} is out of range {lo}..={hi}")))
    }
}

/// `a · b` with the per-prop node limit.
fn checked_nodes(parts: &[u32]) -> Result<u32, ModelError> {
    let mut n: u64 = 1;
    for &p in parts {
        n = n.saturating_mul(u64::from(p));
    }
    u32::try_from(n)
        .ok()
        .filter(|n| *n <= MAX_NODES_PER_PROP)
        .ok_or_else(|| {
            invalid(format!(
                "{n} nodes exceed {MAX_NODES_PER_PROP} nodes per prop"
            ))
        })
}

fn checked_sum(parts: impl IntoIterator<Item = u32>) -> Result<u32, ModelError> {
    let n: u64 = parts.into_iter().map(u64::from).sum();
    u32::try_from(n)
        .ok()
        .filter(|n| *n <= MAX_NODES_PER_PROP)
        .ok_or_else(|| {
            invalid(format!(
                "{n} nodes exceed {MAX_NODES_PER_PROP} nodes per prop"
            ))
        })
}

fn u32_len<T>(v: &[T]) -> u32 {
    u32::try_from(v.len()).unwrap_or(u32::MAX)
}

/// `n` nodes split into `k` strings, remainder on the last (like `Line`).
fn equal_strings(n: u32, k: u32) -> SmallVec<[StringSpan; 4]> {
    let k = k.clamp(1, n.max(1));
    let base = n / k;
    (0..k)
        .map(|i| StringSpan {
            first_node: i * base,
            len: if i + 1 == k { n - i * base } else { base },
        })
        .collect()
}

/// Strings from explicit node counts (empty = one string); counts must sum to `n`.
fn explicit_strings(n: u32, counts: &[u32]) -> Result<SmallVec<[StringSpan; 4]>, ModelError> {
    if counts.is_empty() {
        return Ok(equal_strings(n, 1));
    }
    if counts.contains(&0) {
        return Err(invalid("string node counts must be ≥ 1".into()));
    }
    let sum = checked_sum(counts.iter().copied())?;
    if sum != n {
        return Err(invalid(format!(
            "string node counts sum to {sum} but the prop has {n} nodes"
        )));
    }
    let mut first = 0;
    Ok(counts
        .iter()
        .map(|&len| {
            let s = StringSpan {
                first_node: first,
                len,
            };
            first += len;
            s
        })
        .collect())
}

/// Strings of equal length `len` each (one per arch, cane, panel …).
fn uniform_strings(count: u32, len: u32) -> SmallVec<[StringSpan; 4]> {
    (0..count)
        .map(|i| StringSpan {
            first_node: i * len,
            len,
        })
        .collect()
}

fn run(first: u32, len: u32, closed: bool) -> StrandSpan {
    StrandSpan {
        nodes: StrandNodes::Range {
            first,
            len,
            step: 1,
        },
        closed,
    }
}

/// Consecutive strands of the given lengths in wire order.
fn runs(lens: impl IntoIterator<Item = u32>, closed: bool) -> Box<[StrandSpan]> {
    let mut first = 0;
    lens.into_iter()
        .map(|len| {
            let s = run(first, len, closed);
            first += len;
            s
        })
        .collect()
}

const NAN3: [f64; 3] = [f64::NAN; 3];

fn is_hidden(p: &[f64; 3]) -> bool {
    p.iter().any(|c| c.is_nan())
}

/// Centre of the bounding box of the visible points (zero when none).
fn bbox_centre(pos: &[[f64; 3]]) -> [f64; 3] {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in pos.iter().filter(|p| !is_hidden(p)) {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo[0] > hi[0] {
        return [0.0; 3];
    }
    [0, 1, 2].map(|k| (lo[k] + hi[k]) * 0.5)
}

/// Rounds positions to `f32`, optionally centring them on their bounding box first.
fn finish_pos(pos: &[[f64; 3]], centre: bool) -> Result<Box<[[f32; 3]]>, ModelError> {
    let c = if centre { bbox_centre(pos) } else { [0.0; 3] };
    let limit = f64::from(MAX_DIMENSION_M);
    pos.iter()
        .map(|p| {
            if is_hidden(p) {
                return Ok([f32::NAN; 3]);
            }
            let q = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
            if q.iter().any(|v| !v.is_finite() || v.abs() > limit) {
                return Err(invalid(format!(
                    "a generated position {q:?} is not finite or beyond {MAX_DIMENSION_M} m"
                )));
            }
            Ok(q.map(|v| {
                // Storage precision of the table; −0.0 → +0.0 for stable goldens.
                (v as f32) + 0.0
            }))
        })
        .collect()
}

fn geometry(
    pos: &[[f64; 3]],
    centre: bool,
    strings: SmallVec<[StringSpan; 4]>,
    strands: Box<[StrandSpan]>,
    w: u32,
    h: u32,
    xy: Vec<[u32; 2]>,
) -> Result<PropGeometry, ModelError> {
    let local_pos = finish_pos(pos, centre)?;
    let xy: Box<[[u32; 2]]> = xy
        .into_iter()
        .zip(local_pos.iter())
        .map(|(c, p)| if p[0].is_nan() { HIDDEN_XY } else { c })
        .collect();
    Ok(PropGeometry {
        node_count: u32_len(&local_pos),
        strings,
        local_pos,
        strands,
        native: NativeBuffer {
            w: w.max(1),
            h: h.max(1),
            xy,
        },
        uv: None,
    })
}

/// `round(i · w / n)` for `i < n ≤ w`: distinct for distinct `i`, always `< w`.
fn spread(i: u32, w: u32, n: u32) -> u32 {
    let n = u64::from(n.max(1));
    let v = (2 * u64::from(i) * u64::from(w) + n) / (2 * n);
    u32::try_from(v)
        .unwrap_or(u32::MAX)
        .min(w.saturating_sub(1))
}

/// Native `(x, y)` of the `n`-th cell of a `w × h` grid wired with `orientation`, `start`,
/// `zigzag` (03 §5.6 `matrix_xy`; origin bottom-left).
#[must_use]
pub fn wiring_xy(
    n: u32,
    w: u32,
    h: u32,
    orientation: Orientation,
    start: Corner,
    zigzag: bool,
) -> [u32; 2] {
    let per = match orientation {
        Orientation::Horizontal => w,
        Orientation::Vertical => h,
    }
    .max(1);
    let s = n / per;
    let mut k = n % per;
    if zigzag && s % 2 == 1 {
        k = per - 1 - k;
    }
    let (mut x, mut y) = match orientation {
        Orientation::Horizontal => (k, s),
        Orientation::Vertical => (s, k),
    };
    if matches!(start, Corner::BottomRight | Corner::TopRight) {
        x = w.saturating_sub(1).saturating_sub(x);
    }
    if matches!(start, Corner::TopLeft | Corner::TopRight) {
        y = h.saturating_sub(1).saturating_sub(y);
    }
    [x, y]
}

/// Rasterises the front (XY) projection of `pos` into a `w × h` grid; a node whose cell is
/// taken goes to the nearest free cell (smallest Chebyshev ring, then Euclidean distance, then
/// row, then column), so the result is injective whenever `w · h ≥` visible nodes. Hidden
/// nodes get [`HIDDEN_XY`].
#[must_use]
pub fn raster_unique(pos: &[[f64; 3]], w: u32, h: u32) -> Vec<[u32; 2]> {
    let (w, h) = (w.max(1), h.max(1));
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in pos.iter().filter(|p| !is_hidden(p)) {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let cell = |v: f64, k: usize, n: u32| -> u32 {
        let ext = hi[k] - lo[k];
        if ext <= 0.0 || !ext.is_finite() {
            return n / 2;
        }
        let f = ((v - lo[k]) / ext * f64::from(n)).floor();
        // In [0, n]; the max lands in the last cell.
        (f.max(0.0) as u32).min(n - 1)
    };
    let mut taken = vec![false; (w as usize) * (h as usize)];
    let mut out = Vec::with_capacity(pos.len());
    for p in pos {
        if is_hidden(p) {
            out.push(HIDDEN_XY);
            continue;
        }
        let (cx, cy) = (cell(p[0], 0, w), cell(p[1], 1, h));
        let mut found = None;
        let max_r = w.max(h);
        'rings: for r in 0..=max_r {
            let mut best: Option<(u64, u32, u32)> = None;
            let (r_i, cx_i, cy_i) = (i64::from(r), i64::from(cx), i64::from(cy));
            for dy in -r_i..=r_i {
                for dx in -r_i..=r_i {
                    if dx.abs() != r_i && dy.abs() != r_i {
                        continue;
                    }
                    let (x, y) = (cx_i + dx, cy_i + dy);
                    if x < 0 || y < 0 || x >= i64::from(w) || y >= i64::from(h) {
                        continue;
                    }
                    let (x, y) = (x as u32, y as u32);
                    if taken[(y * w + x) as usize] {
                        continue;
                    }
                    let d2 = (dx * dx + dy * dy) as u64;
                    if best.is_none_or(|b| (d2, y, x) < b) {
                        best = Some((d2, y, x));
                    }
                }
            }
            if let Some((_, y, x)) = best {
                found = Some([x, y]);
                break 'rings;
            }
        }
        match found {
            Some([x, y]) => {
                taken[(y * w + x) as usize] = true;
                out.push([x, y]);
            }
            // Grid full: callers size grids with at least one cell per node.
            None => out.push([cx, cy]),
        }
    }
    out
}

/// Positions of `n` nodes along `[0, 1]` with `spacing` (`Centers`: `(i + ½)/n`;
/// `Endpoints`: `i/(n − 1)`, a single node at ½).
fn param_t(i: u32, n: u32, spacing: Spacing) -> f64 {
    match spacing {
        Spacing::Centers => (f64::from(i) + 0.5) / f64::from(n),
        Spacing::Endpoints if n <= 1 => 0.5,
        Spacing::Endpoints => f64::from(i) / f64::from(n - 1),
    }
}

/// `+1` for counter-clockwise, `−1` for clockwise.
fn winding_sign(w: Winding) -> f64 {
    match w {
        Winding::Ccw => 1.0,
        Winding::Cw => -1.0,
    }
}

fn check_layout(l: &StringLayout) -> Result<(u32, u32, u32), ModelError> {
    check_count("layout.strings", l.strings, MAX_NODES_PER_PROP)?;
    check_count(
        "layout.nodes_per_string",
        l.nodes_per_string,
        MAX_NODES_PER_PROP,
    )?;
    check_count(
        "layout.strands_per_string",
        l.strands_per_string,
        l.nodes_per_string,
    )?;
    if !l.nodes_per_string.is_multiple_of(l.strands_per_string) {
        return Err(ModelError::Invalid {
            code: "S0102",
            message: format!(
                "strands_per_string = {} does not divide nodes_per_string = {}",
                l.strands_per_string, l.nodes_per_string
            ),
        });
    }
    let n = checked_nodes(&[l.strings, l.nodes_per_string])?;
    Ok((
        n,
        l.strings * l.strands_per_string,
        l.nodes_per_string / l.strands_per_string,
    ))
}

// ------------------------------------------------------------------------------------------
// 03 §5.4 Arches
// ------------------------------------------------------------------------------------------

/// Arches (03 §5.4).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn arches(p: &ArcParams) -> Result<PropGeometry, ModelError> {
    check_count("arches", p.arches, MAX_NODES_PER_PROP)?;
    check_count("nodes_per_arch", p.nodes_per_arch, MAX_NODES_PER_PROP)?;
    check_count("layers", p.layers, 1024)?;
    check_range("arc_deg", p.arc_deg, 1.0, 360.0)?;
    check_dim("width_m", p.width_m)?;
    check_dim("height_m", p.height_m)?;
    check_range("gap_m", p.gap_m, 0.0, MAX_DIMENSION_M)?;
    let per_arch = checked_nodes(&[p.nodes_per_arch, p.layers])?;
    let n = checked_nodes(&[per_arch, p.arches])?;
    let arc = rad(p.arc_deg);
    let half = arc * 0.5;
    // Ellipse scaled so the arc fills its box: x by the widest |cos θ|, y from the feet
    // (sin = cos(arc/2)) to the apex (sin = 1).
    let x_extent = if p.arc_deg <= 180.0 {
        libm::sin(half)
    } else {
        1.0
    };
    let foot = libm::cos(half);
    let (w, h, gap) = (
        f64::from(p.width_m),
        f64::from(p.height_m),
        f64::from(p.gap_m),
    );
    let total_w = f64::from(p.arches) * w + f64::from(p.arches - 1) * gap;
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for a in 0..p.arches {
        let cx = -total_w * 0.5 + w * 0.5 + f64::from(a) * (w + gap);
        for l in 0..p.layers {
            let scale = f64::from(p.layers - l) / f64::from(p.layers);
            for i in 0..p.nodes_per_arch {
                let t = param_t(i, p.nodes_per_arch, p.spacing);
                let theta = PI * 0.5 + half - t * arc;
                let x = (w * 0.5) * libm::cos(theta) / x_extent;
                let y = h * (libm::sin(theta) - foot) / (1.0 - foot);
                pos.push([cx + scale * x, scale * y, 0.0]);
                xy.push([i, a * p.layers + l]);
            }
        }
    }
    geometry(
        &pos,
        true,
        uniform_strings(p.arches, per_arch),
        runs((0..p.arches * p.layers).map(|_| p.nodes_per_arch), false),
        p.nodes_per_arch,
        p.arches * p.layers,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.5 Circle / Wreath
// ------------------------------------------------------------------------------------------

/// Circle / rings (03 §5.5); also wreath.
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn circle(p: &CircleParams) -> Result<PropGeometry, ModelError> {
    if p.rings.is_empty() {
        return Err(invalid("a circle needs at least one ring".into()));
    }
    for (r, &c) in p.rings.iter().enumerate() {
        check_count(&format!("rings[{r}]"), c, MAX_NODES_PER_PROP)?;
    }
    let n = checked_sum(p.rings.iter().copied())?;
    check_dim("outer_diameter_m", p.outer_diameter_m)?;
    check_range("inner_ratio", p.inner_ratio, 0.0, 1.0)?;
    check_finite("start_angle_deg", p.start_angle_deg)?;
    let nr = u32_len(&p.rings);
    let w = p.rings.iter().copied().max().unwrap_or(1);
    let outer = f64::from(p.outer_diameter_m) * 0.5;
    let dir = winding_sign(p.winding);
    let start = rad(p.start_angle_deg);
    let ring_order: Vec<u32> = if p.inside_out {
        (0..nr).rev().collect()
    } else {
        (0..nr).collect()
    };
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    let mut lens = Vec::with_capacity(ring_order.len());
    for &r in &ring_order {
        let count = p.rings[r as usize];
        let radius = if nr == 1 {
            outer
        } else {
            outer * (1.0 - (1.0 - f64::from(p.inner_ratio)) * f64::from(r) / f64::from(nr - 1))
        };
        for i in 0..count {
            let step = match p.spacing {
                Spacing::Centers => f64::from(i) + 0.5,
                Spacing::Endpoints => f64::from(i),
            };
            let theta = start + dir * 2.0 * PI * step / f64::from(count);
            pos.push([radius * libm::cos(theta), radius * libm::sin(theta), 0.0]);
            xy.push([spread(i, w, count), nr - 1 - r]);
        }
        lens.push(count);
    }
    geometry(
        &pos,
        false,
        equal_strings(n, 1),
        runs(lens, true),
        w,
        nr,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.6 Matrix panel tiling
// ------------------------------------------------------------------------------------------

fn check_wiring(what: &str, w: &MatrixWiring) -> Result<(), ModelError> {
    check_count(&format!("{what}.w"), w.w, MAX_NODES_PER_PROP)?;
    check_count(&format!("{what}.h"), w.h, MAX_NODES_PER_PROP)?;
    Ok(())
}

/// Matrix built from panels (03 §5.6 tiling).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters or a rotation list of the wrong length.
pub fn panel_matrix(m: &MatrixParams, t: &PanelTiling) -> Result<PropGeometry, ModelError> {
    check_count("panels.panels_x", t.panels_x, MAX_NODES_PER_PROP)?;
    check_count("panels.panels_y", t.panels_y, MAX_NODES_PER_PROP)?;
    check_wiring("panels.panel", &t.panel)?;
    let (pw, ph) = (t.panel.w, t.panel.h);
    let per_panel = checked_nodes(&[pw, ph])?;
    let panels = checked_nodes(&[t.panels_x, t.panels_y])?;
    let n = checked_nodes(&[per_panel, panels])?;
    let rot: Vec<u8> = match &t.per_panel_rotation {
        None => vec![0; panels as usize],
        Some(r) if r.len() == panels as usize => r.clone(),
        Some(r) => {
            return Err(invalid(format!(
                "per_panel_rotation has {} entries for {panels} panels",
                r.len()
            )));
        }
    };
    if let Some(bad) = rot.iter().find(|q| **q > 3) {
        return Err(invalid(format!(
            "per_panel_rotation = {bad} is not a quarter-turn count 0..=3"
        )));
    }
    if pw != ph && rot.iter().any(|q| q % 2 == 1) {
        return Err(invalid(format!(
            "odd quarter turns need square panels, not {pw} × {ph}"
        )));
    }
    let (w, h) = (
        checked_nodes(&[t.panels_x, pw])?,
        checked_nodes(&[t.panels_y, ph])?,
    );
    let size = matrix_size(m, w, h)?;
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for node in 0..n {
        let q = node / per_panel;
        let local = node % per_panel;
        let [px, py] = wiring_xy(
            q,
            t.panels_x,
            t.panels_y,
            t.chain.orientation,
            t.chain.start,
            t.chain.zigzag,
        );
        let [lx, ly] = wiring_xy(
            local,
            pw,
            ph,
            t.panel.orientation,
            t.panel.start,
            t.panel.zigzag,
        );
        let [lx, ly] = match rot[q as usize] {
            1 => [ly, pw - 1 - lx],
            2 => [pw - 1 - lx, ph - 1 - ly],
            3 => [ph - 1 - ly, lx],
            _ => [lx, ly],
        };
        let (x, y) = (px * pw + lx, py * ph + ly);
        pos.push([
            ((f64::from(x) + 0.5) / f64::from(w) - 0.5) * size[0],
            ((f64::from(y) + 0.5) / f64::from(h) - 0.5) * size[1],
            0.0,
        ]);
        xy.push([x, y]);
    }
    let strand_len = match t.panel.orientation {
        Orientation::Horizontal => pw,
        Orientation::Vertical => ph,
    };
    geometry(
        &pos,
        false,
        uniform_strings(panels, per_panel),
        runs((0..n / strand_len).map(|_| strand_len), false),
        w,
        h,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.7 Tree
// ------------------------------------------------------------------------------------------

/// Tree (03 §5.7).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn tree(p: &TreeParams) -> Result<PropGeometry, ModelError> {
    let (n, strands, per) = check_layout(&p.layout)?;
    check_dim("height_m", p.height_m)?;
    check_dim("base_diameter_m", p.base_diameter_m)?;
    check_range("top_ratio", p.top_ratio, 0.0, 1.0)?;
    check_range("degrees", p.degrees, 1.0, 360.0)?;
    check_finite("rotation_deg", p.rotation_deg)?;
    check_range("spiral_turns", p.spiral_turns, -1000.0, 1000.0)?;
    let dir = winding_sign(p.winding);
    let h = f64::from(p.height_m);
    let r_base = f64::from(p.base_diameter_m) * 0.5;
    let rotation = rad(p.rotation_deg);
    let degrees = rad(p.degrees);
    let s_n = f64::from(strands);
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for node in 0..n {
        let s = node / per;
        let k = node % per;
        let up = (p.start == VerticalStart::Bottom) ^ (p.zigzag && s % 2 == 1);
        let t_raw = (f64::from(k) + 0.5) / f64::from(per);
        let t = if up { t_raw } else { 1.0 - t_raw };
        let frac = if p.degrees >= 360.0 {
            f64::from(s) / s_n
        } else {
            (f64::from(s) + 0.5) / s_n
        };
        let r = r_base + (r_base * f64::from(p.top_ratio) - r_base) * t;
        let y = t * h - h * 0.5;
        let p3 = match p.kind {
            TreeKind::Round360 => {
                let phi = rotation
                    + dir * degrees * frac
                    + dir * 2.0 * PI * f64::from(p.spiral_turns) * t;
                [r * libm::sin(phi), y, r * libm::cos(phi)]
            }
            TreeKind::Flat => {
                let phi = dir * (-PI * 0.5 + PI * (f64::from(s) + 0.5) / s_n);
                [r * libm::sin(phi), y, 0.0]
            }
            TreeKind::Ribbon => {
                let u = 2.0 * (f64::from(s) + 0.5) / s_n - 1.0;
                [r * dir * u, y, 0.0]
            }
        };
        pos.push(p3);
        xy.push([s, if up { k } else { per - 1 - k }]);
    }
    geometry(
        &pos,
        false,
        uniform_strings(p.layout.strings, p.layout.nodes_per_string),
        runs((0..strands).map(|_| per), false),
        strands,
        per,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.8 Star
// ------------------------------------------------------------------------------------------

/// Star (03 §5.8).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn star(p: &StarParams) -> Result<PropGeometry, ModelError> {
    check_count("points", p.points, 1000)?;
    if p.points < 2 {
        return Err(invalid("a star needs at least 2 points".into()));
    }
    if p.layers.is_empty() {
        return Err(invalid("a star needs at least one layer".into()));
    }
    for (i, &l) in p.layers.iter().enumerate() {
        check_range(&format!("layers[{i}]"), l, f32::MIN_POSITIVE, 1.0)?;
    }
    let counts: Vec<u32> = match &p.layer_nodes {
        Some(v) if v.len() == p.layers.len() => v.clone(),
        Some(v) => {
            return Err(invalid(format!(
                "layer_nodes has {} entries for {} layers",
                v.len(),
                p.layers.len()
            )));
        }
        None => vec![p.nodes; p.layers.len()],
    };
    for (i, &c) in counts.iter().enumerate() {
        check_count(&format!("layer_nodes[{i}]"), c, MAX_NODES_PER_PROP)?;
    }
    let n = checked_sum(counts.iter().copied())?;
    check_dim("outer_diameter_m", p.outer_diameter_m)?;
    check_range("inner_ratio", p.inner_ratio, f32::MIN_POSITIVE, 1.0)?;
    let verts = 2 * p.points;
    let dir = winding_sign(p.winding);
    let outer = f64::from(p.outer_diameter_m) * 0.5;
    let mut pos = Vec::with_capacity(n as usize);
    for (layer, &count) in p.layers.iter().zip(&counts) {
        let size = outer * f64::from(*layer);
        // Outline vertices in winding order starting at `start_vertex`; vertex 0 is the top
        // outer vertex.
        let outline: Vec<[f64; 2]> = (0..=verts)
            .map(|j| {
                let v = (j + p.start_vertex) % verts;
                let r = if v.is_multiple_of(2) {
                    size
                } else {
                    size * f64::from(p.inner_ratio)
                };
                let a = PI * 0.5 + dir * 2.0 * PI * f64::from(v) / f64::from(verts);
                [r * libm::cos(a), r * libm::sin(a)]
            })
            .collect();
        let seg_len: Vec<f64> = outline
            .windows(2)
            .map(|e| libm::hypot(e[1][0] - e[0][0], e[1][1] - e[0][1]))
            .collect();
        let perimeter: f64 = seg_len.iter().sum();
        let mut seg = 0usize;
        let mut acc = 0.0;
        for i in 0..count {
            let s = (f64::from(i) + 0.5) * perimeter / f64::from(count);
            while seg + 1 < seg_len.len() && acc + seg_len[seg] < s {
                acc += seg_len[seg];
                seg += 1;
            }
            let f = if seg_len[seg] > 0.0 {
                ((s - acc) / seg_len[seg]).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (a, b) = (outline[seg], outline[seg + 1]);
            pos.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, 0.0]);
        }
    }
    let side = (2.0 * f64::from(n).sqrt()).ceil() as u32;
    let xy = raster_unique(&pos, side, side);
    geometry(
        &pos,
        false,
        equal_strings(n, 1),
        runs(counts, true),
        side,
        side,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.9 Spinner
// ------------------------------------------------------------------------------------------

/// Spinner (03 §5.9).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn spinner(p: &SpinnerParams) -> Result<PropGeometry, ModelError> {
    let (n, arms, per) = check_layout(&p.layout)?;
    check_dim("diameter_m", p.diameter_m)?;
    check_range("hollow", p.hollow, 0.0, 0.999)?;
    check_range("arc_deg", p.arc_deg, 1.0, 360.0)?;
    check_finite("start_angle_deg", p.start_angle_deg)?;
    let r_out = f64::from(p.diameter_m) * 0.5;
    let r_in = r_out * f64::from(p.hollow);
    // Clockwise arms advance to decreasing angles.
    let dir = -winding_sign(p.winding);
    let arc = rad(p.arc_deg);
    let start = rad(p.start_angle_deg);
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for node in 0..n {
        let a = node / per;
        let k = node % per;
        let frac = if p.arc_deg >= 360.0 {
            f64::from(a) / f64::from(arms)
        } else if arms > 1 {
            f64::from(a) / f64::from(arms - 1)
        } else {
            0.0
        };
        let theta = start - dir * arc * frac;
        let inward = p.zigzag && a % 2 == 1;
        let out_k = if inward { per - 1 - k } else { k };
        let t = (f64::from(out_k) + 0.5) / f64::from(per);
        let r = r_in + (r_out - r_in) * t;
        pos.push([r * libm::cos(theta), r * libm::sin(theta), 0.0]);
        xy.push([a, out_k]);
    }
    geometry(
        &pos,
        false,
        uniform_strings(p.layout.strings, p.layout.nodes_per_string),
        runs((0..arms).map(|_| per), false),
        arms,
        per,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.10 Icicles
// ------------------------------------------------------------------------------------------

/// Icicles (03 §5.10).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn icicles(p: &IciclesParams) -> Result<PropGeometry, ModelError> {
    check_count("strings", p.strings, MAX_NODES_PER_PROP)?;
    check_count("nodes_per_string", p.nodes_per_string, MAX_NODES_PER_PROP)?;
    let n = checked_nodes(&[p.strings, p.nodes_per_string])?;
    if p.drop_pattern.is_empty() {
        return Err(invalid("drop_pattern needs at least one drop".into()));
    }
    for (i, &d) in p.drop_pattern.iter().enumerate() {
        check_count(&format!("drop_pattern[{i}]"), d, 65_536)?;
    }
    check_dim("width_m", p.width_m)?;
    check_dim("max_drop_m", p.max_drop_m)?;
    if let Some(s) = p.drop_spacing_m {
        check_dim("drop_spacing_m", s)?;
    }
    let max_d = p.drop_pattern.iter().copied().max().unwrap_or(1);
    let legs = match p.drop_path {
        DropPath::DownUp => 2,
        DropPath::DownOnly => 1,
    };
    // Drops of one string: (first node within the string, depth count, nodes).
    let mut drops: Vec<(u32, u32)> = Vec::new();
    let mut used = 0u32;
    let mut j = 0usize;
    while used < p.nodes_per_string {
        let d = p.drop_pattern[j % p.drop_pattern.len()];
        let len = (d * legs).min(p.nodes_per_string - used);
        drops.push((d, len));
        used += len;
        j += 1;
    }
    let per_string = u32_len(&drops);
    let spacing = p
        .drop_spacing_m
        .map_or_else(|| f64::from(p.width_m) / f64::from(per_string), f64::from);
    let step = f64::from(p.max_drop_m) / f64::from(max_d);
    let width = f64::from(p.width_m);
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    let mut lens = Vec::with_capacity(drops.len() * p.strings as usize);
    for s in 0..p.strings {
        for (di, &(d, len)) in drops.iter().enumerate() {
            let di = u32::try_from(di).unwrap_or(u32::MAX);
            let col = s * per_string + di;
            let x = f64::from(s) * width + (f64::from(di) + 0.5) * spacing;
            for k in 0..len {
                let (depth, up) = if k < d {
                    (k, false)
                } else {
                    (2 * d - 1 - k, true)
                };
                let px = if up { x + 0.15 * spacing } else { x };
                pos.push([px, -(f64::from(depth) + 0.5) * step, 0.0]);
                let cx = if legs == 2 {
                    2 * col + u32::from(up)
                } else {
                    col
                };
                xy.push([cx, max_d - 1 - depth]);
            }
            lens.push(len);
        }
    }
    geometry(
        &pos,
        true,
        uniform_strings(p.strings, p.nodes_per_string),
        runs(lens, false),
        legs * per_string * p.strings,
        max_d,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.11 Window frame, candy cane
// ------------------------------------------------------------------------------------------

/// Window frame (03 §5.11).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn window_frame(p: &WindowFrameParams) -> Result<PropGeometry, ModelError> {
    check_count("top", p.top, MAX_NODES_PER_PROP)?;
    check_count("sides", p.sides, MAX_NODES_PER_PROP)?;
    if p.bottom > MAX_NODES_PER_PROP {
        return Err(invalid(format!("bottom = {} is out of range", p.bottom)));
    }
    check_dim("width_m", p.width_m)?;
    check_dim("height_m", p.height_m)?;
    let n = checked_sum([p.top, p.sides, p.sides, p.bottom])?;
    let (hw, hh) = (f64::from(p.width_m) * 0.5, f64::from(p.height_m) * 0.5);
    let gw = p.top.max(p.bottom);
    // Corners clockwise from bottom-left, with their native cell side.
    let corners = [[-hw, -hh], [-hw, hh], [hw, hh], [hw, -hh]];
    // Edge e runs from corner e to corner e+1 (clockwise): left, top, right, bottom.
    let edge_nodes = [p.sides, p.top, p.sides, p.bottom];
    let c0 = match p.start {
        Corner::BottomLeft => 0usize,
        Corner::TopLeft => 1,
        Corner::TopRight => 2,
        Corner::BottomRight => 3,
    };
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    let mut lens = Vec::with_capacity(4);
    for step in 0..4 {
        // Clockwise: edge c0+step forward; counter-clockwise: edge c0−1−step backward.
        let (e, forward) = match p.winding {
            Winding::Cw => ((c0 + step) % 4, true),
            Winding::Ccw => ((c0 + 7 - step) % 4, false),
        };
        let count = edge_nodes[e];
        if count == 0 {
            continue;
        }
        let (a, b) = if forward {
            (corners[e], corners[(e + 1) % 4])
        } else {
            (corners[(e + 1) % 4], corners[e])
        };
        for i in 0..count {
            let t = (f64::from(i) + 0.5) / f64::from(count);
            pos.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, 0.0]);
            // Index along the edge in clockwise direction.
            let cw_i = if forward { i } else { count - 1 - i };
            xy.push(match e {
                0 => [0, 1 + cw_i],
                1 => [1 + spread(cw_i, gw, count), p.sides + 1],
                2 => [gw + 1, p.sides - cw_i],
                _ => [gw - spread(cw_i, gw, count), 0],
            });
        }
        lens.push(count);
    }
    geometry(
        &pos,
        false,
        equal_strings(n, 1),
        runs(lens, false),
        gw + 2,
        p.sides + 2,
        xy,
    )
}

/// Candy canes (03 §5.11).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn candy_cane(p: &CandyCaneParams) -> Result<PropGeometry, ModelError> {
    check_count("canes", p.canes, MAX_NODES_PER_PROP)?;
    check_count("nodes_per_cane", p.nodes_per_cane, MAX_NODES_PER_PROP)?;
    let n = checked_nodes(&[p.canes, p.nodes_per_cane])?;
    check_dim("height_m", p.height_m)?;
    check_range("hook_ratio", p.hook_ratio, 0.01, 2.0)?;
    check_range("gap_m", p.gap_m, 0.0, MAX_DIMENSION_M)?;
    let h = f64::from(p.height_m);
    let hook_w = f64::from(p.hook_ratio) * h;
    let r = hook_w * 0.5;
    let shaft = (h - r).max(0.0);
    let total = shaft + PI * r;
    let gap = f64::from(p.gap_m);
    let total_w = f64::from(p.canes) * hook_w + f64::from(p.canes - 1) * gap;
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for c in 0..p.canes {
        let left = -total_w * 0.5 + f64::from(c) * (hook_w + gap);
        let (shaft_x, side) = if p.reverse_hook {
            (left + hook_w, -1.0)
        } else {
            (left, 1.0)
        };
        for i in 0..p.nodes_per_cane {
            let s = (f64::from(i) + 0.5) * total / f64::from(p.nodes_per_cane);
            let pt = if s <= shaft {
                [shaft_x, s]
            } else {
                // Over the top: angle π → 0 around the hook centre.
                let a = PI - (s - shaft) / r.max(f64::MIN_POSITIVE);
                [
                    shaft_x + side * (r + r * libm::cos(a)),
                    shaft + r * libm::sin(a),
                ]
            };
            pos.push([pt[0], pt[1], 0.0]);
            xy.push([i, c]);
        }
    }
    // Vertical centring on the nominal height (the hook apex reaches `height_m`).
    for q in &mut pos {
        q[1] -= h * 0.5;
    }
    geometry(
        &pos,
        false,
        uniform_strings(p.canes, p.nodes_per_cane),
        runs((0..p.canes).map(|_| p.nodes_per_cane), false),
        p.nodes_per_cane,
        p.canes,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.12 Polyline
// ------------------------------------------------------------------------------------------

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Distance of `p` from the line through `a`, `b`.
fn line_dist(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let len2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    if len2 <= 0.0 {
        return dist3(p, a);
    }
    let t = (ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / len2;
    dist3(p, lerp3(a, b, t))
}

/// Adaptive de Casteljau flattening of a cubic (03 §5.12), appending points after `c[0]`.
fn flatten_cubic(c: [[f64; 3]; 4], depth: u32, out: &mut Vec<[f64; 3]>) {
    let flat = line_dist(c[1], c[0], c[3]).max(line_dist(c[2], c[0], c[3]));
    if depth >= 16 || flat < BEZIER_TOLERANCE_M {
        out.push(c[3]);
        return;
    }
    let ab = lerp3(c[0], c[1], 0.5);
    let bc = lerp3(c[1], c[2], 0.5);
    let cd = lerp3(c[2], c[3], 0.5);
    let abc = lerp3(ab, bc, 0.5);
    let bcd = lerp3(bc, cd, 0.5);
    let mid = lerp3(abc, bcd, 0.5);
    flatten_cubic([c[0], ab, abc, mid], depth + 1, out);
    flatten_cubic([mid, bcd, cd, c[3]], depth + 1, out);
}

/// A flattened segment with cumulative arc length.
struct Path {
    pts: Vec<[f64; 3]>,
    cum: Vec<f64>,
}

impl Path {
    fn new(pts: Vec<[f64; 3]>) -> Self {
        let mut cum = Vec::with_capacity(pts.len());
        let mut acc = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                acc += dist3(pts[i - 1], *p);
            }
            cum.push(acc);
        }
        Self { pts, cum }
    }

    fn len(&self) -> f64 {
        self.cum.last().copied().unwrap_or(0.0)
    }

    fn at(&self, s: f64) -> [f64; 3] {
        let k = self
            .cum
            .partition_point(|c| *c < s)
            .clamp(1, self.pts.len() - 1);
        let (a, b) = (self.cum[k - 1], self.cum[k]);
        let t = if b > a {
            ((s - a) / (b - a)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        lerp3(self.pts[k - 1], self.pts[k], t)
    }
}

/// Largest-remainder split of `total` over weights (ties to the earlier segment).
fn apportion(total: u32, weights: &[f64]) -> Vec<u32> {
    let sum: f64 = weights.iter().sum();
    if weights.is_empty() {
        return Vec::new();
    }
    if sum <= 0.0 {
        let mut v = vec![total / u32_len(weights); weights.len()];
        let rem = total as usize - v.iter().map(|x| *x as usize).sum::<usize>();
        for x in v.iter_mut().take(rem) {
            *x += 1;
        }
        return v;
    }
    let exact: Vec<f64> = weights.iter().map(|w| f64::from(total) * w / sum).collect();
    let mut v: Vec<u32> = exact.iter().map(|e| e.floor() as u32).collect();
    let assigned: u32 = v.iter().sum();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by(|&a, &b| {
        let fa = exact[a] - exact[a].floor();
        let fb = exact[b] - exact[b].floor();
        fb.total_cmp(&fa).then(a.cmp(&b))
    });
    for &i in order.iter().take(total.saturating_sub(assigned) as usize) {
        v[i] += 1;
    }
    v
}

/// Polyline (03 §5.12).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn polyline(p: &PolylineParams) -> Result<PropGeometry, ModelError> {
    if p.vertices.len() < 2 {
        return Err(invalid("a polyline needs at least 2 vertices".into()));
    }
    for (i, v) in p.vertices.iter().enumerate() {
        let all =
            v.p.iter()
                .chain(v.handle_in.iter().flatten())
                .chain(v.handle_out.iter().flatten());
        for c in all {
            check_range(
                &format!("vertices[{i}]"),
                *c,
                -MAX_DIMENSION_M,
                MAX_DIMENSION_M,
            )?;
        }
    }
    let p3 = |a: [f32; 3]| a.map(f64::from);
    // Lit segments, grouped in chains of consecutive lit segments.
    let mut segs: Vec<(Path, bool)> = Vec::new(); // (path, last segment of its chain)
    for k in 0..p.vertices.len() - 1 {
        let (a, b) = (&p.vertices[k], &p.vertices[k + 1]);
        if a.break_after {
            if let Some(last) = segs.last_mut() {
                last.1 = true;
            }
            continue;
        }
        let mut pts = vec![p3(a.p)];
        if a.handle_out.is_some() || b.handle_in.is_some() {
            let c1 = a.handle_out.map_or(p3(a.p), p3);
            let c2 = b.handle_in.map_or(p3(b.p), p3);
            flatten_cubic([p3(a.p), c1, c2, p3(b.p)], 0, &mut pts);
        } else {
            pts.push(p3(b.p));
        }
        segs.push((Path::new(pts), false));
    }
    if let Some(last) = segs.last_mut() {
        last.1 = true;
    }
    if segs.is_empty() {
        return Err(invalid(
            "every polyline segment is broken (no lit segment)".into(),
        ));
    }
    let counts: Vec<u32> = match &p.node_assignment {
        NodeAssignment::Total { nodes } => {
            check_count("nodes", *nodes, MAX_NODES_PER_PROP)?;
            let w: Vec<f64> = segs.iter().map(|(s, _)| s.len()).collect();
            apportion(*nodes, &w)
        }
        NodeAssignment::PerSegment { nodes } => {
            if nodes.len() != segs.len() {
                return Err(invalid(format!(
                    "PerSegment has {} counts for {} lit segments",
                    nodes.len(),
                    segs.len()
                )));
            }
            nodes.clone()
        }
        NodeAssignment::Pitch { pitch_m } => {
            check_dim("pitch_m", *pitch_m)?;
            segs.iter()
                .map(|(s, _)| {
                    let c = (s.len() / f64::from(*pitch_m)).round().max(1.0);
                    if c > f64::from(MAX_NODES_PER_PROP) {
                        MAX_NODES_PER_PROP
                    } else {
                        c as u32
                    }
                })
                .collect()
        }
    };
    let n = checked_sum(counts.iter().copied())?;
    if n == 0 {
        return Err(invalid("a polyline needs at least one node".into()));
    }
    let mut pos = Vec::with_capacity(n as usize);
    let mut lens = Vec::with_capacity(segs.len());
    for ((path, chain_end), &count) in segs.iter().zip(&counts) {
        let l = path.len();
        for i in 0..count {
            let (fi, fc) = (f64::from(i), f64::from(count));
            let t = match p.corner_nodes {
                CornerMode::None => (fi + 0.5) / fc,
                CornerMode::Both if count == 1 => 0.5,
                CornerMode::Both => fi / (fc - 1.0),
                CornerMode::Shared if *chain_end && count > 1 => fi / (fc - 1.0),
                CornerMode::Shared if *chain_end => 0.0,
                CornerMode::Shared => fi / fc,
            };
            pos.push(path.at(t * l));
        }
        if count > 0 {
            lens.push(count);
        }
    }
    let xy = (0..n).map(|i| [i, 0]).collect();
    geometry(
        &pos,
        false,
        explicit_strings(n, &p.strings)?,
        runs(lens, false),
        n,
        1,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.13 Custom grid
// ------------------------------------------------------------------------------------------

/// Custom grid (03 §5.13).
///
/// # Errors
/// [`ModelError::Invalid`]: `S0104` for a node number above `node_count`, `S0103` for other
/// out-of-range parameters (sizes, coordinates, dense length, strand hints).
pub fn custom_grid(p: &CustomGridParams) -> Result<PropGeometry, ModelError> {
    check_count("width", p.width, MAX_NODES_PER_PROP)?;
    check_count("height", p.height, MAX_NODES_PER_PROP)?;
    check_count("depth", p.depth, 4096)?;
    for (k, c) in p.cell_size_m.iter().enumerate() {
        check_dim(&format!("cell_size_m[{k}]"), *c)?;
    }
    let cells_total = u64::from(p.width) * u64::from(p.height) * u64::from(p.depth);
    // (layer, row, column, node) in (layer, row, column) order.
    let mut cells: Vec<(u32, u32, u32, u32)> = match &p.cells {
        GridCells::Dense(v) => {
            if cells_total > MAX_DENSE_CELLS {
                return Err(invalid(format!(
                    "a dense grid has at most {MAX_DENSE_CELLS} cells; use Sparse for {cells_total}"
                )));
            }
            if v.len() as u64 != cells_total {
                return Err(invalid(format!(
                    "dense cells has {} entries for {} × {} × {} cells",
                    v.len(),
                    p.depth,
                    p.height,
                    p.width
                )));
            }
            let plane = (p.width as usize) * (p.height as usize);
            v.iter()
                .enumerate()
                .filter(|(_, n)| **n != 0)
                .map(|(i, &node)| {
                    let z = (i / plane) as u32;
                    let row = ((i % plane) / p.width as usize) as u32;
                    let col = (i % p.width as usize) as u32;
                    (z, row, col, node)
                })
                .collect()
        }
        GridCells::Sparse(v) => {
            let mut out = Vec::with_capacity(v.len());
            for c in v {
                if c.x >= p.width || c.y >= p.height || c.z >= p.depth {
                    return Err(invalid(format!(
                        "cell ({}, {}, {}) is outside the {} × {} × {} grid",
                        c.x, c.y, c.z, p.width, p.height, p.depth
                    )));
                }
                if c.node == 0 {
                    return Err(invalid("sparse cells need node numbers ≥ 1".into()));
                }
                out.push((c.z, c.y, c.x, c.node));
            }
            out.sort_unstable();
            out
        }
    };
    let max_num = cells.iter().map(|c| c.3).max().unwrap_or(0);
    let n = p.node_count.unwrap_or(max_num);
    check_count("node_count", n, MAX_NODES_PER_PROP)?;
    if max_num > n {
        return Err(ModelError::Invalid {
            code: "S0104",
            message: format!("node number {max_num} is above node_count = {n}"),
        });
    }
    // Stable order: (layer, row, column), so the first occurrence is the primary cell.
    cells.sort_unstable_by_key(|c| (c.0, c.1, c.2));
    let mut sum = vec![[0.0f64; 3]; n as usize];
    let mut cnt = vec![0u32; n as usize];
    let mut xy = vec![HIDDEN_XY; n as usize];
    let [sx, sy, sz] = p.cell_size_m.map(f64::from);
    let (w, h, d) = (f64::from(p.width), f64::from(p.height), f64::from(p.depth));
    for &(z, row, col, node) in &cells {
        let i = (node - 1) as usize;
        let q = [
            (f64::from(col) + 0.5 - w * 0.5) * sx,
            (h * 0.5 - f64::from(row) - 0.5) * sy,
            ((d - 1.0) * 0.5 - f64::from(z)) * sz,
        ];
        for k in 0..3 {
            sum[i][k] += q[k];
        }
        if cnt[i] == 0 {
            xy[i] = [col + z * p.width, p.height - 1 - row];
        }
        cnt[i] += 1;
    }
    let pos: Vec<[f64; 3]> = sum
        .iter()
        .zip(&cnt)
        .map(|(s, &c)| {
            if c == 0 {
                NAN3
            } else {
                s.map(|v| v / f64::from(c))
            }
        })
        .collect();
    let strands = match &p.strand_hint {
        None => runs([n], false),
        Some(h) => {
            if h.contains(&0) || checked_sum(h.iter().copied())? != n {
                return Err(invalid(format!(
                    "strand_hint lengths must be ≥ 1 and sum to node_count = {n}"
                )));
            }
            runs(h.iter().copied(), false)
        }
    };
    geometry(
        &pos,
        false,
        explicit_strings(n, &p.strings)?,
        strands,
        checked_nodes(&[p.width, p.depth])?,
        p.height,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.14 Cube
// ------------------------------------------------------------------------------------------

fn axis_index(a: Axis) -> usize {
    match a {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    }
}

/// Cube (03 §5.14).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters or `strand_axis == layer_axis`.
pub fn cube(p: &CubeParams) -> Result<PropGeometry, ModelError> {
    check_count("width", p.width, MAX_NODES_PER_PROP)?;
    check_count("height", p.height, MAX_NODES_PER_PROP)?;
    check_count("depth", p.depth, MAX_NODES_PER_PROP)?;
    let n = checked_nodes(&[p.width, p.height, p.depth])?;
    check_count("strings", p.strings, n)?;
    for (k, c) in p.pitch_m.iter().enumerate() {
        check_dim(&format!("pitch_m[{k}]"), *c)?;
    }
    let wr = p.wiring;
    if wr.strand_axis == wr.layer_axis {
        return Err(invalid("strand_axis and layer_axis must differ".into()));
    }
    let dims = [p.width, p.height, p.depth];
    let sa = axis_index(wr.strand_axis);
    let la = axis_index(wr.layer_axis);
    let ra = 3 - sa - la;
    let (ls, sl) = (dims[sa], dims[ra]);
    let flip = [wr.start.x_max, wr.start.y_max, wr.start.z_max];
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for node in 0..n {
        let layer = node / (ls * sl);
        let within = node % (ls * sl);
        let s_raw = within / ls;
        let mut k = within % ls;
        let mut s = s_raw;
        if wr.zigzag_layers && layer % 2 == 1 {
            s = sl - 1 - s;
        }
        if wr.zigzag_strands && (layer * sl + s_raw) % 2 == 1 {
            k = ls - 1 - k;
        }
        let mut c = [0u32; 3];
        c[sa] = k;
        c[ra] = s;
        c[la] = layer;
        for a in 0..3 {
            if flip[a] {
                c[a] = dims[a] - 1 - c[a];
            }
        }
        pos.push(
            [0, 1, 2].map(|a| {
                (f64::from(c[a]) + 0.5 - f64::from(dims[a]) * 0.5) * f64::from(p.pitch_m[a])
            }),
        );
        xy.push([c[0] + c[2] * p.width, c[1]]);
    }
    geometry(
        &pos,
        false,
        equal_strings(n, p.strings),
        runs((0..n / ls).map(|_| ls), false),
        checked_nodes(&[p.width, p.depth])?,
        p.height,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.15 Sphere
// ------------------------------------------------------------------------------------------

/// Sphere (03 §5.15).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range parameters.
pub fn sphere(p: &SphereParams) -> Result<PropGeometry, ModelError> {
    check_count("rings", p.rings, 65_536)?;
    let per_ring: Vec<u32> = match &p.nodes {
        RingNodes::Constant(c) => vec![*c; p.rings as usize],
        RingNodes::PerRing(v) if v.len() == p.rings as usize => v.clone(),
        RingNodes::PerRing(v) => {
            return Err(invalid(format!(
                "PerRing has {} counts for {} rings",
                v.len(),
                p.rings
            )));
        }
    };
    for (j, &c) in per_ring.iter().enumerate() {
        check_count(&format!("nodes[{j}]"), c, MAX_NODES_PER_PROP)?;
    }
    let n = checked_sum(per_ring.iter().copied())?;
    check_dim("diameter_m", p.diameter_m)?;
    let r = f64::from(p.diameter_m) * 0.5;
    let dir = winding_sign(p.winding);
    let w = per_ring.iter().copied().max().unwrap_or(1);
    let ring_order: Vec<u32> = match p.start {
        VerticalStart::Top => (0..p.rings).collect(),
        VerticalStart::Bottom => (0..p.rings).rev().collect(),
    };
    let mut pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    let mut lens = Vec::with_capacity(ring_order.len());
    for (wi, &j) in ring_order.iter().enumerate() {
        let count = per_ring[j as usize];
        let lat = PI * 0.5 - PI * (f64::from(j) + 0.5) / f64::from(p.rings);
        let (sl, cl) = (libm::sin(lat), libm::cos(lat));
        let reverse = p.zigzag && wi % 2 == 1;
        for i in 0..count {
            let li = if reverse { (count - i) % count } else { i };
            let phi = dir * 2.0 * PI * f64::from(li) / f64::from(count);
            pos.push([r * cl * libm::sin(phi), r * sl, r * cl * libm::cos(phi)]);
            xy.push([spread(li, w, count), p.rings - 1 - j]);
        }
        lens.push(count);
    }
    geometry(
        &pos,
        false,
        equal_strings(n, 1),
        runs(lens, true),
        w,
        p.rings,
        xy,
    )
}

// ------------------------------------------------------------------------------------------
// 03 §5.16 Point cloud
// ------------------------------------------------------------------------------------------

/// Strand lengths by the 03 §5.16.1 rule: a jump of more than 3 × the median spacing between
/// consecutive known points starts a new strand; unknown points stay on the current strand.
#[must_use]
pub fn auto_strands(points: &[Option<[f32; 3]>]) -> Vec<u32> {
    let n = u32_len(points);
    if n == 0 {
        return Vec::new();
    }
    let known: Vec<(usize, [f64; 3])> = points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.map(|q| (i, q.map(f64::from))))
        .collect();
    let gaps: Vec<(usize, f64)> = known
        .windows(2)
        .map(|w| (w[1].0, dist3(w[0].1, w[1].1)))
        .collect();
    if gaps.is_empty() {
        return vec![n];
    }
    let mut sorted: Vec<f64> = gaps.iter().map(|g| g.1).collect();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    let mut lens = Vec::new();
    let mut start = 0usize;
    for &(i, d) in &gaps {
        if d > 3.0 * median && median > 0.0 {
            lens.push(u32::try_from(i - start).unwrap_or(u32::MAX));
            start = i;
        }
    }
    lens.push(u32::try_from(points.len() - start).unwrap_or(u32::MAX));
    lens
}

/// Point cloud with inline points (03 §5.16). Asset-backed clouds are decoded by
/// [`crate::geometry::generate_with`] and passed here as inline points.
///
/// # Errors
/// [`ModelError::Invalid`] for strand or string lengths that do not sum to the node count,
/// non-finite points, mismatched normals, or an invalid native buffer description.
pub fn point_cloud(p: &PointCloudParams) -> Result<PropGeometry, ModelError> {
    let PointData::Inline(points) = &p.points else {
        return Err(invalid(
            "asset-backed points must be decoded before generation".into(),
        ));
    };
    let n = u32_len(points);
    check_count("points", n, MAX_NODES_PER_PROP)?;
    for (i, q) in points.iter().enumerate() {
        if let Some(q) = q {
            for c in q {
                check_range(
                    &format!("points[{i}]"),
                    *c,
                    -MAX_DIMENSION_M,
                    MAX_DIMENSION_M,
                )?;
            }
        }
    }
    if let Some(normals) = &p.normals
        && normals.len() != points.len()
    {
        return Err(invalid(format!(
            "{} normals for {} points",
            normals.len(),
            points.len()
        )));
    }
    let pos: Vec<[f64; 3]> = points
        .iter()
        .map(|q| q.map_or(NAN3, |q| q.map(f64::from)))
        .collect();
    let lens = match &p.strands {
        Some(l) => {
            if l.contains(&0) || checked_sum(l.iter().copied())? != n {
                return Err(invalid(format!(
                    "strand lengths must be ≥ 1 and sum to the {n} points"
                )));
            }
            l.clone()
        }
        None => auto_strands(points),
    };
    let (w, h, xy) = match &p.native {
        PointNative::Index => (n, 1, (0..n).map(|i| [i, 0]).collect()),
        PointNative::Explicit(v) => {
            if v.len() != points.len() {
                return Err(invalid(format!(
                    "{} explicit native cells for {} points",
                    v.len(),
                    points.len()
                )));
            }
            let mut seen = std::collections::HashSet::with_capacity(v.len());
            for (c, q) in v.iter().zip(points) {
                if q.is_some() && !seen.insert(*c) {
                    return Err(invalid(format!("native cell {c:?} is used twice")));
                }
            }
            let w = v.iter().map(|c| c[0].saturating_add(1)).max().unwrap_or(1);
            let h = v.iter().map(|c| c[1].saturating_add(1)).max().unwrap_or(1);
            (w, h, v.clone())
        }
        PointNative::ProjectFront { cell_m } => {
            check_dim("native.cell_m", *cell_m)?;
            let c = bbox_extent(&pos);
            let cell = f64::from(*cell_m);
            let mut w = ((c[0] / cell).floor() as u32).saturating_add(1).max(1);
            let mut h = ((c[1] / cell).floor() as u32).saturating_add(1).max(1);
            let visible = pos.iter().filter(|q| !is_hidden(q)).count() as u64;
            if u64::from(w) * u64::from(h) < visible {
                let f = (visible as f64 / (f64::from(w) * f64::from(h)))
                    .sqrt()
                    .ceil() as u32;
                w = w.saturating_mul(f);
                h = h.saturating_mul(f);
            }
            if u64::from(w) * u64::from(h) > u64::from(MAX_NODES_PER_PROP) * 16 {
                return Err(invalid(format!(
                    "native.cell_m = {cell_m} gives a {w} × {h} buffer; use a larger cell"
                )));
            }
            (w, h, raster_unique(&pos, w, h))
        }
    };
    geometry(
        &pos,
        false,
        explicit_strings(n, &p.strings)?,
        runs(lens, false),
        w,
        h,
        xy,
    )
}

fn bbox_extent(pos: &[[f64; 3]]) -> [f64; 2] {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in pos.iter().filter(|p| !is_hidden(p)) {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    if lo[0] > hi[0] {
        return [0.0; 2];
    }
    [hi[0] - lo[0], hi[1] - lo[1]]
}

// ------------------------------------------------------------------------------------------
// 03 §5.17 Mesh (Vertices)
// ------------------------------------------------------------------------------------------

/// Greedy nearest-neighbour chain over `v` from `start` (ties: lowest index). Uses a uniform
/// grid so the expected cost is `O(n · k)` instead of `O(n²)`.
fn nn_chain(v: &[[f64; 3]], start: usize) -> Vec<usize> {
    let n = v.len();
    if n == 0 {
        return Vec::new();
    }
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for p in v {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let ext = [0, 1, 2].map(|k| (hi[k] - lo[k]).max(0.0));
    // Cell size from the occupied dimensions only, so collinear / coplanar input does not
    // collapse the cell to a sliver (≈ one point per cell).
    let span = ext.iter().copied().fold(0.0_f64, f64::max);
    let live: Vec<f64> = ext.iter().copied().filter(|e| *e > span * 1e-9).collect();
    let cell = if live.is_empty() {
        1.0
    } else {
        #[allow(clippy::cast_precision_loss)]
        let per = live.iter().product::<f64>() / n as f64;
        #[allow(clippy::cast_precision_loss)]
        let d = live.len() as f64;
        per.powf(1.0 / d).max(span * 1e-6).max(1e-9)
    };
    #[allow(clippy::cast_possible_truncation)]
    let dims = ext.map(|e| ((e / cell).floor() as i64 + 1).clamp(1, 1 << 20));
    #[allow(clippy::cast_possible_truncation)]
    let key = |p: &[f64; 3]| -> [i64; 3] {
        [0, 1, 2].map(|k| (((p[k] - lo[k]) / cell).floor() as i64).clamp(0, dims[k] - 1))
    };
    let mut grid: std::collections::HashMap<[i64; 3], Vec<usize>> =
        std::collections::HashMap::new();
    for (i, p) in v.iter().enumerate() {
        grid.entry(key(p)).or_default().push(i);
    }
    let mut remaining = n;
    let mut order = Vec::with_capacity(n);
    let mut cur = start;
    let max_r = dims.iter().copied().max().unwrap_or(1);
    loop {
        remaining -= 1;
        order.push(cur);
        if let Some(bucket) = grid.get_mut(&key(&v[cur])) {
            bucket.retain(|&i| i != cur);
        }
        if remaining == 0 {
            break;
        }
        let c = key(&v[cur]);
        let mut best: Option<(f64, usize)> = None;
        for r in 0..=max_r {
            // Anything in ring r is at least (r − 1)·cell away.
            #[allow(clippy::cast_precision_loss)]
            let ring_min = ((r - 1).max(0) as f64) * cell;
            if let Some((d, _)) = best
                && d < ring_min
            {
                break;
            }
            let lo_k = [0, 1, 2].map(|k| (c[k] - r).max(0));
            let hi_k = [0, 1, 2].map(|k| (c[k] + r).min(dims[k] - 1));
            for z in lo_k[2]..=hi_k[2] {
                for y in lo_k[1]..=hi_k[1] {
                    let on_yz = (z - c[2]).abs() == r || (y - c[1]).abs() == r;
                    // Off the yz shell only the two x faces belong to ring r.
                    let xs: &[i64] = if on_yz { &[] } else { &[c[0] - r, c[0] + r] };
                    let mut visit = |x: i64| {
                        let Some(bucket) = grid.get(&[x, y, z]) else {
                            return;
                        };
                        for &i in bucket {
                            let d = dist3(v[cur], v[i]);
                            if best.is_none_or(|(bd, bi)| d < bd || (d == bd && i < bi)) {
                                best = Some((d, i));
                            }
                        }
                    };
                    if on_yz {
                        for x in lo_k[0]..=hi_k[0] {
                            visit(x);
                        }
                    } else {
                        for &x in xs {
                            if (0..dims[0]).contains(&x) {
                                visit(x);
                            }
                        }
                    }
                }
            }
        }
        match best {
            Some((_, i)) => cur = i,
            None => break,
        }
    }
    order
}

/// Mesh prop, `Vertices` mode, from vertices with texture coordinates
/// ([`crate::mesh::load_mesh`]): the geometry of [`mesh`] plus per-node `uv` (`NaN` where a
/// vertex has none) when any vertex has coordinates.
///
/// # Errors
/// As [`mesh`].
pub fn mesh_vertices(
    p: &MeshPropParams,
    vertices: &[crate::mesh::MeshVertex],
) -> Result<PropGeometry, ModelError> {
    let pos: Vec<[f32; 3]> = vertices.iter().map(|v| v.pos).collect();
    let (mut g, order) = mesh_ordered(p, &pos)?;
    if vertices.iter().any(|v| v.uv.is_some()) {
        g.uv = Some(
            order
                .iter()
                .map(|&i| vertices.get(i).and_then(|v| v.uv).unwrap_or([f32::NAN; 2]))
                .collect(),
        );
    }
    Ok(g)
}

/// Mesh prop, `Vertices` mode (03 §5.17); `vertices` come from `crate::mesh::load_vertices`
/// (deduplicated, file units).
///
/// # Errors
/// [`ModelError::Invalid`] for out-of-range indices in a `Path` order or a bad `unit_scale`.
pub fn mesh(p: &MeshPropParams, vertices: &[[f32; 3]]) -> Result<PropGeometry, ModelError> {
    mesh_ordered(p, vertices).map(|(g, _)| g)
}

/// [`mesh`] and the vertex index of every node.
fn mesh_ordered(
    p: &MeshPropParams,
    vertices: &[[f32; 3]],
) -> Result<(PropGeometry, Vec<usize>), ModelError> {
    check_dim("unit_scale", p.unit_scale)?;
    let scale = f64::from(p.unit_scale);
    let v: Vec<[f64; 3]> = vertices
        .iter()
        .map(|q| q.map(|c| f64::from(c) * scale))
        .collect();
    let MeshPixelMode::Vertices { order } = &p.mode else {
        return Err(ModelError::Unsupported);
    };
    let idx: Vec<usize> = match order {
        VertexOrder::FileOrder => (0..v.len()).collect(),
        VertexOrder::Path(path) => {
            if let Some(bad) = path.iter().find(|i| **i as usize >= v.len()) {
                return Err(invalid(format!(
                    "path vertex {bad} is out of range (the mesh has {} vertices)",
                    v.len()
                )));
            }
            path.iter().map(|i| *i as usize).collect()
        }
        VertexOrder::NearestNeighbourChain { start } => {
            if *start as usize >= v.len() {
                return Err(invalid(format!(
                    "chain start {start} is out of range (the mesh has {} vertices)",
                    v.len()
                )));
            }
            nn_chain(&v, *start as usize)
        }
    };
    let n = u32_len(&idx);
    check_count("mesh vertices", n, MAX_NODES_PER_PROP)?;
    let pos: Vec<[f64; 3]> = idx.iter().map(|&i| v[i]).collect();
    let g = geometry(
        &pos,
        false,
        equal_strings(n, 1),
        runs([n], false),
        n,
        1,
        (0..n).map(|i| [i, 0]).collect(),
    )?;
    Ok((g, idx))
}

#[cfg(test)]
#[path = "models_tests.rs"]
mod tests;
