//! 03 §5.4–§5.17 parametric model parameters added in M1e (Arc … Mesh) and the matrix panel
//! tiling of §5.6. Data only: the generators live in `lux-stage` (`lux_stage::models`).
//! Re-exported through [`super::stage`] so every stage type keeps one import path.
//!
//! **Owner:** stage agent (M1e). Every struct accepts `{}` (all fields have serde defaults that
//! match the spec's default column), so a model can be created with only the fields a user
//! changed. Validation (03 §5.18, codes `S01xx`) happens in the generators and in the L2 checks
//! of the stage command handlers, never at deserialisation.

use lux_core::id::AssetId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::stage::{Corner, Orientation, Spacing, StringLayout};
use crate::json_schema as js;

/// Direction of travel around a circle, viewed from +Z (or from above for trees).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum Winding {
    /// Counter-clockwise.
    Ccw,
    /// Clockwise.
    #[default]
    Cw,
}

/// Arches (03 §5.4): `arches` identical elliptical arcs side by side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ArcParams {
    /// Number of arches (≥ 1).
    pub arches: u32,
    /// Nodes per arch (≥ 1).
    pub nodes_per_arch: u32,
    /// Angular span of each arch in degrees (1..=360).
    pub arc_deg: f32,
    /// Width of one arch in metres.
    pub width_m: f32,
    /// Height of one arch in metres (apex above the feet).
    pub height_m: f32,
    /// Gap between arches in metres.
    pub gap_m: f32,
    /// Node spacing along each arc.
    pub spacing: Spacing,
    /// Concentric layers per arch (xLights "layered arches"; 03 §5.4 VERIFY).
    pub layers: u32,
}

impl Default for ArcParams {
    fn default() -> Self {
        Self {
            arches: 1,
            nodes_per_arch: 50,
            arc_deg: 180.0,
            width_m: 2.0,
            height_m: 1.0,
            gap_m: 0.2,
            spacing: Spacing::Centers,
            layers: 1,
        }
    }
}

/// Circle / ring (03 §5.5); also the payload of `Wreath` (§5.11).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CircleParams {
    /// Node counts per ring, outermost first (each ≥ 1, at least one ring).
    pub rings: Vec<u32>,
    /// Outer diameter in metres.
    pub outer_diameter_m: f32,
    /// Innermost ring radius / outer radius (rings evenly spaced in radius).
    pub inner_ratio: f32,
    /// Angle of node 0 in degrees (90 = top).
    pub start_angle_deg: f32,
    /// Winding.
    pub winding: Winding,
    /// Wire starts at the innermost ring.
    pub inside_out: bool,
    /// Spacing (`Centers` offsets by half a step).
    pub spacing: Spacing,
}

impl Default for CircleParams {
    fn default() -> Self {
        Self {
            rings: vec![50],
            outer_diameter_m: 1.0,
            inner_ratio: 0.3,
            start_angle_deg: 90.0,
            winding: Winding::Cw,
            inside_out: false,
            spacing: Spacing::Centers,
        }
    }
}

/// Wiring of a rectangular grid of `w × h` cells (one matrix panel, or the panel chain over
/// the panel grid; 03 §5.6 "Panel tiling").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct MatrixWiring {
    /// Width in cells (≥ 1).
    pub w: u32,
    /// Height in cells (≥ 1).
    pub h: u32,
    /// Strands are rows or columns.
    pub orientation: Orientation,
    /// Corner of cell 0.
    pub start: Corner,
    /// Serpentine wiring.
    pub zigzag: bool,
}

impl Default for MatrixWiring {
    fn default() -> Self {
        Self {
            w: 16,
            h: 16,
            orientation: Orientation::Horizontal,
            start: Corner::BottomLeft,
            zigzag: true,
        }
    }
}

/// A matrix built from identical panels (03 §5.6): node `n` → panel `n / (pw·ph)` placed by
/// `chain`, cell `n % (pw·ph)` placed by `panel`, rotated by `per_panel_rotation`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PanelTiling {
    /// Panel grid width (panels, ≥ 1).
    pub panels_x: u32,
    /// Panel grid height (panels, ≥ 1).
    pub panels_y: u32,
    /// Wiring inside one panel (`w × h` = panel size in pixels).
    pub panel: MatrixWiring,
    /// Order of the panels along the data chain (`w`/`h` ignored: the panel grid is
    /// `panels_x × panels_y`).
    pub chain: MatrixWiring,
    /// Quarter turns (0..=3) per panel, in chain order (irregular installs). `None` = all 0.
    pub per_panel_rotation: Option<Vec<u8>>,
}

/// Tree shape (03 §5.7).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TreeKind {
    /// Full cone around +Y.
    #[default]
    Round360,
    /// Flat tree in the XY plane.
    Flat,
    /// Ribbon tree (03 §5.7 VERIFY xLights geometry).
    Ribbon,
}

/// Which end of a vertical strand node 0 is at.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum VerticalStart {
    /// Bottom.
    #[default]
    Bottom,
    /// Top.
    Top,
}

/// Tree (03 §5.7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TreeParams {
    /// `strings × nodes_per_string × strands_per_string`.
    pub layout: StringLayout,
    /// Shape.
    pub kind: TreeKind,
    /// Height in metres.
    pub height_m: f32,
    /// Base diameter in metres.
    pub base_diameter_m: f32,
    /// Top radius / base radius (0 = cone apex).
    pub top_ratio: f32,
    /// Angular coverage in degrees.
    pub degrees: f32,
    /// Rotation of the first strand in degrees.
    pub rotation_deg: f32,
    /// Full turns each strand twists bottom → top.
    pub spiral_turns: f32,
    /// Where strand 0's first node is.
    pub start: VerticalStart,
    /// Alternating strand direction.
    pub zigzag: bool,
    /// Strand order around the tree, seen from above.
    pub winding: Winding,
}

impl Default for TreeParams {
    fn default() -> Self {
        Self {
            layout: StringLayout::default(),
            kind: TreeKind::Round360,
            height_m: 3.0,
            base_diameter_m: 2.0,
            top_ratio: 0.0,
            degrees: 360.0,
            rotation_deg: 0.0,
            spiral_turns: 0.0,
            start: VerticalStart::Bottom,
            zigzag: true,
            winding: Winding::Ccw,
        }
    }
}

/// Star (03 §5.8).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct StarParams {
    /// Star points (≥ 2).
    pub points: u32,
    /// Nodes per layer along the outline (used when `layer_nodes` is `None`).
    pub nodes: u32,
    /// Relative sizes of concentric stars, outer first (each in `(0, 1]`).
    pub layers: Vec<f32>,
    /// Explicit node count per layer (same length as `layers`).
    pub layer_nodes: Option<Vec<u32>>,
    /// Outer diameter in metres.
    pub outer_diameter_m: f32,
    /// Inner vertex radius / outer radius.
    pub inner_ratio: f32,
    /// Outline vertex of node 0 (0 = top outer vertex; vertices alternate outer/inner in
    /// `winding` order). xLights "Starting Location" names map onto this index (VERIFY list).
    pub start_vertex: u32,
    /// Winding.
    pub winding: Winding,
}

impl Default for StarParams {
    fn default() -> Self {
        Self {
            points: 5,
            nodes: 100,
            layers: vec![1.0],
            layer_nodes: None,
            outer_diameter_m: 1.0,
            inner_ratio: 0.382,
            start_vertex: 0,
            winding: Winding::Cw,
        }
    }
}

/// Spinner (03 §5.9). `layout.strands_per_string` is the arm count per string.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SpinnerParams {
    /// `strings × nodes_per_string × arms_per_string`.
    pub layout: StringLayout,
    /// Diameter in metres.
    pub diameter_m: f32,
    /// Inner radius fraction where arms start.
    pub hollow: f32,
    /// Angular coverage of all arms in degrees.
    pub arc_deg: f32,
    /// Angle of arm 0 in degrees.
    pub start_angle_deg: f32,
    /// Odd arms run inward.
    pub zigzag: bool,
    /// Winding.
    pub winding: Winding,
}

impl Default for SpinnerParams {
    fn default() -> Self {
        Self {
            layout: StringLayout {
                strings: 1,
                nodes_per_string: 60,
                strands_per_string: 6,
            },
            diameter_m: 1.0,
            hollow: 0.2,
            arc_deg: 360.0,
            start_angle_deg: 90.0,
            zigzag: false,
            winding: Winding::Cw,
        }
    }
}

/// How an icicle drop is wired (03 §5.10, VERIFY against xLights).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DropPath {
    /// Down and back up: `2·d` nodes per drop.
    DownUp,
    /// Down only; data jumps back to the top: `d` nodes per drop.
    #[default]
    DownOnly,
}

/// Icicles (03 §5.10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct IciclesParams {
    /// Strings (≥ 1), laid out side by side.
    pub strings: u32,
    /// Nodes per string.
    pub nodes_per_string: u32,
    /// Node counts per drop, cycled (each ≥ 1, non-empty).
    pub drop_pattern: Vec<u32>,
    /// Horizontal span of one string in metres.
    pub width_m: f32,
    /// Length of the longest drop in metres.
    pub max_drop_m: f32,
    /// Drop wiring.
    pub drop_path: DropPath,
    /// Horizontal distance between drops (`None` = derived from width and drop count).
    pub drop_spacing_m: Option<f32>,
}

impl Default for IciclesParams {
    fn default() -> Self {
        Self {
            strings: 1,
            nodes_per_string: 100,
            drop_pattern: vec![3, 4, 5, 4],
            width_m: 3.0,
            max_drop_m: 0.4,
            drop_path: DropPath::DownOnly,
            drop_spacing_m: None,
        }
    }
}

/// Window frame (03 §5.11): rectangle perimeter, four strands (top, right, bottom, left).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct WindowFrameParams {
    /// Nodes along the top.
    pub top: u32,
    /// Nodes along each side.
    pub sides: u32,
    /// Nodes along the bottom (0 = open bottom).
    pub bottom: u32,
    /// Width in metres.
    pub width_m: f32,
    /// Height in metres.
    pub height_m: f32,
    /// Corner of node 0.
    pub start: Corner,
    /// Direction around the perimeter.
    pub winding: Winding,
}

impl Default for WindowFrameParams {
    fn default() -> Self {
        Self {
            top: 30,
            sides: 40,
            bottom: 30,
            width_m: 1.0,
            height_m: 1.3,
            start: Corner::BottomLeft,
            winding: Winding::Cw,
        }
    }
}

/// Candy canes (03 §5.11): shaft line + half-circle hook, spaced by arc length.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CandyCaneParams {
    /// Canes (≥ 1).
    pub canes: u32,
    /// Nodes per cane (≥ 1).
    pub nodes_per_cane: u32,
    /// Height in metres.
    pub height_m: f32,
    /// Hook width / height.
    pub hook_ratio: f32,
    /// Hook opens to the other side.
    pub reverse_hook: bool,
    /// Gap between canes in metres.
    pub gap_m: f32,
}

impl Default for CandyCaneParams {
    fn default() -> Self {
        Self {
            canes: 1,
            nodes_per_cane: 50,
            height_m: 1.0,
            hook_ratio: 0.4,
            reverse_hook: false,
            gap_m: 0.2,
        }
    }
}

/// A polyline vertex (03 §5.12), local metres. Bézier handles are absolute local positions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PolyVertex {
    /// Position.
    pub p: [f32; 3],
    /// Incoming handle.
    pub handle_in: Option<[f32; 3]>,
    /// Outgoing handle.
    pub handle_out: Option<[f32; 3]>,
    /// The segment after this vertex has no nodes (data jumps).
    pub break_after: bool,
}

/// How polyline nodes are distributed (03 §5.12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum NodeAssignment {
    /// Uniform by arc length over all lit segments.
    Total {
        /// Node count.
        nodes: u32,
    },
    /// Exact count per lit segment.
    PerSegment {
        /// Node counts.
        nodes: Vec<u32>,
    },
    /// Count derived from length.
    Pitch {
        /// Pitch in metres.
        pitch_m: f32,
    },
}

impl Default for NodeAssignment {
    fn default() -> Self {
        Self::Total { nodes: 50 }
    }
}

/// Nodes at polyline corners.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum CornerMode {
    /// One node exactly at the corner, shared by both segments.
    Shared,
    /// No node at corners.
    #[default]
    None,
    /// A node at the end of one segment and at the start of the next.
    Both,
}

/// Polyline (03 §5.12).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PolylineParams {
    /// Vertices (≥ 2).
    pub vertices: Vec<PolyVertex>,
    /// Node distribution.
    pub node_assignment: NodeAssignment,
    /// Corner nodes.
    pub corner_nodes: CornerMode,
    /// String split as node counts (empty = one string).
    pub strings: Vec<u32>,
}

/// One cell of a sparse custom grid (0-based coordinates, 1-based node number).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct GridCell {
    /// Column.
    pub x: u32,
    /// Row (0 = top, xLights text order).
    pub y: u32,
    /// Layer.
    pub z: u32,
    /// Node number, 1-based.
    pub node: u32,
}

/// Cells of a custom grid (03 §5.13).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum GridCells {
    /// `depth × height × width` node numbers (1-based, 0 = empty), row 0 = top; ≤ 4 M cells.
    Dense(Vec<u32>),
    /// Explicit cells.
    Sparse(Vec<GridCell>),
}

impl Default for GridCells {
    fn default() -> Self {
        Self::Sparse(Vec::new())
    }
}

/// Custom grid, xLights `CustomModel` style (03 §5.13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CustomGridParams {
    /// Width in cells.
    pub width: u32,
    /// Height in cells.
    pub height: u32,
    /// Layers (≥ 1).
    pub depth: u32,
    /// Cells.
    pub cells: GridCells,
    /// Physical cell pitch (x, y, layer z) in metres.
    pub cell_size_m: [f32; 3],
    /// Node count (default: the largest node number in the grid).
    pub node_count: Option<u32>,
    /// String split as node counts (empty = one string).
    pub strings: Vec<u32>,
    /// Strand lengths in node order (`None` = one strand).
    pub strand_hint: Option<Vec<u32>>,
}

impl Default for CustomGridParams {
    fn default() -> Self {
        Self {
            width: 1,
            height: 1,
            depth: 1,
            cells: GridCells::default(),
            cell_size_m: [0.0333; 3],
            node_count: None,
            strings: Vec::new(),
            strand_hint: None,
        }
    }
}

/// A coordinate axis.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub enum Axis {
    /// X.
    #[default]
    X,
    /// Y.
    Y,
    /// Z.
    Z,
}

/// Start corner of a cube: which end of each axis node 0 is at.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Corner3 {
    /// Starts at max x.
    pub x_max: bool,
    /// Starts at max y.
    pub y_max: bool,
    /// Starts at max z (front).
    pub z_max: bool,
}

/// Cube wiring (03 §5.14).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CubeWiring {
    /// Axis along which strands run.
    pub strand_axis: Axis,
    /// Axis along which layers stack (≠ `strand_axis`).
    pub layer_axis: Axis,
    /// Start corner.
    pub start: Corner3,
    /// Serpentine strands within a layer.
    pub zigzag_strands: bool,
    /// Serpentine layers.
    pub zigzag_layers: bool,
}

impl Default for CubeWiring {
    fn default() -> Self {
        Self {
            strand_axis: Axis::X,
            layer_axis: Axis::Z,
            start: Corner3::default(),
            zigzag_strands: true,
            zigzag_layers: false,
        }
    }
}

/// Cube / 3D matrix (03 §5.14).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CubeParams {
    /// Nodes along X.
    pub width: u32,
    /// Nodes along Y.
    pub height: u32,
    /// Nodes along Z.
    pub depth: u32,
    /// Strings (equal split of the node sequence, remainder on the last).
    pub strings: u32,
    /// Wiring.
    pub wiring: CubeWiring,
    /// Pitch per axis in metres.
    pub pitch_m: [f32; 3],
}

impl Default for CubeParams {
    fn default() -> Self {
        Self {
            width: 8,
            height: 8,
            depth: 8,
            strings: 1,
            wiring: CubeWiring::default(),
            pitch_m: [0.05; 3],
        }
    }
}

/// Nodes per sphere ring.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RingNodes {
    /// Same count on every ring.
    Constant(u32),
    /// Per ring, top first (length = `rings`).
    PerRing(Vec<u32>),
}

impl Default for RingNodes {
    fn default() -> Self {
        Self::Constant(20)
    }
}

/// Sphere (03 §5.15).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct SphereParams {
    /// Latitude bands (≥ 1).
    pub rings: u32,
    /// Nodes per ring.
    pub nodes: RingNodes,
    /// Diameter in metres.
    pub diameter_m: f32,
    /// Where node 0 is.
    pub start: VerticalStart,
    /// Winding (seen from +Y).
    pub winding: Winding,
    /// Alternate ring direction.
    pub zigzag: bool,
}

impl Default for SphereParams {
    fn default() -> Self {
        Self {
            rings: 10,
            nodes: RingNodes::default(),
            diameter_m: 1.0,
            start: VerticalStart::Top,
            winding: Winding::Cw,
            zigzag: false,
        }
    }
}

/// Point positions of a point cloud (03 §5.16), per node in wire order. `None` = unknown
/// position (hidden node).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum PointData {
    /// Inline (≤ 4096 points; larger clouds use an asset, L2 `S0120`).
    Inline(Vec<Option<[f32; 3]>>),
    /// `.lxpts` binary asset (03 §19.3).
    Asset(#[schemars(with = "js::Ulid")] AssetId),
}

impl Default for PointData {
    fn default() -> Self {
        Self::Inline(Vec::new())
    }
}

/// Native buffer of a point cloud.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
pub enum PointNative {
    /// Rasterise the front projection with this cell size (metres).
    ProjectFront {
        /// Cell size in metres.
        cell_m: f32,
    },
    /// `W = node_count, H = 1`, `x` = wire index.
    #[default]
    Index,
    /// Explicit `(x, y)` per node.
    Explicit(Vec<[u32; 2]>),
}

/// Where the points came from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PointProvenance {
    /// Typed or drawn.
    #[default]
    Manual,
    /// CSV / JSON point list import (03 §14.4).
    Csv,
    /// Camera scan (08, M5).
    Scan {
        /// Scan session id.
        scan_id: String,
    },
}

/// Point cloud (03 §5.16).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct PointCloudParams {
    /// Positions per node (local metres).
    pub points: PointData,
    /// Per-node unit normals (same length as the points; `None` = no normals).
    pub normals: Option<Vec<[f32; 3]>>,
    /// Strand lengths in node order (`None` = auto, 03 §5.16.1).
    pub strands: Option<Vec<u32>>,
    /// String split as node counts (empty = one string).
    pub strings: Vec<u32>,
    /// Native buffer.
    pub native: PointNative,
    /// Provenance.
    pub provenance: PointProvenance,
}

/// Node order of a `Vertices` mesh prop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum VertexOrder {
    /// Order of (deduplicated) vertices in the file.
    #[default]
    FileOrder,
    /// Explicit vertex indices.
    Path(Vec<u32>),
    /// Greedy nearest-neighbour chain from `start`.
    NearestNeighbourChain {
        /// First vertex.
        start: u32,
    },
}

/// How a mesh becomes pixels (03 §5.17). M1: `Vertices`; `SurfaceSampled` and `Lines` are M3.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum MeshPixelMode {
    /// Each vertex (deduplicated by position within 0.1 mm) is a node.
    Vertices {
        /// Node order.
        #[serde(default)]
        order: VertexOrder,
    },
}

impl Default for MeshPixelMode {
    fn default() -> Self {
        Self::Vertices {
            order: VertexOrder::FileOrder,
        }
    }
}

/// Imported mesh prop (03 §5.17).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MeshPropParams {
    /// glTF 2.0 / OBJ / PLY asset.
    #[schemars(with = "js::Ulid")]
    pub asset: AssetId,
    /// Mesh index for multi-mesh files.
    #[serde(default)]
    pub mesh_index: u32,
    /// Pixel mode.
    #[serde(default)]
    pub mode: MeshPixelMode,
    /// File units → metres (glTF is metres; OBJ/PLY are unitless).
    #[serde(default = "one_f32")]
    pub unit_scale: f32,
}

fn one_f32() -> f32 {
    1.0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn every_param_struct_accepts_an_empty_object() {
        let a: ArcParams = serde_json::from_str("{}").unwrap();
        assert_eq!(a, ArcParams::default());
        let c: CircleParams = serde_json::from_str("{}").unwrap();
        assert_eq!(c.rings, vec![50]);
        let t: TreeParams = serde_json::from_str("{}").unwrap();
        assert_eq!(t.winding, Winding::Ccw);
        let s: SpinnerParams = serde_json::from_str("{}").unwrap();
        assert_eq!(s.layout.strands_per_string, 6);
        let _: StarParams = serde_json::from_str("{}").unwrap();
        let _: IciclesParams = serde_json::from_str("{}").unwrap();
        let _: WindowFrameParams = serde_json::from_str("{}").unwrap();
        let _: CandyCaneParams = serde_json::from_str("{}").unwrap();
        let _: PolylineParams = serde_json::from_str("{}").unwrap();
        let _: CustomGridParams = serde_json::from_str("{}").unwrap();
        let _: CubeParams = serde_json::from_str("{}").unwrap();
        let _: SphereParams = serde_json::from_str("{}").unwrap();
        let _: PointCloudParams = serde_json::from_str("{}").unwrap();
        let _: PanelTiling = serde_json::from_str("{}").unwrap();
    }
}
