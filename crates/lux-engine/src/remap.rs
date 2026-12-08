//! Swap-time per-pixel state remap (03 §9.4, errata E14; M1a VERIFICATION 01-24
//! `PixelRemapJob`).
//!
//! Flow on a topology change:
//!
//! 1. Compiler: `lux_stage::StageCompiler` publishes `CompiledStage.remap` (`from` = previous
//!    topology version). `ShowCompiler` checks `from` against the *live* table and rebuilds
//!    with `lux_stage::build_remap` when a discarded compile intervened.
//! 2. Compiler: per-pixel state keys are pixel-count independent (the `lux-graph` signature
//!    change flagged to M1d), so a topology change still *matches* the old `SLOT_PIXELS`
//!    state. Instead of carrying such a match (the buffer length changed), the compiler
//!    allocates a fresh `StateObj::CpuBuf` of the new length filled with the state's initial
//!    value and records a [`PixelRemapJob`] `(old index, new index, elems)`.
//! 3. Render, at swap, after `StateStore::install`: for every job, [`run_jobs`] gathers rows
//!    from the leftover old buffer into the fresh buffer through `new_to_old`. No allocation;
//!    the old buffers travel back in the retired package to the Graveyard.
//!
//! Geometry-only edits never produce a remap (identities unchanged) and never rebuild the
//! output plan.
//!
//! While the `lux-graph` per-pixel signature still mixes in the pixel count (flagged to M1d),
//! a count-changing edit gives the per-pixel state a *new* key; [`plan_pixel_remap`] then
//! pairs it with the previous epoch's state of the same `(instance, node, slot)` so the rows
//! still follow their pixels. A count-preserving edit (emitter reorder) carries the state by
//! key; the carry is converted into a fresh buffer plus a job, because carried rows would sit
//! at the wrong indices.
//!
//! **Owner:** stage agent (M1e).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use lux_graph::state::{PlannedStates, SLOT_PIXELS, StateInit, StateKey, StateObj};
use lux_render::StateStore;
use lux_stage::{PixelRemap, PixelTable, build_remap, gather_rows};

/// One per-pixel state buffer to remap.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PixelRemapJob {
    /// Index in the previous epoch's state store (after install: in the leftovers).
    pub old: u32,
    /// Index in the new store.
    pub new: u32,
    /// `f32` elements per pixel.
    pub elems: u32,
    /// Expected length (floats) of the old buffer: `old pixel count × elems`. A buffer of any
    /// other length (the node changed its layout) is not gathered.
    pub old_len: u32,
}

/// Remap payload of a `ShowSwap`.
#[derive(Clone, Debug)]
pub struct PixelRemapSwap {
    /// Pixel mapping.
    pub remap: Arc<PixelRemap>,
    /// Jobs.
    pub jobs: Box<[PixelRemapJob]>,
}

/// Compile side: turns the per-pixel states of a topology change into remap jobs. Mutates
/// `planned` (carried per-pixel states become fresh buffers) and returns `None` when the
/// topology did not change, the remap is the identity or no per-pixel state exists.
///
/// `published` is `CompiledStage.remap`; it is used when its `from`/`to` match the tables,
/// otherwise (a discarded compile intervened) the remap is rebuilt from the tables.
#[must_use]
pub fn plan_pixel_remap(
    prev_table: Option<&PixelTable>,
    new_table: &PixelTable,
    published: Option<&Arc<PixelRemap>>,
    prev_keys: &[StateKey],
    entries: &[(StateKey, StateInit)],
    planned: &mut PlannedStates,
) -> Option<PixelRemapSwap> {
    let prev = prev_table?;
    if prev.topo_version == new_table.topo_version {
        return None;
    }
    let remap = match published {
        Some(r) if r.from == prev.topo_version && r.to == new_table.topo_version => Arc::clone(r),
        _ => Arc::new(build_remap(prev, new_table)),
    };
    if remap.is_identity(prev.len) || new_table.len == 0 {
        return None;
    }
    let carried_old: HashMap<u32, u32> = planned.plan.carry.iter().map(|&(o, n)| (n, o)).collect();
    // A per-pixel state whose signature changed (02 §8.5) also has a migration entry, which
    // would copy the overlapping prefix (identity pixel remap). The remap job replaces it: rows
    // follow their pixels and rows without a source keep the initial value.
    let migrated_old: HashMap<u32, u32> =
        planned.plan.migrate.iter().map(|&(o, n)| (n, o)).collect();
    let mut used_old: HashSet<u32> = planned
        .plan
        .carry
        .iter()
        .chain(planned.plan.migrate.iter())
        .map(|&(o, _)| o)
        .collect();
    let mut by_slot: HashMap<(u64, u128, u16), u32> = HashMap::new();
    for (i, k) in prev_keys.iter().enumerate() {
        if k.slot == SLOT_PIXELS
            && let Ok(i) = u32::try_from(i)
        {
            by_slot
                .entry((k.instance.0, k.node.to_u128(), k.slot))
                .or_insert(i);
        }
    }
    let mut jobs = Vec::new();
    let mut uncarry: HashSet<u32> = HashSet::new();
    for (i, (key, init)) in entries.iter().enumerate() {
        let (StateInit::PixelBuf { len }, Ok(ni)) = (init, u32::try_from(i)) else {
            continue;
        };
        if key.slot != SLOT_PIXELS || *len % new_table.len != 0 {
            continue;
        }
        let elems = *len / new_table.len;
        let old = match carried_old.get(&ni) {
            Some(&o) => {
                uncarry.insert(ni);
                o
            }
            None => match migrated_old.get(&ni) {
                Some(&o) => o,
                None => match by_slot.get(&(key.instance.0, key.node.to_u128(), key.slot)) {
                    Some(&o) if used_old.insert(o) => o,
                    _ => continue,
                },
            },
        };
        jobs.push(PixelRemapJob {
            old,
            new: ni,
            elems,
            old_len: prev.len.saturating_mul(elems),
        });
    }
    if !uncarry.is_empty() {
        let plan = &mut planned.plan;
        plan.carry = plan
            .carry
            .iter()
            .copied()
            .filter(|(_, n)| !uncarry.contains(n))
            .collect();
        let mut reset: Vec<u32> = plan
            .reset
            .iter()
            .copied()
            .chain(uncarry.iter().copied())
            .collect();
        reset.sort_unstable();
        plan.reset = reset.into_boxed_slice();
        for &n in &uncarry {
            if let (Some(slot), Some((_, init))) = (
                planned.new_states.get_mut(n as usize),
                entries.get(n as usize),
            ) {
                *slot = Some(init.build());
            }
        }
    }
    if jobs.is_empty() {
        return None;
    }
    let remapped: HashSet<u32> = jobs.iter().map(|j| j.new).collect();
    if planned
        .plan
        .migrate
        .iter()
        .any(|(_, n)| remapped.contains(n))
    {
        planned.plan.migrate = planned
            .plan
            .migrate
            .iter()
            .copied()
            .filter(|(_, n)| !remapped.contains(n))
            .collect();
    }
    Some(PixelRemapSwap {
        remap,
        jobs: jobs.into_boxed_slice(),
    })
}

/// Runs every job (Render thread, right after `StateStore::install`): `leftovers` are the
/// previous store's objects as returned by `install`, `live` the installed store. Jobs whose
/// objects are missing, not CPU buffers or of an unexpected length are skipped.
/// Real-time safe: no allocation, no locks.
pub fn run_jobs(swap: &PixelRemapSwap, leftovers: &[Option<StateObj>], live: &mut StateStore) {
    for job in &swap.jobs {
        let Some(Some(StateObj::CpuBuf(old))) = leftovers.get(job.old as usize) else {
            continue;
        };
        if old.len() != job.old_len as usize {
            continue;
        }
        let Some(StateObj::CpuBuf(new)) = live.get_mut(job.new) else {
            continue;
        };
        gather_rows(&swap.remap, old, new, job.elems as usize);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_core::id::Id;
    use lux_graph::instance::GraphInstanceId;
    use lux_graph::state::StatePlan;

    use super::*;

    fn key(node: u128, signature: u64) -> StateKey {
        StateKey {
            instance: GraphInstanceId(7),
            node: Id::from_u128(node),
            slot: SLOT_PIXELS,
            signature,
        }
    }

    #[test]
    fn jobs_gather_rows_into_the_new_buffer() {
        let remap = Arc::new(PixelRemap {
            from: 1,
            to: 2,
            new_to_old: vec![1, lux_stage::NO_SOURCE].into_boxed_slice(),
            kept: 1,
        });
        let swap = PixelRemapSwap {
            remap,
            jobs: vec![PixelRemapJob {
                old: 0,
                new: 0,
                elems: 1,
                old_len: 2,
            }]
            .into_boxed_slice(),
        };
        let leftovers = vec![Some(StateObj::CpuBuf(vec![5.0, 7.0].into_boxed_slice()))];
        let mut live = StateStore::new();
        let plan = StatePlan {
            keys: vec![key(1, 1)].into_boxed_slice(),
            carry: Box::default(),
            reset: vec![0].into_boxed_slice(),
            migrate: Box::default(),
        };
        let _ = live.install(
            &plan,
            vec![Some(StateObj::CpuBuf(vec![0.0, 0.0].into_boxed_slice()))].into_boxed_slice(),
        );
        run_jobs(&swap, &leftovers, &mut live);
        let Some(StateObj::CpuBuf(b)) = live.get_mut(0) else {
            unreachable!()
        };
        assert_eq!(b.as_ref(), &[7.0, 0.0]);
        // A buffer of the wrong length is left alone.
        let mut wrong = swap.clone();
        wrong.jobs = vec![PixelRemapJob {
            old: 0,
            new: 0,
            elems: 1,
            old_len: 3,
        }]
        .into_boxed_slice();
        let leftovers = vec![Some(StateObj::CpuBuf(vec![9.0, 9.0].into_boxed_slice()))];
        run_jobs(&wrong, &leftovers, &mut live);
        let Some(StateObj::CpuBuf(b)) = live.get_mut(0) else {
            unreachable!()
        };
        assert_eq!(b.as_ref(), &[7.0, 0.0]);
    }
}
