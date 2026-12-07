//! Incremental stage compile (03 §17.2, M1a VERIFICATION 01-20): turning a
//! [`StageDirtyDetail`] into the minimum work.
//!
//! | dirt | stage work | downstream |
//! |---|---|---|
//! | `geometry` only (transforms, assembly moves, spacing/size/pitch, `SetPixelPositions`) | regenerate geometry of the listed emitters, rewrite `pos` + emitter bounds, rebuild kNN/grid, re-project canvases | **no** graph recompile, **no** state remap, **no** output-plan rebuild; StageGpu `GeometryOnly` upload |
//! | `topology` (counts, order, hidden nodes, membership, strings) | full table compile, [`crate::remap::build_remap`] | graph recompile, `PixelRemap` gather at swap, output-plan rebuild |
//! | `membership` only (groups, subprops, saved selections, tags) | selection cache + buffer tables | graph recompile of graphs reading the changed selections; no remap; no output-plan rebuild |
//! | `canvases` (canvas ids) | canvas tables of those slots | graph recompile only if slot count changed |
//!
//! [`StageChange`] is the summary the engine reads to decide what else to do.
//!
//! **What runs on the stage side.** Generated geometry is cached per prop by
//! `(model, hidden_nodes, reverse)`, so a transform edit regenerates nothing; the table pass,
//! kNN, buffers and canvases are linear in the pixel count and are rebuilt from the cached
//! geometry. The patch `Arc`s are reused when the topology is unchanged. The result is therefore
//! the *same value* a full compile produces (property-tested), and the savings of the fast path
//! are downstream: [`StageChange::is_geometry_only`] tells the engine to skip the state remap,
//! keep the output plan and upload `GeometryOnly`.
//!
//! **Owner:** stage agent (M1e).

use std::sync::Arc;

use lux_model::dirty::StageDirtyDetail;

use crate::canvas_wgsl::ProjKind;
use crate::compile::{CompiledStage, StageCompiler};
use crate::doc::Stage;

/// What a stage compile changed, for the engine's downstream decisions.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StageChange {
    /// Pixel identities/count changed: graphs recompile, state remaps, output plan rebuilds.
    pub topology: bool,
    /// Positions changed (implied by `topology`).
    pub geometry: bool,
    /// Selection results changed without topology change.
    pub membership: bool,
    /// Canvas slots or parameters changed.
    pub canvases: bool,
}

impl StageChange {
    /// True for the fast path: positions only.
    #[must_use]
    pub fn is_geometry_only(&self) -> bool {
        self.geometry && !self.topology && !self.membership && !self.canvases
    }

    /// True if nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !(self.geometry || self.topology || self.membership || self.canvases)
    }
}

/// Inputs of an incremental compile.
#[derive(Clone, Debug)]
pub struct StageCompileCx<'a> {
    /// The document stage.
    pub stage: &'a Stage,
    /// Accumulated dirt since the last compile.
    pub detail: &'a StageDirtyDetail,
}

/// Slot layout that shapes generated WGSL: `(id, kind)` per slot.
fn slot_shape(c: &CompiledStage) -> Vec<(lux_core::id::CanvasId, ProjKind)> {
    c.canvases
        .slots
        .iter()
        .map(|s| (s.id, s.sampling.params.kind()))
        .collect()
}

impl StageCompiler {
    /// Incremental compile: uses `cx.detail` to skip work (table above). With an empty detail
    /// and a previous result, the previous result is returned unchanged. The result is
    /// bit-identical to a full compile of the same stage (property-tested).
    ///
    /// The returned [`StageChange`] is measured, not guessed: `topology` = the topology
    /// version changed; `geometry` = the geometry version changed; `membership` = the detail
    /// reported membership dirt; `canvases` = the detail named canvases or the slot layout
    /// (ids and projection kinds, i.e. the generated WGSL) changed. Canvas uniform/uv changes
    /// caused by geometry edits ride on the geometry fast path.
    pub fn compile_incremental(
        &mut self,
        cx: &StageCompileCx<'_>,
    ) -> (Arc<CompiledStage>, StageChange) {
        let prev = self.previous().cloned();
        if let Some(p) = &prev
            && cx.detail.is_empty()
        {
            return (p.clone(), StageChange::default());
        }
        let next = self.compile(cx.stage);
        let change = match &prev {
            None => StageChange {
                topology: true,
                geometry: true,
                membership: true,
                canvases: true,
            },
            Some(p) => {
                let topology = p.table().topo_version != next.table().topo_version;
                StageChange {
                    topology,
                    geometry: topology || p.table().geom_version != next.table().geom_version,
                    membership: cx.detail.membership,
                    canvases: !cx.detail.canvases.is_empty() || slot_shape(p) != slot_shape(&next),
                }
            }
        };
        (next, change)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use proptest::prelude::*;

    use super::*;
    use crate::doc::{EmitterId, Prop};
    use crate::test_util::{line, matrix, pid, stage};

    fn base() -> Stage {
        stage(vec![
            line(1, "A", 6, 2, &["x"]),
            matrix(2, "M", 3, 4, 1),
            line(3, "B", 4, 1, &[]),
        ])
    }

    #[derive(Clone, Debug)]
    enum Edit {
        Move(u128, i8),
        Nodes(u128, u32),
        Reverse(u128),
        Disable(u128, bool),
        Reorder,
        Retag(u128),
    }

    fn arb_edit() -> impl Strategy<Value = Edit> {
        prop_oneof![
            (1u128..4, -3i8..3).prop_map(|(p, d)| Edit::Move(p, d)),
            (prop_oneof![Just(1u128), Just(3)], 1u32..9).prop_map(|(p, n)| Edit::Nodes(p, n)),
            (1u128..4).prop_map(Edit::Reverse),
            (1u128..4, any::<bool>()).prop_map(|(p, b)| Edit::Disable(p, b)),
            Just(Edit::Reorder),
            (1u128..4).prop_map(Edit::Retag),
        ]
    }

    fn prop_mut(s: &mut Stage, p: u128) -> &mut Prop {
        s.props.get_mut(&pid(p)).unwrap()
    }

    /// Applies an edit and returns its honest dirt.
    fn apply(s: &mut Stage, e: &Edit) -> StageDirtyDetail {
        let mut d = StageDirtyDetail::default();
        match e {
            Edit::Move(p, dx) => {
                prop_mut(s, *p).transform.translation[0] += f32::from(*dx) * 0.5;
                d.geometry.insert(EmitterId::Prop(pid(*p)));
            }
            Edit::Nodes(p, n) => {
                if let crate::doc::PropModel::Line(l) = &mut prop_mut(s, *p).model {
                    l.nodes = *n;
                    l.strings = 1;
                }
                d.topology = true;
            }
            Edit::Reverse(p) => {
                let pr = prop_mut(s, *p);
                pr.reverse = !pr.reverse;
                d.topology = true;
            }
            Edit::Disable(p, b) => {
                prop_mut(s, *p).enabled = !*b;
                d.topology = true;
            }
            Edit::Reorder => {
                if let Some(first) = s.emitter_order.pop_front() {
                    s.emitter_order.push_back(first);
                }
                d.topology = true;
            }
            Edit::Retag(p) => {
                prop_mut(s, *p).tags.push(crate::doc::Tag("y".into()));
                d.membership = true;
            }
        }
        d
    }

    fn same(a: &CompiledStage, b: &CompiledStage) -> Result<(), TestCaseError> {
        let (ta, tb) = (a.table(), b.table());
        prop_assert_eq!(ta.topo_version, tb.topo_version);
        prop_assert_eq!(ta.geom_version, tb.geom_version);
        prop_assert_eq!(&ta.pos[..], &tb.pos[..]);
        prop_assert_eq!(&ta.topo[..], &tb.topo[..]);
        prop_assert_eq!(&ta.native_xy, &tb.native_xy);
        prop_assert_eq!(&a.knn.idx, &b.knn.idx);
        prop_assert_eq!(&a.canvases, &b.canvases);
        prop_assert_eq!(&a.buffers.by_target, &b.buffers.by_target);
        prop_assert_eq!(&a.patch.controllers.len(), &b.patch.controllers.len());
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Incremental compiles through random edit sequences equal fresh full compiles, and
        /// the reported change matches the versions.
        #[test]
        fn incremental_equals_full(edits in prop::collection::vec(arb_edit(), 1..8)) {
            let mut s = base();
            let mut inc = StageCompiler::new();
            let all = StageDirtyDetail { topology: true, ..StageDirtyDetail::default() };
            let (mut last, first) = inc.compile_incremental(&StageCompileCx { stage: &s, detail: &all });
            prop_assert!(first.topology);
            for e in &edits {
                let d = apply(&mut s, e);
                let (next, change) = inc.compile_incremental(&StageCompileCx { stage: &s, detail: &d });
                let full = StageCompiler::new().compile(&s);
                same(&next, &full)?;
                prop_assert_eq!(change.topology, last.table().topo_version != next.table().topo_version);
                if matches!(e, Edit::Move(..)) {
                    prop_assert!(change.is_geometry_only() || change.is_empty() || !change.topology);
                    prop_assert!(next.remap.is_none());
                }
                last = next;
            }
        }
    }

    #[test]
    fn geometry_fast_path() {
        let mut s = base();
        let mut c = StageCompiler::new();
        let all = StageDirtyDetail {
            topology: true,
            ..StageDirtyDetail::default()
        };
        let (a, _) = c.compile_incremental(&StageCompileCx {
            stage: &s,
            detail: &all,
        });
        s.props.get_mut(&pid(2)).unwrap().transform.translation[2] = 3.0;
        let mut d = StageDirtyDetail::default();
        d.geometry.insert(EmitterId::Prop(pid(2)));
        let (b, change) = c.compile_incremental(&StageCompileCx {
            stage: &s,
            detail: &d,
        });
        assert!(change.is_geometry_only(), "{change:?}");
        assert_eq!(a.table().topo_version, b.table().topo_version);
        assert_ne!(a.table().geom_version, b.table().geom_version);
        assert!(b.remap.is_none());
        assert!(Arc::ptr_eq(&a.patch, &b.patch));
        // Nothing dirty: the previous result itself.
        let (c2, none) = c.compile_incremental(&StageCompileCx {
            stage: &s,
            detail: &StageDirtyDetail::default(),
        });
        assert!(Arc::ptr_eq(&b, &c2) && none.is_empty());
    }
}
