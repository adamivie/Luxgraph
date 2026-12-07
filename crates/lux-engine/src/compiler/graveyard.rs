//! The Graveyard (01 §7.6): retired epoch parts are never last-dropped on a real-time thread.
//!
//! Render pushes the swapped-out halves of a [`ShowSwap`] back through the retired ring;
//! Control forwards them (and superseded `Arc<CompiledShow>`s) here as [`Tomb`]s, and the
//! Graveyard thread drops them. State objects of removed nodes enter the [`GracePool`]
//! (60 s, 256 MiB) so an undo within the grace period revives them (C38 `grace_pool_keys`).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::show::{CompiledShow, ShowSwap};

/// Something to drop off the hot path.
#[derive(Debug)]
#[non_exhaustive]
pub enum Tomb {
    /// A superseded show.
    Show(std::sync::Arc<CompiledShow>),
    /// A retired swap package (previous epoch's slots, runtimes, states, mixer).
    Swap(Box<ShowSwap>),
}

/// Sender handle (cheap to clone). Dropping a full / disconnected tomb falls back to dropping
/// it on the caller — callers are never real-time threads.
#[derive(Clone, Debug)]
pub struct Graveyard {
    tx: Sender<Tomb>,
}

impl Graveyard {
    /// Spawn the graveyard thread (`lux-graveyard`).
    ///
    /// # Errors
    /// Thread spawn failure.
    pub fn spawn() -> std::io::Result<(Self, std::thread::JoinHandle<()>)> {
        unimplemented!("owner: compiler agent")
    }

    /// Bury a tomb.
    pub fn bury(&self, tomb: Tomb) {
        if let Err(e) = self.tx.try_send(tomb) {
            drop(e.into_inner());
        }
    }
}

/// Key of a parked state object (02 `StateKey` hash).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GraceKey(pub u64);

/// Grace-pool limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraceConfig {
    /// Retention (default 60 s).
    pub ttl: Duration,
    /// Byte budget (default 256 MiB); oldest evicted first.
    pub max_bytes: usize,
}

impl Default for GraceConfig {
    fn default() -> Self {
        Self {
            ttl: Duration::from_secs(60),
            max_bytes: 256 << 20,
        }
    }
}

/// State objects of removed nodes kept for revival. Lives on the Graveyard thread; its key set
/// is published to the Compiler over C38 (latest-wins snapshot) and the Compiler requests
/// re-injection over the reverse channel when an undo recreates a node (01 §7.6).
#[derive(Debug)]
pub struct GracePool<S> {
    entries: VecDeque<(GraceKey, Instant, usize, S)>,
    bytes: usize,
    config: GraceConfig,
}

impl<S> GracePool<S> {
    /// Empty pool.
    #[must_use]
    pub fn new(config: GraceConfig) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            config,
        }
    }

    /// Park a state object of `bytes` size; evicts oldest entries over budget (returned for
    /// burial).
    pub fn park(&mut self, key: GraceKey, state: S, bytes: usize, now: Instant) -> Vec<S> {
        let _ = (
            key,
            state,
            bytes,
            now,
            &mut self.entries,
            self.bytes,
            &self.config,
        );
        unimplemented!("owner: compiler agent")
    }

    /// Revive a parked state (undo of a node removal).
    pub fn revive(&mut self, key: GraceKey) -> Option<S> {
        let _ = key;
        unimplemented!("owner: compiler agent")
    }

    /// Expire entries older than the TTL (returned for burial).
    pub fn expire(&mut self, now: Instant) -> Vec<S> {
        let _ = now;
        unimplemented!("owner: compiler agent")
    }

    /// Bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
