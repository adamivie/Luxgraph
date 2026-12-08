//! The canonical JSON view of a [`Document`] (01 §10.5): one tree rooted at `/`, the same
//! logical content as the project files, ids as object keys for maps, arrays for ordered
//! collections.
//!
//! Top-level members: `/project`, `/stage`, `/graphs/{id}`, `/mixer`, `/assets/{id}`.
//! Later waves add `/arrangement`, `/session`, … as the model grows.
//!
//! ## How generic reads and writes work
//! Every path is resolved to an **anchor**: the smallest typed unit of the Document that
//! contains it (a prop, a controller, a node, a track, the project metadata, a stage field …)
//! plus the remaining segments inside that unit. A read serializes only the anchor and walks
//! the rest; a write serializes the anchor, replaces the value at the rest, deserializes the
//! anchor back into its Rust type (this is the property schema: shape and type errors become
//! [`ValidationReason::TypeMismatch`]) and finally checks that the stored value is the value
//! that was requested (catching unknown members that serde would silently ignore). Cost is
//! O(size of the anchor), never O(document).
//!
//! All values are produced with `serde_json::to_value`, so `f32` document fields appear as the
//! exact `f64` widening of the stored `f32`; a write → read → write cycle is therefore exact.

use std::sync::Arc;

use lux_core::id::{AssemblyId, CanvasId, GroupId};
use lux_core::id::{
    AssetId, BusId, ColorProfileId, ControllerId, EdgeId, GraphId, NodeId, PropId, SelectionId,
    TrackId,
};
use lux_model::Document;
use lux_model::doc::asset::AssetRef;
use lux_model::doc::canvas::Canvas;
use lux_model::doc::graph::{
    Edge, Graph, GraphInterface, GraphKind, GraphSettings, NodeInstance, SubgraphRef,
};
use lux_model::doc::mixer::{Bus, Master, SessionSettings, Track};
use lux_model::doc::output::{ColorProfile, PowerModel};
use lux_model::doc::stage::{Controller, EmitterId, NamedSelection, Prop, StageSettings};
use lux_model::doc::stage_org::{
    Assembly, Group, Scenery, SceneryId, SubProp, SubPropId, View, ViewId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::handler::ValidationReason;
use crate::json;
use crate::path::{DocPath, Seg};

/// Plain fields of `/stage` (the entity maps are anchors of their own).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StageField {
    /// `/stage/settings`.
    Settings,
    /// `/stage/emitter_order`.
    EmitterOrder,
    /// `/stage/controller_order`.
    ControllerOrder,
    /// `/stage/power`.
    Power,
    /// `/stage/canvas_order` (M1e).
    CanvasOrder,
}

/// Plain fields of `/mixer`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MixerField {
    /// `/mixer/schema` (read-only).
    Schema,
    /// `/mixer/track_order`.
    TrackOrder,
    /// `/mixer/master`.
    Master,
    /// `/mixer/session` (session view settings, 05 §7).
    Session,
}

/// Plain fields of `/graphs/{id}` (nodes and edges are anchors of their own).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GraphField {
    /// `schema` (read-only).
    Schema,
    /// `id` (read-only).
    Id,
    /// `kind`.
    Kind,
    /// `name`.
    Name,
    /// `interface`.
    Interface,
    /// `settings`.
    Settings,
    /// `exposed` (read-only here: edited by `ExposeParam` / `UnexposeParam`).
    Exposed,
    /// `presets` (read-only here: edited by `SavePreset` / `DeletePreset`).
    Presets,
    /// `meta`.
    Meta,
    /// `ui`.
    Ui,
}

/// The typed unit a path resolves into.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Anchor {
    /// `/project` (the whole `ProjectMeta`).
    Project,
    /// A plain stage field.
    Stage(StageField),
    /// `/stage/props/{id}`.
    Prop(PropId),
    /// `/stage/selections/{id}`.
    Selection(SelectionId),
    /// `/stage/controllers/{id}`.
    Controller(ControllerId),
    /// `/stage/color_profiles/{id}`.
    ColorProfile(ColorProfileId),
    /// `/stage/assemblies/{id}` (M1e).
    Assembly(AssemblyId),
    /// `/stage/groups/{id}` (M1e).
    Group(GroupId),
    /// `/stage/subprops/{id}` (M1e).
    SubProp(SubPropId),
    /// `/stage/canvases/{id}` (M1e).
    Canvas(CanvasId),
    /// `/stage/scenery/{id}` (M1e).
    Scenery(SceneryId),
    /// `/stage/views/{id}` (M1e).
    View(ViewId),
    /// A plain graph field.
    Graph(GraphId, GraphField),
    /// `/graphs/{g}/nodes/{n}`.
    Node(GraphId, NodeId),
    /// `/graphs/{g}/edges/{e}`.
    Edge(GraphId, EdgeId),
    /// A plain mixer field.
    Mixer(MixerField),
    /// `/mixer/tracks/{id}`.
    Track(TrackId),
    /// `/mixer/buses/{id}`.
    Bus(BusId),
    /// `/assets/{id}`.
    Asset(AssetId),
}

impl Anchor {
    /// Entities (as opposed to plain fields) are replaced only through their subsystem
    /// commands, never by a generic `Set` on their root.
    pub(crate) fn is_entity(self) -> bool {
        !matches!(self, Self::Stage(_) | Self::Graph(..) | Self::Mixer(_))
    }
}

/// A path split into its anchor and the segments inside the anchor's value.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Resolved<'p> {
    /// The anchor.
    pub(crate) anchor: Anchor,
    /// Remaining segments.
    pub(crate) rest: &'p [Seg],
}

/// Collections and sections that are not inside any anchor.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Section {
    Root,
    Stage,
    StageProps,
    StageSelections,
    StageControllers,
    StageColorProfiles,
    StageAssemblies,
    StageGroups,
    StageSubProps,
    StageCanvases,
    StageScenery,
    StageViews,
    Graphs,
    Graph(GraphId),
    GraphNodes(GraphId),
    GraphEdges(GraphId),
    Mixer,
    MixerTracks,
    MixerBuses,
    Assets,
}

enum Where<'p> {
    Section(Section),
    Anchored(Resolved<'p>),
}

fn no_such(path: &DocPath) -> ValidationReason {
    ValidationReason::NoSuchPath { path: path.clone() }
}

fn id_seg<T>(seg: Option<&Seg>, path: &DocPath) -> Result<lux_core::Id<T>, ValidationReason> {
    match seg {
        Some(Seg::Key(k)) => k.parse().map_err(|_| no_such(path)),
        _ => Err(no_such(path)),
    }
}

fn key_seg(seg: Option<&Seg>) -> Option<&str> {
    match seg {
        Some(Seg::Key(k)) => Some(k.as_str()),
        _ => None,
    }
}

fn locate(path: &DocPath) -> Result<Where<'_>, ValidationReason> {
    let s = path.segs();
    let anchored = |anchor, used: usize| {
        Ok(Where::Anchored(Resolved {
            anchor,
            rest: &s[used..],
        }))
    };
    let Some(top) = s.first() else {
        return Ok(Where::Section(Section::Root));
    };
    match key_seg(Some(top)) {
        Some("project") => anchored(Anchor::Project, 1),
        Some("stage") => {
            let Some(second) = s.get(1) else {
                return Ok(Where::Section(Section::Stage));
            };
            let (map_section, ctor): (Section, fn(&DocPath, Option<&Seg>) -> _) =
                match key_seg(Some(second)) {
                    Some("settings") => return anchored(Anchor::Stage(StageField::Settings), 2),
                    Some("emitter_order") => {
                        return anchored(Anchor::Stage(StageField::EmitterOrder), 2);
                    }
                    Some("controller_order") => {
                        return anchored(Anchor::Stage(StageField::ControllerOrder), 2);
                    }
                    Some("power") => return anchored(Anchor::Stage(StageField::Power), 2),
                    Some("canvas_order") => {
                        return anchored(Anchor::Stage(StageField::CanvasOrder), 2);
                    }
                    Some("assemblies") => (Section::StageAssemblies, |p, seg| {
                        id_seg(seg, p).map(Anchor::Assembly)
                    }),
                    Some("groups") => (Section::StageGroups, |p, seg| {
                        id_seg(seg, p).map(Anchor::Group)
                    }),
                    Some("subprops") => (Section::StageSubProps, |p, seg| {
                        id_seg(seg, p).map(Anchor::SubProp)
                    }),
                    Some("canvases") => (Section::StageCanvases, |p, seg| {
                        id_seg(seg, p).map(Anchor::Canvas)
                    }),
                    Some("scenery") => (Section::StageScenery, |p, seg| {
                        id_seg(seg, p).map(Anchor::Scenery)
                    }),
                    Some("views") => (Section::StageViews, |p, seg| {
                        id_seg(seg, p).map(Anchor::View)
                    }),
                    Some("props") => (Section::StageProps, |p, seg| {
                        id_seg(seg, p).map(Anchor::Prop)
                    }),
                    Some("selections") => (Section::StageSelections, |p, seg| {
                        id_seg(seg, p).map(Anchor::Selection)
                    }),
                    Some("controllers") => (Section::StageControllers, |p, seg| {
                        id_seg(seg, p).map(Anchor::Controller)
                    }),
                    Some("color_profiles") => (Section::StageColorProfiles, |p, seg| {
                        id_seg(seg, p).map(Anchor::ColorProfile)
                    }),
                    _ => return Err(no_such(path)),
                };
            if s.len() == 2 {
                return Ok(Where::Section(map_section));
            }
            anchored(ctor(path, s.get(2))?, 3)
        }
        Some("graphs") => {
            if s.len() == 1 {
                return Ok(Where::Section(Section::Graphs));
            }
            let g: GraphId = id_seg(s.get(1), path)?;
            let Some(field) = s.get(2) else {
                return Ok(Where::Section(Section::Graph(g)));
            };
            let field = match key_seg(Some(field)) {
                Some("nodes") => {
                    if s.len() == 3 {
                        return Ok(Where::Section(Section::GraphNodes(g)));
                    }
                    return anchored(Anchor::Node(g, id_seg(s.get(3), path)?), 4);
                }
                Some("edges") => {
                    if s.len() == 3 {
                        return Ok(Where::Section(Section::GraphEdges(g)));
                    }
                    return anchored(Anchor::Edge(g, id_seg(s.get(3), path)?), 4);
                }
                Some("schema") => GraphField::Schema,
                Some("id") => GraphField::Id,
                Some("kind") => GraphField::Kind,
                Some("name") => GraphField::Name,
                Some("interface") => GraphField::Interface,
                Some("settings") => GraphField::Settings,
                Some("exposed") => GraphField::Exposed,
                Some("presets") => GraphField::Presets,
                Some("meta") => GraphField::Meta,
                Some("ui") => GraphField::Ui,
                _ => return Err(no_such(path)),
            };
            anchored(Anchor::Graph(g, field), 3)
        }
        Some("mixer") => {
            let Some(second) = s.get(1) else {
                return Ok(Where::Section(Section::Mixer));
            };
            match key_seg(Some(second)) {
                Some("schema") => anchored(Anchor::Mixer(MixerField::Schema), 2),
                Some("track_order") => anchored(Anchor::Mixer(MixerField::TrackOrder), 2),
                Some("master") => anchored(Anchor::Mixer(MixerField::Master), 2),
                Some("session") => anchored(Anchor::Mixer(MixerField::Session), 2),
                Some("buses") => {
                    if s.len() == 2 {
                        return Ok(Where::Section(Section::MixerBuses));
                    }
                    anchored(Anchor::Bus(id_seg(s.get(2), path)?), 3)
                }
                Some("tracks") => {
                    if s.len() == 2 {
                        return Ok(Where::Section(Section::MixerTracks));
                    }
                    anchored(Anchor::Track(id_seg(s.get(2), path)?), 3)
                }
                _ => Err(no_such(path)),
            }
        }
        Some("assets") => {
            if s.len() == 1 {
                return Ok(Where::Section(Section::Assets));
            }
            anchored(Anchor::Asset(id_seg(s.get(1), path)?), 2)
        }
        _ => Err(no_such(path)),
    }
}

/// Resolve `path` to its anchor. `Ok(None)` for sections and entity collections (`/`,
/// `/stage`, `/stage/props`, `/graphs/{g}`, `/graphs/{g}/nodes`, …), which no generic write may
/// target.
pub(crate) fn resolve(path: &DocPath) -> Result<Option<Resolved<'_>>, ValidationReason> {
    Ok(match locate(path)? {
        Where::Section(_) => None,
        Where::Anchored(r) => Some(r),
    })
}

/// Serialize a document value. Document types only have string map keys, so this cannot fail
/// in practice; a failure is reported as a type mismatch at `path` instead of panicking.
pub(crate) fn to_json<T: Serialize + ?Sized>(
    v: &T,
    path: &DocPath,
) -> Result<Value, ValidationReason> {
    serde_json::to_value(v).map_err(|e| ValidationReason::TypeMismatch {
        path: path.clone(),
        message: format!("value cannot be serialized: {e}"),
    })
}

/// Deserialize a document value, mapping serde errors to a type mismatch at `path`.
pub(crate) fn from_json<T: DeserializeOwned>(
    v: Value,
    path: &DocPath,
) -> Result<T, ValidationReason> {
    serde_json::from_value(v).map_err(|e| ValidationReason::TypeMismatch {
        path: path.clone(),
        message: e.to_string(),
    })
}

fn graph<'d>(doc: &'d Document, g: GraphId, path: &DocPath) -> Result<&'d Graph, ValidationReason> {
    doc.graphs
        .get(&g)
        .map(AsRef::as_ref)
        .ok_or_else(|| no_such(path))
}

/// Mutable access to a graph (copy-on-write through `Arc::make_mut`).
pub(crate) fn graph_mut(doc: &mut Document, g: GraphId) -> Option<&mut Graph> {
    doc.graphs.get_mut(&g).map(Arc::make_mut)
}

/// Why an inline host chain (M1c-C1 X1, `GraphEdit::at`) does not resolve.
fn host_error(graph: &Graph, host: NodeId, base: &DocPath) -> ValidationReason {
    match graph.nodes.get(&host) {
        None => ValidationReason::DanglingId { id: host.cast() },
        Some(n) => ValidationReason::TypeMismatch {
            path: base.clone().key("nodes").key(host.to_string()),
            message: format!(
                "{} is not an inline subgraph",
                n.label.as_deref().map_or_else(
                    || format!("the {} node", n.ty.0),
                    |l| format!("node {l:?}")
                )
            ),
        },
    }
}

/// The inline graph reached from document graph `g` through the host chain `at`
/// (outermost first; `[]` is `g` itself).
///
/// # Errors
/// `DanglingId` for an unknown graph or host, `TypeMismatch` for a host that is not a subgraph
/// node with inline content.
pub(crate) fn graph_at<'d>(
    doc: &'d Document,
    g: GraphId,
    at: &[NodeId],
) -> Result<&'d Graph, ValidationReason> {
    let mut graph = doc
        .graphs
        .get(&g)
        .map(AsRef::as_ref)
        .ok_or(ValidationReason::DanglingId { id: g.cast() })?;
    let mut base = graph_path_at(g, &[]);
    for host in at {
        let inner = graph
            .nodes
            .get(host)
            .and_then(|n| n.subgraph.as_ref())
            .and_then(SubgraphRef::inline)
            .ok_or_else(|| host_error(graph, *host, &base))?;
        base = base
            .key("nodes")
            .key(host.to_string())
            .key("subgraph")
            .key("Inline");
        graph = inner;
    }
    Ok(graph)
}

/// Mutable access to the inline graph at `at` inside `g` (copy-on-write through the outer
/// graph's `Arc`; the inline graphs are owned boxes).
///
/// # Errors
/// As [`graph_at`].
pub(crate) fn graph_at_mut<'d>(
    doc: &'d mut Document,
    g: GraphId,
    at: &[NodeId],
) -> Result<&'d mut Graph, ValidationReason> {
    // Validate first (with error paths), then walk mutably.
    graph_at(doc, g, at)?;
    let mut graph = graph_mut(doc, g).ok_or(ValidationReason::DanglingId { id: g.cast() })?;
    for host in at {
        graph = match graph.nodes.get_mut(host).and_then(|n| n.subgraph.as_mut()) {
            Some(SubgraphRef::Inline(inner)) => inner.as_mut(),
            _ => return Err(ValidationReason::DanglingId { id: host.cast() }),
        };
    }
    Ok(graph)
}

/// Document path of the graph at `at` inside `g`:
/// `/graphs/{g}/nodes/{h1}/subgraph/Inline/nodes/{h2}/subgraph/Inline/…`.
#[must_use]
pub(crate) fn graph_path_at(g: GraphId, at: &[NodeId]) -> DocPath {
    let mut p = DocPath::root().key("graphs").key(g.to_string());
    for h in at {
        p = p
            .key("nodes")
            .key(h.to_string())
            .key("subgraph")
            .key("Inline");
    }
    p
}

/// Serialize the anchor's whole value.
pub(crate) fn read_anchor(
    doc: &Document,
    anchor: Anchor,
    path: &DocPath,
) -> Result<Value, ValidationReason> {
    let missing = || no_such(path);
    match anchor {
        Anchor::Project => to_json(&doc.project, path),
        Anchor::Stage(StageField::Settings) => to_json(&doc.stage.settings, path),
        Anchor::Stage(StageField::EmitterOrder) => to_json(&doc.stage.emitter_order, path),
        Anchor::Stage(StageField::ControllerOrder) => to_json(&doc.stage.controller_order, path),
        Anchor::Stage(StageField::Power) => to_json(&doc.stage.power, path),
        Anchor::Stage(StageField::CanvasOrder) => to_json(&doc.stage.canvas_order, path),
        Anchor::Assembly(id) => to_json(doc.stage.assemblies.get(&id).ok_or_else(missing)?, path),
        Anchor::Group(id) => to_json(doc.stage.groups.get(&id).ok_or_else(missing)?, path),
        Anchor::SubProp(id) => to_json(doc.stage.subprops.get(&id).ok_or_else(missing)?, path),
        Anchor::Canvas(id) => to_json(doc.stage.canvases.get(&id).ok_or_else(missing)?, path),
        Anchor::Scenery(id) => to_json(doc.stage.scenery.get(&id).ok_or_else(missing)?, path),
        Anchor::View(id) => to_json(doc.stage.views.get(&id).ok_or_else(missing)?, path),
        Anchor::Prop(id) => to_json(doc.stage.props.get(&id).ok_or_else(missing)?, path),
        Anchor::Selection(id) => to_json(doc.stage.selections.get(&id).ok_or_else(missing)?, path),
        Anchor::Controller(id) => {
            to_json(doc.stage.controllers.get(&id).ok_or_else(missing)?, path)
        }
        Anchor::ColorProfile(id) => {
            to_json(doc.stage.color_profiles.get(&id).ok_or_else(missing)?, path)
        }
        Anchor::Graph(g, field) => {
            let gr = graph(doc, g, path)?;
            match field {
                GraphField::Schema => to_json(&gr.schema, path),
                GraphField::Id => to_json(&gr.id, path),
                GraphField::Kind => to_json(&gr.kind, path),
                GraphField::Name => to_json(&gr.name, path),
                GraphField::Interface => to_json(&gr.interface, path),
                GraphField::Settings => to_json(&gr.settings, path),
                GraphField::Exposed if gr.exposed.is_empty() => Err(no_such(path)),
                GraphField::Exposed => to_json(&gr.exposed, path),
                GraphField::Presets if gr.presets.is_empty() => Err(no_such(path)),
                GraphField::Presets => to_json(&gr.presets, path),
                GraphField::Meta => Ok(gr.meta.clone()),
                GraphField::Ui => Ok(gr.ui.clone()),
            }
        }
        Anchor::Node(g, n) => to_json(
            graph(doc, g, path)?.nodes.get(&n).ok_or_else(missing)?,
            path,
        ),
        Anchor::Edge(g, e) => to_json(
            graph(doc, g, path)?.edges.get(&e).ok_or_else(missing)?,
            path,
        ),
        Anchor::Mixer(MixerField::Schema) => to_json(&doc.mixer.schema, path),
        Anchor::Mixer(MixerField::TrackOrder) => to_json(&doc.mixer.track_order, path),
        Anchor::Mixer(MixerField::Master) => to_json(&doc.mixer.master, path),
        Anchor::Track(id) => to_json(doc.mixer.tracks.get(&id).ok_or_else(missing)?, path),
        Anchor::Mixer(MixerField::Session) => to_json(&doc.mixer.session, path),
        Anchor::Bus(id) => to_json(doc.mixer.buses.get(&id).ok_or_else(missing)?, path),
        Anchor::Asset(id) => to_json(doc.assets.get(&id).ok_or_else(missing)?, path),
    }
}

/// Decode `v` as `T`, re-encode it, and return both (the re-encoding is the stored form).
fn decode<T: Serialize + DeserializeOwned>(
    v: Value,
    path: &DocPath,
) -> Result<(T, Value), ValidationReason> {
    let t: T = from_json(v, path)?;
    let stored = to_json(&t, path)?;
    Ok((t, stored))
}

fn read_only(path: &DocPath) -> ValidationReason {
    ValidationReason::ReadOnly { path: path.clone() }
}

fn check_id<T>(
    stored: lux_core::Id<T>,
    expected: lux_core::Id<T>,
    path: &DocPath,
) -> Result<(), ValidationReason> {
    if stored == expected {
        Ok(())
    } else {
        Err(read_only(path))
    }
}

/// A decoded anchor value, ready to be stored.
#[derive(Debug)]
pub(crate) enum Decoded {
    Project(Box<lux_model::ProjectMeta>),
    StageSettings(Box<StageSettings>),
    EmitterOrder(imbl::Vector<EmitterId>),
    ControllerOrder(imbl::Vector<ControllerId>),
    Power(Box<PowerModel>),
    CanvasOrder(imbl::Vector<CanvasId>),
    Assembly(Box<Assembly>),
    Group(Box<Group>),
    SubProp(Box<SubProp>),
    Canvas(Box<Canvas>),
    Scenery(Box<Scenery>),
    View(Box<View>),
    Prop(Box<Prop>),
    Selection(Box<NamedSelection>),
    Controller(Box<Controller>),
    ColorProfile(Box<ColorProfile>),
    GraphKind(GraphKind),
    GraphName(String),
    GraphInterface(Box<GraphInterface>),
    GraphSettings(Box<GraphSettings>),
    GraphMeta(Box<Value>),
    GraphUi(Box<Value>),
    Node(Box<NodeInstance>),
    Edge(Box<Edge>),
    TrackOrder(imbl::Vector<TrackId>),
    Master(Box<Master>),
    Track(Box<Track>),
    Session(Box<SessionSettings>),
    Bus(Box<Bus>),
    Asset(Box<AssetRef>),
}

/// Decode the anchor's full JSON value `v` into its Rust type without touching `doc`.
/// Returns the typed value and its stored (re-encoded) JSON. Entity ids and schema tags
/// cannot change; the entity must exist.
pub(crate) fn decode_anchor(
    doc: &Document,
    anchor: Anchor,
    v: Value,
    path: &DocPath,
) -> Result<(Decoded, Value), ValidationReason> {
    let missing = || no_such(path);
    Ok(match anchor {
        Anchor::Project => {
            let (t, s): (lux_model::ProjectMeta, _) = decode(v, path)?;
            check_id(t.id, doc.project.id, path)?;
            if t.schema != doc.project.schema {
                return Err(read_only(path));
            }
            (Decoded::Project(Box::new(t)), s)
        }
        Anchor::Stage(StageField::Settings) => {
            let (t, s) = decode(v, path)?;
            (Decoded::StageSettings(Box::new(t)), s)
        }
        Anchor::Stage(StageField::EmitterOrder) => {
            let (t, s) = decode(v, path)?;
            (Decoded::EmitterOrder(t), s)
        }
        Anchor::Stage(StageField::ControllerOrder) => {
            let (t, s) = decode(v, path)?;
            (Decoded::ControllerOrder(t), s)
        }
        Anchor::Stage(StageField::Power) => {
            let (t, s) = decode(v, path)?;
            (Decoded::Power(Box::new(t)), s)
        }
        Anchor::Stage(StageField::CanvasOrder) => {
            let (t, s) = decode(v, path)?;
            (Decoded::CanvasOrder(t), s)
        }
        Anchor::Assembly(id) => {
            doc.stage.assemblies.get(&id).ok_or_else(missing)?;
            let (t, s): (Assembly, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Assembly(Box::new(t)), s)
        }
        Anchor::Group(id) => {
            doc.stage.groups.get(&id).ok_or_else(missing)?;
            let (t, s): (Group, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Group(Box::new(t)), s)
        }
        Anchor::SubProp(id) => {
            let old = doc.stage.subprops.get(&id).ok_or_else(missing)?;
            let (t, s): (SubProp, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            // The parent prop is identity (references name `(prop, sub)`).
            check_id(t.prop, old.prop, path)?;
            (Decoded::SubProp(Box::new(t)), s)
        }
        Anchor::Canvas(id) => {
            doc.stage.canvases.get(&id).ok_or_else(missing)?;
            let (t, s): (Canvas, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Canvas(Box::new(t)), s)
        }
        Anchor::Scenery(id) => {
            doc.stage.scenery.get(&id).ok_or_else(missing)?;
            let (t, s): (Scenery, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Scenery(Box::new(t)), s)
        }
        Anchor::View(id) => {
            doc.stage.views.get(&id).ok_or_else(missing)?;
            let (t, s): (View, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::View(Box::new(t)), s)
        }
        Anchor::Prop(id) => {
            doc.stage.props.get(&id).ok_or_else(missing)?;
            let (t, s): (Prop, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Prop(Box::new(t)), s)
        }
        Anchor::Selection(id) => {
            doc.stage.selections.get(&id).ok_or_else(missing)?;
            let (t, s): (NamedSelection, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Selection(Box::new(t)), s)
        }
        Anchor::Controller(id) => {
            doc.stage.controllers.get(&id).ok_or_else(missing)?;
            let (t, s): (Controller, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Controller(Box::new(t)), s)
        }
        Anchor::ColorProfile(id) => {
            doc.stage.color_profiles.get(&id).ok_or_else(missing)?;
            let (t, s): (ColorProfile, _) = decode(v, path)?;
            if t.id.is_some_and(|x| x != id) {
                return Err(read_only(path));
            }
            (Decoded::ColorProfile(Box::new(t)), s)
        }
        Anchor::Graph(g, field) => {
            graph(doc, g, path)?;
            match field {
                GraphField::Schema | GraphField::Id | GraphField::Exposed | GraphField::Presets => {
                    return Err(read_only(path));
                }
                GraphField::Kind => {
                    let (t, s) = decode(v, path)?;
                    (Decoded::GraphKind(t), s)
                }
                GraphField::Name => {
                    let (t, s) = decode(v, path)?;
                    (Decoded::GraphName(t), s)
                }
                GraphField::Interface => {
                    let (t, s) = decode(v, path)?;
                    (Decoded::GraphInterface(Box::new(t)), s)
                }
                GraphField::Settings => {
                    let (t, s) = decode(v, path)?;
                    (Decoded::GraphSettings(Box::new(t)), s)
                }
                GraphField::Meta => (Decoded::GraphMeta(Box::new(v.clone())), v),
                GraphField::Ui => (Decoded::GraphUi(Box::new(v.clone())), v),
            }
        }
        Anchor::Node(g, n) => {
            graph(doc, g, path)?.nodes.get(&n).ok_or_else(missing)?;
            let (t, s): (NodeInstance, _) = decode(v, path)?;
            check_id(t.id, n, path)?;
            (Decoded::Node(Box::new(t)), s)
        }
        Anchor::Edge(g, e) => {
            graph(doc, g, path)?.edges.get(&e).ok_or_else(missing)?;
            let (t, s): (Edge, _) = decode(v, path)?;
            check_id(t.id, e, path)?;
            (Decoded::Edge(Box::new(t)), s)
        }
        Anchor::Mixer(MixerField::Schema) => return Err(read_only(path)),
        Anchor::Mixer(MixerField::TrackOrder) => {
            let (t, s) = decode(v, path)?;
            (Decoded::TrackOrder(t), s)
        }
        Anchor::Mixer(MixerField::Master) => {
            let (t, s) = decode(v, path)?;
            (Decoded::Master(Box::new(t)), s)
        }
        Anchor::Track(id) => {
            doc.mixer.tracks.get(&id).ok_or_else(missing)?;
            let (t, s): (Track, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Track(Box::new(t)), s)
        }
        Anchor::Mixer(MixerField::Session) => {
            let (t, s) = decode(v, path)?;
            (Decoded::Session(Box::new(t)), s)
        }
        Anchor::Bus(id) => {
            doc.mixer.buses.get(&id).ok_or_else(missing)?;
            let (t, s): (Bus, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Bus(Box::new(t)), s)
        }
        Anchor::Asset(id) => {
            doc.assets.get(&id).ok_or_else(missing)?;
            let (t, s): (AssetRef, _) = decode(v, path)?;
            check_id(t.id, id, path)?;
            (Decoded::Asset(Box::new(t)), s)
        }
    })
}

/// Store a value produced by [`decode_anchor`] for the same `anchor`.
pub(crate) fn store_anchor(
    doc: &mut Document,
    anchor: Anchor,
    decoded: Decoded,
    path: &DocPath,
) -> Result<(), ValidationReason> {
    let missing = || no_such(path);
    let mismatch = || ValidationReason::Invariant {
        message: format!("decoded value does not match the anchor of {path}"),
    };
    match (anchor, decoded) {
        (Anchor::Project, Decoded::Project(t)) => doc.project = *t,
        (Anchor::Stage(StageField::Settings), Decoded::StageSettings(t)) => doc.stage.settings = *t,
        (Anchor::Stage(StageField::EmitterOrder), Decoded::EmitterOrder(t)) => {
            doc.stage.emitter_order = t;
        }
        (Anchor::Stage(StageField::ControllerOrder), Decoded::ControllerOrder(t)) => {
            doc.stage.controller_order = t;
        }
        (Anchor::Stage(StageField::Power), Decoded::Power(t)) => doc.stage.power = *t,
        (Anchor::Stage(StageField::CanvasOrder), Decoded::CanvasOrder(t)) => {
            doc.stage.canvas_order = t;
        }
        (Anchor::Assembly(id), Decoded::Assembly(t)) => {
            *doc.stage.assemblies.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Group(id), Decoded::Group(t)) => {
            *doc.stage.groups.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::SubProp(id), Decoded::SubProp(t)) => {
            *doc.stage.subprops.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Canvas(id), Decoded::Canvas(t)) => {
            *doc.stage.canvases.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Scenery(id), Decoded::Scenery(t)) => {
            *doc.stage.scenery.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::View(id), Decoded::View(t)) => {
            *doc.stage.views.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Prop(id), Decoded::Prop(t)) => {
            *doc.stage.props.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Selection(id), Decoded::Selection(t)) => {
            *doc.stage.selections.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Controller(id), Decoded::Controller(t)) => {
            *doc.stage.controllers.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::ColorProfile(id), Decoded::ColorProfile(t)) => {
            *doc.stage.color_profiles.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Graph(g, _), d) => {
            let gr = graph_mut(doc, g).ok_or_else(missing)?;
            match d {
                Decoded::GraphKind(t) => gr.kind = t,
                Decoded::GraphName(t) => gr.name = t,
                Decoded::GraphInterface(t) => gr.interface = *t,
                Decoded::GraphSettings(t) => gr.settings = *t,
                Decoded::GraphMeta(t) => gr.meta = *t,
                Decoded::GraphUi(t) => gr.ui = *t,
                _ => return Err(mismatch()),
            }
        }
        (Anchor::Node(g, n), Decoded::Node(t)) => {
            let gr = graph_mut(doc, g).ok_or_else(missing)?;
            *gr.nodes.get_mut(&n).ok_or_else(missing)? = *t;
        }
        (Anchor::Edge(g, e), Decoded::Edge(t)) => {
            let gr = graph_mut(doc, g).ok_or_else(missing)?;
            *gr.edges.get_mut(&e).ok_or_else(missing)? = *t;
        }
        (Anchor::Mixer(MixerField::TrackOrder), Decoded::TrackOrder(t)) => {
            doc.mixer.track_order = t;
        }
        (Anchor::Mixer(MixerField::Master), Decoded::Master(t)) => doc.mixer.master = *t,
        (Anchor::Track(id), Decoded::Track(t)) => {
            *doc.mixer.tracks.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Mixer(MixerField::Session), Decoded::Session(t)) => doc.mixer.session = *t,
        (Anchor::Bus(id), Decoded::Bus(t)) => {
            *doc.mixer.buses.get_mut(&id).ok_or_else(missing)? = *t;
        }
        (Anchor::Asset(id), Decoded::Asset(t)) => {
            *doc.assets.get_mut(&id).ok_or_else(missing)? = *t;
        }
        _ => return Err(mismatch()),
    }
    Ok(())
}

/// `true` if the member at `rest` of `anchor` may not be written by a generic `Set`.
pub(crate) fn is_read_only(anchor: Anchor, rest: &[Seg]) -> bool {
    let first = key_seg(rest.first());
    if rest.is_empty() && anchor.is_entity() {
        // Whole entities are created, replaced and removed by subsystem commands.
        return true;
    }
    match anchor {
        Anchor::Project => matches!(first, Some("id" | "schema")),
        Anchor::Prop(_)
        | Anchor::Selection(_)
        | Anchor::Controller(_)
        | Anchor::Track(_)
        | Anchor::Assembly(_)
        | Anchor::Group(_)
        | Anchor::Canvas(_)
        | Anchor::Scenery(_)
        | Anchor::View(_)
        | Anchor::Bus(_) => first == Some("id"),
        Anchor::SubProp(_) => matches!(first, Some("id" | "prop")),
        Anchor::ColorProfile(_) => matches!(first, Some("id")),
        Anchor::Node(..) => matches!(first, Some("id" | "ty")),
        // Edge endpoints change only through Connect/Disconnect (one edge per input).
        Anchor::Edge(..) => true,
        Anchor::Graph(
            _,
            GraphField::Schema | GraphField::Id | GraphField::Exposed | GraphField::Presets,
        ) => true,
        Anchor::Mixer(MixerField::Schema) => true,
        // Content identity of an asset changes only through Relink / SetStorage.
        Anchor::Asset(_) => !matches!(first, Some("name" | "meta" | "source")),
        Anchor::Stage(_) | Anchor::Graph(..) | Anchor::Mixer(_) => false,
    }
}

fn section_value(
    doc: &Document,
    section: Section,
    path: &DocPath,
) -> Result<Value, ValidationReason> {
    match section {
        Section::Root => Ok(snapshot(doc)),
        Section::Stage => to_json(&doc.stage, path),
        Section::StageProps => to_json(&doc.stage.props, path),
        Section::StageSelections => to_json(&doc.stage.selections, path),
        Section::StageControllers => to_json(&doc.stage.controllers, path),
        Section::StageColorProfiles => to_json(&doc.stage.color_profiles, path),
        Section::StageAssemblies => to_json(&doc.stage.assemblies, path),
        Section::StageGroups => to_json(&doc.stage.groups, path),
        Section::StageSubProps => to_json(&doc.stage.subprops, path),
        Section::StageCanvases => to_json(&doc.stage.canvases, path),
        Section::StageScenery => to_json(&doc.stage.scenery, path),
        Section::StageViews => to_json(&doc.stage.views, path),
        Section::Graphs => graphs_value(doc, path),
        Section::Graph(g) => to_json(graph(doc, g, path)?, path),
        Section::GraphNodes(g) => to_json(&graph(doc, g, path)?.nodes, path),
        Section::GraphEdges(g) => to_json(&graph(doc, g, path)?.edges, path),
        Section::Mixer => to_json(&doc.mixer, path),
        Section::MixerTracks => to_json(&doc.mixer.tracks, path),
        Section::MixerBuses => to_json(&doc.mixer.buses, path),
        Section::Assets => to_json(&doc.assets, path),
    }
}

fn graphs_value(doc: &Document, path: &DocPath) -> Result<Value, ValidationReason> {
    let mut m = Map::new();
    for (id, g) in &doc.graphs {
        m.insert(id.to_string(), to_json(g.as_ref(), path)?);
    }
    Ok(Value::Object(m))
}

fn try_snapshot(doc: &Document) -> Result<Value, ValidationReason> {
    let root = DocPath::root();
    let mut m = Map::new();
    m.insert("project".into(), to_json(&doc.project, &root)?);
    m.insert("stage".into(), to_json(&doc.stage, &root)?);
    m.insert("graphs".into(), graphs_value(doc, &root)?);
    m.insert("mixer".into(), to_json(&doc.mixer, &root)?);
    m.insert("assets".into(), to_json(&doc.assets, &root)?);
    Ok(Value::Object(m))
}

/// Serialize the whole document (`doc.snapshot`).
///
/// Document types serialize infallibly (all map keys are strings); should a future type break
/// that, the affected document is reported as `null` (and a debug build asserts) rather than
/// panicking on the Control thread.
#[must_use]
pub fn snapshot(doc: &Document) -> Value {
    match try_snapshot(doc) {
        Ok(v) => v,
        Err(e) => {
            debug_assert!(false, "document does not serialize: {e}");
            Value::Null
        }
    }
}

fn truncate(v: Value, depth: u32) -> Value {
    match v {
        Value::Object(m) => {
            if depth == 0 {
                serde_json::json!({ "$truncated": m.len() })
            } else {
                Value::Object(
                    m.into_iter()
                        .map(|(k, x)| (k, truncate(x, depth - 1)))
                        .collect(),
                )
            }
        }
        Value::Array(a) => {
            if depth == 0 {
                serde_json::json!({ "$truncated": a.len() })
            } else {
                Value::Array(a.into_iter().map(|x| truncate(x, depth - 1)).collect())
            }
        }
        scalar => scalar,
    }
}

/// Serialize the value at `path` (`doc.get`; `Upsert` patch values). `depth` limits nesting
/// (deeper objects/arrays are replaced by `{"$truncated": len}`); `None` = unlimited.
///
/// # Errors
/// [`ValidationReason::NoSuchPath`].
pub fn get(doc: &Document, path: &DocPath, depth: Option<u32>) -> Result<Value, ValidationReason> {
    let v = match locate(path)? {
        Where::Section(s) => section_value(doc, s, path)?,
        Where::Anchored(r) => {
            let whole = read_anchor(doc, r.anchor, path)?;
            if r.rest.is_empty() {
                whole
            } else {
                json::get(&whole, r.rest)
                    .cloned()
                    .ok_or_else(|| no_such(path))?
            }
        }
    };
    Ok(match depth {
        Some(d) => truncate(v, d),
        None => v,
    })
}

/// `true` if `path` resolves in `doc`.
#[must_use]
pub fn exists(doc: &Document, path: &DocPath) -> bool {
    get(doc, path, Some(0)).is_ok()
}

/// Replace the value at `rest` inside the anchor's JSON with `value` and store the anchor.
/// `allow_new_member`: the last segment may name a member that does not exist yet (open maps
/// such as node params). Returns `(old, stored)`: the previous value (`None` if the member was
/// created) and the value as stored after schema normalization.
pub(crate) fn write_at(
    doc: &mut Document,
    resolved: Resolved<'_>,
    path: &DocPath,
    value: Value,
    allow_new_member: bool,
) -> Result<(Option<Value>, Value), ValidationReason> {
    let Resolved { anchor, rest } = resolved;
    let mut whole = read_anchor(doc, anchor, path)?;
    let old = if rest.is_empty() {
        Some(std::mem::replace(&mut whole, value.clone()))
    } else {
        let (last, parent_segs) = rest.split_last().ok_or_else(|| no_such(path))?;
        let parent = json::get_mut(&mut whole, parent_segs).ok_or_else(|| no_such(path))?;
        match parent {
            Value::Object(m) => {
                let key = last.as_key();
                match m.get_mut(key.as_str()) {
                    Some(slot) => Some(std::mem::replace(slot, value.clone())),
                    None if allow_new_member => {
                        m.insert(key.to_string(), value.clone());
                        None
                    }
                    None => return Err(no_such(path)),
                }
            }
            Value::Array(a) => {
                let i = json::array_index(last, a.len(), false).ok_or_else(|| no_such(path))?;
                let slot = a.get_mut(i).ok_or_else(|| no_such(path))?;
                Some(std::mem::replace(slot, value.clone()))
            }
            _ => return Err(no_such(path)),
        }
    };
    let stored_whole = write_anchor_checked(doc, anchor, whole, path, |stored| {
        json::get(stored, rest).is_some_and(|s| json::subsumes(&value, s))
    })?;
    let stored = json::get(&stored_whole, rest)
        .cloned()
        .ok_or_else(|| no_such(path))?;
    Ok((old, stored))
}

/// Like [`write_anchor`], but the document is only changed if `accept(stored_json)` holds.
pub(crate) fn write_anchor_checked(
    doc: &mut Document,
    anchor: Anchor,
    whole: Value,
    path: &DocPath,
    accept: impl FnOnce(&Value) -> bool,
) -> Result<Value, ValidationReason> {
    // Decoding is pure, so a rejected write never touches (or copies) the document.
    let (decoded, stored) = decode_anchor(doc, anchor, whole, path)?;
    if !accept(&stored) {
        return Err(ValidationReason::TypeMismatch {
            path: path.clone(),
            message: "the value has members or a shape the property does not have".into(),
        });
    }
    store_anchor(doc, anchor, decoded, path)?;
    Ok(stored)
}

/// Write `value` at `path` through the property schema (the dispatch target of
/// [`SetProperty`](crate::SetProperty)); returns the old value.
///
/// The target must exist (generic writes never create members), must not be read-only
/// (entity ids, schema tags, node types, edge endpoints, asset content identity, whole
/// entities and collections), and the value must have the property's type and shape.
///
/// # Errors
/// [`ValidationReason`] (no such path, type mismatch, read-only).
pub fn set(doc: &mut Document, path: &DocPath, value: Value) -> Result<Value, ValidationReason> {
    let Some(resolved) = resolve(path)? else {
        return Err(if exists(doc, path) {
            ValidationReason::ReadOnly { path: path.clone() }
        } else {
            no_such(path)
        });
    };
    // Existence first, so a read-only check never masks a typo'd path.
    read_anchor(doc, resolved.anchor, path)?;
    if is_read_only(resolved.anchor, resolved.rest) {
        return Err(ValidationReason::ReadOnly { path: path.clone() });
    }
    let (old, _) = write_at(doc, resolved, path, value, false)?;
    old.ok_or_else(|| no_such(path))
}

#[cfg(test)]
mod tests {
    use lux_core::Id;
    use serde_json::json;

    use super::*;
    use crate::testutil::demo_doc;

    fn p(s: &str) -> DocPath {
        DocPath::parse(s).unwrap()
    }

    #[test]
    fn snapshot_has_sections() {
        let doc = demo_doc();
        let s = snapshot(&doc);
        for k in ["project", "stage", "graphs", "mixer", "assets"] {
            assert!(s.get(k).is_some(), "{k}");
        }
        assert_eq!(get(&doc, &DocPath::root(), None).unwrap(), s);
        // Every anchored read agrees with walking the snapshot.
        let pid = doc.stage.props.keys().next().copied().unwrap();
        let path = p(&format!("/stage/props/{pid}/name"));
        assert_eq!(
            get(&doc, &path, None).unwrap(),
            *json::get(&s, path.segs()).unwrap()
        );
    }

    #[test]
    fn set_round_trips_and_validates() {
        let mut doc = demo_doc();
        let pid = doc.stage.props.keys().next().copied().unwrap();
        let name = p(&format!("/stage/props/{pid}/name"));
        let old = set(&mut doc, &name, json!("Renamed")).unwrap();
        assert_eq!(get(&doc, &name, None).unwrap(), json!("Renamed"));
        set(&mut doc, &name, old).unwrap();
        assert_eq!(doc, demo_doc());

        // Wrong type.
        let err = set(&mut doc, &name, json!(5)).unwrap_err();
        assert!(
            matches!(err, ValidationReason::TypeMismatch { .. }),
            "{err:?}"
        );
        // Unknown member in an object value.
        let tr = p(&format!("/stage/props/{pid}/transform"));
        let err = set(&mut doc, &tr, json!({"bogus": 1})).unwrap_err();
        assert!(
            matches!(err, ValidationReason::TypeMismatch { .. }),
            "{err:?}"
        );
        // Read-only and missing.
        let id = p(&format!("/stage/props/{pid}/id"));
        assert!(matches!(
            set(&mut doc, &id, json!(pid.to_string())),
            Err(ValidationReason::ReadOnly { .. })
        ));
        assert!(matches!(
            set(&mut doc, &p("/stage/props"), json!({})),
            Err(ValidationReason::ReadOnly { .. })
        ));
        let missing: PropId = Id::from_u128(7);
        assert!(matches!(
            set(
                &mut doc,
                &p(&format!("/stage/props/{missing}/name")),
                json!("x")
            ),
            Err(ValidationReason::NoSuchPath { .. })
        ));
        assert!(matches!(
            set(&mut doc, &p("/nope"), json!(1)),
            Err(ValidationReason::NoSuchPath { .. })
        ));
        assert_eq!(doc, demo_doc());
    }

    #[test]
    fn float_writes_are_exact_on_reapply() {
        let mut doc = demo_doc();
        let path = p("/mixer/master/intensity");
        let before = get(&doc, &path, None).unwrap();
        set(&mut doc, &path, json!(0.1)).unwrap();
        let stored = get(&doc, &path, None).unwrap();
        assert!(json::subsumes(&json!(0.1), &stored));
        set(&mut doc, &path, before).unwrap();
        assert_eq!(doc, demo_doc());
    }

    #[test]
    fn depth_truncation() {
        let doc = demo_doc();
        let v = get(&doc, &p("/stage"), Some(1)).unwrap();
        let props = v.get("props").unwrap();
        assert!(props.get("$truncated").is_some());
        let v = get(&doc, &p("/mixer/master/intensity"), Some(0)).unwrap();
        assert!(v.is_number());
    }
}
