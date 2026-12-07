//! Document ⇄ project files (06 §16.1, 03 §19, 05 §23, 02).
//!
//! [`encode_document`] turns a [`Document`] into the canonical bytes of every versioned file of
//! the §16.1 layout; [`decode_document`] assembles a Document from a migrated [`ProjectTree`],
//! applying the load repairs of 06 §18.2 and reporting them as diagnostics.
//!
//! | File | Content | Written |
//! |---|---|---|
//! | `project.json` | [`ProjectMeta`] with `app` and `kinds` refreshed | always |
//! | `stage/stage.json` | settings, `emitter_order`, `controller_order` | always |
//! | `stage/props.json` | props in emitter order, then remaining props by id | always |
//! | `stage/controllers.json` | controllers in `controller_order`, then the rest by id | always |
//! | `stage/groups.json` | saved selections, groups, subprops, assemblies by id | when non-empty |
//! | `stage/canvases.json` | `canvas_order`, canvases by id (M1e) | when non-empty |
//! | `stage/scenery.json` | scenery objects and named views by id (M1e) | when non-empty |
//! | `stage/color_profiles.json` | colour profiles by id | when non-empty |
//! | `stage/power.json` | power model | when not the default |
//! | `content/graphs/<id>.json` | one graph per file | per graph |
//! | `performance/mixer.json` | mixer document | always |
//! | `assets/index.json` | asset references by id | always |
//!
//! Optional files are omitted when empty so a project only contains what it uses; deleting the
//! last saved selection deletes `groups.json` at the next save (it was in the last digest).
//!
//! # Repairs (06 §18.2, codes of 06 §24)
//!
//! | Code | Repair |
//! |---|---|
//! | `W0801` | graph file name ≠ contained id: content id wins, the file is renamed at the next save |
//! | `E0805` | duplicate id: the first by file order keeps it, later entities get a deterministic new id |
//! | `E0806` | dangling reference: order-list entries dropped; a track playing a missing graph renders black |
//! | `E0807` | corrupt non-essential file (a graph): skipped and quarantined at the next save |
//! | `I0804` | prop/controller missing from its order list: appended in file order |
//! | `S0101` | duplicate prop name (case-insensitive): kept, reported |

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::CanvasId;
use lux_core::id::{AssetId, ColorProfileId, ControllerId, GraphId, Id, IdMap, PropId};
use lux_core::time::DocRev;
use lux_model::doc::asset::AssetRef;
use lux_model::doc::canvas::Canvas;
use lux_model::doc::graph::Graph;
use lux_model::doc::mixer::MixerDoc;
use lux_model::doc::output::{ColorProfile, PowerModel};
use lux_model::doc::stage::{Controller, EmitterId, NamedSelection, Prop, Stage};
use lux_model::doc::stage_org::{Assembly, Group, Scenery, SubProp, View};
use lux_model::files::{ControllersFile, PropsFile, StageFile};
use lux_model::{Document, ProjectMeta, SchemaTag};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::canon::{CanonError, to_canonical_bytes};
use crate::layout::{self, kind};
use crate::migrate::{ProjectTree, derive_id};
use crate::store::LoadError;

/// `stage/groups.json` (03 §19): saved selections; groups, subprops and assemblies (M1e).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GroupsFile {
    /// `"luxgraph/groups@1.0.0"`.
    pub schema: SchemaTag,
    /// Saved selections, by id.
    #[serde(default)]
    pub selections: Vec<NamedSelection>,
    /// Groups, by id (M1e).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Subprops, by id (M1e).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subprops: Vec<SubProp>,
    /// Assemblies, by id (M1e).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assemblies: Vec<Assembly>,
}

/// `stage/canvases.json` (03 §10, §19; M1e).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanvasesFile {
    /// `"luxgraph/canvases@1.0.0"`.
    pub schema: SchemaTag,
    /// Slot order (GPU texture-array slot = position).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvas_order: Vec<CanvasId>,
    /// Canvases, by id.
    #[serde(default)]
    pub canvases: Vec<Canvas>,
}

/// `stage/scenery.json` (03 §6.5, §6.6; M1e): preview-only scenery and named views.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SceneryFile {
    /// `"luxgraph/scenery@1.0.0"`.
    pub schema: SchemaTag,
    /// Scenery objects, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scenery: Vec<Scenery>,
    /// Named views, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<View>,
}

/// `stage/color_profiles.json` (04 schema).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorProfilesFile {
    /// `"luxgraph/color-profiles@1.0.0"`.
    pub schema: SchemaTag,
    /// Profiles, by id.
    #[serde(default)]
    pub profiles: Vec<ColorProfile>,
}

/// `stage/power.json` (04 schema `PowerModel`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerFile {
    /// `"luxgraph/power@1.0.0"`.
    pub schema: SchemaTag,
    /// The power model.
    #[serde(flatten)]
    pub power: PowerModel,
}

/// `assets/index.json` (06 §16.7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AssetIndexFile {
    /// `"luxgraph/assets@1.0.0"`.
    pub schema: SchemaTag,
    /// Asset references, by id.
    #[serde(default)]
    pub assets: Vec<AssetRef>,
}

/// Failure to encode one file.
#[derive(Debug, thiserror::Error)]
#[error("{file}: {source}")]
pub struct EncodeError {
    /// Relative path of the file.
    pub file: String,
    /// Cause (`E0803` non-finite float, …).
    #[source]
    pub source: CanonError,
}

/// The encoded files of a Document: relative path → canonical bytes.
pub type FileSet = BTreeMap<String, Vec<u8>>;

/// Encodes every versioned file of `doc` canonically. `app_version` is written to
/// `project.json` `app.saved_by`.
///
/// # Errors
/// [`EncodeError`] naming the file (e.g. a non-finite float, `E0803`).
pub fn encode_document(doc: &Document, app_version: &str) -> Result<FileSet, EncodeError> {
    let mut files = FileSet::new();
    let mut kinds: BTreeMap<String, String> = BTreeMap::new();
    let put = |files: &mut FileSet,
               kinds: &mut BTreeMap<String, String>,
               path: String,
               tag: &SchemaTag,
               bytes: Result<Vec<u8>, CanonError>|
     -> Result<(), EncodeError> {
        let bytes = bytes.map_err(|source| EncodeError {
            file: path.clone(),
            source,
        })?;
        let v = format!("{}.{}.{}", tag.major, tag.minor, tag.patch);
        // Several files of one kind (graphs) may carry different minors: keep the newest.
        let entry = kinds.entry(tag.kind.clone()).or_insert_with(|| v.clone());
        if version_key(&v) > version_key(entry) {
            *entry = v;
        }
        files.insert(path, bytes);
        Ok(())
    };

    // stage/
    let stage = &doc.stage;
    let stage_file = StageFile {
        schema: layout::tag(kind::STAGE),
        settings: stage.settings.clone(),
        emitter_order: stage.emitter_order.iter().copied().collect(),
        controller_order: stage.controller_order.iter().copied().collect(),
    };
    put(
        &mut files,
        &mut kinds,
        layout::STAGE_JSON.into(),
        &stage_file.schema,
        to_canonical_bytes(&stage_file),
    )?;

    let props_file = PropsFile {
        schema: layout::tag(kind::PROPS),
        props: props_in_order(stage),
    };
    put(
        &mut files,
        &mut kinds,
        layout::PROPS_JSON.into(),
        &props_file.schema,
        to_canonical_bytes(&props_file),
    )?;

    let controllers_file = ControllersFile {
        schema: layout::tag(kind::CONTROLLERS),
        controllers: controllers_in_order(stage),
    };
    put(
        &mut files,
        &mut kinds,
        layout::CONTROLLERS_JSON.into(),
        &controllers_file.schema,
        to_canonical_bytes(&controllers_file),
    )?;

    if !stage.canvases.is_empty() || !stage.canvas_order.is_empty() {
        let f = CanvasesFile {
            schema: layout::tag(kind::CANVASES),
            canvas_order: stage.canvas_order.iter().copied().collect(),
            canvases: stage.canvases.values().cloned().collect(),
        };
        put(
            &mut files,
            &mut kinds,
            layout::CANVASES_JSON.into(),
            &f.schema,
            to_canonical_bytes(&f),
        )?;
    }
    if !stage.scenery.is_empty() || !stage.views.is_empty() {
        let f = SceneryFile {
            schema: layout::tag(kind::SCENERY),
            scenery: stage.scenery.values().cloned().collect(),
            views: stage.views.values().cloned().collect(),
        };
        put(
            &mut files,
            &mut kinds,
            layout::SCENERY_JSON.into(),
            &f.schema,
            to_canonical_bytes(&f),
        )?;
    }
    if !stage.selections.is_empty()
        || !stage.groups.is_empty()
        || !stage.subprops.is_empty()
        || !stage.assemblies.is_empty()
    {
        let f = GroupsFile {
            schema: layout::tag(kind::GROUPS),
            selections: stage.selections.values().cloned().collect(),
            groups: stage.groups.values().cloned().collect(),
            subprops: stage.subprops.values().cloned().collect(),
            assemblies: stage.assemblies.values().cloned().collect(),
        };
        put(
            &mut files,
            &mut kinds,
            layout::GROUPS_JSON.into(),
            &f.schema,
            to_canonical_bytes(&f),
        )?;
    }
    if !stage.color_profiles.is_empty() {
        let f = ColorProfilesFile {
            schema: layout::tag(kind::COLOR_PROFILES),
            profiles: stage
                .color_profiles
                .iter()
                .map(|(id, p)| {
                    let mut p = p.clone();
                    p.id = Some(*id);
                    p
                })
                .collect(),
        };
        put(
            &mut files,
            &mut kinds,
            layout::COLOR_PROFILES_JSON.into(),
            &f.schema,
            to_canonical_bytes(&f),
        )?;
    }
    if stage.power != PowerModel::default() {
        let f = PowerFile {
            schema: layout::tag(kind::POWER),
            power: stage.power.clone(),
        };
        put(
            &mut files,
            &mut kinds,
            layout::POWER_JSON.into(),
            &f.schema,
            to_canonical_bytes(&f),
        )?;
    }

    // content/graphs/
    for (id, g) in &doc.graphs {
        put(
            &mut files,
            &mut kinds,
            layout::graph_file(&id.to_string()),
            &g.schema,
            to_canonical_bytes(g.as_ref()),
        )?;
    }

    // performance/
    put(
        &mut files,
        &mut kinds,
        layout::MIXER_JSON.into(),
        &doc.mixer.schema,
        to_canonical_bytes(&doc.mixer),
    )?;

    // assets/
    let index = AssetIndexFile {
        schema: layout::tag(kind::ASSETS),
        assets: doc.assets.values().cloned().collect(),
    };
    put(
        &mut files,
        &mut kinds,
        layout::ASSET_INDEX.into(),
        &index.schema,
        to_canonical_bytes(&index),
    )?;

    // project.json last: it lists the kinds written.
    let mut project: ProjectMeta = doc.project.clone();
    project.schema = layout::tag(kind::PROJECT);
    kinds.insert(kind::PROJECT.into(), version_text(&project.schema));
    project.app.name = "luxgraph".into();
    project.app.saved_by = app_version.to_owned();
    project.app.min_version = min_app_version(&kinds, &doc.project.app.min_version);
    project.kinds = kinds;
    let bytes = to_canonical_bytes(&project).map_err(|source| EncodeError {
        file: layout::PROJECT_JSON.into(),
        source,
    })?;
    files.insert(layout::PROJECT_JSON.into(), bytes);
    Ok(files)
}

fn version_text(t: &SchemaTag) -> String {
    format!("{}.{}.{}", t.major, t.minor, t.patch)
}

/// `(major, minor, patch)` of a dotted version text; unparsable parts count as 0.
pub(crate) fn version_key(v: &str) -> (u64, u64, u64) {
    let mut it = v
        .trim()
        .split(['.', '-', '+'])
        .map(|p| p.parse::<u64>().unwrap_or(0));
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

/// `app.min_version` (06 §16.3): the maximum over written kinds of the first app version
/// supporting that kind version. Kinds written at a newer minor than this build knows (kept
/// from a newer file) keep the project's previous `min_version` if it is higher.
fn min_app_version(kinds: &BTreeMap<String, String>, previous: &str) -> String {
    let mut best = "0.1.0".to_owned();
    let mut carried_newer = false;
    for (k, v) in kinds {
        match layout::kind_info(k) {
            Some(info) => {
                let ours = (
                    u64::from(info.version.0),
                    u64::from(info.version.1),
                    u64::from(info.version.2),
                );
                if version_key(v) > ours {
                    carried_newer = true;
                }
                if version_key(info.since_app) > version_key(&best) {
                    best = info.since_app.to_owned();
                }
            }
            None => carried_newer = true,
        }
    }
    if carried_newer && version_key(previous) > version_key(&best) {
        previous.to_owned()
    } else {
        best
    }
}

/// Props in emitter order, then props missing from the order by id.
fn props_in_order(stage: &Stage) -> Vec<Prop> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(stage.props.len());
    for e in &stage.emitter_order {
        if let EmitterId::Prop(id) = e
            && let Some(p) = stage.props.get(id)
            && seen.insert(*id)
        {
            out.push(p.clone());
        }
    }
    for (id, p) in &stage.props {
        if seen.insert(*id) {
            out.push(p.clone());
        }
    }
    out
}

/// Controllers in `controller_order`, then the rest by id.
fn controllers_in_order(stage: &Stage) -> Vec<Controller> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(stage.controllers.len());
    for id in &stage.controller_order {
        if let Some(c) = stage.controllers.get(id)
            && seen.insert(*id)
        {
            out.push(c.clone());
        }
    }
    for (id, c) in &stage.controllers {
        if seen.insert(*id) {
            out.push(c.clone());
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Decode
// ---------------------------------------------------------------------------------------------

/// Result of [`decode_document`].
#[derive(Debug)]
pub struct Decoded {
    /// The assembled Document (rev 0).
    pub doc: Document,
    /// Repairs and notes.
    pub diagnostics: Vec<Diagnostic>,
    /// Managed files that could not be decoded and were skipped (quarantined at next save).
    pub quarantine: BTreeSet<String>,
}

/// Assembles a Document from a migrated tree (06 §18.2 steps 4–6).
///
/// # Errors
/// [`LoadError::NotAProject`] without `project.json`; [`LoadError::Json`] for a missing or
/// foreign schema tag or a shape error in an essential file (everything except graphs).
pub fn decode_document(tree: &ProjectTree) -> Result<Decoded, LoadError> {
    let mut cx = DecodeCx {
        tree,
        diags: Vec::new(),
        quarantine: BTreeSet::new(),
    };
    let project: ProjectMeta = cx
        .essential(layout::PROJECT_JSON, kind::PROJECT)?
        .ok_or_else(|| LoadError::NotAProject {
            path: layout::PROJECT_JSON.into(),
        })?;

    let stage_file: Option<StageFile> = cx.essential(layout::STAGE_JSON, kind::STAGE)?;
    let props_file: Option<PropsFile> = cx.essential(layout::PROPS_JSON, kind::PROPS)?;
    let controllers_file: Option<ControllersFile> =
        cx.essential(layout::CONTROLLERS_JSON, kind::CONTROLLERS)?;
    let groups_file: Option<GroupsFile> = cx.essential(layout::GROUPS_JSON, kind::GROUPS)?;
    let canvases_file: Option<CanvasesFile> =
        cx.essential(layout::CANVASES_JSON, kind::CANVASES)?;
    let scenery_file: Option<SceneryFile> = cx.essential(layout::SCENERY_JSON, kind::SCENERY)?;
    let profiles_file: Option<ColorProfilesFile> =
        cx.essential(layout::COLOR_PROFILES_JSON, kind::COLOR_PROFILES)?;
    let power_file: Option<PowerFile> = cx.essential(layout::POWER_JSON, kind::POWER)?;
    let mixer: MixerDoc = cx
        .essential(layout::MIXER_JSON, kind::MIXER)?
        .unwrap_or_default();
    let index: Option<AssetIndexFile> = cx.essential(layout::ASSET_INDEX, kind::ASSETS)?;

    let mut stage = cx.assemble_stage(stage_file, props_file, controllers_file);
    let (selections, groups, subprops, assemblies) = groups_file
        .map(|f| (f.selections, f.groups, f.subprops, f.assemblies))
        .unwrap_or_default();
    stage.selections = cx.collect_by_id(
        selections,
        |s: &NamedSelection| s.id,
        |s, id| s.id = id,
        layout::GROUPS_JSON,
        "selection",
    );
    stage.groups = cx.collect_by_id(
        groups,
        |g: &Group| g.id,
        |g, id| g.id = id,
        layout::GROUPS_JSON,
        "group",
    );
    stage.subprops = cx.collect_by_id(
        subprops,
        |s: &SubProp| s.id,
        |s, id| s.id = id,
        layout::GROUPS_JSON,
        "subprop",
    );
    stage.assemblies = cx.collect_by_id(
        assemblies,
        |a: &Assembly| a.id,
        |a, id| a.id = id,
        layout::GROUPS_JSON,
        "assembly",
    );
    let (canvas_order, canvases) = canvases_file
        .map(|f| (f.canvas_order, f.canvases))
        .unwrap_or_default();
    stage.canvases = cx.collect_by_id(
        canvases,
        |c: &Canvas| c.id,
        |c, id| c.id = id,
        layout::CANVASES_JSON,
        "canvas",
    );
    // Dangling slot-order entries are dropped (E0806), duplicates keep the first.
    let mut seen = HashSet::new();
    for c in canvas_order {
        if stage.canvases.contains_key(&c) && seen.insert(c) {
            stage.canvas_order.push_back(c);
        } else {
            cx.diags.push(
                Diagnostic::warning(
                    "E0806",
                    format!("canvas_order names missing or repeated canvas {c}; dropped"),
                )
                .with_target(layout::CANVASES_JSON),
            );
        }
    }
    let (scenery, views) = scenery_file
        .map(|f| (f.scenery, f.views))
        .unwrap_or_default();
    stage.scenery = cx.collect_by_id(
        scenery,
        |s: &Scenery| s.id,
        |s, id| s.id = id,
        layout::SCENERY_JSON,
        "scenery",
    );
    stage.views = cx.collect_by_id(
        views,
        |v: &View| v.id,
        |v, id| v.id = id,
        layout::SCENERY_JSON,
        "view",
    );
    stage.color_profiles =
        cx.collect_profiles(profiles_file.map(|f| f.profiles).unwrap_or_default());
    stage.power = power_file.map(|f| f.power).unwrap_or_default();

    let graphs = cx.load_graphs();
    cx.check_mixer_refs(&mixer, &graphs);
    let assets: IdMap<AssetId, AssetRef> = cx.collect_by_id(
        index.map(|f| f.assets).unwrap_or_default(),
        |a: &AssetRef| a.id,
        |a, id| a.id = id,
        layout::ASSET_INDEX,
        "asset",
    );

    Ok(Decoded {
        doc: Document {
            rev: DocRev(0),
            project,
            stage,
            graphs,
            mixer,
            assets,
        },
        diagnostics: cx.diags,
        quarantine: cx.quarantine,
    })
}

struct DecodeCx<'a> {
    tree: &'a ProjectTree,
    diags: Vec<Diagnostic>,
    quarantine: BTreeSet<String>,
}

/// Typed deserialization of a JSON value with the JSON pointer of the offending value.
pub(crate) fn from_value<T: DeserializeOwned>(
    file: &str,
    v: &serde_json::Value,
) -> Result<T, LoadError> {
    serde_path_to_error::deserialize(v).map_err(|e| LoadError::Json {
        file: file.to_owned(),
        pointer: to_pointer(e.path()),
        msg: e.inner().to_string(),
    })
}

/// Converts a serde path into an RFC 6901 JSON pointer.
pub(crate) fn to_pointer(p: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    let mut out = String::new();
    let esc = |s: &str| s.replace('~', "~0").replace('/', "~1");
    for seg in p {
        match seg {
            Segment::Seq { index } => {
                out.push('/');
                out.push_str(&index.to_string());
            }
            Segment::Map { key } => {
                out.push('/');
                out.push_str(&esc(key));
            }
            Segment::Enum { variant } => {
                out.push('/');
                out.push_str(&esc(variant));
            }
            Segment::Unknown => out.push_str("/?"),
        }
    }
    out
}

/// Checks the tag of a tree entry: present and of `kind`.
fn check_kind(file: &str, tag: Option<&SchemaTag>, kind: &str) -> Result<(), LoadError> {
    match tag {
        Some(t) if t.kind == kind => Ok(()),
        Some(t) => Err(LoadError::Json {
            file: file.to_owned(),
            pointer: "/schema".into(),
            msg: format!("expected schema kind {kind:?}, found {:?}", t.kind),
        }),
        None => Err(LoadError::Json {
            file: file.to_owned(),
            pointer: "/schema".into(),
            msg: format!("missing or malformed \"schema\" tag (expected \"{kind}@1.x.y\")"),
        }),
    }
}

impl DecodeCx<'_> {
    fn essential<T: DeserializeOwned>(
        &mut self,
        file: &str,
        kind: &str,
    ) -> Result<Option<T>, LoadError> {
        let Some(entry) = self.tree.files.get(file) else {
            return Ok(None);
        };
        check_kind(file, entry.tag.as_ref(), kind)?;
        from_value(file, &entry.value).map(Some)
    }

    fn assemble_stage(
        &mut self,
        stage_file: Option<StageFile>,
        props_file: Option<PropsFile>,
        controllers_file: Option<ControllersFile>,
    ) -> Stage {
        let stage_file = stage_file.unwrap_or_default();
        let props_vec = props_file.map(|f| f.props).unwrap_or_default();
        let controllers_vec = controllers_file.map(|f| f.controllers).unwrap_or_default();

        let (props, prop_file_order) = self.dedupe(
            props_vec,
            |p: &Prop| p.id,
            |p, id| p.id = id,
            layout::PROPS_JSON,
            "prop",
        );
        let (controllers, controller_file_order) = self.dedupe(
            controllers_vec,
            |c: &Controller| c.id,
            |c, id| c.id = id,
            layout::CONTROLLERS_JSON,
            "controller",
        );
        self.check_prop_names(&props, &prop_file_order);

        // emitter_order: known props, no duplicates; then missing props in file order.
        let mut emitter_order = imbl::Vector::new();
        let mut seen: HashSet<EmitterId> = HashSet::new();
        for (i, e) in stage_file.emitter_order.iter().enumerate() {
            let known = match e {
                EmitterId::Prop(id) => props.contains_key(id),
                EmitterId::Fixture(_) => false,
            };
            let target = format!("{}#/emitter_order/{i}", layout::STAGE_JSON);
            if !known {
                self.diags.push(
                    Diagnostic::warning(
                        "E0806",
                        format!(
                            "emitter_order entry {i} references an unknown emitter {}; dropped",
                            emitter_text(e)
                        ),
                    )
                    .with_target(target),
                );
            } else if !seen.insert(*e) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0805",
                        format!(
                            "emitter_order lists {} twice; the later entry is dropped",
                            emitter_text(e)
                        ),
                    )
                    .with_target(target),
                );
            } else {
                emitter_order.push_back(*e);
            }
        }
        let mut appended = 0usize;
        for id in &prop_file_order {
            if seen.insert(EmitterId::Prop(*id)) {
                emitter_order.push_back(EmitterId::Prop(*id));
                appended += 1;
            }
        }
        if appended > 0 && !stage_file.emitter_order.is_empty() {
            self.diags.push(
                Diagnostic::info(
                    "I0804",
                    format!(
                        "{appended} prop(s) missing from emitter_order were appended in props.json order"
                    ),
                )
                .with_target(layout::STAGE_JSON),
            );
        }

        let mut controller_order = imbl::Vector::new();
        let mut seen_c: HashSet<ControllerId> = HashSet::new();
        for (i, id) in stage_file.controller_order.iter().enumerate() {
            let target = format!("{}#/controller_order/{i}", layout::STAGE_JSON);
            if !controllers.contains_key(id) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0806",
                        format!(
                            "controller_order entry {i} references an unknown controller {id}; dropped"
                        ),
                    )
                    .with_target(target),
                );
            } else if !seen_c.insert(*id) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0805",
                        format!(
                            "controller_order lists controller {id} twice; the later entry is dropped"
                        ),
                    )
                    .with_target(target),
                );
            } else {
                controller_order.push_back(*id);
            }
        }
        let mut appended = 0usize;
        for id in &controller_file_order {
            if seen_c.insert(*id) {
                controller_order.push_back(*id);
                appended += 1;
            }
        }
        if appended > 0 && !stage_file.controller_order.is_empty() {
            self.diags.push(
                Diagnostic::info(
                    "I0804",
                    format!(
                        "{appended} controller(s) missing from controller_order were appended in controllers.json order"
                    ),
                )
                .with_target(layout::STAGE_JSON),
            );
        }

        Stage {
            settings: stage_file.settings,
            props,
            emitter_order,
            controllers,
            controller_order,
            ..Stage::default()
        }
    }

    /// Builds an id map; later duplicates get a deterministic new id (`E0805`). Returns the
    /// surviving ids in file order.
    fn dedupe<K, V>(
        &mut self,
        items: Vec<V>,
        id_of: impl Fn(&V) -> Id<K>,
        set_id: impl Fn(&mut V, Id<K>),
        file: &str,
        what: &str,
    ) -> (IdMap<Id<K>, V>, Vec<Id<K>>)
    where
        V: Clone,
    {
        let mut map: IdMap<Id<K>, V> = IdMap::new();
        let mut order = Vec::with_capacity(items.len());
        for (i, mut item) in items.into_iter().enumerate() {
            let mut id = id_of(&item);
            if map.contains_key(&id) {
                let old = id;
                let mut salt = 0u32;
                while map.contains_key(&id) {
                    id = derive_id(old, &format!("{file}#{i}/{salt}"));
                    salt += 1;
                }
                set_id(&mut item, id);
                self.diags.push(
                    Diagnostic::error(
                        "E0805",
                        format!(
                            "duplicate {what} id {old} (entry {i}); the later {what} was given the new id {id}"
                        ),
                    )
                    .with_target(format!("{file}#/{what}s/{i}")),
                );
            }
            order.push(id);
            map.insert(id, item);
        }
        (map, order)
    }

    fn collect_by_id<K, V>(
        &mut self,
        items: Vec<V>,
        id_of: impl Fn(&V) -> Id<K>,
        set_id: impl Fn(&mut V, Id<K>),
        file: &str,
        what: &str,
    ) -> IdMap<Id<K>, V>
    where
        V: Clone,
    {
        self.dedupe(items, id_of, set_id, file, what).0
    }

    fn collect_profiles(
        &mut self,
        profiles: Vec<ColorProfile>,
    ) -> IdMap<ColorProfileId, ColorProfile> {
        let file = layout::COLOR_PROFILES_JSON;
        let mut with_ids = Vec::with_capacity(profiles.len());
        for (i, mut p) in profiles.into_iter().enumerate() {
            if p.id.is_none() {
                let index = u128::try_from(i).unwrap_or(u128::MAX);
                let id: ColorProfileId =
                    derive_id(Id::<()>::from_u128(index), "color-profile-without-id");
                self.diags.push(
                    Diagnostic::warning(
                        "E0805",
                        format!("colour profile {i} has no id; it was given the id {id}"),
                    )
                    .with_target(format!("{file}#/profiles/{i}")),
                );
                p.id = Some(id);
            }
            with_ids.push(p);
        }
        self.collect_by_id(
            with_ids,
            |p: &ColorProfile| p.id.unwrap_or(Id::from_u128(0)),
            |p, id| p.id = Some(id),
            file,
            "profile",
        )
    }

    fn check_prop_names(&mut self, props: &IdMap<PropId, Prop>, order: &[PropId]) {
        let mut by_name: HashMap<String, PropId> = HashMap::with_capacity(order.len());
        for id in order {
            let Some(p) = props.get(id) else { continue };
            let key = p.name.to_lowercase();
            if let Some(first) = by_name.get(&key) {
                self.diags.push(
                    Diagnostic::warning(
                        "S0101",
                        format!(
                            "prop name {:?} is used by more than one prop (first: {first}); \
                             prop names must be unique, case-insensitively",
                            p.name
                        ),
                    )
                    .with_target(format!("/stage/props/{id}/name"))
                    .with_related(format!("/stage/props/{first}/name")),
                );
            } else {
                by_name.insert(key, *id);
            }
        }
    }

    fn load_graphs(&mut self) -> IdMap<GraphId, Arc<Graph>> {
        let mut graphs: IdMap<GraphId, Arc<Graph>> = IdMap::new();
        let mut first_file: HashMap<GraphId, String> = HashMap::new();
        let prefix = format!("{}/", layout::GRAPHS_DIR);
        for (path, entry) in &self.tree.files {
            if !path.starts_with(&prefix) {
                continue;
            }
            let parsed = check_kind(path, entry.tag.as_ref(), kind::GRAPH)
                .and_then(|()| from_value::<Graph>(path, &entry.value));
            let mut graph = match parsed {
                Ok(g) => g,
                Err(e) => {
                    self.diags.push(
                        Diagnostic::error(
                            "E0807",
                            format!(
                                "{e}; graph skipped (clips using it render black); the file \
                                 moves to {} at the next save",
                                layout::QUARANTINE_DIR
                            ),
                        )
                        .with_target(path.clone()),
                    );
                    self.quarantine.insert(path.clone());
                    continue;
                }
            };
            let stem = path
                .strip_prefix(&prefix)
                .and_then(|n| n.strip_suffix(".json"))
                .unwrap_or_default();
            let id = graph.id;
            if !stem.eq_ignore_ascii_case(&id.to_string()) {
                self.diags.push(
                    Diagnostic::warning(
                        "W0801",
                        format!(
                            "{path} contains graph {id}; the content id is used and the file is \
                             renamed to {id}.json at the next save"
                        ),
                    )
                    .with_target(path.clone()),
                );
            }
            if let Some(first) = first_file.get(&id) {
                let mut new_id = id;
                let mut salt = 0u32;
                while graphs.contains_key(&new_id) {
                    new_id = derive_id(id, &format!("{path}/{salt}"));
                    salt += 1;
                }
                self.diags.push(
                    Diagnostic::error(
                        "E0805",
                        format!(
                            "{path} repeats graph id {id} already loaded from {first}; this graph \
                             was given the new id {new_id}"
                        ),
                    )
                    .with_target(path.clone())
                    .with_related(first.clone()),
                );
                graph.id = new_id;
            }
            first_file.entry(graph.id).or_insert_with(|| path.clone());
            graphs.insert(graph.id, Arc::new(graph));
        }
        graphs
    }

    fn check_mixer_refs(&mut self, mixer: &MixerDoc, graphs: &IdMap<GraphId, Arc<Graph>>) {
        for (tid, track) in &mixer.tracks {
            if let Some(fc) = &track.fixed_clip
                && !graphs.contains_key(&fc.graph)
            {
                self.diags.push(
                    Diagnostic::error(
                        "E0806",
                        format!(
                            "track {:?} plays graph {} which does not exist; the track renders black",
                            track.name.as_str(),
                            fc.graph
                        ),
                    )
                    .with_target(format!("/mixer/tracks/{tid}/fixed_clip/graph")),
                );
            }
        }
        for (i, tid) in mixer.track_order.iter().enumerate() {
            if !mixer.tracks.contains_key(tid) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0806",
                        format!("track_order entry {i} references an unknown track {tid}"),
                    )
                    .with_target(format!("{}#/track_order/{i}", layout::MIXER_JSON)),
                );
            }
        }
    }
}

fn emitter_text(e: &EmitterId) -> String {
    match e {
        EmitterId::Prop(id) => format!("prop {id}"),
        EmitterId::Fixture(id) => format!("fixture {id} (fixtures are not supported yet)"),
    }
}
