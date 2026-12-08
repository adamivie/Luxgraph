//! Prop geometry generators (03 §5): pure functions from model params to [`PropGeometry`].
//!
//! M0 models: [`Line`](PropModel::Line) (03 §5.3) and [`Matrix`](PropModel::Matrix) (03 §5.6).
//! Generated geometry lies in the prop's local XY plane, facing +Z, centred on the model's
//! bounding box, in metres (03 §3). Generators use only IEEE arithmetic (no trig, no fast
//! math), so results are bit-identical on every platform (G6).
//!
//! [`generate`] returns geometry in *model* node order. [`prop_geometry`] additionally applies
//! the prop's `hidden_nodes` (NaN position) and `reverse` (03 §6.4), returning geometry in
//! *wire* order: index `w` is the `w`-th node on the wire, strings are listed in wire order and
//! strands keep their visual direction (their `step` becomes −1).

use std::sync::Arc;

use lux_core::id::AssetId;
use lux_model::doc::stage::{
    Corner, LineParams, MatrixParams, Orientation, PointCloudParams, PointData, Prop, PropModel,
    Spacing,
};
use smallvec::SmallVec;

use crate::models;

/// Per-prop node limit (03 §5.18).
pub const MAX_NODES_PER_PROP: u32 = 1_048_576;
/// Default matrix pixel pitch in metres (03 §5.6).
pub const DEFAULT_PITCH_M: f32 = 0.0333;
/// Largest accepted dimension in metres (03 §5.18: ≤ 10 km).
pub const MAX_DIMENSION_M: f32 = 10_000.0;
/// Native-buffer coordinate of a hidden node.
pub const HIDDEN_XY: [u32; 2] = [u32::MAX, u32::MAX];

/// Wire range of one physical string.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct StringSpan {
    /// First wire node.
    pub first_node: u32,
    /// Node count.
    pub len: u32,
}

impl StringSpan {
    /// One past the last node.
    #[must_use]
    pub const fn end(&self) -> u32 {
        self.first_node + self.len
    }
}

/// Node list of a visual strand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrandNodes {
    /// Arithmetic run of wire nodes.
    Range {
        /// First wire node (visual start).
        first: u32,
        /// Count.
        len: u32,
        /// +1 or −1.
        step: i8,
    },
    /// Explicit wire node list in visual order.
    List(Box<[u32]>),
}

impl StrandNodes {
    /// Number of nodes (hidden included).
    #[must_use]
    pub fn len(&self) -> u32 {
        match self {
            Self::Range { len, .. } => *len,
            Self::List(l) => u32::try_from(l.len()).unwrap_or(u32::MAX),
        }
    }

    /// True if the strand has no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Wire nodes in visual order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        let (range, list) = match self {
            Self::Range { first, len, step } => (Some((*first, *len, *step)), None),
            Self::List(l) => (None, Some(l.iter().copied())),
        };
        let range_iter = range.into_iter().flat_map(|(first, len, step)| {
            (0..len).map(move |k| {
                if step >= 0 {
                    first.wrapping_add(k)
                } else {
                    first.wrapping_sub(k)
                }
            })
        });
        range_iter.chain(list.into_iter().flatten())
    }
}

/// A visual strand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StrandSpan {
    /// Nodes.
    pub nodes: StrandNodes,
    /// Ring (neighbour wraps).
    pub closed: bool,
}

/// Native (default) 2-D buffer of a prop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeBuffer {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// Per wire node `(x, y)`; [`HIDDEN_XY`] for hidden nodes.
    pub xy: Box<[[u32; 2]]>,
}

/// Generator output (03 §5.1). Invariants G1–G6 are property-tested.
#[derive(Clone, Debug, PartialEq)]
pub struct PropGeometry {
    /// Wire nodes including hidden.
    pub node_count: u32,
    /// String partition of `[0, node_count)` in wire order.
    pub strings: SmallVec<[StringSpan; 4]>,
    /// Local positions (NaN for hidden nodes).
    pub local_pos: Box<[[f32; 3]]>,
    /// Visual strands.
    pub strands: Box<[StrandSpan]>,
    /// Native buffer.
    pub native: NativeBuffer,
    /// Texture coordinates per node from the model's source (mesh UVs, 03 §5.17), in the
    /// same order as `local_pos`; `NaN` for a node without any. `None` for models without
    /// texture coordinates.
    pub uv: Option<Box<[[f32; 2]]>>,
}

impl PropGeometry {
    /// True if node `n` is hidden (no position; dark on the wire).
    #[must_use]
    pub fn is_hidden(&self, n: u32) -> bool {
        self.local_pos
            .get(n as usize)
            .is_none_or(|p| p.iter().any(|c| c.is_nan()))
    }

    /// Number of nodes with a position (the prop's PixelTable rows).
    #[must_use]
    pub fn visible_count(&self) -> u32 {
        let n = self
            .local_pos
            .iter()
            .filter(|p| !p.iter().any(|c| c.is_nan()))
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }
}

/// Geometry generation error (diagnostic codes `S01xx`).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    /// A parameter is out of range.
    #[error("{code}: {message}")]
    Invalid {
        /// Diagnostic code: `S0102` (strands do not divide nodes) or `S0103` (other parameter
        /// out of range).
        code: &'static str,
        /// Message.
        message: String,
    },
    /// The model type is not implemented in this milestone.
    #[error("model type not supported yet")]
    Unsupported,
}

impl ModelError {
    /// Diagnostic code of the error.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid { code, .. } => code,
            Self::Unsupported => "S0112",
        }
    }
}

pub(crate) fn invalid(message: String) -> ModelError {
    ModelError::Invalid {
        code: "S0103",
        message,
    }
}

pub(crate) fn check_count(what: &str, v: u32, max: u32) -> Result<(), ModelError> {
    if v == 0 || v > max {
        return Err(invalid(format!("{what} = {v} is out of range 1..={max}")));
    }
    Ok(())
}

pub(crate) fn check_dim(what: &str, v: f32) -> Result<(), ModelError> {
    if !(v.is_finite() && v > 0.0 && v <= MAX_DIMENSION_M) {
        return Err(invalid(format!(
            "{what} = {v} must be finite, > 0 and ≤ {MAX_DIMENSION_M} m"
        )));
    }
    Ok(())
}

/// Read access to asset bytes for asset-backed models (`PointCloud` with
/// [`PointData::Asset`](lux_model::doc::stage::PointData::Asset), `Mesh`). The engine
/// implements it over its asset store; generators never perform I/O themselves.
pub trait AssetSource: Send + Sync {
    /// The bytes of asset `id`, if available.
    fn asset_bytes(&self, id: AssetId) -> Option<Arc<[u8]>>;
}

/// An [`AssetSource`] without assets: asset-backed models report `S0113`.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoAssets;

impl AssetSource for NoAssets {
    fn asset_bytes(&self, _id: AssetId) -> Option<Arc<[u8]>> {
        None
    }
}

/// Diagnostic code of an asset-backed model whose asset is missing or unreadable.
pub const ASSET_UNAVAILABLE: &str = "S0113";

/// True if the model reads an asset (its geometry depends on more than its parameters).
#[must_use]
pub fn uses_asset(model: &PropModel) -> bool {
    matches!(
        model,
        PropModel::Mesh(_)
            | PropModel::PointCloud(PointCloudParams {
                points: PointData::Asset(_),
                ..
            })
    )
}

/// Generates the geometry of `model` in model node order (pure, deterministic). Asset-backed
/// models fail with `S0113`; use [`generate_with`].
///
/// # Errors
/// [`ModelError`] for invalid parameters.
pub fn generate(model: &PropModel) -> Result<PropGeometry, ModelError> {
    generate_with(model, &NoAssets)
}

/// [`generate`] with asset access for `PointCloud` assets and `Mesh` props.
///
/// # Errors
/// [`ModelError`] for invalid parameters, missing or malformed assets (`S0113`).
pub fn generate_with(
    model: &PropModel,
    assets: &dyn AssetSource,
) -> Result<PropGeometry, ModelError> {
    match model {
        PropModel::Line(p) => line(p),
        PropModel::Matrix(p) => match &p.panels {
            Some(t) => models::panel_matrix(p, t),
            None => matrix(p),
        },
        PropModel::Arches(p) => models::arches(p),
        PropModel::Circle(p) | PropModel::Wreath(p) => models::circle(p),
        PropModel::Tree(p) => models::tree(p),
        PropModel::Star(p) => models::star(p),
        PropModel::Spinner(p) => models::spinner(p),
        PropModel::Icicles(p) => models::icicles(p),
        PropModel::WindowFrame(p) => models::window_frame(p),
        PropModel::CandyCane(p) => models::candy_cane(p),
        PropModel::Polyline(p) => models::polyline(p),
        PropModel::CustomGrid(p) => models::custom_grid(p),
        PropModel::Cube(p) => models::cube(p),
        PropModel::Sphere(p) => models::sphere(p),
        PropModel::PointCloud(p) => match &p.points {
            PointData::Inline(_) => models::point_cloud(p),
            PointData::Asset(id) => {
                let bytes = assets.asset_bytes(*id).ok_or_else(|| asset_missing(*id))?;
                let points =
                    crate::points::decode_lxpts(&bytes).map_err(|e| ModelError::Invalid {
                        code: ASSET_UNAVAILABLE,
                        message: format!("point asset {id}: {e}"),
                    })?;
                let inline = PointCloudParams {
                    points: PointData::Inline(points),
                    ..p.clone()
                };
                models::point_cloud(&inline)
            }
        },
        PropModel::Mesh(p) => {
            let bytes = assets
                .asset_bytes(p.asset)
                .ok_or_else(|| asset_missing(p.asset))?;
            let vertices =
                crate::mesh::load_mesh(&bytes, p.mesh_index).map_err(|e| ModelError::Invalid {
                    code: ASSET_UNAVAILABLE,
                    message: format!("mesh asset {}: {e}", p.asset),
                })?;
            models::mesh_vertices(p, &vertices)
        }
        _ => Err(ModelError::Unsupported),
    }
}

fn asset_missing(id: AssetId) -> ModelError {
    ModelError::Invalid {
        code: ASSET_UNAVAILABLE,
        message: format!("asset {id} is not available"),
    }
}

/// Generates and applies `prop.hidden_nodes` (model node indices) and `prop.reverse`, returning
/// geometry in wire order (see the module docs).
///
/// # Errors
/// As [`generate`].
pub fn prop_geometry(prop: &Prop) -> Result<PropGeometry, ModelError> {
    prop_geometry_with(prop, &NoAssets)
}

/// [`prop_geometry`] with asset access.
///
/// # Errors
/// As [`generate_with`].
pub fn prop_geometry_with(
    prop: &Prop,
    assets: &dyn AssetSource,
) -> Result<PropGeometry, ModelError> {
    let mut g = generate_with(&prop.model, assets)?;
    if !prop.hidden_nodes.is_empty() {
        for r in &prop.hidden_nodes.0 {
            let end = r.end.min(g.node_count);
            for n in r.start.min(end)..end {
                g.local_pos[n as usize] = [f32::NAN; 3];
                g.native.xy[n as usize] = HIDDEN_XY;
            }
        }
    }
    if prop.reverse {
        g = reversed(g);
    }
    Ok(g)
}

/// Re-indexes geometry from model order to wire order for a reversed prop (03 §6.4).
fn reversed(g: PropGeometry) -> PropGeometry {
    let n = g.node_count;
    let wire = |m: u32| n - 1 - m;
    let mut local_pos = g.local_pos;
    local_pos.reverse();
    let mut xy = g.native.xy;
    xy.reverse();
    let uv = g.uv.map(|mut uv| {
        uv.reverse();
        uv
    });
    let strings = g
        .strings
        .iter()
        .rev()
        .map(|s| StringSpan {
            first_node: n - s.end(),
            len: s.len,
        })
        .collect();
    let strands = g
        .strands
        .iter()
        .map(|s| StrandSpan {
            nodes: match &s.nodes {
                StrandNodes::Range { first, len, step } if *len > 0 => StrandNodes::Range {
                    first: wire(*first),
                    len: *len,
                    step: -*step,
                },
                StrandNodes::Range { .. } => s.nodes.clone(),
                StrandNodes::List(l) => StrandNodes::List(l.iter().map(|&m| wire(m)).collect()),
            },
            closed: s.closed,
        })
        .collect();
    PropGeometry {
        node_count: n,
        strings,
        local_pos,
        strands,
        native: NativeBuffer {
            w: g.native.w,
            h: g.native.h,
            xy,
        },
        uv,
    }
}

/// Line (03 §5.3): from `(-L/2, 0, 0)` to `(+L/2, 0, 0)`, one strand per string.
fn line(p: &LineParams) -> Result<PropGeometry, ModelError> {
    check_count("nodes", p.nodes, MAX_NODES_PER_PROP)?;
    check_count("strings", p.strings, p.nodes)?;
    check_dim("length_m", p.length_m)?;
    let n = p.nodes;
    let len = f64::from(p.length_m);
    let local_pos: Box<[[f32; 3]]> = (0..n)
        .map(|i| {
            let i = f64::from(i);
            let nn = f64::from(n);
            let x = match p.spacing {
                Spacing::Centers => -len / 2.0 + len * (i + 0.5) / nn,
                Spacing::Endpoints if n == 1 => 0.0,
                Spacing::Endpoints => -len / 2.0 + len * i / (nn - 1.0),
            };
            let x = x as f32;
            [x, 0.0, 0.0]
        })
        .collect();
    let base = n / p.strings;
    let strings: SmallVec<[StringSpan; 4]> = (0..p.strings)
        .map(|k| StringSpan {
            first_node: k * base,
            len: if k + 1 == p.strings {
                n - k * base
            } else {
                base
            },
        })
        .collect();
    let strands = strings
        .iter()
        .map(|s| StrandSpan {
            nodes: StrandNodes::Range {
                first: s.first_node,
                len: s.len,
                step: 1,
            },
            closed: false,
        })
        .collect();
    Ok(PropGeometry {
        node_count: n,
        strings,
        local_pos,
        strands,
        native: NativeBuffer {
            w: n,
            h: 1,
            xy: (0..n).map(|i| [i, 0]).collect(),
        },
        uv: None,
    })
}

/// Derived grid of a matrix: strand count, nodes per strand, buffer size.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MatrixGrid {
    /// Strands `S = strings · strands_per_string`.
    pub strands: u32,
    /// Nodes per strand `L = nodes_per_string / strands_per_string`.
    pub per_strand: u32,
    /// Native width.
    pub w: u32,
    /// Native height.
    pub h: u32,
}

impl MatrixGrid {
    /// Validates the string layout and derives the grid (03 §5.6, §5.18).
    ///
    /// # Errors
    /// `S0102` when strands do not divide nodes, `S0103` for out-of-range counts.
    pub fn new(p: &MatrixParams) -> Result<Self, ModelError> {
        let l = p.layout;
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
        let total = l
            .strings
            .checked_mul(l.nodes_per_string)
            .filter(|t| *t <= MAX_NODES_PER_PROP)
            .ok_or_else(|| {
                invalid(format!(
                    "{} strings × {} nodes exceeds {MAX_NODES_PER_PROP} nodes per prop",
                    l.strings, l.nodes_per_string
                ))
            })?;
        let strands = l.strings * l.strands_per_string;
        let per_strand = l.nodes_per_string / l.strands_per_string;
        debug_assert_eq!(strands * per_strand, total);
        let (w, h) = match p.orientation {
            Orientation::Horizontal => (per_strand, strands),
            Orientation::Vertical => (strands, per_strand),
        };
        Ok(Self {
            strands,
            per_strand,
            w,
            h,
        })
    }

    /// Native-buffer `(x, y)` of wire node `n` (03 §5.6 `matrix_xy`; origin bottom-left).
    #[must_use]
    pub fn xy(&self, p: &MatrixParams, n: u32) -> [u32; 2] {
        let s = n / self.per_strand;
        let mut k = n % self.per_strand;
        if p.zigzag && s % 2 == 1 {
            k = self.per_strand - 1 - k;
        }
        let (mut x, mut y) = match p.orientation {
            Orientation::Horizontal => (k, s),
            Orientation::Vertical => (s, k),
        };
        if matches!(p.start, Corner::BottomRight | Corner::TopRight) {
            x = self.w - 1 - x;
        }
        if matches!(p.start, Corner::TopLeft | Corner::TopRight) {
            y = self.h - 1 - y;
        }
        [x, y]
    }
}

/// Physical size of a `w × h` matrix from `pitch_m` / `size_m` (03 §5.6).
pub(crate) fn matrix_size(p: &MatrixParams, w: u32, h: u32) -> Result<[f64; 2], ModelError> {
    let size = match (p.pitch_m, p.size_m) {
        (Some([px, py]), _) => {
            check_dim("pitch_m.x", px)?;
            check_dim("pitch_m.y", py)?;
            [f64::from(px) * f64::from(w), f64::from(py) * f64::from(h)]
        }
        (None, Some([sx, sy])) => {
            check_dim("size_m.x", sx)?;
            check_dim("size_m.y", sy)?;
            [f64::from(sx), f64::from(sy)]
        }
        (None, None) => [
            f64::from(DEFAULT_PITCH_M) * f64::from(w),
            f64::from(DEFAULT_PITCH_M) * f64::from(h),
        ],
    };
    if !(size[0] <= f64::from(MAX_DIMENSION_M) && size[1] <= f64::from(MAX_DIMENSION_M)) {
        return Err(invalid(format!(
            "matrix size {:.3} × {:.3} m exceeds {MAX_DIMENSION_M} m",
            size[0], size[1]
        )));
    }
    Ok(size)
}

/// Matrix (03 §5.6).
fn matrix(p: &MatrixParams) -> Result<PropGeometry, ModelError> {
    let grid = MatrixGrid::new(p)?;
    let size = matrix_size(p, grid.w, grid.h)?;
    let l = p.layout;
    let n = l.strings * l.nodes_per_string;
    let (w, h) = (f64::from(grid.w), f64::from(grid.h));
    let mut local_pos = Vec::with_capacity(n as usize);
    let mut xy = Vec::with_capacity(n as usize);
    for node in 0..n {
        let [x, y] = grid.xy(p, node);
        let px = ((f64::from(x) + 0.5) / w - 0.5) * size[0];
        let py = ((f64::from(y) + 0.5) / h - 0.5) * size[1];
        local_pos.push([px as f32, py as f32, 0.0]);
        xy.push([x, y]);
    }
    let strings = (0..l.strings)
        .map(|k| StringSpan {
            first_node: k * l.nodes_per_string,
            len: l.nodes_per_string,
        })
        .collect();
    let strands = (0..grid.strands)
        .map(|s| StrandSpan {
            nodes: StrandNodes::Range {
                first: s * grid.per_strand,
                len: grid.per_strand,
                step: 1,
            },
            closed: false,
        })
        .collect();
    Ok(PropGeometry {
        node_count: n,
        strings,
        local_pos: local_pos.into(),
        strands,
        native: NativeBuffer {
            w: grid.w,
            h: grid.h,
            xy: xy.into(),
        },
        uv: None,
    })
}

#[cfg(test)]
mod tests {
    use lux_model::doc::stage::{NodeRangeSet, StringLayout};
    use proptest::prelude::*;
    use smallvec::smallvec;

    use super::*;

    fn mp(
        strings: u32,
        nps: u32,
        sps: u32,
        orientation: Orientation,
        start: Corner,
        zigzag: bool,
    ) -> MatrixParams {
        MatrixParams {
            layout: StringLayout {
                strings,
                nodes_per_string: nps,
                strands_per_string: sps,
            },
            orientation,
            start,
            zigzag,
            size_m: None,
            pitch_m: None,
            panels: None,
        }
    }

    fn xy_table(p: &MatrixParams) -> Vec<[u32; 2]> {
        let g = matrix(p).unwrap();
        g.native.xy.to_vec()
    }

    /// 03 §20.1 worked example: Horizontal / BottomLeft / zigzag on a 4×3 grid.
    #[test]
    fn matrix_horizontal_bottom_left_zigzag() {
        let p = mp(3, 4, 1, Orientation::Horizontal, Corner::BottomLeft, true);
        let t = xy_table(&p);
        assert_eq!(t[0..4], [[0, 0], [1, 0], [2, 0], [3, 0]]);
        assert_eq!(t[4], [3, 1]);
        assert_eq!(t[7], [0, 1]);
        assert_eq!(t[8..12], [[0, 2], [1, 2], [2, 2], [3, 2]]);
    }

    /// Hand-written expected tables for every orientation × corner × zigzag on a 4×3 grid
    /// (W = 4, H = 3), strands_per_string = 1.
    #[test]
    fn matrix_wiring_tables() {
        use Corner::*;
        use Orientation::*;
        // (orientation, start, zigzag, expected xy of nodes 0..12)
        #[rustfmt::skip]
        let cases: &[(Orientation, Corner, bool, [[u32; 2]; 12])] = &[
            (Horizontal, BottomLeft, false, [[0,0],[1,0],[2,0],[3,0],[0,1],[1,1],[2,1],[3,1],[0,2],[1,2],[2,2],[3,2]]),
            (Horizontal, BottomRight, true, [[3,0],[2,0],[1,0],[0,0],[0,1],[1,1],[2,1],[3,1],[3,2],[2,2],[1,2],[0,2]]),
            (Horizontal, BottomRight, false, [[3,0],[2,0],[1,0],[0,0],[3,1],[2,1],[1,1],[0,1],[3,2],[2,2],[1,2],[0,2]]),
            (Horizontal, TopLeft, true, [[0,2],[1,2],[2,2],[3,2],[3,1],[2,1],[1,1],[0,1],[0,0],[1,0],[2,0],[3,0]]),
            (Horizontal, TopLeft, false, [[0,2],[1,2],[2,2],[3,2],[0,1],[1,1],[2,1],[3,1],[0,0],[1,0],[2,0],[3,0]]),
            (Horizontal, TopRight, true, [[3,2],[2,2],[1,2],[0,2],[0,1],[1,1],[2,1],[3,1],[3,0],[2,0],[1,0],[0,0]]),
            (Horizontal, TopRight, false, [[3,2],[2,2],[1,2],[0,2],[3,1],[2,1],[1,1],[0,1],[3,0],[2,0],[1,0],[0,0]]),
        ];
        for (o, c, z, expected) in cases {
            let p = mp(3, 4, 1, *o, *c, *z);
            assert_eq!(xy_table(&p), expected.to_vec(), "{o:?} {c:?} zigzag={z}");
        }
        // Vertical: strands are columns. 4 columns (strings) of 3 nodes → W = 4, H = 3.
        #[rustfmt::skip]
        let vertical: &[(Corner, bool, [[u32; 2]; 12])] = &[
            (BottomLeft, true, [[0,0],[0,1],[0,2],[1,2],[1,1],[1,0],[2,0],[2,1],[2,2],[3,2],[3,1],[3,0]]),
            (BottomLeft, false, [[0,0],[0,1],[0,2],[1,0],[1,1],[1,2],[2,0],[2,1],[2,2],[3,0],[3,1],[3,2]]),
            (BottomRight, true, [[3,0],[3,1],[3,2],[2,2],[2,1],[2,0],[1,0],[1,1],[1,2],[0,2],[0,1],[0,0]]),
            (TopLeft, true, [[0,2],[0,1],[0,0],[1,0],[1,1],[1,2],[2,2],[2,1],[2,0],[3,0],[3,1],[3,2]]),
            (TopRight, false, [[3,2],[3,1],[3,0],[2,2],[2,1],[2,0],[1,2],[1,1],[1,0],[0,2],[0,1],[0,0]]),
        ];
        for (c, z, expected) in vertical {
            let p = mp(4, 3, 1, Vertical, *c, *z);
            assert_eq!(xy_table(&p), expected.to_vec(), "Vertical {c:?} zigzag={z}");
        }
    }

    /// strands_per_string folds each string: 2 strings × 8 nodes × 2 strands = 4 strands of 4.
    #[test]
    fn matrix_strands_per_string() {
        let p = mp(2, 8, 2, Orientation::Horizontal, Corner::BottomLeft, true);
        let g = matrix(&p).unwrap();
        assert_eq!((g.native.w, g.native.h), (4, 4));
        assert_eq!(g.strings.len(), 2);
        assert_eq!(
            g.strings[1],
            StringSpan {
                first_node: 8,
                len: 8
            }
        );
        assert_eq!(g.strands.len(), 4);
        assert_eq!(g.native.xy[4], [3, 1]);
        assert_eq!(g.native.xy[8], [0, 2]);
        assert!(matches!(
            matrix(&mp(
                2,
                9,
                2,
                Orientation::Horizontal,
                Corner::BottomLeft,
                true
            )),
            Err(ModelError::Invalid { code: "S0102", .. })
        ));
    }

    #[test]
    fn matrix_positions_and_size() {
        let mut p = mp(2, 4, 1, Orientation::Horizontal, Corner::BottomLeft, false);
        p.size_m = Some([4.0, 2.0]);
        let g = matrix(&p).unwrap();
        // W = 4 → x centres at -1.5, -0.5, 0.5, 1.5; H = 2 → y at -0.5, 0.5.
        assert_eq!(g.local_pos[0], [-1.5, -0.5, 0.0]);
        assert_eq!(g.local_pos[7], [1.5, 0.5, 0.0]);
        p.pitch_m = Some([0.1, 0.2]);
        let g = matrix(&p).unwrap();
        assert!((g.local_pos[0][0] - -0.15).abs() < 1e-6);
        assert!((g.local_pos[0][1] - -0.1).abs() < 1e-6);
        p.pitch_m = None;
        p.size_m = None;
        let g = matrix(&p).unwrap();
        assert!((g.local_pos[3][0] - 1.5 * DEFAULT_PITCH_M).abs() < 1e-6);
    }

    #[test]
    fn line_positions_strings_and_spacing() {
        let mut p = LineParams {
            nodes: 10,
            strings: 3,
            length_m: 2.0,
            spacing: Spacing::Centers,
        };
        let g = line(&p).unwrap();
        assert_eq!(g.local_pos[0], [-0.9, 0.0, 0.0]);
        assert_eq!(g.local_pos[9], [0.9, 0.0, 0.0]);
        let lens: Vec<u32> = g.strings.iter().map(|s| s.len).collect();
        assert_eq!(lens, [3, 3, 4], "remainder on the last string");
        assert_eq!(g.strands.len(), 3);
        assert_eq!((g.native.w, g.native.h), (10, 1));
        p.spacing = Spacing::Endpoints;
        let g = line(&p).unwrap();
        assert_eq!(g.local_pos[0][0], -1.0);
        assert_eq!(g.local_pos[9][0], 1.0);
        p.nodes = 1;
        p.strings = 1;
        assert_eq!(line(&p).unwrap().local_pos[0], [0.0; 3]);
        p.strings = 2;
        assert!(line(&p).is_err(), "more strings than nodes");
        p.strings = 1;
        p.length_m = f32::NAN;
        assert!(line(&p).is_err());
    }

    fn prop(model: PropModel, hidden: NodeRangeSet, reverse: bool) -> Prop {
        Prop {
            id: "01JDA00000000000000000PR01".parse().unwrap(),
            name: "p".into(),
            model,
            transform: Default::default(),
            parent: None,
            color_model: Default::default(),
            lights_per_node: 1,
            reverse,
            hidden_nodes: hidden,
            tags: smallvec![],
            enabled: true,
            notes: String::new(),
            locked: false,
            buffer_style: None,
        }
    }

    #[test]
    fn reverse_and_hidden() {
        let model = PropModel::Line(LineParams {
            nodes: 6,
            strings: 2,
            length_m: 6.0,
            spacing: Spacing::Centers,
        });
        let fwd =
            prop_geometry(&prop(model.clone(), NodeRangeSet(smallvec![1..2]), false)).unwrap();
        let rev = prop_geometry(&prop(model, NodeRangeSet(smallvec![1..2]), true)).unwrap();
        assert!(fwd.is_hidden(1) && rev.is_hidden(4));
        assert_eq!(rev.visible_count(), 5);
        assert_eq!(rev.local_pos[0], fwd.local_pos[5]);
        assert_eq!(rev.native.xy[0], [5, 0]);
        assert_eq!(
            rev.strings.as_slice(),
            [
                StringSpan {
                    first_node: 0,
                    len: 3
                },
                StringSpan {
                    first_node: 3,
                    len: 3
                }
            ]
        );
        // Strand 0 (model nodes 0..3, visual left→right) is wire nodes 5, 4, 3.
        assert_eq!(rev.strands[0].nodes.iter().collect::<Vec<_>>(), [5, 4, 3]);
        assert_eq!(
            rev.strands[0].nodes,
            StrandNodes::Range {
                first: 5,
                len: 3,
                step: -1
            }
        );
    }

    fn check_invariants(g: &PropGeometry) -> Result<(), TestCaseError> {
        let n = g.node_count;
        // G1
        prop_assert_eq!(g.local_pos.len(), n as usize);
        prop_assert_eq!(g.native.xy.len(), n as usize);
        // G2
        let mut next = 0;
        for s in &g.strings {
            prop_assert_eq!(s.first_node, next);
            prop_assert!(s.len > 0);
            next = s.end();
        }
        prop_assert_eq!(next, n);
        // G3
        let mut owner = vec![0u32; n as usize];
        for s in &g.strands {
            for w in s.nodes.iter() {
                prop_assert!(w < n);
                owner[w as usize] += 1;
            }
        }
        for (w, c) in owner.iter().enumerate() {
            if !g.is_hidden(w as u32) {
                prop_assert_eq!(*c, 1, "node {} in {} strands", w, c);
            }
        }
        // G4 (injective for stock grids) + G5
        let mut seen = std::collections::HashSet::new();
        for (w, xy) in g.native.xy.iter().enumerate() {
            if g.is_hidden(w as u32) {
                continue;
            }
            prop_assert!(xy[0] < g.native.w && xy[1] < g.native.h);
            prop_assert!(seen.insert(*xy), "duplicate native coord {:?}", xy);
            prop_assert!(g.local_pos[w].iter().all(|c| c.is_finite()));
        }
        Ok(())
    }

    fn corner() -> impl Strategy<Value = Corner> {
        prop_oneof![
            Just(Corner::BottomLeft),
            Just(Corner::BottomRight),
            Just(Corner::TopLeft),
            Just(Corner::TopRight)
        ]
    }

    fn orientation() -> impl Strategy<Value = Orientation> {
        prop_oneof![Just(Orientation::Horizontal), Just(Orientation::Vertical)]
    }

    proptest! {
        /// 03 §20.3: node → (x, y) is a bijection onto the W×H grid, for every wiring.
        #[test]
        fn matrix_wiring_is_a_bijection(
            strings in 1u32..12, per_strand in 1u32..12, sps in 1u32..5,
            o in orientation(), c in corner(), z in any::<bool>(),
        ) {
            let p = mp(strings, per_strand * sps, sps, o, c, z);
            let g = matrix(&p).unwrap();
            prop_assert_eq!(g.native.w * g.native.h, g.node_count);
            let mut hit = vec![false; g.node_count as usize];
            for xy in &g.native.xy {
                let cell = (xy[1] * g.native.w + xy[0]) as usize;
                prop_assert!(!hit[cell], "cell {:?} hit twice", xy);
                hit[cell] = true;
            }
            prop_assert!(hit.iter().all(|h| *h));
            // Positions follow the buffer: x grows with buffer x, y with buffer y.
            for (n, xy) in g.native.xy.iter().enumerate() {
                let expect_x = ((f64::from(xy[0]) + 0.5) / f64::from(g.native.w) - 0.5)
                    * f64::from(DEFAULT_PITCH_M) * f64::from(g.native.w);
                prop_assert!((f64::from(g.local_pos[n][0]) - expect_x).abs() < 1e-5);
            }
            check_invariants(&g)?;
        }

        /// G1–G6 for random Line/Matrix props including hidden nodes and reverse.
        #[test]
        fn generator_invariants(
            is_matrix in any::<bool>(),
            a in 1u32..40, b in 1u32..8, sps in 1u32..4,
            o in orientation(), c in corner(), z in any::<bool>(),
            hidden in proptest::collection::vec((0u32..200, 0u32..10), 0..4),
            reverse in any::<bool>(),
        ) {
            let model = if is_matrix {
                PropModel::Matrix(mp(b, a * sps, sps, o, c, z))
            } else {
                PropModel::Line(LineParams { nodes: a * b, strings: b, length_m: 2.5, spacing: Spacing::Centers })
            };
            let hidden = NodeRangeSet(hidden.iter().map(|&(s, l)| s..s + l).collect());
            let p = prop(model, hidden, reverse);
            let g = prop_geometry(&p).unwrap();
            check_invariants(&g)?;
            // G6: deterministic, bit for bit (NaN != NaN, so compare bits).
            let again = prop_geometry(&p).unwrap();
            let bits = |g: &PropGeometry| -> Vec<[u32; 3]> {
                g.local_pos.iter().map(|p| p.map(f32::to_bits)).collect()
            };
            prop_assert_eq!(bits(&g), bits(&again));
            prop_assert_eq!(&g.strings, &again.strings);
            prop_assert_eq!(&g.strands, &again.strands);
            prop_assert_eq!(&g.native, &again.native);
        }
    }
}
