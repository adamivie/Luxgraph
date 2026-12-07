//! Per-graph compile reuse inside the Compiler thread's job (02 §6.15–6.16, items 02-1 / 02-4,
//! M1a-VERIFICATION FAILs taken over by M1d). The Compiler keeps one [`GraphCache`] across jobs;
//! `ShowCompiler::compile_inner` looks up every `(graph, owner)` and only recompiles graphs whose
//! [`GraphCacheKey`] changed. Misses are fanned out to the [`crate::workers::WorkerPool`]
//! (one job per graph, plus one job per new pipeline), joined before the `CompiledShow` is
//! assembled, so the Compiler thread stays the only assembler (ERRATA E5).
//!
//! **Reuse.** A hit keeps the compiled [`CompiledInstance`] (program, kernels, plan, types,
//! live-param list and impl recipes); the job then re-registers the live params in the new
//! `ParamTableBuilder` with the current document values
//! ([`lux_graph::compile::relink_params`]) and rebuilds fresh node implementations
//! ([`CompiledInstance::rebuild_impls`]) — the previous ones belong to Render. Misses compile
//! against a private builder on a worker and go through the same relink, so hits and misses
//! assemble identically and the slot layout never depends on which graphs were cached.

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::id::GraphId;
use lux_graph::compile::{ImplRecipe, LiveParam};
use lux_graph::infer::ResolvedTypes;
use lux_graph::model::{Graph, PortKey};
use lux_graph::{CompiledInstance, GraphInstanceId, GraphProgram, NodeRegistry, RenderPlan};

/// What invalidates a compiled graph.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GraphCacheKey {
    /// Graph.
    pub graph: GraphId,
    /// Instance (owner hash; state keys and param prefixes depend on it).
    pub instance: GraphInstanceId,
    /// Structural hash of the graph document (value-only edits do not change it).
    pub structure: u64,
    /// Registry generation (node packs reloaded).
    pub registry: u64,
    /// `EngineCaps::fingerprint` (backend switch recompiles everything).
    pub caps: u64,
    /// Hash of the active `node_tap` set of this instance (taps change fusion, rule M1).
    pub taps: u64,
    /// Stage topology version (pixel count / domains).
    pub topology: u64,
}

/// The reusable part of a [`CompiledInstance`] (everything but the node implementations,
/// which Render owns once published).
#[derive(Clone, Debug)]
pub struct ReusableCompile {
    /// Program (slot ids are rebound on reuse).
    pub program: GraphProgram,
    /// Live params in registration order.
    pub live: Box<[LiveParam]>,
    /// Node impl recipes.
    pub recipes: Arc<[Option<ImplRecipe>]>,
}

impl ReusableCompile {
    /// Splits a compile into its reusable part and its node implementations.
    #[must_use]
    pub fn split(ci: CompiledInstance) -> (Self, Box<[lux_graph::NodeImpl]>) {
        let CompiledInstance {
            program,
            impls,
            live,
            recipes,
        } = ci;
        (
            Self {
                program,
                live,
                recipes,
            },
            impls,
        )
    }
}

/// One cached compile.
#[derive(Clone, Debug)]
pub struct CachedGraph {
    /// Compiled program, live-param list and node impl recipes.
    pub compiled: Arc<ReusableCompile>,
    /// Resolved types (retained for `graph.types`).
    pub types: Arc<ResolvedTypes>,
    /// Render plan (CPU + GPU).
    pub plan: Arc<RenderPlan>,
    /// Job generation that produced it (for eviction).
    pub generation: u64,
}

/// The cache (Compiler-thread owned, not shared).
#[derive(Debug, Default)]
pub struct GraphCache {
    entries: HashMap<GraphCacheKey, CachedGraph>,
}

impl GraphCache {
    /// Lookup.
    #[must_use]
    pub fn get(&self, key: &GraphCacheKey) -> Option<&CachedGraph> {
        self.entries.get(key)
    }

    /// Insert after a successful compile.
    pub fn insert(&mut self, key: GraphCacheKey, value: CachedGraph) {
        self.entries.insert(key, value);
    }

    /// Mutable lookup (marks reuse).
    pub fn entries_mut(&mut self, key: &GraphCacheKey) -> Option<&mut CachedGraph> {
        self.entries.get_mut(key)
    }

    /// Drop entries not used by job `generation` (called after a successful publish).
    pub fn retain_generation(&mut self, generation: u64) {
        self.entries.retain(|_, v| v.generation == generation);
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Structural hash of a graph document for [`GraphCacheKey::structure`].
    ///
    /// Covers everything that changes the compiled program: node ids, types, bypass and error
    /// policy, edges, interface, settings, and the values of **structural** (non-modulatable)
    /// params. Live (modulatable) param values, labels, positions and UI metadata are
    /// excluded: a value edit is a param write, never a recompile of the graph. Live-ness is
    /// looked up in `registry`; params of unknown types count as structural.
    #[must_use]
    pub fn structure_hash(graph: &Graph, registry: &NodeRegistry) -> u64 {
        let mut h = Fnv::new();
        h.str(&graph.id.to_string());
        h.str(&format!("{:?}", graph.kind));
        h.json(&serde_json::to_value(&graph.interface).unwrap_or_default());
        h.json(&serde_json::to_value(&graph.settings).unwrap_or_default());
        for n in graph.nodes.values() {
            h.str(&n.id.to_string());
            h.str(&n.ty.0);
            h.u64(u64::from(n.bypass));
            h.str(&format!("{:?}", n.on_error));
            let desc = registry.get(&n.ty).map(|t| t.descriptor());
            for (k, v) in &n.params {
                let live = desc
                    .and_then(|d| d.params.iter().find(|p| p.key == k.0.as_str()))
                    .is_some_and(|p| p.modulatable);
                h.str(&k.0);
                if live {
                    h.u64(1);
                } else {
                    h.json(&v.0);
                }
            }
        }
        for e in graph.edges.values() {
            h.str(&e.id.to_string());
            for p in [&e.from, &e.to] {
                h.str(&p.node.to_string());
                h.str(&match &p.port {
                    PortKey::Out(k) => format!("o:{k}"),
                    PortKey::In(k) => format!("i:{k}"),
                    PortKey::Param(k) => format!("p:{}", k.0),
                });
            }
        }
        h.0
    }
}

/// Hit/miss counters of the per-graph reuse (exposed for tests and `engine.stats`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ReuseStats {
    /// Graph instances reused from the cache in the last compile.
    pub hits: u32,
    /// Graph instances compiled in the last compile.
    pub misses: u32,
    /// Total hits since the compiler was created.
    pub total_hits: u64,
}

/// 64-bit FNV-1a with length-prefixed fields (stable across runs and platforms).
struct Fnv(u64);

impl Fnv {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }

    fn json(&mut self, v: &serde_json::Value) {
        // `serde_json::Value` maps are ordered (BTreeMap without `preserve_order`), so the
        // text form is canonical.
        self.str(&v.to_string());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_core::id::NodeId;
    use serde_json::json;

    use super::*;

    fn graph(amount: f64, mode: &str, label: &str) -> Graph {
        let n = NodeId::from_u128(1).to_string();
        serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": GraphId::from_u128(1).to_string(),
            "nodes": {
                n.clone(): {"id": n, "ty": "lux.gen.rainbow@1", "label": label,
                            "params": {"speed": amount, "mode": mode}},
            },
        }))
        .unwrap()
    }

    #[test]
    fn value_edits_do_not_change_structure() {
        let reg = NodeRegistry::builtin();
        let a = GraphCache::structure_hash(&graph(0.5, "x", "a"), &reg);
        assert_eq!(a, GraphCache::structure_hash(&graph(0.9, "x", "b"), &reg));
        assert_ne!(a, GraphCache::structure_hash(&graph(0.5, "y", "a"), &reg));
    }
}
