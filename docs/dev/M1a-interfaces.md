# M1a interfaces: crate placement, ownership and cross-crate contracts

Wave M1a ("engine backend + API", see `M1-plan.md` §3.1) is built by five parallel builders,
each identified by an **owner key**: `commands`, `persistence`, `compiler`, `api`, and
`supervisor`. This document fixes three things for them:

* where code lives;
* who owns which file;
* the Rust types they exchange.

The skeletons named here already exist and compile. Their bodies are
`unimplemented!("owner: <key> agent")`, and each skeleton crate or module carries
`#![allow(clippy::unimplemented)]`, following the M0 convention. Owners replace the bodies. They
may add private items freely. They change a public signature listed here only together with
this document.

Spec references use the form `01 §6.3` (document 01, section 6.3). Channel numbers `Cn` refer to
the channel table in 01 §9.

---

## 1. Crate map and placement decisions

```
lux-core ─► lux-model ─► lux-commands ─► lux-persist ─► lux-api ─► lux-engine (bin)
                 │              │                                    ▲
                 └──────────────┴── (stage, graph, mixer, show, output, …) ──┘
```

| Crate | Status | Owner(s) | Purpose |
|---|---|---|---|
| `lux-commands` | **new** | commands | 01 §6 command layer: `Command`, envelopes, handlers, `DocPath`, RFC 6902 patches, canonical JSON view, undo log, transactions, gestures, `LiveOp`, the batch processor |
| `lux-persist` | **new** | persistence | 06 §16–§19: canonical writer, migrations, `ProjectStore`, `AssetStore`, journal, recovery, lock, persistence worker thread |
| `lux-api` | **new** | api | 01 §10/§11/§15/§21: wire types, `LuxError`, auth, LXB1 codec, the API ↔ Control boundary, the server |
| `lux-engine` | existing | compiler, api, supervisor (by module) | threads, Compiler, Graveyard, Control service, Preview thread, watchdog, CLI |
| `lux-model` | existing | (additive edits only) | `DirtySet` and `StageDirtyDetail`/`ArrDirtyDetail` (`dirty.rs`), `AssetRef` and friends (`doc/asset.rs`), `Document.assets` |

### Placement decisions

**D1. The command layer is its own crate.** The spec sketches it as `lux-model::command`; it
lives in `lux-commands` instead. This keeps `lux-model` data-only and I/O-free, and the processor
(dedupe, undo, transactions, gestures, patch generation) can grow without rebuilding every
subsystem.

**D2. `lux-commands` does not depend on `lux-graph`.** Handlers need node-type metadata. They get
it through the `NodeCatalog` trait (`handler.rs`), which `lux-engine` implements over
`NodeRegistry` (`service::RegistryCatalog`). This avoids a dependency cycle once graph code wants
to issue commands.

**D3. No typed `Value` enum.** `SetProperty.value`/`expect`, `ListOp::Insert.item` and entity
payloads in subsystem commands are `serde_json::Value`. The value is in the canonical JSON
encoding of the target, typed at apply time by the property schema (01 §6.2). Live params use the
existing `ParamMetaRt::encode_json` path. This gives one encoding for wire, journal, MCP and
tests.

**D4. Untyped ids are `AnyId = lux_core::Id<()>`.**
* The ids covered are created ids, touched ids, `expect_id`, agent sessions, save ids and
  incident ids.
* They serialize as the 26-character ULID text.
* The `ulid` crate's serde feature is not used, because it needs `std` and `rand`, which
  `lux-core` deliberately disables.

**D5. `DirtySet` lives in `lux-model` (`dirty.rs`).** `lux-stage` consumes `StageDirtyDetail`,
and `lux-commands` produces the set. Putting it anywhere higher would create a cycle.

**D6. Persistence types live in `lux-persist`.** The spec sketches `lux-model::canon` and
`lux-model::migrate`; they live in `lux-persist`. The M0 read-only loader
(`lux_model::load_project`) stays as the reference parser until `ProjectStore::open` replaces it
in the engine. The persistence owner then unifies the layout constants (`lux_persist::layout`
and `lux_model::files`).

**D7. `lux-api` never depends on `lux-engine`.** The engine implements `lux_api::EngineHandle`
(`service::EngineLink`) and passes `Arc<dyn EngineHandle>` to `ApiServer::start`.
`PreviewFrame` (the Render → Preview payload) therefore lives in `lux-engine::preview_bus`.
`StreamFrame` (encoded bytes, the Preview → connection payload) lives in `lux-api`.

**D8. The Compiler, Graveyard, Control service, Preview thread and watchdog are `lux-engine`
modules.** They reference `CompiledShow`/`ShowSwap`, which are runtime aggregates over every
subsystem (M0 decision B), so they cannot sit lower in the graph.

**D9. OS real-time APIs go in `lux-core`.** These are the macOS time-constraint and App Nap
calls, Windows MMCSS, high-resolution timers and EcoQoS opt-out, and Linux rtkit. They are added
to `lux-core::rt::platform` (or a new `lux-core::rt::os` module) by the **supervisor** owner as an
additive change to a Foundation crate, and must be reported. Thread promotion already lives
there (`promote_current_thread`).

**D10. Output hot-swap stays inside `lux-output`.** That crate is owned by the **compiler**
owner for M1a, with additive changes only (§6).

---

## 2. Ownership (by file)

Every file has exactly one owner. A builder edits only files it owns. A change elsewhere must be
**minimal, additive, and reported** in the builder's final report under "cross-crate changes".

| Owner | Files |
|---|---|
| **commands** | `crates/lux-commands/**` (all); `crates/lux-engine/src/service/mod.rs` → `RegistryCatalog` impl only |
| **persistence** | `crates/lux-persist/**` (all); `crates/lux-model/src/doc/asset.rs`; `crates/lux-model/src/load.rs` and `files.rs` (only to unify with `lux-persist`) |
| **compiler** | `crates/lux-engine/src/compiler/**`, `compile.rs`, `show.rs`, `render.rs` (swap / readback write side), `readback.rs`, `output_thread.rs` (install / retire), `params.rs`; `crates/lux-model/src/dirty.rs`; `crates/lux-output/**` (incremental plan, `InstallPlan`, C30) |
| **api** | `crates/lux-api/**` (all); `crates/lux-engine/src/service/mod.rs` (except `RegistryCatalog`); `preview_bus.rs`; `preview.rs`; `apps/studio/src/gen/**` (generated TS) |
| **supervisor** | `crates/lux-engine/src/watchdog/**`, `supervisor.rs`, `engine.rs`, `control.rs`, `cli.rs`, `main.rs`, `signals.rs`, `telemetry.rs`, `offline.rs`; runtime discovery file; `lux-core` RT platform additions (D9) |

`crates/lux-engine/src/lib.rs` is shared. Each owner may add its own `pub mod` and `pub use`
lines. The root `Cargo.toml` follows the Foundation rule: add `[workspace.dependencies]`
entries only. The M1a-interfaces pass has already added `tokio`, `axum`, `specta`, `sha2`,
`crc32c`, `zip`, `lz4_flex`, `base64`, `subtle` and `tempfile`.

---

## 3. Interface types by crate

### 3.1 `lux-commands` (`crates/lux-commands/src`)

| File | Types / functions | Spec |
|---|---|---|
| `path.rs` | `DocPath(Vec<Seg>)`, `Seg { Key, Index, Append }`, `DocPathError`. RFC 6901 parse and display, serde as text, `starts_with`. **Implemented.** | 01 §5.2, §10.5 |
| `command.rs` | `Command` (`#[serde(tag="kind", content="args")]`, `#[non_exhaustive]`) with variants `Set`, `ListOp`, `Project`, `Stage`, `Graph`, `Mixer`, `Asset`, `Extension`; `SetProperty { path, value, expect }`; `ListOp { Insert, Remove, Move }`; `ProjectCommand`, `StageCommand`, `GraphCommand`, `MixerCommand`, `AssetCommand`; `Command::label()` | 01 §6.1 |
| `envelope.rs` | `ClientId(u32)` (0 = system), `GestureId`, `TxnId`, `UndoEntryId`, `AnyId`; `Origin { client, kind, user, session }`; `UndoPolicy`; `GroupRef { Gesture, Txn }`; `CommandEnvelope { client, seq, commands, label, undo, group, base_rev, dry_run }` (`client` is never deserialized: the API fills it); `ApplyResult { rev, created, undo_entry, diagnostics }` | 01 §6.3, §6.5 |
| `handler.rs` | `CommandHandler { type Cmd; fn apply(&self, &mut Document, &Cmd, &mut ApplyCx) -> Result<Applied, CmdError> }`; `ApplyCx { catalog, id_gen, origin, limits, strict, warnings }`; `Applied { inverse, dirty, changes, created, coalesce_key, touched }`; `Change { Upsert, Remove, ListInsert, ListRemove, ListMove }`; `NodeCatalog`; `DocLimits`; `ValidationReason`; `CmdError` | 01 §6.2, §6.4 |
| `patch.rs` | `PatchOp` (RFC 6902, `tag="op"`); `PatchOrigin { client, kind, label, seq }`; `DocPatch { rev, base_rev, origin, ops, filtered }` with `from_changes`, `apply`, `merge`, `filtered` (the last is implemented); `PatchError` | 01 §10.4, §10.5 |
| `view.rs` | `snapshot(&Document) -> Value`, `get(&Document, &DocPath, depth)`, `set(&mut Document, &DocPath, Value) -> old` (the `SetProperty` dispatch target). Top-level members: `/project`, `/stage`, `/graphs/{id}`, `/mixer`, `/assets/{id}` | 01 §10.5 |
| `undo.rs` | `UndoLog` (`record`, `seal`, `take_undo(scope, caller)`, `push_redo`, `take_redo`, `push_past`, `list`); `UndoEntry`; `RecordBatch`; `CoalesceKey`, `CoalesceKind`, `CoalesceState`; `UndoScope { Global, Mine }`; `UndoConfig` (2000 entries, 256 MiB, 800 ms window); `HistoryItem` | 01 §6.5, §6.6 |
| `txn.rs` | `TxnTable` (`begin`, `get`, `get_mut`, `close`, `expired`); `OpenTxn` (pre-txn O(1) snapshot for the fast abort path); `TxnAbortReport` | 01 §6.3 |
| `gesture.rs` | `GestureTable` (`begin`, `end`, `on_disconnect`, `expire`, `owned_by_other`); `GestureBegin`/`GestureBeginResult`/`GestureEnd` (wire params, `final` map); `GestureFinish { commands, release }` | 01 §5.5, §6.6 |
| `live.rs` | `LiveOp` (framework variants plus the `TransportOp` and `OutputOp` subsets; `#[non_exhaustive]`, so later waves add clip, scene, perf, cue, test pattern and scan ops); `SlotResolver` (engine-implemented: `LiveOp` → `ControlEvent`s) | 01 §5.4 |
| `processor.rs` | `CommandProcessor` (owns the live `Document`, `UndoLog`, `TxnTable`, `GestureTable`, the dedupe window and `IdGen`): `apply`, `undo`, `redo`, `txn_*`, `gesture_*`, `tick`, `on_disconnect`, `replace_document`; `ProcessorConfig`; `BatchOutcome { result, patch, dirty, history_changed, journal, deduped }` | 01 §6.3 |
| `handlers/mod.rs` | `dispatch(doc, cmd, index, cx)`, plus one submodule per top-level `Command` variant (the owner adds them) | 01 §6.2 |

**Contract between the processor and Control:**
* L1 authorization (`lux_api::auth::command_permissions` against the connection's `RoleGrant`)
  happens in the Control service *before* `CommandProcessor::apply`.
* The processor does no I/O and spawns no threads.
* Everything that has to be forwarded comes back in `BatchOutcome`:
  * the patch goes to API subscribers;
  * the dirt goes to `CompileScheduler::note_dirty`, and its value updates become
    `ControlEvent::SetDocValue`;
  * the journal envelope goes to `PersistJob::Journal`;
  * `history_changed` goes out as the `history.changed` notification.

### 3.2 `lux-model` additions (`crates/lux-model/src`)

| File | Types | Spec |
|---|---|---|
| `dirty.rs` | `DirtyClass` (bitflags `VALUE_ONLY` … `ASSETS`, bits 0–12); `DirtySet { classes, graphs, controllers, props, stage: StageDirtyDetail, arrangement: ArrDirtyDetail, value_updates: Vec<(ParamPath, Value)> }` with `merge`, `needs_compile`, `take_value_updates`; `StageDirtyDetail { geometry: BTreeSet<EmitterId>, topology, membership }`; `ArrDirtyDetail` (`#[non_exhaustive]`) | 01 §7.2, 03 SC-03-7, 06 SC-06-4 |
| `doc/asset.rs` | `Sha256` (lowercase hex serde), `AssetKind` (`#[serde(other)] Other`), `AssetStorage { Embedded, External { path_hint, quick_id } }`, `QuickId`, `AssetSource`, `AssetMeta`, `AssetRef` | 06 §16.7 |
| `document.rs` | `Document.assets: IdMap<AssetId, AssetRef>` (empty until the asset store fills it) | 01 §5.1 |

### 3.3 `lux-persist` (`crates/lux-persist/src`)

| File | Types / functions | Spec |
|---|---|---|
| `canon.rs` | `to_canonical_bytes<T: Serialize>` (rules C-1..C-8), `to_canonical_line` (compact, journal), `file_digest`, `project_digest` (C-9), `MAX_INLINE_WIDTH`; `Digest = Sha256`; `CanonError` | 06 §16.6 |
| `migrate.rs` | `FileMigration` (`kind`, `from`, `to`, `migrate`), `ProjectMigration` (`id`, `applies`, `migrate`, `after`); `MigrationRegistry` (`builtin()` is empty in M1: every kind is at 1.0; `validate`, `migrate_project`); `derive_id`; `ProjectTree`, `FileEntry`, `MigrateCx`, `MigrationReport`, `MigrateError` | 06 §17 |
| `layout.rs` | path constants, `autosave` names, `blob_path`, `snapshot_dir`, `journal_file`, `graph_file`; `KINDS` (current version per kind), `tag`/`tag_text`; `classify` → `PathClass`; `.gitignore` / `.gitattributes` content | 06 §16.1, §16.9, §19 |
| `codec.rs` | `encode_document` (Document → canonical `FileSet`), `decode_document` (ProjectTree → Document + repairs/diagnostics/quarantine) | 06 §16, §18.2 |
| `container.rs` | zip: `is_zip`, `read_project_json`, `extract` (zip-slip/bomb/symlink checks), `pack` (deterministic, atomic), `pack_to_vec` | 06 §16.10 |
| `store.rs` | `ProjectStore::{new, with_config, config, asset_store, open, create, save, save_as, close, encode, canonical_digest, write_snapshot, read_snapshot, recovery_candidates, load_recovery, new_untitled_autosave_dir, fallback_autosave_dir, untitled_candidates}`; `StoreConfig`, `LoadLimits`; `ProjectLocation { Dir, Zip }` (`root`, `user_path`, `lock_root`, `autosave_dir`); `OpenOpts`, `SaveOpts { gc, vcs_files, force_all, format }`, `SaveFormat`; `LoadedProject { doc, location, report, digest, recovery, read_only, lock, autosave_dir }` (not `Clone`: owns the lock); `LoadReport`, `SaveReport`, `ProjectDigest { project, files, quarantine, migrated_from }`; `LoadError` (06 §18.4 codes, `+ Migration`), `SaveError` (`+ Superseded, TargetExists`); `SavingMarker` | 06 §18 |
| `asset.rs` | `AssetStore` trait (`import`, `import_external`, `open`, `local_path`, `verify`, `relink`, `gc`); `FsAssetStore` (per project root); `VerifyMode`, `GcPolicy`, `GcReport`, `AssetError` (`code()`: W0810/W0811/W0812) | 06 §16.7 |
| `journal.rs` | `JournalHeader`, `JournalLine { rev, at, origin, undo, label, commands, crc }`, `JournalUndoTag`, `JournalWriter` (fsync every `journal_fsync_ms`), `read_journal`, `crc_hex` (CRC-32C) | 06 §19.2 |
| `recovery.rs` | `RecoveryCandidate`, `RecoveryChoice`, `RecoveryPlan::{replay, undo_tail}`, `ReplayReport`; autosave sessions (`session.json`: `begin_session`, `record_save`, `read_session`), clean marker, `snapshot.json` (`SnapshotInfo`), `candidates`, `prune_snapshots` | 06 §19.3–§19.4 |
| `lock.rs` | `ProjectLock::{acquire, heartbeat, release}`, `LockHolder`, `LockOutcome`, `read_holder`, `engine_instance_id` | 06 §18.5 |
| `template.rs` | `blank`, `instantiate` (built-in `Blank`) | 06 §16.11 |
| `tools.rs` | `check_project` → `CheckReport`, `fmt_project` → `FmtReport` (library side of `luxgraph project check/fmt`) | 06 §16.6 |
| `dirs.rs` | `data_dir`, `cache_dir` (`LUXGRAPH_DATA_DIR` / `LUXGRAPH_CACHE_DIR` override) | 06 §19.3 |
| `worker.rs` | `PersistWorker::{spawn, submit, events, shutdown}`; `PersistJob { Open, Save, SaveAs, BeginAutosave, Snapshot, Journal, Close, Shutdown }`; `PersistEvent { Opened, Saved, SavedAs, Snapshotted, Closed, Warning }`. Saves are latest-wins (older queued saves answer `Superseded`); the worker owns the open project's lock (heartbeat) and the journal. | 01 §16.6, 06 §18.3 |

### 3.4 `lux-api` (`crates/lux-api/src`)

| File | Types / functions | Spec |
|---|---|---|
| `error.rs` | `LuxError` (`tag="code"`, every 01 §21 variant) with `rpc_code()` and `http_status()` (implemented); `ConflictDetail`; `From<CmdError>` | 01 §21 |
| `proto.rs` | `PROTOCOL_MAJOR/MINOR`, `SUBPROTOCOL = "luxgraph.v1"`; `HelloParams`, `HelloResult`, `ClientInfo`, `HelloAuth`, `ResumeRequest`, `ResumeOutcome`; `EngineStatus`; `SafeModeReason { CrashLoop, Requested, RenderUnstable }`; `Topic` and `Delivery` (delivery class per topic) | 01 §10.2–§10.4, §10.7, §16.5 |
| `auth.rs` | `Permission` (string newtype plus constants); `Role` (with built-in permission sets); `RoleGrant::new` strips `safety.config` for Agent and CoPilot clients (implemented and tested); `command_permissions(&Command)`; `TokenVerifier` | 01 §15 |
| `control.rs` | `ControlRequest { client, origin, grant, body: RequestBody, reply: Option<oneshot> }`; `RequestBody` (all Control-bound methods); `ControlResponse`; `ProjectRequest`; `StreamSpec`, `StreamSink`, `StreamFrame`; `Outbound`; `ShowInfo`; `ReadbackSnapshot` + `TransportView`; `EngineHandle`; `submit` (try_send → `Busy`); `C5_CAPACITY = 4096` | 01 §9, §10 |
| `stream.rs` | `Lxb1Header::{encode, decode}`, `StreamKind` (1..7, `0x80` upload), `FrameFlags`, `Lxb1Error`, `HEADER_LEN`, `MAX_CHUNK`. **Implemented**, with a golden-bytes test. | 01 §10.8, §10.10 |
| `server.rs` | `DEFAULT_PORT = 7700`; `ServerConfig` (bind `127.0.0.1:7700`, auth mode, origins, limits, rates, upload dir), `AuthMode`, `ApiServer::{start(config, engine, auth: Arc<dyn TokenVerifier>), local_addr, client_count, stop}`, `ServerError` | 01 §10.1, §11, §15 |
| `session.rs`, `hub.rs`, `outbox.rs`, `dispatch.rs`, `rpc.rs` | WebSocket connection (hello/auth, dispatch, values streams, uploads, `live.set` coalescing); client registry and fan-out (patch coalescing, resume ring, topics, `live.state` at 30 Hz); per-client prioritized outbox (responses > reliable > latest-wins > lossy > stream frames; overflow sets lagging and sends `doc.reset{reason:"lag"}`); method table and permissions; JSON-RPC envelopes | 01 §10 |
| `rest.rs`, `metrics.rs` | REST routes and idempotency cache; Prometheus `/metrics` | 01 §11 |
| `schema.rs`, `wire.rs`, `curve.rs` | specta TS (`apps/studio/src/gen/{proto,compat,curves}.ts`, checked by `tests/generated.rs`, rewrite with `LUX_UPDATE_GEN=1`) and JSON Schema (`schema.get`, `GET /api/v1/schema`); wire mirrors of command/document types; curve formulas with golden vectors | 01 §5.2, §10.11 |
| `lxpg.rs` | LXPG pixel-geometry blob (`stage.pixel_geometry`) | 07 R2 |
| `discovery.rs` | `RuntimeFile` (`<runtime_dir>/luxgraph/engine-<port>.json`, mode 0600), `runtime_dir`, `SidecarAnnounce` | 01 §2.3, §18.3 |

### 3.5 `lux-engine` additions (`crates/lux-engine/src`)

| File | Owner | Types | Spec |
|---|---|---|---|
| `compiler/mod.rs` | compiler | `CompileConfig` (33 ms / 500 ms / 30 s); `CompileJobId`; `CompileReason`; `CompileJob { id, doc: Box<Document>, rev, dirty, epoch, render_hz, reason, cancel }`; `CompileOutcome { id, rev, result: Result<Box<ShowSwap>, CompileError>, duration, cancelled }`; `CompileScheduler::{note_dirty, poll, on_outcome, tick, next_deadline}`; `CompilerThread::{spawn, jobs, outcomes, shutdown}`; `C20_CAPACITY = 1` | 01 §7 |
| `compiler/graveyard.rs` | compiler | `Graveyard::{spawn, bury}`; `Tomb { Show, Swap }`; `GracePool<S>::{park, revive, expire}`; `GraceKey`; `GraceConfig` (60 s, 256 MiB) | 01 §7.6, C38 |
| `readback.rs` | compiler | `Readback` (preallocated; `with_capacity`, `to_snapshot`) | 01 §5.6, C8 |
| `preview_bus.rs` | api | `preview_bus(capacity) -> (PreviewInput, PreviewOutputs, Arc<PreviewTaps>)`; `PreviewTap`, `PreviewTaps` (atomic subscriber mask), `PreviewFrame` (preallocated, triple-buffered); `PreviewInput::{wants, write}` (Render side, no alloc/locks); `PreviewThread::{spawn(outputs, taps), sender, shutdown}` taking `PreviewCmd { Open, Update, Close, CloseClient, Shutdown }` | 01 §10.8, C9 |
| `service/mod.rs` | api | `EngineLink` (implements `EngineHandle`, with `ArcSwap` readback/show, atomic rev, outbound receiver); `RegistryCatalog` (implements `NodeCatalog`, owned by commands). `service/control.rs`: `ControlService::{new(requests, outbound, link, processor, catalog, host: Box<dyn ControlHost>, preview: Option<Sender<PreviewCmd>>), poll, run}`; `ControlHost` (engine hooks with defaults: `on_batch`, `live`, `status`, `project`, `graph_types`, `pixel_geometry`, `params_list`, `asset_import`, `tick`, `shutdown`); `NullHost`; `ProjectDone` | 01 §6.3, C5 |
| `backend.rs` | integration | `Backend::{start(&BackendOptions), run(duration), shutdown, addr, token, stop_flag, overrides, show}`; `BackendOptions { engine, serve, force_unlock, store: StoreConfig, autosave_interval, compile }`; `EngineHost` (the `ControlHost` of the serving engine); `show_info`, `pixel_geometry`, `params_list` (show → API facts); `AUTOSAVE_INTERVAL` (60 s). `run --serve/--port/--sidecar/--print-token` uses it; plain `run` keeps the M0 path | 01 §6–§9, §16, §18; 06 §18–§19 |
| `engine.rs` (integration additions) | integration | `EngineOptions::preview`; `prepare_document`; `Engine::{take_compiler, set_graveyard, take_preview, set_preview_sender, try_install, latest_readback, take_reset_request, restore_live, record_live, forget_live, show_cell, render_hz}`; `EngineError::{CompilerDetached, Persist}` | 01 §7, §16.4 |
| `show.rs` / `render.rs` | integration | `ShowSwap::taps: SwapTaps { preview, readback }` (replacement C9 / C8 buffers ride the swap when an epoch outgrows them); Render writes the master into the preview bus and the readback each frame | 01 §5.6, C8, C9 |
| `watchdog/mod.rs` | supervisor | `StallPolicy { Hold, FadeToBlack, Blackout }`; `ThreadRole`; `WatchedThread`; `WatchdogConfig`; `SupervisorEvent`; `RestartBudget` (3 per 60 s, implemented and tested); `BootRecord`, `BootJournal` (crash-loop rule implemented and tested; load/store left to the owner) | 01 §16 |

---

## 4. Threads and channels (M1a additions)

| Ch | Name | Kind | From → To | Payload | Bound | Full behaviour |
|---|---|---|---|---|---|---|
| C5 | `api_to_control` | crossbeam bounded MPSC | API tasks → Control | `lux_api::ControlRequest` + tokio `oneshot` reply | 4096 | API `try_send`; when full → `LuxError::Busy { retry_after_ms: 50 }` (see §5) |
| — | `control_outbound` | tokio mpsc bounded | Control → API hub task | `lux_api::Outbound` | 4096 | Control `try_send`; when full → every client is marked lagging, then `doc.reset {reason:"lag"}` |
| C8 | `readback` | triple_buffer → `ArcSwap` | Render → Control → API | `Readback` → `Arc<ReadbackSnapshot>` | 3 | n/a. Control republishes at ≤ 30 Hz via `EngineLink::publish_readback` |
| C9 | `preview_bus` | triple_buffer per tap | Render → Preview | `PreviewFrame` | 3 | n/a |
| — | `stream sinks` | tokio mpsc per connection | Preview → connection task | `StreamFrame` | 2 per stream | drop oldest (the seq gap is visible to the client) |
| C14 | `output_cmd_ring` | rtrb SPSC (exists) | Control → Output | `OutputCmd::InstallPlan(Box<OutputRtPackage>)` | 256 | Control retries |
| C20 | `compile_jobs` / `compile_results` | crossbeam bounded(1) / unbounded | Control ↔ Compiler | `CompileJob` / `CompileOutcome` | 1 / ∞ | latest-wins: Control holds pending dirt |
| C30 | `output_retired_ring` | rtrb SPSC | Output → Graveyard | retired `OutputRtPackage`, sockets | 8 | local overflow → `mem::forget` + counter |
| C38 | `grace_pool_keys` | crossbeam bounded | Graveyard ↔ Compiler | key-set snapshot / re-injection requests | 1024 | latest-wins |
| — | `persist_jobs` / `persist_events` | crossbeam bounded / unbounded | Control ↔ PersistWorker | `PersistJob` / `PersistEvent` | 64 / ∞ | `submit` gives back `Box<PersistJob>`; saves coalesce latest-wins |

New threads: **Compiler** (`lux-compiler`), **Graveyard** (`lux-graveyard`), **Persist**
(`lux-persist`), **Preview** (`lux-preview`) and the **API runtime** (tokio, `lux-api`). None of
them is real-time. Start and shutdown order follows 01 §3.4. The supervisor owner wires it in
`engine.rs`.

---

## 5. The API ↔ Control boundary (C5)

**Requests.** The API answers some methods without involving Control:
* `sys.ping`, `sub.*`, `schema.get`, `session.*`;
* hello authentication and per-connection subscription filters.

Everything else becomes a `ControlRequest` and is submitted with `lux_api::control::submit`
(`try_send`).
* **Deviation from 01 §9:** C5's "async send awaits" is replaced by `try_send` → `Busy`. This
  keeps every connection task non-blocking and matches 01 §16.1 (a stalled Control yields
  `Busy`).
* Notification-style `live.set` sets `reply: None`. Control reports async errors through
  `Outbound::ClientError` (at most 1/s per path).

**Authorization.** The API fills `client`, `origin` and `grant` from the connection; they are
never taken from the wire. Control re-checks command-level permissions with
`auth::command_permissions` (L1, 01 §15.2) before `CommandProcessor::apply`. Show lock is
checked there too.

**Replies.** Control answers with `ControlRequest::respond`. `oneshot::Sender::send` is
synchronous, so Control never awaits. The API serializes `ControlResponse` as the JSON-RPC
`result`, and `LuxError` as `{code: rpc_code(), message, data}`.

**Outbound.** Control pushes `Outbound` messages and the API hub task fans them out:
* `Patch(Arc<DocPatch>)`: the hub strips `origin.seq` for every client except the originator
  (07 R1), applies per-subscription prefix filters (`DocPatch::filtered`), and coalesces queued
  patches with `DocPatch::merge`.
* `ShowInstalled(Arc<ShowInfo>)`: produces `ctl.slots`, `stage.layout` and `telemetry.layout`.
* `Status`: produces `engine.status` (latest-wins).

**Reads without Control.**
* `EngineHandle::readback()` serves `live.state` and the `values` stream source.
* `show_info()` serves `params.list` metadata.
* `doc_rev()` serves hello and resume.
* `blackout(on)` writes the `OutputOverrides` atomics directly (01 §16.2), so blackout works even
  when Control is stalled.

**Streams.** `RequestBody::StreamOpen { stream_id, spec, sink }`:
1. The API allocates the stream id (per connection); Control forwards the open to the Preview thread.
2. The Preview thread updates `PreviewTaps`.
3. The Preview thread encodes frames once per distinct param set (`Lxb1Header` + lz4/delta).
4. It `try_send`s `StreamFrame`s into each subscribing connection's sink.

---

## 6. Compile, swap and output contract

1. **Value-only dirt** (`DirtyClass::VALUE_ONLY` and nothing else) never creates a `CompileJob`.
   Control sends `ControlEvent::SetDocValue` for each `value_updates` entry, using the installed
   show's `ParamTable` (01 §7.3).
2. **Scheduling.** `CompileScheduler::note_dirty` merges dirt. `poll` emits a job when:
   * no job is in flight, or the in-flight job's rev is older (it is then superseded: its
     cancel flag is set and its outcome is discarded by `on_outcome`);
   * and the gesture debounce has elapsed.
3. **Compiler thread.** Only the Compiler thread calls `ShowCompiler::compile`; Control never
   compiles in M1. The compile builds the full `ShowSwap`, including slot carry, state plan,
   runtimes and the output package. **The `ShowSwap` construction moves from Control (M0) to the
   Compiler.**
4. **Publish order on Control** (01 §7.1, S2):
   1. `OutputCmd::InstallPlan(pkg)` on C14, tagged with the new epoch. Output activates it when
      the first frame of that epoch arrives.
   2. `ArcSwap::store(show)`.
   3. Push the `ShowSwap` onto the swap ring.
   4. `EngineLink::publish_show` and `Outbound::ShowInstalled` / `Diag`.
5. **Retirement.**
   * Render returns the old swap halves through the retired ring → Control → `Graveyard::bury`.
   * Output returns the old `OutputRtPackage` and sockets through C30 to the Graveyard.
   * Superseded `Arc<CompiledShow>`s are buried after the epoch ack.
   * No real-time thread ever drops the last reference (`zero_alloc` test extended).
6. **Grace pool.** State objects of nodes removed by a compile are parked in the Graveyard's
   `GracePool` (60 s / 256 MiB). The Compiler sees the key set over C38 and asks for
   re-injection when an undo recreates the node with the same `StateKey`.
7. **`lux-output` changes (compiler owner, additive):**
   * an incremental per-device plan compile (only dirty `controllers` are rebuilt);
   * `OutputRtPackage` built on the Compiler thread instead of on Output (`rt_unchecked` is
     removed from the M0 path);
   * an `InstallPlan` handler that activates at its epoch, preserving per-device sequence
     numbers;
   * the C30 ring.

---

## 7. TypeScript and JSON Schema strategy

* **Protocol and framework types** derive `specta::Type` (TS) and `schemars::JsonSchema` (the
  JSON Schema served at `GET /api/v1/schema` and by `schema.get`). These are the `lux-api::proto`,
  `error`, `control` reply bodies, `stream` enums, and `lux-commands` envelope, patch, command
  and live types. The **api** owner adds the derives: the workspace already pins
  `specta = "=2.0.0-rc.28"`, so adding them is additive. A `#[cfg(test)]` exporter writes
  `apps/studio/src/gen/proto.ts` (+ `compat.ts`, `curves.ts`), and CI fails on drift.
* **Document content** stays canonical JSON on the wire (`doc.snapshot`, `doc.patch` values,
  entity payloads inside commands). It is typed in TS by JSON Schema until M1b decides whether to
  generate the whole document tree. `lux-model` gets **no** specta derives in M1a.
* `u64` fields that can exceed 2^53 (`DocRev`, `MonoNs`, `frame_time_ns`) are emitted as
  `number`. 06 C-5 shows the values stay below 2^53 in practice.

---

## 8. Cross-crate change rules for M1a builders

* **Additive only** outside your files:
  * new items, new `#[non_exhaustive]` variants, and new optional (`#[serde(default)]`)
    fields;
  * no renames;
  * no signature changes of M0 public APIs without updating every caller in the same change.
* **Report every such change** in your final report, with file and reason.
* **Foundation crates.**
  * `lux-core` additions: only the OS RT APIs (D9, supervisor) and any new
    `ControlEvent`/`RtEvent` variant that a builder needs (report it).
  * Root `Cargo.toml`: `[workspace.dependencies]` entries only.
* **Real-time rules are unchanged** (M0-interfaces §6). No allocation, lock, syscall or
  last-`Arc` drop on Render or Output. Anything that crosses into Render is preallocated by the
  Compiler (`Readback`, `PreviewFrame`, `ShowSwap` contents).

---

## 9. Test obligations per owner (summary of M1-plan exit criteria)

| Owner | Must add |
|---|---|
| commands | P1 patch round-trip proptest; `apply ∘ inverse = identity` proptest over every command; dedupe; coalescing rules 1–4; scoped-undo conflicts; txn abort with interleaved clients; gesture commit / cancel / disconnect |
| persistence | P-C1 canonical round-trip; golden canonical bytes; unchanged save writes 0 files; torn-save `W0830`; journal CRC and torn-tail replay (P-J); lock takeover; asset import dedupe and GC; dir and zip containers |
| compiler | latest-wins and debounce timing (virtual clock); value-only path without a compile; slot and state carry across recompiles; grace-pool revive; `zero_alloc` with a structural edit + swap; output `InstallPlan` activation at its epoch; C30 retirement |
| api | WS edit loop end to end (hello → snapshot → apply → patch → undo/redo); LXB1 golden fixtures for `pixels` (raw / lz4 / delta_lz4) and `values`; auth (token, Origin/Host, non-loopback without auth refused); backpressure (lagging → `doc.reset`); TS drift check |
| supervisor | stall-policy execution by Output (all three modes); Render panic restart within budget; crash-loop → safe mode; clean marker; runtime discovery file; CLI subcommands |

---

## 10. Deviations from the spec text (decided here)

| Spec | Says | M1a decision | Why |
|---|---|---|---|
| 01 §6.1 | `lux-model::command` | `lux-commands` crate | D1 |
| 01 §6.2 | `ApplyCx.registry: &NodeRegistry` | `ApplyCx.catalog: &dyn NodeCatalog` | D2: no `lux-graph` dependency |
| 01 §6.1 | `SetProperty.value: Value` | `serde_json::Value` | D3 |
| 06 §16.6, §17.2 | `lux-model::canon` / `migrate` | `lux-persist::canon` / `migrate` | D6 |
| 06 §17.2 | `MigrateCx.node_registry` | omitted in M1a (no node-type migrations exist yet); added with the first one | YAGNI, keeps `lux-persist` free of `lux-graph` |
| 01 §9 C5 | API side awaits `send` | `try_send` → `Busy` | §5 |
| 01 §5.4 | `LiveOp::Transport(TransportOp)` defined by 06 | M1a subset in `lux_commands::live::TransportOp` (mirrors `TransportOpTag`), `#[non_exhaustive]` | 06 wave owns the full enum later |
| 06 §18.1 | `ProjectStore { registry, assets: Arc<dyn AssetStore> }` | no `assets` field; `ProjectStore::asset_store(&location)` returns a per-project `FsAssetStore` | blobs live inside each project; one store serves many projects |
| 06 §18.1 | `save_as(doc, path)` | `save_as(doc, from: Option<&ProjectLocation>, path, opts) -> (SaveReport, ProjectLocation)` | embedded blobs must be copied from the old location; zip vs directory chosen by `SaveOpts::format` |
| 06 §18.5 | lock conflicts surface as `LoadError::Locked` | open falls back to read-only with `W0831`; `force` takeover reports `W0832`; worker autosave/journal failures report `W0833` (new codes) | open never fails for a lock; Studio shows the banner |
| 06 §19.1 | `snapshot.json` fields | adds `session` and per-file `files` digests; `.autosave/session.json` (`luxgraph/autosave-session@1.0.0`) records the last save per session | revs restart at 0 every open: "newer than saved" needs a session id, and hard-linking/verification needs per-file digests |
| 06 §16.10 | zip lock | `<cache_dir>/projects/<project_id>/.autosave/lock.json` | a zip cannot hold a lock; machine-local only |
| 06 §17.2 | unknown fields of newer-minor files are preserved | not preserved (W0821 says so) | model types have no `extra` maps in M1 |
| 01 §6.3 | `ControlHost::project` is synchronous | additive `ControlHost::{project_start, project_poll}` with `ProjectStart { Done(Box<ProjectDone>), Pending(token) }`: saves / opens run on the persistence worker and the service answers when it reports back (`project.*` has no request timeout) | Control never blocks on disk I/O |
| 06 §19.4 | Studio asks before recovering | the serving engine recovers an unclean autosave automatically at boot (headless policy); `project.recover` serves Studio for projects opened later. Journal lines carry `record` / `skip` only; replayed undo / redo lines are applied unrecorded | the headless engine has nobody to ask; exact undo-stack rebuild after recovery is a later wave |
| 06 §19.2 | journal fsync policy | the worker flushes the journal to the OS after every batch (new `JournalWriter::flush`) and fsyncs per `journal_fsync_ms`; Control flushes queued lines before each snapshot | a `kill -9` loses nothing that was acknowledged; an OS crash loses ≤ 1 s |
| 01 §16.4 | in-process restart | a restart-requested shutdown sends `PersistJob::Suspend` (journal flushed, lock released, **no** clean marker) so the restarted engine recovers the edits | keeps unsaved work across watchdog restarts |
