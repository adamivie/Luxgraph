//! Render's node state store: the indexed array of 01 §7.6 (errata E2), never a hash map.

use lux_graph::{StateObj, StatePlan};

/// `Box<[Option<StateObj>]>`, index = position in the epoch's `StatePlan.keys`.
#[derive(Debug, Default)]
pub struct StateStore {
    objs: Box<[Option<StateObj>]>,
}

impl StateStore {
    /// Empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.objs.len()
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.objs.is_empty()
    }

    /// State object by index.
    pub fn get_mut(&mut self, idx: u32) -> Option<&mut StateObj> {
        self.objs.get_mut(idx as usize).and_then(Option::as_mut)
    }

    /// Two distinct state objects at once (a CPU node's custom state and its per-pixel
    /// buffer). `None` for an absent index, an empty slot, or `a == b` (the second). RT-safe.
    pub fn pair_mut(
        &mut self,
        a: Option<u32>,
        b: Option<u32>,
    ) -> (Option<&mut StateObj>, Option<&mut StateObj>) {
        match (a, b) {
            (Some(a), Some(b)) if a != b => {
                let (a, b) = (a as usize, b as usize);
                let (lo, hi, swap) = if a < b { (a, b, false) } else { (b, a, true) };
                if hi >= self.objs.len() {
                    let one = self.objs.get_mut(lo).and_then(Option::as_mut);
                    return if swap { (None, one) } else { (one, None) };
                }
                let (left, right) = self.objs.split_at_mut(hi);
                let (x, y) = (left[lo].as_mut(), right[0].as_mut());
                if swap { (y, x) } else { (x, y) }
            }
            (Some(a), _) => (self.get_mut(a), None),
            (None, Some(b)) => (None, self.get_mut(b)),
            (None, None) => (None, None),
        }
    }

    /// Installs a new epoch at swap time (tick step 0, Render thread): moves carried objects
    /// from the old store into `new_states` per `plan.carry`, runs migrations, and returns the
    /// old store's remainder for retirement off the RT thread (Graveyard / Control in M0).
    /// Allocation-free: `new_states` was pre-sized by the Compiler.
    ///
    /// Carry pairs whose indices are out of range are ignored (the slot keeps whatever
    /// `new_states` holds there). Migrations (`plan.migrate`, 02 §8.5) then move what survives
    /// a signature change from the old object into the fresh one with
    /// [`migrate_state`](lux_graph::state::migrate_state); the old object stays in the returned
    /// array for retirement.
    pub fn install(
        &mut self,
        plan: &StatePlan,
        mut new_states: Box<[Option<StateObj>]>,
    ) -> Box<[Option<StateObj>]> {
        for &(old, new) in &plan.carry {
            let Some(obj) = self.objs.get_mut(old as usize).and_then(Option::take) else {
                continue;
            };
            match new_states.get_mut(new as usize) {
                // Never drop on the RT thread: a pre-built object displaced by a carry goes
                // back into the old array for retirement.
                Some(slot) => {
                    if let Some(prev) = slot.replace(obj)
                        && let Some(back) = self.objs.get_mut(old as usize)
                    {
                        *back = Some(prev);
                    }
                }
                None => {
                    if let Some(back) = self.objs.get_mut(old as usize) {
                        *back = Some(obj);
                    }
                }
            }
        }
        for &(old, new) in &plan.migrate {
            if let (Some(Some(o)), Some(Some(f))) = (
                self.objs.get_mut(old as usize),
                new_states.get_mut(new as usize),
            ) {
                lux_graph::state::migrate_state(o, f);
            }
        }
        std::mem::swap(&mut self.objs, &mut new_states);
        new_states
    }

    /// Resets every object whose index is in `indices` (clip launch with
    /// `reset_on_launch`): node-defined states via [`NodeState::reset`](lux_graph::NodeState),
    /// per-pixel buffers by zeroing. RT-safe.
    pub fn reset(&mut self, indices: impl IntoIterator<Item = u32>) {
        for i in indices {
            match self.get_mut(i) {
                Some(StateObj::CpuBuf(b)) => b.fill(0.0),
                Some(StateObj::Custom(c)) => c.reset(),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod migrate_tests {
    use lux_core::id::Id;
    use lux_graph::instance::GraphInstanceId;
    use lux_graph::state::{StateInit, StateKey, plan_states};

    use super::*;

    #[test]
    fn a_resized_buffer_keeps_its_prefix() {
        let key = |sig| StateKey {
            instance: GraphInstanceId(1),
            node: Id::from_u128(1),
            slot: 1,
            signature: sig,
        };
        let a = plan_states(&[], &[(key(1), StateInit::PixelBuf { len: 3 })]);
        let mut store = StateStore::new();
        let _ = store.install(&a.plan, a.new_states);
        if let Some(StateObj::CpuBuf(b)) = store.get_mut(0) {
            b.copy_from_slice(&[1.0, 2.0, 3.0]);
        }
        let b = plan_states(&a.plan.keys, &[(key(2), StateInit::PixelBuf { len: 4 })]);
        assert_eq!(&*b.plan.migrate, &[(0, 0)]);
        let retired = store.install(&b.plan, b.new_states);
        assert!(
            retired[0].is_some(),
            "the old object is retired, not dropped"
        );
        let Some(StateObj::CpuBuf(buf)) = store.get_mut(0) else {
            panic!("migrated buffer")
        };
        assert_eq!(&**buf, &[1.0, 2.0, 3.0, 0.0]);
    }
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;
    use lux_graph::instance::GraphInstanceId;
    use lux_graph::state::{StateInit, StateKey, plan_states};

    use super::*;

    fn key(n: u128, sig: u64) -> StateKey {
        StateKey {
            instance: GraphInstanceId(7),
            node: Id::from_u128(n),
            slot: 1,
            signature: sig,
        }
    }

    fn buf(store: &mut StateStore, i: u32) -> &mut [f32] {
        match store.get_mut(i) {
            Some(StateObj::CpuBuf(b)) => b,
            other => panic!("expected a buffer, got {other:?}"),
        }
    }

    #[test]
    fn pair_mut_returns_two_distinct_objects() {
        let init = StateInit::PixelBuf { len: 2 };
        let mut store = StateStore::new();
        let a = plan_states(&[], &[(key(1, 1), init), (key(2, 1), init)]);
        let _ = store.install(&a.plan, a.new_states);
        for (x, y) in [(0, 1), (1, 0)] {
            let (p, q) = store.pair_mut(Some(x), Some(y));
            let (Some(StateObj::CpuBuf(p)), Some(StateObj::CpuBuf(q))) = (p, q) else {
                panic!("two buffers");
            };
            p[0] = x as f32 + 10.0;
            q[0] = y as f32 + 10.0;
        }
        assert_eq!(buf(&mut store, 0)[0], 10.0);
        assert_eq!(buf(&mut store, 1)[0], 11.0);
        let (p, q) = store.pair_mut(Some(0), Some(7));
        assert!(p.is_some() && q.is_none());
        let (p, q) = store.pair_mut(Some(7), Some(1));
        assert!(p.is_none() && q.is_some());
        let (p, q) = store.pair_mut(None, Some(1));
        assert!(p.is_none() && q.is_some());
        let (p, q) = store.pair_mut(Some(1), Some(1));
        assert!(p.is_some() && q.is_none());
    }

    #[test]
    fn install_keeps_carried_and_builds_fresh() {
        let init = StateInit::PixelBuf { len: 3 };
        let mut store = StateStore::new();
        let a = plan_states(&[], &[(key(1, 1), init), (key(2, 1), init)]);
        let old = store.install(&a.plan, a.new_states);
        assert!(old.is_empty());
        buf(&mut store, 0)[0] = 5.0;
        buf(&mut store, 1)[0] = 6.0;

        // Epoch 2: node 2 kept (moves to index 0), node 1 dropped, node 3 fresh, node 2's
        // signature unchanged.
        let b = plan_states(&a.plan.keys, &[(key(2, 1), init), (key(3, 1), init)]);
        let retired = store.install(&b.plan, b.new_states);
        assert_eq!(store.len(), 2);
        assert_eq!(buf(&mut store, 0)[0], 6.0, "kept");
        assert_eq!(buf(&mut store, 1)[0], 0.0, "fresh");
        // The dropped object is handed back for off-RT retirement.
        assert_eq!(retired.iter().filter(|o| o.is_some()).count(), 1);

        // Signature change = fresh object with the old contents migrated (02 §8.5).
        let c = plan_states(&b.plan.keys, &[(key(2, 2), init)]);
        store.install(&c.plan, c.new_states);
        assert_eq!(buf(&mut store, 0)[0], 6.0);

        store.reset([0]);
        assert_eq!(buf(&mut store, 0)[0], 0.0);
    }
}
