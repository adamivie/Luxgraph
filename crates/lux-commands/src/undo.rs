//! Global linear undo history with origin-scoped undo and coalescing (01 §6.5, §6.6).

use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

use lux_core::DocRev;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::command::Command;
use crate::envelope::{AnyId, ClientId, GroupRef, Origin, UndoEntryId};
use crate::handler::CmdError;

/// Implicit-coalescing category (01 §6.6).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CoalesceKind {
    /// Repeated value sets on the same path(s).
    SetValue,
    /// Typing in a name field.
    Rename,
    /// Dragging a node.
    MoveNode,
    /// Dragging a prop transform.
    MovePropTransform,
    /// Drawing automation (06).
    AutomationDraw,
}

/// Key for implicit coalescing: same key, young top entry, nothing recorded since → merge.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CoalesceKey {
    /// Client.
    pub client: ClientId,
    /// Category.
    pub kind: CoalesceKind,
    /// Hash of the target `DocPath`(s).
    pub target: u64,
}

/// Coalescing state of an open (unsealed) entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoalesceState {
    /// Group, if explicit.
    pub group: Option<GroupRef>,
    /// Implicit key, if any.
    pub key: Option<CoalesceKey>,
    /// Time of the last merge (for the coalesce window).
    pub last_merge: Instant,
}

/// One history entry (01 §6.5).
#[derive(Clone, Debug)]
pub struct UndoEntry {
    /// Id.
    pub id: UndoEntryId,
    /// Label.
    pub label: String,
    /// Origin.
    pub origin: Origin,
    /// As applied (with server-filled ids), for redo.
    pub forward: Vec<Command>,
    /// Inverse, already in reverse order.
    pub inverse: Vec<Command>,
    /// Revision before.
    pub rev_before: DocRev,
    /// Revision after the last merged batch.
    pub rev_after: DocRev,
    /// Entity ids touched (scoped-undo conflict checks).
    pub touched: SmallVec<[AnyId; 8]>,
    /// `Some` while the entry is open for merging; `None` once sealed.
    pub coalesce: Option<CoalesceState>,
    /// Wall-clock time of creation.
    pub at: SystemTime,
    /// Approximate memory cost (eviction accounting).
    pub approx_bytes: u32,
}

/// Undo scope of an `undo` request.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UndoScope {
    /// Pop the newest entry (Studio default).
    #[default]
    Global,
    /// Selective undo of the caller's newest entry (agent default); not redoable.
    Mine,
}

/// History limits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UndoConfig {
    /// Max entries (default 2000).
    pub max_entries: usize,
    /// Max bytes (default 256 MiB); oldest evicted first.
    pub max_bytes: usize,
    /// Implicit coalesce window (default 800 ms since last merge).
    #[serde(with = "duration_ms")]
    pub coalesce_window: Duration,
}

impl Default for UndoConfig {
    fn default() -> Self {
        Self {
            max_entries: 2000,
            max_bytes: 256 << 20,
            coalesce_window: Duration::from_millis(800),
        }
    }
}

mod duration_ms {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u64(u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        u64::deserialize(d).map(Duration::from_millis)
    }
}

/// A batch to record (what [`UndoLog::record`] needs from the processor).
#[derive(Clone, Debug)]
pub struct RecordBatch {
    /// Origin.
    pub origin: Origin,
    /// Label (explicit or derived).
    pub label: String,
    /// Group.
    pub group: Option<GroupRef>,
    /// Implicit coalesce key (only if every command in the batch produced the same key).
    pub key: Option<CoalesceKey>,
    /// Forward commands as applied.
    pub forward: Vec<Command>,
    /// Inverse commands, already reversed.
    pub inverse: Vec<Command>,
    /// Touched entity ids.
    pub touched: SmallVec<[AnyId; 8]>,
    /// Revision before / after.
    pub rev_before: DocRev,
    /// Revision after.
    pub rev_after: DocRev,
}

/// `history.list` item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryItem {
    /// Entry.
    pub id: UndoEntryId,
    /// Label.
    pub label: String,
    /// Origin.
    pub origin: Origin,
    /// Unix ms.
    pub at_ms: u64,
    /// `true` if in the redo stack.
    pub redo: bool,
}

/// The global linear history (01 §6.5).
#[derive(Debug, Default)]
pub struct UndoLog {
    entries: VecDeque<UndoEntry>,
    redo: Vec<UndoEntry>,
    config: UndoConfig,
    next_id: u64,
    bytes: usize,
}

impl UndoLog {
    /// Empty history.
    #[must_use]
    pub fn new(config: UndoConfig) -> Self {
        Self {
            entries: VecDeque::new(),
            redo: Vec::new(),
            config,
            next_id: 1,
            bytes: 0,
        }
    }

    /// Record a batch, merging per the coalescing rules of 01 §6.6; clears redo.
    pub fn record(&mut self, batch: RecordBatch, now: Instant) -> UndoEntryId {
        let _ = (
            batch,
            now,
            &mut self.entries,
            &mut self.redo,
            &self.config,
            self.next_id,
            self.bytes,
        );
        unimplemented!("owner: commands agent")
    }

    /// Seal the top entry (gesture end, different key, undo, redo; rule 4).
    pub fn seal(&mut self) {
        unimplemented!("owner: commands agent")
    }

    /// Take the entry to undo. `Global` moves it to redo once the processor confirms the
    /// inverse applied ([`UndoLog::push_redo`]); `Mine` removes it (selective, not redoable).
    ///
    /// # Errors
    /// [`CmdError::NothingTo`], or [`CmdError::UndoConflict`] for `Mine` when a newer entry of
    /// another origin touches an overlapping entity set.
    pub fn take_undo(&mut self, scope: UndoScope, caller: &Origin) -> Result<UndoEntry, CmdError> {
        let _ = (scope, caller);
        unimplemented!("owner: commands agent")
    }

    /// Push an undone global entry onto the redo stack.
    pub fn push_redo(&mut self, entry: UndoEntry) {
        let _ = entry;
        unimplemented!("owner: commands agent")
    }

    /// Take the entry to redo (global only).
    ///
    /// # Errors
    /// [`CmdError::NothingTo`].
    pub fn take_redo(&mut self) -> Result<UndoEntry, CmdError> {
        unimplemented!("owner: commands agent")
    }

    /// Re-insert a redone entry as the newest past entry (sealed).
    pub fn push_past(&mut self, entry: UndoEntry) {
        let _ = entry;
        unimplemented!("owner: commands agent")
    }

    /// Newest-first listing for `history.list`.
    #[must_use]
    pub fn list(&self, limit: usize) -> Vec<HistoryItem> {
        let _ = limit;
        unimplemented!("owner: commands agent")
    }

    /// `history.changed` fields.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.entries.is_empty()
    }

    /// `history.changed` fields.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Newest entry.
    #[must_use]
    pub fn top(&self) -> Option<&UndoEntry> {
        self.entries.back()
    }

    /// Drop all history (project close / open).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.redo.clear();
        self.bytes = 0;
    }
}
