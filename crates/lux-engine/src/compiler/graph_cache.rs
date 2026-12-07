//! Per-graph compile reuse inside the Compiler thread's job (02 §6.15–6.16, items 02-1 / 02-4,
//! M1a-VERIFICATION FAILs taken over by M1d). The Compiler keeps one [`GraphCache`] across jobs;
//! `ShowCompiler::compile_inner` looks up every `(graph, owner)` and only recompiles graphs whose
//! [`GraphCacheKey`] changed. Misses are fanned out to the [`crate::workers::WorkerPool`]
//! (one job per graph, plus one job per new pipeline), joined before the `CompiledShow` is
//! assembled, so the Compiler thread stays the only assembler (ERRATA E5).
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use std::collections::HashMap;
use std::sync::Arc;

use lux_core::id::GraphId;
use lux_graph::infer::ResolvedTypes;
use lux_graph::{CompiledInstance, GraphInstanceId, RenderPlan};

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

/// One cached compile.
#[derive(Clone, Debug)]
pub struct CachedGraph {
    /// Compiled program + node impl factories.
    pub compiled: Arc<CompiledInstance>,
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
    #[must_use]
    pub fn structure_hash(graph: &lux_model::doc::graph::Graph) -> u64 {
        let _ = graph;
        unimplemented!("owner: graph agent")
    }
}
