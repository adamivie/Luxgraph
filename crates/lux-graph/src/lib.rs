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
//! M1d adds (skeletons, see `docs/dev/M1d-interfaces.md`): engine [`caps`], full conversions
//! ([`convert`]) and inference ([`infer`]), constant folding ([`fold`]), feedback split
//! ([`feedback`]), subgraphs ([`subgraph`]), the shared fusion planner ([`fusion`]) and
//! backend-neutral render plan ([`plan`]), WGSL codegen ([`wgsl`]), WGSL shader nodes
//! ([`shader_node`]), presets ([`preset`]), quick-fixes ([`quickfix`]) and compile-side
//! introspection for `graph.types` / `node_tap` ([`introspect`]).
//!
//! **Owner:** graph agent (`caps`: gpu agent). Skeleton by Foundation.

pub mod autoconv;
pub mod caps;
pub mod compile;
pub mod context;
pub mod convert;
pub mod feedback;
pub mod fold;
pub mod fusion;
pub mod infer;
pub mod instance;
pub mod introspect;
pub mod ir;
pub mod node;
pub mod nodes;
pub mod params;
pub mod plan;
pub mod preset;
pub mod program;
pub mod quickfix;
pub mod registry;
pub mod shader;
pub mod shader_node;
pub mod state;
pub mod subgraph;
pub mod types;
pub mod wgsl;

/// 02 graph document model (defined in `lux_model::doc::graph`).
pub mod model {
    pub use lux_model::doc::graph::*;
}

pub use caps::{BackendKind, EngineCaps, GpuCaps};
pub use compile::{CompileCx, CompiledInstance, GraphCompiler, NodeImpl};
pub use context::{EvalCtx, FrameCtx, FrameMut, FrameRef, ParamView, TimeInfo};
pub use fusion::{FusionMode, FusionPlan};
pub use instance::{GraphInstanceId, GraphOwner};
pub use node::{ControlNode, CpuNode, KernelNode, NodeError, NodeEvent};
pub use plan::RenderPlan;
pub use program::{GraphProgram, ParamLayout};
pub use registry::{NodeDescriptor, NodeRegistry, NodeType};
pub use state::{NodeState, StateKey, StateObj, StatePlan};
pub use types::{PortType, PortTypeSpec};
