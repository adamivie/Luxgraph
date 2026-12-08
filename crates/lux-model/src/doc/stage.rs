//! 03 stage document types (M0 subset): props with Line/Matrix models, controllers, ports,
//! port runs, tags and selection expressions. Files: `stage/stage.json`, `stage/props.json`,
//! `stage/controllers.json`. Re-exported as `lux_stage::doc`.
//!
//! **Owner:** stage agent. Skeleton by Foundation. Later-milestone fields (fixtures, groups,
//! canvases, surfaces, assemblies, …) are added by the owner; unknown JSON fields are ignored
//! by serde so M0 files stay forward-compatible.

use std::net::IpAddr;
use std::ops::Range;

use compact_str::CompactString;
use lux_core::id::{
    AssemblyId, CanvasId, ColorProfileId, ControllerId, FixtureId, GroupId, IdMap, PropId,
    SelectionId,
};
use lux_ic::ColorOrder;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use super::canvas::{BufferStyle, Canvas, ProjFilter};
use super::output::{ColorProfile, ControllerOutput, Grouping, PortOutput, PowerModel};
use super::patch::{ControllerModelRef, StartAddress};
pub use super::stage_models::*;
use super::stage_org::{
    Assembly, DisplayUnits, Group, Scenery, SceneryId, SubProp, SubPropId, View, ViewId,
};
use crate::json_schema as js;

/// The stage part of the Document (03 §3).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// Global settings (`stage/stage.json`).
    #[serde(default)]
    pub settings: StageSettings,
    /// Props (`stage/props.json`).
    #[serde(default)]
    pub props: IdMap<PropId, Prop>,
    /// PixelTable order (03 K3). Emitters not listed are appended in id order.
    #[serde(default)]
    pub emitter_order: imbl::Vector<EmitterId>,
    /// Saved selections.
    #[serde(default)]
    pub selections: IdMap<SelectionId, NamedSelection>,
    /// Controllers (`stage/controllers.json`).
    #[serde(default)]
    pub controllers: IdMap<ControllerId, Controller>,
    /// Patch / send order of controllers.
    #[serde(default)]
    pub controller_order: imbl::Vector<ControllerId>,
    /// Colour profiles (04 output_doc).
    #[serde(default)]
    pub color_profiles: IdMap<ColorProfileId, ColorProfile>,
    /// Power model (04 output_doc).
    #[serde(default)]
    pub power: PowerModel,
    /// Assemblies (03 §6.1, M1e; `stage/groups.json`).
    #[serde(default)]
    pub assemblies: IdMap<AssemblyId, Assembly>,
    /// Groups (03 §6.2, M1e; `stage/groups.json`).
    #[serde(default)]
    pub groups: IdMap<GroupId, Group>,
    /// Subprops (03 §6.3, M1e; `stage/groups.json`).
    #[serde(default)]
    pub subprops: IdMap<SubPropId, SubProp>,
    /// Canvases (03 §10, M1e; `stage/canvases.json`).
    #[serde(default)]
    pub canvases: IdMap<CanvasId, Canvas>,
    /// Canvas slot order (GPU texture-array slot = position; 03 §10.6).
    #[serde(default)]
    pub canvas_order: imbl::Vector<CanvasId>,
    /// Scenery (03 §6.5, M1e; preview only).
    #[serde(default)]
    pub scenery: IdMap<SceneryId, Scenery>,
    /// Named views (03 §6.6, M1e; preview only).
    #[serde(default)]
    pub views: IdMap<ViewId, View>,
}

/// Stage settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StageSettings {
    /// Soft pixel limit (warning above, error above 2×).
    #[serde(default = "default_max_pixels")]
    pub max_pixels: u32,
    /// Floor height (preview only).
    #[serde(default)]
    pub floor_y: f32,
    /// UI units (storage is metres; M1e).
    #[serde(default, skip_serializing_if = "is_default")]
    pub display_units: DisplayUnits,
    /// Canvas used by graphs that name none (03 §10.1; `None` = implicit front canvas).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<js::Ulid>")]
    pub default_canvas: Option<CanvasId>,
    /// Filter for canvases without their own (03 §10.5).
    #[serde(default, skip_serializing_if = "is_default")]
    pub default_projection_filter: ProjFilter,
    /// Neighbour count of the stage kNN table (03 §9.3; 1..=16).
    #[serde(default = "default_knn_k", skip_serializing_if = "is_default_knn_k")]
    pub knn_k: u8,
}

fn default_knn_k() -> u8 {
    6
}
fn is_default_knn_k(k: &u8) -> bool {
    *k == default_knn_k()
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

fn default_max_pixels() -> u32 {
    2_000_000
}

impl Default for StageSettings {
    fn default() -> Self {
        Self {
            max_pixels: default_max_pixels(),
            floor_y: 0.0,
            display_units: DisplayUnits::Metric,
            default_canvas: None,
            default_projection_filter: ProjFilter::default(),
            knn_k: default_knn_k(),
        }
    }
}

/// Anything that emits light and owns PixelTable rows.
#[derive(
    Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub enum EmitterId {
    /// A prop.
    Prop(#[schemars(with = "js::Ulid")] PropId),
    /// A DMX fixture (M3).
    Fixture(#[schemars(with = "js::Ulid")] FixtureId),
}

/// Lowercase tag, `[a-z0-9_\-/.]+`, `/` = hierarchy.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Tag(#[schemars(with = "js::TagText")] pub CompactString);

/// Affine transform (03 §3.1).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Transform3 {
    /// Translation in metres.
    #[serde(default)]
    pub translation: [f32; 3],
    /// Unit quaternion (x, y, z, w).
    #[serde(default = "quat_identity")]
    pub rotation: [f32; 4],
    /// Scale (|s| ≥ 1e-6).
    #[serde(default = "ones3")]
    pub scale: [f32; 3],
}

fn quat_identity() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}
fn ones3() -> [f32; 3] {
    [1.0; 3]
}

impl Default for Transform3 {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: quat_identity(),
            scale: ones3(),
        }
    }
}

/// White channel description for RGBW props.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WhiteSpec {
    /// CCT in kelvin.
    #[serde(default)]
    pub cct_k: Option<f32>,
    /// Chromaticity.
    #[serde(default)]
    pub xy: Option<[f32; 2]>,
}

/// What a prop physically emits (03 §4.1). M0: Rgb, Rgbw, Single.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum ColorModel {
    /// RGB.
    #[default]
    Rgb,
    /// RGB + white.
    Rgbw {
        /// White spec.
        #[serde(default)]
        white: WhiteSpec,
    },
    /// Single colour channel.
    Single {
        /// Emitted colour (linear).
        color: [f32; 3],
    },
}

/// Sorted, merged, non-overlapping node ranges.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct NodeRangeSet(pub SmallVec<[Range<u32>; 2]>);

impl NodeRangeSet {
    /// True if `node` is in the set (works on unnormalised sets too).
    #[must_use]
    pub fn contains(&self, node: u32) -> bool {
        self.0.iter().any(|r| r.contains(&node))
    }

    /// True if the set holds no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|r| r.start >= r.end)
    }

    /// Returns the canonical form: empty ranges dropped, sorted, overlapping or touching
    /// ranges merged.
    #[must_use]
    pub fn normalized(&self) -> Self {
        let mut v: SmallVec<[Range<u32>; 2]> =
            self.0.iter().filter(|r| r.start < r.end).cloned().collect();
        v.sort_unstable_by_key(|r| (r.start, r.end));
        let mut out: SmallVec<[Range<u32>; 2]> = SmallVec::with_capacity(v.len());
        for r in v {
            match out.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ => out.push(r),
            }
        }
        Self(out)
    }
}

/// A prop (03 §4.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Prop {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: PropId,
    /// Unique name (case-insensitive), ≤ 128 chars.
    pub name: String,
    /// Geometry model.
    pub model: PropModel,
    /// Placement.
    #[serde(default)]
    pub transform: Transform3,
    /// Parent assembly (M1; ignored with a diagnostic in M0).
    #[serde(default)]
    #[schemars(with = "Option<js::Ulid>")]
    pub parent: Option<AssemblyId>,
    /// Emission model.
    #[serde(default)]
    pub color_model: ColorModel,
    /// Lights per node (preview + power), ≥ 1.
    #[serde(default = "one_u16")]
    pub lights_per_node: u16,
    /// Flip wire order.
    #[serde(default)]
    pub reverse: bool,
    /// Nodes on the wire without a position, as *model* node indices (before `reverse`).
    #[serde(default)]
    pub hidden_nodes: NodeRangeSet,
    /// Tags.
    #[serde(default)]
    #[schemars(with = "Vec<Tag>")]
    pub tags: SmallVec<[Tag; 4]>,
    /// Disabled props have no pixels.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Notes.
    #[serde(default)]
    pub notes: String,
    /// Editor lock (03 §4.1, §16.4): transform, model and parent commands are refused unless
    /// the envelope carries `force: true`. Always serialized, so `Set …/locked` addresses an
    /// existing member whatever its value.
    #[serde(default)]
    pub locked: bool,
    /// Buffer style override (03 §8, M1e; `None` = model default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_style: Option<BufferStyle>,
}

fn one_u16() -> u16 {
    1
}
fn yes() -> bool {
    true
}

/// Geometry model of a prop (03 §5.2). M0: Line and Matrix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum PropModel {
    /// Straight line (03 §5.3).
    Line(LineParams),
    /// Matrix with wiring pattern (03 §5.6).
    Matrix(MatrixParams),
    /// Arches (03 §5.4, M1e).
    Arches(ArcParams),
    /// Circle / rings (03 §5.5, M1e).
    Circle(CircleParams),
    /// Tree (03 §5.7, M1e).
    Tree(TreeParams),
    /// Star (03 §5.8, M1e).
    Star(StarParams),
    /// Spinner (03 §5.9, M1e).
    Spinner(SpinnerParams),
    /// Icicles (03 §5.10, M1e).
    Icicles(IciclesParams),
    /// Wreath = circle preset (03 §5.11, M1e).
    Wreath(CircleParams),
    /// Window frame (03 §5.11, M1e).
    WindowFrame(WindowFrameParams),
    /// Candy canes (03 §5.11, M1e).
    CandyCane(CandyCaneParams),
    /// Polyline (03 §5.12, M1e).
    Polyline(PolylineParams),
    /// Custom grid (03 §5.13, M1e).
    CustomGrid(CustomGridParams),
    /// Cube (03 §5.14, M1e).
    Cube(CubeParams),
    /// Sphere (03 §5.15, M1e).
    Sphere(SphereParams),
    /// Point cloud (03 §5.16, M1e).
    PointCloud(PointCloudParams),
    /// Imported mesh (03 §5.17, M1e: `Vertices` mode).
    Mesh(MeshPropParams),
}

impl PropModel {
    /// Stable model-type slug (`model:` selection atom, UI labels).
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Line(_) => "line",
            Self::Matrix(_) => "matrix",
            Self::Arches(_) => "arches",
            Self::Circle(_) => "circle",
            Self::Tree(_) => "tree",
            Self::Star(_) => "star",
            Self::Spinner(_) => "spinner",
            Self::Icicles(_) => "icicles",
            Self::Wreath(_) => "wreath",
            Self::WindowFrame(_) => "window_frame",
            Self::CandyCane(_) => "candy_cane",
            Self::Polyline(_) => "polyline",
            Self::CustomGrid(_) => "custom_grid",
            Self::Cube(_) => "cube",
            Self::Sphere(_) => "sphere",
            Self::PointCloud(_) => "point_cloud",
            Self::Mesh(_) => "mesh",
        }
    }
}

/// Node spacing along a line.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Spacing {
    /// First node at s/2.
    #[default]
    Centers,
    /// First/last node at the ends.
    Endpoints,
}

/// Line parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LineParams {
    /// Total nodes (default 50).
    #[serde(default = "default_nodes")]
    pub nodes: u32,
    /// Strings (equal split, remainder on last).
    #[serde(default = "one_u32")]
    pub strings: u32,
    /// Length in metres.
    #[serde(default = "one_f32")]
    pub length_m: f32,
    /// Spacing.
    #[serde(default)]
    pub spacing: Spacing,
}

fn default_nodes() -> u32 {
    50
}
fn one_u32() -> u32 {
    1
}
fn one_f32() -> f32 {
    1.0
}

/// `strings × nodes_per_string × strands_per_string` (xLights parm1/2/3).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StringLayout {
    /// Strings ≥ 1.
    pub strings: u32,
    /// Nodes per string ≥ 1.
    pub nodes_per_string: u32,
    /// Strands per string ≥ 1, divides `nodes_per_string` (else S0102).
    #[serde(default = "one_u32")]
    pub strands_per_string: u32,
}

impl Default for StringLayout {
    fn default() -> Self {
        Self {
            strings: 16,
            nodes_per_string: 50,
            strands_per_string: 1,
        }
    }
}

/// Corner where node 0 is.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Corner {
    /// Bottom left.
    #[default]
    BottomLeft,
    /// Bottom right.
    BottomRight,
    /// Top left.
    TopLeft,
    /// Top right.
    TopRight,
}

/// Matrix strand orientation.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Orientation {
    /// Strands are rows.
    #[default]
    Horizontal,
    /// Strands are columns.
    Vertical,
}

/// Matrix parameters (03 §5.6; panel tiling is M1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatrixParams {
    /// String layout.
    #[serde(default)]
    pub layout: StringLayout,
    /// Orientation.
    #[serde(default)]
    pub orientation: Orientation,
    /// Start corner.
    #[serde(default)]
    pub start: Corner,
    /// Serpentine wiring.
    #[serde(default = "yes")]
    pub zigzag: bool,
    /// Physical size; default `W·pitch × H·pitch` with pitch 0.0333 m.
    #[serde(default)]
    pub size_m: Option<[f32; 2]>,
    /// Pitch override (wins over `size_m`).
    #[serde(default)]
    pub pitch_m: Option<[f32; 2]>,
    /// Panel tiling (03 §5.6, M1e). When set, `layout`/`orientation`/`start`/`zigzag`
    /// describe nothing: the node map comes from the tiling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panels: Option<PanelTiling>,
}

/// Transport endpoint of a controller (03 §12.1; NIC selection is `ControllerOutput.interface`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[non_exhaustive]
pub enum Transport {
    /// UDP endpoint (port default per protocol).
    Udp {
        /// Receiver IP (or multicast-irrelevant for sACN multicast).
        ip: IpAddr,
        /// Port override.
        #[serde(default)]
        port: Option<u16>,
    },
    /// Virtual (no sending; previews / tests).
    Virtual,
}

/// A controller (03 §12.1, merged per errata E3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Controller {
    /// Id.
    #[schemars(with = "js::Ulid")]
    pub id: ControllerId,
    /// Name.
    pub name: String,
    /// Endpoint.
    pub transport: Transport,
    /// Protocol / timing / colour payload (04).
    #[schemars(with = "js::ControllerOutputSchema")]
    pub output: ControllerOutput,
    /// Ports in physical order.
    #[serde(default)]
    pub ports: Vec<Port>,
    /// The only enable flag (live at `/outputs/{controllerId}/enabled`).
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Tags.
    #[serde(default)]
    #[schemars(with = "Vec<Tag>")]
    pub tags: SmallVec<[Tag; 2]>,
    /// Controller model (09 C.4, M1e) for the capability guardrails S0808/S0809.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor: Option<ControllerModelRef>,
}

/// Kind of port.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PortKind {
    /// Pixel port.
    #[default]
    Pixel,
    /// DMX universe (M3).
    Dmx,
    /// Protocol-level channel space (plain sACN universes).
    Virtual,
}

/// Where a port's data starts (03 §12.2) — the single addressing description.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PortAddressing {
    /// Continue after the previous port (first port: protocol's first universe, channel 1).
    #[default]
    Sequential,
    /// Explicit universe and 1-based start channel.
    Absolute {
        /// Universe.
        universe: u16,
        /// 1-based channel.
        start_channel: u16,
    },
    /// The protocol addresses the port directly (DDP: running byte offset).
    PortNative,
}

/// One element of a port's daisy chain (03 §12.1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PortRun {
    /// A string of an emitter (or a node sub-range).
    String {
        /// Emitter.
        emitter: EmitterId,
        /// String index in *wire* order (after the prop's `reverse`; string 0 is where the
        /// data enters the prop).
        string: u16,
        /// Node sub-range of the string, as string-local node indices `[start, end)`.
        #[serde(default)]
        nodes: Option<Range<u32>>,
        /// Deliberate copy (no S0801).
        #[serde(default)]
        mirror: bool,
        /// Start address (09 C.2, M1e). `Auto` keeps the M0 byte form.
        #[serde(default, skip_serializing_if = "StartAddress::is_auto")]
        start: StartAddress,
    },
    /// Dark nodes between props.
    Gap {
        /// Node count.
        nodes: u32,
    },
}

/// A physical port (03 §12.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Port {
    /// Physical port number (0-based storage); stable, used in param paths.
    pub index: u16,
    /// Kind.
    #[serde(default)]
    pub kind: PortKind,
    /// Addressing.
    #[serde(default)]
    pub addressing: PortAddressing,
    /// IC slug resolved in the `IcDb` (None for DMX).
    #[serde(default)]
    pub ic: Option<String>,
    /// Colour order override of the IC default.
    #[serde(default)]
    #[schemars(with = "Option<js::ColorOrderSchema>")]
    pub color_order: Option<ColorOrder>,
    /// Null pixels at the start.
    #[serde(default)]
    pub null_pixels_start: u16,
    /// Null pixels at the end.
    #[serde(default)]
    pub null_pixels_end: u16,
    /// Reverse the whole port.
    #[serde(default)]
    pub reverse: bool,
    /// Grouping (M0: None).
    #[serde(default)]
    #[schemars(with = "js::GroupingSchema")]
    pub grouping: Grouping,
    /// 04 payload.
    #[serde(default)]
    #[schemars(with = "js::PortOutputSchema")]
    pub output: PortOutput,
    /// Controller-model limit (S0803).
    #[serde(default)]
    pub max_pixels: Option<u32>,
    /// Daisy chain.
    #[serde(default)]
    pub runs: Vec<PortRun>,
}

/// Selection AST stored in the Document (03 §7.4, M0 subset: all/prop:/tag: with `| & !`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum SelectionExpr {
    /// Everything.
    All,
    /// Nothing.
    None,
    /// One emitter (`prop:"Name"` resolves to this).
    Emitter(EmitterId),
    /// Name glob over props (`prop:"Arch*"`; re-matched each compile).
    NameGlob(CompactString),
    /// Tag pattern (`tag:roof`, `tag:roof/*`).
    Tag(CompactString),
    /// `!x`.
    Not(Box<SelectionExpr>),
    /// `a & b & …`.
    And(Vec<SelectionExpr>),
    /// `a | b | …`.
    Or(Vec<SelectionExpr>),
    /// `group:"Name"` (03 §7.4, M1e): the group's flattened members.
    Group(GroupId),
    /// `sub:"Prop/Sub"` (M1e).
    SubProp(PropId, SubPropId),
    /// `assembly:"Name"` (M1e): every emitter under the assembly, transitively.
    Assembly(AssemblyId),
    /// `model:tree` (M1e): props whose [`PropModel::type_name`] matches.
    ModelType(CompactString),
    /// `canvas:"Name"` (M1e): the canvas' members.
    Canvas(CanvasId),
    /// `saved:"Name"` (M1e): a saved selection (cycles rejected, `S0711`).
    Saved(SelectionId),
    /// `port:"Controller"/3` (M1e): pixels patched to a controller port.
    ControllerPort(ControllerId, u16),
    /// `region(min, max)` (M1e): pixels whose world position is inside an axis-aligned box.
    Region {
        /// Minimum corner.
        min: [OrdF32; 3],
        /// Maximum corner.
        max: [OrdF32; 3],
    },
    /// `strand:"Prop"/2` (M1e): one strand of an emitter.
    Strand(EmitterId, u32),
    /// `prop:"Name"[a..b]` (M1e): node slice of an emitter.
    Slice(SliceItem),
    /// `a - b` (M1e): set difference.
    Diff(Box<SelectionExpr>, Box<SelectionExpr>),
}

/// `f32` with bitwise equality and hashing, for float literals inside the hashable selection
/// AST (`-0.0 ≠ 0.0`, `NaN == NaN` by bits; the parser canonicalises `-0.0` to `0.0`).
#[derive(Copy, Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrdF32(pub f32);

impl PartialEq for OrdF32 {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}
impl Eq for OrdF32 {}
impl std::hash::Hash for OrdF32 {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

/// Node slice of an emitter in wire order, `[start, end)` (03 §7.4 `prop:"X"[a..b]`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SliceItem {
    /// Emitter.
    pub emitter: EmitterId,
    /// First node.
    pub start: u32,
    /// One past the last node (clamped to the emitter length at resolve time).
    pub end: u32,
}

/// A saved selection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NamedSelection {
    /// Id.
    pub id: SelectionId,
    /// Name.
    pub name: String,
    /// Expression.
    pub expr: SelectionExpr,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prop_json_defaults() {
        let p: Prop = serde_json::from_str(
            r#"{"id":"01JD8V7Q9H2N4K6M8P0R2T4V6X","name":"Roof","model":{"type":"Line","nodes":100}}"#,
        )
        .unwrap();
        assert!(p.enabled);
        assert_eq!(p.lights_per_node, 1);
        let PropModel::Line(l) = &p.model else {
            panic!("line")
        };
        assert_eq!((l.nodes, l.strings), (100, 1));
        let m: MatrixParams = serde_json::from_str("{}").unwrap();
        assert!(m.zigzag);
        assert_eq!(m.layout, StringLayout::default());
    }
}
