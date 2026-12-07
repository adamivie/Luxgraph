//! Multi-request transactions (01 §6.3): `txn.begin` / `txn.commit` / `txn.abort`.
//!
//! Envelopes with `group: Txn(id)` are applied immediately but recorded into one undo entry.
//! Idle timeout (120 s) and client disconnect auto-commit: work is never silently discarded.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use lux_core::DocRev;
use lux_model::Document;
use serde::{Deserialize, Serialize};

use crate::command::Command;
use crate::envelope::{ClientId, TxnId, UndoEntryId};

/// Result of `txn.abort`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TxnAbortReport {
    /// Number of commands reverted.
    pub reverted: u32,
    /// Commands that could not be reverted (another client deleted what the txn created);
    /// the txn is then committed as-is.
    pub unreverted: Vec<Command>,
}

/// An open transaction.
#[derive(Clone, Debug)]
pub struct OpenTxn {
    /// Owner.
    pub client: ClientId,
    /// Label.
    pub label: String,
    /// Pre-txn snapshot (O(1) imbl clone) and its rev, for the fast abort path.
    pub snapshot: Document,
    /// Rev at begin.
    pub rev_at_begin: DocRev,
    /// Undo entry accumulating the txn (once the first envelope landed).
    pub entry: Option<UndoEntryId>,
    /// Last activity.
    pub last_activity: Instant,
}

/// Open transactions, keyed by id.
#[derive(Debug, Default)]
pub struct TxnTable {
    open: HashMap<TxnId, OpenTxn>,
    next: u64,
    idle_timeout: Duration,
}

impl TxnTable {
    /// Empty table with the given idle timeout (spec default 120 s).
    #[must_use]
    pub fn new(idle_timeout: Duration) -> Self {
        Self {
            open: HashMap::new(),
            next: 1,
            idle_timeout,
        }
    }

    /// Open a transaction.
    pub fn begin(
        &mut self,
        client: ClientId,
        label: String,
        doc: &Document,
        now: Instant,
    ) -> TxnId {
        let _ = (client, label, doc, now, &mut self.open, self.next);
        unimplemented!("owner: commands agent")
    }

    /// Look up an open txn owned by `client`.
    #[must_use]
    pub fn get(&self, id: TxnId, client: ClientId) -> Option<&OpenTxn> {
        self.open.get(&id).filter(|t| t.client == client)
    }

    /// Look up mutably (the processor records the undo entry id / activity).
    pub fn get_mut(&mut self, id: TxnId, client: ClientId) -> Option<&mut OpenTxn> {
        self.open.get_mut(&id).filter(|t| t.client == client)
    }

    /// Remove a txn (commit or abort); the processor seals its undo entry or reverts it.
    pub fn close(&mut self, id: TxnId, client: ClientId) -> Option<OpenTxn> {
        if self.get(id, client).is_some() {
            self.open.remove(&id)
        } else {
            None
        }
    }

    /// Txns idle longer than the timeout, or owned by `disconnected` (to auto-commit).
    #[must_use]
    pub fn expired(&self, now: Instant, disconnected: Option<ClientId>) -> Vec<TxnId> {
        let _ = (now, disconnected, self.idle_timeout);
        unimplemented!("owner: commands agent")
    }
}
