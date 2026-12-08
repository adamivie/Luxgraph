//! Processor-level tests over the `examples/first-light` document: undo / redo exactness,
//! patch round-trips (P1), coalescing, dedupe, scoped undo, transactions and gestures.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod golden;
mod inline_at;
mod locks;
mod props;
mod scenarios;
mod stage_m1e;
mod subgraphs;

use std::time::Instant;

use lux_core::IdGen;
use lux_core::rt::event::ClientKind;
use lux_model::Document;
use serde_json::Value;

use crate::command::Command;
use crate::envelope::{ClientId, CommandEnvelope, Origin, UndoPolicy};
use crate::processor::{BatchOutcome, CommandProcessor, ProcessorConfig};
use crate::testutil::{AnyCatalog, demo_doc};
use crate::view;

pub(crate) const G1: &str = "01JFG000000000000000GR0001";
pub(crate) const G2: &str = "01JFG000000000000000GR0002";
pub(crate) const ND1: &str = "01JFG000000000000000ND0001";
pub(crate) const ND2: &str = "01JFG000000000000000ND0002";
pub(crate) const ND3: &str = "01JFG000000000000000ND0003";
pub(crate) const ND4: &str = "01JFG000000000000000ND0004";
pub(crate) const PR1: &str = "01JFG000000000000000PR0001";
pub(crate) const PR2: &str = "01JFG000000000000000PR0002";
pub(crate) const CT1: &str = "01JFG000000000000000CT0001";
pub(crate) const CT3: &str = "01JFG000000000000000CT0003";
pub(crate) const TR1: &str = "01JFG000000000000000TR0001";
pub(crate) const TR2: &str = "01JFG000000000000000TR0002";

pub(crate) fn processor() -> CommandProcessor {
    CommandProcessor::new(
        demo_doc(),
        ProcessorConfig::default(),
        IdGen::deterministic(7, 1_700_000_000_000),
    )
}

pub(crate) fn origin(client: u32) -> Origin {
    Origin {
        client: ClientId(client),
        kind: ClientKind::Studio,
        user: None,
        session: None,
    }
}

pub(crate) fn cmd(v: Value) -> Command {
    serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("bad command {v}: {e}"))
}

pub(crate) fn envelope(client: u32, seq: u64, commands: Vec<Command>) -> CommandEnvelope {
    CommandEnvelope {
        client: ClientId(client),
        seq,
        commands,
        label: None,
        undo: UndoPolicy::Record,
        group: None,
        base_rev: None,
        dry_run: false,
        force: false,
    }
}

/// Apply as client `client` (Studio) at `now`.
pub(crate) fn apply_at(
    p: &mut CommandProcessor,
    client: u32,
    seq: u64,
    commands: Vec<Command>,
    now: Instant,
) -> Result<BatchOutcome, crate::CmdError> {
    p.apply(
        envelope(client, seq, commands),
        &origin(client),
        &AnyCatalog,
        false,
        now,
    )
}

/// Everything observable about a document: the canonical view plus map iteration orders
/// (which the canonical JSON, a sorted map, does not show).
pub(crate) fn fingerprint(doc: &Document) -> String {
    let mut s = view::snapshot(doc).to_string();
    for (gid, g) in &doc.graphs {
        s.push_str(&format!("\n{gid}:"));
        for k in g.nodes.keys() {
            s.push_str(&format!(" n{k}"));
        }
        for k in g.edges.keys() {
            s.push_str(&format!(" e{k}"));
        }
    }
    s
}

/// Assert two documents are identical (value equality and observable order), ignoring `rev`.
pub(crate) fn assert_same(a: &Document, b: &Document) {
    let fa = fingerprint(a);
    let fb = fingerprint(b);
    if fa != fb {
        let (x, y): (Vec<_>, Vec<_>) = (fa.split(',').collect(), fb.split(',').collect());
        let i = x.iter().zip(&y).position(|(p, q)| p != q).unwrap_or(0);
        panic!(
            "documents differ near: {:?} vs {:?}",
            &x[i.saturating_sub(3)..(i + 3).min(x.len())],
            &y[i.saturating_sub(3)..(i + 3).min(y.len())]
        );
    }
    let mut a = a.clone();
    a.rev = b.rev;
    assert!(a == *b, "documents differ (fingerprints equal)");
}
