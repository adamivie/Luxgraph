//! 02 graph document model (`content/graphs/<GraphId>.json`, schema `luxgraph/graph@1.0.0`),
//! port types and blend modes. Re-exported as `lux_graph::model` (and `BlendMode` as
//! `lux_render::blend::BlendMode`).
//!
//! **Owner:** graph agent. M1d adds subgraph references ([`NodeInstance::subgraph`],
//! [`SubgraphRef`] Inline / Linked, 02 §4.3), exposed params ([`Graph::exposed`],
//! [`ExposedParam`]) and graph presets ([`Graph::presets`], [`GraphPreset`], 02 §16). Dynamic
//! ports and edge conversion params are not in M1.

use std::collections::BTreeMap;
use std::fmt;

use indexmap::IndexMap;
use lux_core::id::{EdgeId, GraphId, NodeId, PresetId};
use serde::{Deserialize, Serialize};
use smol_str::SmolStr;

use crate::schema::SchemaTag;

/// Element type of a Field / PixelSignal (02 §3.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Elem {
    /// Scalar.
    Scalar,
    /// 2-vector.
    Vec2,
    /// 3-vector.
    Vec3,
    /// Linear RGBW colour.
    Color,
}

/// Concrete port type (02 §3.4). M0 implements Frame, Field/PixelSignal(Color), Scalar, Color
/// and Selection; the other variants exist so descriptors can be written against the full set.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PortType {
    /// Per-pixel buffer over the stage (premultiplied linear RGBW + α).
    Frame,
    /// GPU texture (M1).
    Texture,
    /// Lazy function of position.
    Field(Elem),
    /// Lazy function of topology.
    PixelSignal(Elem),
    /// Control-rate scalar.
    Scalar,
    /// Control-rate integer.
    Int,
    /// Control-rate bool.
    Bool,
    /// 2-vector.
    Vec2,
    /// 3-vector.
    Vec3,
    /// 4-vector.
    Vec4,
    /// Control-rate colour.
    Color,
    /// Trigger burst.
    Trigger,
    /// Audio features (M2).
    AudioFeatures,
    /// Pixel selection (compile-rate).
    Selection,
    /// Geometry (M2).
    Geometry,
}

impl fmt::Display for PortType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Field(e) => write!(f, "Field<{e:?}>"),
            Self::PixelSignal(e) => write!(f, "PixelSignal<{e:?}>"),
            other => write!(f, "{other:?}"),
        }
    }
}

/// Type-variable id in a descriptor.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VarId(pub u8);

/// Class constraint of a type variable (02 §3.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TypeClass {
    /// Scalar | Int | Vec2..4 | Color.
    Numeric,
    /// Scalar | Vec2 | Vec3 | Color.
    Elem,
    /// Frame | Texture | Field(Color) | PixelSignal(Color).
    Spatial,
    /// Frame | Field(_) | PixelSignal(_).
    Pointwise,
    /// Any control-rate type.
    ControlAny,
    /// Anything.
    Any,
}

/// What a descriptor or interface port declares; resolved to [`PortType`] by inference.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PortTypeSpec {
    /// Fixed type.
    Exact(PortType),
    /// Type variable constrained to a class.
    Var {
        /// Variable.
        id: VarId,
        /// Constraint.
        class: TypeClass,
    },
    /// Element-wise lifted variable.
    Lifted {
        /// Variable.
        id: VarId,
        /// Element constraint.
        elem_class: TypeClass,
    },
}

/// Blend mode of a layer / channel strip (05 §5.3, 02 §15.5; kernels in `lux-render::blend`,
/// WGSL twins in `lux-render::blend_gpu`).
///
/// The slot index ([`BlendMode::index`]) is the value of the live enum slot `/…/mixer/blend`
/// and of `comp.blend`'s `mode` param, so variants are **append-only**: the M0 indices 0–4 are
/// fixed and every later mode gets the next free index. [`BlendMode::from_index`] is total
/// over [`BlendMode::ALL`]. `Lighten`, `Darken` and `Over` are accepted as JSON aliases of
/// `Max`, `Min` and `Normal`. Owner: mixer agent (M1d-interfaces D8).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum BlendMode {
    /// Porter-Duff over (`C = s + d·(1 − sa)`).
    #[serde(alias = "Over")]
    Normal,
    /// Additive (05 strip default).
    #[default]
    Add,
    /// Multiply (`B = S·D`).
    Multiply,
    /// Screen (`B = S + D − S·D`, HDR-split).
    Screen,
    /// Per-channel max of straight colours (`B = max(S, D)`, "Lighten").
    #[serde(alias = "Lighten")]
    Max,
    /// Per-channel min of straight colours (`B = min(S, D)`, "Darken").
    #[serde(alias = "Darken")]
    Min,
    /// `C = max(d − s, 0)`, `A = da`.
    Subtract,
    /// `B = |S − D|`.
    Difference,
    /// Overlay (HDR-split).
    Overlay,
    /// W3C soft light (HDR-split).
    SoftLight,
    /// Hard light (overlay with the layers swapped; HDR-split).
    HardLight,
    /// Exclusion `B = S + D − 2·S·D` (HDR-split).
    Exclusion,
    /// Luma mask: the layer is invisible, its luma reveals the layers below.
    Mask,
    /// Inverted luma mask.
    InverseMask,
    /// Alpha mask: the layer's α reveals the layers below.
    AlphaMask,
    /// Highest takes precedence: per-channel max of premultiplied values, α max.
    Htp,
    /// Latest takes precedence: Normal, except fully transparent source pixels never overwrite.
    Ltp,
}

impl BlendMode {
    /// All M0 modes in slot-index order.
    pub const M0: [Self; 5] = [
        Self::Normal,
        Self::Add,
        Self::Multiply,
        Self::Screen,
        Self::Max,
    ];

    /// Every mode in slot-index order (`ALL[i].index() == i`).
    pub const ALL: [Self; 17] = [
        Self::Normal,
        Self::Add,
        Self::Multiply,
        Self::Screen,
        Self::Max,
        Self::Min,
        Self::Subtract,
        Self::Difference,
        Self::Overlay,
        Self::SoftLight,
        Self::HardLight,
        Self::Exclusion,
        Self::Mask,
        Self::InverseMask,
        Self::AlphaMask,
        Self::Htp,
        Self::Ltp,
    ];

    /// Slot index.
    #[must_use]
    pub const fn index(self) -> u16 {
        match self {
            Self::Normal => 0,
            Self::Add => 1,
            Self::Multiply => 2,
            Self::Screen => 3,
            Self::Max => 4,
            Self::Min => 5,
            Self::Subtract => 6,
            Self::Difference => 7,
            Self::Overlay => 8,
            Self::SoftLight => 9,
            Self::HardLight => 10,
            Self::Exclusion => 11,
            Self::Mask => 12,
            Self::InverseMask => 13,
            Self::AlphaMask => 14,
            Self::Htp => 15,
            Self::Ltp => 16,
        }
    }

    /// Mode from a slot index (out of range → `None`).
    #[must_use]
    pub const fn from_index(i: u16) -> Option<Self> {
        if (i as usize) < Self::ALL.len() {
            Some(Self::ALL[i as usize])
        } else {
            None
        }
    }

    /// Canonical name (the serde form, e.g. `"SoftLight"`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Add => "Add",
            Self::Multiply => "Multiply",
            Self::Screen => "Screen",
            Self::Max => "Max",
            Self::Min => "Min",
            Self::Subtract => "Subtract",
            Self::Difference => "Difference",
            Self::Overlay => "Overlay",
            Self::SoftLight => "SoftLight",
            Self::HardLight => "HardLight",
            Self::Exclusion => "Exclusion",
            Self::Mask => "Mask",
            Self::InverseMask => "InverseMask",
            Self::AlphaMask => "AlphaMask",
            Self::Htp => "Htp",
            Self::Ltp => "Ltp",
        }
    }

    /// Mode by name, case-insensitive, including the aliases `Lighten`, `Darken` and `Over`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        let alias = [
            ("lighten", Self::Max),
            ("darken", Self::Min),
            ("over", Self::Normal),
        ];
        Self::ALL
            .iter()
            .copied()
            .find(|m| m.name().eq_ignore_ascii_case(name))
            .or_else(|| {
                alias
                    .iter()
                    .find(|(a, _)| a.eq_ignore_ascii_case(name))
                    .map(|(_, m)| *m)
            })
    }
}

const fn mix64(a: u64, b: u64) -> u64 {
    let mut z = a ^ b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// 128-bit derived id of `(a, b)` (two independent 64-bit SplitMix lanes); deterministic and
/// collision-free in practice. Shared by subgraph expansion (`lux_graph::subgraph`) and the
/// subgraph commands, so an exploded subgraph keeps the runtime ids (and thus the state) its
/// inner nodes had.
#[must_use]
pub const fn derive_u128(a: u128, b: u128) -> u128 {
    let (a0, a1) = (a as u64, (a >> 64) as u64);
    let (b0, b1) = (b as u64, (b >> 64) as u64);
    let lo = mix64(mix64(mix64(a0, a1), b0), b1);
    let hi = mix64(mix64(mix64(b1 ^ 0x5bd1_e995, a0), b0), a1 ^ 0x2545_f491);
    ((hi as u128) << 64) | lo as u128
}

/// Runtime id of inner node `child` of subgraph node `parent` (02 §4.3 `NodeId::derive`).
#[must_use]
pub fn derived_node_id(parent: NodeId, child: NodeId) -> NodeId {
    NodeId::from_u128(derive_u128(parent.to_u128(), child.to_u128()))
}

/// Runtime id of inner edge `edge` of subgraph node `parent`.
#[must_use]
pub fn derived_edge_id(parent: NodeId, edge: EdgeId) -> EdgeId {
    EdgeId::from_u128(derive_u128(parent.to_u128() ^ 0xe4e4, edge.to_u128()))
}

/// Type ref of the subgraph node (`lux_graph::subgraph::SUBGRAPH`).
pub const SUBGRAPH_NODE: &str = "lux.struct.subgraph@1";

/// Type-ref prefix of WGSL shader nodes (02 §10): `user.shader:<sha256 of the source, hex>`.
/// The node stores its source in the [`SHADER_SOURCE_PARAM`] param, so the type follows the
/// content and an edit is a structural change of exactly that node.
pub const SHADER_TYPE_PREFIX: &str = "user.shader:";

/// Param holding a shader node's WGSL source.
pub const SHADER_SOURCE_PARAM: &str = "source";

/// Optional param naming a WGSL file a shader node reloads its source from (02 §10.4 hot
/// reload; absolute, or relative to the engine's working directory).
pub const SHADER_FILE_PARAM: &str = "file";

/// Node type reference, e.g. `"lux.gen.solid@1"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeTypeRef(pub SmolStr);

/// Param key within a node (`[a-z0-9_]+`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ParamKey(pub SmolStr);

/// A stored param value (only non-default values are stored); interpreted against the node's
/// `ParamDescriptor` by the compiler.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ParamValue(pub serde_json::Value);

/// Port of a node (02 §4.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PortKey {
    /// Output port.
    Out(SmolStr),
    /// Input port.
    In(SmolStr),
    /// Param as an input (wired param).
    Param(ParamKey),
}

/// `(node, port)` endpoint of an edge.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PortRef {
    /// Node.
    pub node: NodeId,
    /// Port.
    pub port: PortKey,
}

/// Kind of graph (02 §4.1).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GraphKind {
    /// Clip content: output `out: Frame`.
    #[default]
    Content,
    /// Insert effect: `in: Frame → out: Frame` (M1).
    Effect,
    /// Reusable subgraph (M1).
    Library,
    /// Control-only graph (M2).
    Control,
}

/// Node error policy.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorPolicy {
    /// Output black / neutral (M0 only policy).
    #[default]
    Black,
    /// Pass input through.
    Bypass,
    /// Hold last good output.
    Hold,
}

/// One node instance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeInstance {
    /// Id (must equal its key in `Graph.nodes`).
    pub id: NodeId,
    /// Node type.
    pub ty: NodeTypeRef,
    /// Label.
    #[serde(default)]
    pub label: Option<String>,
    /// Non-default param values.
    #[serde(default)]
    pub params: BTreeMap<ParamKey, ParamValue>,
    /// Default bypass.
    #[serde(default)]
    pub bypass: bool,
    /// Error policy override.
    #[serde(default)]
    pub on_error: Option<ErrorPolicy>,
    /// UI position.
    #[serde(default)]
    pub pos: [f32; 2],
    /// Subgraph content of a `lux.struct.subgraph@1` node (02 §4.3). `None` on every other
    /// node; a subgraph node without it falls back to its `graph` param (a linked graph id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subgraph: Option<SubgraphRef>,
}

/// Where a subgraph node's content comes from (02 §4.3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SubgraphRef {
    /// An embedded copy, edited in place: inner node params are addressable directly
    /// (`/…/nodes/{subgraph}/subgraph/Inline/nodes/{inner}/params/{key}`).
    Inline(Box<Graph>),
    /// A reference to a library graph of the document (`Document::graphs`). The instance can
    /// only override the library graph's exposed params; every other inner param keeps the
    /// library value.
    Linked {
        /// The library graph.
        library: GraphId,
    },
}

impl SubgraphRef {
    /// The inline graph, if embedded.
    #[must_use]
    pub fn inline(&self) -> Option<&Graph> {
        match self {
            Self::Inline(g) => Some(g),
            Self::Linked { .. } => None,
        }
    }
}

/// Key of an exposed param (`[a-z0-9_]+`, unique within its graph and distinct from the
/// subgraph node's own param keys).
pub type ExposedKey = SmolStr;

/// How an exposed param's value maps onto one inner target (02 §4.3 `MapCurve`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum MapCurve {
    /// The exposed value is the target value (any param kind).
    #[default]
    Identity,
    /// `lo + (hi − lo)·x` for a numeric knob `x ∈ [0, 1]`.
    Linear {
        /// Value at `x = 0`.
        lo: f32,
        /// Value at `x = 1`.
        hi: f32,
    },
    /// `lo + (hi − lo)·(e^{k·x} − 1)/(e^k − 1)` for `x ∈ [0, 1]` (`k = 0` is linear).
    Exp {
        /// Value at `x = 0`.
        lo: f32,
        /// Value at `x = 1`.
        hi: f32,
        /// Curvature.
        k: f32,
    },
    /// Piecewise-linear table of `[x, y]` points sorted by `x` (clamped at the ends).
    Table(Vec<[f32; 2]>),
}

impl MapCurve {
    /// Maps a numeric knob value (`None` for [`MapCurve::Identity`], which passes the value
    /// through unchanged, and for an empty table). The knob is clamped to `[0, 1]` for
    /// `Linear`/`Exp` and to the table's x-range for `Table`; a non-finite knob reads as 0.
    #[must_use]
    pub fn apply(&self, x: f32) -> Option<f32> {
        let x = if x.is_finite() { x } else { 0.0 };
        match self {
            Self::Identity => None,
            Self::Linear { lo, hi } => Some(lo + (hi - lo) * x.clamp(0.0, 1.0)),
            Self::Exp { lo, hi, k } => {
                let x = x.clamp(0.0, 1.0);
                let t = if k.abs() < 1e-6 {
                    x
                } else {
                    (k * x).exp_m1() / k.exp_m1()
                };
                Some(lo + (hi - lo) * t)
            }
            Self::Table(points) => {
                let (first, last) = (points.first()?, points.last()?);
                if x <= first[0] {
                    return Some(first[1]);
                }
                if x >= last[0] {
                    return Some(last[1]);
                }
                points.windows(2).find_map(|w| {
                    let ([x0, y0], [x1, y1]) = (w[0], w[1]);
                    (x >= x0 && x <= x1).then(|| {
                        if x1 > x0 {
                            y0 + (y1 - y0) * (x - x0) / (x1 - x0)
                        } else {
                            y1
                        }
                    })
                })
            }
        }
    }
}

/// One inner param an exposed param drives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExposedTarget {
    /// Inner node (an id of the graph that declares the exposed param).
    pub node: NodeId,
    /// Inner param key.
    pub param: ParamKey,
    /// Value mapping.
    #[serde(default, skip_serializing_if = "is_identity")]
    pub map: MapCurve,
}

fn is_identity(m: &MapCurve) -> bool {
    *m == MapCurve::Identity
}

/// A param of a graph exposed on the subgraph nodes that use it (02 §4.3): one outer knob
/// driving one or more inner params (macro-like). The subgraph node stores its value under
/// [`ExposedParam::key`] in its own `params`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExposedParam {
    /// Key (equals its key in [`Graph::exposed`]).
    pub key: ExposedKey,
    /// Label.
    #[serde(default)]
    pub label: String,
    /// Inner targets (at least one).
    pub targets: Vec<ExposedTarget>,
    /// Value used when the subgraph node stores none (`None`: the first target's own value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ParamValue>,
    /// UI group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// What a graph preset captures (02 §16.1).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PresetScope {
    /// The graph's exposed params.
    #[default]
    Exposed,
    /// Every stored param of every node.
    AllParams,
    /// Every stored param of the listed nodes.
    Nodes(Vec<NodeId>),
}

/// Address of a preset value (02 §16.1 `ParamAddr`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ParamAddr {
    /// An exposed param of the graph.
    Exposed(ExposedKey),
    /// A node param.
    Node {
        /// Node.
        node: NodeId,
        /// Param key.
        param: ParamKey,
    },
}

/// One stored preset value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PresetValue {
    /// What it sets.
    pub addr: ParamAddr,
    /// Value (`null` resets the param to its default).
    pub value: Option<ParamValue>,
}

/// A graph-level preset: a named param snapshot recalled as one undoable edit
/// (02 §16, "edit recall").
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphPreset {
    /// Id (equals its key in [`Graph::presets`]).
    pub id: PresetId,
    /// Name.
    pub name: String,
    /// What was captured.
    #[serde(default)]
    pub scope: PresetScope,
    /// Values in capture order.
    #[serde(default)]
    pub values: Vec<PresetValue>,
    /// UI pad colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 3]>,
}

/// An edge (at most one per input).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    /// Id (must equal its key in `Graph.edges`).
    pub id: EdgeId,
    /// Source (output port).
    pub from: PortRef,
    /// Destination (input or param port).
    pub to: PortRef,
}

/// Interface port of a graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InterfacePort {
    /// Key.
    pub key: SmolStr,
    /// Type.
    pub ty: PortTypeSpec,
    /// Label.
    #[serde(default)]
    pub label: String,
    /// Required.
    #[serde(default)]
    pub required: bool,
}

/// Graph interface (realised by `struct.graph_input/output` nodes).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphInterface {
    /// Inputs.
    #[serde(default)]
    pub inputs: Vec<InterfacePort>,
    /// Outputs.
    #[serde(default)]
    pub outputs: Vec<InterfacePort>,
}

/// What generators' `t` means.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeMode {
    /// Clip time.
    #[default]
    ClipTime,
    /// Show time.
    ShowTime,
    /// Transport beats.
    Beat,
}

/// Graph settings (M0 subset).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GraphSettings {
    /// Graph-level random seed.
    #[serde(default)]
    pub seed: u64,
    /// Time mode.
    #[serde(default)]
    pub time_mode: TimeMode,
}

/// A graph document (02 §4.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graph {
    /// `"luxgraph/graph@1.0.0"`.
    pub schema: SchemaTag,
    /// Id.
    pub id: GraphId,
    /// Kind.
    #[serde(default)]
    pub kind: GraphKind,
    /// Name.
    #[serde(default)]
    pub name: String,
    /// Nodes in stable order.
    #[serde(default)]
    pub nodes: IndexMap<NodeId, NodeInstance>,
    /// Edges in stable order.
    #[serde(default)]
    pub edges: IndexMap<EdgeId, Edge>,
    /// Interface.
    #[serde(default)]
    pub interface: GraphInterface,
    /// Settings.
    #[serde(default)]
    pub settings: GraphSettings,
    /// Params exposed to the subgraph nodes that use this graph (02 §4.3), in UI order.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub exposed: IndexMap<ExposedKey, ExposedParam>,
    /// Graph presets (02 §16), in UI order.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub presets: IndexMap<PresetId, GraphPreset>,
    /// Author/description/tags (opaque in M0).
    #[serde(default)]
    pub meta: serde_json::Value,
    /// Opaque UI data (07).
    #[serde(default)]
    pub ui: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn subgraph_exposed_and_presets_roundtrip() {
        let n = NodeId::from_u128(1);
        let lib = GraphId::from_u128(2);
        let g: Graph = serde_json::from_value(serde_json::json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(9).to_string(),
            "nodes": {
                n.to_string(): {"id": n.to_string(), "ty": SUBGRAPH_NODE,
                                "subgraph": {"Linked": {"library": lib.to_string()}}}
            },
            "exposed": {
                "speed": {"key": "speed", "targets": [
                    {"node": n.to_string(), "param": "speed", "map": {"Linear": {"lo": 0.0, "hi": 4.0}}}
                ]}
            },
            "presets": {
                PresetId::from_u128(3).to_string(): {
                    "id": PresetId::from_u128(3).to_string(), "name": "Fast",
                    "values": [{"addr": {"Exposed": "speed"}, "value": 1.0}]
                }
            }
        }))
        .unwrap();
        assert_eq!(
            g.nodes[&n].subgraph,
            Some(SubgraphRef::Linked { library: lib })
        );
        assert_eq!(g.presets.len(), 1);
        assert_eq!(g.exposed["speed"].targets[0].map.apply(0.5), Some(2.0));
        let back: Graph = serde_json::from_value(serde_json::to_value(&g).unwrap()).unwrap();
        assert_eq!(back, g);
        // Empty maps are omitted (existing documents stay byte-identical).
        let mut plain = g.clone();
        plain.exposed.clear();
        plain.presets.clear();
        let j = serde_json::to_value(&plain).unwrap();
        assert!(j.get("exposed").is_none() && j.get("presets").is_none());
    }

    proptest! {
        /// Curves stay within their output range, are monotone for monotone tables and never
        /// produce NaN, whatever the knob value.
        #[test]
        fn curves_are_bounded(lo in -10.0f32..10.0, hi in -10.0f32..10.0, k in -8.0f32..8.0,
                              x in proptest::num::f32::ANY) {
            let (min, max) = (lo.min(hi) - 1e-3, lo.max(hi) + 1e-3);
            for c in [
                MapCurve::Linear { lo, hi },
                MapCurve::Exp { lo, hi, k },
                MapCurve::Table(vec![[0.0, lo], [0.5, (lo + hi) / 2.0], [1.0, hi]]),
            ] {
                let y = c.apply(x).unwrap();
                prop_assert!(y.is_finite() && y >= min && y <= max, "{c:?} {x} -> {y}");
            }
            prop_assert_eq!(MapCurve::Identity.apply(x), None);
        }
    }

    #[test]
    fn blend_index_roundtrip() {
        for (i, m) in BlendMode::ALL.iter().enumerate() {
            assert_eq!(usize::from(m.index()), i);
            assert_eq!(BlendMode::from_index(m.index()), Some(*m));
            assert_eq!(BlendMode::from_name(m.name()), Some(*m));
            let j = serde_json::to_value(m).unwrap();
            assert_eq!(j, serde_json::Value::from(m.name()));
            assert_eq!(serde_json::from_value::<BlendMode>(j).unwrap(), *m);
        }
        assert_eq!(&BlendMode::ALL[..5], &BlendMode::M0);
        assert_eq!(BlendMode::from_index(17), None);
        assert_eq!(BlendMode::from_name("lighten"), Some(BlendMode::Max));
        for (alias, m) in [
            ("Lighten", BlendMode::Max),
            ("Darken", BlendMode::Min),
            ("Over", BlendMode::Normal),
        ] {
            assert_eq!(
                serde_json::from_value::<BlendMode>(alias.into()).unwrap(),
                m
            );
        }
        assert_eq!(PortType::Field(Elem::Color).to_string(), "Field<Color>");
    }

    #[test]
    fn graph_json() {
        let j = r#"{
          "schema": "luxgraph/graph@1.0.0",
          "id": "01JD8V7Q9H2N4K6M8P0R2T4V6X",
          "nodes": {
            "01JD8V7Q9H2N4K6M8P0R2T4V6Y": {"id": "01JD8V7Q9H2N4K6M8P0R2T4V6Y", "ty": "lux.gen.solid@1",
              "params": {"color": [1, 0, 0]}}
          },
          "edges": {}
        }"#;
        let g: Graph = serde_json::from_str(j).unwrap();
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.kind, GraphKind::Content);
        let back: Graph = serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
        assert_eq!(back, g);
    }
}
