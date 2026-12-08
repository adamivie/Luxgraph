//! Shader hot reload from files (02 §10.4).
//!
//! A shader node may name a WGSL file in its `file` param
//! ([`SHADER_FILE_PARAM`]; absolute, or relative to the project directory, so a project that
//! keeps its shaders next to `project.json` stays portable). A
//! [`ShaderWatch`] thread (`lux-shader-watch`, never a real-time thread) reads the watched
//! files every [`POLL_INTERVAL`] and reports a file whose *content* changed (a modification
//! time / length stamp misses same-length edits within the file system's timestamp
//! granularity, e.g. two quick saves on a 1 s or 2 s mtime file system). The
//! Control service drains the reloads with [`ShaderWatch::reloads`] and applies each as a
//! `SetShaderSource` command, so validation, undo and the compile follow the ordinary
//! command path: an invalid edit is rejected and the node keeps rendering the last good
//! source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use lux_core::id::{GraphId, NodeId};
use lux_model::Document;
use lux_model::doc::graph::{ParamKey, SHADER_FILE_PARAM, SHADER_SOURCE_PARAM, SHADER_TYPE_PREFIX};

/// How often the watcher polls the files.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// One watched shader node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watched {
    /// Graph.
    pub graph: GraphId,
    /// Shader node.
    pub node: NodeId,
    /// File.
    pub path: PathBuf,
}

/// A changed shader file, read off the Control thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reload {
    /// Graph.
    pub graph: GraphId,
    /// Shader node.
    pub node: NodeId,
    /// The file's new text.
    pub source: String,
}

/// The shader nodes of `doc` that name a file (top-level graph nodes; inline subgraph
/// content is edited through its host). A relative `file` is resolved against `base` (the
/// project directory); without a base it is used as given (relative to the working
/// directory).
#[must_use]
pub fn watched_of(doc: &Document, base: Option<&Path>) -> Vec<Watched> {
    let mut out = Vec::new();
    for (gid, g) in &doc.graphs {
        for n in g.nodes.values() {
            if !n.ty.0.starts_with(SHADER_TYPE_PREFIX) {
                continue;
            }
            let Some(path) = n
                .params
                .get(&ParamKey(SHADER_FILE_PARAM.into()))
                .and_then(|v| v.0.as_str())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            out.push(Watched {
                graph: *gid,
                node: n.id,
                path: resolve_path(Path::new(path), base),
            });
        }
    }
    out
}

/// Reads the `file` of every `AddShaderNode` without a `source` into its `source` (M1c-B1 §8).
/// The path must be relative to the project root and stay inside it (no `..`, no absolute
/// path); the node keeps `file` as its hot-reload path.
///
/// # Errors
/// `invalid_params` for a path outside the project, a project without a root, or an
/// unreadable file.
pub fn resolve_shader_files(
    commands: &mut [lux_commands::Command],
    root: Option<&Path>,
) -> Result<(), lux_api::LuxError> {
    use lux_api::LuxError;
    use std::path::Component;
    for c in commands {
        let lux_commands::Command::Graph(lux_commands::GraphEdit {
            cmd:
                lux_commands::GraphCommand::AddShaderNode {
                    source: source @ None,
                    file: Some(file),
                    ..
                },
            ..
        }) = c
        else {
            continue;
        };
        let rel = Path::new(file.as_str());
        if !rel
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(LuxError::invalid_params(format!(
                "shader file {file:?} must be a path inside the project (no `..`, not absolute)"
            )));
        }
        let root = root.ok_or_else(|| {
            LuxError::invalid_params("a shader `file` needs a saved project (no project root)")
        })?;
        let text = std::fs::read_to_string(root.join(rel))
            .map_err(|e| LuxError::invalid_params(format!("shader file {file:?}: {e}")))?;
        *source = Some(text);
    }
    Ok(())
}

/// `path` resolved against `base` when it is relative.
fn resolve_path(path: &Path, base: Option<&Path>) -> PathBuf {
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path.to_path_buf(),
    }
}

/// The current source of a shader node, if any.
#[must_use]
pub fn current_source(doc: &Document, graph: GraphId, node: NodeId) -> Option<&str> {
    doc.graphs
        .get(&graph)?
        .nodes
        .get(&node)?
        .params
        .get(&ParamKey(SHADER_SOURCE_PARAM.into()))?
        .0
        .as_str()
}

/// The watcher thread handle. Dropping it stops the thread.
#[derive(Debug)]
pub struct ShaderWatch {
    set: Option<Sender<Vec<Watched>>>,
    reloads: Receiver<Reload>,
    current: Vec<Watched>,
    thread: Option<JoinHandle<()>>,
}

impl ShaderWatch {
    /// Starts the watcher thread.
    ///
    /// # Errors
    /// The thread could not be spawned.
    pub fn start() -> std::io::Result<Self> {
        let (set_tx, set_rx) = crossbeam_channel::unbounded::<Vec<Watched>>();
        let (tx, rx) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("lux-shader-watch".into())
            .spawn(move || run(&set_rx, &tx))?;
        Ok(Self {
            set: Some(set_tx),
            reloads: rx,
            current: Vec::new(),
            thread: Some(thread),
        })
    }

    /// Updates the watched set from `doc` (cheap when nothing changed); relative `file`
    /// params are resolved against `base` (the project directory). A newly watched file is
    /// read once, so a node picks up edits made while it was not watched.
    pub fn sync(&mut self, doc: &Document, base: Option<&Path>) {
        let next = watched_of(doc, base);
        if next != self.current {
            if let Some(tx) = &self.set {
                // The thread only stops when this handle drops.
                let _ = tx.send(next.clone());
            }
            self.current = next;
        }
    }

    /// Reloads read since the last call.
    pub fn reloads(&self) -> Vec<Reload> {
        self.reloads.try_iter().collect()
    }
}

impl Drop for ShaderWatch {
    fn drop(&mut self) {
        // Disconnecting the set channel ends the thread's wait.
        self.set = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(set: &Receiver<Vec<Watched>>, out: &Sender<Reload>) {
    let mut watched: Vec<Watched> = Vec::new();
    // Last content read per file (shader sources are small; reading them every poll is
    // cheaper than being wrong about a same-length edit).
    let mut last: HashMap<PathBuf, String> = HashMap::new();
    loop {
        match set.recv_timeout(POLL_INTERVAL) {
            Ok(next) => {
                watched = next;
                // Coalesce queued updates.
                loop {
                    match set.try_recv() {
                        Ok(n) => watched = n,
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return,
                    }
                }
                // Forget files no longer watched; new ones are reported on this pass.
                last.retain(|p, _| watched.iter().any(|w| &w.path == p));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let mut changed: HashMap<PathBuf, String> = HashMap::new();
        for w in &watched {
            if changed.contains_key(&w.path) {
                continue;
            }
            // A file that cannot be read right now (missing mid atomic save, not UTF-8) keeps
            // its last content: the node keeps its source until a readable version appears.
            let Ok(text) = std::fs::read_to_string(&w.path) else {
                continue;
            };
            if last.get(&w.path) == Some(&text) {
                continue;
            }
            last.insert(w.path.clone(), text.clone());
            changed.insert(w.path.clone(), text);
        }
        for w in &watched {
            if let Some(source) = changed.get(&w.path)
                && out
                    .send(Reload {
                        graph: w.graph,
                        node: w.node,
                        source: source.clone(),
                    })
                    .is_err()
            {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Instant;

    use super::*;

    fn wait_for(w: &ShaderWatch, timeout: Duration) -> Vec<Reload> {
        let start = Instant::now();
        loop {
            let r = w.reloads();
            if !r.is_empty() || start.elapsed() > timeout {
                return r;
            }
            // Blocking wait on the channel (no sleep): one reload or the timeout.
            match w.reloads.recv_timeout(Duration::from_millis(50)) {
                Ok(first) => return vec![first],
                Err(_) => continue,
            }
        }
    }

    #[test]
    fn a_changed_file_is_read_again() {
        let dir = std::env::temp_dir().join(format!("lux-shader-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.wgsl");
        std::fs::write(&path, "first").unwrap();
        let mut w = ShaderWatch::start().unwrap();
        let (graph, node) = (GraphId::from_u128(1), NodeId::from_u128(2));
        if let Some(tx) = &w.set {
            tx.send(vec![Watched {
                graph,
                node,
                path: path.clone(),
            }])
            .unwrap();
        }
        let first = wait_for(&w, Duration::from_secs(5));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].source, "first");
        std::fs::write(&path, "second version").unwrap();
        let second = wait_for(&w, Duration::from_secs(5));
        assert_eq!(
            second.first().map(|r| r.source.as_str()),
            Some("second version")
        );
        // A same-length edit with the modification time forced back to the previous one (a
        // coarse-mtime file system, or two saves within one timestamp tick) is still seen.
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, "second VERSION").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let third = wait_for(&w, Duration::from_secs(5));
        assert_eq!(
            third.first().map(|r| r.source.as_str()),
            Some("second VERSION")
        );
        // Unchanged content is not reported again.
        assert!(wait_for(&w, Duration::from_millis(800)).is_empty());
        w.current.clear();
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_files_resolve_against_the_project() {
        let base = std::env::temp_dir().join("lux-project");
        let rel = Path::new("shaders").join("a.wgsl");
        assert_eq!(resolve_path(&rel, Some(&base)), base.join(&rel));
        assert_eq!(resolve_path(&rel, None), rel);
        let abs = std::env::temp_dir().join("b.wgsl");
        assert_eq!(resolve_path(&abs, Some(&base)), abs);
    }

    #[test]
    fn watched_nodes_come_from_the_file_param() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        let mut doc = lux_model::load_project(&root).unwrap().document;
        let gid = GraphId::from_u128(3);
        let g: lux_model::doc::graph::Graph = serde_json::from_value(serde_json::json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": gid.to_string(),
            "nodes": {
                NodeId::from_u128(4).to_string(): {"id": NodeId::from_u128(4).to_string(), "ty": "user.shader:ab", "params": {"source": "x", "file": "/tmp/x.wgsl"}},
                NodeId::from_u128(5).to_string(): {"id": NodeId::from_u128(5).to_string(), "ty": "user.shader:cd", "params": {"source": "y"}},
                NodeId::from_u128(6).to_string(): {"id": NodeId::from_u128(6).to_string(), "ty": "lux.gen.solid@1", "params": {"file": "/tmp/y"}}
            },
            "edges": {}
        }))
        .unwrap();
        doc.graphs.insert(gid, std::sync::Arc::new(g));
        let w = watched_of(&doc, None);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].node, NodeId::from_u128(4));
        assert_eq!(current_source(&doc, gid, NodeId::from_u128(4)), Some("x"));
    }
}
