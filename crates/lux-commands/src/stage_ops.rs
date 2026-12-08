//! Helper payload types of the M1e [`StageCommand`](crate::StageCommand) variants (03 §16.1,
//! 09 C.5 fixes).
//!
//! **Owner:** stage agent (M1e); `SetStartAddress`/`MoveRun` payloads: patch agent.

use lux_core::id::{AssemblyId, ControllerId, GroupId, PropId};
use lux_model::doc::stage_org::SceneryId;
use serde::{Deserialize, Serialize};

/// Something with a transform and a parent assembly.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum TransformTarget {
    /// A prop.
    Prop(PropId),
    /// An assembly.
    Assembly(AssemblyId),
    /// A scenery object.
    Scenery(SceneryId),
}

/// Something with tags.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum TaggableId {
    /// A prop.
    Prop(PropId),
    /// A controller.
    Controller(ControllerId),
    /// A group.
    Group(GroupId),
}

/// Mirror plane through the selection's bounding-box centre (world axes).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Plane {
    /// Mirror x.
    Yz,
    /// Mirror y.
    Xz,
    /// Mirror z.
    Xy,
}

/// Align / distribute modes (bounding boxes in world space).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignMode {
    /// Align minimum x.
    Left,
    /// Align maximum x.
    Right,
    /// Align maximum y.
    Top,
    /// Align minimum y.
    Bottom,
    /// Align maximum z.
    Front,
    /// Align minimum z.
    Back,
    /// Align x centres.
    CenterX,
    /// Align y centres.
    CenterY,
    /// Align z centres.
    CenterZ,
    /// Equal gaps along x.
    DistributeX,
    /// Equal gaps along y.
    DistributeY,
    /// Equal gaps along z.
    DistributeZ,
}

/// Format of an inline import (03 §14).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    /// xLights `.xmodel` (one model).
    XlightsXmodel,
    /// xLights `xlights_rgbeffects.xml` (models, groups, submodels).
    XlightsRgbEffects,
    /// xLights `xlights_networks.xml` (controllers).
    XlightsNetworks,
    /// CSV / JSON point list → point-cloud prop.
    Points,
}

/// Address of one port run.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RunRef {
    /// Controller.
    pub controller: ControllerId,
    /// Physical port number (`Port.index`).
    pub port: u16,
    /// Position in the port's `runs`.
    pub index: u32,
}
