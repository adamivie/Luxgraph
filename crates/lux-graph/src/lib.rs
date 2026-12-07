//! # lux-graph
//!
//! The node graph (02), M0 scope: port types, the node SDK ([`node`]) and [`NodeRegistry`],
//! the ~15 built-in nodes, the graph compiler (resolve → validate → infer → rate check → cycle
//! error → DCE → schedule → linear-scan allocation → state plan) producing immutable
//! [`GraphProgram`]s, graph instance identity ([`GraphOwner`], [`GraphInstanceId`]) and node
//! state keys/plans (errata E2).
//!
//! Execution of programs (CPU backend, Pixel VM interpreter, `GraphRuntime`, `StateStore`) lives
//! in `lux-render`; this crate is compile-side plus the SDK traits nodes implement.
//!
//! **Owner:** graph agent. Skeleton by Foundation.

pub mod compile;
pub mod context;
pub mod instance;
pub mod ir;
pub mod node;
pub mod nodes;
pub mod params;
pub mod program;
pub mod registry;
pub mod state;
pub mod types;

/// 02 graph document model (defined in `lux_model::doc::graph`).
pub mod model {
    pub use lux_model::doc::graph::*;
}

pub use compile::{CompileCx, CompiledInstance, GraphCompiler, NodeImpl};
pub use context::{EvalCtx, FrameCtx, FrameMut, FrameRef, ParamView, TimeInfo};
pub use instance::{GraphInstanceId, GraphOwner};
pub use node::{ControlNode, CpuNode, KernelNode, NodeError, NodeEvent};
pub use program::{GraphProgram, ParamLayout};
pub use registry::{NodeDescriptor, NodeRegistry, NodeType};
pub use state::{NodeState, StateKey, StateObj, StatePlan};
pub use types::{PortType, PortTypeSpec};
