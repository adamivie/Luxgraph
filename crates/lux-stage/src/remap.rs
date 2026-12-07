//! Per-pixel state remap across topology changes (03 §9.4, errata E14; M1e exit criterion
//! "topology edits remap per-pixel state via PixelRemap").
//!
//! **Identity rule.** A pixel is the same pixel across two tables iff it has the same
//! `(EmitterId, wire node)`: the emitter's *stable id* (not its table index) and the node's
//! position on the wire (before hidden-node removal, after `reverse`). Consequences:
//!
//! * reordering emitters (`emitter_order`) moves rows but keeps every pixel's state;
//! * changing `hidden_nodes` drops the hidden pixels' state and keeps the others;
//! * adding nodes at the end of a string keeps the old nodes, the new ones start fresh;
//! * changing a model's node count or wiring keeps state for every wire index that survives
//!   (the user asked for "same node number" semantics, like xLights);
//! * a removed emitter's pixels vanish; an added emitter's pixels start fresh ([`NO_SOURCE`]).
//!
//! The remap is built on the Compiler thread ([`build_remap`]) and applied on Render at swap
//! ([`gather_rows`]) into a buffer the compiler pre-allocated, so Render never allocates.
//! Geometry-only edits never build a remap: positions change, identities do not.

use std::collections::HashMap;

use crate::doc::EmitterId;
use crate::pixel_table::{PixelTable, TopologyVersion};

/// Marker in [`PixelRemap::new_to_old`]: the new pixel has no predecessor (fresh state).
pub const NO_SOURCE: u32 = u32::MAX;

/// Mapping from a new table's pixels to an old table's pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PixelRemap {
    /// Topology version of the source table.
    pub from: TopologyVersion,
    /// Topology version of the target table.
    pub to: TopologyVersion,
    /// For every new pixel (length = new `len`), the old pixel index or [`NO_SOURCE`].
    pub new_to_old: Box<[u32]>,
    /// New pixels that kept a predecessor.
    pub kept: u32,
}

impl PixelRemap {
    /// True if every new pixel maps to the same old index and the lengths agree (a no-op
    /// remap; the engine skips the gather).
    #[must_use]
    pub fn is_identity(&self, old_len: u32) -> bool {
        self.new_to_old.len() == old_len as usize
            && self
                .new_to_old
                .iter()
                .enumerate()
                .all(|(i, &o)| o as usize == i)
    }
}

/// Builds the remap from `old` to `new` by `(EmitterId, wire)` identity. Compiler thread only
/// (allocates). `O(old.len + new.len)`.
#[must_use]
pub fn build_remap(old: &PixelTable, new: &PixelTable) -> PixelRemap {
    let mut by_identity: HashMap<(EmitterId, u32), u32> = HashMap::with_capacity(old.len as usize);
    for (i, id) in old.identity.iter().enumerate().take(old.len as usize) {
        if let Some(e) = old.emitter_ids.get(id.emitter as usize) {
            // Indices are < len ≤ u32::MAX by construction.
            #[allow(clippy::cast_possible_truncation)]
            by_identity.insert((*e, id.wire), i as u32);
        }
    }
    let mut kept = 0u32;
    let new_to_old: Box<[u32]> = new
        .identity
        .iter()
        .take(new.len as usize)
        .map(|id| {
            let src = new
                .emitter_ids
                .get(id.emitter as usize)
                .and_then(|e| by_identity.get(&(*e, id.wire)).copied())
                .unwrap_or(NO_SOURCE);
            if src != NO_SOURCE {
                kept += 1;
            }
            src
        })
        .collect();
    PixelRemap {
        from: old.topo_version,
        to: new.topo_version,
        new_to_old,
        kept,
    }
}

/// Gathers per-pixel rows of `elems` values from `old` into `new` through `remap`. Rows with
/// no source are left untouched (the caller pre-fills them with the state's initial value).
/// Rows whose source lies outside `old` are skipped too (defensive: a stale buffer).
///
/// Real-time safe: no allocation, no locks; `O(new rows × elems)`.
pub fn gather_rows<T: Copy>(remap: &PixelRemap, old: &[T], new: &mut [T], elems: usize) {
    if elems == 0 {
        return;
    }
    // `as_chunks_mut` needs a const chunk size; per-pixel element counts are runtime values.
    for (row, &src) in new.chunks_exact_mut(elems).zip(remap.new_to_old.iter()) {
        if src == NO_SOURCE {
            continue;
        }
        let start = src as usize * elems;
        if let Some(from) = old.get(start..start + elems) {
            row.copy_from_slice(from);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use proptest::prelude::*;

    use super::*;
    use crate::compile::StageCompiler;
    use crate::doc::{NodeRangeSet, Stage};
    use crate::test_util::{line, stage};

    fn table(stage: &Stage) -> std::sync::Arc<crate::compile::CompiledStage> {
        StageCompiler::default().compile(stage)
    }

    #[test]
    fn reorder_keeps_every_pixel() {
        let a = line(1, "A", 10, 1, &[]);
        let b = line(2, "B", 5, 1, &[]);
        let s1 = stage(vec![a.clone(), b.clone()]);
        let mut s2 = s1.clone();
        s2.emitter_order = s1.emitter_order.iter().rev().copied().collect();
        let (t1, t2) = (table(&s1), table(&s2));
        let r = build_remap(&t1.rt.table, &t2.rt.table);
        assert_eq!(r.kept, 15);
        assert!(r.new_to_old.iter().all(|&o| o != NO_SOURCE));
    }

    #[test]
    fn hidden_nodes_drop_only_hidden_state() {
        let a = line(1, "A", 10, 1, &[]);
        let s1 = stage(vec![a.clone()]);
        let mut s2 = s1.clone();
        if let Some(p) = s2.props.get_mut(&a.id) {
            p.hidden_nodes = NodeRangeSet(smallvec::smallvec![2..4]);
        }
        let (t1, t2) = (table(&s1), table(&s2));
        let r = build_remap(&t1.rt.table, &t2.rt.table);
        assert_eq!(r.new_to_old.as_ref(), &[0, 1, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn gather_moves_rows_and_leaves_fresh_rows() {
        let r = PixelRemap {
            from: 1,
            to: 2,
            new_to_old: vec![2, NO_SOURCE, 0].into_boxed_slice(),
            kept: 2,
        };
        let old = [1.0f32, 1.5, 2.0, 2.5, 3.0, 3.5];
        let mut new = [0.0f32; 6];
        gather_rows(&r, &old, &mut new, 2);
        assert_eq!(new, [3.0, 3.5, 0.0, 0.0, 1.0, 1.5]);
    }

    proptest! {
        /// Growing a line keeps the prefix and starts the tail fresh, for any sizes.
        #[test]
        fn grow_keeps_prefix(n in 1u32..200, extra in 0u32..50) {
            let a = line(1, "A", n, 1, &[]);
            let s1 = stage(vec![a.clone()]);
            let mut s2 = s1.clone();
            s2.props.insert(a.id, line(1, "A", n + extra, 1, &[]));
            let (t1, t2) = (table(&s1), table(&s2));
            let r = build_remap(&t1.rt.table, &t2.rt.table);
            prop_assert_eq!(r.kept, n);
            for (i, &o) in r.new_to_old.iter().enumerate() {
                if (i as u32) < n { prop_assert_eq!(o, i as u32); } else { prop_assert_eq!(o, NO_SOURCE); }
            }
        }
    }
}
