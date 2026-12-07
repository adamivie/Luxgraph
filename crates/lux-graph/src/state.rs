//! Node state keys and plans (01 §7.6 normative transport, 02 §8.5; errata E2).
//!
//! A node declares its state with a [`StateDesc`]. The compiler expands it into at most two
//! keyed state objects per node: slot [`SLOT_CUSTOM`] (a node-defined [`NodeState`], e.g. phase
//! accumulators) and slot [`SLOT_PIXELS`] (a per-pixel `f32` buffer). The show compiler merges
//! every instance's keys into the show-wide [`StatePlan`] with [`plan_states`]: keys present in
//! the previous epoch are **kept** (carried by index), new keys get a **fresh** pre-built object.
//!
//! **Migration (02 §8.5).** A key whose identity (instance, node, slot) survived with a new
//! signature gets a fresh object *and* a [`StatePlan::migrate`] entry: at swap time Render calls
//! [`migrate_state`] (allocation-free) to move what it can from the old object into the fresh
//! one — the overlapping prefix of a per-pixel buffer (identity pixel remap), or the node's
//! [`NodeState::migrate_into`] for node-defined state. **Fresh-state panic recovery
//! (02 §8.6).** [`plan_states_with`] takes keys the engine wants rebuilt (a node panicked, its
//! state may be corrupt): they are neither carried nor migrated.

use std::any::Any;
use std::collections::HashMap;

use lux_core::id::NodeId;

use crate::instance::GraphInstanceId;

/// State slot of a node-defined [`NodeState`].
pub const SLOT_CUSTOM: u16 = 0;
/// State slot of a node's per-pixel buffer.
pub const SLOT_PIXELS: u16 = 1;

/// Stable identity of a piece of node state across compiles.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StateKey {
    /// `hash(GraphOwner)`.
    pub instance: GraphInstanceId,
    /// Node (derived id for converter nodes).
    pub node: NodeId,
    /// Node-declared state slot.
    pub slot: u16,
    /// 02 `StateDesc::fingerprint` (type id, version, layout, capacity, …).
    pub signature: u64,
}

/// Mutable per-node state object (CPU). Must have no blocking `Drop`.
pub trait NodeState: Any + Send {
    /// Resets to the initial state (clip launch with `reset_on_launch`, panic).
    fn reset(&mut self);
    /// Downcast support.
    fn as_any_mut(&mut self) -> &mut dyn Any;
    /// Moves what survives a signature change from `self` (the previous epoch's object) into
    /// `fresh` (the new epoch's pre-built object, 02 §8.5 `migrate_into`). Runs on Render at
    /// swap time: must not allocate, block or drop heap memory. Returns `false` (the default)
    /// when nothing was migrated and `fresh` keeps its initial state.
    fn migrate_into(&mut self, fresh: &mut dyn NodeState) -> bool {
        let _ = fresh;
        false
    }
}

/// Migrates `old` into `fresh` (02 §8.5): per-pixel buffers copy their overlapping prefix
/// (identity pixel remap; the rest of `fresh` stays zero), node-defined states use
/// [`NodeState::migrate_into`]. Returns `true` if anything was migrated. RT-safe.
pub fn migrate_state(old: &mut StateObj, fresh: &mut StateObj) -> bool {
    match (old, fresh) {
        (StateObj::CpuBuf(a), StateObj::CpuBuf(b)) => {
            let n = a.len().min(b.len());
            b[..n].copy_from_slice(&a[..n]);
            n > 0
        }
        (StateObj::Custom(a), StateObj::Custom(b)) => a.migrate_into(b.as_mut()),
        _ => false,
    }
}

/// Concrete state object (01 §7.6). M0: CPU variants only.
#[non_exhaustive]
pub enum StateObj {
    /// Per-pixel CPU buffer.
    CpuBuf(Box<[f32]>),
    /// Node-defined state.
    Custom(Box<dyn NodeState>),
}

impl std::fmt::Debug for StateObj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CpuBuf(b) => f.debug_tuple("CpuBuf").field(&b.len()).finish(),
            Self::Custom(_) => f.write_str("Custom(..)"),
        }
    }
}

/// Show-wide state plan of one epoch (travels in `ShowSwap`, never inside `CompiledShow`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatePlan {
    /// New index → key.
    pub keys: Box<[StateKey]>,
    /// `(old index, new index)` carried objects, sorted by new index.
    pub carry: Box<[(u32, u32)]>,
    /// New indices that receive a freshly built object in `ShowSwap.new_states`.
    pub reset: Box<[u32]>,
    /// `(old index, new index)` migrations (02 §8.5): same identity, new signature. The new
    /// index is also in `reset` (its fresh object is the migration target).
    pub migrate: Box<[(u32, u32)]>,
}

/// Fresh-state constructor declared by a node.
pub type StateCtor = fn() -> Box<dyn NodeState>;

/// A node's state declaration (02 §8.5 `StateDesc`, M0 subset).
#[derive(Copy, Clone, Debug)]
pub struct StateDesc {
    /// Becomes `StateKey.signature` (the compiler mixes in the per-pixel buffer size).
    pub fingerprint: u64,
    /// CPU constructor of the custom state (slot [`SLOT_CUSTOM`]).
    pub cpu: Option<StateCtor>,
    /// Per-pixel f32 elements per pixel (slot [`SLOT_PIXELS`]; 0 = none).
    pub per_pixel_elems: u32,
    /// Reset on clip launch.
    pub reset_on_launch: bool,
}

/// How to build a fresh state object (compile side).
#[derive(Copy, Clone, Debug)]
pub enum StateInit {
    /// Node-defined state.
    Custom(StateCtor),
    /// Zeroed per-pixel buffer of `len` floats.
    PixelBuf {
        /// Length in floats.
        len: u32,
    },
}

impl StateInit {
    /// Builds the object (allocates; compile thread only).
    #[must_use]
    pub fn build(&self) -> StateObj {
        match *self {
            Self::Custom(ctor) => StateObj::Custom(ctor()),
            Self::PixelBuf { len } => StateObj::CpuBuf(vec![0.0; len as usize].into_boxed_slice()),
        }
    }
}

/// One state object declared by a program (index = program-local state index).
#[derive(Copy, Clone, Debug)]
pub struct StateDecl {
    /// Node (derived id for converters).
    pub node: NodeId,
    /// Slot ([`SLOT_CUSTOM`] or [`SLOT_PIXELS`]).
    pub slot: u16,
    /// Signature (`StateKey.signature`).
    pub signature: u64,
    /// Constructor.
    pub init: StateInit,
}

impl StateDecl {
    /// The key of this object in `instance`.
    #[must_use]
    pub const fn key(&self, instance: GraphInstanceId) -> StateKey {
        StateKey {
            instance,
            node: self.node,
            slot: self.slot,
            signature: self.signature,
        }
    }
}

/// Output of [`plan_states`].
#[derive(Debug)]
pub struct PlannedStates {
    /// The plan (keys, carry, fresh).
    pub plan: StatePlan,
    /// Fresh objects (len = `plan.keys.len()`; `None` where carried).
    pub new_states: Box<[Option<StateObj>]>,
}

/// Merges the state keys of every instance of a new epoch (in instance order, each instance's
/// declarations at consecutive indices starting at its `state_base`) against the previous
/// epoch's keys (02 §8.5 compile side): [`plan_states_with`] with nothing forced fresh.
#[must_use]
pub fn plan_states(prev: &[StateKey], new: &[(StateKey, StateInit)]) -> PlannedStates {
    plan_states_with(prev, new, |_| false)
}

/// [`plan_states`] with fresh-state recovery (02 §8.6): keys for which `forced` is true get a
/// fresh object and are neither carried nor migrated.
///
/// A key present in `prev` (same instance, node, slot **and** signature) is carried. A key whose
/// identity (instance, node, slot) is in `prev` with another signature gets a fresh object and a
/// migration from the old one. Every other key gets a fresh object. Duplicate keys in `new`
/// (two instances with the same owner — a compiler bug upstream) are each given a fresh object
/// and never carried or migrated twice.
#[must_use]
pub fn plan_states_with(
    prev: &[StateKey],
    new: &[(StateKey, StateInit)],
    forced: impl Fn(&StateKey) -> bool,
) -> PlannedStates {
    let prev_index: HashMap<StateKey, u32> = prev
        .iter()
        .enumerate()
        .filter_map(|(i, k)| Some((*k, u32::try_from(i).ok()?)))
        .collect();
    let identity = |k: &StateKey| (k.instance, k.node, k.slot);
    let mut by_identity: HashMap<_, u32> = HashMap::new();
    for (i, k) in prev.iter().enumerate() {
        if let Ok(i) = u32::try_from(i) {
            // First wins (duplicates are a compiler bug upstream).
            by_identity.entry(identity(k)).or_insert(i);
        }
    }
    let mut used = vec![false; prev.len()];
    let mut carry = Vec::new();
    let mut fresh = Vec::new();
    let mut migrate = Vec::new();
    let mut new_states = Vec::with_capacity(new.len());
    for (i, (key, init)) in new.iter().enumerate() {
        let Ok(ni) = u32::try_from(i) else { break };
        if forced(key) {
            fresh.push(ni);
            new_states.push(Some(init.build()));
            continue;
        }
        match prev_index.get(key) {
            Some(&oi) if !used[oi as usize] => {
                used[oi as usize] = true;
                carry.push((oi, ni));
                new_states.push(None);
            }
            _ => {
                if let Some(&oi) = by_identity.get(&identity(key))
                    && !used[oi as usize]
                    && prev[oi as usize].signature != key.signature
                {
                    used[oi as usize] = true;
                    migrate.push((oi, ni));
                }
                fresh.push(ni);
                new_states.push(Some(init.build()));
            }
        }
    }
    PlannedStates {
        plan: StatePlan {
            keys: new.iter().map(|(k, _)| *k).collect(),
            carry: carry.into_boxed_slice(),
            reset: fresh.into_boxed_slice(),
            migrate: migrate.into_boxed_slice(),
        },
        new_states: new_states.into_boxed_slice(),
    }
}

/// Reusable node state: an `f64` phase accumulator in turns (02 §7.6 T1–T3).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhaseState {
    /// Phase in turns, kept in `[0, 1)`.
    pub phase: f64,
}

impl PhaseState {
    /// Constructor for [`StateDesc::cpu`].
    #[must_use]
    pub fn boxed() -> Box<dyn NodeState> {
        Box::new(Self::default())
    }

    /// Advances by `rate_hz · dt` and wraps (free-running, integrated so modulated speeds
    /// never jump; T3).
    pub fn advance(&mut self, rate_hz: f64, dt: f64) -> f64 {
        let p = self.phase + rate_hz * dt;
        self.phase = if p.is_finite() { p - p.floor() } else { 0.0 };
        self.phase
    }
}

impl NodeState for PhaseState {
    fn reset(&mut self) {
        self.phase = 0.0;
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    /// The phase survives any signature change (a param layout edit must not jump an LFO).
    fn migrate_into(&mut self, fresh: &mut dyn NodeState) -> bool {
        match fresh.as_any_mut().downcast_mut::<Self>() {
            Some(f) => {
                f.phase = self.phase;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use lux_core::id::Id;

    use super::*;

    fn key(n: u128, sig: u64) -> StateKey {
        StateKey {
            instance: GraphInstanceId(1),
            node: Id::from_u128(n),
            slot: 0,
            signature: sig,
        }
    }

    #[test]
    fn keep_and_fresh() {
        let init = StateInit::PixelBuf { len: 4 };
        let a = plan_states(&[], &[(key(1, 1), init), (key(2, 1), init)]);
        assert!(a.plan.carry.is_empty());
        assert_eq!(&*a.plan.reset, &[0, 1]);
        assert!(a.new_states.iter().all(Option::is_some));
        // Same document again: all keep, no fresh (02 §20.3 idempotence).
        let b = plan_states(&a.plan.keys, &[(key(1, 1), init), (key(2, 1), init)]);
        assert_eq!(&*b.plan.carry, &[(0, 0), (1, 1)]);
        assert!(b.plan.reset.is_empty());
        assert!(b.new_states.iter().all(Option::is_none));
        // Signature change → fresh + migration; reorder → carried by identity.
        let c = plan_states(&b.plan.keys, &[(key(2, 1), init), (key(1, 2), init)]);
        assert_eq!(&*c.plan.carry, &[(1, 0)]);
        assert_eq!(&*c.plan.reset, &[1]);
        assert_eq!(&*c.plan.migrate, &[(0, 1)]);
        // Duplicates are never carried twice.
        let d = plan_states(&c.plan.keys, &[(key(2, 1), init), (key(2, 1), init)]);
        assert_eq!(d.plan.carry.len(), 1);
        assert_eq!(d.plan.reset.len(), 1);
    }

    #[test]
    fn forced_keys_are_rebuilt_fresh() {
        let init = StateInit::PixelBuf { len: 4 };
        let a = plan_states(&[], &[(key(1, 1), init), (key(2, 1), init)]);
        let b = plan_states_with(
            &a.plan.keys,
            &[(key(1, 1), init), (key(2, 2), init)],
            |k| k.node == Id::from_u128(1) || k.node == Id::from_u128(2),
        );
        assert!(b.plan.carry.is_empty());
        assert!(b.plan.migrate.is_empty(), "a forced key is not migrated");
        assert_eq!(&*b.plan.reset, &[0, 1]);
    }

    #[test]
    fn migration_moves_what_survives() {
        let mut old = StateObj::CpuBuf(vec![1.0, 2.0, 3.0].into_boxed_slice());
        let mut grown = StateObj::CpuBuf(vec![0.0; 5].into_boxed_slice());
        assert!(migrate_state(&mut old, &mut grown));
        let StateObj::CpuBuf(g) = &grown else {
            unreachable!()
        };
        assert_eq!(&**g, &[1.0, 2.0, 3.0, 0.0, 0.0]);
        let mut shrunk = StateObj::CpuBuf(vec![0.0; 2].into_boxed_slice());
        assert!(migrate_state(&mut old, &mut shrunk));
        let mut phase = StateObj::Custom(Box::new(PhaseState { phase: 0.25 }));
        let mut fresh = StateObj::Custom(PhaseState::boxed());
        assert!(migrate_state(&mut phase, &mut fresh));
        let StateObj::Custom(f) = &mut fresh else {
            unreachable!()
        };
        assert_eq!(
            f.as_any_mut().downcast_mut::<PhaseState>().map(|p| p.phase),
            Some(0.25)
        );
        // Mismatched kinds migrate nothing.
        assert!(!migrate_state(&mut old, &mut fresh));
    }

    #[test]
    fn phase_wraps() {
        let mut p = PhaseState::default();
        assert!((p.advance(2.0, 0.3) - 0.6).abs() < 1e-12);
        assert!((p.advance(2.0, 0.3) - 0.2).abs() < 1e-12);
        assert_eq!(p.advance(f64::INFINITY, 1.0), 0.0);
        p.phase = 0.5;
        NodeState::reset(&mut p);
        assert_eq!(p.phase, 0.0);
    }
}
