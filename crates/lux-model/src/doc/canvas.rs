//! 03 §8 buffer styles and §10 canvases (M1e). Data only: compiled tables live in
//! `lux_stage::buffer` / `lux_stage::canvas`; the WGSL sampling description consumed by M1d's
//! codegen is `lux_stage::canvas_wgsl`.
//!
//! **Owner:** stage agent (M1e). File: `stage/canvases.json` (03 §19.1).

use lux_core::id::CanvasId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::stage::{EmitterId, SelectionExpr};
use crate::json_schema as js;

/// Base of a per-prop buffer (03 §8.1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BufferBase {
    /// The model's native grid (`Line`: n × 1, `Matrix`: w × h, tree: strands × nodes, …).
    #[default]
    Native,
    /// Orthographic projection of world positions onto the XY plane (front view).
    Front,
    /// Projection onto the XZ plane (top view).
    Top,
    /// Projection onto the ZY plane (side view).
    Side,
    /// One row in wire order.
    Single,
}

/// Transform applied on top of the base grid (03 §8.2).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BufferTransform {
    /// None.
    #[default]
    None,
    /// 90° clockwise.
    Rotate90,
    /// 180°.
    Rotate180,
    /// 270° clockwise.
    Rotate270,
    /// Mirror horizontally.
    FlipH,
    /// Mirror vertically.
    FlipV,
}

/// Cell size for projected bases (03 §8.1).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CellSize {
    /// Median nearest-neighbour distance of the pixels (default).
    #[default]
    Auto,
    /// Fixed cell size in metres.
    Metres {
        /// Size.
        m: f32,
    },
    /// Fixed grid resolution (`w × h` cells over the bounds).
    Grid {
        /// Width.
        w: u32,
        /// Height.
        h: u32,
    },
}

/// How an emitter (or group / subprop) is presented as a 2D buffer to effects (03 §8).
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BufferStyle {
    /// Base.
    #[serde(default)]
    pub base: BufferBase,
    /// Transform.
    #[serde(default)]
    pub transform: BufferTransform,
    /// Cell size (projected bases only).
    #[serde(default)]
    pub cell: CellSize,
}

/// Orthonormal basis of a planar projection (03 §10.2).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ViewBasis {
    /// Plane origin (metres).
    pub origin: [f32; 3],
    /// u axis (unit).
    pub u: [f32; 3],
    /// v axis (unit).
    pub v: [f32; 3],
}

/// How a sphere maps to `uv` (03 §10.2).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SphereMapping {
    /// Equirectangular (longitude, latitude).
    #[default]
    Equirect,
    /// Octahedral.
    Octahedral,
}

/// Source of a custom per-pixel uv (03 §10.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CustomUvSource {
    /// Each member's native buffer coordinates, normalised.
    NativeBuffer,
    /// Explicit `uv` per pixel of the members, in canvas member order (wire order).
    Explicit {
        /// One `[u, v]` per pixel.
        uv: Vec<[f32; 2]>,
    },
    /// The texture coordinates of a mesh prop's vertices (03 §5.17, §10.2): each member
    /// pixel of `emitter` takes its vertex's uv; members of other emitters, and vertices the
    /// file gives no coordinates, are invalid (sampled as transparent).
    MeshUv {
        /// The mesh prop.
        emitter: EmitterId,
    },
}

/// Projection of 3D pixel positions to canvas `uv ∈ [0,1]²` (03 §10.2). Every variant has an
/// exact WGSL counterpart (`canvas_{k}_project`) emitted from `lux_stage::canvas_wgsl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasProjection {
    /// Orthographic onto a plane.
    Planar {
        /// Plane basis.
        basis: ViewBasis,
    },
    /// Perspective from an eye point.
    Perspective {
        /// Eye.
        eye: [f32; 3],
        /// Target.
        target: [f32; 3],
        /// Up.
        up: [f32; 3],
        /// Vertical field of view in degrees.
        fov_deg: f32,
    },
    /// Cylinder around an axis: `u` = angle, `v` = height.
    Cylindrical {
        /// Axis origin.
        origin: [f32; 3],
        /// Axis direction (unit).
        axis: [f32; 3],
        /// Direction of `u = 0` (unit, ⟂ axis).
        zero: [f32; 3],
    },
    /// Sphere around a centre.
    Spherical {
        /// Centre.
        center: [f32; 3],
        /// Mapping.
        mapping: SphereMapping,
    },
    /// Polar in a plane: `u` = angle, `v` = radius.
    Polar {
        /// Plane basis.
        basis: ViewBasis,
    },
    /// Per-pixel uv from data.
    Custom {
        /// Source.
        source: CustomUvSource,
    },
}

impl Default for CanvasProjection {
    fn default() -> Self {
        Self::Planar {
            basis: ViewBasis {
                origin: [0.0; 3],
                u: [1.0, 0.0, 0.0],
                v: [0.0, 1.0, 0.0],
            },
        }
    }
}

/// Bounds of the projected rectangle (03 §10.3).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasBounds {
    /// Fit to the members' projected positions (recomputed on geometry edits).
    Fit {
        /// Margin as a fraction of the larger extent.
        #[serde(default)]
        margin: f32,
    },
    /// Fixed rectangle in projection space (`min`, `max`).
    Fixed {
        /// Minimum.
        min: [f32; 2],
        /// Maximum.
        max: [f32; 2],
    },
}

impl Default for CanvasBounds {
    fn default() -> Self {
        Self::Fit { margin: 0.02 }
    }
}

/// Raster resolution of the canvas texture (03 §10.4).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanvasResolution {
    /// Derived from pixel density (≈ 2 texels per median pixel spacing), clamped to
    /// `[16, max]`.
    Auto {
        /// Upper bound of the longer side.
        max: u32,
    },
    /// Fixed size.
    Fixed {
        /// Width.
        w: u32,
        /// Height.
        h: u32,
    },
}

impl Default for CanvasResolution {
    fn default() -> Self {
        Self::Auto { max: 1024 }
    }
}

/// What happens when the bounds' aspect differs from the texture's (03 §10.4).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AspectPolicy {
    /// Expand the shorter side of the bounds (no distortion; default).
    #[default]
    Fit,
    /// Stretch.
    Stretch,
    /// Crop the longer side.
    Fill,
}

/// Texture filter used when sampling the canvas at a pixel (03 §10.5).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProjFilter {
    /// Nearest texel.
    Nearest,
    /// Bilinear.
    Bilinear,
    /// Box area filter over the pixel's footprint, `taps × taps` samples.
    Area {
        /// Taps per axis (1..=8).
        taps: u8,
    },
}

impl Default for ProjFilter {
    fn default() -> Self {
        Self::Area { taps: 3 }
    }
}

/// How the per-pixel footprint of [`ProjFilter::Area`] is derived (03 §10.5).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FootprintMode {
    /// Half the distance to the k nearest projected neighbours (default).
    #[default]
    Knn,
    /// Fixed radius in uv units.
    Fixed {
        /// Radius.
        r: f32,
    },
}

/// Sampling outside `[0,1]²` (03 §10.5).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EdgeMode {
    /// Clamp to edge.
    #[default]
    Clamp,
    /// Repeat (cylindrical/polar `u` always repeats).
    Repeat,
    /// Transparent black.
    Transparent,
}

/// A canvas: a 2D raster that effects draw into and pixels sample from (03 §10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Canvas {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: CanvasId,
    /// Unique name.
    pub name: String,
    /// Members (pixels sampling this canvas).
    #[schemars(with = "js::SelectionExprSchema")]
    pub members: SelectionExpr,
    /// Projection.
    #[serde(default)]
    pub projection: CanvasProjection,
    /// Bounds.
    #[serde(default)]
    pub bounds: CanvasBounds,
    /// Resolution.
    #[serde(default)]
    pub resolution: CanvasResolution,
    /// Aspect policy.
    #[serde(default)]
    pub aspect: AspectPolicy,
    /// Filter; `None` = `StageSettings.default_projection_filter`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<ProjFilter>,
    /// Footprint.
    #[serde(default)]
    pub footprint: FootprintMode,
    /// Edge mode.
    #[serde(default)]
    pub edge: EdgeMode,
}
