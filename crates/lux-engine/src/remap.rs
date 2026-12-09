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
//! **Feedback history (02 §6.7, M1c-C1 §10.3).** A feedback pair's buffer (slot
//! [`SLOT_FEEDBACK`]) is per-pixel state too and follows its pixels the same way: a surviving
//! pixel keeps its history at its new index, an added pixel starts at the initial value
//! (transparent black), a removed pixel's history is dropped. Its CPU layout is *planar*
//! ([`FEEDBACK_PLANES`] planes of `pixels` floats), so its job gathers each plane on its own
//! ([`PixelRemapJob::planes`]); the GPU half gathers its feedback frames through the same
//! table (`crate::gpu_show::GpuRemap`). A feedback buffer is never migrated by prefix copy
//! (02 §8.5 `migrate_state`), which would mix its planes: without a remap job it starts fresh
//! (02 §6.7, "reset on PixelTable size change without remap").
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

use lux_graph::feedback::{FEEDBACK_PLANES, SLOT_FEEDBACK};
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
    /// `f32` elements per pixel and plane.
    pub elems: u32,
    /// Planes of the buffer: `1` for rows of `elems` interleaved values (kernel state), more
    /// for a planar buffer of `planes` consecutive planes of `pixels × elems` floats each (a
    /// feedback buffer, [`FEEDBACK_PLANES`]). Each plane is gathered on its own.
    pub planes: u32,
    /// Expected length (floats) of the old buffer: `old pixel count × elems × planes`. A buffer
    /// of any other length (the node changed its layout) is not gathered.
    pub old_len: u32,
}

/// `(elems, planes)` of a remappable per-pixel state of `len` floats over `pixels` pixels:
/// kernel state ([`SLOT_PIXELS`]) is `len / pixels` interleaved values per pixel, a feedback
/// buffer ([`SLOT_FEEDBACK`]) is [`FEEDBACK_PLANES`] planes of one value per pixel. `None`
/// for every other state (not per-pixel, or a length that is not a whole number of rows).
#[must_use]
pub fn pixel_layout(slot: u16, len: u32, pixels: u32) -> Option<(u32, u32)> {
    if pixels == 0 || !len.is_multiple_of(pixels) {
        return None;
    }
    match slot {
        SLOT_PIXELS => Some((len / pixels, 1)),
        SLOT_FEEDBACK if len / pixels == FEEDBACK_PLANES => Some((1, FEEDBACK_PLANES)),
        _ => None,
    }
}

/// True for the slots whose state follows its pixels through a remap.
fn remappable(slot: u16) -> bool {
    slot == SLOT_PIXELS || slot == SLOT_FEEDBACK
}

/// Remap payload of a `ShowSwap`.
#[derive(Clone, Debug)]
pub struct PixelRemapSwap {
    /// Pixel mapping.
    pub remap: Arc<PixelRemap>,
    /// Jobs.
    pub jobs: Box<[PixelRemapJob]>,
}

/// Compile side: turns the per-pixel states (kernel state and feedback history) of a topology
/// change into remap jobs. Mutates `planned` (carried per-pixel states become fresh buffers,
/// and no feedback buffer keeps a prefix-copy migration) and returns `None` when the topology
/// did not change, the remap is the identity or no per-pixel state exists.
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
    let swap = plan_jobs(
        prev_table, new_table, published, prev_keys, entries, planned,
    );
    // A feedback buffer is planar: the 02 §8.5 prefix copy would smear its planes into each
    // other. Without a remap job it starts fresh (02 §6.7), like the GPU feedback frame.
    let keys = &planned.plan.keys;
    if planned.plan.migrate.iter().any(|&(_, n)| {
        keys.get(n as usize)
            .is_some_and(|k| k.slot == SLOT_FEEDBACK)
    }) {
        planned.plan.migrate = planned
            .plan
            .migrate
            .iter()
            .copied()
            .filter(|&(_, n)| {
                !keys
                    .get(n as usize)
                    .is_some_and(|k| k.slot == SLOT_FEEDBACK)
            })
            .collect();
    }
    swap
}

/// [`plan_pixel_remap`] without the feedback migration clean-up.
fn plan_jobs(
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
        if remappable(k.slot)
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
        let Some((elems, planes)) = pixel_layout(key.slot, *len, new_table.len) else {
            continue;
        };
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
            planes,
            old_len: prev.len.saturating_mul(elems).saturating_mul(planes),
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
/// objects are missing, not CPU buffers or of an unexpected length are skipped. A planar job
/// gathers each of its planes through the same table.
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
        let planes = job.planes.max(1) as usize;
        if !old.len().is_multiple_of(planes) || !new.len().is_multiple_of(planes) {
            continue;
        }
        let (old_plane, new_plane) = (old.len() / planes, new.len() / planes);
        for (o, n) in old
            .chunks_exact(old_plane.max(1))
            .zip(new.chunks_exact_mut(new_plane.max(1)))
        {
            gather_rows(&swap.remap, o, n, job.elems as usize);
        }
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
                planes: 1,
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
            planes: 1,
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

    #[test]
    fn planar_jobs_gather_each_plane() {
        // Old pixels [A, B, C] → new pixels [C, new, A]: a feedback buffer of 5 planes.
        let remap = Arc::new(PixelRemap {
            from: 1,
            to: 2,
            new_to_old: vec![2, lux_stage::NO_SOURCE, 0].into_boxed_slice(),
            kept: 2,
        });
        let swap = PixelRemapSwap {
            remap,
            jobs: vec![PixelRemapJob {
                old: 0,
                new: 0,
                elems: 1,
                planes: FEEDBACK_PLANES,
                old_len: 15,
            }]
            .into_boxed_slice(),
        };
        // Plane k of old pixel p holds 10·k + p + 1.
        let old: Vec<f32> = (0..5)
            .flat_map(|k| (0..3).map(move |p| (10 * k + p + 1) as f32))
            .collect();
        let leftovers = vec![Some(StateObj::CpuBuf(old.into_boxed_slice()))];
        let mut live = StateStore::new();
        let plan = StatePlan {
            keys: vec![key(1, 1)].into_boxed_slice(),
            carry: Box::default(),
            reset: vec![0].into_boxed_slice(),
            migrate: Box::default(),
        };
        let _ = live.install(
            &plan,
            vec![Some(StateObj::CpuBuf(vec![0.0; 15].into_boxed_slice()))].into_boxed_slice(),
        );
        run_jobs(&swap, &leftovers, &mut live);
        let Some(StateObj::CpuBuf(b)) = live.get_mut(0) else {
            unreachable!()
        };
        let want: Vec<f32> = (0..5)
            .flat_map(|k| [(10 * k + 3) as f32, 0.0, (10 * k + 1) as f32])
            .collect();
        assert_eq!(b.as_ref(), want.as_slice());
    }

    #[test]
    fn layouts_of_remappable_states() {
        assert_eq!(pixel_layout(SLOT_PIXELS, 12, 4), Some((3, 1)));
        assert_eq!(
            pixel_layout(SLOT_FEEDBACK, 20, 4),
            Some((1, FEEDBACK_PLANES))
        );
        assert_eq!(pixel_layout(SLOT_FEEDBACK, 12, 4), None);
        assert_eq!(pixel_layout(SLOT_PIXELS, 13, 4), None);
        assert_eq!(pixel_layout(lux_graph::state::SLOT_CUSTOM, 4, 4), None);
        assert_eq!(pixel_layout(SLOT_PIXELS, 0, 0), None);
    }

    /// A stage of `Line` props `(id, nodes)` in the given order.
    fn stage(props: &[(u128, u32)]) -> lux_stage::doc::Stage {
        let mut s = lux_stage::doc::Stage::default();
        for &(n, nodes) in props {
            let p: lux_stage::doc::Prop = serde_json::from_value(serde_json::json!({
                "id": lux_core::id::PropId::from_u128(n).to_string(),
                "name": format!("p{n}"),
                "model": { "type": "Line", "nodes": nodes, "length_m": 1.0 },
                "transform": { "translation": [0.0, n as f32, 0.0] }
            }))
            .unwrap();
            s.emitter_order
                .push_back(lux_stage::doc::EmitterId::Prop(p.id));
            s.props.insert(p.id, p);
        }
        s
    }

    fn feedback_key(signature: u64) -> StateKey {
        StateKey {
            instance: GraphInstanceId(7),
            node: Id::from_u128(9),
            slot: SLOT_FEEDBACK,
            signature,
        }
    }

    /// A feedback buffer follows its pixels like kernel state: carried on a reorder (same
    /// key), migrated on a count change (new signature); both become a fresh buffer and a
    /// planar job, and no prefix-copy migration survives.
    #[test]
    fn feedback_state_is_remapped_not_carried_or_migrated() {
        use lux_graph::feedback::feedback_signature;
        use lux_graph::state::plan_states;
        let mut sc = lux_stage::StageCompiler::new();
        let a = sc.compile(&stage(&[(1, 3), (2, 2)]));
        for (b_props, kept) in [(vec![(2, 2), (1, 3)], 5), (vec![(3, 4), (1, 3)], 3)] {
            let b = sc.compile(&stage(&b_props));
            let (na, nb) = (a.table().len, b.table().len);
            let prev = vec![feedback_key(feedback_signature(na))];
            let entries = vec![(
                feedback_key(feedback_signature(nb)),
                StateInit::PixelBuf {
                    len: FEEDBACK_PLANES * nb,
                },
            )];
            let mut planned = plan_states(&prev, &entries);
            if na == nb {
                assert_eq!(&*planned.plan.carry, &[(0, 0)]);
            } else {
                assert_eq!(&*planned.plan.migrate, &[(0, 0)]);
            }
            let swap = plan_pixel_remap(
                Some(a.table()),
                b.table(),
                None,
                &prev,
                &entries,
                &mut planned,
            )
            .expect("feedback remap");
            assert_eq!(
                &*swap.jobs,
                &[PixelRemapJob {
                    old: 0,
                    new: 0,
                    elems: 1,
                    planes: FEEDBACK_PLANES,
                    old_len: FEEDBACK_PLANES * na,
                }]
            );
            assert_eq!(swap.remap.kept, kept);
            assert!(planned.plan.carry.is_empty());
            assert!(planned.plan.migrate.is_empty());
            assert_eq!(&*planned.plan.reset, &[0]);
            assert!(planned.new_states[0].is_some());
        }
    }

    /// Without a remap (no previous table), a feedback buffer whose size changed starts fresh:
    /// its planar layout makes the 02 §8.5 prefix copy meaningless (02 §6.7).
    #[test]
    fn feedback_migrations_are_dropped_without_a_remap() {
        let mut sc = lux_stage::StageCompiler::new();
        let b = sc.compile(&stage(&[(1, 3)]));
        let prev = vec![feedback_key(1)];
        let entries = vec![(feedback_key(2), StateInit::PixelBuf { len: 15 })];
        let mut planned = lux_graph::state::plan_states(&prev, &entries);
        assert_eq!(&*planned.plan.migrate, &[(0, 0)]);
        assert!(plan_pixel_remap(None, b.table(), None, &prev, &entries, &mut planned).is_none());
        assert!(planned.plan.migrate.is_empty());
        assert_eq!(&*planned.plan.reset, &[0]);
    }
}
