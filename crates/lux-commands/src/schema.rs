//! The property schema of the canonical view: what a write at a path dirties (01 §7.2,
//! 03 §16.2, 02 §4.7), whether it can take the value-only fast path (01 §7.3) and under which
//! live [`ParamPath`], its value range (L3), its coalescing category (01 §6.6) and which
//! entity it touches (scoped-undo conflicts, 01 §6.5).
//!
//! The classification is deliberately conservative: anything not known to be cosmetic,
//! geometry-only or value-only is classified as a structural change of its subsystem, so an
//! unknown or newly added field can only cost a recompile, never a stale show.

use std::collections::BTreeSet;

use lux_core::Id;
use lux_core::id::{ClipId, ControllerId, GraphId, NodeId, PropId, TrackId};
use lux_model::doc::graph::BlendMode;
use lux_model::doc::stage::{EmitterId, PortRun};
use lux_model::path::MixerField as LiveMixerField;
use lux_model::{DirtyClass, DirtySet, Document, ParamPath};
use serde_json::Value;

use crate::envelope::AnyId;
use crate::json;
use crate::path::{DocPath, Seg};
use crate::undo::CoalesceKind;
use crate::view::{Anchor, GraphField, MixerField, StageField};

/// How a document value maps to a live slot value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveTarget {
    /// The JSON value is already in the slot encoding (numbers, bools).
    Direct(ParamPath),
    /// A `BlendMode` name, encoded as its slot index.
    Blend(ParamPath),
}

impl LiveTarget {
    /// The value-only update for a stored document value (`None` if it cannot be encoded,
    /// which makes the caller fall back to a compile).
    pub(crate) fn update(&self, stored: &Value) -> Option<(ParamPath, Value)> {
        match self {
            Self::Direct(p) => match stored {
                Value::Number(_) | Value::Bool(_) => Some((p.clone(), stored.clone())),
                _ => None,
            },
            Self::Blend(p) => {
                let mode: BlendMode = serde_json::from_value(stored.clone()).ok()?;
                Some((p.clone(), Value::from(mode.index())))
            }
        }
    }
}

/// What a write at a path means.
#[derive(Clone, Debug)]
pub(crate) struct Class {
    /// Structural dirt (empty for cosmetic edits; `VALUE_ONLY` for live values).
    pub(crate) dirty: DirtySet,
    /// Live slot of a value-only property.
    pub(crate) live: Option<LiveTarget>,
    /// Inclusive value range (L3 clamp / strict reject).
    pub(crate) range: Option<(f64, f64)>,
    /// Implicit-coalescing category.
    pub(crate) coalesce: CoalesceKind,
    /// The entity touched.
    pub(crate) touched: AnyId,
}

/// Untyped id of a typed one.
pub(crate) fn any<T>(id: Id<T>) -> AnyId {
    id.cast()
}

/// Stable pseudo-entity id of a document singleton (stage settings, master, track order …)
/// for scoped-undo conflict detection. Pseudo ids have a zero timestamp, so they can never
/// collide with generated ULIDs.
pub(crate) fn pseudo(name: &str) -> AnyId {
    AnyId::from_u128(u128::from(json::fnv1a64(name.as_bytes())))
}

fn key(seg: Option<&Seg>) -> Option<&str> {
    match seg {
        Some(Seg::Key(k)) => Some(k.as_str()),
        _ => None,
    }
}

fn with(classes: DirtyClass) -> DirtySet {
    DirtySet {
        classes,
        ..DirtySet::default()
    }
}

/// Controllers whose ports patch `prop`.
pub(crate) fn controllers_patching(doc: &Document, prop: PropId) -> BTreeSet<ControllerId> {
    doc.stage
        .controllers
        .iter()
        .filter(|(_, c)| {
            c.ports.iter().any(|p| {
                p.runs.iter().any(|r| {
                    matches!(r, PortRun::String { emitter: EmitterId::Prop(e), .. } if *e == prop)
                })
            })
        })
        .map(|(id, _)| *id)
        .collect()
}

/// Dirt of a change to prop `id` that alters its pixel topology.
pub(crate) fn prop_topology_dirt(doc: &Document, id: PropId) -> DirtySet {
    let controllers = controllers_patching(doc, id);
    let mut d = with(DirtyClass::STAGE);
    d.props.insert(id);
    d.stage.topology = true;
    if !controllers.is_empty() {
        d.classes |= DirtyClass::OUTPUT_PLAN;
        d.controllers = controllers;
    }
    d
}

/// Dirt of a geometry-only change to prop `id` (positions; 03 §8.3 fast path).
pub(crate) fn prop_geometry_dirt(id: PropId) -> DirtySet {
    let mut d = with(DirtyClass::STAGE);
    d.props.insert(id);
    d.stage.geometry.insert(EmitterId::Prop(id));
    d
}

/// Dirt of a membership change (names, tags, selections).
pub(crate) fn membership_dirt(prop: Option<PropId>) -> DirtySet {
    let mut d = with(DirtyClass::STAGE);
    d.stage.membership = true;
    if let Some(p) = prop {
        d.props.insert(p);
    }
    d
}

/// Dirt of an output-plan change of one controller.
pub(crate) fn controller_dirt(id: ControllerId) -> DirtySet {
    let mut d = with(DirtyClass::OUTPUT_PLAN);
    d.controllers.insert(id);
    d
}

/// Dirt of a structural graph change.
pub(crate) fn graph_dirt(id: GraphId) -> DirtySet {
    let mut d = with(DirtyClass::GRAPH);
    d.graphs.insert(id);
    d
}

/// Dirt of a mixer topology change.
pub(crate) fn mixer_dirt() -> DirtySet {
    with(DirtyClass::MIXER)
}

/// Live paths of node param `key` of node `n` in graph `g`: one per track playing the graph
/// (02 §4.4 `/tracks/{t}/clips/{c}/graph/nodes/{n}/params/{key}`).
pub(crate) fn node_param_paths(doc: &Document, g: GraphId, n: NodeId, key: &str) -> Vec<ParamPath> {
    doc.mixer
        .tracks
        .values()
        .filter_map(|t| t.fixed_clip.as_ref().map(|fc| (t.id, fc)))
        .filter(|(_, fc)| fc.graph == g)
        .filter_map(|(t, fc)| ParamPath::clip_node_param(t, fc.clip, n, key).ok())
        .collect()
}

/// Classify a write at `rest` inside `anchor`. `doc` is the document *before* the write
/// (used to map array positions to physical port numbers and props to their controllers).
pub(crate) fn classify(doc: &Document, anchor: Anchor, rest: &[Seg]) -> Class {
    let first = key(rest.first());
    let mut class = Class {
        dirty: DirtySet::default(),
        live: None,
        range: None,
        coalesce: CoalesceKind::SetValue,
        touched: pseudo("document"),
    };
    let rename = |c: &mut Class| {
        if rest.len() == 1 {
            c.coalesce = CoalesceKind::Rename;
        }
    };
    match anchor {
        Anchor::Project => {
            class.touched = any(doc.project.id);
            match first {
                Some("settings") => class.dirty = with(DirtyClass::SETTINGS),
                Some("name") => rename(&mut class),
                _ => {}
            }
        }
        Anchor::Stage(field) => {
            let (name, dirty) = match field {
                StageField::Settings => ("stage/settings", {
                    let mut d = with(DirtyClass::STAGE);
                    d.stage.topology = true;
                    d
                }),
                StageField::EmitterOrder => ("stage/emitter_order", {
                    let mut d = with(DirtyClass::STAGE);
                    d.stage.topology = true;
                    d
                }),
                StageField::ControllerOrder => {
                    ("stage/controller_order", with(DirtyClass::OUTPUT_PLAN))
                }
                StageField::Power => ("stage/power", with(DirtyClass::OUTPUT_PLAN)),
            };
            class.touched = pseudo(name);
            class.dirty = dirty;
        }
        Anchor::Prop(id) => {
            class.touched = any(id);
            class.dirty = match first {
                Some("transform") => {
                    class.coalesce = CoalesceKind::MovePropTransform;
                    prop_geometry_dirt(id)
                }
                Some("parent" | "lights_per_node") => prop_geometry_dirt(id),
                Some("model")
                    if matches!(
                        key(rest.get(1)),
                        Some("length_m" | "spacing" | "size_m" | "pitch_m")
                    ) =>
                {
                    prop_geometry_dirt(id)
                }
                Some("name") => {
                    rename(&mut class);
                    membership_dirt(Some(id))
                }
                Some("tags") => membership_dirt(Some(id)),
                Some("notes") => DirtySet::default(),
                _ => prop_topology_dirt(doc, id),
            };
        }
        Anchor::Selection(id) => {
            class.touched = any(id);
            if first == Some("name") {
                rename(&mut class);
            } else {
                class.dirty = membership_dirt(None);
            }
        }
        Anchor::Controller(id) => {
            class.touched = any(id);
            match (first, rest.len()) {
                (Some("name"), _) => rename(&mut class),
                (Some("tags"), _) => {}
                (Some("output"), 2) if key(rest.get(1)) == Some("brightness") => {
                    class.dirty = with(DirtyClass::VALUE_ONLY);
                    class.live = Some(LiveTarget::Direct(ParamPath::output_brightness(id)));
                    class.range = Some((0.0, 1.0));
                }
                (Some("ports"), 4)
                    if key(rest.get(2)) == Some("output")
                        && key(rest.get(3)) == Some("brightness") =>
                {
                    let port = match rest.get(1) {
                        Some(Seg::Index(i)) => doc
                            .stage
                            .controllers
                            .get(&id)
                            .and_then(|c| c.ports.get(usize::try_from(*i).ok()?))
                            .map(|p| p.index),
                        _ => None,
                    };
                    match port {
                        Some(port) => {
                            class.dirty = with(DirtyClass::VALUE_ONLY);
                            class.live =
                                Some(LiveTarget::Direct(ParamPath::port_brightness(id, port)));
                            class.range = Some((0.0, 1.0));
                        }
                        None => class.dirty = controller_dirt(id),
                    }
                }
                _ => class.dirty = controller_dirt(id),
            }
        }
        Anchor::ColorProfile(id) => {
            class.touched = any(id);
            class.dirty = with(DirtyClass::OUTPUT_PLAN);
        }
        Anchor::Graph(g, field) => {
            class.touched = any(g);
            match field {
                GraphField::Name => {
                    if rest.is_empty() {
                        class.coalesce = CoalesceKind::Rename;
                    }
                }
                GraphField::Meta | GraphField::Ui | GraphField::Presets => {}
                GraphField::Exposed
                | GraphField::Kind
                | GraphField::Interface
                | GraphField::Settings
                | GraphField::Schema
                | GraphField::Id => class.dirty = graph_dirt(g),
            }
        }
        Anchor::Node(g, n) => {
            class.touched = any(n);
            match first {
                Some("pos") => class.coalesce = CoalesceKind::MoveNode,
                Some("label") => rename(&mut class),
                _ => class.dirty = graph_dirt(g),
            }
        }
        Anchor::Edge(g, e) => {
            class.touched = any(e);
            class.dirty = graph_dirt(g);
        }
        Anchor::Mixer(field) => match field {
            MixerField::Master => {
                class.touched = pseudo("mixer/master");
                if rest.len() == 1 && first == Some("intensity") {
                    class.dirty = with(DirtyClass::VALUE_ONLY);
                    class.live = Some(LiveTarget::Direct(ParamPath::master_intensity()));
                    class.range = Some((0.0, 1.0));
                } else {
                    class.dirty = mixer_dirt();
                }
            }
            MixerField::TrackOrder | MixerField::Schema => {
                class.touched = pseudo("mixer/track_order");
                class.dirty = mixer_dirt();
            }
            MixerField::Session => {
                class.touched = pseudo("mixer/session");
                class.dirty = mixer_dirt();
            }
        },
        // Bus edits recompile the mixer (strip values included: the live fast path covers
        // tracks and the master).
        Anchor::Bus(id) => {
            class.touched = any(id);
            if rest.len() == 1 && first == Some("name") {
                rename(&mut class);
            } else {
                class.dirty = mixer_dirt();
            }
        }
        Anchor::Track(id) => {
            class.touched = any(id);
            match (first, rest.len()) {
                (Some("name"), _) => rename(&mut class),
                (Some("color"), _) => {}
                (Some("mixer"), 2) => {
                    let live = |f| ParamPath::track_mixer(id, f);
                    let (target, range) = match key(rest.get(1)) {
                        Some("opacity") => (
                            Some(LiveTarget::Direct(live(LiveMixerField::Opacity))),
                            Some((0.0, 1.0)),
                        ),
                        Some("intensity") => (
                            Some(LiveTarget::Direct(live(LiveMixerField::Intensity))),
                            Some((0.0, 4.0)),
                        ),
                        Some("mute") => {
                            (Some(LiveTarget::Direct(live(LiveMixerField::Mute))), None)
                        }
                        Some("blend") => {
                            (Some(LiveTarget::Blend(live(LiveMixerField::Blend))), None)
                        }
                        _ => (None, None),
                    };
                    match target {
                        Some(t) => {
                            class.dirty = with(DirtyClass::VALUE_ONLY);
                            class.live = Some(t);
                            class.range = range;
                        }
                        None => class.dirty = mixer_dirt(),
                    }
                }
                _ => class.dirty = mixer_dirt(),
            }
        }
        Anchor::Asset(id) => {
            class.touched = any(id);
            class.dirty = with(DirtyClass::ASSETS);
            if first == Some("name") {
                rename(&mut class);
            }
        }
    }
    class
}

/// How a live value of a gesture path becomes a document value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum LiveToDoc {
    /// Same JSON.
    Same,
    /// Slot `0/1` (or a bool) → bool.
    Bool,
    /// Slot index → `BlendMode` name.
    Blend,
}

impl LiveToDoc {
    /// Convert; `None` if the value cannot be represented in the document.
    pub(crate) fn convert(self, v: &Value) -> Option<Value> {
        match self {
            Self::Same => Some(v.clone()),
            Self::Bool => match v {
                Value::Bool(b) => Some(Value::Bool(*b)),
                Value::Number(n) => n.as_f64().map(|x| Value::Bool(x > 0.5)),
                _ => None,
            },
            Self::Blend => match v {
                Value::Number(n) => {
                    let i = u16::try_from(n.as_u64()?).ok()?;
                    serde_json::to_value(BlendMode::from_index(i)?).ok()
                }
                Value::String(_) => Some(v.clone()),
                _ => None,
            },
        }
    }
}

/// The document path behind a live parameter path (for gestures and capture, 01 §5.5).
/// `None` if the path is not a document-backed live parameter of `doc`.
pub(crate) fn doc_path_for_param(doc: &Document, p: &ParamPath) -> Option<(DocPath, LiveToDoc)> {
    let segs: Vec<&str> = p.segments().collect();
    let id = |s: &str| s.parse::<Id<()>>().ok();
    match segs.as_slice() {
        ["master", "intensity"] => Some((
            DocPath::root().key("mixer").key("master").key("intensity"),
            LiveToDoc::Same,
        )),
        ["tracks", t, "mixer", field] => {
            let t: TrackId = id(t)?.cast();
            doc.mixer.tracks.get(&t)?;
            let conv = match *field {
                "opacity" | "intensity" => LiveToDoc::Same,
                "mute" => LiveToDoc::Bool,
                "blend" => LiveToDoc::Blend,
                _ => return None,
            };
            Some((
                DocPath::root()
                    .key("mixer")
                    .key("tracks")
                    .key(t.to_string())
                    .key("mixer")
                    .key(*field),
                conv,
            ))
        }
        ["tracks", t, "clips", c, "graph", "nodes", n, "params", k] => {
            let t: TrackId = id(t)?.cast();
            let c: ClipId = id(c)?.cast();
            let n: NodeId = id(n)?.cast();
            let fc = doc.mixer.tracks.get(&t)?.fixed_clip.as_ref()?;
            if fc.clip != c || !doc.graphs.get(&fc.graph)?.nodes.contains_key(&n) {
                return None;
            }
            Some((
                DocPath::root()
                    .key("graphs")
                    .key(fc.graph.to_string())
                    .key("nodes")
                    .key(n.to_string())
                    .key("params")
                    .key(*k),
                LiveToDoc::Same,
            ))
        }
        ["outputs", c, "brightness"] => {
            let c: ControllerId = id(c)?.cast();
            doc.stage.controllers.get(&c)?;
            Some((
                DocPath::root()
                    .key("stage")
                    .key("controllers")
                    .key(c.to_string())
                    .key("output")
                    .key("brightness"),
                LiveToDoc::Same,
            ))
        }
        ["outputs", c, "ports", idx, "brightness"] => {
            let c: ControllerId = id(c)?.cast();
            let idx: u16 = idx.parse().ok()?;
            let pos = doc
                .stage
                .controllers
                .get(&c)?
                .ports
                .iter()
                .position(|p| p.index == idx)?;
            Some((
                DocPath::root()
                    .key("stage")
                    .key("controllers")
                    .key(c.to_string())
                    .key("ports")
                    .index(u32::try_from(pos).ok()?)
                    .key("output")
                    .key("brightness"),
                LiveToDoc::Same,
            ))
        }
        _ => None,
    }
}
