//! Schema mirrors of wire types owned by other crates (`lux-core`, `lux-commands`,
//! `lux-persist`).
//!
//! The protocol's TypeScript (specta) and JSON Schema (schemars) are generated from Rust
//! types (01 §10.2). The engine-side types that travel on the wire — `CommandEnvelope`,
//! `DocPatch`, `ApplyResult`, `Diagnostic`, `ClientKind`, … — live in crates that do not
//! depend on specta, and the orphan rule forbids implementing `specta::Type` for them here.
//! This module therefore declares **serde-identical mirrors**, used only for schema and TS
//! generation; the server always (de)serializes the real types.
//!
//! Drift is caught by the `conformance` tests below: each mirror must round-trip the JSON of
//! representative values of the real type byte-for-byte (`real → JSON → mirror → JSON`), so
//! a field added, renamed or re-tagged on the real type fails the build's tests. Document
//! content (`value`s, entity payloads in subsystem commands) stays `unknown` in TS: it is
//! canonical document JSON, described by the document JSON Schema (`schema.get
//! {part:"document"}`).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta_typescript::{Number, Unknown};

/// Mirror of `lux_core::rt::event::ClientKind` (01 §6.5).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClientKind {
    /// Desktop Studio.
    Studio,
    /// Studio in a browser.
    StudioWeb,
    /// Show-mode Studio.
    StudioShow,
    /// Remote control surface.
    Remote,
    /// AI agent (MCP).
    Agent,
    /// AI co-pilot (in-process).
    #[serde(rename = "copilot")]
    CoPilot,
    /// OSC client.
    Osc,
    /// Script / CLI.
    Script,
}

/// Mirror of `lux_core::Severity`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub enum Severity {
    /// Informational.
    Info,
    /// Warning.
    Warning,
    /// Error.
    Error,
}

/// Mirror of `lux_core::Diagnostic`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Diagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable machine-readable code (`E0201`, `W0830`, …).
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// `DocPath` (or file path) to highlight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Related locations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related: Vec<String>,
    /// Epoch of the compile that produced it.
    #[serde(default)]
    #[specta(type = Number)]
    pub epoch: u64,
    /// Source span inside the target's text (shader nodes, 02 §10.3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span: Option<SourceSpan>,
}

/// Mirror of `lux_core::SourceSpan`: 1-based line, 1-based UTF-16 column, UTF-16 length.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SourceSpan {
    /// 1-based line.
    pub line: u32,
    /// 1-based UTF-16 column.
    pub col: u32,
    /// Length in UTF-16 code units (0 = point).
    pub len: u32,
}

/// Mirror of `lux_commands::Origin` (01 §6.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Origin {
    /// Client id.
    pub client: u32,
    /// Client kind.
    pub kind: ClientKind,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Agent session ULID (undo scope `"mine"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// Mirror of `lux_commands::PatchOrigin` (07 R1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchOrigin {
    /// Originating client.
    pub client: u32,
    /// Its kind.
    pub kind: ClientKind,
    /// Undo label of the batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The originating envelope's `seq`; only sent to the originating client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub seq: Option<u64>,
}

/// Mirror of `lux_commands::PatchOp` (RFC 6902).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PatchOp {
    /// Add.
    Add {
        /// JSON Pointer.
        path: String,
        /// Value.
        #[specta(type = Unknown)]
        value: Value,
    },
    /// Remove.
    Remove {
        /// JSON Pointer.
        path: String,
    },
    /// Replace.
    Replace {
        /// JSON Pointer.
        path: String,
        /// Value.
        #[specta(type = Unknown)]
        value: Value,
    },
    /// Move.
    Move {
        /// Source pointer.
        from: String,
        /// Destination pointer.
        path: String,
    },
    /// Copy.
    Copy {
        /// Source pointer.
        from: String,
        /// Destination pointer.
        path: String,
    },
    /// Test.
    Test {
        /// JSON Pointer.
        path: String,
        /// Expected value.
        #[specta(type = Unknown)]
        value: Value,
    },
}

/// Mirror of `lux_commands::DocPatch`: the `doc.patch` notification params (01 §10.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct DocPatch {
    /// Rev after the patch.
    #[specta(type = Number)]
    pub rev: u64,
    /// Rev the patch applies to (gap detection).
    #[specta(type = Number)]
    pub base_rev: u64,
    /// Who caused it.
    pub origin: PatchOrigin,
    /// Operations.
    pub ops: Vec<PatchOp>,
    /// Ops outside the subscription's prefixes were dropped (rev still advances).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub filtered: bool,
}

/// Mirror of `lux_commands::SetProperty`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SetProperty {
    /// Target `DocPath`.
    pub path: String,
    /// New value (canonical JSON of the property).
    #[specta(type = Unknown)]
    pub value: Value,
    /// Compare-and-set precondition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Unknown>)]
    pub expect: Option<Value>,
}

/// Mirror of `lux_commands::Command` (01 §6.1). `set` is typed; the subsystem commands'
/// `args` are `{op: "...", ...}` objects described by the commands JSON Schema.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", content = "args", rename_all = "snake_case")]
pub enum Command {
    /// Generic property write.
    Set(SetProperty),
    /// Ordered-collection edit (`{op: "insert"|"remove"|"move", list, …}`).
    ListOp(#[specta(type = Unknown)] Value),
    /// Project settings / metadata.
    Project(#[specta(type = Unknown)] Value),
    /// Stage edits (03).
    Stage(#[specta(type = Unknown)] Value),
    /// Graph edits (02).
    Graph(#[specta(type = Unknown)] Value),
    /// Mixer edits (05).
    Mixer(#[specta(type = Unknown)] Value),
    /// Asset registry edits (06).
    Asset(#[specta(type = Unknown)] Value),
    /// Opaque extension command.
    Extension {
        /// Namespace.
        ns: String,
        /// Payload.
        #[specta(type = Unknown)]
        cmd: Value,
    },
}

/// Mirror of `lux_commands::UndoPolicy`.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UndoPolicy {
    /// Record an undo entry.
    #[default]
    Record,
    /// Do not record.
    Skip,
}

/// Mirror of `lux_commands::GroupRef`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupRef {
    /// Open gesture.
    Gesture(#[specta(type = Number)] u64),
    /// Open transaction.
    Txn(#[specta(type = Number)] u64),
}

/// `cmd.apply` params: mirror of `lux_commands::CommandEnvelope` without `client` (filled by
/// the server from the connection, never read from the wire).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct CommandEnvelope {
    /// Per-client monotonic sequence number (dedupe key; 0 = no dedupe).
    #[specta(type = Number)]
    pub seq: u64,
    /// Commands, applied atomically.
    pub commands: Vec<Command>,
    /// Undo label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Undo policy.
    #[serde(default)]
    pub undo: UndoPolicy,
    /// Gesture / transaction group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupRef>,
    /// Optimistic-concurrency precondition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub base_rev: Option<u64>,
    /// Validate only.
    #[serde(default)]
    pub dry_run: bool,
    /// Apply geometry commands to locked props anyway (03 §16.4). Without it, a transform,
    /// model or parent edit of a locked prop fails with the validation reason `locked`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub force: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde `skip_serializing_if` signature
const fn is_false(b: &bool) -> bool {
    !*b
}

/// Mirror of `lux_commands::ApplyResult`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ApplyResult {
    /// Rev after the batch.
    #[specta(type = Number)]
    pub rev: u64,
    /// Server-generated ids (ULID text), in creation order.
    #[serde(default)]
    pub created: Vec<String>,
    /// Undo entry recorded into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<Number>)]
    pub undo_entry: Option<u64>,
    /// Warnings / dry-run diagnostics.
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

/// Mirror of `lux_commands::undo::UndoScope`.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UndoScope {
    /// Newest entry.
    #[default]
    Global,
    /// Caller's newest entry (selective, not redoable).
    Mine,
}

/// Mirror of `lux_commands::undo::HistoryItem`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct HistoryItem {
    /// Entry id.
    #[specta(type = Number)]
    pub id: u64,
    /// Label.
    pub label: String,
    /// Origin.
    pub origin: Origin,
    /// Unix ms.
    #[specta(type = Number)]
    pub at_ms: u64,
    /// In the redo stack.
    pub redo: bool,
}

/// Mirror of `lux_commands::GestureBegin` (`gesture.begin` params).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GestureBegin {
    /// Client-chosen gesture id.
    #[specta(type = Number)]
    pub gesture: u64,
    /// Live parameter paths.
    pub paths: Vec<String>,
}

/// Mirror of `lux_commands::GestureBeginResult`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GestureBeginResult {
    /// Per path: now owned by the caller.
    pub owned: Vec<bool>,
    /// Clients whose gestures were preempted.
    pub preempted: Vec<u32>,
}

/// Mirror of `lux_commands::GestureEnd` (`gesture.end` params).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GestureEnd {
    /// Gesture id.
    #[specta(type = Number)]
    pub gesture: u64,
    /// Commit to the document (one undo entry) or only release.
    pub commit: bool,
    /// Final values per path (else the last live value).
    #[serde(default, rename = "final")]
    #[specta(type = std::collections::BTreeMap<String, Unknown>)]
    pub final_values: std::collections::BTreeMap<String, Value>,
}

/// Mirror of `lux_commands::TxnAbortReport`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TxnAbortReport {
    /// Commands reverted.
    pub reverted: u32,
    /// Commands that could not be reverted.
    pub unreverted: Vec<Command>,
}

/// Mirror of `lux_persist::SaveFormat`.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SaveFormat {
    /// `.lux` directory.
    #[default]
    Dir,
    /// `.lux` zip.
    Zip,
}

/// Mirror of `lux_persist::OpenOpts`.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(default)]
pub struct OpenOpts {
    /// Take over a fresh lock held by another engine.
    pub force: bool,
    /// Open read-only.
    pub read_only: bool,
    /// Verify every embedded blob's sha256.
    pub full_verify: bool,
}

/// Mirror of `lux_persist::SaveOpts`.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
#[serde(default)]
pub struct SaveOpts {
    /// Run asset GC after the save.
    pub gc: bool,
    /// Write `.gitignore` / `.gitattributes` if absent.
    pub vcs_files: bool,
    /// Rewrite every file.
    pub force_all: bool,
    /// Container format for `save_as`.
    pub format: SaveFormat,
}

/// Mirror of `std::time::Duration`'s serde form.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct Duration {
    /// Whole seconds.
    #[specta(type = Number)]
    pub secs: u64,
    /// Nanoseconds.
    pub nanos: u32,
}

/// Mirror of `lux_persist::SaveReport` (`project.save` result, `project.saved` payload).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct SaveReport {
    /// Save id (ULID).
    pub save_id: String,
    /// Rev saved.
    #[specta(type = Number)]
    pub rev: u64,
    /// Files written.
    pub files_written: u32,
    /// Files deleted.
    pub files_deleted: u32,
    /// Bytes written.
    #[specta(type = Number)]
    pub bytes: u64,
    /// Wall time.
    pub duration: Duration,
}

/// Mirror of `lux_persist::recovery::RecoveryChoice`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryChoice {
    /// Replay snapshot + journal.
    Recover,
    /// Ignore the autosave.
    OpenSaved,
    /// Recover into a copy next to the project.
    KeepBoth,
}

#[cfg(test)]
mod conformance {
    //! Each mirror must reproduce the real type's JSON exactly.
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;

    use lux_commands::undo::HistoryItem as RealHistoryItem;
    use lux_commands::{
        ApplyResult as RealApply, ClientId, Command as RealCommand, CommandEnvelope as RealEnv,
        DocPatch as RealPatch, GestureBegin as RealGb, GestureBeginResult as RealGbr,
        GestureEnd as RealGe, GestureId, GroupRef as RealGroup, Origin as RealOrigin,
        PatchOp as RealOp, PatchOrigin as RealPatchOrigin, TxnAbortReport as RealAbort,
        UndoEntryId, UndoPolicy as RealPolicy,
    };
    use lux_core::rt::event::ClientKind as RealKind;
    use lux_core::{DocRev, Epoch, Severity as RealSeverity};
    use serde::Serialize;
    use serde::de::DeserializeOwned;
    use serde_json::json;

    use super::*;

    /// `real → JSON → mirror → JSON` must be the identity on the JSON text.
    fn same<M: Serialize + DeserializeOwned>(real: &impl Serialize) {
        let a = serde_json::to_value(real).unwrap();
        let m: M =
            serde_json::from_value(a.clone()).unwrap_or_else(|e| panic!("mirror rejects {a}: {e}"));
        assert_eq!(serde_json::to_value(&m).unwrap(), a);
    }

    /// As [`same`] for envelopes: `client` is serialized by the real type but never read from
    /// the wire, so it is not part of the mirror.
    fn same_env(real: &RealEnv) {
        let mut a = serde_json::to_value(real).unwrap();
        if let Some(m) = a.as_object_mut() {
            m.remove("client");
        }
        let m: CommandEnvelope = serde_json::from_value(a.clone()).unwrap();
        assert_eq!(serde_json::to_value(&m).unwrap(), a);
    }

    fn origin() -> RealOrigin {
        RealOrigin {
            client: ClientId(4),
            kind: RealKind::StudioWeb,
            user: Some("ana".into()),
            session: Some(lux_commands::AnyId::from_u128(7)),
        }
    }

    #[test]
    fn client_kinds_and_diagnostics() {
        for k in [
            RealKind::Studio,
            RealKind::StudioWeb,
            RealKind::StudioShow,
            RealKind::Remote,
            RealKind::Agent,
            RealKind::CoPilot,
            RealKind::Osc,
            RealKind::Script,
        ] {
            same::<ClientKind>(&k);
        }
        let mut d = lux_core::Diagnostic::new(RealSeverity::Warning, "W0001", "careful");
        same::<Diagnostic>(&d);
        d.target = Some("/stage".into());
        d.related = vec!["/a".into()];
        d.epoch = Epoch(9);
        same::<Diagnostic>(&d);
        d.span = Some(Box::new(lux_core::SourceSpan {
            line: 3,
            col: 7,
            len: 2,
        }));
        same::<Diagnostic>(&d);
        same::<Origin>(&origin());
        same::<Origin>(&RealOrigin::system());
    }

    fn commands() -> Vec<RealCommand> {
        serde_json::from_value(json!([
            {"kind": "set", "args": {"path": "/project/name", "value": "x"}},
            {"kind": "set", "args": {"path": "/project/name", "value": "y", "expect": "x"}},
            {"kind": "list_op", "args": {"op": "move", "list": "/mixer/tracks", "from": 0, "to": 1}},
            {"kind": "mixer", "args": {"op": "remove_track", "track": "01JFG000000000000000TR0001"}},
            {"kind": "extension", "args": {"ns": "com.x", "cmd": {"a": 1}}}
        ]))
        .unwrap()
    }

    #[test]
    fn envelopes_and_results() {
        for c in commands() {
            same::<Command>(&c);
        }
        let mut env: RealEnv =
            serde_json::from_value(json!({"seq": 3, "commands": [], "dry_run": true})).unwrap();
        same_env(&env);
        env.commands = commands();
        env.label = Some("L".into());
        env.undo = RealPolicy::Skip;
        env.group = Some(RealGroup::Gesture(GestureId(5)));
        env.base_rev = Some(DocRev(11));
        same_env(&env);
        env.group = Some(RealGroup::Txn(lux_commands::TxnId(2)));
        same_env(&env);
        env.force = true;
        same_env(&env);
        let r = RealApply {
            rev: DocRev(5),
            created: vec![lux_commands::AnyId::from_u128(1)],
            undo_entry: Some(UndoEntryId(3)),
            diagnostics: vec![lux_core::Diagnostic::new(RealSeverity::Info, "I1", "m")],
        };
        same::<ApplyResult>(&r);
        same::<ApplyResult>(&RealApply::default());
    }

    #[test]
    fn patches() {
        let ops: Vec<RealOp> = serde_json::from_value(json!([
            {"op": "add", "path": "/a/b", "value": {"x": 1}},
            {"op": "remove", "path": "/a/~1b"},
            {"op": "replace", "path": "/c", "value": 2},
            {"op": "move", "from": "/l/0", "path": "/l/1"},
            {"op": "copy", "from": "/l/0", "path": "/l/2"},
            {"op": "test", "path": "/c", "value": 2}
        ]))
        .unwrap();
        for o in &ops {
            same::<PatchOp>(o);
        }
        let mut p = RealPatch {
            rev: DocRev(2),
            base_rev: DocRev(1),
            origin: RealPatchOrigin {
                client: ClientId(1),
                kind: RealKind::Studio,
                label: Some("Set".into()),
                seq: Some(9),
            },
            ops,
            filtered: false,
        };
        same::<DocPatch>(&p);
        p.filtered = true;
        p.origin.seq = None;
        p.origin.label = None;
        same::<DocPatch>(&p);
    }

    #[test]
    fn history_gestures_txns() {
        same::<HistoryItem>(&RealHistoryItem {
            id: UndoEntryId(1),
            label: "Set name".into(),
            origin: origin(),
            at_ms: 1_700_000_000_000,
            redo: true,
        });
        let path: lux_model::ParamPath = "/mixer/master/intensity".parse().unwrap();
        same::<GestureBegin>(&RealGb {
            gesture: GestureId(3),
            paths: vec![path.clone()],
        });
        same::<GestureBeginResult>(&RealGbr {
            owned: vec![true, false],
            preempted: vec![ClientId(2)],
            taken: Vec::new(),
        });
        let mut final_values = HashMap::new();
        final_values.insert(path, json!(0.5));
        same::<GestureEnd>(&RealGe {
            gesture: GestureId(3),
            commit: true,
            final_values,
        });
        same::<TxnAbortReport>(&RealAbort {
            reverted: 2,
            unreverted: commands(),
        });
        for s in [
            lux_commands::undo::UndoScope::Global,
            lux_commands::undo::UndoScope::Mine,
        ] {
            same::<UndoScope>(&s);
        }
    }

    #[test]
    fn persistence_types() {
        same::<OpenOpts>(&lux_persist::OpenOpts {
            force: true,
            read_only: false,
            full_verify: true,
        });
        same::<SaveOpts>(&lux_persist::SaveOpts {
            gc: true,
            vcs_files: false,
            force_all: true,
            format: lux_persist::SaveFormat::Zip,
        });
        for c in [
            lux_persist::recovery::RecoveryChoice::Recover,
            lux_persist::recovery::RecoveryChoice::OpenSaved,
            lux_persist::recovery::RecoveryChoice::KeepBoth,
        ] {
            same::<RecoveryChoice>(&c);
        }
        let report = lux_persist::SaveReport {
            save_id: lux_commands::AnyId::from_u128(3),
            rev: DocRev(4),
            files_written: 2,
            files_deleted: 1,
            bytes: 99,
            duration: std::time::Duration::from_millis(1500),
            digest: lux_persist::ProjectDigest::default(),
        };
        same::<SaveReport>(&report);
    }
}
