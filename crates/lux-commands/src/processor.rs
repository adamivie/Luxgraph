//! The Control-thread batch algorithm (01 §6.3).
//!
//! [`CommandProcessor`] owns the live [`Document`], the undo log, open transactions and
//! gestures, and the `(client, seq)` dedupe window. Authorization (L1, 01 §15) happens before
//! [`CommandProcessor::apply`] in the Control service (`lux-engine::service`), which also
//! forwards the returned dirt to the compiler, patches to the API and envelopes to the journal.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use lux_core::{Diagnostic, IdGen};
use lux_model::{DirtyClass, DirtySet, Document, ParamPath};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::command::Command;
use crate::envelope::{
    AnyId, ApplyResult, ClientId, CommandEnvelope, GestureId, GroupRef, Origin, TxnId, UndoEntryId,
    UndoPolicy,
};
use crate::gesture::{GestureBegin, GestureBeginResult, GestureEnd, GestureTable};
use crate::handler::{ApplyCx, CmdError, DocLimits, NodeCatalog, ValidationReason};
use crate::handlers::dispatch;
use crate::handlers::invariants::{self, Scope};
use crate::json;
use crate::patch::{DocPatch, PatchOp, PatchOrigin, append_ops};
use crate::path::DocPath;
use crate::txn::{TxnAbortReport, TxnTable};
use crate::undo::{CoalesceKey, RecordBatch, UndoConfig, UndoLog, UndoScope};
use crate::view;

/// Processor configuration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcessorConfig {
    /// Validation limits.
    pub limits: DocLimits,
    /// History limits.
    pub undo: UndoConfig,
    /// Per-client dedupe window (default 1024 envelopes).
    pub dedupe_window: usize,
    /// Giant-batch warning threshold, ms (default 50).
    pub batch_time_budget_ms: u32,
    /// Txn idle auto-commit, s (default 120).
    pub txn_idle_timeout_s: u32,
    /// Gesture disconnect grace, ms (default 2000).
    pub gesture_grace_ms: u32,
}

impl Default for ProcessorConfig {
    fn default() -> Self {
        Self {
            limits: DocLimits::default(),
            undo: UndoConfig::default(),
            dedupe_window: 1024,
            batch_time_budget_ms: 50,
            txn_idle_timeout_s: 120,
            gesture_grace_ms: 2000,
        }
    }
}

/// Everything Control must forward after a batch.
#[derive(Clone, Debug, Default)]
pub struct BatchOutcome {
    /// Reply to the caller.
    pub result: ApplyResult,
    /// Patch for `doc.patch` subscribers (`None` for dry runs and no-op batches).
    pub patch: Option<DocPatch>,
    /// Dirt for the compile scheduler (value-only updates included).
    pub dirty: DirtySet,
    /// `history.changed` must be broadcast.
    pub history_changed: bool,
    /// The envelope as applied (server-filled ids) for the journal; `None` for dry runs.
    pub journal: Option<CommandEnvelope>,
    /// `true` if this was a dedupe hit (cached result, nothing else to forward).
    pub deduped: bool,
    /// Live overrides (01 §5.4) to release (ended or expired gestures).
    pub release: Vec<ParamPath>,
}

/// Owner of the live document on the Control thread.
#[derive(Debug)]
pub struct CommandProcessor {
    doc: Document,
    undo: UndoLog,
    txns: TxnTable,
    gestures: GestureTable,
    dedupe: HashMap<ClientId, VecDeque<(u64, ApplyResult)>>,
    id_gen: IdGen,
    config: ProcessorConfig,
    pending_release: Vec<ParamPath>,
}

impl CommandProcessor {
    /// Wrap a freshly loaded document.
    #[must_use]
    pub fn new(doc: Document, config: ProcessorConfig, id_gen: IdGen) -> Self {
        Self {
            doc,
            undo: UndoLog::new(config.undo.clone()),
            txns: TxnTable::new(Duration::from_secs(u64::from(config.txn_idle_timeout_s))),
            gestures: GestureTable::new(Duration::from_millis(u64::from(config.gesture_grace_ms))),
            dedupe: HashMap::new(),
            id_gen,
            config,
            pending_release: Vec::new(),
        }
    }

    /// The live document (O(1) clone for snapshots / compile jobs / saves).
    #[must_use]
    pub fn doc(&self) -> &Document {
        &self.doc
    }

    /// History.
    #[must_use]
    pub fn history(&self) -> &UndoLog {
        &self.undo
    }

    /// Replace the document (project open / recover): clears history, txns, gestures, dedupe.
    pub fn replace_document(&mut self, doc: Document) {
        self.doc = doc;
        self.undo.clear();
        self.txns = TxnTable::new(Duration::from_secs(u64::from(
            self.config.txn_idle_timeout_s,
        )));
        self.gestures = GestureTable::new(Duration::from_millis(u64::from(
            self.config.gesture_grace_ms,
        )));
        self.dedupe.clear();
        self.pending_release.clear();
    }

    /// Apply one envelope atomically (01 §6.3 batch algorithm, after authorization).
    ///
    /// Envelopes with `seq == 0` and those of [`ClientId::SYSTEM`] are never deduplicated
    /// (engine-generated batches and journal replays of undo / redo carry no client `seq`).
    ///
    /// Order: dedupe → `base_rev` → group → payload limits (L4) → per-command validate +
    /// apply (L2/L3, patch ops read right after each command) → document invariants (D1/D2,
    /// differential) → `dry_run` rollback or rev bump → undo record → patch / journal.
    ///
    /// # Errors
    /// [`CmdError`]; the document is unchanged on error.
    pub fn apply(
        &mut self,
        env: CommandEnvelope,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        strict: bool,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let dedupe = !env.dry_run && env.seq != 0 && env.client != ClientId::SYSTEM;
        if dedupe
            && let Some(cached) = self
                .dedupe
                .get(&env.client)
                .and_then(|q| q.iter().find(|(seq, _)| *seq == env.seq))
        {
            return Ok(BatchOutcome {
                result: cached.1.clone(),
                deduped: true,
                ..BatchOutcome::default()
            });
        }
        let outcome = self.apply_batch(env, origin, catalog, strict, now)?;
        if dedupe && let Some(j) = &outcome.journal {
            let q = self.dedupe.entry(j.client).or_default();
            q.push_back((j.seq, outcome.result.clone()));
            while q.len() > self.config.dedupe_window.max(1) {
                q.pop_front();
            }
        }
        Ok(outcome)
    }

    fn apply_batch(
        &mut self,
        env: CommandEnvelope,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        strict: bool,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let started = Instant::now();
        if let Some(base) = env.base_rev
            && base != self.doc.rev
        {
            return Err(CmdError::RevConflict {
                base,
                current: self.doc.rev,
            });
        }
        if let Some(GroupRef::Txn(t)) = env.group
            && self.txns.get(t, env.client).is_none()
        {
            return Err(CmdError::UnknownGroup);
        }
        let max = self.config.limits.max_payload_bytes as usize;
        for (i, c) in env.commands.iter().enumerate() {
            if json::json_size(c) > max {
                return Err(CmdError::at(
                    u32::try_from(i).unwrap_or(u32::MAX),
                    ValidationReason::LimitExceeded {
                        limit: "max_payload_bytes".into(),
                    },
                ));
            }
        }
        if env.commands.is_empty() {
            return Ok(BatchOutcome {
                result: ApplyResult {
                    rev: self.doc.rev,
                    ..ApplyResult::default()
                },
                ..BatchOutcome::default()
            });
        }

        let base_rev = self.doc.rev;
        let mut cx = ApplyCx {
            catalog,
            id_gen: &mut self.id_gen,
            origin,
            limits: &self.config.limits,
            strict,
            replay: false,
            force: env.force,
            warnings: Vec::new(),
        };
        let (before, exec) = execute(&mut self.doc, &env.commands, &mut cx)?;
        let mut diagnostics = cx.warnings;
        let created: Vec<AnyId> = exec.created.clone();

        if env.dry_run {
            self.doc = before;
            return Ok(BatchOutcome {
                result: ApplyResult {
                    rev: base_rev,
                    created,
                    undo_entry: None,
                    diagnostics,
                },
                ..BatchOutcome::default()
            });
        }
        self.doc.rev = base_rev.next();
        let rev = self.doc.rev;
        self.txns.note_change(env.client);

        let label = env
            .label
            .clone()
            .or_else(|| match env.group {
                Some(GroupRef::Txn(t)) => self.txns.get(t, env.client).map(|t| t.label.clone()),
                _ => None,
            })
            .unwrap_or_else(|| Command::batch_label(&exec.forward));

        let mut undo_entry = None;
        if let Some(GroupRef::Txn(t)) = env.group
            && let Some(open) = self.txns.get_mut(t, env.client)
        {
            let mut inv = exec.inverse.clone();
            inv.append(&mut open.inverse);
            open.inverse = inv;
            open.applied = open
                .applied
                .saturating_add(u32::try_from(exec.forward.len()).unwrap_or(u32::MAX));
            open.last_activity = now;
        }
        let history_changed = env.undo == UndoPolicy::Record;
        if history_changed {
            let mut touched = exec.touched.clone();
            for id in &created {
                if !touched.contains(id) {
                    touched.push(*id);
                }
            }
            let id = self.undo.record(
                RecordBatch {
                    origin: origin.clone(),
                    label: label.clone(),
                    group: env.group,
                    key: exec.key,
                    forward: exec.forward.clone(),
                    inverse: exec.inverse,
                    touched,
                    rev_before: base_rev,
                    rev_after: rev,
                },
                now,
            );
            undo_entry = Some(id);
            if let Some(GroupRef::Txn(t)) = env.group
                && let Some(open) = self.txns.get_mut(t, env.client)
            {
                open.entry = Some(id);
            }
        }

        let elapsed = started.elapsed();
        if elapsed > Duration::from_millis(u64::from(self.config.batch_time_budget_ms)) {
            diagnostics.push(Diagnostic::warning(
                "cmd.batch_slow",
                format!(
                    "batch of {} commands took {} ms (budget {} ms); consider splitting it",
                    exec.forward.len(),
                    elapsed.as_millis(),
                    self.config.batch_time_budget_ms
                ),
            ));
        }

        let patch = DocPatch {
            rev,
            base_rev,
            origin: PatchOrigin {
                client: env.client,
                kind: origin.kind,
                label: Some(label.clone()),
                seq: Some(env.seq),
            },
            ops: exec.ops,
            filtered: false,
        };
        let journal = CommandEnvelope {
            commands: exec.forward,
            label: Some(label),
            dry_run: false,
            ..env
        };
        Ok(BatchOutcome {
            result: ApplyResult {
                rev,
                created,
                undo_entry,
                diagnostics,
            },
            patch: Some(patch),
            dirty: exec.dirty,
            history_changed,
            journal: Some(journal),
            deduped: false,
            release: Vec::new(),
        })
    }

    /// Apply recorded history (undo inverse, redo forward, txn abort) as an unrecorded batch.
    fn replay(
        &mut self,
        commands: &[Command],
        origin: &Origin,
        label: String,
        catalog: &dyn NodeCatalog,
    ) -> Result<(Executed, BatchOutcome), CmdError> {
        let base_rev = self.doc.rev;
        let mut cx = ApplyCx {
            catalog,
            id_gen: &mut self.id_gen,
            origin,
            limits: &self.config.limits,
            strict: false,
            replay: true,
            force: false,
            warnings: Vec::new(),
        };
        let (_, mut exec) = execute(&mut self.doc, commands, &mut cx)?;
        let diagnostics = cx.warnings;
        self.doc.rev = base_rev.next();
        let rev = self.doc.rev;
        self.txns.note_change(origin.client);
        let patch = DocPatch {
            rev,
            base_rev,
            origin: PatchOrigin {
                client: origin.client,
                kind: origin.kind,
                label: Some(label.clone()),
                seq: None,
            },
            ops: std::mem::take(&mut exec.ops),
            filtered: false,
        };
        let journal = CommandEnvelope {
            client: origin.client,
            seq: 0,
            commands: exec.forward.clone(),
            label: Some(label),
            undo: UndoPolicy::Skip,
            group: None,
            base_rev: Some(base_rev),
            dry_run: false,
            force: false,
        };
        let outcome = BatchOutcome {
            result: ApplyResult {
                rev,
                created: Vec::new(),
                undo_entry: None,
                diagnostics,
            },
            patch: Some(patch),
            dirty: std::mem::take(&mut exec.dirty),
            history_changed: true,
            journal: Some(journal),
            deduped: false,
            release: Vec::new(),
        };
        Ok((exec, outcome))
    }

    /// `undo {scope}`.
    ///
    /// # Errors
    /// [`CmdError::NothingTo`], [`CmdError::UndoConflict`], or the inverse's validation error
    /// (the entry then stays in history and the document is unchanged).
    pub fn undo(
        &mut self,
        scope: UndoScope,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let _ = now;
        let (inverse, label, id, group) = {
            let e = self.undo.undo_target(scope, origin)?;
            (
                e.inverse.clone(),
                format!("Undo {}", e.label),
                e.id,
                e.coalesce.as_ref().and_then(|c| c.group),
            )
        };
        let (_, mut outcome) = self.replay(&inverse, origin, label, catalog)?;
        let entry = self.undo.take_undo(scope, origin)?;
        if let Some(GroupRef::Txn(t)) = group
            && let Some(open) = self.txns.get_mut(t, entry.origin.client)
        {
            // The txn's work so far is undone; later envelopes start a new entry.
            open.inverse.clear();
            open.applied = 0;
            open.entry = None;
        }
        if scope == UndoScope::Global {
            self.undo.push_redo(entry);
        }
        outcome.result.undo_entry = Some(id);
        Ok(outcome)
    }

    /// `redo`: re-applies the entry's forward commands and recomputes its inverse.
    ///
    /// # Errors
    /// [`CmdError::NothingTo`], or the forward's validation error (the entry then stays on the
    /// redo stack and the document is unchanged).
    pub fn redo(
        &mut self,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let _ = now;
        let mut entry = self.undo.take_redo()?;
        let label = format!("Redo {}", entry.label);
        let rev_before = self.doc.rev;
        match self.replay(&entry.forward, origin, label, catalog) {
            Ok((exec, mut outcome)) => {
                entry.forward = exec.forward;
                entry.inverse = exec.inverse;
                entry.rev_before = rev_before;
                entry.rev_after = self.doc.rev;
                outcome.result.undo_entry = Some(entry.id);
                self.undo.push_past(entry);
                Ok(outcome)
            }
            Err(e) => {
                self.undo.push_redo(entry);
                Err(e)
            }
        }
    }

    /// `txn.begin`.
    pub fn txn_begin(&mut self, client: ClientId, label: String, now: Instant) -> TxnId {
        self.txns.begin(client, label, &self.doc, now)
    }

    /// `txn.commit`.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`].
    pub fn txn_commit(&mut self, client: ClientId, txn: TxnId) -> Result<BatchOutcome, CmdError> {
        let open = self.txns.close(txn, client).ok_or(CmdError::UnknownGroup)?;
        let sealed = self.undo.seal_group(GroupRef::Txn(txn), client);
        Ok(BatchOutcome {
            result: ApplyResult {
                rev: self.doc.rev,
                undo_entry: sealed.or(open.entry),
                ..ApplyResult::default()
            },
            history_changed: sealed.is_some(),
            ..BatchOutcome::default()
        })
    }

    /// `txn.abort`: reverts everything the txn applied (its inverse, replayed) and drops its
    /// undo entry. If the inverse no longer applies, the snapshot taken at begin is restored
    /// when no other client changed the document since; otherwise the txn is committed as-is
    /// and the report lists what could not be reverted.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`].
    pub fn txn_abort(
        &mut self,
        client: ClientId,
        txn: TxnId,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<(TxnAbortReport, BatchOutcome), CmdError> {
        let _ = now;
        let open = self.txns.close(txn, client).ok_or(CmdError::UnknownGroup)?;
        if open.applied == 0 {
            self.undo.seal_group(GroupRef::Txn(txn), client);
            return Ok((
                TxnAbortReport::default(),
                BatchOutcome {
                    result: ApplyResult {
                        rev: self.doc.rev,
                        ..ApplyResult::default()
                    },
                    ..BatchOutcome::default()
                },
            ));
        }
        let origin = self.undo_origin(open.entry).unwrap_or_else(|| Origin {
            client,
            ..Origin::system()
        });
        let label = format!("Abort {}", open.label);
        match self.replay(&open.inverse, &origin, label.clone(), catalog) {
            Ok((_, outcome)) => {
                if let Some(id) = open.entry {
                    self.undo.remove(id);
                }
                Ok((
                    TxnAbortReport {
                        reverted: open.applied,
                        unreverted: Vec::new(),
                    },
                    outcome,
                ))
            }
            Err(_) if !open.interleaved => {
                if let Some(id) = open.entry {
                    self.undo.remove(id);
                }
                Ok((
                    TxnAbortReport {
                        reverted: open.applied,
                        unreverted: Vec::new(),
                    },
                    self.restore_snapshot(open.snapshot, &origin, label),
                ))
            }
            Err(_) => {
                let sealed = self.undo.seal_group(GroupRef::Txn(txn), client);
                let unreverted = open
                    .entry
                    .and_then(|id| self.undo.get(id))
                    .map_or_else(|| open.inverse.clone(), |e| e.forward.clone());
                Ok((
                    TxnAbortReport {
                        reverted: 0,
                        unreverted,
                    },
                    BatchOutcome {
                        result: ApplyResult {
                            rev: self.doc.rev,
                            undo_entry: sealed,
                            ..ApplyResult::default()
                        },
                        history_changed: sealed.is_some(),
                        ..BatchOutcome::default()
                    },
                ))
            }
        }
    }

    fn undo_origin(&self, entry: Option<UndoEntryId>) -> Option<Origin> {
        entry
            .and_then(|id| self.undo.get(id))
            .map(|e| e.origin.clone())
    }

    /// Restore a whole-document snapshot as a new revision (root `replace` patch, all dirt).
    fn restore_snapshot(
        &mut self,
        snapshot: Document,
        origin: &Origin,
        label: String,
    ) -> BatchOutcome {
        let base_rev = self.doc.rev;
        let mut dirty = DirtySet::new();
        dirty.classes = DirtyClass::all() - DirtyClass::VALUE_ONLY;
        for d in [&self.doc, &snapshot] {
            dirty.graphs.extend(d.graphs.keys().copied());
            dirty.props.extend(d.stage.props.keys().copied());
            dirty
                .controllers
                .extend(d.stage.controllers.keys().copied());
        }
        self.doc = snapshot;
        self.doc.rev = base_rev.next();
        let rev = self.doc.rev;
        self.txns.note_change(origin.client);
        BatchOutcome {
            result: ApplyResult {
                rev,
                ..ApplyResult::default()
            },
            patch: Some(DocPatch {
                rev,
                base_rev,
                origin: PatchOrigin {
                    client: origin.client,
                    kind: origin.kind,
                    label: Some(label),
                    seq: None,
                },
                ops: vec![PatchOp::Replace {
                    path: DocPath::root(),
                    value: view::snapshot(&self.doc),
                }],
                filtered: false,
            }),
            dirty,
            history_changed: true,
            journal: None,
            deduped: false,
            release: Vec::new(),
        }
    }

    /// `gesture.begin`.
    ///
    /// # Errors
    /// [`CmdError::NotLive`].
    pub fn gesture_begin(
        &mut self,
        client: ClientId,
        req: GestureBegin,
    ) -> Result<GestureBeginResult, CmdError> {
        self.gestures.begin(client, req, &self.doc)
    }

    /// `true` if `path` is driven by another client's gesture (its `live.set`s are then
    /// ignored for this client; latest gesture wins).
    #[must_use]
    pub fn live_owned_by_other(&self, path: &ParamPath, client: ClientId) -> bool {
        self.gestures.owned_by_other(path, client)
    }

    /// `gesture.end`: applies the commit batch (if any) and returns it plus the live paths to
    /// release. If the commit batch fails, its paths are still released (by the next
    /// [`CommandProcessor::tick`]) and the error is returned.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`] or batch errors.
    pub fn gesture_end(
        &mut self,
        origin: &Origin,
        req: GestureEnd,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<(Option<BatchOutcome>, Vec<ParamPath>), CmdError> {
        let gesture = req.gesture;
        let finish = self.gestures.end(origin.client, req)?;
        let group = GroupRef::Gesture(gesture);
        let mut outcome = None;
        if !finish.commands.is_empty() {
            let env = CommandEnvelope {
                client: origin.client,
                seq: 0,
                commands: finish.commands,
                label: None,
                undo: UndoPolicy::Record,
                group: Some(group),
                base_rev: None,
                dry_run: false,
                force: false,
            };
            match self.apply_batch(env, origin, catalog, false, now) {
                Ok(o) => outcome = Some(o),
                Err(e) => {
                    self.undo.seal_group(group, origin.client);
                    self.pending_release.extend(finish.release);
                    return Err(e);
                }
            }
        }
        let sealed = self.undo.seal_group(group, origin.client).is_some();
        if let Some(o) = &mut outcome {
            o.history_changed |= sealed;
        }
        Ok((outcome, finish.release))
    }

    fn commit_txn_outcomes(&mut self, ids: Vec<TxnId>) -> Vec<BatchOutcome> {
        ids.into_iter()
            .filter_map(|id| {
                let client = self.txns.owner(id)?;
                self.txn_commit(client, id).ok()
            })
            .collect()
    }

    fn expire_gestures(&mut self, now: Instant) -> Vec<BatchOutcome> {
        let mut out: Vec<BatchOutcome> = self
            .gestures
            .expire(now)
            .into_iter()
            .map(|(client, gesture, finish)| {
                let sealed = self
                    .undo
                    .seal_group(GroupRef::Gesture(gesture), client)
                    .is_some();
                BatchOutcome {
                    result: ApplyResult {
                        rev: self.doc.rev,
                        ..ApplyResult::default()
                    },
                    history_changed: sealed,
                    release: finish.release,
                    ..BatchOutcome::default()
                }
            })
            .collect();
        if !self.pending_release.is_empty() {
            out.push(BatchOutcome {
                result: ApplyResult {
                    rev: self.doc.rev,
                    ..ApplyResult::default()
                },
                release: std::mem::take(&mut self.pending_release),
                ..BatchOutcome::default()
            });
        }
        out
    }

    /// Periodic housekeeping on Control (≈ 1 Hz): auto-commit idle txns, expire gestures of
    /// disconnected clients. Returns outcomes to forward.
    pub fn tick(&mut self, now: Instant) -> Vec<BatchOutcome> {
        let ids = self.txns.expired(now, None);
        let mut out = self.commit_txn_outcomes(ids);
        out.extend(self.expire_gestures(now));
        out
    }

    /// `gesture.end {commit: true}` refused by the show lock: the gesture ends without a
    /// document change and its live values stay (see [`GestureTable::abandon`]). An undo
    /// group the gesture may have opened is sealed.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`].
    pub fn gesture_abandon(
        &mut self,
        client: ClientId,
        gesture: GestureId,
    ) -> Result<BatchOutcome, CmdError> {
        self.gestures.abandon(client, gesture)?;
        let sealed = self
            .undo
            .seal_group(GroupRef::Gesture(gesture), client)
            .is_some();
        Ok(BatchOutcome {
            result: ApplyResult {
                rev: self.doc.rev,
                ..ApplyResult::default()
            },
            history_changed: sealed,
            ..BatchOutcome::default()
        })
    }

    /// A client disconnected: auto-commit its txns and start the gesture grace. The `seq`
    /// dedupe window is **kept**: a resumed session keeps its client id and may retransmit
    /// commands whose replies it lost (01 §6.1 rule 4); [`Self::forget_client`] drops it
    /// once the session expires.
    pub fn on_disconnect(&mut self, client: ClientId, now: Instant) -> Vec<BatchOutcome> {
        let ids: Vec<TxnId> = self
            .txns
            .expired(now, Some(client))
            .into_iter()
            .filter(|id| self.txns.owner(*id) == Some(client))
            .collect();
        let out = self.commit_txn_outcomes(ids);
        self.gestures.on_disconnect(client, now);
        out
    }

    /// The client's session is gone for good (expired or replaced): drop its `seq` dedupe
    /// window.
    pub fn forget_client(&mut self, client: ClientId) {
        self.dedupe.remove(&client);
    }

    /// Number of envelopes remembered in `client`'s dedupe window (diagnostics, tests).
    #[must_use]
    pub fn dedupe_len(&self, client: ClientId) -> usize {
        self.dedupe.get(&client).map_or(0, VecDeque::len)
    }
}

/// One batch executed against the document.
#[derive(Debug)]
struct Executed {
    /// Commands as applied (server ids filled, `Set.expect` stripped).
    forward: Vec<Command>,
    /// Whole-batch inverse in application order.
    inverse: Vec<Command>,
    dirty: DirtySet,
    ops: Vec<PatchOp>,
    created: Vec<AnyId>,
    touched: SmallVec<[AnyId; 8]>,
    /// The common coalesce key, if every command produced the same one.
    key: Option<CoalesceKey>,
}

/// Validate and apply `commands` in order; on error the document is restored and the error
/// returned. Document invariants are checked once after the batch (only violations the batch
/// introduced reject it).
fn execute(
    doc: &mut Document,
    commands: &[Command],
    cx: &mut ApplyCx<'_>,
) -> Result<(Document, Executed), CmdError> {
    let before = doc.clone();
    match execute_inner(doc, &before, commands, cx) {
        Ok(e) => Ok((before, e)),
        Err(err) => {
            *doc = before;
            Err(err)
        }
    }
}

fn execute_inner(
    doc: &mut Document,
    before: &Document,
    commands: &[Command],
    cx: &mut ApplyCx<'_>,
) -> Result<Executed, CmdError> {
    let mut forward = Vec::with_capacity(commands.len());
    let mut inverses: Vec<SmallVec<[Command; 1]>> = Vec::with_capacity(commands.len());
    let mut dirty = DirtySet::new();
    let mut ops = Vec::new();
    let mut created = Vec::new();
    let mut touched: SmallVec<[AnyId; 8]> = SmallVec::new();
    let mut key: Option<Option<CoalesceKey>> = None;
    let mut scope = Scope::default();
    let mut last_scoped = 0u32;
    for (i, cmd) in commands.iter().enumerate() {
        let index = u32::try_from(i).unwrap_or(u32::MAX);
        let applied = dispatch(doc, cmd, index, cx)?;
        append_ops(doc, &applied.changes, &mut ops).map_err(|e| {
            CmdError::at(
                index,
                ValidationReason::Invariant {
                    message: format!("patch generation failed: {e}"),
                },
            )
        })?;
        for c in &applied.changes {
            let s = Scope::of_change(c);
            if !s.is_empty() {
                scope.merge(&s);
                last_scoped = index;
            }
        }
        dirty.merge(&applied.dirty);
        created.extend(applied.created.iter().copied());
        for id in &applied.touched {
            if !touched.contains(id) {
                touched.push(*id);
            }
        }
        key = Some(match key {
            None => applied.coalesce_key,
            Some(k) if k == applied.coalesce_key => k,
            Some(_) => None,
        });
        forward.push(strip_expect(applied.forward.unwrap_or_else(|| cmd.clone())));
        inverses.push(applied.inverse);
    }
    if !scope.is_empty() {
        let found = invariants::introduced(before, doc, &scope);
        if let Some(message) = found.into_iter().next() {
            return Err(CmdError::at(
                last_scoped,
                ValidationReason::Invariant { message },
            ));
        }
    }
    let inverse = inverses.into_iter().rev().flatten().collect();
    Ok(Executed {
        forward,
        inverse,
        dirty,
        ops,
        created,
        touched,
        key: key.flatten(),
    })
}

/// Recorded forwards drop `Set.expect`: merged gestures and redo must not depend on the
/// intermediate value the client saw.
fn strip_expect(cmd: Command) -> Command {
    match cmd {
        Command::Set(mut s) => {
            s.expect = None;
            Command::Set(s)
        }
        other => other,
    }
}
