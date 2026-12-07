//! Fusion planner (02 §6.11): decides which kernel-node outputs are materialized and groups
//! the rest into kernels. **One** [`FusionPlan`] per graph feeds both lowerings, the Pixel VM
//! bytecode ([`crate::ir::VmProgram`], CPU reference) and WGSL ([`crate::wgsl`], GPU), so the
//! two backends cannot disagree about kernel boundaries, materialized buffers or evaluation
//! order.
//!
//! **Boundary decision.** A kernel-node output `v` is materialized iff one of M1–M6 holds
//! ([`MaterializeReason`], first applicable reason recorded); everything else is inlined into
//! its consumers. Every materialized value roots one kernel whose body is the transitive
//! closure of its inlined producers, lowered into one IR builder (hash-consing gives CSE across
//! nodes; the IR codegen does DCE). Kernels are ordered by barrier level.
//!
//! **Planner input.** The compiler describes the graph's kernel nodes as [`FusionVertex`]es in
//! topological order (`(level, NodeId)` tie-break, 02 §6.12). Inputs fed by non-kernel values
//! (CPU nodes, controls, textures, graph inputs) are external loads/uniforms and never inlined.
//!
//! **Lowering failures** (a fused kernel above `MAX_KERNEL_OPS`, the VM register limits or the
//! kernel input limit) are handled by the compiler: it re-plans with the group's inlined members
//! forced materialized (rule M4), which converges to the unfused plan in the worst case.
//!
//! **Property (M1d exit):** for every graph, evaluating with [`FusionMode::Off`] (every kernel
//! node output materialized: one kernel per node, the M0 behaviour) and [`FusionMode::On`]
//! gives the same frame on the CPU within 1e-6 (`tests/fusion.rs`).
//!
//! **Deviation (M1d-interfaces §10 V10):** a fused kernel has exactly one materialized output.
//! Grouping several same-level outputs into one multi-output kernel is a dispatch-count
//! optimization for the GPU and is not done in M1; duplication of shared cheap producers is
//! bounded by rule M3 instead.
//!
//! **Owner:** graph agent.

use smallvec::SmallVec;

/// Default `MATERIALIZE_THRESHOLD` (rule M3): ALU-op equivalents per pixel.
pub const MATERIALIZE_THRESHOLD: u32 = 24;
/// Default `WARP_DUP_LIMIT` (rule M4).
pub const WARP_DUP_LIMIT: u32 = 64;
/// Default `MAX_KERNEL_OPS` (rule M4 blow-up guard), equal to [`crate::ir::MAX_IR_OPS`].
pub const MAX_KERNEL_OPS: usize = crate::ir::MAX_IR_OPS;

/// Fusion switch. `Off` is the test oracle and the debug toggle (`settings.fusion = false`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum FusionMode {
    /// Apply M1–M6 and fuse.
    #[default]
    On,
    /// Materialize every kernel-node output (one kernel per node).
    Off,
}

/// Tunables of the planner (defaults are the normative constants above).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FusionConfig {
    /// On / Off.
    pub mode: FusionMode,
    /// Rule M3 threshold.
    pub materialize_threshold: u32,
    /// Rule M4 threshold.
    pub warp_dup_limit: u32,
    /// Rule M4 blow-up guard.
    pub max_kernel_ops: usize,
}

impl Default for FusionConfig {
    fn default() -> Self {
        Self {
            mode: FusionMode::On,
            materialize_threshold: MATERIALIZE_THRESHOLD,
            warp_dup_limit: WARP_DUP_LIMIT,
            max_kernel_ops: MAX_KERNEL_OPS,
        }
    }
}

impl FusionConfig {
    /// Default config with the given mode.
    #[must_use]
    pub fn with_mode(mode: FusionMode) -> Self {
        Self {
            mode,
            ..Self::default()
        }
    }
}

/// Evaluation domain of a kernel (02 §7.1). Crossing domains is rule M6.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Domain {
    /// One invocation per stage pixel (PixelTable order); 1-D dispatch, workgroup 256.
    Pixels,
    /// One invocation per texel of a texture of the given size; 2-D dispatch, 16×16.
    Texels {
        /// Width.
        w: u32,
        /// Height.
        h: u32,
    },
}

/// Why a value is materialized (02 §6.11). Recorded per value for `graph.explain` and tests.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MaterializeReason {
    /// M1: program output, preview tap (`node_tap`), `FeedbackWrite` or `Readback` input.
    Output,
    /// M2: consumed by a non-kernel node (CPU node or GPU pass).
    NonKernelConsumer,
    /// M3: shared and too expensive to duplicate.
    SharedCost,
    /// M4: duplicated under too many warped contexts, or kernel above `MAX_KERNEL_OPS` (or
    /// another lowering limit).
    WarpDuplication,
    /// M5: read under a different pixel index (neighbour access).
    NeighbourRead,
    /// M6: crosses Pixels ↔ Texels.
    DomainCrossing,
    /// The producer keeps per-pixel state (`StateLoad/Store`): inlining it into several
    /// consumers would run its state update more than once per frame.
    Stateful,
    /// [`FusionMode::Off`].
    FusionOff,
}

/// Index of a materialized value in [`FusionPlan::materialized`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MatId(pub u32);

/// One materialized value: the node output that produced it and why it is a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Materialized {
    /// Producing node slot (index into [`crate::GraphProgram::nodes`]).
    pub node: u32,
    /// Output port index.
    pub port: u16,
    /// Domain the value lives in.
    pub domain: Domain,
    /// First applicable reason (M1 before M2 …).
    pub reason: MaterializeReason,
}

/// One fused kernel: outputs, loads and the node bodies inlined into it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FusionGroup {
    /// Domain (all outputs share it).
    pub domain: Domain,
    /// Barrier level (kernels of the same level have no dependency on each other).
    pub level: u32,
    /// Materialized values this kernel writes.
    pub outputs: SmallVec<[MatId; 2]>,
    /// Materialized values this kernel reads (storage-buffer loads).
    pub loads: SmallVec<[MatId; 4]>,
    /// Kernel nodes inlined, in topological order (ties by `(level, NodeId)`, 02 §6.12); the
    /// last one is the root writing the output.
    pub nodes: Box<[u32]>,
    /// Inlined op estimate (sum of the members' per-pixel op counts, before CSE).
    pub ops: usize,
}

/// Output of [`plan_fusion`]: consumed by the VM emitter and by [`crate::wgsl::emit_kernel`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FusionPlan {
    /// Every materialized value.
    pub materialized: Box<[Materialized]>,
    /// Kernels sorted by `(level, domain, first node)`.
    pub groups: Box<[FusionGroup]>,
}

impl FusionPlan {
    /// The materialized value produced by node slot `node`, if any.
    #[must_use]
    pub fn mat_of(&self, node: u32) -> Option<MatId> {
        self.materialized
            .iter()
            .position(|m| m.node == node)
            .and_then(|i| u32::try_from(i).ok())
            .map(MatId)
    }

    /// The group writing `mat`.
    #[must_use]
    pub fn group_of(&self, mat: MatId) -> Option<usize> {
        self.groups.iter().position(|g| g.outputs.contains(&mat))
    }
}

/// One kernel node as seen by the planner.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FusionVertex {
    /// Node slot.
    pub node: u32,
    /// Per kernel input: the producing vertex if it is another kernel node's output, `None`
    /// for external values (frames of non-kernel nodes, controls, textures, unconnected).
    pub inputs: SmallVec<[Option<u32>; 4]>,
    /// Bit `i`: input `i` is read at other pixels' indices (rule M5).
    pub neighbour_inputs: u32,
    /// Per-pixel op count of the node's own body (rule M3 cost).
    pub cost: u32,
    /// Keeps per-pixel state.
    pub stateful: bool,
    /// Domain the node evaluates in.
    pub domain: Option<Domain>,
    /// External use of the output that forces materialization (M1 output/tap/feedback,
    /// M2 non-kernel consumer).
    pub sink: Option<MaterializeReason>,
    /// Forced by the compiler after a lowering failure (rule M4).
    pub forced: Option<MaterializeReason>,
}

/// Plan fusion for one graph's kernel nodes (02 §6.11 `fuse`). `vertices` must be in
/// topological order (every producer index smaller than its consumers'); out-of-order or
/// dangling producer references are treated as external inputs.
#[must_use]
pub fn plan_fusion(vertices: &[FusionVertex], cfg: &FusionConfig) -> FusionPlan {
    let n = vertices.len();
    let producer = |v: usize, i: usize| -> Option<usize> {
        let p = vertices[v].inputs.get(i).copied().flatten()? as usize;
        (p < v).then_some(p)
    };
    // Consumers per vertex, and whether some consumer needs a buffer.
    let mut consumers = vec![0u32; n];
    let mut neighbour = vec![false; n];
    let mut crossing = vec![false; n];
    for v in 0..n {
        for i in 0..vertices[v].inputs.len() {
            if let Some(p) = producer(v, i) {
                consumers[p] += 1;
                if vertices[v].neighbour_inputs & (1u32 << (i & 31)) != 0 {
                    neighbour[p] = true;
                }
                if vertices[v].domain != vertices[p].domain {
                    crossing[p] = true;
                }
            }
        }
    }
    // Reasons in rule order; total inline cost in topological order.
    let mut reason: Vec<Option<MaterializeReason>> = vec![None; n];
    let mut total = vec![0u32; n];
    for v in 0..n {
        let vx = &vertices[v];
        let mut cost = vx.cost;
        for i in 0..vx.inputs.len() {
            if let Some(p) = producer(v, i)
                && reason[p].is_none()
            {
                cost = cost.saturating_add(total[p]);
            }
        }
        total[v] = cost;
        let c = consumers[v];
        reason[v] = if cfg.mode == FusionMode::Off {
            Some(MaterializeReason::FusionOff)
        } else if let Some(r) = vx.sink {
            Some(r)
        } else if c == 0 {
            // No kernel consumer and no external use: still a value someone asked for.
            Some(MaterializeReason::Output)
        } else if let Some(r) = vx.forced {
            Some(r)
        } else if vx.stateful {
            Some(MaterializeReason::Stateful)
        } else if c >= 2 && cost.saturating_mul(c - 1) > cfg.materialize_threshold {
            Some(MaterializeReason::SharedCost)
        } else if neighbour[v] {
            Some(MaterializeReason::NeighbourRead)
        } else if crossing[v] {
            Some(MaterializeReason::DomainCrossing)
        } else if usize::try_from(cost).unwrap_or(usize::MAX) > cfg.max_kernel_ops {
            Some(MaterializeReason::WarpDuplication)
        } else {
            None
        };
    }
    // Materialized values in vertex order.
    let mut mat_of = vec![None; n];
    let mut materialized = Vec::new();
    for (v, r) in reason.iter().enumerate() {
        if let Some(r) = *r {
            mat_of[v] = Some(MatId(materialized.len() as u32));
            materialized.push(Materialized {
                node: vertices[v].node,
                port: 0,
                domain: vertices[v].domain.unwrap_or(Domain::Pixels),
                reason: r,
            });
        }
    }
    // One group per materialized root: closure over inlined producers.
    let mut groups: Vec<FusionGroup> = Vec::with_capacity(materialized.len());
    let mut level_of_mat = vec![0u32; materialized.len()];
    let mut in_group = vec![false; n];
    for root in 0..n {
        let Some(out) = mat_of[root] else { continue };
        in_group.iter_mut().for_each(|x| *x = false);
        let mut stack = vec![root];
        let mut loads: SmallVec<[MatId; 4]> = SmallVec::new();
        while let Some(v) = stack.pop() {
            if in_group[v] {
                continue;
            }
            in_group[v] = true;
            for i in 0..vertices[v].inputs.len() {
                let Some(p) = producer(v, i) else { continue };
                match mat_of[p] {
                    Some(m) => {
                        if !loads.contains(&m) {
                            loads.push(m);
                        }
                    }
                    None => stack.push(p),
                }
            }
        }
        let members: Vec<usize> = (0..=root).filter(|&v| in_group[v]).collect();
        let level = loads
            .iter()
            .map(|m| level_of_mat[m.0 as usize] + 1)
            .max()
            .unwrap_or(0);
        level_of_mat[out.0 as usize] = level;
        loads.sort_unstable();
        groups.push(FusionGroup {
            domain: vertices[root].domain.unwrap_or(Domain::Pixels),
            level,
            outputs: smallvec::smallvec![out],
            loads,
            ops: members
                .iter()
                .map(|&v| vertices[v].cost as usize)
                .sum::<usize>(),
            nodes: members.iter().map(|&v| vertices[v].node).collect(),
        });
    }
    groups.sort_by_key(|g| (g.level, g.domain, g.nodes.first().copied()));
    FusionPlan {
        materialized: materialized.into_boxed_slice(),
        groups: groups.into_boxed_slice(),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn vx(node: u32, inputs: &[Option<u32>], cost: u32) -> FusionVertex {
        FusionVertex {
            node,
            inputs: inputs.iter().copied().collect(),
            cost,
            domain: Some(Domain::Pixels),
            ..FusionVertex::default()
        }
    }

    #[test]
    fn chain_fuses_into_one_kernel() {
        // gen → brightness → hue → output
        let mut v = vec![vx(0, &[], 10), vx(1, &[Some(0)], 5), vx(2, &[Some(1)], 5)];
        v[2].sink = Some(MaterializeReason::Output);
        let p = plan_fusion(&v, &FusionConfig::default());
        assert_eq!(p.materialized.len(), 1);
        assert_eq!(p.groups.len(), 1);
        assert_eq!(&*p.groups[0].nodes, &[0, 1, 2]);
        assert!(p.groups[0].loads.is_empty());
        let off = plan_fusion(&v, &FusionConfig::with_mode(FusionMode::Off));
        assert_eq!(off.groups.len(), 3);
        assert!(
            off.materialized
                .iter()
                .all(|m| m.reason == MaterializeReason::FusionOff)
        );
        assert_eq!(off.groups[2].level, 2);
    }

    #[test]
    fn rules_in_order() {
        // Expensive shared producer → M3; cheap shared producer → duplicated.
        let mut v = vec![
            vx(0, &[], 100),
            vx(1, &[Some(0)], 1),
            vx(2, &[Some(0)], 1),
            vx(3, &[], 2),
            vx(4, &[Some(3)], 1),
            vx(5, &[Some(3)], 1),
        ];
        for k in [1, 2, 4, 5] {
            v[k].sink = Some(MaterializeReason::NonKernelConsumer);
        }
        let p = plan_fusion(&v, &FusionConfig::default());
        let reason = |n: u32| p.mat_of(n).map(|m| p.materialized[m.0 as usize].reason);
        assert_eq!(reason(0), Some(MaterializeReason::SharedCost));
        assert_eq!(reason(3), None, "cheap producer is duplicated");
        assert_eq!(reason(1), Some(MaterializeReason::NonKernelConsumer));
        let g4 = p.group_of(p.mat_of(4).unwrap()).unwrap();
        assert_eq!(&*p.groups[g4].nodes, &[3, 4]);
        // Stateful and neighbour reads.
        let mut v = vec![vx(0, &[], 1), vx(1, &[Some(0)], 1), vx(2, &[Some(1)], 1)];
        v[0].stateful = true;
        v[2].neighbour_inputs = 1;
        v[2].sink = Some(MaterializeReason::Output);
        let p = plan_fusion(&v, &FusionConfig::default());
        assert_eq!(
            p.materialized.iter().map(|m| m.reason).collect::<Vec<_>>(),
            [
                MaterializeReason::Stateful,
                MaterializeReason::NeighbourRead,
                MaterializeReason::Output
            ]
        );
        // Forced (lowering failure).
        let mut v = vec![vx(0, &[], 1), vx(1, &[Some(0)], 1)];
        v[0].forced = Some(MaterializeReason::WarpDuplication);
        v[1].sink = Some(MaterializeReason::Output);
        assert_eq!(plan_fusion(&v, &FusionConfig::default()).groups.len(), 2);
    }

    prop_compose! {
        fn dag()(n in 1usize..24)(
            edges in proptest::collection::vec(proptest::collection::vec(any::<prop::sample::Index>(), 0..3), n),
            costs in proptest::collection::vec(0u32..40, n),
            sinks in proptest::collection::vec(any::<bool>(), n),
            mode in any::<bool>(),
        ) -> (Vec<FusionVertex>, FusionMode) {
            let v = edges.iter().enumerate().map(|(i, es)| {
                let inputs: Vec<Option<u32>> = es.iter().map(|ix| (i > 0).then(|| ix.index(i) as u32)).collect();
                let mut x = vx(i as u32, &inputs, costs[i]);
                if sinks[i] { x.sink = Some(MaterializeReason::Output); }
                x
            }).collect();
            (v, if mode { FusionMode::On } else { FusionMode::Off })
        }
    }

    proptest! {
        /// Plan invariants: every vertex is either materialized or inlined into ≥ 1 group;
        /// every group ends with its root, lists members in topological order, and loads
        /// only values of strictly lower levels.
        #[test]
        fn plan_invariants((v, mode) in dag()) {
            let p = plan_fusion(&v, &FusionConfig::with_mode(mode));
            let mut covered = vec![false; v.len()];
            for g in &*p.groups {
                prop_assert_eq!(g.outputs.len(), 1);
                let root = p.materialized[g.outputs[0].0 as usize].node;
                prop_assert_eq!(g.nodes.last().copied(), Some(root));
                prop_assert!(g.nodes.windows(2).all(|w| w[0] < w[1]));
                for &n in &*g.nodes { covered[n as usize] = true; }
                for l in &g.loads {
                    let lg = p.group_of(*l).unwrap();
                    prop_assert!(p.groups[lg].level < g.level);
                }
            }
            prop_assert!(covered.iter().all(|&c| c));
            if mode == FusionMode::Off {
                prop_assert_eq!(p.groups.len(), v.len());
            }
            // Sinks are always materialized.
            for x in &v {
                if x.sink.is_some() { prop_assert!(p.mat_of(x.node).is_some()); }
            }
        }
    }
}
