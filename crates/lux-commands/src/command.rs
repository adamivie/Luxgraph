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

use std::collections::BTreeMap;

use lux_core::id::{AssemblyId, CanvasId, GroupId, SelectionId};
use lux_core::id::{
    AssetId, BusId, ControllerId, EdgeId, GraphId, InsertId, NodeId, PresetId, PropId, TrackId,
};
use lux_model::doc::asset::{AssetRef, AssetStorage};
use lux_model::doc::mixer::{ClipSlot, InsertOwner, Send, SendOwner, SlotClip, TrackScope};
use lux_model::doc::patch::StartAddress;
use lux_model::doc::stage::{EmitterId, NodeRangeSet, Transform3};
use lux_model::doc::stage_org::{SceneryId, SubPropId, ViewId};

use crate::stage_ops::{AlignMode, ImportFormat, Plane, RunRef, TaggableId, TransformTarget};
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
    /// Graph edits (02), optionally addressed inside an inline subgraph ([`GraphEdit::at`]).
    Graph(GraphEdit),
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
    /// A graph command on the document graph itself (`at` empty). Every handler builds its
    /// graph inverses with this; the graph handler re-addresses them to the command's `at`.
    #[must_use]
    pub fn graph(cmd: GraphCommand) -> Self {
        Self::Graph(GraphEdit::root(cmd))
    }

    /// Short human label used to derive a default undo label ("Set opacity", "Add node").
    #[must_use]
    pub fn label(&self) -> String {
        let (verb, noun) = self.label_parts();
        if noun.is_empty() {
            verb.to_owned()
        } else {
            format!("{verb} {noun}")
        }
    }

    /// Label of a batch of commands (01 §6.3 default undo label): `"Add node"`,
    /// `"Add 3 nodes"`, `"Set opacity"`, or `"Add node + 2 more"` for mixed batches.
    #[must_use]
    pub fn batch_label(commands: &[Self]) -> String {
        let Some(first) = commands.first() else {
            return "Edit".to_owned();
        };
        let n = commands.len();
        if n == 1 {
            return first.label();
        }
        let (verb, noun) = first.label_parts();
        if commands.iter().all(|c| c.label_parts() == (verb, noun)) && !noun.is_empty() {
            return format!("{verb} {n} {}", plural(noun));
        }
        format!("{} + {} more", first.label(), n - 1)
    }

    /// `(verb, noun)` of the default label. For `Set` the noun is the last key of the path.
    fn label_parts(&self) -> (&'static str, &str) {
        match self {
            Self::Set(s) => (
                "Set",
                s.path
                    .segs()
                    .iter()
                    .rev()
                    .find_map(|seg| match seg {
                        crate::path::Seg::Key(k) if k.parse::<lux_core::Id<()>>().is_err() => {
                            Some(k.as_str())
                        }
                        _ => None,
                    })
                    .unwrap_or("value"),
            ),
            Self::ListOp(ListOp::Insert { .. }) => ("Insert", "item"),
            Self::ListOp(ListOp::Remove { .. }) => ("Remove", "item"),
            Self::ListOp(ListOp::Move { .. }) => ("Move", "item"),
            Self::Project(c) => match c {
                ProjectCommand::ReplaceSettings { .. } | ProjectCommand::SetSettings { .. } => {
                    ("Edit", "project settings")
                }
                ProjectCommand::Rename { .. } => ("Rename", "project"),
                ProjectCommand::SetMeta { .. } => ("Edit", "project info"),
                ProjectCommand::SaveNodePreset { .. } => ("Save", "node preset"),
                ProjectCommand::DeleteNodePreset { .. } => ("Delete", "node preset"),
            },
            Self::Stage(c) => match c {
                StageCommand::AddProp { .. } => ("Add", "prop"),
                StageCommand::RemoveProp { .. } => ("Remove", "prop"),
                StageCommand::SetModel { .. } => ("Change", "prop model"),
                StageCommand::SetTransform { .. } => ("Move", "prop"),
                StageCommand::AddController { .. } => ("Add", "controller"),
                StageCommand::RemoveController { .. } => ("Remove", "controller"),
                StageCommand::SetPorts { .. } => ("Edit", "ports"),
                StageCommand::PatchRun { .. } => ("Patch", "run"),
                StageCommand::UnpatchRun { .. } => ("Unpatch", "run"),
                StageCommand::NudgeTransform { .. } => ("Nudge", "prop"),
                StageCommand::SetPixelPositions { .. } => ("Edit", "pixel positions"),
                StageCommand::SetHiddenNodes { .. } => ("Edit", "hidden nodes"),
                StageCommand::ReorderEmitters { .. } => ("Reorder", "props"),
                StageCommand::DuplicateEmitters { .. } => ("Duplicate", "props"),
                StageCommand::Mirror { .. } => ("Mirror", "props"),
                StageCommand::Align { .. } => ("Align", "props"),
                StageCommand::ConvertToPointCloud { .. } => ("Convert", "prop to points"),
                StageCommand::AddAssembly { .. } => ("Add", "assembly"),
                StageCommand::RemoveAssembly { .. } => ("Remove", "assembly"),
                StageCommand::SetParent { .. } => ("Re-parent", "item"),
                StageCommand::AddGroup { .. } => ("Add", "group"),
                StageCommand::RemoveGroup { .. } => ("Remove", "group"),
                StageCommand::SetGroupMembers { .. } => ("Edit", "group"),
                StageCommand::AddSubProp { .. } => ("Add", "subprop"),
                StageCommand::RemoveSubProp { .. } => ("Remove", "subprop"),
                StageCommand::SetTags { .. } => ("Edit", "tags"),
                StageCommand::SaveSelection { .. } => ("Save", "selection"),
                StageCommand::RemoveSelection { .. } => ("Remove", "selection"),
                StageCommand::AddCanvas { .. } => ("Add", "canvas"),
                StageCommand::RemoveCanvas { .. } => ("Remove", "canvas"),
                StageCommand::FitCanvasToMembers { .. } => ("Fit", "canvas"),
                StageCommand::AddScenery { .. } => ("Add", "scenery"),
                StageCommand::RemoveScenery { .. } => ("Remove", "scenery"),
                StageCommand::AddView { .. } => ("Add", "view"),
                StageCommand::RemoveView { .. } => ("Remove", "view"),
                StageCommand::Import { .. } => ("Import", "stage data"),
                StageCommand::SetStartAddress { .. } => ("Set", "start address"),
                StageCommand::MoveRun { .. } => ("Move", "run"),
            },
            Self::Graph(c) => match &c.cmd {
                GraphCommand::AddGraph { .. } => ("Add", "graph"),
                GraphCommand::RemoveGraph { .. } => ("Remove", "graph"),
                GraphCommand::ReplaceGraph { .. } => ("Replace", "graph"),
                GraphCommand::AddNode { .. } => ("Add", "node"),
                GraphCommand::RemoveNode { .. } => ("Remove", "node"),
                GraphCommand::RemoveNodes { .. } => ("Remove", "nodes"),
                GraphCommand::Connect { .. } => ("Connect", ""),
                GraphCommand::Disconnect { .. } => ("Disconnect", ""),
                GraphCommand::SetParam { param, .. } => ("Set", param.as_str()),
                GraphCommand::MoveNodes { .. } => ("Move", "nodes"),
                GraphCommand::SetBypass { .. } => ("Bypass", "node"),
                GraphCommand::SetSubgraph { .. } => ("Change", "subgraph"),
                GraphCommand::ExposeParam { .. } => ("Expose", "param"),
                GraphCommand::UnexposeParam { .. } => ("Unexpose", "param"),
                GraphCommand::GroupIntoSubgraph { .. } => ("Group", "into subgraph"),
                GraphCommand::ExplodeSubgraph { .. } => ("Explode", "subgraph"),
                GraphCommand::SavePreset { .. } => ("Save", "preset"),
                GraphCommand::DeletePreset { .. } => ("Delete", "preset"),
                GraphCommand::RecallPreset { .. } => ("Recall", "preset"),
                GraphCommand::ApplyNodePreset { .. } => ("Apply", "node preset"),
                GraphCommand::SetShaderSource { .. } => ("Edit", "shader"),
                GraphCommand::AddShaderNode { .. } => ("Add", "shader node"),
                GraphCommand::MaterializeConverter { .. } => ("Materialize", "converter"),
            },
            Self::Mixer(c) => match c {
                MixerCommand::AddTrack { .. } => ("Add", "track"),
                MixerCommand::RemoveTrack { .. } => ("Remove", "track"),
                MixerCommand::MoveTrack { .. } => ("Move", "track"),
                MixerCommand::GroupTracks { .. } => ("Group", "tracks"),
                MixerCommand::Ungroup { .. } => ("Ungroup", "tracks"),
                MixerCommand::AddBus { .. } => ("Add", "bus"),
                MixerCommand::RemoveBus { .. } => ("Remove", "bus"),
                MixerCommand::SetSend { .. } => ("Set", "send"),
                MixerCommand::AddInsert { .. } => ("Add", "insert"),
                MixerCommand::RemoveInsert { .. } => ("Remove", "insert"),
                MixerCommand::SetScope { .. } => ("Set", "scope"),
                MixerCommand::AddClipSlot { .. } => ("Add", "clip slot"),
                MixerCommand::RemoveClipSlot { .. } => ("Remove", "clip slot"),
                MixerCommand::SetSlotClip { .. } => ("Set", "clip"),
            },
            Self::Asset(c) => match c {
                AssetCommand::Register { .. } => ("Import", "asset"),
                AssetCommand::Remove { .. } => ("Remove", "asset"),
                AssetCommand::Relink { .. } => ("Relink", "asset"),
                AssetCommand::SetStorage { .. } => ("Change", "asset storage"),
            },
            Self::Extension { .. } => ("Extension", "edit"),
        }
    }
}

fn plural(noun: &str) -> String {
    if noun.ends_with('s') {
        noun.to_owned()
    } else {
        format!("{noun}s")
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

/// Project-level commands (06 §5.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProjectCommand {
    /// Replace the project settings object (`/project/settings`) wholesale. This is also the
    /// inverse of [`ProjectCommand::SetSettings`].
    ReplaceSettings {
        /// New settings (canonical JSON of `ProjectSettings`).
        settings: Value,
    },
    /// Merge-patch the project settings (RFC 7386: members set to `null` are removed, nested
    /// objects merge, everything else replaces).
    SetSettings {
        /// The merge patch (a JSON object).
        patch: Value,
    },
    /// Rename the project.
    Rename {
        /// New name.
        name: String,
    },
    /// Edit descriptive metadata; absent fields are left unchanged.
    SetMeta {
        /// New name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// New author.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<String>,
        /// New description.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// Store (or replace, by id) a project node preset (`NodePreset` JSON, 02 §16.1; `id`
    /// optional → server-generated) at `/project/node_presets/{id}` (M1c-C1 X4). The node type
    /// must exist and every value is validated against the type's params. Inverse: replacing
    /// restores the old preset at its position; adding is undone by `DeleteNodePreset`.
    SaveNodePreset {
        /// `NodePreset` JSON.
        preset: Value,
        /// Position in the library order (append, or keep the position when replacing, if
        /// `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Delete a project node preset. Inverse: `SaveNodePreset` with the old preset and index.
    DeleteNodePreset {
        /// Preset.
        preset: PresetId,
    },
}

/// Stage commands (03 §16.1, M1a subset for the M0 entities). Entities are carried as
/// canonical JSON so that client-supplied ids (01 §6.1 rule 3) and every model field
/// round-trip without a parallel DTO hierarchy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum StageCommand {
    /// Add a prop (`Prop` JSON; `id` optional → server-generated).
    AddProp {
        /// Prop JSON.
        prop: Value,
        /// Position in `emitter_order`; `None` leaves the prop unlisted (unlisted emitters are
        /// ordered after the listed ones, by id).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a prop. The handler captures the prop, its `emitter_order` position, the port
    /// runs that patch it and the selections that name it, so undo restores all of them.
    RemoveProp {
        /// Prop.
        prop: PropId,
    },
    /// Replace a prop's geometry model (`PropModel` JSON); parameter edits use `Set` paths.
    SetModel {
        /// Prop.
        prop: PropId,
        /// Model JSON.
        model: Value,
    },
    /// Set the transforms of several props (prop drags; gesture-coalescable).
    SetTransform {
        /// Props.
        props: Vec<PropId>,
        /// One transform per prop.
        transforms: Vec<Transform3>,
    },
    /// Add a controller (`Controller` JSON; `id` optional → server-generated).
    AddController {
        /// Controller JSON.
        controller: Value,
        /// Position in `controller_order`; `None` leaves it unlisted (unlisted controllers
        /// are patched after the listed ones, by id).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a controller.
    RemoveController {
        /// Controller.
        controller: ControllerId,
    },
    /// Replace a controller's ports (`Vec<Port>` JSON).
    SetPorts {
        /// Controller.
        controller: ControllerId,
        /// Ports JSON (physical port numbers `index` must be unique).
        ports: Value,
    },
    /// Insert a run into a port's daisy chain.
    PatchRun {
        /// Controller.
        controller: ControllerId,
        /// Physical port number (`Port.index`).
        port: u16,
        /// Position in the port's `runs` (`len` appends).
        index: u32,
        /// `PortRun` JSON.
        run: Value,
    },
    /// Remove a run from a port's daisy chain.
    UnpatchRun {
        /// Controller.
        controller: ControllerId,
        /// Physical port number (`Port.index`).
        port: u16,
        /// Position in the port's `runs`.
        index: u32,
    },
    // ---- M1e (03 §16.1, 09 C.5). Inverses are listed per variant. ----------------------------
    /// Add `delta` (metres) to the translation of several props. Inverse: `NudgeTransform`
    /// with `−delta`. Geometry-only dirt.
    NudgeTransform {
        /// Props.
        props: Vec<PropId>,
        /// Offset.
        delta: [f32; 3],
    },
    /// Replace the local positions of a point-cloud prop (`None` = hidden). Inverse: the old
    /// positions. Geometry-only dirt when the count is unchanged, topology otherwise.
    SetPixelPositions {
        /// Prop (must be a `PointCloud` with inline points).
        prop: PropId,
        /// Positions in wire order.
        positions: Vec<Option<[f32; 3]>>,
    },
    /// Replace a prop's hidden nodes. Inverse: the old set. Topology dirt.
    SetHiddenNodes {
        /// Prop.
        prop: PropId,
        /// Model node ranges.
        hidden: NodeRangeSet,
    },
    /// Replace `emitter_order` (must be a permutation of the listed emitters). Inverse: the
    /// old order. Topology dirt (rows move; state follows via PixelRemap).
    ReorderEmitters {
        /// New order.
        order: Vec<EmitterId>,
    },
    /// Duplicate props with new ids/names, offset by `offset`. Inverse: `RemoveProp` per copy.
    DuplicateEmitters {
        /// Props.
        props: Vec<PropId>,
        /// Offset of the copies.
        offset: [f32; 3],
        /// Ids for the copies (client-supplied; generated when shorter than `props`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        ids: Vec<PropId>,
    },
    /// Mirror props' transforms across a plane through their common centre (scale sign flip +
    /// position reflection). Inverse: `SetTransform` with the old transforms.
    Mirror {
        /// Props.
        props: Vec<PropId>,
        /// Plane.
        plane: Plane,
    },
    /// Align / distribute props. Inverse: `SetTransform` with the old transforms.
    Align {
        /// Props (the first is the anchor for align modes).
        props: Vec<PropId>,
        /// Mode.
        mode: AlignMode,
    },
    /// Replace a parametric model by an equivalent `PointCloud` (same wire order, positions
    /// baked). Inverse: `SetModel` with the old model.
    ConvertToPointCloud {
        /// Prop.
        prop: PropId,
    },
    /// Add an assembly (`Assembly` JSON). Inverse: `RemoveAssembly`.
    AddAssembly {
        /// Assembly JSON.
        assembly: Value,
    },
    /// Remove an assembly; children are re-parented to its parent keeping world transforms.
    /// Inverse: `AddAssembly` + `SetParent` per child (captured).
    RemoveAssembly {
        /// Assembly.
        assembly: AssemblyId,
    },
    /// Re-parent a prop, assembly or scenery object. Inverse: `SetParent` with the old parent
    /// (and the old local transform when `keep_world`).
    SetParent {
        /// Target.
        target: TransformTarget,
        /// New parent.
        parent: Option<AssemblyId>,
        /// Recompute the local transform so the world transform is unchanged.
        #[serde(default)]
        keep_world: bool,
    },
    /// Add a group (`Group` JSON). Inverse: `RemoveGroup`.
    AddGroup {
        /// Group JSON.
        group: Value,
    },
    /// Remove a group (references in other groups and selections are captured and removed).
    /// Inverse: `AddGroup` + restored references.
    RemoveGroup {
        /// Group.
        group: GroupId,
    },
    /// Replace a group's members (`Vec<GroupMember>` JSON; cycles rejected). Inverse: the old
    /// members. Membership dirt.
    SetGroupMembers {
        /// Group.
        group: GroupId,
        /// Members JSON.
        members: Value,
    },
    /// Add a subprop (`SubProp` JSON). Inverse: `RemoveSubProp`.
    AddSubProp {
        /// Subprop JSON.
        subprop: Value,
    },
    /// Remove a subprop. Inverse: `AddSubProp` + restored references.
    RemoveSubProp {
        /// Subprop.
        subprop: SubPropId,
    },
    /// Replace the tags of a prop, controller or group. Inverse: the old tags.
    SetTags {
        /// Target.
        target: TaggableId,
        /// Tags (validated `[a-z0-9_\-/.]+`).
        tags: Vec<String>,
    },
    /// Save a selection (`NamedSelection` JSON). Inverse: `RemoveSelection`.
    SaveSelection {
        /// Selection JSON.
        selection: Value,
    },
    /// Remove a saved selection. Inverse: `SaveSelection`.
    RemoveSelection {
        /// Selection.
        selection: SelectionId,
    },
    /// Add a canvas (`Canvas` JSON). Inverse: `RemoveCanvas`.
    AddCanvas {
        /// Canvas JSON.
        canvas: Value,
        /// Position in `canvas_order`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a canvas (graphs naming it fall back to the default canvas with `S0140`).
    /// Inverse: `AddCanvas` at the old index.
    RemoveCanvas {
        /// Canvas.
        canvas: CanvasId,
    },
    /// Freeze a canvas' bounds to its members' current fit (`Fit` → `Fixed`). Inverse: `Set`
    /// of the old bounds.
    FitCanvasToMembers {
        /// Canvas.
        canvas: CanvasId,
    },
    /// Add a scenery object (`Scenery` JSON). Inverse: `RemoveScenery`.
    AddScenery {
        /// Scenery JSON.
        scenery: Value,
    },
    /// Remove a scenery object. Inverse: `AddScenery`.
    RemoveScenery {
        /// Scenery.
        scenery: SceneryId,
    },
    /// Add a named view (`View` JSON). Inverse: `RemoveView`. No compile dirt.
    AddView {
        /// View JSON.
        view: Value,
    },
    /// Remove a named view. Inverse: `AddView`.
    RemoveView {
        /// View.
        view: ViewId,
    },
    /// Import inline data (≤ 1 MiB; larger imports go through an asset and the same handler).
    /// Expands to the `Add*` commands it performs; inverse: their inverses in reverse order.
    Import {
        /// Format.
        format: ImportFormat,
        /// File text.
        data: String,
    },
    /// Set the start address of one port run (09 C.2; the "Set to Auto" fixes of S0806 and
    /// S0807). Inverse: the old start address.
    SetStartAddress {
        /// Run.
        run: RunRef,
        /// New start.
        start: StartAddress,
    },
    /// Move a run to another port/position (09 C.5 "Move to next free port" fix of S0809).
    /// Inverse: `MoveRun` back.
    MoveRun {
        /// Current position.
        from: RunRef,
        /// New position (`index` = len appends).
        to: RunRef,
    },
}

/// Node and edge order of a graph (`ReplaceGraph::order`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphOrder {
    /// Node ids in graph order.
    #[serde(default)]
    pub nodes: Vec<NodeId>,
    /// Edge ids in graph order.
    #[serde(default)]
    pub edges: Vec<EdgeId>,
}

impl GraphOrder {
    /// The order of `graph`.
    #[must_use]
    pub fn of(graph: &lux_model::doc::graph::Graph) -> Self {
        Self {
            nodes: graph.nodes.keys().copied().collect(),
            edges: graph.edges.keys().copied().collect(),
        }
    }

    /// Reorders `graph`: listed ids first (in list order), the rest after in their order.
    pub fn apply(&self, graph: &mut lux_model::doc::graph::Graph) {
        let rank_n: std::collections::HashMap<NodeId, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(i, k)| (*k, i))
            .collect();
        let rank_e: std::collections::HashMap<EdgeId, usize> = self
            .edges
            .iter()
            .enumerate()
            .map(|(i, k)| (*k, i))
            .collect();
        graph
            .nodes
            .sort_by_cached_key(|k, _| rank_n.get(k).copied().unwrap_or(usize::MAX));
        graph
            .edges
            .sort_by_cached_key(|k, _| rank_e.get(k).copied().unwrap_or(usize::MAX));
    }
}

/// Host chain of an inline subgraph, outermost first: `[]` addresses the document graph,
/// `[h1]` the inline graph of subgraph node `h1` of that graph, `[h1, h2]` the inline graph of
/// node `h2` inside it, and so on (M1c-C1 X1). Every host must be a subgraph node with
/// `SubgraphRef::Inline` content; a linked subgraph is edited in its library graph instead.
pub type SubgraphPath = Vec<NodeId>;

/// A [`GraphCommand`] with its target graph (M1c-C1 X1, the M1c-B2 proposal).
///
/// On the wire `at` is a sibling member of `op` and is omitted when empty, so the JSON of a
/// command on a document graph is unchanged:
/// `{"op": "add_node", "graph": G, "at": [H], "node": {…}}` adds a node to the inline graph of
/// subgraph node `H` of graph `G`. `graph` always names the outermost (document) graph.
///
/// Rules (the graph handler enforces them):
/// * every inverse the command produces carries the same `at` (exact, undoable);
/// * `add_graph` / `remove_graph` reject a non-empty `at`; `replace_graph` with `at` replaces
///   the inline graph (the payload id must equal the inline graph's id);
/// * the dirt is the outermost graph's, with the compile limited to that subgraph's
///   instances (incremental compile of the changed inline graph only);
/// * live param edits inside the inline graph keep the value fast path (their slot path is
///   the nested param path, 02 §21 item 2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphEdit {
    /// Inline host chain inside `graph` (empty: the document graph).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: SubgraphPath,
    /// The command.
    #[serde(flatten)]
    pub cmd: GraphCommand,
}

impl GraphEdit {
    /// `cmd` on the document graph itself.
    #[must_use]
    pub const fn root(cmd: GraphCommand) -> Self {
        Self {
            at: Vec::new(),
            cmd,
        }
    }

    /// `cmd` inside the inline subgraph reached through `at`.
    #[must_use]
    pub const fn at(at: SubgraphPath, cmd: GraphCommand) -> Self {
        Self { at, cmd }
    }
}

impl From<GraphCommand> for GraphEdit {
    fn from(cmd: GraphCommand) -> Self {
        Self::root(cmd)
    }
}

/// Graph commands (02 §4.7, M1a subset).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum GraphCommand {
    /// Create a graph (`Graph` JSON; `id` optional → server-generated).
    AddGraph {
        /// Graph JSON.
        graph: Value,
    },
    /// Delete a graph (rejected while a track plays it).
    RemoveGraph {
        /// Graph.
        graph: GraphId,
    },
    /// Replace a whole graph (imports, agent rewrites). Inverse is `ReplaceGraph` with the old one.
    ReplaceGraph {
        /// Graph JSON (must carry the same id).
        graph: Value,
        /// Node / edge order to restore (JSON objects do not keep order). Inverses always
        /// carry it so undo restores the graph exactly; ids it does not list keep their
        /// payload order after the listed ones.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<GraphOrder>,
    },
    /// Add a node (`Node` JSON; type checked against the [`NodeCatalog`](crate::NodeCatalog)).
    AddNode {
        /// Graph.
        graph: GraphId,
        /// Node JSON.
        node: Value,
        /// Position in the graph's node order (append if `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a node and every edge touching it (captured for undo).
    RemoveNode {
        /// Graph.
        graph: GraphId,
        /// Node.
        node: NodeId,
    },
    /// Remove several nodes and every edge touching them.
    RemoveNodes {
        /// Graph.
        graph: GraphId,
        /// Nodes.
        nodes: Vec<NodeId>,
    },
    /// Connect two ports. An existing edge into the same input is replaced (one edge per
    /// input); the inverse restores it.
    Connect {
        /// Graph.
        graph: GraphId,
        /// Edge JSON (`id` optional).
        edge: Value,
        /// Position in the graph's edge order (append if `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove an edge.
    Disconnect {
        /// Graph.
        graph: GraphId,
        /// Edge.
        edge: EdgeId,
    },
    /// Set (or, with `value: None`, reset to its default) a node parameter. Live params take
    /// the value-only fast path (no compile); structural params recompile the graph.
    SetParam {
        /// Graph.
        graph: GraphId,
        /// Node.
        node: NodeId,
        /// Param key.
        param: String,
        /// New value (canonical JSON of the param kind); `None` removes the stored value.
        #[serde(default)]
        value: Option<Value>,
    },
    /// Move nodes in the editor (UI-only: no compile; coalescable).
    MoveNodes {
        /// Graph.
        graph: GraphId,
        /// New positions.
        moves: Vec<NodeMove>,
    },
    /// Set a node's default bypass.
    SetBypass {
        /// Graph.
        graph: GraphId,
        /// Node.
        node: NodeId,
        /// Bypassed.
        bypass: bool,
    },
    /// Set (or, with `None`, clear) the content of a subgraph node (02 §4.3: link to a
    /// library graph, embed a copy, unlink). `SubgraphRef` JSON. Linking a graph that
    /// (transitively) contains this graph is rejected.
    SetSubgraph {
        /// Graph holding the subgraph node.
        graph: GraphId,
        /// The subgraph node.
        node: NodeId,
        /// New content (`{"Inline": Graph}` / `{"Linked": {"library": id}}`).
        #[serde(default)]
        subgraph: Option<Value>,
    },
    /// Declare (or replace, by key) an exposed param of a graph (`ExposedParam` JSON) at
    /// `index` of the graph's exposed order (append, or keep the position when replacing, if
    /// `None`).
    ExposeParam {
        /// Graph declaring the param.
        graph: GraphId,
        /// `ExposedParam` JSON.
        param: Value,
        /// Position.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove an exposed param declaration.
    UnexposeParam {
        /// Graph.
        graph: GraphId,
        /// Exposed key.
        key: String,
    },
    /// Move `nodes` into a new inline subgraph node (02 §4.7 `GroupIntoSubgraph`): edges
    /// crossing the boundary become interface ports of the inner graph. The inner nodes keep
    /// their ids; interface nodes and edges get ids derived from `host`.
    GroupIntoSubgraph {
        /// Graph.
        graph: GraphId,
        /// Nodes to group (at least one; no graph input/output nodes).
        nodes: Vec<NodeId>,
        /// Id of the new subgraph node (`None` → server-generated).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<NodeId>,
        /// Name of the inner graph and label of the node.
        #[serde(default)]
        name: String,
    },
    /// Inline a subgraph node's content one level into its graph (02 §4.7
    /// `ExplodeSubgraph`). The inner nodes take the ids the compiler gave them at run time,
    /// so their state survives.
    ExplodeSubgraph {
        /// Graph.
        graph: GraphId,
        /// The subgraph node.
        node: NodeId,
    },
    /// Store a graph preset (`GraphPreset` JSON; `id` optional). An empty `values` list
    /// captures the current values of the preset's `scope`.
    SavePreset {
        /// Graph.
        graph: GraphId,
        /// `GraphPreset` JSON.
        preset: Value,
        /// Position in the preset order (append if `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Delete a graph preset.
    DeletePreset {
        /// Graph.
        graph: GraphId,
        /// Preset.
        preset: PresetId,
    },
    /// Edit recall of a graph preset (02 §16.2): writes its values into the document as one
    /// undoable step. Live params take the value-only fast path; values for nodes or params
    /// that no longer exist are skipped with a warning.
    RecallPreset {
        /// Graph.
        graph: GraphId,
        /// Preset.
        preset: PresetId,
    },
    /// Apply a node preset (02 §16.1 `NodePreset` values) to one node as one undoable step;
    /// `null` resets a param to its default.
    ApplyNodePreset {
        /// Graph.
        graph: GraphId,
        /// Node.
        node: NodeId,
        /// Values by param key.
        values: BTreeMap<String, Option<Value>>,
    },
    /// Replace the WGSL source of a shader node (02 §10): the source is stored in the node's
    /// `source` param and the node type follows the source's content hash
    /// (`user.shader:<hash>`), so an edit recompiles exactly that node (hot reload).
    ///
    /// `params: None` reconciles the node's params with the new source (M1c-B1 §6): a param
    /// the new source still declares keeps its value when the value is valid for the new
    /// declaration (same name, compatible kind), any other param is dropped (it reads its
    /// default; new params read theirs). `params: Some(map)` sets the node's params other than
    /// `source` to exactly `map` (each value validated against the new type); the inverse
    /// records the full previous `(source, params)`, so undo is exact.
    SetShaderSource {
        /// Graph.
        graph: GraphId,
        /// Shader node.
        node: NodeId,
        /// WGSL source with `//!` directives.
        source: String,
        /// Exact params (other than `source`), or `None` to reconcile.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<serde_json::Map<String, Value>>,
    },
    /// Add a WGSL shader node (02 §10, M1c-B1 §8). The engine computes the node type
    /// (`user.shader:<sha256>`) from `source`; clients never send it. A client may send a
    /// project-relative `file` instead of `source`: the Control service reads it into `source`
    /// before the command is applied (and keeps `file` as the node's hot-reload path), so the
    /// journal records a self-contained command. The inverse is `RemoveNode`.
    AddShaderNode {
        /// Graph.
        graph: GraphId,
        /// Node id (generated if `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<NodeId>,
        /// WGSL source with `//!` directives.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        /// Project-relative `.wgsl` path (hot reload; resolved into `source` by the service).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        /// Editor position.
        #[serde(default)]
        pos: [f32; 2],
        /// Initial param values by key (validated against the shader's declarations).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<serde_json::Map<String, Value>>,
        /// Display label.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// Position in the graph's node order (append if `None`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Turn the auto-converter chain of `edge` into real nodes (02 §3.6, §4.7
    /// `MaterializeConverter`, M1c-C1 X2). The new nodes take exactly the ids the compiler
    /// derives for the hidden converter nodes (`hash(edge, tag)`, `lux_graph::autoconv`), and
    /// the chain edges the derived hidden edge ids, so the converters' state (e.g.
    /// `EdgeDetect`'s previous bit) survives. `edge` is removed. Rejected if the edge needs no
    /// converter node. Inverse: `RemoveNodes` of the converter nodes (which removes the chain
    /// edges) then `Connect` of the original edge at its old index.
    MaterializeConverter {
        /// Graph.
        graph: GraphId,
        /// The edge carrying the auto-converter.
        edge: EdgeId,
    },
}

/// One node position of [`GraphCommand::MoveNodes`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeMove {
    /// Node.
    pub node: NodeId,
    /// New editor position.
    pub pos: [f32; 2],
}

/// Mixer commands (05 §3.7). Scalar strip properties (opacity, intensity, blend, mute, solo,
/// name, colour), slot flags (`has_stop`), `autoplay`, `launch_quantize` and insert fields use
/// the generic [`Command::Set`] / [`Command::ListOp`]; structure (tracks, groups, buses, sends,
/// inserts), scopes and the clip-slot grid use these (validated, exact inverses, 05-12).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
#[non_exhaustive]
pub enum MixerCommand {
    /// Add a track (`Track` JSON; `id` optional) at `index` in `track_order` (append if `None`).
    AddTrack {
        /// Track JSON.
        track: Value,
        /// Position in track order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a track (captured with its strip and clip for undo).
    RemoveTrack {
        /// Track.
        track: TrackId,
    },
    /// Move a track to position `to` of `track_order` (position after removal).
    MoveTrack {
        /// Track.
        track: TrackId,
        /// Destination.
        to: u32,
    },
    /// Wrap sibling tracks (all top-level, or all children of one group) in a new group track
    /// (`Track` JSON, `id` optional; its `kind` becomes `Group` with `tracks` as children in
    /// the given order). The group takes the position of the first listed track.
    GroupTracks {
        /// Group track JSON.
        group: Value,
        /// Tracks to wrap.
        tracks: Vec<TrackId>,
    },
    /// Dissolve a group: its children take its place in its parent, in order.
    Ungroup {
        /// Group track.
        group: TrackId,
    },
    /// Add a return bus (`Bus` JSON, `id` optional) at `index` of `master.bus_order` (append if
    /// `None`).
    AddBus {
        /// Bus JSON.
        bus: Value,
        /// Position in bus order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove a bus together with every send that targets it (captured for undo).
    RemoveBus {
        /// Bus.
        bus: BusId,
    },
    /// Create, replace or (with `send: None`) remove the send of `owner` to `bus`. A bus may
    /// send only to buses after it in `master.bus_order` (05 invariant M6).
    SetSend {
        /// Sending track or bus.
        owner: SendOwner,
        /// Target bus.
        bus: BusId,
        /// The send, or `None` to remove it.
        #[serde(default)]
        send: Option<Send>,
    },
    /// Add an insert (`Insert` JSON, `id` optional) to `owner`'s chain at `index` (append if
    /// `None`).
    AddInsert {
        /// Chain owner.
        owner: InsertOwner,
        /// Insert JSON.
        insert: Value,
        /// Position in the chain.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove an insert from `owner`'s chain.
    RemoveInsert {
        /// Chain owner.
        owner: InsertOwner,
        /// Insert.
        insert: InsertId,
    },
    /// Set (or with `scope: None` clear) a track's scope (05 §6.1). The inverse restores the
    /// previous scope.
    SetScope {
        /// Track.
        track: TrackId,
        /// The scope, or `None` for the whole stage.
        #[serde(default)]
        scope: Option<TrackScope>,
    },
    /// Insert a clip slot into `track`'s grid at `index` (append if `None`); `slot` defaults
    /// to an empty slot with a stop button. `autoplay` at or after `index` shifts with it.
    AddClipSlot {
        /// Track.
        track: TrackId,
        /// The slot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<ClipSlot>,
        /// Position in the grid.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<u32>,
    },
    /// Remove clip slot `slot` of `track` (captured for undo). An `autoplay` naming it is
    /// cleared; one after it shifts down.
    RemoveClipSlot {
        /// Track.
        track: TrackId,
        /// Slot index.
        slot: u32,
    },
    /// Put `clip` into slot `slot` of `track` (`None` empties it). The clip's graph must
    /// exist and its id must not be used by another slot of the track.
    SetSlotClip {
        /// Track.
        track: TrackId,
        /// Slot index.
        slot: u32,
        /// The clip, or `None`.
        #[serde(default)]
        clip: Option<SlotClip>,
    },
}

/// Asset registry commands (06 §5.1, §16.7). Bytes are stored by the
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
    /// Unregister an asset (rejected while referenced; bytes stay until GC on save).
    Remove {
        /// Asset.
        asset: AssetId,
    },
    /// Point an asset at new content / location (the id stays, so references survive).
    Relink {
        /// Asset.
        asset: AssetId,
        /// Replacement record (same id).
        to: Box<AssetRef>,
    },
    /// Switch an asset between embedded and external storage.
    SetStorage {
        /// Asset.
        asset: AssetId,
        /// New storage.
        storage: AssetStorage,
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
