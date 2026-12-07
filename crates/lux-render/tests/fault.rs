//! Node panic fault injection: a panicking node is quarantined with the Black policy, the rest
//! of the graph keeps rendering, and the fault is reported once.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use common::{G, close, fixture, run_with};
use lux_core::Diagnostic;
use lux_graph::ir::IrBuilder;
use lux_graph::model::{ErrorPolicy, PortType, PortTypeSpec};
use lux_graph::node::CpuIo;
use lux_graph::params::ParamRefs;
use lux_graph::registry::{
    BuildRequest, BuiltNode, Category, NodeDescriptor, NodeType, PortDescriptor,
};
use lux_graph::{CpuNode, EvalCtx, KernelNode, NodeError, NodeRegistry, NodeState};
use serde_json::json;

const OUT: &[PortDescriptor] = &[PortDescriptor {
    key: "out",
    label: "Out",
    ty: PortTypeSpec::Exact(PortType::Frame),
    required: false,
}];

fn desc(ty: &'static str) -> NodeDescriptor {
    NodeDescriptor {
        ty,
        category: Category::Generator,
        label: "Panics",
        doc: "Test node that panics.",
        inputs: Cow::Borrowed(&[]),
        outputs: Cow::Borrowed(OUT),
        params: Cow::Borrowed(&[]),
        default_on_error: ErrorPolicy::Black,
        deterministic: true,
    }
}

struct PanicCpu(Arc<AtomicU32>);

impl CpuNode for PanicCpu {
    fn process(
        &mut self,
        io: &mut CpuIo<'_>,
        _cx: &EvalCtx<'_>,
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        if let Some(f) = io.frame_out.as_mut() {
            f.r.fill(1.0); // partial write before the panic must not leak
        }
        panic!("injected CPU node fault");
    }
}

struct PanicKernel(Arc<AtomicU32>);

impl KernelNode for PanicKernel {
    fn lower(&self, b: &mut IrBuilder, _p: &ParamRefs) -> Result<(), Diagnostic> {
        let one = b.konst(1.0);
        b.output([one; 5]);
        Ok(())
    }
    fn prepare(
        &mut self,
        _cx: &EvalCtx<'_>,
        _derived: &mut [f32],
        _state: Option<&mut dyn NodeState>,
    ) -> Result<(), NodeError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("injected kernel fault");
    }
}

struct PanicType {
    desc: NodeDescriptor,
    calls: Arc<AtomicU32>,
    kernel: bool,
}

impl NodeType for PanicType {
    fn descriptor(&self) -> &NodeDescriptor {
        &self.desc
    }
    fn build(&self, _req: &BuildRequest<'_>) -> Result<BuiltNode, Diagnostic> {
        Ok(if self.kernel {
            BuiltNode::Kernel(Box::new(PanicKernel(Arc::clone(&self.calls))))
        } else {
            BuiltNode::Cpu(Box::new(PanicCpu(Arc::clone(&self.calls))))
        })
    }
}

fn check(kernel: bool) {
    let fx = fixture();
    let calls = Arc::new(AtomicU32::new(0));
    let mut reg = NodeRegistry::builtin();
    reg.register(Arc::new(PanicType {
        desc: desc("lux.test.panic@1"),
        calls: Arc::clone(&calls),
        kernel,
    }));
    let mut g = G::default();
    g.node(1, "gen.solid", json!({"color": [0.0, 0.5, 0.0]}))
        .node(2, "test.panic", json!({}))
        .node(3, "comp.blend", json!({"mode": "add"}))
        .input(1, "out", 3, "a")
        .input(2, "out", 3, "b")
        .output(3, "out");
    let mut r = run_with(&fx, &g.build(), &reg);
    for frame in 0..3 {
        let px = r.frame(&fx);
        for p in &px {
            assert!(
                close(p[0], 0.0) && close(p[1], 0.5) && close(p[4], 1.0),
                "{frame}: {p:?}"
            );
        }
        r.advance(1.0 / 60.0);
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "quarantined after the first panic"
    );
    assert_eq!(r.rt.faulted_count(), 1);
    let mut faults = Vec::new();
    r.rt.drain_faults(|n| faults.push(n));
    assert_eq!(faults.len(), 1);
    let slot = faults[0] as usize;
    assert_eq!(r.rt.program().nodes[slot].ty.0, "lux.test.panic@1");
    let mut again = Vec::new();
    r.rt.drain_faults(|n| again.push(n));
    assert!(again.is_empty(), "reported once");
}

#[test]
fn panicking_cpu_node_is_quarantined_black() {
    check(false);
}

#[test]
fn panicking_kernel_control_part_is_quarantined_black() {
    check(true);
}
