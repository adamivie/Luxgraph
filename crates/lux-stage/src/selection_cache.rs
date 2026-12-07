//! Selection cache (03 §7.5): resolved [`PixelSet`]s keyed by normalised expression, with the
//! stage dependencies each result read, so a membership edit invalidates only what it touched.
//!
//! Every entry stores a fingerprint of exactly the stage data its [`SelDeps`] name (always
//! including the table's topology version, plus the geometry version for `region`). A lookup
//! recomputes that fingerprint; on a mismatch the entry is re-resolved. The cache therefore
//! never returns a stale set: `cache.resolve(e) == resolve(e)` for every stage
//! (property-tested), and the saving is that dependency fingerprints are `O(#deps)` while
//! resolution is `O(#emitters)` or `O(#pixels)`.

use std::collections::{BTreeSet, HashMap};

use lux_core::id::{AssemblyId, CanvasId, ControllerId, GroupId, SelectionId};

use crate::doc::{EmitterId, SelectionExpr, Stage};
use crate::hash::StableHasher;
use crate::org::{FlatMember, flatten_group, groups_under};
use crate::pixel_table::PixelTable;
use crate::selection::{MAX_SELECTION_DEPTH, PixelSet, resolve};
use crate::transform::assemblies_under;

/// Normalised expression (flattened, sorted `And`/`Or`, double negation removed) used as the
/// cache key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SelectionKey(pub SelectionExpr);

/// What a resolved selection depended on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelDeps {
    /// Emitters read.
    pub emitters: BTreeSet<EmitterId>,
    /// Groups read.
    pub groups: BTreeSet<GroupId>,
    /// Assemblies read.
    pub assemblies: BTreeSet<AssemblyId>,
    /// Canvases read.
    pub canvases: BTreeSet<CanvasId>,
    /// Saved selections read.
    pub saved: BTreeSet<SelectionId>,
    /// Controllers read (port atoms).
    pub controllers: BTreeSet<ControllerId>,
    /// Reads names, tags or model types (invalidated by any prop rename/retag/model change).
    pub names: bool,
    /// Reads positions (`region`): invalidated by geometry edits.
    pub positions: bool,
    /// Reads subprop definitions (`sub:` atoms and groups with subprop members).
    pub subprops: bool,
}

/// One cached result.
#[derive(Clone, Debug)]
pub struct CacheEntry {
    /// The resolved set.
    pub set: PixelSet,
    /// Its dependencies.
    pub deps: SelDeps,
    /// Fingerprint of the dependencies when `set` was resolved.
    pub fingerprint: u64,
}

/// Cache of resolved selections.
#[derive(Clone, Debug, Default)]
pub struct SelectionCache {
    /// Entries.
    pub entries: HashMap<SelectionKey, CacheEntry>,
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lookups that resolved.
    pub misses: u64,
}

fn sort_key(e: &SelectionExpr) -> String {
    serde_json::to_string(e).unwrap_or_default()
}

/// Canonical form of an expression: nested `And`/`Or` flattened, operands sorted by their
/// canonical encoding and deduplicated, `All`/`None` folded, `!!x → x`.
#[must_use]
pub fn normalize(e: &SelectionExpr) -> SelectionKey {
    SelectionKey(norm(e))
}

fn norm(e: &SelectionExpr) -> SelectionExpr {
    match e {
        SelectionExpr::Not(x) => match norm(x) {
            SelectionExpr::Not(y) => *y,
            SelectionExpr::All => SelectionExpr::None,
            SelectionExpr::None => SelectionExpr::All,
            y => SelectionExpr::Not(Box::new(y)),
        },
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            let or = matches!(e, SelectionExpr::Or(_));
            let (unit, zero) = if or {
                (SelectionExpr::None, SelectionExpr::All)
            } else {
                (SelectionExpr::All, SelectionExpr::None)
            };
            let mut items: Vec<SelectionExpr> = Vec::with_capacity(v.len());
            for x in v {
                match norm(x) {
                    SelectionExpr::Or(inner) if or => items.extend(inner),
                    SelectionExpr::And(inner) if !or => items.extend(inner),
                    y => items.push(y),
                }
            }
            if items.contains(&zero) {
                return zero;
            }
            items.retain(|x| *x != unit);
            let mut keyed: Vec<(String, SelectionExpr)> =
                items.into_iter().map(|x| (sort_key(&x), x)).collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0));
            keyed.dedup_by(|a, b| a.0 == b.0);
            let mut items: Vec<SelectionExpr> = keyed.into_iter().map(|k| k.1).collect();
            match items.len() {
                0 => unit,
                1 => items.pop().unwrap_or(unit),
                _ if or => SelectionExpr::Or(items),
                _ => SelectionExpr::And(items),
            }
        }
        SelectionExpr::Diff(a, b) => match (norm(a), norm(b)) {
            (SelectionExpr::None, _) | (_, SelectionExpr::All) => SelectionExpr::None,
            (a, SelectionExpr::None) => a,
            (a, b) => SelectionExpr::Diff(Box::new(a), Box::new(b)),
        },
        other => other.clone(),
    }
}

/// Dependencies of an expression (following `saved:` / `canvas:` references up to
/// [`MAX_SELECTION_DEPTH`]).
#[must_use]
pub fn deps_of(e: &SelectionExpr, stage: &Stage) -> SelDeps {
    let mut d = SelDeps::default();
    collect(e, stage, &mut d, 0);
    d
}

fn collect(e: &SelectionExpr, stage: &Stage, d: &mut SelDeps, depth: u32) {
    match e {
        SelectionExpr::Emitter(x) | SelectionExpr::Strand(x, _) => {
            d.emitters.insert(*x);
        }
        SelectionExpr::Slice(s) => {
            d.emitters.insert(s.emitter);
        }
        SelectionExpr::NameGlob(_) | SelectionExpr::Tag(_) | SelectionExpr::ModelType(_) => {
            d.names = true;
        }
        SelectionExpr::Group(g) => {
            d.groups.extend(groups_under(stage, *g));
            for m in flatten_group(stage, *g) {
                match m {
                    FlatMember::Emitter(x) => {
                        d.emitters.insert(x);
                    }
                    FlatMember::SubProp(p, _) => {
                        d.emitters.insert(EmitterId::Prop(p));
                        d.subprops = true;
                    }
                }
            }
        }
        SelectionExpr::SubProp(p, _) => {
            d.emitters.insert(EmitterId::Prop(*p));
            d.subprops = true;
        }
        SelectionExpr::Assembly(a) => {
            d.assemblies.extend(assemblies_under(stage, *a));
            // Prop parents are prop data.
            d.names = true;
        }
        SelectionExpr::Canvas(c) => {
            if d.canvases.insert(*c)
                && depth < MAX_SELECTION_DEPTH
                && let Some(canvas) = stage.canvases.get(c)
            {
                collect(&canvas.members, stage, d, depth + 1);
            }
        }
        SelectionExpr::Saved(s) => {
            if d.saved.insert(*s)
                && depth < MAX_SELECTION_DEPTH
                && let Some(saved) = stage.selections.get(s)
            {
                collect(&saved.expr, stage, d, depth + 1);
            }
        }
        SelectionExpr::ControllerPort(c, _) => {
            d.controllers.insert(*c);
        }
        SelectionExpr::Region { .. } => d.positions = true,
        SelectionExpr::Not(x) => collect(x, stage, d, depth),
        SelectionExpr::Diff(a, b) => {
            collect(a, stage, d, depth);
            collect(b, stage, d, depth);
        }
        SelectionExpr::And(v) | SelectionExpr::Or(v) => {
            for x in v {
                collect(x, stage, d, depth);
            }
        }
        _ => {}
    }
}

fn json<T: serde::Serialize>(h: &mut StableHasher, v: &T) {
    let bytes = serde_json::to_vec(v).unwrap_or_default();
    h.u64(bytes.len() as u64).bytes(&bytes);
}

/// Fingerprint of the stage data named by `deps` (plus the table's topology version).
#[must_use]
pub fn fingerprint(deps: &SelDeps, stage: &Stage, table: &PixelTable) -> u64 {
    let mut h = StableHasher::new();
    h.u64(table.topo_version);
    if deps.positions {
        h.u64(table.geom_version);
    }
    if deps.names {
        for (id, p) in &stage.props {
            h.bytes(id.to_string().as_bytes());
            json(&mut h, &(&p.name, &p.tags, p.model.type_name(), &p.parent));
        }
    }
    for a in &deps.assemblies {
        json(&mut h, &stage.assemblies.get(a).map(|a| a.parent));
    }
    for g in &deps.groups {
        json(&mut h, &stage.groups.get(g).map(|g| &g.members));
    }
    if deps.subprops {
        for sp in stage.subprops.values() {
            json(&mut h, &(sp.id, sp.prop, &sp.nodes, &sp.name));
        }
    }
    for c in &deps.canvases {
        json(&mut h, &stage.canvases.get(c).map(|c| &c.members));
    }
    for s in &deps.saved {
        json(&mut h, &stage.selections.get(s).map(|s| &s.expr));
    }
    for c in &deps.controllers {
        json(&mut h, &stage.controllers.get(c).map(|c| &c.ports));
    }
    h.finish()
}

impl SelectionCache {
    /// Resolves `e`, reusing a cached result when its dependencies are clean.
    pub fn resolve(&mut self, e: &SelectionExpr, stage: &Stage, table: &PixelTable) -> PixelSet {
        let key = normalize(e);
        if let Some(entry) = self.entries.get(&key) {
            // Dependencies may have grown (a group gained a nested group): recompute them.
            let deps = deps_of(&key.0, stage);
            if deps == entry.deps && fingerprint(&deps, stage, table) == entry.fingerprint {
                self.hits += 1;
                return entry.set.clone();
            }
        }
        self.misses += 1;
        let deps = deps_of(&key.0, stage);
        let set = resolve(&key.0, stage, table);
        let fp = fingerprint(&deps, stage, table);
        self.entries.insert(
            key,
            CacheEntry {
                set: set.clone(),
                deps,
                fingerprint: fp,
            },
        );
        set
    }

    /// Drops every entry (e.g. on a new project).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;

    use lux_model::doc::stage::OrdF32;

    use super::*;
    use crate::StageCompiler;
    use crate::test_util::{line, pid, stage};

    fn tag(t: &str) -> SelectionExpr {
        SelectionExpr::Tag(t.into())
    }

    #[test]
    fn normalisation() {
        let a = SelectionExpr::Or(vec![tag("b"), SelectionExpr::Or(vec![tag("a"), tag("b")])]);
        let b = SelectionExpr::Or(vec![tag("a"), tag("b")]);
        assert_eq!(normalize(&a), normalize(&b));
        let nn = SelectionExpr::Not(Box::new(SelectionExpr::Not(Box::new(tag("a")))));
        assert_eq!(normalize(&nn).0, tag("a"));
        let and = SelectionExpr::And(vec![SelectionExpr::All, tag("a"), SelectionExpr::None]);
        assert_eq!(normalize(&and).0, SelectionExpr::None);
        let and = SelectionExpr::And(vec![SelectionExpr::All, tag("a")]);
        assert_eq!(normalize(&and).0, tag("a"));
        let or = SelectionExpr::Or(vec![]);
        assert_eq!(normalize(&or).0, SelectionExpr::None);
        let d = SelectionExpr::Diff(Box::new(tag("a")), Box::new(SelectionExpr::None));
        assert_eq!(normalize(&d).0, tag("a"));
    }

    #[test]
    fn hits_and_invalidation() {
        let mut s = stage(vec![line(1, "A", 4, 1, &["x"]), line(2, "B", 4, 1, &[])]);
        let c = StageCompiler::new().compile(&s);
        let mut cache = SelectionCache::default();
        let e = tag("x");
        let first = cache.resolve(&e, &s, c.table());
        assert_eq!(cache.resolve(&e, &s, c.table()), first);
        assert_eq!((cache.hits, cache.misses), (1, 1));
        // Emitter atoms do not read names: a retag keeps them cached.
        let em = SelectionExpr::Emitter(EmitterId::Prop(pid(2)));
        cache.resolve(&em, &s, c.table());
        s.props
            .get_mut(&pid(2))
            .unwrap()
            .tags
            .push(crate::doc::Tag("x".into()));
        cache.resolve(&em, &s, c.table());
        assert_eq!(cache.hits, 2);
        // The tag selection re-resolves.
        let again = cache.resolve(&e, &s, c.table());
        assert_ne!(again, first);
        assert_eq!(again, resolve(&e, &s, c.table()));
    }

    fn arb_expr() -> impl Strategy<Value = SelectionExpr> {
        let leaf = prop_oneof![
            Just(SelectionExpr::All),
            Just(SelectionExpr::None),
            (1u128..4).prop_map(|n| SelectionExpr::Emitter(EmitterId::Prop(pid(n)))),
            prop_oneof![Just("x"), Just("y")].prop_map(tag),
            (0i8..4).prop_map(|y| SelectionExpr::Region {
                min: [OrdF32(-1.0), OrdF32(f32::from(y) - 0.5), OrdF32(-1.0)],
                max: [OrdF32(1.0), OrdF32(f32::from(y) + 0.5), OrdF32(1.0)],
            }),
        ];
        leaf.prop_recursive(3, 12, 3, |inner| {
            prop_oneof![
                inner.clone().prop_map(|e| SelectionExpr::Not(Box::new(e))),
                (inner.clone(), inner.clone())
                    .prop_map(|(a, b)| SelectionExpr::Diff(Box::new(a), Box::new(b))),
                proptest::collection::vec(inner.clone(), 0..4).prop_map(SelectionExpr::And),
                proptest::collection::vec(inner, 0..4).prop_map(SelectionExpr::Or),
            ]
        })
    }

    #[derive(Clone, Debug)]
    enum Edit {
        Retag(u128, bool),
        Move(u128, i8),
        Disable(u128, bool),
    }

    fn arb_edit() -> impl Strategy<Value = Edit> {
        prop_oneof![
            (1u128..4, any::<bool>()).prop_map(|(p, b)| Edit::Retag(p, b)),
            (1u128..4, 0i8..4).prop_map(|(p, y)| Edit::Move(p, y)),
            (1u128..4, any::<bool>()).prop_map(|(p, b)| Edit::Disable(p, b)),
        ]
    }

    proptest! {
        /// Through random stage edits, the cache always returns what a fresh resolve returns,
        /// and normalisation never changes the resolved set.
        #[test]
        fn cache_equals_no_cache(
            exprs in prop::collection::vec(arb_expr(), 1..5),
            edits in prop::collection::vec(arb_edit(), 0..8),
        ) {
            let mut s = stage(vec![
                line(1, "A", 3, 1, &["x"]),
                line(2, "B", 3, 1, &["y"]),
                line(3, "C", 3, 1, &[]),
            ]);
            let mut compiler = StageCompiler::new();
            let mut cache = SelectionCache::default();
            for step in 0..=edits.len() {
                if let Some(edit) = edits.get(step) {
                    match edit {
                        Edit::Retag(p, x) => {
                            let p = s.props.get_mut(&pid(*p)).unwrap();
                            p.tags = [if *x { "x" } else { "y" }].iter().map(|t| crate::doc::Tag((*t).into())).collect();
                        }
                        Edit::Move(p, y) => {
                            s.props.get_mut(&pid(*p)).unwrap().transform.translation[1] = f32::from(*y);
                        }
                        Edit::Disable(p, d) => s.props.get_mut(&pid(*p)).unwrap().enabled = !*d,
                    }
                }
                let c = compiler.compile(&s);
                for e in &exprs {
                    let fresh = resolve(e, &s, c.table());
                    let cached = cache.resolve(e, &s, c.table());
                    let n = c.table().len;
                    let members = |p: &PixelSet| (0..n).filter(|&i| p.contains(i)).collect::<Vec<_>>();
                    prop_assert_eq!(members(&cached), members(&fresh));
                }
            }
        }
    }
}
