//! Read-only M0 project loader (06 §21 M0, 01 §24, errata E15): a directory project subset
//! deserialized directly into the [`Document`], with a [`SchemaTag`] major-version check per
//! file.
//!
//! Files: `project.json`, `stage/stage.json`, `stage/props.json`, `stage/controllers.json`,
//! `content/graphs/*.json`, `performance/mixer.json`. No commands, undo, save, migrations, assets
//! or zip containers.
//!
//! # Failure policy (06 §18.2, spine principle 3)
//! Loading fails ([`LoadError`]) only when the project cannot be understood at all: the path is
//! not a project directory, an essential file (`project.json`, a `stage/` file, `mixer.json`) is
//! unreadable or not valid JSON of the expected shape, a file is larger than the limits, or any
//! file has a missing/foreign schema tag or a major version this build does not read (`E0822`).
//! Every error names the file and, for shape errors, the JSON path and line/column.
//!
//! Everything else is repaired in memory and reported as a [`Diagnostic`]:
//!
//! | Code | Severity | Meaning | Repair |
//! |---|---|---|---|
//! | `W0801` | warning | graph file name and contained id disagree | content id wins |
//! | `I0802` | info | unknown file or directory | ignored, left untouched |
//! | `I0803` | info | optional file absent, or a later-milestone file present | empty collection / ignored |
//! | `I0804` | info | prop/controller missing from `emitter_order`/`controller_order` | appended in file order |
//! | `E0805` | error | duplicate id | first in file order kept, later ones dropped |
//! | `E0806` | warning/error | dangling reference (order lists: warning; mixer → graph: error) | order entry dropped; clip renders black |
//! | `E0807` | error | a graph file is corrupt (JSON syntax/shape) | graph skipped (its clips render black) |
//! | `W0821` | warning | file written by a newer minor version | loaded, unknown fields ignored |
//! | `S0101` | warning | duplicate prop name (case-insensitive) | kept; `prop:"name"` selectors on it are ambiguous |

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lux_core::Diagnostic;
use lux_core::id::{ControllerId, GraphId, IdMap, PropId};
use lux_core::time::DocRev;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::doc::graph::Graph;
use crate::doc::mixer::MixerDoc;
use crate::doc::stage::{Controller, EmitterId, Prop, Stage};
use crate::document::{Document, ProjectMeta};
use crate::files::{ControllersFile, PropsFile, StageFile};
use crate::schema::{SchemaError, SchemaTag, kinds};

/// Largest JSON file the loader reads (06 §16.10: 256 MiB).
pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest `project.json` the loader reads (06 §18.2: 1 MiB).
pub const MAX_PROJECT_JSON_BYTES: u64 = 1024 * 1024;
/// Minor version of every M0 kind this build writes; files with a larger minor load with
/// `W0821`.
pub const SUPPORTED_MINOR: u32 = 0;

/// A loaded project.
#[derive(Clone, Debug)]
pub struct LoadedProject {
    /// Project root directory.
    pub root: PathBuf,
    /// The document.
    pub document: Document,
    /// Load diagnostics (unknown files, skipped graphs, repairs, …), in discovery order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Fatal load error (06 §18.4: unreadable container, newer major, corrupt essential file).
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// The directory is not a project (no `project.json`).
    #[error("{0} is not a LuxGraph project (project.json missing)")]
    NotAProject(PathBuf),
    /// The path is not a directory (zip containers arrive in M1).
    #[error("{0} is not a directory (only directory projects can be opened in this version)")]
    NotADirectory(PathBuf),
    /// I/O error on a file.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// A file exceeds the size limit.
    #[error("{path} is {size} bytes, larger than the limit of {limit} bytes")]
    TooLarge {
        /// File.
        path: PathBuf,
        /// Actual size.
        size: u64,
        /// Limit.
        limit: u64,
    },
    /// JSON syntax or shape error in an essential file.
    #[error("{path}: error at {location}: {message}", location = display_pointer(pointer))]
    Json {
        /// File.
        path: PathBuf,
        /// JSON pointer (RFC 6901) of the offending value; empty for the document root.
        pointer: String,
        /// 1-based line (0 if unknown).
        line: usize,
        /// 1-based column (0 if unknown).
        column: usize,
        /// Parser message (includes the line and column).
        message: String,
    },
    /// The file has no `"schema"` tag (06 F-1).
    #[error("{path}: missing \"schema\" tag (expected \"{expected}@{major}.x.y\")")]
    MissingSchema {
        /// File.
        path: PathBuf,
        /// Expected kind.
        expected: &'static str,
        /// Expected major.
        major: u32,
    },
    /// Schema tag malformed, of the wrong kind, or with an unsupported major version.
    #[error("{path}: {source}")]
    Schema {
        /// File.
        path: PathBuf,
        /// Cause.
        source: SchemaError,
    },
}

fn display_pointer(p: &str) -> String {
    if p.is_empty() {
        "the document root".to_owned()
    } else {
        format!("`{p}`")
    }
}

/// Loads a directory project read-only.
///
/// # Errors
/// [`LoadError`] for unreadable/corrupt essential files or unsupported schema majors; see the
/// module docs for what is repaired instead.
pub fn load_project(root: &Path) -> Result<LoadedProject, LoadError> {
    let meta = std::fs::metadata(root).map_err(|source| LoadError::Io {
        path: root.to_owned(),
        source,
    })?;
    if !meta.is_dir() {
        return Err(LoadError::NotADirectory(root.to_owned()));
    }
    let mut cx = LoadCx {
        root,
        diags: Vec::new(),
    };

    // 1. project.json (essential).
    let project_path = root.join("project.json");
    if !project_path.is_file() {
        return Err(LoadError::NotAProject(root.to_owned()));
    }
    let project: ProjectMeta =
        cx.load_file(&project_path, kinds::PROJECT, MAX_PROJECT_JSON_BYTES)?;

    // 2. Stage files.
    let stage_dir = root.join("stage");
    let stage_file: Option<StageFile> =
        cx.load_optional(&stage_dir.join("stage.json"), kinds::STAGE)?;
    let props_file: Option<PropsFile> =
        cx.load_optional(&stage_dir.join("props.json"), kinds::PROPS)?;
    let controllers_file: Option<ControllersFile> =
        cx.load_optional(&stage_dir.join("controllers.json"), kinds::CONTROLLERS)?;
    let stage = cx.assemble_stage(stage_file, props_file, controllers_file);

    // 3. Graphs (non-essential: a corrupt graph is skipped).
    let graphs = cx.load_graphs(&root.join("content").join("graphs"))?;

    // 4. Mixer (essential when present).
    let mixer: MixerDoc = cx
        .load_optional(&root.join("performance").join("mixer.json"), kinds::MIXER)?
        .unwrap_or_default();
    cx.check_mixer_refs(&mixer, &graphs);

    // 5. Unknown / later-milestone files.
    cx.scan_layout();

    Ok(LoadedProject {
        root: root.to_owned(),
        document: Document {
            rev: DocRev(0),
            project,
            stage,
            graphs,
            mixer,
            assets: IdMap::new(),
        },
        diagnostics: cx.diags,
    })
}

struct LoadCx<'a> {
    root: &'a Path,
    diags: Vec<Diagnostic>,
}

/// Only the tag, for the pre-check before the typed parse.
#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    schema: Option<serde_json::Value>,
}

impl LoadCx<'_> {
    /// Project-relative display path (`stage/props.json`), `/`-separated.
    fn rel(&self, path: &Path) -> String {
        let rel = path.strip_prefix(self.root).unwrap_or(path);
        let mut out = String::new();
        for (i, c) in rel.components().enumerate() {
            if i > 0 {
                out.push('/');
            }
            out.push_str(&c.as_os_str().to_string_lossy());
        }
        out
    }

    fn load_optional<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        kind: (&'static str, u32),
    ) -> Result<Option<T>, LoadError> {
        if !path.exists() {
            let rel = self.rel(path);
            self.diags.push(
                Diagnostic::info("I0803", format!("{rel} is absent; using an empty default"))
                    .with_target(rel),
            );
            return Ok(None);
        }
        self.load_file(path, kind, MAX_FILE_BYTES).map(Some)
    }

    fn load_file<T: DeserializeOwned>(
        &mut self,
        path: &Path,
        kind: (&'static str, u32),
        limit: u64,
    ) -> Result<T, LoadError> {
        let bytes = read_limited(path, limit)?;
        let tag = check_tag(path, &bytes, kind)?;
        if tag.minor > SUPPORTED_MINOR {
            let rel = self.rel(path);
            self.diags.push(
                Diagnostic::warning(
                    "W0821",
                    format!(
                        "{rel} was written by a newer version ({tag}); fields unknown to this \
                         build are ignored"
                    ),
                )
                .with_target(rel),
            );
        }
        parse_typed(path, &bytes)
    }

    fn assemble_stage(
        &mut self,
        stage_file: Option<StageFile>,
        props_file: Option<PropsFile>,
        controllers_file: Option<ControllersFile>,
    ) -> Stage {
        let stage_file = stage_file.unwrap_or_default();
        let props = props_file.map(|f| f.props).unwrap_or_default();
        let controllers = controllers_file.map(|f| f.controllers).unwrap_or_default();

        let (props, prop_file_order) =
            self.dedupe(props, |p: &Prop| p.id, "stage/props.json", "prop");
        let (controllers, controller_file_order) = self.dedupe(
            controllers,
            |c: &Controller| c.id,
            "stage/controllers.json",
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
            let target = format!("stage/stage.json#/emitter_order/{i}");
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
            let e = EmitterId::Prop(*id);
            if seen.insert(e) {
                emitter_order.push_back(e);
                appended += 1;
            }
        }
        if appended > 0 && !stage_file.emitter_order.is_empty() {
            self.diags.push(
                Diagnostic::info(
                    "I0804",
                    format!("{appended} prop(s) missing from emitter_order were appended in props.json order"),
                )
                .with_target("stage/stage.json"),
            );
        }

        let mut controller_order = imbl::Vector::new();
        let mut seen_c: HashSet<ControllerId> = HashSet::new();
        for (i, id) in stage_file.controller_order.iter().enumerate() {
            let target = format!("stage/stage.json#/controller_order/{i}");
            if !controllers.contains_key(id) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0806",
                        format!("controller_order entry {i} references an unknown controller {id}; dropped"),
                    )
                    .with_target(target),
                );
            } else if !seen_c.insert(*id) {
                self.diags.push(
                    Diagnostic::warning(
                        "E0805",
                        format!("controller_order lists controller {id} twice; the later entry is dropped"),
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
                    format!("{appended} controller(s) missing from controller_order were appended in controllers.json order"),
                )
                .with_target("stage/stage.json"),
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

    /// Builds an id map keeping the first entity per id (`E0805` for the rest) and returns the
    /// surviving ids in file order.
    fn dedupe<K, V>(
        &mut self,
        items: Vec<V>,
        id_of: impl Fn(&V) -> K,
        file: &str,
        what: &str,
    ) -> (IdMap<K, V>, Vec<K>)
    where
        K: Ord + Clone + std::fmt::Display,
        V: Clone,
    {
        let mut map = IdMap::new();
        let mut order = Vec::with_capacity(items.len());
        for (i, item) in items.into_iter().enumerate() {
            let id = id_of(&item);
            if map.contains_key(&id) {
                self.diags.push(
                    Diagnostic::error(
                        "E0805",
                        format!("duplicate {what} id {id} (entry {i}); the later entry is dropped"),
                    )
                    .with_target(format!("{file}#/{what}s/{i}")),
                );
                continue;
            }
            order.push(id.clone());
            map.insert(id, item);
        }
        (map, order)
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

    fn load_graphs(&mut self, dir: &Path) -> Result<IdMap<GraphId, Arc<Graph>>, LoadError> {
        let mut graphs = IdMap::new();
        if !dir.is_dir() {
            let rel = self.rel(dir);
            self.diags.push(
                Diagnostic::info(
                    "I0803",
                    format!("{rel}/ is absent; the project has no graphs"),
                )
                .with_target(rel),
            );
            return Ok(graphs);
        }
        let mut files = Vec::new();
        for entry in read_dir_sorted(dir)? {
            let is_json = entry
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            if entry.is_file() && is_json {
                files.push(entry);
            } else {
                let rel = self.rel(&entry);
                self.diags.push(
                    Diagnostic::info("I0802", format!("{rel} is not a graph file; ignored"))
                        .with_target(rel),
                );
            }
        }
        let mut first_file: HashMap<GraphId, String> = HashMap::new();
        for path in files {
            let rel = self.rel(&path);
            let bytes = read_limited(&path, MAX_FILE_BYTES)?;
            // A wrong kind or an unsupported major refuses the whole project (06 §17.1);
            // a corrupt body only skips this graph.
            let graph: Graph = match check_tag(&path, &bytes, kinds::GRAPH) {
                Ok(tag) => {
                    if tag.minor > SUPPORTED_MINOR {
                        self.diags.push(
                            Diagnostic::warning(
                                "W0821",
                                format!("{rel} was written by a newer version ({tag}); fields unknown to this build are ignored"),
                            )
                            .with_target(rel.clone()),
                        );
                    }
                    match parse_typed(&path, &bytes) {
                        Ok(g) => g,
                        Err(e) => {
                            self.diags.push(
                                Diagnostic::error(
                                    "E0807",
                                    format!("{e}; graph skipped (clips using it render black)"),
                                )
                                .with_target(rel),
                            );
                            continue;
                        }
                    }
                }
                Err(e @ LoadError::Json { .. }) => {
                    self.diags.push(
                        Diagnostic::error(
                            "E0807",
                            format!("{e}; graph skipped (clips using it render black)"),
                        )
                        .with_target(rel),
                    );
                    continue;
                }
                Err(e) => return Err(e),
            };
            let id = graph.id;
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !stem.eq_ignore_ascii_case(&id.to_string()) {
                self.diags.push(
                    Diagnostic::warning(
                        "W0801",
                        format!("{rel} contains graph {id}; the file name should be {id}.json (the contained id is used)"),
                    )
                    .with_target(rel.clone()),
                );
            }
            if let Some(first) = first_file.get(&id) {
                self.diags.push(
                    Diagnostic::error(
                        "E0805",
                        format!("{rel} repeats graph id {id} already loaded from {first}; this file is skipped"),
                    )
                    .with_target(rel)
                    .with_related(first.clone()),
                );
                continue;
            }
            first_file.insert(id, rel);
            graphs.insert(id, Arc::new(graph));
        }
        Ok(graphs)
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
                    .with_target(format!("/tracks/{tid}/fixed_clip/graph")),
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
                    .with_target(format!("performance/mixer.json#/track_order/{i}")),
                );
            }
        }
    }

    /// Reports files outside the M0 subset (06 F-5: preserved untouched, reported once).
    fn scan_layout(&mut self) {
        const ROOT_KNOWN: &[&str] = &["project.json", "stage", "content", "performance"];
        const ROOT_LATER: &[&str] = &["mappings", "assets"];
        const STAGE_KNOWN: &[&str] = &["stage.json", "props.json", "controllers.json"];
        const STAGE_LATER: &[&str] = &[
            "fixtures.json",
            "groups.json",
            "canvases.json",
            "surfaces.json",
            "scenery.json",
            "power.json",
            "color_profiles.json",
            "ic_overrides.json",
        ];
        const CONTENT_KNOWN: &[&str] = &["graphs"];
        const CONTENT_LATER: &[&str] = &["library"];
        const PERF_KNOWN: &[&str] = &["mixer.json"];
        const PERF_LATER: &[&str] = &["clips", "scenes.json", "cues.json", "arrangement"];

        let root = self.root.to_owned();
        self.scan_dir(&root, ROOT_KNOWN, ROOT_LATER);
        self.scan_dir(&root.join("stage"), STAGE_KNOWN, STAGE_LATER);
        self.scan_dir(&root.join("content"), CONTENT_KNOWN, CONTENT_LATER);
        self.scan_dir(&root.join("performance"), PERF_KNOWN, PERF_LATER);
    }

    fn scan_dir(&mut self, dir: &Path, known: &[&str], later: &[&str]) {
        let Ok(entries) = read_dir_sorted(dir) else {
            return;
        };
        for path in entries {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if name.starts_with('.') || known.contains(&name.as_str()) {
                continue;
            }
            let rel = self.rel(&path);
            let d = if later.contains(&name.as_str()) {
                Diagnostic::info(
                    "I0803",
                    format!("{rel} is not read by this version (later milestone); ignored"),
                )
            } else {
                Diagnostic::info(
                    "I0802",
                    format!("{rel} is not a project file; left untouched"),
                )
            };
            self.diags.push(d.with_target(rel));
        }
    }
}

fn emitter_text(e: &EmitterId) -> String {
    match e {
        EmitterId::Prop(id) => format!("prop {id}"),
        EmitterId::Fixture(id) => format!("fixture {id} (fixtures are not supported yet)"),
    }
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>, LoadError> {
    let io = |source| LoadError::Io {
        path: dir.to_owned(),
        source,
    };
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(io)? {
        out.push(entry.map_err(io)?.path());
    }
    out.sort();
    Ok(out)
}

fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, LoadError> {
    let io = |source| LoadError::Io {
        path: path.to_owned(),
        source,
    };
    let size = std::fs::metadata(path).map_err(io)?.len();
    if size > limit {
        return Err(LoadError::TooLarge {
            path: path.to_owned(),
            size,
            limit,
        });
    }
    std::fs::read(path).map_err(io)
}

/// Parses only the `schema` tag and checks its kind and major (06 §17.1).
fn check_tag(
    path: &Path,
    bytes: &[u8],
    (kind, major): (&'static str, u32),
) -> Result<SchemaTag, LoadError> {
    let probe: Probe = parse_typed(path, bytes)?;
    let missing = || LoadError::MissingSchema {
        path: path.to_owned(),
        expected: kind,
        major,
    };
    let Some(serde_json::Value::String(text)) = probe.schema else {
        return Err(missing());
    };
    let schema_err = |source| LoadError::Schema {
        path: path.to_owned(),
        source,
    };
    let tag: SchemaTag = text.parse().map_err(schema_err)?;
    tag.check(kind, major).map_err(schema_err)?;
    Ok(tag)
}

/// Typed parse with the JSON path of the offending value in the error.
fn parse_typed<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<T, LoadError> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let result: Result<T, serde_path_to_error::Error<serde_json::Error>> =
        serde_path_to_error::deserialize(&mut de);
    match result {
        Ok(v) => {
            de.end().map_err(|e| json_error(path, String::new(), &e))?;
            Ok(v)
        }
        Err(e) => {
            let pointer = to_pointer(e.path());
            Err(json_error(path, pointer, e.inner()))
        }
    }
}

fn json_error(path: &Path, pointer: String, e: &serde_json::Error) -> LoadError {
    LoadError::Json {
        path: path.to_owned(),
        pointer,
        line: e.line(),
        column: e.column(),
        message: e.to_string(),
    }
}

/// Converts a serde path into an RFC 6901 JSON pointer.
fn to_pointer(p: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    let mut out = String::new();
    for seg in p {
        match seg {
            Segment::Seq { index } => {
                let _ = write!(out, "/{index}");
            }
            Segment::Map { key } => {
                out.push('/');
                out.push_str(&key.replace('~', "~0").replace('/', "~1"));
            }
            Segment::Enum { variant } => {
                out.push('/');
                out.push_str(&variant.replace('~', "~0").replace('/', "~1"));
            }
            Segment::Unknown => out.push_str("/?"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_escaping() {
        let mut de = serde_json::Deserializer::from_str(r#"{"a/b":{"c~d":[1,"x"]}}"#);
        let r: Result<HashMap<String, HashMap<String, Vec<u32>>>, _> =
            serde_path_to_error::deserialize(&mut de);
        let e = r.unwrap_err();
        assert_eq!(to_pointer(e.path()), "/a~1b/c~0d/1");
    }

    #[test]
    fn root_pointer_display() {
        assert_eq!(display_pointer(""), "the document root");
        assert_eq!(display_pointer("/x"), "`/x`");
    }
}
