//! Constant folding (02 §6.6). M1 scope: LUT bake (gradient / curve / palette params), selection
//! algebra, geometry and structural values. Per-pixel arithmetic folding happens on the IR
//! inside fusion (CSE + fold), not here.
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_model::doc::graph::Graph;

use crate::program::ParamLayout;

/// What was folded (for `graph.explain` and tests).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoldReport {
    /// Nodes replaced by a compile-rate constant.
    pub folded_nodes: u32,
    /// LUTs baked.
    pub luts: u32,
    /// Selections evaluated to index lists.
    pub selections: u32,
}

/// Fold compile-rate subgraphs in place; returns what changed.
pub fn fold_constants(graph: &mut Graph, params: &ParamLayout) -> FoldReport {
    let _ = (graph, params);
    unimplemented!("owner: graph agent")
}
