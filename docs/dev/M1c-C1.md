# M1c C1: closing the M1 backlog (design and foundation)

Branch `claude/m1c-c1`, from `claude/m1c-b3` (B3: WGSL shader editor and Tauri shell, PR #14),
which sits on `main` after M1c A2, B1 and B2.

C1 closes every M1 item still open after A2, B2 and B3, so that the app is complete and
polished. This page is the plan. It does six things:

- takes stock of each backlog item against the code (§1);
- fixes the exact shapes: commands, streams, notifications, document paths (§2, §3);
- records the protocol, type and document additions already made in this step (§2);
- assigns every file to one owner key (§5);
- lists the tests and visual goldens each owner adds (§6, §7);
- records the deviations (§8).

**Owner keys.**

| Key            | Owns                                                                                                                                  |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------- |
| **engine**     | every Rust crate except `apps/studio/src-tauri`                                                                                       |
| **nodeeditor** | `apps/studio/src/views/graph/**`, `apps/studio/src/model/graph/**`, graph support in the mock engine, their specs (unit, e2e, visual) |
| **polish**     | every other Studio change in §4, the Tauri menu theme in `src-tauri`, and the controller add/adopt UI                                 |

**Skeleton convention** (as in B2 and B3):

- An unwritten body is `throw new Error('owner: <key> agent')` in TypeScript.
- In Rust it is `unimplemented!("owner: <key> agent …")`, behind
  `#[expect(clippy::unimplemented, reason = …)]` on the item or match arm.
- The workspace denies `clippy::unimplemented`, and the `expect` fails the lint once the body is
  written, so the attribute must be removed with the skeleton.
- No existing test reaches a skeleton. Each one is behind a wire shape that no client sends
  today: `at` non-empty, `materialize_converter`, the node preset commands, or `node_tap` with
  `at`. The Studio does not send these until the engine adds the matching feature (§2.1).

**User decisions that apply everywhere:**

- No brightness or strobe caps anywhere: telemetry, presets and the overlay never clamp a value.
- Users are unlimited: no cap on presets, subgraph depth or streams beyond the documented
  resource budgets, and every refusal names the resource.
- Not a clone: borrow from Jinx! (presets per effect), TouchDesigner (per-node cook times, the
  perform-mode overlay), Resolume (thumbnails everywhere), then go further. Kernel-level GPU
  attribution, subgraph-aware thumbnails and named refusals are examples of going further.

---

## 1. Inventory (state of each item at the start of C1)

| Item                                                | State in the code                                                                                                                                                                                                                                                                                                                                                            | What C1 adds                                                                                                                                                                                             |
| --------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **X1** graph commands inside inline subgraphs       | Graph commands resolve only `doc.graphs` (`view::graph_mut`). The Studio rewrites the inline graph and sends one `set_subgraph` per gesture (`model/graph/commands.ts` `editAt`), so every edit recompiles the whole subgraph. `node_tap` names document nodes only, so inner nodes have no thumbnails. Quick-fixes (`lux_engine::graph_fixes`) target document graphs only. | `GraphEdit { at, cmd }` on the wire. Native at-path handling with exact inverses, undo and a subgraph-only compile. `node_tap` gains `at`. Diagnostics and quick-fixes carry nested targets and `at`.    |
| **X2** `MaterializeConverter`                       | Missing. The Studio materializes with `add_node` + `connect`, which gives fresh ids, so converter state restarts (B2 deviation). Hidden converter ids are `hash(edge, tag)` (`lux_graph::autoconv`).                                                                                                                                                                         | `GraphCommand::MaterializeConverter {graph, edge}`, plus `NodeCatalog::materialize_converter`, which returns the derived chain.                                                                          |
| **X3** edge `conv` params                           | Not in M1 (the model says so). Not in the C1 list.                                                                                                                                                                                                                                                                                                                           | Nothing; stays a B2 deviation (§8).                                                                                                                                                                      |
| **X4** node preset store                            | Presets live in Studio prefs (`views/graph/panels/nodePresets.ts`, pref `graph.nodePresets`). The engine has `apply_node_preset` but no library.                                                                                                                                                                                                                             | `ProjectMeta.node_presets` (`/project/node_presets/{id}`), `save_node_preset` / `delete_node_preset`, persistence, and a one-time Studio migration from prefs.                                           |
| **X5** `telemetry_frames`                           | `FrameStats` with top-64 `NodeTiming` exists (`lux_core::rt::stats`). Render fills phases and CPU totals, but **not** per-node timings. `StreamKind::Telemetry = 7` exists, but no stream serves it. `telemetry.layout` (R9) is served, with empty `kernels[].nodes`.                                                                                                        | Per-node CPU timings on Render, allocation-free. GPU timestamp queries where supported, an honest "unavailable" otherwise. The kind-7 payload (done, §2.5). The stream, and `TelemetryInstance.origins`. |
| **X6** `ReplaceNodeType`, `PasteGraphFragment`      | Not needed (B2).                                                                                                                                                                                                                                                                                                                                                             | Nothing.                                                                                                                                                                                                 |
| **X7** preview-slot budget                          | `NODE_SLOTS = 8` engine-wide (`preview_bus.rs`), first come first served across sessions.                                                                                                                                                                                                                                                                                    | A per-session budget and a 16-slot pool. Refusals carry a message (dev 11).                                                                                                                              |
| **Dev 11** `Busy` without a message                 | `LuxError::Busy { retry_after_ms }` only.                                                                                                                                                                                                                                                                                                                                    | `message?: string` (done), filled by every resource refusal.                                                                                                                                             |
| **Dev 12** removed track's tap goes silent          | No end-of-stream notification.                                                                                                                                                                                                                                                                                                                                               | `stream.closed` notification (protocol done, hub delivery done). The engine emits it.                                                                                                                    |
| **Dev 14** live value racing a recompile is dropped | Render discards `live.set` / `clip.launch` events whose epoch is older than the running program.                                                                                                                                                                                                                                                                             | Control re-sends the affected values or launches when a program installs (§3.6).                                                                                                                         |
| Diagnostics with ULIDs                              | e.g. `graph 01JNG… (track 01JNG…) runs on the CPU` (`gpu_show.rs`), plus several `compile`/`node_tap` strings.                                                                                                                                                                                                                                                               | A naming helper. Every user-facing message names graphs, nodes, tracks and controllers.                                                                                                                  |
| GPU feedback history resets on recompile            | The GPU feedback buffer is recreated per install, so it starts black.                                                                                                                                                                                                                                                                                                        | Carry the buffer when the feedback pair's layout (extent, format, canvas) is unchanged.                                                                                                                  |
| Tap tempo undo spam                                 | Each tap's BPM estimate is its own `/project/settings/bpm` undo entry (`service/control.rs`).                                                                                                                                                                                                                                                                                | One coalesced entry per tap run.                                                                                                                                                                         |
| Controller add/adopt                                | `StageCommand::AddController` already takes a full `Controller` JSON (protocol, destination address, ports). There is no UI.                                                                                                                                                                                                                                                 | Studio UI only. No engine command is needed (§3.10).                                                                                                                                                     |
| Studio polish (A2 §5, B3 §6)                        | See §4.                                                                                                                                                                                                                                                                                                                                                                      | See §4.                                                                                                                                                                                                  |

---

## 2. Foundation done in this step (shared files, minimal and additive)

Everything builds. All existing tests pass (§9). The changes, file by file:

### 2.1 Protocol `lux-api` (minor bump 1.0 → 1.1)

- `proto::PROTOCOL_MINOR = 1`. The Studio's `PROTOCOL` is also `{1, 1}` (`net/protocol.ts`,
  test updated). Negotiation is `min(client, server)`, so minor-0 clients are unaffected.
- `proto::features` lists the C1 feature names. The engine adds each one to `SERVER_FEATURES`
  **only in the change that makes it work** (the A2 rule). The Studio gates on the negotiated
  set.

  | Feature                | Behaviour                                                                          |
  | ---------------------- | ---------------------------------------------------------------------------------- |
  | `graph.at.v1`          | `GraphEdit.at`, `NodeTapParams.at`, nested diagnostic targets and quick-fixes (X1) |
  | `graph.materialize.v1` | `materialize_converter` (X2)                                                       |
  | `node_presets.v1`      | `/project/node_presets`, `save_node_preset`, `delete_node_preset` (X4)             |
  | `telemetry.frames.v1`  | `stream.open {kind: "telemetry_frames"}` (X5)                                      |
  | `stream.closed.v1`     | `stream.closed` notifications (dev 12)                                             |

- `LuxError::Busy` gains `message?: string` (serde default, omitted when absent). Display
  becomes `busy, retry after N ms: <message>`. Constructors: `LuxError::busy(ms)` and
  `LuxError::busy_because(ms, msg)`. All 14 existing call sites now use `busy(ms)`, unchanged
  on the wire.
- `NodeTapParams.at: string[]` (default empty): the host chain of an inner node (X1).
- `TelemetryFramesParams { nodes = true, instances?: u32[], max_nodes = 64 }` (X5).
- `TelemetryInstance.origins: TelemetryNodeOrigin[]` (default empty = "all document nodes"),
  where `TelemetryNodeOrigin { at?: string[], node, edge? }` (X1/X5).
- `StreamClosedMsg { stream_id, kind, reason: "target_removed" | "project_closed" | "failed",
message }` (dev 12).
- `control::Outbound::StreamClosed { client, msg }`. The hub removes the stream from the
  connection, drops its queued frames and delivers `stream.closed` (implemented).
- `schema.rs` registers the new types. `apps/studio/src/gen/proto.ts` is regenerated.
- `stream::telemetry` (new, implemented and unit-tested): the kind-7 payload encoder and decoder
  (§2.5).
- `tests/generated.rs`: new Rust-generated fixture `fixtures/telemetry/telemetry_frames.{bin,json}`
  (two LXB1 messages and their decode as JSON) for the Studio's TS decoder.

### 2.2 Commands `lux-commands`

- `Command::Graph(GraphEdit)`, where `GraphEdit { at: SubgraphPath, #[serde(flatten)] cmd:
GraphCommand }`. On the wire `at` is a sibling of `op` and is omitted when empty, so the
  journal and wire bytes of every existing command are unchanged.
- `Command::graph(cmd)` builds a root-addressed command. All handler constructions use it.
- The two `undo.rs` overwrite patterns (`set_param`, `move_nodes`) match `at.is_empty()` only.
  Anything inside a subgraph is treated as structural for reordering, which is conservative and
  correct.
- `GraphHandler::Cmd = GraphEdit`. `at` empty → the existing path. Non-empty →
  `apply_graph_at`, a skeleton (**engine**, X1).
- `GraphCommand::MaterializeConverter { graph, edge }`, handler arm skeleton (**engine**, X2).
- `ProjectCommand::SaveNodePreset { preset, index? }` and `DeleteNodePreset { preset }`,
  handler arms skeleton (**engine**, X4).
- `NodeCatalog::materialize_converter(&Graph, EdgeId) -> Result<MaterializedChain, String>`
  (default `Err`), with `MaterializedChain { nodes, edges }` exported. Implemented over
  `lux_graph::autoconv` by **engine**.

### 2.3 Document `lux-model`

- `doc::preset::NodePreset { id, ty, name, tags (omitted if empty), values: {key: Json | null} }`
  (`JsonSchema`, round-trip test).
- `ProjectMeta.node_presets: IndexMap<PresetId, NodePreset>`: `#[serde(default,
skip_serializing_if = "IndexMap::is_empty")]`, JSON Schema as a map.
- Pre-C1 `project.json` loads with an empty library. An empty library is not written, so
  projects without presets keep their exact bytes. Order is preserved. Both have tests.
- `lux-persist::template` fills the field.

### 2.4 Engine (only what the type changes required)

- `shader_watch.rs`, `service/control.rs`, `tests/shader_commands.rs`: adapted to `GraphEdit` /
  `Command::graph`.
- `backend.rs`: `TelemetryInstance.origins: Vec::new()` (the engine fills it, X5).
- `node_tap.rs`: `NodeTapParams.at` non-empty reaches the skeleton `inline_tap_skeleton`
  (**engine**, X1).
- `Busy` call sites in `patch_service.rs`, `track_tap.rs`, `node_tap.rs`, `backend.rs`,
  `service/control.rs`: `LuxError::busy(ms)` (no behaviour change).

### 2.5 The `telemetry_frames` payload (implemented: `lux_api::stream::telemetry`)

```text
header (16 B): u8 version=1 | u8 gpu_timing | u8 gpu_lag | u8 0 | u16 record_count | u16 dropped
               | u32 frame_budget_ns | u32 0
record (72 B + 16 B × node_count):
  u64 frame | u32 epoch_lo | i32 wake_lateness_ns | u32 phase_ns[8] | u32 arr_ns
  | u32 cpu_render_ns | u32 gpu_frame_ns | u16 events_drained | u16 events_dropped
  | u16 flags | u16 node_count | u32 other_nodes_ns
  node: u32 instance | u32 node (bit 31 = fused GPU kernel id) | u32 cpu_ns | u32 gpu_ns
```

- `gpu_timing`: 0 CPU backend, 1 measured, 2 unsupported by the adapter, 3 disabled.
- "Not measured" is `0xFFFF_FFFF` (`GPU_NONE`), never 0. The encoder forces `GPU_NONE` for every
  GPU value unless `gpu_timing == 1`.
- GPU values of a record belong to frame `frame − gpu_lag`, because timestamp queries resolve 2
  frames late (01 §17.1).
- A message carries every frame since the previous one, at most 256. Older frames are dropped
  and counted in `dropped`.
- The node filter keeps the most expensive `max_nodes` entries by CPU + measured GPU time. The
  rest of the kept instances' CPU time goes to `other_nodes_ns`.

### 2.6 Studio (types only; shared files minimal)

- `src/net/protocol.ts`: `PROTOCOL.minor = 1`. `EngineClient.test.ts` is updated.
- `src/model/graph/commands.ts`: `GraphOp` gains `materialize_converter`. New
  `graphCommandAt(op, at)` (implemented, tested).
- `src/model/graph/nodePresetDoc.ts` (new): `NodePresetDoc`, `readNodePresets(view, ty?)`,
  `saveNodePresetCommand`, `deleteNodePresetCommand` (implemented, tested). Exported from
  `model/graph/index.ts`.

---

## 3. Designs

### 3.1 X1: graph commands inside inline subgraphs (**engine**, then **nodeeditor**)

**Wire.** `{"kind": "graph", "args": {"op": <op>, "graph": G, "at": [H1, …, Hn], …}}`.

- `graph` is always the document graph. `at` is the inline host chain, outermost first.
- Each `Hi` must be a subgraph node with `SubgraphRef::Inline` content in the graph reached
  through `H1..Hi-1`. A linked subgraph is edited in its library graph.
- Errors: `ValidationFailed { reason: dangling_id }` for an unknown host, and
  `type_mismatch "… is not an inline subgraph"` for a linked or empty one.

**Engine work.**

1. **Resolution.** In `view.rs`:
   - `graph_at(doc, g, &at) -> Result<&Graph, ValidationReason>`;
   - `graph_at_mut(doc, g, &at)`, copy-on-write through `Arc::make_mut` on the outer graph and
     `SubgraphRef::Inline` boxes;
   - `graph_path_at(g, &at) -> DocPath`, which is `/graphs/G/nodes/H1/subgraph/Inline/nodes/H2/…`
     (the path B2's `set` on inner params already uses).
2. **Handlers.** Every graph handler takes a `GraphLoc { graph, at: &[NodeId] }` instead of
   `GraphId`. `node_path` / `edge_path` / `graph_path` become `GraphLoc` methods, and
   `graph_mut(doc, g)` becomes `loc.graph_mut(doc)`. `apply_graph_at` then:
   - applies `cmd` with `loc`;
   - maps `forward` and every inverse `Command::Graph(e)` to `GraphEdit { at: cmd.at.clone(), .. }`
     (all inverses of a graph command are graph commands on the same graph);
   - rejects `add_graph` / `remove_graph` with `at`;
   - for `replace_graph` with `at`, replaces the inline graph (the payload id must equal it).

   The patch `changes` use the nested paths, so `doc.patch` carries RFC 6902 ops under the inline
   graph and the Studio mirror applies them as-is.

3. **Dirt and incremental compile.**
   - Live `set_param` inside an inline graph keeps the value fast path. Its `ParamPath` is the
     nested one (02 §21 item 2), which the param table already builds when it expands inline
     subgraphs; the `live` value comes from the catalog check as at the root.
   - Structural edits mark the outermost graph with a new `DirtySet` graph detail
     `SubgraphDirty { graph, at }`. The compiler's per-graph cache key gets the subgraph content
     hash, so only instances of that graph recompile.
   - Inside the expansion (`lux_model::doc::subgraph::expand`), expanded nodes of an unchanged
     inline graph keep their derived ids, so state carries over (02 §6.10). This is how "only that
     subgraph" is achieved: the other subgraphs' state and kernels are reused through the
     existing content-hash caches.
   - Test: `compile_stats().recompiled_nodes` contains only the changed subgraph's nodes.
4. **Coalescing.** `coalesce_key` ids include the `at` chain, so moves inside different subgraphs
   never merge. `undo.rs::overwrite_targets` builds nested paths for `set_param` / `move_nodes`
   with `at`, replacing today's conservative `at.is_empty()` guard.
5. **Thumbnails.** `NodeTapParams.at` resolves to the runtime node id:
   `derived_node_id(H1, derived_node_id(H2, … node))`, matching `expand`. `ParsedTap` keeps
   `(at, node)` for validation against the document and the runtime id for the compile.
   `validate` resolves the inline graph. Errors name the subgraph node by label, for example
   `node "Blur" is not inside subgraph "Glow FX"`.
6. **Diagnostics and quick-fixes.**
   - Compile diagnostics for expanded nodes map back from runtime id to document location
     (the expansion keeps a `runtime → (at, node)` table, also used for
     `TelemetryInstance.origins`).
   - `target` becomes the nested `DocPath`.
   - `graph_fixes` builds fixes with `GraphEdit::at(at, …)`, so fixes inside subgraphs are plain
     `cmd.apply` batches.
7. **Feature.** Add `graph.at.v1` to `SERVER_FEATURES` once 1–6 pass.

**Exactness.** The `lux-commands` proptest suite (`tests/props.rs`) gains an inline-subgraph
generator: a random graph whose subgraph nodes carry inline graphs up to depth 3, and random
commands addressed with random `at`. Properties:

- apply then undo equals the original document (`PartialEq` and canonical JSON);
- redo equals apply;
- the forward JSON round-trips.

**Studio (nodeeditor).**

- With `graph.at.v1`, `editAt` emits native ops via `graphCommandAt(op, target.chain)` instead of
  the `set_subgraph` rewrite, so each gesture sends the same ops as at the root and keeps one
  envelope per gesture.
- Without the feature, keep the rewrite (older engines).
- Thumbnails of inner nodes send `at: target.chain`.
- Quick-fix menus inside subgraphs are enabled when a diagnostic's `target` lies under the
  current target's pointer.
- The perf overlay maps entries through `origins` (§3.5).

### 3.2 X2: `materialize_converter` (**engine**, then **nodeeditor**)

**Command.** `{"op": "materialize_converter", "graph": G, "edge": E}`, with `at` allowed.

- The catalog computes the chain with the compiler's own pass:
  `lux_graph::autoconv::chain_for_edge(graph, registry, edge)`, split out of
  `insert_converters`. It returns the hidden nodes (ids `hash(edge, tag)`, params as inserted,
  `pos` between the endpoints) and the hidden edges (derived ids).
- The handler:
  - removes `E`;
  - adds the nodes in chain order, appended to the node order;
  - adds the edges, appended to the edge order;
  - returns `created` = node ids.
- Inverse: `[remove_nodes {nodes}, connect {edge: old E JSON, index: old edge index}]`, both with
  the same `at`. Undo restores the exact node and edge order, because the nodes were appended
  and the edge index is restored.
- Rejections:
  - the edge needs no converter node (free promotion, register converter):
    `type_mismatch "edge … needs no converter node"`;
  - a derived id already exists in the graph (materialized before):
    `duplicate_id`.
- Dirt: structural. Because the ids equal the hidden ones, `migrate_into` finds the state under
  the same `(instance, node)` key and `EdgeDetect`'s previous bit survives.
- Test: `materialize_keeps_converter_state`: run an `EdgeDetect` chain, materialize, and check
  the next frame's output equals the unmaterialized run.
- Feature `graph.materialize.v1`.

**Studio (nodeeditor).** With the feature, `EdgeInspector` "Materialize" sends
`materialize_converter` (one undo entry, labelled "Materialize converter"). Without it, it keeps
the B2 `add_node` + `connect` path.

### 3.3 X4: project node presets (**engine**, then **nodeeditor**)

**Document.**

- `/project/node_presets/{id}`: `NodePreset { id, ty, name, tags?, values }` in `project.json`
  (§2.3), in library order.
- Stays `luxgraph/project@1.0.0`. This follows the repository policy for additive fields with
  serde defaults (every kind is 1.0.0 in M1, `lux-persist::layout`). A minor bump would need a
  registered migration step and would mark every opened project dirty.
- **Migration test (engine):** an M0/M1 fixture `project.json` without the member loads, saves
  byte-identical, and round-trips a library of 3 presets.

**Commands.**

- `{"kind": "project", "args": {"op": "save_node_preset", "preset": {…}, "index"?: n}}`
  - `id` optional; a missing id is server-generated and the forward is rewritten.
  - `ty` must be known to the catalog, or be a `user.shader:` type present in the document.
  - Each value goes through `check_param` (L2/L3). There is no clamping beyond the param's
    declared range policy, and no caps.
  - `name` must be 1–256 bytes (`NODE_PRESET_NAME_MAX`).
  - An existing id is replaced and keeps its position unless `index` is given.
  - Inverse: replacing → `save_node_preset {old, index: old}`; adding → `delete_node_preset`.
- `{"op": "delete_node_preset", "preset": id}`. Inverse: `save_node_preset {old, index: old}`.
- Changes: `Change::Upsert /project/node_presets/{id}` or `Remove`.
- Dirt: none for the compile (UI data). The document is dirty for save.
- `apply_node_preset` is unchanged (the Studio sends the preset's values).
- Tests: unit tests per handler, and the props proptest gains preset commands
  (apply/undo/redo exact).
- Feature `node_presets.v1`.

**Studio (nodeeditor).**

- `NodePresetsMenu` reads `readNodePresets(view, ty)` and saves and deletes with the builders.
  Hover preview and Show-mode rules are unchanged (07 §8.9).
- **One-time migration from prefs:**
  - when: the feature is negotiated, the session can edit (not live-only, not show-locked), the
    pref `graph.nodePresets` is non-empty, and the project id is not in the pref
    `graph.nodePresets.migratedProjects`;
  - what: one envelope of `save_node_preset` × N (fresh ULIDs, label "Import node presets",
    one undo entry), skipping presets already present with equal `(ty, name, values)`;
  - then: add the project id to the marker.
  - The prefs library is never written again. It stays the read-only migration source, so a
    second project also receives the user's presets once and nothing is lost.
  - Graph presets with a single-node scope are still listed alongside, as in B2.

### 3.4 X7: per-session preview-slot budget (**engine**)

- `NODE_SLOTS` goes from 8 to **16** engine-wide.
- Each slot's triple buffer is sized to the stage pixel count at install (preallocated on
  Control when `stage.layout` changes, never on Render).
- 16 bounds the worst case at 2 M pixels to 16 × 3 × 32 MiB. The engine logs the preview
  memory at install, and the slot buffers are released when the last tap closes.
- **Budget per session** (API connection): at most **8 node taps per graph instance** (07 §8.6),
  where the instance is the resolved primary owner or the session's preview instance.
- **Fairness:** two Studios each get their full 8. A third session's open is refused only when
  the pool is full.
- The refusal is `Busy` with a message, `retry_after_ms: 1000`:
  - `every preview slot of this graph is in use by this Studio (8 of 8)`;
  - `all 16 preview slots are in use (FOH editor: 8, Lighting desk: 8)`, using display names
    from the hub.
- Re-opening a stream keeps its slot, as today.
- `NodeTapRegistry::open` takes a `SessionBudget { per_instance: 8 }` and counts by
  `(client, owner)`.
- Tests (`node_tap.rs` units):
  - two sessions × 8 succeed;
  - the 9th tap of one session is refused with the per-session message;
  - a third session is refused only when 16 are in use;
  - closing frees exactly one slot;
  - `close_client` frees all of a client's slots.
- The Studio keeps its "busy" chip and shows `error.message` in its tooltip (**nodeeditor**,
  `useNodeTaps.ts`).

### 3.5 X5: `telemetry_frames` and the per-node perf overlay (**engine**, then **nodeeditor**)

**Collection on Render (RT-safe, zero allocations).**

- **CPU.** The CPU executor reads `MonoNs::now()` at node boundaries. The clock is a
  `quanta`/`Instant`-free path already used by Render for phases.
- For each executed node or fused kernel it calls `stats.record_node(NodeTiming { instance,
node, cpu_ns, gpu_ns: GPU_NONE })` into the preallocated `FrameStats`. `record_node` is O(64),
  with no heap.
- A fused CPU kernel reports one entry with `node = KERNEL_BIT | kernel id`.
- Clock reads are gated by a `telemetry_nodes` flag in `RtState`, set by Control while at least
  one `telemetry_frames` stream wants nodes. Without subscribers, only phases are timed (today's
  cost).
- **GPU.**
  - When the adapter has `TIMESTAMP_QUERY` (and `TIMESTAMP_QUERY_INSIDE_PASSES` for
    per-dispatch timing), `GpuShow` allocates a ring of 3 query sets (2 timestamps per kernel
    dispatch, capacity = kernels of the installed show) and resolve buffers at install.
  - Render writes timestamps around each kernel dispatch and resolves them into a mapped
    staging buffer, read back 2 frames later (`gpu_lag = 2`).
  - Kernel times are recorded as `KERNEL_BIT | kernel` entries with `gpu_ns`, and
    `gpu_frame_ns` is the frame's span.
  - Without the feature, `gpu_timing = 2` (unsupported) and every GPU value is `GPU_NONE`.
    On the CPU backend, `gpu_timing = 0`. A config switch `telemetry.gpu_timestamps = false`
    gives `3`.
  - The `zero_alloc` test runs with a `telemetry_frames` subscriber and node timing on, on both
    backends (GPU skipped without an adapter; CI has lavapipe, which lacks timestamp queries,
    so it covers the "unsupported" path).
- `telemetry.layout` fills `kernels[].nodes` (fused node indices) and `origins` (inline host
  chain and converter edge per node index) from the compiled program's expansion table.

**Stream.**

- `stream.open {kind: "telemetry_frames", rate_hz ≤ 30 (clamped), params: TelemetryFramesParams}`.
- Control already drains C10 (`stats_ring`) into the telemetry aggregator. It also copies each
  `FrameStats` into a bounded per-stream ring (256), API side.
- The Preview/API task encodes with `stream::telemetry::encode` at the stream's rate (LXB1 kind 7,
  `epoch` = record epoch, `frame_time_ns` of the last record) and sends through the outbox as a
  lossy stream (latest message replaces an unsent one; the `dropped` count reports it).
- Permission: `telemetry.read` (viewer and up).
- Feature `telemetry.frames.v1`.
- Test: `lux-engine/tests/telemetry_frames.rs`. Open the stream over WS, run 30 frames, decode,
  and check:
  - frames are contiguous;
  - every node index exists in `telemetry.layout`;
  - the CPU sum of node entries plus `other_nodes_ns` is ≤ `phase_ns[graphs]` + 5 %;
  - `gpu_timing` is honest for the backend.

**Studio overlay (nodeeditor, 07 §8.8 R9).**

- `src/preview/telemetryFrames.ts`: a TS decoder of §2.5, tested against
  `fixtures/telemetry/telemetry_frames.{bin,json}`. Kept apart from `tests/node/lxb1-fixtures`,
  whose consumer handles only pixels and values.
- `views/graph/perf/`: an aggregator in a store. It keeps a per-`(instance, node)` EWMA
  (α = 0.1) of CPU and GPU ns, mapped to `NodeId` through `telemetry.layout` (+ `origins` for
  inner nodes and converter glyphs). It is reset on epoch change.
- `P` toggles the overlay, as does the toolbar "perf" chip (glow when on).
- Each node header shows `0.42 ms · 3 %` against `frame_budget_ns`, with a heat tint (green
  < 2 %, amber < 10 %, red ≥ 10 % or W0901).
- A fused kernel's nodes share a bracket outline, with time shown as "≈" (attributed in
  proportion to node count).
- GPU shows `GPU —` with the tooltip "GPU timing unavailable on this adapter" (2), "disabled"
  (3) or hidden (0).
- The stream opens only while the overlay is visible (rate 10 Hz, `instances` = the instances
  of the edited graph). The overlay never requests full profiling.
- The mock engine serves synthetic telemetry for e2e and goldens.

### 3.6 A2 deviations 11, 12, 14 (**engine**)

- **11. `Busy` carries a message.** The protocol is done (§2.1). Every resource refusal uses
  `busy_because`:
  - track taps: `all 8 track preview buffers are in use (tracks "Glow", "Bass", …)`;
  - node taps: as in X7;
  - persist queue: `the save queue is full`.

  Plain C5 back-pressure stays `busy(ms)`. The Studio shows `message` in busy chips and toasts
  (**nodeeditor** for thumbnails; **polish** for clip thumbnails in Perform).

- **12. Removed track's tap.**
  - On install, Control compares each open track tap's `track_id` and each node tap's target
    with the new document.
  - For a vanished target it closes the binding, frees the slot and sends
    `Outbound::StreamClosed { client, msg: { stream_id, kind, reason: "target_removed",
message: "Track \"Glow\" was removed" } }`, using the last known name from the previous
    document.
  - Project open or recover sends `project_closed` for every engine-side stream it ends.
  - Feature `stream.closed.v1`.
  - Test: `track_tap_a2.rs::removed_track_closes_its_stream`.
  - Studio: `EngineClient` routes `stream.closed` to the stream's handle, which ends with the
    reason. Perform's clip thumbnail stops retrying (**polish**), and node thumbnails clear
    (**nodeeditor**). The net routing in `src/net/streams.ts` is shared; **polish** owns it.
- **14. Live values racing a recompile.**
  - Control keeps `live_sent: HashMap<ParamPath, (Value, Epoch)>`, the latest value per path it
    sent to Render, cleared by `live.release`. It also keeps
    `launches_in_flight: Vec<(TrackId, slot, Epoch)>`.
  - When Render acknowledges a swap to epoch `E` (`RtEvent::Swapped`), Control re-resolves every
    `live_sent` entry with epoch < `E` against the new `ParamTable` and re-sends it with epoch
    `E`. A missing path is dropped with an `I`-level log naming the param. In-flight launches not
    visible in `live.state.session` are re-sent the same way.
  - Render's stale-epoch discard is unchanged (it protects slot indices). Values that do arrive
    in time are applied twice with the same value, which is idempotent.
  - Test: `clips_a2.rs::launch_during_recompile_is_not_lost` and
    `live_a2::set_during_recompile_lands`. Each issues the live op between `cmd.apply`
    (structural) and the swap, with a held compile through the test hook `CompilerGate`, then
    asserts the value is applied.
  - `clips_a2.rs` no longer needs to wait for the new epoch.

### 3.7 Diagnostics use names (**engine**)

- New `lux_engine::names::Names<'doc>`, with `graph(id)`, `node(graph, at, id)`, `track(id)`,
  `controller(id)` and `prop(id)`. Each returns `"Glow FX"`, falling back to
  `"<type> node"` / `"graph 3"` (1-based index) and **never** a bare ULID.
- All user-facing messages built in `gpu_show.rs`, `compile.rs`, `node_tap.rs`, `track_tap.rs`,
  `graph_fixes.rs` and the patch guardrails take it. Ids stay in `target` and `related`
  (machine-readable).
- Test: `diag_names.rs`. Compile the showcase project and assert no message matches
  `[0-9A-HJKMNP-TV-Z]{26}`.

### 3.8 GPU feedback history survives recompiles (**engine**)

- Feedback buffers in `lux-render/src/gpu/executor.rs` get a key: `(instance owner, feedback
pair id, extent, format, canvas id)`.
- On install, `GpuShow` moves buffers with an unchanged key from the old executor to the new one,
  the same carry-over as CPU state (`migrate_into`). A changed key starts black (documented).
- Test: `gpu_e2e::feedback_history_survives_a_param_recompile` (skips without an adapter).

### 3.9 Tap tempo: one undo entry per tap run (**engine**)

- `set_doc_bpm` from `TapTempo` sends its `/project/settings/bpm` command with
  `coalesce_key = (CoalesceKind::TapTempo, run id)`.
- The run id increments when `TapTempo` restarts a run (its restart rules: a gap > 2 s or an
  outlier reset), so a run of taps merges into one entry labelled "Tap tempo". The undo window
  is the existing coalescing window, extended while taps continue.
- Test: `mixer_ws` taps 8 times and expects exactly one history entry whose undo restores the
  pre-tap BPM. A pause and 4 more taps give a second entry.

### 3.10 Controller add/adopt (**polish**; no engine change)

`StageCommand::AddController` takes a full `Controller` JSON:

- name;
- `transport` (protocol and destination `ip:port`);
- ports with `output` payloads.

That is "adding a controller by address", so no new engine command is needed. Discovery stays
out of M1.

- **Add controller…** (Output mode, Devices panel header) opens a glass sheet with:
  - name;
  - protocol chips (Art-Net, sACN, DDP);
  - address (IPv4 or host; validated, port defaulted by protocol);
  - port count and universes per port, with start address;
  - colour order.

  It sends one envelope: `add_controller` with a client ULID, plus `set_ports`. The new device
  appears in Devices with state `Unknown` until outputs are armed.

- **Adopt** ("Add like this…", on a device card): pre-fills the sheet with that controller's
  transport and ports and an empty address, for identical boxes (e.g. a second WLED). Runs are
  not copied; patching stays explicit.
- Tests: `views/output` component tests (validation, envelope shape), mock-engine support for
  `add_controller`, an e2e step in `output.spec.ts`, and goldens (§7).

---

## 4. Studio work

### 4.1 Node editor (**nodeeditor**)

- **R9 per-node perf overlay** (§3.5): `views/graph/perf/*`, the `P` shortcut and toolbar chip,
  canvas header badges and heat tint, kernel brackets, GPU-unavailable state, low-FX parity (no
  glow animation).
- **Materialize** on converter glyphs (§3.2).
- **Structural edits and thumbnails inside inline subgraphs** (§3.1): `editAt` native path,
  thumbnails with `at`, quick-fixes in subgraphs.
- **Document node presets** (§3.3): `NodePresetsMenu` on `readNodePresets`, migration from
  prefs, `nodePresets.ts` reduced to the read-only legacy reader.
- **Shader editor layout** (B3 §6; the files are under `views/graph`, so this is nodeeditor,
  though the polish list names it):
  - the inspector opens 420 px wide when a shader node is selected (remembered per user);
  - a "Dock" button moves the editor to a bottom dock below the canvas (full width, resizable,
    remembered), so line starts are never hidden;
  - reflected **params render above** the problems list;
  - the problems list collapses to a one-line summary when empty.
- **Busy messages** in thumbnail chips (X7 / dev 11). `stream.closed` clears thumbnails.
- Mock engine: `GraphEdit.at`, `materialize_converter`, project node preset commands,
  synthetic `telemetry_frames`, `stream.closed`, `Busy.message`.

### 4.2 Polish (**polish**)

| Item                                             | Where                                                                                                           | Fix                                                                                                                                                                                                                                                                                                                                                                 |
| ------------------------------------------------ | --------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| StatusBanner title wraps narrowly with an action | `design/widgets/StatusBanner.tsx` (+ css)                                                                       | Grid layout `icon · text · action`: the title takes the free width (`minmax(0, 1fr)`), the action wraps under the text below 360 px, and the title never breaks per word. Widget test and `/design` banner matrix golden.                                                                                                                                           |
| Low-FX toast overlaps the engine chip popover    | `app/main.tsx`, the toast host in `shell`                                                                       | Toasts anchor above the status bar's right cluster. While a status-bar popover is open, the toast stack shifts left of it (popover rect from the shell's popover registry) or waits until it closes. Test: the toast rect does not intersect an open popover's rect.                                                                                                |
| Faint/small clip thumbnails of scoped tracks     | `design/widgets/ClipSlot.tsx`, `views/perform/ClipGrid.tsx`, `preview/thumbRaster.ts`                           | Fit the thumbnail to the bounds of the lit pixels (2D bounds of pixels above threshold over the last 500 ms, eased, never smaller than 10 % of the stage), then splat each pixel with a soft disc (radius from pixel density) in the decode worker. Raster tests plus a Perform golden.                                                                             |
| Mixer overflow is not obvious                    | `views/perform/PerformMode.tsx`, `perform.css.ts`                                                               | An edge fade (mask gradient) on the scrolling strip row at each edge that has more content, plus a "N more →" chip that scrolls to the next hidden strip. Visible scroll thumb in the glass style.                                                                                                                                                                  |
| Uneven fader heights                             | `views/perform/ChannelStrip.tsx`, `BusStrip.tsx`, `MasterStrip.tsx`, `stripParts.tsx`                           | Strips share one grid: rows for header, inserts (fixed height with an internal scroll and a count chip), sends, fader (`1fr`), footer, so every fader has the same height. Test: equal fader heights in a strip with and without inserts (jsdom layout via inline style tokens; golden for the real check).                                                         |
| Cryptic default client names ("Studio 76c0")     | `shell/prefs/prefs.ts`, `shell/connection/ConnectionPanel.tsx`, `src-tauri/src/commands.rs`                     | Desktop: a new Tauri command `device_name` returns the OS hostname (sanitised; `whoami`-free std API). The default is `"<hostname> Studio"`. Web: a first-run prompt "Name this Studio" in the connection dialog (pre-filled `"<Browser> on <OS>"`), stored in prefs and sent with `session.set {name}`. Tests: prefs, dialog, Tauri unit test.                     |
| Tauri GTK menu bar contrast                      | `src-tauri/src/menu.rs`, `src-tauri/src/lib.rs`, `tauri.conf.json`                                              | Set the window theme to `Dark` (`"theme": "Dark"` and `WebviewWindow::set_theme`), which GTK uses for the menu bar (it prefers the dark variant). On Linux also set `GTK_THEME=<current>:dark` for the process when the variable is unset, so the menu bar follows. macOS and Windows use the native dark appearance. Smoke screenshot in the desktop verification. |
| Controller add/adopt                             | `views/output/AddControllerSheet.tsx` (new), `DevicesPanel.tsx`, `outputActions.ts`, mock engine output support | §3.10.                                                                                                                                                                                                                                                                                                                                                              |
| `stream.closed` routing and `Busy.message`       | `src/net/streams.ts`, `src/net/errors.ts`                                                                       | Route the notification to the stream handle (`ended` with a reason), and add `busyMessage(err)`. Shared net code, owned by polish; nodeeditor consumes it.                                                                                                                                                                                                          |

Every new or changed screen passes 07 §7.9:

- tokens only, no raw colours;
- three elevation levels; pressed states sink;
- engine-driven glows only;
- AA contrast and glyph redundancy;
- reduced motion, and low-FX parity.

---

## 5. File ownership

| Owner          | Files                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| -------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **engine**     | `crates/lux-commands/src/{view.rs, handlers/graph.rs, handlers/subgraph.rs, handlers/project.rs, undo.rs, tests/props.rs, tests/subgraphs.rs, tests/*}`; `crates/lux-model/src/{doc/subgraph.rs, dirty.rs}`; `crates/lux-graph/src/{autoconv.rs, compile.rs, …}`; `crates/lux-render/src/gpu/executor.rs` and the CPU executor; `crates/lux-engine/src/{node_tap.rs, preview_bus.rs, track_tap.rs, gpu_show.rs, render.rs, telemetry.rs, backend.rs, service/control.rs, graph_fixes.rs, names.rs (new), catalog (NodeCatalog impl)}` and its tests; `crates/lux-api/src/{session.rs (telemetry stream), proto.rs SERVER_FEATURES}`; `crates/lux-persist` tests for `node_presets` |
| **nodeeditor** | `apps/studio/src/views/graph/**` (incl. `shader/*` layout, `perf/*` new, `thumbnails/*`, `inspector/NodePresetsMenu.tsx`, `panels/nodePresets.ts`, `canvas/*`); `apps/studio/src/model/graph/**`; `apps/studio/src/preview/telemetryFrames.ts` (new) and its test; mock-engine graph support (`tests/mock-engine/*graph*`, telemetry); `tests/e2e/graph*.spec.ts`, `tests/visual/graph-*.spec.ts`, `tests/visual/shader-editor.spec.ts`, `tests/real/*graph*`                                                                                                                                                                                                                      |
| **polish**     | `apps/studio/src/design/widgets/{StatusBanner, ClipSlot}.tsx` (+ css, tests), `apps/studio/src/app/main.tsx` (toast), `apps/studio/src/shell/**` (toast placement, client names, connection dialog), `apps/studio/src/views/perform/**`, `apps/studio/src/views/output/**` (controller sheet), `apps/studio/src/preview/thumbRaster.ts` and the decode worker's splat, `apps/studio/src/net/{streams.ts, errors.ts}`, `apps/studio/src-tauri/**` (menu theme, `device_name`), mock-engine output/perform support, `tests/e2e/{perform,output,shell}.spec.ts`, `tests/visual/{perform,output,design,desktop}.spec.ts`                                                               |

**Shared files touched in this step** (report; others edit them only additively):

- `crates/lux-api/src/{proto.rs, error.rs, control.rs, hub.rs, schema.rs, rest.rs, rpc.rs, session.rs, stream/mod.rs, stream/telemetry.rs (new)}`, `crates/lux-api/tests/generated.rs`;
- `crates/lux-commands/src/{command.rs, lib.rs, handler.rs, undo.rs, handlers/graph.rs, handlers/project.rs, handlers/subgraph.rs}`;
- `crates/lux-model/src/{document.rs, doc/mod.rs, doc/preset.rs (new)}`;
- `crates/lux-persist/src/template.rs`;
- `crates/lux-engine/src/{backend.rs, node_tap.rs, patch_service.rs, track_tap.rs, shader_watch.rs, service/control.rs}`, `crates/lux-engine/tests/shader_commands.rs`;
- `apps/studio/src/gen/proto.ts` (generated);
- `apps/studio/src/net/{protocol.ts, EngineClient.test.ts}`;
- `apps/studio/src/model/graph/{commands.ts, commands.test.ts, index.ts, nodePresetDoc.ts (new), nodePresetDoc.test.ts (new)}`;
- `fixtures/telemetry/telemetry_frames.{bin,json}` (new, generated);
- `docs/schema/project-1.json` (blessed: `LUX_BLESS_SCHEMAS=1 cargo test -p lux-model --test json_schema`, adds `node_presets` / `NodePreset`).

---

## 6. Tests (per owner)

**engine**

- `lux-commands`:
  - props proptest with inline-subgraph documents and `at`-addressed commands, materialize and
    preset commands (apply/undo/redo exact, forward round-trip);
  - unit tests per new handler;
  - `undo` coalescing with `at`.
- `lux-model` / `lux-persist`: `node_presets` defaults, order, and byte-identical save of a
  pre-C1 project.
- `lux-graph`: `chain_for_edge` equals the converter pass.
- `lux-engine`:
  - `materialize_keeps_converter_state`;
  - subgraph-only recompile;
  - inner node taps;
  - quick-fixes in subgraphs (`graph_fixes`);
  - `telemetry_frames.rs` (§3.5) and `zero_alloc` with telemetry on;
  - X7 budget units;
  - `removed_track_closes_its_stream`;
  - `launch_during_recompile_is_not_lost` / `set_during_recompile_lands`;
  - `diag_names.rs`;
  - `feedback_history_survives_a_param_recompile`;
  - tap tempo, one entry per run.
- `lux-api`: `stream.closed` hub delivery (frames dropped, the stream forgotten, then
  `stream.close` answers `NotFound`); `telemetry_frames` open, update and close permissions.

**nodeeditor**

- vitest:
  - telemetry decoder against the fixture;
  - EWMA aggregator;
  - overlay components (badge, tint thresholds, kernel "≈", GPU states);
  - `editAt` native path with and without `graph.at.v1`;
  - materialize command choice;
  - preset menu on document presets;
  - prefs migration (once per project, dedupe, live-only skip);
  - shader editor dock and params order.
- e2e (mock):
  - perf overlay toggle;
  - edit inside a subgraph (one undo entry, no `set_subgraph` sent);
  - materialize;
  - presets saved to the document and visible to a second client.
- real e2e: inner-node edits and thumbnails, materialize, presets, perf overlay on the real
  engine (`tests/real`).

**polish**

- vitest: StatusBanner layout, toast placement vs popover, thumbnail fit and splat, mixer edge
  fade and "more" chip, equal fader rows, default names and first-run prompt, controller sheet
  validation and envelope, `stream.closed` routing, `busyMessage`.
- e2e: controller add/adopt (mock and real), clip thumbnail of a scoped track is lit.
- Tauri: `device_name` unit test, menu theme applied (smoke).

## 7. Visual goldens to regenerate (pinned container only: `pnpm -C apps/studio e2e:docker:update`)

| Spec                                 | Goldens                                                                                                                                                                 |
| ------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `tests/visual/graph-canvas.spec.ts`  | perf overlay (CPU backend; GPU measured with kernel bracket; GPU unavailable), node inside an inline subgraph with a live thumbnail, converter glyph with "Materialize" |
| `tests/visual/graph-widgets.spec.ts` | node presets menu (document presets, import toast)                                                                                                                      |
| `tests/visual/shader-editor.spec.ts` | shader inspector at the new default width (params above problems), docked editor; every existing shader golden is re-shot because the layout changes                    |
| `tests/visual/perform.spec.ts`       | mixer with edge fade and "more" chip, equal fader heights, clip thumbnails of a scoped track                                                                            |
| `tests/visual/output.spec.ts`        | Add controller sheet (empty, filled, invalid address), Adopt pre-filled                                                                                                 |
| `tests/visual/design.spec.ts`        | StatusBanner matrix with actions (no narrow wrap), toast stack beside an open popover                                                                                   |
| `tests/visual/desktop.spec.ts`       | first-run name prompt, engine chip popover with a toast present                                                                                                         |

Each regenerated screen gets a §7.9 check in the verification report.

## 8. Deviations (decided here)

| Spec                | Says                                                                         | Decision                                                                                                                 | Why                                                                                                                                             |
| ------------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------- |
| B2 X1 proposal      | every node/edge variant gains `at`                                           | `at` lives in a wrapper `GraphEdit { at, #[serde(flatten)] cmd }`; the wire shape is the one proposed (`at` beside `op`) | one place re-addresses forward and inverses for every variant, so exact inverses cannot forget `at`                                             |
| 02 §16.1 / 06 §20.2 | `NodePreset` lives in the user library (`<data_dir>/library/presets/node/…`) | project-level library at `/project/node_presets` (`project.json`)                                                        | the C1 brief asks for presets in the document. They travel with the show and every Studio sees them. A user library stays for a later milestone |
| 06 §17              | additive fields bump the kind's minor                                        | `project.json` stays `@1.0.0`                                                                                            | repository policy in M1 (every kind 1.0.0, `serde(default)`); a minor bump would need a builtin migration and mark every project dirty          |
| 01 §17.1            | `FrameStats` binary is opaque ("per-frame FrameStats binary")                | explicit versioned layout (§2.5), `GPU_NONE` sentinel, kernel entries with bit 31                                        | the Studio needs a stable decoder and an honest "unavailable"                                                                                   |
| 02 §8.9 / 07 §8.6   | ≤ 8 taps per graph instance                                                  | ≤ 8 per session per instance, 16-slot engine pool                                                                        | bounds Render's preallocated preview memory; two Studios never starve each other                                                                |
| 01 §10.8            | no stream-end notification                                                   | `stream.closed` (feature `stream.closed.v1`)                                                                             | A2 deviation 12                                                                                                                                 |
| B2 X3               | edge `conv` params                                                           | still not in M1                                                                                                          | not in the C1 brief; the glyph inspector stays read-only                                                                                        |
| polish list         | shader editor width/dock is "polish"                                         | owned by **nodeeditor**                                                                                                  | the files are under `views/graph` (ownership follows files)                                                                                     |

## 9. Gates run for this step

- `cargo fmt --all --check`: clean.
- `cargo clippy -p lux-model -p lux-commands -p lux-api -p lux-persist -p lux-engine --all-targets -- -D warnings`: clean.
- `cargo test --no-fail-fast -p lux-model -p lux-commands -p lux-api -p lux-persist`: green.
  - New: the `NodePreset` / `ProjectMeta` serde tests, `stream::telemetry` (4), the hub
    `stream.closed` delivery, and `Busy.message` wire shape.
- `cargo test --no-fail-fast -p lux-engine`: green (35 test binaries).
- `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`: regenerated `proto.ts` and the
  telemetry fixture. Green without the variable.
- `LUX_BLESS_SCHEMAS=1 cargo test -p lux-model --test json_schema`: `docs/schema/project-1.json`
  updated. Green without the variable.
- Studio `pnpm lint && pnpm typecheck && pnpm test && pnpm build`: green (103 files, 1675 tests).
- Not run here: visual goldens (no screens changed in this step), e2e and real e2e (no
  behaviour changed: every addition is feature-gated or a skeleton), and the `src-tauri`
  workspace (untouched).

## 10. Integration (C1 closed against the real engine)

Every C1 flow runs against the real engine in `apps/studio/tests/real` (CI job `studio-real`,
`pnpm -C apps/studio e2e:real`, GPU via lavapipe with `LUX_REQUIRE_GPU=1`):

| Flow | Spec |
|---|---|
| X1: add a node inside an inline subgraph from the palette (one entry: `add_node` and `connect` from the selection at `at`, as on the top level), wire another by pointer, thumbnails go live (`node_tap` with `at`), undo/redo walk the pointer wire, then the node and its wire | `c1-graph.spec.ts` "X1" |
| X2: Materialize on a glyph gives the hidden Field-to-texture node's derived id; the roofline never drops a frame while it recompiles; one undo entry | `c1-graph.spec.ts` "X2" |
| X4: a node preset saved from the inspector lands in `/project/node_presets` and `project.json`, a second Studio sees it live, it survives a reopen and recalls its values | `c1-graph.spec.ts` "X4" |
| X5: `P` shows per-node cost badges from `telemetry_frames`, on the CPU backend (no GPU part) and the GPU backend (measured GPU time, or `GPU —` with the reason) | `c1-graph.spec.ts` "X5 perf overlay" (both backends) |
| X7: two Studios on one graph instance both get live thumbnails; the probe still gets its own 8 taps next to a Studio's | `c1-graph.spec.ts` "X7", `graph.spec.ts` test 8 |
| Dev 12: removing a track with an open clip thumbnail ends its tap with `stream.closed` (`target_removed`, naming the track); the tile goes and is not reopened | `c1-graph.spec.ts` "dev 12" |
| §3.10: controller add by address and adopt | `patching.spec.ts` |
| Polish: every Perform fader has the same height (track, bus and master) | `c1-graph.spec.ts` "polish" |

Engine tests added here: `lux-engine/tests/telemetry_frames.rs` (CPU and GPU sessions over WS:
contiguous frames, node indices in `telemetry.layout`, the node CPU sum within the graphs
phase, honest `gpu_timing`, `stream.close` stops), `zero_alloc.rs` (node timing on, and a
serving engine with a `telemetry_frames` subscriber, both allocation-free),
`lux-render` `gpu::timer::timed_passes_come_back`, `lux-core` `FrameStats` merge/rank tests and
`materialize.rs::a_node_less_rasterize_is_not_materialized`.

### 10.1 X5 as built (deviations from §3.5)

| §3.5 says | As built | Why |
|---|---|---|
| `MonoNs::now()` at node boundaries, gated by a flag in `RtState` | `GraphRuntime` reads `Instant` at step boundaries (one read per step), gated by `RenderIo.node_timing` (an `AtomicBool` Control sets while a `telemetry_frames` stream exists) | the runtime already owns the step loop; one shared flag for every runtime and the offline renderer |
| a ring of 3 query sets, per-dispatch timestamps (`TIMESTAMP_QUERY_INSIDE_PASSES`) | one query set of 256 pass pairs per `GpuShow` with timestamp writes on each compute pass, resolved into a `ReadbackRing` that never waits (`gpu::timer`) | every dispatch has its own pass, so pass timestamps are per dispatch; only `TIMESTAMP_QUERY` is needed |
| CI's lavapipe lacks timestamp queries, so it covers "unsupported" | lavapipe exposes `TIMESTAMP_QUERY`: CI covers the measured path; "unsupported" follows the adapter's features and "disabled" `LUX_GPU_TIMESTAMPS` | observed on the pinned image |
| config switch `telemetry.gpu_timestamps = false` | environment `LUX_GPU_TIMESTAMPS=0` (also `off`, `false`, `no`) | M1 has no engine telemetry config section; the variable is read once at device creation |
| a per-stream ring of 256 frames, API side; encoded on the Preview/API task | one bounded engine-side log (`Engine::FRAME_LOG` = 256) drained by Control's poll, encoded there and sent with `try_send` (a full outbox keeps the backlog for the next tick) | Control already owns the stats ring; no second copy per stream |
| header `frame_time_ns` of the last record | `0`; each record carries its own frame index | a batch has no single frame time |
| `gpu_lag = 2` | `2` when measured (the ring's nominal latency), `0` otherwise | readback latency varies by a frame or two |
| permission `telemetry.read` | the existing `read` permission | viewer and up already hold `read`; no new permission for a read-only stream |

### 10.2 Fixes made during integration

- Perf overlay: the layout's instance owner was compared as JSON text, and the engine writes
  `{"Clip": {"clip", "track", "voice"}}` in another key order than the Studio, so the
  stream never opened against the real engine. Owners now compare by content
  (`perfModel.ts`, unit test).
- Materialize: a Rasterize alone has no node in the compiled graph (the frame input
  rasterizes in place), so the engine refuses it. The Studio now disables "Materialize
  converter" for such wires and says why in the wire inspector; the mock engine follows the
  engine's rule.
- `graph.spec.ts` test 8 asserted the old engine-wide 8 slots; it now checks the per-session
  budget (another session still gets its own 8).
- Perform: the master strip was 10 px taller than the scrolling strips (the scroller's bottom
  padding). The master now sits in a dock with the same padding and the same thin, invisible
  scrollbar, and the strip scroller always shows its thumb, so every fader lines up.

- Visual goldens: `perform.spec.ts` and `shader-inspector.spec.ts` now pin full effects (pref
  `view.fx`, as `stage.spec.ts` does), because the automatic low-FX toast could land in a shot
  under a loaded rasteriser; the shader inspector also masks its live preview canvas.
  Regenerated in the pinned container: the Perform goldens (master dock), `shader-inspector-420`,
  `shader-editor-docked` and `desktop-chip-popover-toast`.

### 10.3 Known gaps

- §3.8 is closed by the C1 verification (`M1c-C1-VERIFICATION.md`): `GpuStatePool` keeps each
  persistent feedback frame by its `StateKey`, so a param recompile keeps the GPU loop's history
  (`gpu_e2e::feedback_history_survives_a_param_recompile`). A stage topology change (pixel
  remap) remaps the history on both backends (F9): a surviving pixel keeps its history at its
  new index, an added pixel starts transparent black, a removed pixel's history is dropped. The
  CPU gathers its planar feedback buffer plane by plane at the swap (`lux-engine/src/remap.rs`);
  the GPU gathers its feedback frame (packed RGBW and α planes) with the existing swap-time
  gather pass and the same `new_to_old` table, on the new epoch's first tick
  (`gpu_e2e::feedback_history_follows_*`).
- A node tap on a specific clip instance whose track is removed is not closed: it falls back
  to the session's preview instance (by design, `TapInstance::Owner`); only removing the node
  or graph ends it.
- After a project reopen the graph canvas keeps its previous node selection while the
  inspector shows the selected track; clicking elsewhere (or Esc) resyncs it.
