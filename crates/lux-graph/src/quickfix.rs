//! Diagnostics quick-fixes (02 §19): machine-applicable suggestions attached to compile
//! diagnostics, surfaced in `graph.diagnostics` and applied by Studio as ordinary commands.
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_core::Diagnostic;
use lux_core::id::NodeId;
use lux_model::doc::graph::NodeTypeRef;
use smol_str::SmolStr;

/// A suggested fix.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum QuickFix {
    /// Insert a converter / adapter node on an edge.
    InsertNode {
        /// Edge source node.
        from: NodeId,
        /// Edge destination node.
        to: NodeId,
        /// Node type to insert (e.g. `node.readback`, `conv.project`).
        ty: NodeTypeRef,
    },
    /// Replace a node with a compatible type.
    ReplaceNode {
        /// Node.
        node: NodeId,
        /// New type.
        ty: NodeTypeRef,
    },
    /// Set a param to a value that fixes the error.
    SetParam {
        /// Node.
        node: NodeId,
        /// Param key.
        key: SmolStr,
    },
}

/// Quick-fixes for one diagnostic (empty if none apply).
#[must_use]
pub fn quick_fixes(diag: &Diagnostic) -> Vec<QuickFix> {
    let _ = diag;
    unimplemented!("owner: graph agent")
}
