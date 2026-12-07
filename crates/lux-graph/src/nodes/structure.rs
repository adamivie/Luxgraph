//! Structure nodes: `struct.graph_input`, `struct.graph_output`, `struct.constant_scalar`,
//! `struct.constant_color` (02 §15.9).

use std::borrow::Cow;

use lux_core::LinColor;
use lux_model::doc::graph::{ErrorPolicy, PortType, TypeClass};

use crate::context::EvalCtx;
use crate::node::{ControlIo, ControlNode, NodeError};
use crate::registry::{BuiltNode, Category, NodeDescriptor, NodeRegistry, ParamDescriptor, Unit};
use crate::state::NodeState;

use super::common::{Def, color, float, port, text, var_port};

/// Type ref of the graph input node.
pub const GRAPH_INPUT: &str = "lux.struct.graph_input@1";
/// Type ref of the graph output node.
pub const GRAPH_OUTPUT: &str = "lux.struct.graph_output@1";
/// Type ref of the scalar constant.
pub const CONSTANT_SCALAR: &str = "lux.struct.constant_scalar@1";
/// Type ref of the colour constant.
pub const CONSTANT_COLOR: &str = "lux.struct.constant_color@1";

static GRAPH_INPUT_DESC: NodeDescriptor = NodeDescriptor {
    ty: GRAPH_INPUT,
    category: Category::Structure,
    label: "Graph input",
    doc: "Exposes the graph interface input named by `key` (black / zero in M0 content graphs).",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(&[var_port("out", "Out", TypeClass::Any, false)]),
    params: Cow::Borrowed(&[text("key", "Interface key", "in", "Interface input key.")]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static GRAPH_OUTPUT_DESC: NodeDescriptor = NodeDescriptor {
    ty: GRAPH_OUTPUT,
    category: Category::Structure,
    label: "Graph output",
    doc: "Binds its input to the graph interface output named by `key` (M0 renders `out`).",
    inputs: Cow::Borrowed(&[var_port("in", "In", TypeClass::Any, true)]),
    outputs: Cow::Borrowed(&[]),
    params: Cow::Borrowed(&[text("key", "Interface key", "out", "Interface output key.")]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static FEEDBACK_DESC: NodeDescriptor = NodeDescriptor {
    ty: crate::feedback::FEEDBACK,
    category: Category::Structure,
    label: "Feedback",
    doc: "Outputs its input from the previous tick (one-tick delay). The only node that may \
          close a cycle; a field input is rasterized first. Starts transparent black.",
    inputs: Cow::Borrowed(&[port("in", "In", PortType::Frame, true)]),
    outputs: Cow::Borrowed(&[port("out", "Out", PortType::Frame, false)]),
    params: Cow::Borrowed(&[]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static FEEDBACK_READ_DESC: NodeDescriptor = NodeDescriptor {
    ty: crate::feedback::FEEDBACK_READ,
    category: Category::Structure,
    label: "Feedback (read)",
    doc: "Compiler-inserted read half of a feedback node: last tick's buffer.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(&[port("out", "Out", PortType::Frame, false)]),
    params: Cow::Borrowed(&[text(
        "of",
        "Feedback node",
        "",
        "Original feedback node id.",
    )]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static FEEDBACK_WRITE_DESC: NodeDescriptor = NodeDescriptor {
    ty: crate::feedback::FEEDBACK_WRITE,
    category: Category::Structure,
    label: "Feedback (write)",
    doc: "Compiler-inserted write half of a feedback node: stores this tick's value.",
    inputs: Cow::Borrowed(&[port("in", "In", PortType::Frame, true)]),
    outputs: Cow::Borrowed(&[]),
    params: Cow::Borrowed(&[text(
        "of",
        "Feedback node",
        "",
        "Original feedback node id.",
    )]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static SUBGRAPH_DESC: NodeDescriptor = NodeDescriptor {
    ty: crate::subgraph::SUBGRAPH,
    category: Category::Structure,
    label: "Subgraph",
    doc: "Inlines the graph named by `graph`; its ports are that graph's interface and its \
          `{node}__{param}` params override inner params (exposed params).",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(&[]),
    params: Cow::Borrowed(&[text("graph", "Graph", "", "Inner graph id.")]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

static CONSTANT_SCALAR_DESC: NodeDescriptor = NodeDescriptor {
    ty: CONSTANT_SCALAR,
    category: Category::Structure,
    label: "Constant (scalar)",
    doc: "A live scalar value.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(&[port("out", "Out", PortType::Scalar, false)]),
    params: Cow::Borrowed(&[float(
        "value",
        "Value",
        -1.0e6,
        1.0e6,
        0.0,
        Unit::None,
        "Output value.",
    )]),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

const CONSTANT_COLOR_PARAMS: &[ParamDescriptor] =
    &[color("value", "Value", LinColor::WHITE, "Output colour.")];

static CONSTANT_COLOR_DESC: NodeDescriptor = NodeDescriptor {
    ty: CONSTANT_COLOR,
    category: Category::Structure,
    label: "Constant (colour)",
    doc: "A live colour value.",
    inputs: Cow::Borrowed(&[]),
    outputs: Cow::Borrowed(&[port("out", "Out", PortType::Color, false)]),
    params: Cow::Borrowed(CONSTANT_COLOR_PARAMS),
    default_on_error: ErrorPolicy::Black,
    deterministic: true,
};

/// Copies its param block (`value`) to output 0.
struct Constant {
    len: usize,
}

impl ControlNode for Constant {
    fn eval(
        &mut self,
        io: &mut ControlIo<'_>,
        cx: &EvalCtx<'_>,
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        let v = cx.params.vec4(0);
        if let Some(o) = io.outputs.first_mut() {
            *o = [0.0; 4];
            o[..self.len].copy_from_slice(&v[..self.len]);
        }
        Ok(())
    }
}

pub(crate) fn register(r: &mut NodeRegistry) {
    crate::register_node!(
        r,
        Def {
            desc: &GRAPH_INPUT_DESC,
            build: |_| Ok(BuiltNode::Structural),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &GRAPH_OUTPUT_DESC,
            build: |_| Ok(BuiltNode::Structural),
            state: None,
        }
    );
    for desc in [&FEEDBACK_READ_DESC, &FEEDBACK_WRITE_DESC] {
        crate::register_node!(
            r,
            Def {
                desc,
                build: |_| Ok(BuiltNode::Structural),
                state: None,
            }
        );
    }
    crate::register_node!(
        r,
        Def {
            desc: &FEEDBACK_DESC,
            build: |_| {
                Err(lux_core::Diagnostic::error(
                    "E0207",
                    "feedback node was not split by the compiler",
                ))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &SUBGRAPH_DESC,
            build: |_| {
                Err(lux_core::Diagnostic::error(
                    "E0206",
                    "subgraph was not expanded (no graph resolver for this compile)",
                ))
            },
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CONSTANT_SCALAR_DESC,
            build: |_| Ok(BuiltNode::Control(Box::new(Constant { len: 1 }))),
            state: None,
        }
    );
    crate::register_node!(
        r,
        Def {
            desc: &CONSTANT_COLOR_DESC,
            build: |_| Ok(BuiltNode::Control(Box::new(Constant { len: 4 }))),
            state: None,
        }
    );
}
