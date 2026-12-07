//! 03 §6 stage organisation added in M1e: assemblies, groups, subprops, scenery and named
//! views. Data only; resolution lives in `lux-stage` (`transform`, `buffer`, `selection_cache`).
//! Files: `stage/groups.json` (groups, subprops, assemblies, selections) and `stage/stage.json`
//! (scenery, views; 03 §19.1).
//!
//! **Owner:** stage agent (M1e).

use lux_core::id::{AssemblyId, AssetId, GroupId, IdMap, PropId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use super::canvas::BufferStyle;
use super::stage::{EmitterId, NodeRangeSet, Tag, Transform3};
use crate::json_schema as js;

/// Stable id of a subprop. Subprops are addressed as `(PropId, SubPropId)`; the id is unique
/// within the stage (03 §6.3).
pub type SubPropId = lux_core::id::Id<SubPropKind>;
/// Stable id of a scenery object (03 §6.5).
pub type SceneryId = lux_core::id::Id<SceneryKind>;
/// Stable id of a named view (03 §6.6).
pub type ViewId = lux_core::id::Id<ViewKind>;

/// Marker for [`SubPropId`].
#[derive(Debug)]
pub enum SubPropKind {}
/// Marker for [`SceneryId`].
#[derive(Debug)]
pub enum SceneryKind {}
/// Marker for [`ViewId`].
#[derive(Debug)]
pub enum ViewKind {}

/// A rigid transform hierarchy node (03 §6.1). Props reference one through `Prop.parent`;
/// world = assembly chain ∘ prop transform. Cycles and depth > 16 are rejected (`S0130`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Assembly {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: AssemblyId,
    /// Unique name.
    pub name: String,
    /// Parent assembly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<js::Ulid>")]
    pub parent: Option<AssemblyId>,
    /// Local transform.
    #[serde(default)]
    pub transform: Transform3,
    /// Locked against canvas edits (moves via commands still work). Always serialized, so
    /// `Set …/locked` addresses an existing member whatever its value.
    #[serde(default)]
    pub locked: bool,
}

/// A member of a group (03 §6.2).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupMember {
    /// A whole emitter.
    Emitter {
        /// Emitter.
        id: EmitterId,
    },
    /// A subprop.
    SubProp {
        /// Prop.
        #[schemars(with = "js::Ulid")]
        prop: PropId,
        /// Subprop.
        #[schemars(with = "js::Ulid")]
        sub: SubPropId,
    },
    /// A nested group (cycles rejected, `S0131`).
    Group {
        /// Group.
        #[schemars(with = "js::Ulid")]
        id: GroupId,
    },
}

/// How a group lays out its buffer (03 §6.2, §8): a canvas over the members' union or a
/// per-member arrangement.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GroupBufferStyle {
    /// Project the members' pixels with a buffer style (default: front projection).
    #[default]
    Default,
    /// Explicit buffer style.
    Style {
        /// Style.
        style: BufferStyle,
    },
    /// Members side by side horizontally in member order (xLights "Horizontal Per Model").
    HorizontalPerMember,
    /// Members stacked vertically in member order.
    VerticalPerMember,
}

/// A named group of emitters, subprops and groups (03 §6.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Group {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: GroupId,
    /// Unique name.
    pub name: String,
    /// Ordered members (order is the per-member buffer order).
    #[serde(default)]
    pub members: Vec<GroupMember>,
    /// Buffer layout.
    #[serde(default)]
    pub buffer: GroupBufferStyle,
    /// Tags.
    #[serde(default, skip_serializing_if = "SmallVec::is_empty")]
    #[schemars(with = "Vec<Tag>")]
    pub tags: SmallVec<[Tag; 2]>,
}

/// Which nodes of the parent a subprop covers (03 §6.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubPropNodes {
    /// Wire-order node ranges.
    Ranges {
        /// Ranges.
        nodes: NodeRangeSet,
    },
    /// Whole strands of the parent.
    Strands {
        /// Strand indices.
        strands: Vec<u32>,
    },
    /// Whole strings of the parent.
    Strings {
        /// String indices (wire order).
        strings: Vec<u32>,
    },
}

/// How a subprop's buffer is derived (03 §6.3).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubPropBuffer {
    /// The parent's native buffer cropped to the subprop's bounding cells.
    #[default]
    ParentCrop,
    /// One row, nodes in wire order.
    Line,
    /// Own buffer style.
    Style {
        /// Style.
        style: BufferStyle,
    },
}

/// A named node subset of a prop (03 §6.3, xLights submodel).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SubProp {
    /// Id (unique within the stage).
    #[schemars(with = "js::Ulid")]
    pub id: SubPropId,
    /// Parent prop.
    #[schemars(with = "js::Ulid")]
    pub prop: PropId,
    /// Name, unique within the parent.
    pub name: String,
    /// Covered nodes.
    pub nodes: SubPropNodes,
    /// Buffer.
    #[serde(default)]
    pub buffer: SubPropBuffer,
}

/// What a scenery object shows (03 §6.5). Scenery never emits light and has no pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SceneryKindSpec {
    /// A textured quad (house photo).
    Image {
        /// Image asset.
        #[schemars(with = "js::Ulid")]
        asset: AssetId,
        /// Size in metres.
        size_m: [f32; 2],
    },
    /// A mesh (glTF / OBJ / PLY).
    Mesh {
        /// Mesh asset.
        #[schemars(with = "js::Ulid")]
        asset: AssetId,
    },
    /// A flat box.
    Box {
        /// Size in metres.
        size_m: [f32; 3],
        /// Linear sRGB colour.
        color: [f32; 3],
    },
}

/// A non-emitting preview object (03 §6.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Scenery {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: SceneryId,
    /// Name.
    pub name: String,
    /// Content.
    pub kind: SceneryKindSpec,
    /// Placement.
    #[serde(default)]
    pub transform: Transform3,
    /// Parent assembly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<js::Ulid>")]
    pub parent: Option<AssemblyId>,
    /// Preview opacity in `[0, 1]`.
    #[serde(default = "one_f32")]
    pub opacity: f32,
    /// Locked against canvas edits. Always serialized (see `Assembly::locked`).
    #[serde(default)]
    pub locked: bool,
}

/// A camera for a named view (03 §6.6).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CameraSpec {
    /// Eye position (metres).
    pub eye: [f32; 3],
    /// Target point.
    pub target: [f32; 3],
    /// Up vector.
    #[serde(default = "up_y")]
    pub up: [f32; 3],
    /// Vertical field of view in degrees; `None` = orthographic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov_deg: Option<f32>,
    /// Orthographic half-height in metres (used when `fov_deg` is `None`).
    #[serde(default = "one_f32")]
    pub ortho_half_height_m: f32,
}

/// A named preview camera (03 §6.6). Not part of the compiled stage (preview-only), so editing
/// a view never dirties `STAGE`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct View {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: ViewId,
    /// Name.
    pub name: String,
    /// Camera.
    pub camera: CameraSpec,
    /// Emitters hidden in this view (preview only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<EmitterId>,
}

/// Units shown in the UI (03 §3; storage is always metres).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DisplayUnits {
    /// Metres / centimetres.
    #[default]
    Metric,
    /// Feet / inches.
    Imperial,
}

/// Groups, subprops and assemblies, i.e. the `stage/groups.json` payload beside the saved
/// selections (03 §19.1). Used by `lux-persist` only; the Document stores the maps directly on
/// [`super::stage::Stage`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StageOrg {
    /// Assemblies.
    #[serde(default)]
    pub assemblies: IdMap<AssemblyId, Assembly>,
    /// Groups.
    #[serde(default)]
    pub groups: IdMap<GroupId, Group>,
    /// Subprops.
    #[serde(default)]
    pub subprops: IdMap<SubPropId, SubProp>,
}

fn one_f32() -> f32 {
    1.0
}
fn up_y() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}
