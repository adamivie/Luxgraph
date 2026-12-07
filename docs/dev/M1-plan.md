# M1 "Studio": wave plan

Status: planning document for milestone M1 (spine §14). M0 ("First light") is done and merged
(`docs/dev/M0-VERIFICATION.md`). This page splits **every** M1 item of every spec into five
waves, states the dependencies between the waves and gives each wave its exit criteria. The
code contracts of wave M1a are in `docs/dev/M1a-interfaces.md`.

Sources read for this plan: spine `00-architecture.md` §14 (M1 row) and §16;
`01-engine-runtime-api.md` §24 "M1 — Studio" (plus §6, §7, §9, §10, §11, §15, §16, §18.3);
`02-node-graph.md` §21 (M1 row); `03-stage-mapping.md` §24 "M1 — Studio"; `04-output-protocols.md`
"M1 — Studio"; `05-mixer-performance.md` §21 (M1 row); `06-arrangement-persistence.md` §26
"M1 — Studio" (plus §16–§19); `07-studio-ux.md` "M1 — Studio"; `08-ai.md` "M1 — Studio" (no
deliverables); `09-decks-displays-patching.md` §6; `ERRATA-review-1.md` (normative).

---

## 1. Waves at a glance

| Wave | Name | Scope in one line | Main crates / apps |
|---|---|---|---|
| **M1a** | Engine backend + API | Commands, undo/redo, transactions, gestures; persistence (canonical writer, migrations, ProjectStore dir+zip, assets, autosave/journal/recovery, lock); Compiler thread, incremental compile, Graveyard; `lux-api` (WS JSON-RPC v1, LXB1 streams, REST, auth, TS generation); Supervisor, stall policy, safe mode, OS RT APIs, CLI subcommands; incremental output plan + package hot-swap | new `lux-commands`, `lux-persist`, `lux-api`; `lux-engine`; additive edits in `lux-model`, `lux-core`, `lux-output` |
| **M1b** | Studio foundations | `apps/studio` scaffold and CI, design tokens and the black-glass/glowing-chip design system page, LXB1 decoder, EngineClient, state sync (mirror + RFC 6902 + gestures), Tauri shell + sidecar, app shell (modes, panels, history, diagnostics, project dialogs) | `apps/studio` |
| **M1c** | Editors | Node editor, stage editor, 3D/2D preview, Perform (basic), Output (basic), 09 patching UI, design system completion, Studio exit tests | `apps/studio` |
| **M1d** | Render + mixer runtime | wgpu backend, WGSL codegen, fusion, full type system, `Texture`, converters, subgraphs, feedback, migrate_into, presets, M1 node catalogue; M1 mixer runtime (all blend modes, groups, inserts, buses/sends, solo, scope, GPU kernels, meters, clip slots), tap/BPM | `lux-graph`, `lux-render`, `lux-mixer`, `lux-show` |
| **M1e** | Stage + patch/output backend | All M1 parametric models, canvases, buffer styles, full selection language, geometry fast path, PixelRemap, kNN, `StageGpu`; full `StageCommand` set; 09 C.2–C.5 backend (`StartAddress`, `port_alignment`, `AddressMap`, R18, guardrails); identify/test-pattern overlays; colour-profile live params; adaptive FrameLocked offset | `lux-stage`, `lux-model::doc::{stage,output}`, `lux-output`, `lux-color` |

### 1.1 Dependencies between waves

```
M1a ──┬──► M1b ──► M1c
      ├──► M1d ──► (M1c node editor: full ParamKind inspector, thumbnails on GPU, shader editor)
      └──► M1e ──► (M1c stage editor: all models, canvases; 09 patch UI: R18 data)
```

* **M1b needs M1a**: the protocol (`lux-api::proto`), the generated TS (`apps/studio/src/gen/proto.ts`),
  Rust-generated LXB1 fixtures, the runtime discovery file and `--sidecar`. M1b can start on the
  design system (tokens, `/design` page) before M1a is finished; the EngineClient and state sync
  start once the `session.hello` / `doc.snapshot` / `doc.patch` path of M1a is green.
* **M1c needs M1b** (shell, EngineClient, state sync) and, per editor, the backend wave that
  provides its data: node editor ← M1d (types, descriptors, presets, WGSL diagnostics); stage
  editor and 09 patch UI ← M1e (models, canvases, `AddressMap`, R18, test patterns); Perform
  (basic) ← M1d mixer runtime (groups/sends/meters; strips over M0 features work earlier);
  Output (basic) ← M1a `devices` topic + M1e identify.
* **M1d needs M1a** (Compiler thread with per-graph coalescing and Worker fan-out, Graveyard
  grace pool, `GraphCommand` framework, preview taps, value fast path). M1d does not need M1e,
  but canvas WGSL emission (M1e) plugs into M1d's codegen; whichever lands second integrates.
* **M1e needs M1a** (StageCommand framework, `StageDirtyDetail` plumbing, Compiler incremental
  stage path, swap-time pixel gather, Render-side override hook, `lux-api` method registry for
  R18). M1e's GPU upload (`StageGpu`) needs M1d's wgpu device (`GpuContext`).
* M1d and M1e can run **in parallel** after M1a. M1b can run in parallel with the second half of
  M1a.

### 1.2 Cross-wave rules

* Every wave keeps the M0 gates green: `cargo fmt --all --check`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo test --workspace`, the blocking `zero_alloc` test, and the
  three-OS CI.
* A wave does not "paint the next one into a corner": enums that later waves extend are
  `#[non_exhaustive]`, new document fields are `#[serde(default)]`, protocol additions are
  minor-version bumps (01 §10.2).
* Ownership follows files (see `M1a-interfaces.md` §2 for M1a; later waves publish their own
  interface page before they start).

---

## 2. Item mapping (every M1 bullet of every spec → exactly one wave)

Legend: **a**…**e** = wave M1a…M1e. Compound spec bullets are split into their parts; every part
appears once.

### 2.1 Spine §14 (M1 row)

| # | Item | Wave |
|---|---|---|
| S1 | WebSocket JSON-RPC API + binary streams (`lux-api`) | a |
| S2 | Compiler, Graveyard, Preview and API threads | a |
| S3 | Incremental compile | a |
| S4 | Commands and undo/redo | a |
| S5 | Project save (canonical writer) and migration framework; assets | a |
| S6 | Tauri app, live engine connection, project save/load UI | b |
| S7 | Node editor | c |
| S8 | 2D/3D stage preview, prop editor | c |
| S9 | wgpu backend | d |
| S10 | Studio stream decoding (LXB1) | b |
| S11 | The former 07 M0 content (scaffold, tokens, design page, LXB1 parser) | b |

### 2.2 01 Engine runtime & API (§24 "M1 — Studio")

| # | Item | Wave |
|---|---|---|
| 01-1 | `lux-api` crate; WS protocol v1: `session.hello` handshake, versioning, resume | a |
| 01-2 | Auth: local owner token, `Origin`/`Host` allowlists, roles/permissions (§15) | a |
| 01-3 | `cmd.apply` / `cmd.validate` | a |
| 01-4 | `doc.snapshot` / `doc.get` / `doc.query` | a |
| 01-5 | `doc.patch` subscription with `PatchOrigin.seq` (07 R1) | a |
| 01-6 | `undo` / `redo` / `history.*` | a |
| 01-7 | Gestures (`gesture.begin` / `gesture.end`, preemption) | a |
| 01-8 | `live.set` / `live.release` (+ `live.trigger`, `live.capture`, `output.*`, `panic`) | a |
| 01-9 | `stream.open` `pixels` incl. `force_keyframe` (07 R3) | a |
| 01-10 | `stream.open` `node_tap` incl. `GraphOwner::Preview` instances (07 R14), CPU backend | a |
| 01-11 | `engine.status`, `diag`, `sys.status` | a |
| 01-12 | `project.*` methods | a |
| 01-13 | Asset upload (WS chunks + REST) | a |
| 01-14 | `stage.layout` topic and the `LXPG` pixel-geometry endpoint (07 R2) | a |
| 01-15 | `telemetry.layout` (07 R9) | a |
| 01-16 | `graph.types` (07 R8) over the M0 type system (extended by M1d without protocol change) | a |
| 01-17 | specta TS generation + `compat.ts` + `curves.ts` + schema CI check; JSON Schema endpoint | a |
| 01-18 | `Command` framework and handlers; undo log with coalescing; transactions | a |
| 01-19 | Project save, migrations framework, assets (06 side: see 06-*) | a |
| 01-20 | Compiler thread; incremental compile; dirty propagation incl. `StageDirtyDetail` | a |
| 01-21 | Value-only fast path (`SetDocValue`) | a |
| 01-22 | State + slot carry-over across recompiles | a |
| 01-23 | Graveyard with state grace pool (C38) | a |
| 01-24 | Swap-time pixel-state gather (`PixelRemapJob` on Render, errata E14) | a |
| 01-25 | Readback snapshot (C8); `ctl.slots`; `values` stream | a |
| 01-26 | Autosave + journal + recovery; clean marker; project lock | a |
| 01-27 | Runtime discovery file + `--sidecar` | a |
| 01-28 | Supervisor: stall detection, Render restart, stall policy; crash-loop safe mode | a |
| 01-29 | macOS time-constraint + App Nap; Windows MMCSS + high-res timers + EcoQoS opt-out; Linux rtkit | a |
| 01-30 | REST: health, status, commands, params, output blackout/arm, metrics (basic) | a |
| 01-31 | `check`, `ctl`, `doctor`, `token` subcommands | a |
| 01-32 | Clippy RT lints (`disallowed_methods`/`disallowed_types` in RT crates, 01 §19.2) | a |
| 01-33 | Output: incremental per-device plan compile and package hot-swap (`output_retired_ring`, C30) | a |

### 2.3 02 Node graph (§21 M1 row)

| # | Item | Wave |
|---|---|---|
| 02-1 | Compiler-thread compiles with per-graph generation coalescing and Worker fan-out (§6.16) | a |
| 02-2 | `GraphCommand` (§4.7) handlers with undo via 01, `SetDocValue` value fast path | a |
| 02-3 | Live writes from the network API | a |
| 02-4 | Incremental compile (reuse of unchanged graph programs by graph generation) | a |
| 02-5 | Graveyard state grace pool (§8.5) | a |
| 02-6 | Preview taps (CPU backend; GPU taps follow the wgpu backend in M1d without API change) | a |
| 02-7 | Constant folding | d |
| 02-8 | Remaining port types in use (`Int`, `Bool`, `Vec*`, `Texture`, …) | d |
| 02-9 | wgpu backend | d |
| 02-10 | WGSL codegen | d |
| 02-11 | Fusion enabled (GPU and CPU) | d |
| 02-12 | Full type inference with Lifted/Spatial polymorphism | d |
| 02-13 | All auto-converters except Splat | d |
| 02-14 | `Texture` type + `conv.project` (mip LOD) + `conv.field_to_tex` | d |
| 02-15 | Subgraphs (Inline + Linked) and exposed params | d |
| 02-16 | Feedback pairs | d |
| 02-17 | Compile caches (codegen / pipeline cache) | d |
| 02-18 | State `migrate_into` and fresh-state panic recovery (§8.5–§8.6) | d |
| 02-19 | Diagnostics with quick-fixes for the UI | d |
| 02-20 | Node descriptors exported to TS (07) | d |
| 02-21 | WGSL shader nodes (Field/Pixel/Image) with directive reflection and hot reload | d |
| 02-22 | NodePresets and graph Presets (edit recall) | d |
| 02-23 | Catalogue: §15 items marked M1 (incl. `gen.plasma`, `fx.hue_shift`, `fx.fade`, `comp.over`, `ctl.math`, `ctl.map_range`, `debug.index_view`, remaining converters) | d |
| 02-24 | Exit tests: GPU/CPU parity, fused==unfused property, install swap tests, WGSL reflection, edit-storm | d (edit-storm on CPU already in a) |

### 2.4 03 Stage mapping ("M1 — Studio")

| # | Item | Wave |
|---|---|---|
| 03-1 | `StageCommand` handlers with inverses for the M0 entities (`AddProp`, `AddController`, `SetPorts`, `PatchRun`, generic `Set`) | a |
| 03-2 | Saving of the `stage/` files through 06 | a |
| 03-3 | Stage compile on the Compiler thread with Worker fan-out | a |
| 03-4 | All 2D/3D parametric models (§5.3–§5.15), panel tiling | e |
| 03-5 | Point cloud + CSV/JSON import, `csv_points` exporter | e |
| 03-6 | Hidden nodes, assemblies, locks, scenery/views | e |
| 03-7 | Full command set for props/groups/subprops/tags/selections/canvases with inverses and gesture coalescing | e |
| 03-8 | Geometry fast path, `GeometryVersion` | e |
| 03-9 | `PixelRemap` (identity = (emitter, wire node), §8.5) | e |
| 03-10 | GPU upload (`StageGpu`) | e |
| 03-11 | kNN, grid maps | e |
| 03-12 | Full selection language and `PixelSet::Bitset` | e |
| 03-13 | Canvases: PlanarOrtho, PlanarPerspective, Cylindrical, Spherical, PropNative; auto bounds/resolution with hysteresis; footprints; filters; WGSL emission | e |
| 03-14 | Buffer styles: default buffer set 0, all per-emitter and group styles; `StageRequests` from 02 | e |
| 03-15 | Mesh props (Vertices mode) and `CustomUv` from mesh UVs | e |

### 2.5 04 Output protocols ("M1 — Studio")

| # | Item | Wave |
|---|---|---|
| 04-1 | `devices` topic with counters | a |
| 04-2 | Plan summary query (`output.plan` read API for 07/08) | a |
| 04-3 | Diagnostics surfaced in the UI | c |
| 04-4 | Emergency identify via `OutputCmd::Identify` | e |
| 04-5 | Render-side `TestPattern` overlays for 07 R10 `output.test_pattern` (§10.8.1) | e |
| 04-6 | Incremental per-device compile (per `PatchController`) on the Compiler thread; package hot-swap with seq carry-over; `output_retired_ring` (C30) | a |
| 04-7 | Colour profile editing: `Gains`, `LookCurve`, `EncodeCurve` with live params (`/outputs/*/brightness`, `/outputs/*/ports/{portIndex}/brightness`, `/white_amount`) | e |
| 04-8 | Dim LUT + stall fader (01 M1 stall policy) | a |
| 04-9 | Adaptive FrameLocked offset | e |
| 04-10 | `SO_SNDBUF` read-back and `W0424` | e |

### 2.6 05 Mixer & performance (§21 M1 row)

| # | Item | Wave |
|---|---|---|
| 05-1 | `MixerCommand`s for M0 entities (`AddTrack`, `RemoveTrack`, `MoveTrack`, strip fields) with undo; `Set` paths via the live-ops API | a |
| 05-2 | Document serialization round-trip for mixer types | a |
| 05-3 | Compiler-thread incremental `MixerProgram` compile | a |
| 05-4 | All blend modes of §5.3 incl. Mask/HTP/LTP (soft light etc. per 02) | d |
| 05-5 | Groups | d |
| 05-6 | Inserts (track/bus/master) with bypass and dry/wet | d |
| 05-7 | Buses + sends (pre/post) | d |
| 05-8 | Solo-in-place, `solo_safe` | d |
| 05-9 | Track scope (selection, feather, canvas) | d |
| 05-10 | GPU mixer kernels | d |
| 05-11 | Meters + `MeterBlock` (in Readback; the Readback slot exists from a) | d |
| 05-12 | Commands for groups/inserts/buses/sends/scope (with undo, on the a framework) | d |
| 05-13 | Tap tempo, BPM edit (06 transport accessors + `transport.*` ops) | d |
| 05-14 | Simple clip slots without quantization (launch = immediate, Cut) | d |
| 05-15 | Exit tests: solo matrix, mixer-vs-reference property, GPU/CPU parity goldens, serialization round-trip | d (round-trip in a) |

### 2.7 06 Arrangement & persistence ("M1 — Studio")

| # | Item | Wave |
|---|---|---|
| 06-1 | `canon` canonical JSON writer (§16.6) | a |
| 06-2 | Migration framework (`SchemaTag`, `FileMigration`, `ProjectMigration`, `MigrationRegistry`), all kinds at 1.0.0; M1 fixture project | a |
| 06-3 | Full `ProjectStore`: open/save/save-as, directory and zip, atomic per-file save, torn-save marker, project lock, load repairs and report; loader through migrations and the full §16.1 layout | a |
| 06-4 | `AssetStore` (Embedded only, import, dedupe, verify), `assets/index.json` | a |
| 06-5 | Autosave snapshots + journal + recovery (with 01), untitled autosave | a |
| 06-6 | `ProjectCommand`, `AssetCommand` | a |
| 06-7 | Generated `.gitignore` / `.gitattributes` | a |
| 06-8 | Built-in template `Blank` | a |
| 06-9 | `project check` / `project fmt` CLI | a |

### 2.8 07 Studio UX ("M1 — Studio")

| # | Item | Wave |
|---|---|---|
| 07-1 | `apps/studio` scaffold (Vite + React + TS strict, ESLint incl. `no-raw-color`/`no-raw-shadow`, vitest, Playwright) in CI on three OSes | b |
| 07-2 | `tokens.ts` + `recipes.css.ts` + vanilla-extract vars + `/design` page (GlassPanel, GlassPopover, raised card, ClipSlot/Pad, Knob, Fader, Button/Toggle, ColorChip/GlowChip, Meter, ValueField, all states); VD-1/2/3/8/10 goldens; contrast test | b |
| 07-3 | `preview/lxb1.ts` header parser + reassembler + wasm `lz4_flex` + delta XOR, against Rust fixtures; no heap growth over 10 k frames | b |
| 07-4 | Tauri shell + SidecarManager (spawn/attach/restart, runtime file, quit-with-show-running); web build served by the engine | b |
| 07-5 | EngineClient: net worker, handshake/resume, subscriptions, RPC, error mapping, pairing screen (web) | b |
| 07-6 | State sync: mirror + RFC 6902 patches, pending overlay, ghosts, gestures (edit/show), LiveBus, EngineClock | b |
| 07-7 | Shell layout, modes, panels/docking, search palette, command registry, shortcuts, history panel, diagnostics panel, banners/toasts/status chips, project new/open/save/recover dialogs, undo/redo | b |
| 07-8 | Node editor (palette, typed ports, resolved-type wires R8, converter glyphs + materialize, subgraph UI, inspector for all M1 `ParamKind`s, presets, live thumbnails R14, perf overlay R9, shader editor, comments/frames) | c |
| 07-9 | Stage editor (3D + ortho, gizmos with predicted drags, place props, draw polyline/matrix, prop inspector, props list, groups/tags/selection builder, canvases, matrix wiring visualizer, bookmarks) | c |
| 07-10 | 3D preview (instanced bulbs, bloom, tonemap, decimation, OffscreenCanvas worker + fallback), 2D PiP, design colour mode, pixel geometry (R2) | c |
| 07-11 | Perform (basic, per 05 M1): strips, inserts, sends, groups, meters, simple clip slots | c |
| 07-12 | Output (basic): controllers list with health, port strips with drag-to-patch, port inspector, identify (R10) | c |
| 07-13 | Design system complete for all M1 widgets (§7), a11y basics, low-FX auto mode | c |
| 07-14 | Exit: §27.6 tests 1–9 and 12; §23.2 Stage/Content scenarios; §7.9 checklist; VD-1…VD-10 on Chromium | c |

### 2.9 08 AI

| # | Item | Wave |
|---|---|---|
| 08-– | No M1 deliverables (palette-from-image moved to M2); Studio M1 does not depend on `lux-ai` | — |

### 2.10 09 Decks, displays, patching (§6, M1 rows)

| # | Item | Wave |
|---|---|---|
| 09-1 | Part D (no strobe limiter) in code: assert the master epilogue has no limiter stage; 20 Hz strobe test | d |
| 09-2 | C.2 `StartAddress` (`PortRun::String.start`), `port_alignment` (`UniverseLayout`), auto resolution in `compile_output_plan` | e |
| 09-3 | C.3 `AddressMap` (lazy, per plan version) + R18 API (`patch.lookup`, `patch.find`, `patch.summary`) | e |
| 09-4 | Click-to-address, find address, walk pixels (UI; backend = 09-2/09-3 + `TestPattern::SingleNode`) | c |
| 09-5 | Wiring pictures (UI; re-addressing via StageCommands) | c |
| 09-6 | C.4 colour-order wizard: backend single-channel pattern + permutation check | e |
| 09-7 | C.4 colour-order wizard UI and installer sheet (print/PDF/CSV) | c |
| 09-8 | C.5 guardrails S0806–S0809 with one-click fixes (diagnostics + fix commands) | e |

---

## 3. Waves in detail

### 3.1 M1a — Engine backend + API (this run)

**Builders (owner keys):** `commands`, `persistence`, `compiler`, `api`, `supervisor`. Crate
placement, types and file ownership are in `M1a-interfaces.md`.

| Owner | Delivers (items) |
|---|---|
| commands | 01-3 (engine side), 01-6, 01-7, 01-18, 01-21 (handler side), 02-2, 03-1, 05-1, 06-6; `DocPath`, `Value`, canonical JSON view, RFC 6902 patch generation and application, `LiveOp`s |
| persistence | 01-19, 01-26 (formats + worker), 03-2, 05-2, 06-1 … 06-5, 06-7, 06-8, 06-9 (library side) |
| compiler | 01-20 … 01-25 (engine side), 02-1, 02-4, 02-5, 03-3, 05-3, 01-33, 04-6 |
| api | 01-1 … 01-17, 01-30, 02-3, 02-6 (stream side), 04-1, 04-2; Control-thread request service; Preview thread |
| supervisor | 01-27, 01-28, 01-29, 01-31, 01-32, 04-8; process wiring (thread start/shutdown order 01 §3.4), safe mode, `boot.json` |

**Exit criteria (all must hold):**

1. **Edit loop.** A test client over `ws://127.0.0.1:<port>/ws` (subprotocol `luxgraph.v1`) does
   `session.hello` with the owner token → `doc.snapshot` → `cmd.apply` (AddProp, Connect, SetParam,
   AddTrack, Set) → receives `doc.patch` with `PatchOrigin.seq` → `undo` → `redo`. Applying the
   received patches to the snapshot equals a fresh `doc.snapshot` at every rev (01 P1, proptest).
2. **Command invariants (proptest).** For random command sequences: `apply ∘ inverse = identity`
   on canonical bytes (06 P-undo); D1/D2/D3 hold after every batch; failed batches leave the
   Document untouched; dedupe returns the cached result for a repeated `(client, seq)`.
3. **Persistence (proptest + golden).** `save → open` round-trips the Document byte-stably;
   `canon(de(canon(x))) == canon(x)` (P-C1); saving an unchanged project writes zero files; dir
   and zip; torn-save detection (`W0830`); journal replay from a snapshot equals the live
   Document (P-J); `kill -9` during edits/saves/autosave recovers up to the last fsynced line
   (I-06-6 smoke variant in CI, full loop nightly); M1 fixture project migrates and re-saves with
   zero diff (I-06-9).
4. **Compile & swap.** Structural edits compile on the Compiler thread (Control never compiles);
   latest-wins coalescing; value-only edits arrive by `SetDocValue` within 2 frames without a
   compile; live slot values and node state survive recompiles; removed node state returns from
   the grace pool on undo within 60 s; no last-reference drop on Render/Output (Graveyard); the
   `zero_alloc` test is extended with a structural edit + swap and stays green.
5. **Output hot-swap.** Editing one controller recompiles only that device's plan; the new
   `OutputRtPackage` is installed through C14 before the swap, activates exactly at its epoch
   (S2), carries sequence numbers, and the old package returns through C30 to the Graveyard.
6. **Streams.** `pixels` stream (raw/lz4/delta_lz4, keyframe on epoch change and on
   `force_keyframe`) and `values` stream decode against the 01 §10.8 header in golden tests;
   committed LXB1 fixtures for M1b.
7. **Safety.** Render stall → Output applies `stall_policy` (hold / fade_to_black / blackout);
   a Render panic outside node scopes restarts Render (≤ 3 per 60 s) without dropping Output;
   three unclean boots in 120 s → safe mode (outputs disarmed, CPU backend); `boot.json`,
   clean marker, project lock and runtime discovery file behave per 01 §2.3/§2.4/§16.
8. **Security.** Token required on loopback; Origin/Host allowlists; non-loopback bind refused
   without auth; `safety.config` never grantable to Agent/CoPilot tokens; REST has no cookie auth.
9. **TS + schema.** `apps/studio/src/gen/proto.ts` (+ `compat.ts`, `curves.ts`) generated and the
   CI check fails on drift; `GET /api/v1/schema` serves the JSON Schema.
10. **CLI.** `lux-engine run --serve/--port/--sidecar/--print-token/--safe-mode/--force-unlock`,
    `check`, `ctl`, `doctor`, `token`, `project check`, `project fmt` work and have tests.

### 3.2 M1b — Studio foundations

Items: S6, S10, S11, 07-1 … 07-7.

**Exit criteria:** CI green for `apps/studio` on three OSes; `/design` page with every listed
widget in all states; VD-1, VD-2, VD-3, VD-8, VD-10 goldens committed and green; contrast test
for text tokens on `base.*` and glass fills; LXB1 decoder passes the Rust-generated fixtures
(raw, lz4, delta, chunked) with no heap growth over 10 k frames; Tauri app spawns or attaches to
the engine via the runtime file and survives an engine restart; a project can be created,
edited through commands, undone/redone, saved and reopened from the UI; patch gaps trigger a
snapshot resync; edit-mode fader gestures produce exactly one undo entry.

### 3.3 M1c — Editors

Items: S7, S8, 04-3, 07-8 … 07-14, 09-4, 09-5, 09-7.

**Exit criteria:** 07 §27.6 tests 1–9 and 12; §23.2 Stage and Content scenarios; design
checklist §7.9 and VD-1 … VD-10 (§7.11) green on Chromium; node editor shows resolved types and
converter glyphs from `graph.types`; 3D preview holds 60 fps with a 1 M-pixel decimated stream
on the reference laptop (spine §15); patch UI round trips (click-to-address ↔ `patch.lookup`,
find address ↔ `patch.find`, walk pixels drives `TestPattern::SingleNode`).

### 3.4 M1d — Render + mixer runtime

Items: S9, 02-7 … 02-24, 05-4 … 05-15, 09-1.

**Exit criteria:** GPU/CPU parity suite; fused == unfused property; install swap tests; WGSL
reflection tests; edit-storm test on GPU; solo matrix; mixer-vs-reference property; GPU/CPU
parity goldens for every blend mode; zero-alloc test green on CPU and the GPU "no per-frame
allocation in our code" measurement on GPU runners; no limiter stage in the master epilogue
(09 Part D test).

### 3.5 M1e — Stage + patch/output backend

Items: 03-4 … 03-15, 04-4, 04-5, 04-7, 04-9, 04-10, 09-2, 09-3, 09-6, 09-8.

**Exit criteria:** 03 model goldens and bijection proptests for every M1 model; geometry-only
edits take the uniform fast path (no state remap, no output plan rebuild); topology edits remap
CPU per-pixel state through `PixelRemap` (identity = (emitter, wire node)); canvas/buffer goldens;
selection-language proptests; 09 C.2 golden address tables (170/128, split on/off,
`port_alignment` both ways, pins, DDP offsets); `find(lookup(p)) == p` and "auto never overlaps"
proptests; colour-order truth table (6 RGB + 24 RGBW orders); S0806–S0809 raised with working
one-click fixes; identify and test-pattern overlays generated on Render and cleared by blackout
and panic.

---

## 4. Risks and decisions to watch

| Risk | Mitigation |
|---|---|
| Undo correctness across subsystems (inverse capture of deletes with all edges) | Single `apply_envelope` path; P-undo proptest over every M1a command; handlers must capture everything the inverse needs (01 §6.1 rule 2). |
| Patch size for large documents | Entity/field-level `Change` granularity, server-side coalescing (01 §10.5), filtered subscriptions. |
| Compiler thread / Render contention on swap | Swaps ≤ 30 Hz under gesture debounce (01 §7.5); swap is allocation-free; Graveyard drops. |
| TS generation of the whole document type tree | M1a generates TS for protocol and framework types; Document content stays JSON (`JsonValue`) on the wire, typed by JSON Schema until M1b decides whether to type it fully (see `M1a-interfaces.md` §7). |
| Platform RT APIs (macOS/Windows) cannot be run in Linux CI | Cross-target `cargo clippy` for macOS/Windows (as in M0) plus unit tests of the pure parameter conversions; real-machine checks recorded in the M1a verification report. |
| `zip` / crypto dependency MSRV vs `rust-version = 1.88` | Resolver v3 picks MSRV-compatible versions; pin in `[workspace.dependencies]` when needed. |
