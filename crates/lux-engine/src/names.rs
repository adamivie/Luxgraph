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
        quoted(&g.name).map_or_else(|| "an unnamed subgraph".to_owned(), |n| format!("subgraph {n}"))
    }

    /// `node "Blur"`, else `the blur node` (its type).
    #[must_use]
    pub fn node_label(&self, n: &NodeInstance) -> String {
        n.label
            .as_deref()
            .and_then(quoted)
            .map_or_else(|| format!("the {} node", type_name(&n.ty.0)), |l| format!("node {l}"))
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
            Some((i, c)) => quoted(&c.name)
                .map_or_else(|| format!("controller {}", i + 1), |n| format!("controller {n}")),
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
        assert!(!contains_ulid("graph \"Glow\" runs at 40 Hz on 2048 pixels"));
    }
}
