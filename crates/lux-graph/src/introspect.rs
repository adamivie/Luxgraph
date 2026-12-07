//! Compile-side introspection served to lux-api: `graph.types` (01 §10, item 01-16) and the
//! compile half of `node_tap` (01-10). The engine's `ControlHost::graph_types` impl (graph owner,
//! `lux-engine/src/service/`) calls [`port_types`] on the latest `CompiledShow`'s retained
//! [`crate::infer::ResolvedTypes`] and converts to `lux_api::proto::PortTypeInfo`.
//!
use lux_core::id::NodeId;
use lux_model::doc::graph::{PortKey, PortType};

use crate::GraphProgram;
use crate::infer::ResolvedTypes;
use crate::program::{Step, ValueRef};
use crate::types::{Rate, rate_of};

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
    let is_feedback_read = |n: NodeId| {
        program
            .nodes
            .iter()
            .any(|s| s.id == n && s.ty.0 == crate::feedback::FEEDBACK_READ)
    };
    types
        .ports
        .iter()
        .map(|p| {
            let dir = match p.port {
                PortKey::In(_) | PortKey::Param(_) => PortDir::In,
                PortKey::Out(_) => PortDir::Out,
            };
            PortTypeReport {
                node: p.node,
                port: p.port.clone(),
                dir,
                resolved: p.ty,
                rate: rate_of(p.ty),
                latency: u8::from(dir == PortDir::Out && is_feedback_read(p.node)),
            }
        })
        .collect()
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
///
/// Taps compiled in ([`crate::GraphCompiler::compile_with_taps`]) resolve to their pinned
/// register. Otherwise the register written by the node's own step is returned: it holds the
/// value right after that step only (the allocator may reuse it later in the frame), so the
/// engine recompiles with the tap before streaming it.
#[must_use]
pub fn resolve_tap(program: &GraphProgram, node: NodeId, port: &PortKey) -> Option<TapTarget> {
    let PortKey::Out(key) = port else { return None };
    let slot = program.nodes.iter().position(|n| n.id == node)?;
    let slot16 = u16::try_from(slot).ok()?;
    if let Some(t) = program.tap(node, key)
        && let ValueRef::Frame(f) = t.value
    {
        return Some(TapTarget {
            node: slot as u32,
            port: 0,
            slot: u32::from(f),
        });
    }
    let reg = program.steps.iter().find_map(|s| match s {
        Step::Kernel { node, output, .. } | Step::Builtin { node, output, .. }
            if *node == slot16 =>
        {
            Some(*output)
        }
        Step::Cpu {
            node,
            frame_out: Some(output),
            ..
        } if *node == slot16 => Some(*output),
        Step::FusedKernel {
            members, output, ..
        } if members.last() == Some(&slot16) => Some(*output),
        _ => None,
    })?;
    Some(TapTarget {
        node: slot as u32,
        port: 0,
        slot: u32::from(reg),
    })
}
