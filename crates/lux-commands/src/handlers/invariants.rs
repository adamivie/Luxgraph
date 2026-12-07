//! Post-batch reference integrity (01 §5.1 D1, 02 "one edge per input", 05 M1).
//!
//! Handlers keep references consistent by construction; this check is the safety net that
//! also covers generic `Set`/`ListOp` writes (e.g. a track's `fixed_clip.graph`, a port run's
//! emitter, an order list). It is **incremental**: only the scopes that the batch's change
//! records can affect are checked, and it is **differential**: only violations that the batch
//! introduced reject it, so a document loaded with pre-existing dangling references (which the
//! compiler reports as diagnostics) stays editable.

use std::collections::{BTreeSet, HashSet};

use lux_core::id::GraphId;
use lux_model::Document;
use lux_model::doc::graph::PortRef;
use lux_model::doc::stage::{EmitterId, PortRun, SelectionExpr};

use crate::handler::Change;
use crate::path::{DocPath, Seg};

/// What a batch may have affected.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scope {
    stage: bool,
    mixer: bool,
    all_graphs: bool,
    graphs: BTreeSet<GraphId>,
}

impl Scope {
    /// Nothing to check.
    pub(crate) fn is_empty(&self) -> bool {
        !self.stage && !self.mixer && !self.all_graphs && self.graphs.is_empty()
    }

    /// Union.
    pub(crate) fn merge(&mut self, other: &Self) {
        self.stage |= other.stage;
        self.mixer |= other.mixer;
        self.all_graphs |= other.all_graphs;
        self.graphs.extend(other.graphs.iter().copied());
    }

    fn everything() -> Self {
        Self {
            stage: true,
            mixer: true,
            all_graphs: true,
            graphs: BTreeSet::new(),
        }
    }

    /// The scope a change record can affect.
    pub(crate) fn of_change(change: &Change) -> Self {
        match change {
            Change::Upsert { path } | Change::Add { path } | Change::Remove { path } => {
                Self::of_path(path)
            }
            Change::ListInsert { list, .. }
            | Change::ListRemove { list, .. }
            | Change::ListMove { list, .. } => Self::of_path(list),
        }
    }

    fn of_path(path: &DocPath) -> Self {
        let key = |i: usize| match path.segs().get(i) {
            Some(Seg::Key(k)) => Some(k.as_str()),
            _ => None,
        };
        let len = path.segs().len();
        let mut s = Self::default();
        match key(0) {
            None if len == 0 => return Self::everything(),
            Some("stage") => {
                s.stage = match key(1) {
                    None => true,
                    // Entity add/remove/replace of props (port runs, selections and order
                    // lists reference them).
                    Some("props") => len <= 3,
                    Some("emitter_order" | "controller_order" | "selections") => true,
                    Some("controllers") => len <= 3 || key(3) == Some("ports"),
                    _ => false,
                };
            }
            Some("graphs") => {
                let g = key(1).and_then(|k| k.parse::<GraphId>().ok());
                match (g, key(2)) {
                    // Whole graphs: tracks reference them.
                    (_, None) => {
                        s.mixer = true;
                        match g {
                            Some(g) => {
                                s.graphs.insert(g);
                            }
                            None => s.all_graphs = true,
                        }
                    }
                    (Some(g), Some("edges")) => {
                        s.graphs.insert(g);
                    }
                    (Some(g), Some("nodes")) if len <= 4 => {
                        s.graphs.insert(g);
                    }
                    _ => {}
                }
            }
            Some("mixer") => {
                s.mixer = match key(1) {
                    None => true,
                    Some("track_order") => true,
                    Some("tracks") => {
                        len <= 3 || matches!(key(3), Some("fixed_clip" | "kind" | "sends"))
                    }
                    Some("buses") => true,
                    Some("master") => len <= 2 || key(2) == Some("bus_order"),
                    _ => false,
                };
            }
            _ => {}
        }
        s
    }
}

fn selection_refs(e: &SelectionExpr, out: &mut Vec<EmitterId>) {
    match e {
        SelectionExpr::Emitter(id) => out.push(*id),
        SelectionExpr::Not(x) => selection_refs(x, out),
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            for x in v {
                selection_refs(x, out);
            }
        }
        _ => {}
    }
}

fn emitter_exists(doc: &Document, e: &EmitterId) -> bool {
    match e {
        EmitterId::Prop(p) => doc.stage.props.contains_key(p),
        // Fixtures arrive in M3; no fixture can exist yet.
        EmitterId::Fixture(_) => false,
    }
}

/// All reference violations in `scope`, as stable human-readable strings.
pub(crate) fn violations(doc: &Document, scope: &Scope) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if scope.stage {
        let st = &doc.stage;
        for e in &st.emitter_order {
            if !emitter_exists(doc, e) {
                out.insert(format!("emitter_order names missing emitter {e:?}"));
            }
        }
        for c in &st.controller_order {
            if !st.controllers.contains_key(c) {
                out.insert(format!("controller_order names missing controller {c}"));
            }
        }
        for (cid, c) in &st.controllers {
            if c.id != *cid {
                out.insert(format!("controller {cid} carries id {}", c.id));
            }
            let mut seen = HashSet::new();
            for p in &c.ports {
                if !seen.insert(p.index) {
                    out.insert(format!(
                        "controller {cid} has two ports numbered {}",
                        p.index
                    ));
                }
                for r in &p.runs {
                    if let PortRun::String { emitter, .. } = r
                        && !emitter_exists(doc, emitter)
                    {
                        out.insert(format!(
                            "controller {cid} port {} patches missing emitter {emitter:?}",
                            p.index
                        ));
                    }
                }
            }
        }
        for (pid, p) in &st.props {
            if p.id != *pid {
                out.insert(format!("prop {pid} carries id {}", p.id));
            }
        }
        for (sid, s) in &st.selections {
            let mut refs = Vec::new();
            selection_refs(&s.expr, &mut refs);
            for e in refs {
                if !emitter_exists(doc, &e) {
                    out.insert(format!("selection {sid} names missing emitter {e:?}"));
                }
            }
        }
    }
    let graphs: Vec<GraphId> = if scope.all_graphs {
        doc.graphs.keys().copied().collect()
    } else {
        scope.graphs.iter().copied().collect()
    };
    for gid in graphs {
        let Some(g) = doc.graphs.get(&gid) else {
            continue;
        };
        if g.id != gid {
            out.insert(format!("graph {gid} carries id {}", g.id));
        }
        for (nid, n) in &g.nodes {
            if n.id != *nid {
                out.insert(format!("graph {gid}: node {nid} carries id {}", n.id));
            }
        }
        let mut inputs: HashSet<&PortRef> = HashSet::new();
        for (eid, e) in &g.edges {
            if e.id != *eid {
                out.insert(format!("graph {gid}: edge {eid} carries id {}", e.id));
            }
            for end in [&e.from, &e.to] {
                if !g.nodes.contains_key(&end.node) {
                    out.insert(format!(
                        "graph {gid}: edge {eid} references missing node {}",
                        end.node
                    ));
                }
            }
            if !inputs.insert(&e.to) {
                out.insert(format!(
                    "graph {gid}: input {:?} of node {} has more than one edge",
                    e.to.port, e.to.node
                ));
            }
        }
    }
    if scope.mixer {
        let m = &doc.mixer;
        let mut seen = HashSet::new();
        for t in &m.track_order {
            if !m.tracks.contains_key(t) {
                out.insert(format!("track_order names missing track {t}"));
            }
            if !seen.insert(*t) {
                out.insert(format!("track_order lists track {t} twice"));
            }
        }
        for (tid, t) in &m.tracks {
            if t.id != *tid {
                out.insert(format!("track {tid} carries id {}", t.id));
            }
            if let Some(fc) = &t.fixed_clip
                && !doc.graphs.contains_key(&fc.graph)
            {
                out.insert(format!("track {tid} plays missing graph {}", fc.graph));
            }
            // 05 M1: every track is listed once, at the top level or in one group.
            for c in t.children().into_iter().flatten() {
                if !m.tracks.contains_key(c) {
                    out.insert(format!("group {tid} lists missing track {c}"));
                }
                if !seen.insert(*c) {
                    out.insert(format!("track {c} is listed twice in the track tree"));
                }
            }
            for b in t.sends.keys() {
                if !m.buses.contains_key(b) {
                    out.insert(format!("track {tid} sends to missing bus {b}"));
                }
            }
        }
        let mut seen_bus = HashSet::new();
        for (pos, b) in m.master.bus_order.iter().enumerate() {
            if !m.buses.contains_key(b) {
                out.insert(format!("bus_order names missing bus {b}"));
            }
            if !seen_bus.insert(*b) {
                out.insert(format!("bus_order lists bus {b} twice"));
            }
            // 05 M6: buses send only forward.
            for to in m.buses.get(b).into_iter().flat_map(|x| x.sends.keys()) {
                let later = m
                    .master
                    .bus_order
                    .iter()
                    .position(|x| x == to)
                    .is_some_and(|q| q > pos);
                if !later {
                    out.insert(format!("bus {b} sends to {to}, which is not after it"));
                }
            }
        }
        for (bid, bus) in &m.buses {
            if bus.id != *bid {
                out.insert(format!("bus {bid} carries id {}", bus.id));
            }
        }
    }
    out
}

/// Violations present in `after` but not in `before`, within `scope`.
pub(crate) fn introduced(before: &Document, after: &Document, scope: &Scope) -> Vec<String> {
    if scope.is_empty() {
        return Vec::new();
    }
    let old = violations(before, scope);
    violations(after, scope)
        .into_iter()
        .filter(|v| !old.contains(v))
        .collect()
}
