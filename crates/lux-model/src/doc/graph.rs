//! 02 graph document model (`content/graphs/<GraphId>.json`, schema `luxgraph/graph@1.0.0`),
//! port types and blend modes. Re-exported as `lux_graph::model` (and `BlendMode` as
//! `lux_render::blend::BlendMode`).
//!
//! **Owner:** graph agent. Skeleton by Foundation (M0 subset: no subgraphs, presets, exposed
//! params, dynamic ports or edge conversions yet).

use std::collections::BTreeMap;
use std::fmt;

use indexmap::IndexMap;
use lux_core::id::{EdgeId, GraphId, NodeId};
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
    /// Author/description/tags (opaque in M0).
    #[serde(default)]
    pub meta: serde_json::Value,
    /// Opaque UI data (07).
    #[serde(default)]
    pub ui: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;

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
