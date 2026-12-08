//! Global linear undo history with origin-scoped undo and coalescing (01 §6.5, §6.6).

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant, SystemTime};

use lux_core::DocRev;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use lux_model::doc::asset::Sha256;

use crate::command::{AssetCommand, Command, GraphCommand, GraphEdit};
use crate::envelope::{AnyId, ClientId, GroupRef, Origin, UndoEntryId};
use crate::handler::CmdError;
use crate::json;
use crate::path::DocPath;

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

    /// The configured limits.
    #[must_use]
    pub fn config(&self) -> &UndoConfig {
        &self.config
    }

    /// Number of past (undoable) entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if there is nothing to undo.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Approximate memory held by past and redo entries.
    #[must_use]
    pub fn approx_bytes(&self) -> usize {
        self.bytes
    }

    /// Record a batch, merging per the coalescing rules of 01 §6.6; clears redo.
    ///
    /// * Rule 1 / 2 (explicit group): merged into the open entry of the same group and client,
    ///   wherever it sits in the log. Gestures keep the first inverse and the last forward per
    ///   overwritten target; transactions concatenate.
    /// * Rule 3 (implicit key): merged into the top entry if it is open with the same key and
    ///   its last merge is younger than the coalesce window.
    /// * Rule 4: anything else starts a new entry (sealing an open implicit top entry).
    pub fn record(&mut self, batch: RecordBatch, now: Instant) -> UndoEntryId {
        self.drop_redo();
        if let Some(i) = self.merge_target(&batch, now) {
            let entry = &mut self.entries[i];
            let before = entry.approx_bytes;
            let dedupe = !matches!(batch.group, Some(GroupRef::Txn(_)));
            merge_commands(entry, batch.forward, batch.inverse, dedupe);
            for id in batch.touched {
                if !entry.touched.contains(&id) {
                    entry.touched.push(id);
                }
            }
            entry.rev_after = batch.rev_after;
            if let Some(c) = &mut entry.coalesce {
                c.last_merge = now;
            }
            entry.approx_bytes = entry_bytes(entry);
            let after = entry.approx_bytes;
            let id = entry.id;
            self.bytes = (self.bytes + after as usize).saturating_sub(before as usize);
            self.evict();
            return id;
        }
        self.seal();
        let id = UndoEntryId(self.next_id);
        self.next_id += 1;
        let coalesce = (batch.group.is_some() || batch.key.is_some()).then_some(CoalesceState {
            group: batch.group,
            key: batch.key,
            last_merge: now,
        });
        let mut entry = UndoEntry {
            id,
            label: batch.label,
            origin: batch.origin,
            forward: batch.forward,
            inverse: batch.inverse,
            rev_before: batch.rev_before,
            rev_after: batch.rev_after,
            touched: batch.touched,
            coalesce,
            at: SystemTime::now(),
            approx_bytes: 0,
        };
        entry.approx_bytes = entry_bytes(&entry);
        self.bytes += entry.approx_bytes as usize;
        self.entries.push_back(entry);
        self.evict();
        id
    }

    fn merge_target(&self, batch: &RecordBatch, now: Instant) -> Option<usize> {
        if let Some(group) = batch.group {
            return self.entries.iter().rposition(|e| {
                e.origin.client == batch.origin.client
                    && e.coalesce.as_ref().is_some_and(|c| c.group == Some(group))
            });
        }
        let key = batch.key?;
        let i = self.entries.len().checked_sub(1)?;
        let top = &self.entries[i];
        let c = top.coalesce.as_ref()?;
        (c.group.is_none()
            && c.key == Some(key)
            && top.origin == batch.origin
            && now.saturating_duration_since(c.last_merge) <= self.config.coalesce_window)
            .then_some(i)
    }

    /// Seal the top entry (gesture end, different key, undo, redo; rule 4). Open group entries
    /// stay open until [`UndoLog::seal_group`].
    pub fn seal(&mut self) {
        if let Some(top) = self.entries.back_mut()
            && top.coalesce.as_ref().is_some_and(|c| c.group.is_none())
        {
            top.coalesce = None;
        }
    }

    /// Seal the open entry of `group` owned by `client` (gesture end, txn commit / abort).
    /// Returns its id, if one was open.
    pub fn seal_group(&mut self, group: GroupRef, client: ClientId) -> Option<UndoEntryId> {
        let e = self.entries.iter_mut().rev().find(|e| {
            e.origin.client == client && e.coalesce.as_ref().is_some_and(|c| c.group == Some(group))
        })?;
        e.coalesce = None;
        Some(e.id)
    }

    /// The entry [`UndoLog::take_undo`] would return, without removing it.
    ///
    /// # Errors
    /// As [`UndoLog::take_undo`].
    pub fn undo_target(&self, scope: UndoScope, caller: &Origin) -> Result<&UndoEntry, CmdError> {
        let i = self.undo_index(scope, caller)?;
        Ok(&self.entries[i])
    }

    fn undo_index(&self, scope: UndoScope, caller: &Origin) -> Result<usize, CmdError> {
        match scope {
            UndoScope::Global => self
                .entries
                .len()
                .checked_sub(1)
                .ok_or(CmdError::NothingTo("undo")),
            UndoScope::Mine => {
                let i = self
                    .entries
                    .iter()
                    .rposition(|e| same_actor(&e.origin, caller))
                    .ok_or(CmdError::NothingTo("undo"))?;
                let mine = &self.entries[i];
                let blocking: Vec<UndoEntryId> = self
                    .entries
                    .iter()
                    .skip(i + 1)
                    .filter(|e| {
                        !same_actor(&e.origin, caller)
                            && e.touched.iter().any(|t| mine.touched.contains(t))
                    })
                    .map(|e| e.id)
                    .collect();
                if blocking.is_empty() {
                    Ok(i)
                } else {
                    Err(CmdError::UndoConflict { blocking })
                }
            }
        }
    }

    /// Take the entry to undo. `Global` moves it to redo once the processor confirms the
    /// inverse applied ([`UndoLog::push_redo`]); `Mine` removes it (selective, not redoable)
    /// and clears the redo stack (the linear history it belonged to no longer exists).
    ///
    /// # Errors
    /// [`CmdError::NothingTo`], or [`CmdError::UndoConflict`] for `Mine` when a newer entry of
    /// another origin touches an overlapping entity set.
    pub fn take_undo(&mut self, scope: UndoScope, caller: &Origin) -> Result<UndoEntry, CmdError> {
        let i = self.undo_index(scope, caller)?;
        if scope == UndoScope::Mine {
            self.drop_redo();
        }
        let mut e = self.entries.remove(i).ok_or(CmdError::NothingTo("undo"))?;
        self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
        e.coalesce = None;
        Ok(e)
    }

    /// Push an undone global entry onto the redo stack.
    pub fn push_redo(&mut self, mut entry: UndoEntry) {
        entry.coalesce = None;
        self.bytes += entry.approx_bytes as usize;
        self.redo.push(entry);
        self.evict();
    }

    /// Take the entry to redo (global only).
    ///
    /// # Errors
    /// [`CmdError::NothingTo`].
    pub fn take_redo(&mut self) -> Result<UndoEntry, CmdError> {
        let e = self.redo.pop().ok_or(CmdError::NothingTo("redo"))?;
        self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
        Ok(e)
    }

    /// Re-insert a redone entry as the newest past entry (sealed). Does not clear redo.
    pub fn push_past(&mut self, mut entry: UndoEntry) {
        self.seal();
        entry.coalesce = None;
        entry.approx_bytes = entry_bytes(&entry);
        self.bytes += entry.approx_bytes as usize;
        self.entries.push_back(entry);
        self.evict();
    }

    /// Newest-first listing for `history.list`: redo entries first (farthest from the
    /// present first), then past entries newest first; at most `limit` items.
    #[must_use]
    pub fn list(&self, limit: usize) -> Vec<HistoryItem> {
        let item = |e: &UndoEntry, redo: bool| HistoryItem {
            id: e.id,
            label: e.label.clone(),
            origin: e.origin.clone(),
            at_ms: e
                .at
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            redo,
        };
        self.redo
            .iter()
            .map(|e| item(e, true))
            .chain(self.entries.iter().rev().map(|e| item(e, false)))
            .take(limit)
            .collect()
    }

    /// Content hashes referenced by asset commands anywhere in history (past and redo), which
    /// the asset GC must keep (06 §16.7).
    #[must_use]
    pub fn referenced_hashes(&self) -> BTreeSet<Sha256> {
        let mut out = BTreeSet::new();
        for e in self.entries.iter().chain(&self.redo) {
            for c in e.forward.iter().chain(&e.inverse) {
                if let Command::Asset(AssetCommand::Register { asset })
                | Command::Asset(AssetCommand::Relink { to: asset, .. }) = c
                {
                    out.insert(asset.sha256);
                }
            }
        }
        out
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

    /// Look up a past entry.
    #[must_use]
    pub fn get(&self, id: UndoEntryId) -> Option<&UndoEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Remove a past entry by id (txn abort reverted it). Clears redo.
    pub fn remove(&mut self, id: UndoEntryId) -> Option<UndoEntry> {
        let i = self.entries.iter().position(|e| e.id == id)?;
        self.drop_redo();
        let e = self.entries.remove(i)?;
        self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
        Some(e)
    }

    /// Drop all history (project close / open).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.redo.clear();
        self.bytes = 0;
    }

    fn drop_redo(&mut self) {
        for e in self.redo.drain(..) {
            self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
        }
    }

    /// Evict the oldest entries (then the farthest redo entries) over the limits. The newest
    /// past entry is never evicted.
    fn evict(&mut self) {
        let over = |s: &Self| {
            s.entries.len() + s.redo.len() > s.config.max_entries.max(1)
                || s.bytes > s.config.max_bytes
        };
        while over(self) && self.entries.len() > 1 {
            if let Some(e) = self.entries.pop_front() {
                self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
            }
        }
        while over(self) && !self.redo.is_empty() {
            let e = self.redo.remove(0);
            self.bytes = self.bytes.saturating_sub(e.approx_bytes as usize);
        }
    }
}

/// Same issuer for scoped undo: the agent session if the caller has one, else the client.
fn same_actor(a: &Origin, caller: &Origin) -> bool {
    match caller.session {
        Some(s) => a.session == Some(s),
        None => a.client == caller.client,
    }
}

fn entry_bytes(e: &UndoEntry) -> u32 {
    let n = json::json_size(&e.forward) + json::json_size(&e.inverse) + e.label.len() + 128;
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The document paths a pure overwrite command writes (its whole effect is "these paths now
/// hold these values"), or `None` for commands with structural effects.
fn overwrite_targets(cmd: &Command) -> Option<SmallVec<[DocPath; 2]>> {
    match cmd {
        Command::Set(s) => Some(smallvec::smallvec![s.path.clone()]),
        // Commands inside inline subgraphs (`at` non-empty) are treated as structural here: no
        // reordering across them (conservative and always correct).
        Command::Graph(GraphEdit {
            at,
            cmd: GraphCommand::SetParam {
                graph, node, param, ..
            },
        }) if at.is_empty() => Some(smallvec::smallvec![
            DocPath::root()
                .key("graphs")
                .key(graph.to_string())
                .key("nodes")
                .key(node.to_string())
                .key("params")
                .key(param.as_str())
        ]),
        Command::Graph(GraphEdit {
            at,
            cmd: GraphCommand::MoveNodes { graph, moves },
        }) if at.is_empty() => Some(
            moves
                .iter()
                .map(|m| {
                    DocPath::root()
                        .key("graphs")
                        .key(graph.to_string())
                        .key("nodes")
                        .key(m.node.to_string())
                        .key("pos")
                })
                .collect(),
        ),
        _ => None,
    }
}

/// Target sets of a list of commands, if every command is a pure overwrite and any two
/// commands' targets are either identical sets or pairwise unrelated paths (so their relative
/// order does not matter).
fn independent_targets(cmds: &[&Command]) -> Option<Vec<SmallVec<[DocPath; 2]>>> {
    let sets: Vec<_> = cmds
        .iter()
        .map(|c| {
            let mut t = overwrite_targets(c)?;
            t.sort_by_cached_key(ToString::to_string);
            t.dedup();
            Some(t)
        })
        .collect::<Option<_>>()?;
    for (i, a) in sets.iter().enumerate() {
        for b in &sets[i + 1..] {
            if a == b {
                continue;
            }
            let related = a
                .iter()
                .any(|p| b.iter().any(|q| p.starts_with(q) || q.starts_with(p)));
            if related {
                return None;
            }
        }
    }
    Some(sets)
}

/// Merge a batch into an entry. With `dedupe` (gestures, implicit keys) and only independent
/// overwrites involved, a later forward replaces an earlier one on the same targets and the
/// earlier inverse is kept (rule 1); otherwise the commands are concatenated (rule 2).
fn merge_commands(
    entry: &mut UndoEntry,
    forward: Vec<Command>,
    inverse: Vec<Command>,
    dedupe: bool,
) {
    if dedupe {
        let fwd: Vec<&Command> = entry.forward.iter().chain(&forward).collect();
        let inv: Vec<&Command> = entry.inverse.iter().chain(&inverse).collect();
        if let (Some(fs), Some(is)) = (independent_targets(&fwd), independent_targets(&inv)) {
            let old_f = entry.forward.len();
            let new_fwd_sets = &fs[old_f..];
            let mut kept = Vec::with_capacity(old_f + forward.len());
            for (c, t) in entry.forward.drain(..).zip(&fs[..old_f]) {
                if !new_fwd_sets.contains(t) {
                    kept.push(c);
                }
            }
            kept.extend(forward);
            entry.forward = kept;

            let old_i = entry.inverse.len();
            let old_inv_sets = &is[..old_i];
            let mut inv_new: Vec<Command> = inverse
                .into_iter()
                .zip(&is[old_i..])
                .filter(|(_, t)| !old_inv_sets.contains(t))
                .map(|(c, _)| c)
                .collect();
            inv_new.append(&mut entry.inverse);
            entry.inverse = inv_new;
            return;
        }
    }
    entry.forward.extend(forward);
    let mut inv = inverse;
    inv.append(&mut entry.inverse);
    entry.inverse = inv;
}
