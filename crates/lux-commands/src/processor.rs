//! The Control-thread batch algorithm (01 §6.3).
//!
//! [`CommandProcessor`] owns the live [`Document`], the undo log, open transactions and
//! gestures, and the `(client, seq)` dedupe window. Authorization (L1, 01 §15) happens before
//! [`CommandProcessor::apply`] in the Control service (`lux-engine::service`), which also
//! forwards the returned dirt to the compiler, patches to the API and envelopes to the journal.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use lux_core::IdGen;
use lux_model::{DirtySet, Document};
use serde::{Deserialize, Serialize};

use crate::envelope::{ApplyResult, ClientId, CommandEnvelope, Origin, TxnId};
use crate::gesture::{GestureBegin, GestureBeginResult, GestureEnd, GestureTable};
use crate::handler::{CmdError, DocLimits, NodeCatalog};
use crate::patch::DocPatch;
use crate::txn::{TxnAbortReport, TxnTable};
use crate::undo::{UndoConfig, UndoLog, UndoScope};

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
    }

    /// Apply one envelope atomically (01 §6.3 batch algorithm, after authorization).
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
        let _ = (
            env,
            origin,
            catalog,
            strict,
            now,
            &mut self.id_gen,
            &mut self.dedupe,
        );
        unimplemented!("owner: commands agent")
    }

    /// `undo {scope}`.
    ///
    /// # Errors
    /// [`CmdError::NothingTo`], [`CmdError::UndoConflict`].
    pub fn undo(
        &mut self,
        scope: UndoScope,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let _ = (scope, origin, catalog, now);
        unimplemented!("owner: commands agent")
    }

    /// `redo`.
    ///
    /// # Errors
    /// [`CmdError::NothingTo`].
    pub fn redo(
        &mut self,
        origin: &Origin,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<BatchOutcome, CmdError> {
        let _ = (origin, catalog, now);
        unimplemented!("owner: commands agent")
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
        let _ = (client, txn);
        unimplemented!("owner: commands agent")
    }

    /// `txn.abort`.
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
        let _ = (client, txn, catalog, now);
        unimplemented!("owner: commands agent")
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

    /// `gesture.end`: applies the commit batch (if any) and returns it plus the live paths to
    /// release.
    ///
    /// # Errors
    /// [`CmdError::UnknownGroup`] or batch errors.
    pub fn gesture_end(
        &mut self,
        origin: &Origin,
        req: GestureEnd,
        catalog: &dyn NodeCatalog,
        now: Instant,
    ) -> Result<(Option<BatchOutcome>, Vec<lux_model::ParamPath>), CmdError> {
        let _ = (origin, req, catalog, now);
        unimplemented!("owner: commands agent")
    }

    /// Periodic housekeeping on Control (≈ 1 Hz): auto-commit idle txns, expire gestures of
    /// disconnected clients. Returns outcomes to forward.
    pub fn tick(&mut self, now: Instant) -> Vec<BatchOutcome> {
        let _ = now;
        unimplemented!("owner: commands agent")
    }

    /// A client disconnected: auto-commit its txns, start gesture grace, drop its dedupe cache.
    pub fn on_disconnect(&mut self, client: ClientId, now: Instant) -> Vec<BatchOutcome> {
        let _ = (client, now);
        unimplemented!("owner: commands agent")
    }
}
