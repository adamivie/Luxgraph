//! Compile-side introspection served to lux-api: `graph.types` (01 §10, item 01-16) and the
//! compile half of `node_tap` (01-10). The engine's `ControlHost::graph_types` impl (graph owner,
//! `lux-engine/src/service/`) calls [`port_types`] on the latest `CompiledShow`'s retained
//! [`crate::infer::ResolvedTypes`] and converts to `lux_api::proto::PortTypeInfo`.
//!
//! **Owner:** graph agent. M1d skeleton.
#![allow(clippy::unimplemented)]

use lux_core::id::NodeId;
use lux_model::doc::graph::{PortKey, PortType};

use crate::GraphProgram;
use crate::infer::ResolvedTypes;
use crate::types::Rate;

/// Port direction.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PortDir {
    /// Input.
    In,
    /// Output.
    Out,
}

/// One row of `graph.types`.
#[derive(Clone, Debug, PartialEq)]
pub struct PortTypeReport {
    /// Node.
    pub node: NodeId,
    /// Port.
    pub port: PortKey,
    /// Direction.
    pub dir: PortDir,
    /// Resolved type.
    pub resolved: PortType,
    /// Rate.
    pub rate: Rate,
    /// Frames of latency at this port (feedback reads: 1).
    pub latency: u8,
}

/// Rows for `graph.types` of one compiled graph.
#[must_use]
pub fn port_types(program: &GraphProgram, types: &ResolvedTypes) -> Vec<PortTypeReport> {
    let _ = (program, types);
    unimplemented!("owner: graph agent")
}

/// A `node_tap` request resolved against a program: the materialized value to copy
/// (fusion rule M1 guarantees it exists once the tap is part of the compile).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TapTarget {
    /// Node slot.
    pub node: u32,
    /// Output port index.
    pub port: u16,
    /// Frame register / resource slot holding the value.
    pub slot: u32,
}

/// Resolve `(node, port)` to a tap target, or `None` if the port is not frame-rate.
#[must_use]
pub fn resolve_tap(program: &GraphProgram, node: NodeId, port: &PortKey) -> Option<TapTarget> {
    let _ = (program, node, port);
    unimplemented!("owner: graph agent")
}
