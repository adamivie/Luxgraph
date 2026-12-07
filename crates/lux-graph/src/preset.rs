//! Node and graph presets (02 §16): named param snapshots applied as one undoable command;
//! structural params in a preset trigger a recompile, value params do not.
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_model::doc::graph::{Graph, ParamKey, ParamValue};
use smol_str::SmolStr;

/// A preset: param values keyed by node-local param key.
#[derive(Clone, Debug, PartialEq)]
pub struct NodePreset {
    /// Display name.
    pub name: SmolStr,
    /// Values.
    pub values: Box<[(ParamKey, ParamValue)]>,
}

/// Effect of applying a preset.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PresetEffect {
    /// Only live params changed: ParamTable writes.
    ValuesOnly,
    /// A structural param changed: recompile.
    Structural,
}

/// Classify a preset against the node's descriptor.
#[must_use]
pub fn classify(graph: &Graph, node: lux_core::id::NodeId, preset: &NodePreset) -> PresetEffect {
    let _ = (graph, node, preset);
    unimplemented!("owner: graph agent")
}
