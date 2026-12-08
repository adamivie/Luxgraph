//! Display names for user-facing messages (M1c-C1 §3.7): diagnostics, refusals and stream
//! notifications name graphs, nodes, tracks, controllers and props the way the Studio shows
//! them, and never by a bare ULID. Ids stay in the machine-readable `target` / `related`
//! members.
//!
//! Every name has a fallback that is still readable: an unnamed graph is `graph 3` (its 1-based
//! position in the document's graph list), an unlabelled node `the rainbow node` (its type), an unnamed track
//! `track 2`, and an entity that is not in the document `a removed track`.

use lux_core::id::{ControllerId, GraphId, NodeId, PropId, TrackId};
use lux_model::Document;
use lux_model::doc::graph::{Graph, NodeInstance, SubgraphRef};

/// The 0-based position (id order, as listed) and value of `id` in `map`.
fn position<'m, K: Ord + Clone, V: Clone>(
    map: &'m lux_core::id::IdMap<K, V>,
    id: &K,
) -> Option<(usize, &'m V)> {
    let v = map.get(id)?;
    Some((map.keys().take_while(|k| *k != id).count(), v))
}

/// Name lookups over one document.
#[derive(Clone, Copy, Debug)]
pub struct Names<'d> {
    doc: &'d Document,
}

/// `"Glow FX"` (quoted) if `name` has visible text.
fn quoted(name: &str) -> Option<String> {
    let t = name.trim();
    (!t.is_empty()).then(|| format!("\"{t}\""))
}

/// The readable part of a node type id: `lux.gen.rainbow@1` → `rainbow`,
/// `user.shader:<hash>` → `shader`.
#[must_use]
pub fn type_name(ty: &str) -> &str {
    if ty.starts_with(lux_model::doc::graph::SHADER_TYPE_PREFIX) {
        return "shader";
    }
    let base = ty.split('@').next().unwrap_or(ty);
    match base.rsplit('.').next() {
        Some("subgraph") => "subgraph",
        Some(last) if !last.is_empty() => last,
        _ => base,
    }
}

impl<'d> Names<'d> {
    /// Lookups over `doc`.
    #[must_use]
    pub const fn new(doc: &'d Document) -> Self {
        Self { doc }
    }

    /// `graph "Glow FX"`, else `graph 3` (1-based document order), else `a removed graph`.
    #[must_use]
    pub fn graph(&self, id: GraphId) -> String {
        match position(&self.doc.graphs, &id) {
            Some((i, g)) => {
                quoted(&g.name).map_or_else(|| format!("graph {}", i + 1), |n| format!("graph {n}"))
            }
            None => "a removed graph".to_owned(),
        }
    }

    /// A graph value (document or inline): `graph "Glow FX"` / `subgraph "Glow FX"`, else
    /// its position (document graphs) or `an unnamed subgraph`.
    #[must_use]
    pub fn graph_label(&self, g: &Graph) -> String {
        if self.doc.graphs.contains_key(&g.id) {
            return self.graph(g.id);
        }
        quoted(&g.name).map_or_else(
            || "an unnamed subgraph".to_owned(),
            |n| format!("subgraph {n}"),
        )
    }

    /// `node "Blur"`, else `the blur node` (its type).
    #[must_use]
    pub fn node_label(&self, n: &NodeInstance) -> String {
        n.label.as_deref().and_then(quoted).map_or_else(
            || format!("the {} node", type_name(&n.ty.0)),
            |l| format!("node {l}"),
        )
    }

    /// Node `id` of the graph reached from `graph` through the inline hosts `at`, named with its
    /// enclosing subgraph when nested: `node "Blur" in subgraph "Glow FX"`.
    #[must_use]
    pub fn node(&self, graph: GraphId, at: &[NodeId], id: NodeId) -> String {
        let Some(mut g) = self.doc.graphs.get(&graph).map(AsRef::as_ref) else {
            return "a node of a removed graph".to_owned();
        };
        let mut host: Option<&NodeInstance> = None;
        for h in at {
            let Some(n) = g.nodes.get(h) else {
                return "a removed node".to_owned();
            };
            match n.subgraph.as_ref().and_then(SubgraphRef::inline) {
                Some(inner) => {
                    host = Some(n);
                    g = inner;
                }
                None => return "a removed node".to_owned(),
            }
        }
        let Some(n) = g.nodes.get(&id) else {
            return "a removed node".to_owned();
        };
        match host {
            Some(h) => format!("{} in {}", self.node_label(n), self.subgraph_of(h, g)),
            None => self.node_label(n),
        }
    }

    /// `subgraph "Glow FX"`: the host's label, else the inline graph's name.
    fn subgraph_of(&self, host: &NodeInstance, inner: &Graph) -> String {
        host.label
            .as_deref()
            .and_then(quoted)
            .map(|l| format!("subgraph {l}"))
            .unwrap_or_else(|| self.graph_label(inner))
    }

    /// `track "Glow"`, else `track 2` (1-based mixer order), else `a removed track`.
    #[must_use]
    pub fn track(&self, id: TrackId) -> String {
        let order = &self.doc.mixer.track_order;
        match self.doc.mixer.tracks.get(&id) {
            Some(t) => quoted(&t.name).map_or_else(
                || {
                    order
                        .iter()
                        .position(|x| *x == id)
                        .map_or_else(|| "a track".to_owned(), |i| format!("track {}", i + 1))
                },
                |n| format!("track {n}"),
            ),
            None => "a removed track".to_owned(),
        }
    }

    /// `controller "FOH rack"`, else `controller 2`, else `a removed controller`.
    #[must_use]
    pub fn controller(&self, id: ControllerId) -> String {
        match position(&self.doc.stage.controllers, &id) {
            Some((i, c)) => quoted(&c.name).map_or_else(
                || format!("controller {}", i + 1),
                |n| format!("controller {n}"),
            ),
            None => "a removed controller".to_owned(),
        }
    }

    /// `prop "Left truss"`, else `prop 4`, else `a removed prop`.
    #[must_use]
    pub fn prop(&self, id: PropId) -> String {
        match position(&self.doc.stage.props, &id) {
            Some((i, p)) => {
                quoted(&p.name).map_or_else(|| format!("prop {}", i + 1), |n| format!("prop {n}"))
            }
            None => "a removed prop".to_owned(),
        }
    }
}

impl Names<'_> {
    /// `msg` with every document path (`/graphs/…`, `/tracks/…`) and every bare id replaced by
    /// the name of what it designates, so a message never shows a bare ULID (M1c-C1 §3.7). A
    /// word naming the kind right before an id (`node 01J…`) is folded into the name.
    #[must_use]
    pub fn humanize(&self, msg: &str) -> String {
        if !contains_ulid(msg) {
            return msg.to_owned();
        }
        let mut out = String::with_capacity(msg.len());
        let mut rest = msg;
        while !rest.is_empty() {
            let path_at = ["/graphs/", "/tracks/"]
                .iter()
                .filter_map(|p| rest.find(p))
                .min();
            let ulid_at = ulid_start(rest);
            let next = match (path_at, ulid_at) {
                (Some(p), Some(u)) => Some(p.min(u)),
                (p, u) => p.or(u),
            };
            let Some(i) = next else {
                out.push_str(rest);
                break;
            };
            out.push_str(&rest[..i]);
            rest = &rest[i..];
            if rest.starts_with('/') {
                let end = rest
                    .find(|c: char| c.is_whitespace() || ",;)\"'`".contains(c))
                    .unwrap_or(rest.len());
                let name = self.describe_path(&rest[..end]);
                push_name(&mut out, &name);
                rest = &rest[end..];
            } else {
                let kind = out.trim_end().rsplit(' ').next().unwrap_or_default();
                let name = self.describe_id(&rest[..26], kind);
                push_name(&mut out, &name);
                rest = &rest[26..];
            }
        }
        out
    }

    /// What a document path designates (`node "Blur" in subgraph "FX"`, `graph "Main"`,
    /// `track "Glow"`; a param path names its param too).
    fn describe_path(&self, path: &str) -> String {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        match segs.as_slice() {
            ["tracks", t, ..] => t
                .parse()
                .map_or_else(|_| "a track".to_owned(), |t| self.track(t)),
            ["graphs", g, rest @ ..] => {
                let Ok(g) = g.parse::<GraphId>() else {
                    return "a graph".to_owned();
                };
                let mut at = Vec::new();
                let mut node = None;
                let mut tail = rest;
                while let ["nodes", n, more @ ..] = tail {
                    let Ok(n) = n.parse::<NodeId>() else { break };
                    match more {
                        ["subgraph", "Inline", deeper @ ..] => {
                            at.push(n);
                            tail = deeper;
                        }
                        _ => {
                            node = Some(n);
                            tail = more;
                            break;
                        }
                    }
                }
                let what = match node {
                    Some(n) => self.node(g, &at, n),
                    None => self.graph(g),
                };
                match tail {
                    ["params", k, ..] => format!("param \"{k}\" of {what}"),
                    _ => what,
                }
            }
            _ => "a document entry".to_owned(),
        }
    }

    /// What a bare id designates (graph, track, controller, prop or node of any graph); `kind`
    /// is the word written before it (`graph`, `clip`, …), which names an id that is not in
    /// the document.
    fn describe_id(&self, id: &str, kind: &str) -> String {
        let Ok(n) = id.parse::<NodeId>() else {
            return "an entry".to_owned();
        };
        let raw = n.to_u128();
        if self.doc.graphs.contains_key(&GraphId::from_u128(raw)) {
            return self.graph(GraphId::from_u128(raw));
        }
        if self.doc.mixer.tracks.contains_key(&TrackId::from_u128(raw)) {
            return self.track(TrackId::from_u128(raw));
        }
        if self
            .doc
            .stage
            .controllers
            .contains_key(&ControllerId::from_u128(raw))
        {
            return self.controller(ControllerId::from_u128(raw));
        }
        if self.doc.stage.props.contains_key(&PropId::from_u128(raw)) {
            return self.prop(PropId::from_u128(raw));
        }
        for g in self.doc.graphs.values() {
            if let Some(at) = find_node(g, n, &mut Vec::new()) {
                return self.node(g.id, &at, n);
            }
        }
        match kind {
            "graph" => "a removed graph".to_owned(),
            "track" => "a removed track".to_owned(),
            "node" => "a node the compiler generated".to_owned(),
            "clip" => "its clip".to_owned(),
            "" => "an entry that is not in the document".to_owned(),
            other => format!("a {other} that is not in the document"),
        }
    }
}

/// Rewrites the messages of `diags` with [`Names::humanize`] (targets keep their ids).
pub fn humanize_all(doc: &Document, diags: &mut [lux_core::Diagnostic]) {
    let names = Names::new(doc);
    for d in diags {
        if contains_ulid(&d.message) {
            d.message = names.humanize(&d.message);
        }
    }
}

/// The inline host chain of node `id` inside `g` (depth first).
fn find_node(g: &Graph, id: NodeId, at: &mut Vec<NodeId>) -> Option<Vec<NodeId>> {
    if g.nodes.contains_key(&id) {
        return Some(at.clone());
    }
    for n in g.nodes.values() {
        if let Some(inner) = n.subgraph.as_ref().and_then(SubgraphRef::inline) {
            at.push(n.id);
            let found = find_node(inner, id, at);
            at.pop();
            if found.is_some() {
                return found;
            }
        }
    }
    None
}

/// Appends `name` to `out`, folding a kind word already written before it (`node ` before
/// `node "Blur"` or `the blur node`).
fn push_name(out: &mut String, name: &str) {
    let first = name.split(' ').next().unwrap_or_default();
    for kind in [
        "node",
        "graph",
        "track",
        "controller",
        "prop",
        "subgraph",
        "clip",
    ] {
        let word = format!("{kind} ");
        if out.ends_with(&word)
            && (first == kind || first == "the" || first == "a" || first == "an")
        {
            let keep = out.len() - word.len();
            let at_word_start = out[..keep]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
            if at_word_start {
                out.truncate(keep);
            }
            break;
        }
    }
    out.push_str(name);
}

/// Byte offset of the first ULID-like run (26 Crockford base32 characters, not part of a
/// longer run) in `text`.
fn ulid_start(text: &str) -> Option<usize> {
    let is_b32 = |c: u8| c.is_ascii_digit() || (c.is_ascii_uppercase() && !b"ILOU".contains(&c));
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if is_b32(b[i]) {
            let start = i;
            while i < b.len() && is_b32(b[i]) {
                i += 1;
            }
            if i - start == 26 && (start == 0 || !b[start - 1].is_ascii_alphanumeric()) {
                return Some(start);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// True if `text` contains a ULID (26 Crockford base32 characters in a row): user-facing
/// messages must not (tests and debug assertions).
#[must_use]
pub fn contains_ulid(text: &str) -> bool {
    let is_b32 = |c: char| c.is_ascii_digit() || (c.is_ascii_uppercase() && !"ILOU".contains(c));
    let mut run = 0;
    for c in text.chars() {
        if is_b32(c) {
            run += 1;
            if run >= 26 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn doc() -> Document {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
        lux_model::load_project(&root).unwrap().document
    }

    #[test]
    fn names_fall_back_without_ids() {
        let d = doc();
        let n = Names::new(&d);
        let g1: GraphId = "01JFG000000000000000GR0001".parse().unwrap();
        let nd1: NodeId = "01JFG000000000000000ND0001".parse().unwrap();
        for s in [
            n.graph(g1),
            n.graph(GraphId::from_u128(1)),
            n.node(g1, &[], nd1),
            n.node(g1, &[nd1], nd1),
            n.track(TrackId::from_u128(1)),
            n.controller(ControllerId::from_u128(1)),
            n.prop(PropId::from_u128(1)),
        ] {
            assert!(!contains_ulid(&s), "{s}");
            assert!(!s.is_empty());
        }
        assert_eq!(n.graph(GraphId::from_u128(1)), "a removed graph");
        assert!(
            n.node(g1, &[], nd1).to_lowercase().contains("rainbow"),
            "{}",
            n.node(g1, &[], nd1)
        );
        for t in d.mixer.tracks.keys() {
            assert!(n.track(*t).starts_with("track "), "{}", n.track(*t));
        }
    }

    #[test]
    fn type_names_are_short() {
        assert_eq!(type_name("lux.gen.rainbow@1"), "rainbow");
        assert_eq!(type_name("lux.struct.subgraph@1"), "subgraph");
        assert_eq!(type_name("user.shader:abcdef"), "shader");
        assert_eq!(type_name("plain"), "plain");
    }

    #[test]
    fn ulids_are_detected() {
        assert!(contains_ulid("graph 01JFG000000000000000GR0001 runs"));
        assert!(!contains_ulid(
            "graph \"Glow\" runs at 40 Hz on 2048 pixels"
        ));
    }

    #[test]
    fn humanize_replaces_paths_and_ids() {
        let d = doc();
        let n = Names::new(&d);
        let (gid, g) = d.graphs.iter().next().unwrap();
        let node = g.nodes.values().next().unwrap();
        let msg = format!(
            "bad value at /graphs/{gid}/nodes/{}/params/speed; node {} of graph {gid} fails",
            node.id, node.id
        );
        let out = n.humanize(&msg);
        assert!(!contains_ulid(&out), "{out}");
        assert!(
            out.contains(&format!("param \"speed\" of {}", n.node_label(node))),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "; {} of {} fails",
                n.node_label(node),
                n.graph(*gid)
            )),
            "{out}"
        );
        let unknown = n.humanize("graph 00000000000000000000000ZZZ is gone");
        assert_eq!(unknown, "a removed graph is gone");
        assert_eq!(n.humanize("no ids here"), "no ids here");
    }
}
