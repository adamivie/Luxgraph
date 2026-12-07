//! The [`Command`] enum (01 §6.1).
//!
//! Commands are intent-level, typed and self-contained. Atomicity belongs to the
//! [`CommandEnvelope`](crate::CommandEnvelope); there is no batch variant. Every command has a
//! canonical JSON form (`{"kind": "...", "args": ...}`) used by the journal, MCP and tests.
//!
//! M1a defines the subsystem enums for the entities that exist since M0 (project, stage,
//! graph, mixer, asset). Session / arrangement / modulation / mapping / cue commands are added
//! by later waves as new top-level variants; the enums are `#[non_exhaustive]` for that reason.
//! Values are carried as `serde_json::Value` in the canonical JSON encoding of the target
//! (typed by the property schema at apply time, 01 §6.2).

use lux_core::id::{AssetId, ControllerId, EdgeId, GraphId, NodeId, PropId, TrackId};
use lux_model::doc::asset::AssetRef;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path::DocPath;

/// A document command (01 §6.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "args", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Command {
    /// Generic property write (param defaults, names, colours, flags).
    Set(SetProperty),
    /// Insert/remove/move in an ordered collection addressed by [`DocPath`].
    ListOp(ListOp),
    /// Project settings and metadata (06).
    Project(ProjectCommand),
    /// Stage edits (03).
    Stage(StageCommand),
    /// Graph edits (02).
    Graph(GraphCommand),
    /// Mixer topology edits (05).
    Mixer(MixerCommand),
    /// Asset registry edits (06 §16.7).
    Asset(AssetCommand),
    /// Opaque extension command: round-tripped and journaled, no engine effect.
    Extension {
        /// Namespace (e.g. `"com.vendor.plugin"`).
        ns: String,
        /// Payload.
        cmd: Value,
    },
}

impl Command {
    /// Short human label used to derive a default undo label ("Set opacity", "Add node").
    #[must_use]
    pub fn label(&self) -> String {
        unimplemented!("owner: commands agent")
    }
}

/// Generic property write (01 §6.1). Inverse is `Set` with the old value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetProperty {
    /// Target property.
    pub path: DocPath,
    /// New value (canonical JSON of the property type).
    pub value: Value,
    /// Optional compare-and-set precondition: the current value must equal this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Value>,
}

/// Ordered-collection edit (01 §6.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ListOp {
    /// Insert `item` at `index` (`index == len` appends).
    Insert {
        /// The list.
        list: DocPath,
        /// Position.
        index: u32,
        /// Item (typed by the list schema).
        item: Value,
    },
    /// Remove the element at `index`.
    Remove {
        /// The list.
        list: DocPath,
        /// Position.
        index: u32,
        /// Optional precondition: the element's id must be this.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expect_id: Option<crate::envelope::AnyId>,
    },
    /// Move an element.
    Move {
        /// The list.
        list: DocPath,
        /// Source position.
        from: u32,
        /// Destination position (after removal).
        to: u32,
    },
}

/// Project-level commands (06).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProjectCommand {
    /// Replace the project settings object (`/project/settings`) wholesale.
    ReplaceSettings {
        /// New settings (canonical JSON of `ProjectSettings`).
        settings: Value,
    },
    /// Rename the project.
    Rename {
        /// New name.
        name: String,
    },
}

/// Stage commands (03). Entities are carried as canonical JSON so that client-supplied ids
/// (01 §6.1 rule 3) and every model field round-trip without a parallel DTO hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StageCommand {
    /// Add a prop (`Prop` JSON; `id` optional → server-generated).
    AddProp {
        /// Prop JSON.
        prop: Value,
    },
    /// Remove a prop; the handler captures it (and its patch/selection references) for undo.
    RemoveProp {
        /// Prop.
        prop: PropId,
    },
    /// Replace a prop's model/pixel positions (geometry-only dirt, 03 SC-03-7).
    SetPixelPositions {
        /// Prop.
        prop: PropId,
        /// Positions JSON (model-specific).
        positions: Value,
    },
    /// Add a controller (`Controller` JSON).
    AddController {
        /// Controller JSON.
        controller: Value,
    },
    /// Remove a controller.
    RemoveController {
        /// Controller.
        controller: ControllerId,
    },
    /// Patch a prop's emitter range onto a controller port.
    PatchPort {
        /// Controller.
        controller: ControllerId,
        /// Port index.
        port: u32,
        /// Patch entry JSON (prop, range, start universe/channel …).
        patch: Value,
    },
}

/// Graph commands (02).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GraphCommand {
    /// Create a graph (`Graph` JSON).
    AddGraph {
        /// Graph JSON.
        graph: Value,
    },
    /// Delete a graph.
    RemoveGraph {
        /// Graph.
        graph: GraphId,
    },
    /// Replace a whole graph (imports, agent rewrites). Inverse is `ReplaceGraph` with the old one.
    ReplaceGraph {
        /// Graph JSON (must carry the same id).
        graph: Value,
    },
    /// Add a node (`Node` JSON; type checked against the [`NodeCatalog`](crate::NodeCatalog)).
    AddNode {
        /// Graph.
        graph: GraphId,
        /// Node JSON.
        node: Value,
    },
    /// Remove a node and every edge touching it (captured for undo).
    RemoveNode {
        /// Graph.
        graph: GraphId,
        /// Node.
        node: NodeId,
    },
    /// Connect two ports.
    Connect {
        /// Graph.
        graph: GraphId,
        /// Edge JSON (`id` optional).
        edge: Value,
    },
    /// Remove an edge.
    Disconnect {
        /// Graph.
        graph: GraphId,
        /// Edge.
        edge: EdgeId,
    },
}

/// Mixer commands (05).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum MixerCommand {
    /// Add a track (`Track` JSON) at `index` (append if `None`).
    AddTrack {
        /// Track JSON.
        track: Value,
        /// Position in track order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a track (captured with its clips/inserts for undo).
    RemoveTrack {
        /// Track.
        track: TrackId,
    },
}

/// Asset registry commands (06 §16.7). Bytes are stored by the
/// `AssetStore` before `Register`; registration is the undoable part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum AssetCommand {
    /// Register a stored asset.
    Register {
        /// The asset record.
        asset: Box<AssetRef>,
    },
    /// Unregister an asset (bytes stay until GC on save).
    Remove {
        /// Asset.
        asset: AssetId,
    },
    /// Point an asset at a new external location / content.
    Relink {
        /// Asset.
        asset: AssetId,
        /// Replacement record (same id).
        to: Box<AssetRef>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_shape() {
        let c = Command::Set(SetProperty {
            path: DocPath::parse("/project/name").unwrap(),
            value: Value::from("Show"),
            expect: None,
        });
        let j = serde_json::to_value(&c).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"kind": "set", "args": {"path": "/project/name", "value": "Show"}})
        );
        let back: Command = serde_json::from_value(j).unwrap();
        assert_eq!(back, c);
    }
}
