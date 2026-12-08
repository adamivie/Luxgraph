# M1c frontend, part A: editors except the node editor

Branch `claude/m1c-editors`. This document plans M1c part A, which is every M1c item except the node editor (S7 / 07-8):

* the stage editor and its 3D/2D preview;
* the 09 patching UI;
* Output (basic), Perform (basic) and a basic Show mode;
* the rest of the design system;
* the Studio exit tests that do not need the node editor.

It also records the foundation that has already landed. That foundation is the module skeletons with real types, the shell contribution seam, and the provisional API types. Owners now fill in the bodies.

**Skeleton convention:** a body that is not yet written is `throw new Error('owner: <key> agent')`. The app still builds, typechecks, lints and passes its tests, because no skeleton is reachable at runtime: `WORKBENCH` starts empty (§3.2).

**User decision that applies everywhere:** there are **no brightness or strobe caps** anywhere in the UI.
* Identify, test patterns, walk pixels and the colour-order wizard default to **100 %**.
* Faders run 0–100 % with no clamp below full.
* No widget adds a limiter or a warning gate on level.

Owner keys: **stage**, **patch**, **design**, **backend**.

---

## 1. Scope mapping

### 1.1 M1-plan §2 items

| Item | Scope here | Screens / components (`src/views/…`) | Stores and models | API |
|---|---|---|---|---|
| S7 / 07-8 node editor | **Deferred to part B.** The Content mode route and shell slot stay as they are. | — | — | — |
| S8 2D/3D stage preview, prop editor | yes | `stage/StageMode`, `StageViewport`, `PropInspector`, `PreviewPip` | `stageStore`, `@/viewport`, `@/model` stage read | `stage.pixel_geometry` (+B2), `stage.emitters` (B1), `stream.open{kind:pixels}`, `stage.layout` topic |
| 04-3 diagnostics in the UI | yes, for stage/patch codes (S08xx, guardrails) | `output/GuardrailsPanel`, inline issues in `PropInspector`, the existing Diagnostics panel | `readStage` → `ReadIssue[]` | `diag` topic, `patch.guardrails`, `patch.fix` |
| 07-9 stage editor | yes | `StageMode`, `StageToolbar`, `PropsList`, `PropInspector`, `OrgInspector`, `SelectionBuilder`, `CanvasView`, `CanvasInspector`, `BookmarksMenu`, `ImportDialog`, `WiringOverlay`; logic in `tools.ts`, `gizmo.ts`, `prediction.ts`, `stageActions.ts` | `stageStore`, `model/stage/{doc,commands,read,paths}` | `cmd.apply` with `StageCommand`s, `gesture.*` for geometry drags, `stage.selection.resolve` (B3), `stage.canvases` (B4), `stage.buffer_map` (B5) |
| 07-10 3D preview | yes | `StageViewport`, `PreviewPip`; `@/viewport` (renderer, worker, host, quality, picking, raster2d) | `PixelGeometryCache`, `PreviewQualityController` | as for S8 |
| 07-11 Perform basic | yes | `perform/PerformMode`, `ChannelStrip`, `BusStrip`, `MasterStrip`, `InsertRack`, `SendKnobs`, `ClipGrid` | `model/mixer/doc`, `useMeters`, `useClipState` | `cmd.apply` (`set` / mixer commands), `gesture.*`, `live.*`, `meters` topic (D1, M1d), `clip.launch` / `clip.stop` / `clips.state` (B10) |
| 07-12 Output basic | yes | `output/OutputMode`, `DevicesPanel`, `PortStrips`, `PortInspector`, `UniverseMap`, `TestPatternMenu`, `ActiveTestsChip` | `outputStore`, `usePatchData`, `model/patch/{view,commands}` | `devices` topic, `patch.summary{detail}` (B8), `output.identify`, `output.test_pattern` (+B6), `output.blackout` / `freeze` / `dim` / `arm` |
| 07-13 design system complete | yes | `src/design/widgets/*` (new M1c widgets, below), `/design` page sections | — | — |
| 07-14 exit tests | partly (§9) | — | — | — |
| 09-4 click-to-address, find, walk | yes | `output/AddressReadout`, `FindAddress`, `WalkPixels`, the `WiringOverlay` scrubber | `addressReadout`, `findReadout` | `patch.lookup`, `patch.find`, `output.test_pattern{pattern: single_node, target}` (B6) |
| 09-5 wiring pictures | yes | `output/WiringPicture`, `stage/WiringOverlay` | `model/patch/commands` (`setStartAddress`, `setPortAlignment`, …) | `cmd.apply` StageCommands |
| 09-7 colour-order wizard, installer sheet | yes | `output/ColorOrderWizard`, `InstallerSheet` | `colorOrderWizard` reducer, `installerRows`, `installerCsv` | `output.wire_byte` + `output.color_order.apply` (B7), `patch.summary{detail}` (B8) |

### 1.2 New design widgets (07-13), owner design

Each widget lives in `src/design/widgets/` and is exported from `@/design` under "M1c widgets". Each one gets a `/design` page section, a unit test and a VD golden.

| Widget | Used by |
|---|---|
| `SegmentedControl` | view presets, colour mode, gizmo space |
| `Select` | model type, projection, colour order |
| `Slider` | exposure, bulb size, test level (default 1.0) |
| `TagInput` | prop/group tags |
| `Vec3Field` | transforms |
| `Toolbar` / `ToolButton` | floating stage toolbars |
| `InspectorSection` / `PropertyRow` | every inspector |
| `TreeList` / `TreeItem` | props list, devices |
| `SwatchPicker` | test colour, clip colours |
| `PerfHud` / `PerfSample` | perf overlay, also used by the perf test |

### 1.3 07 sections in scope

| 07 § | Where |
|---|---|
| §5 pixel preview pipeline (decimation, keyframes, stale) | `usePixelPreview`, `@/viewport/quality`, the existing `@/preview` decode worker |
| §6.1 PiP, §6.2 modes, §6.3 selection, §6.4 actions | `PreviewPip`, the contributions seam, the `SelRef` extension, `*Actions.ts` |
| §7 design system (§7.9 checklist, §7.10 light as content, §7.11 VD-1…VD-10) | `@/design`, `@/viewport` (bloom/AgX), `tests/visual` |
| §9 stage editor (§9.1 views, §9.2 tools, §9.3 inspector, §9.5 wiring, §9.6 import, §9.7 lists, canvases, selection) | `views/stage/*` |
| §10 3D preview (§10.2 bulbs/bloom/tonemap, §10.3 picking, §10.4 cameras/bookmarks) | `@/viewport`, `BookmarksMenu` |
| §12 Output | `views/output/*` |
| §13 Perform (basic) | `views/perform/*` |
| §14 Show (basic: lock banner, big targets) | `views/show/*` |
| §22 a11y, keyboard map | every component; actions files |
| §23.2 Stage scenario | §8 perf plan |
| §27.6 tests 1, 3–7, 9, 12 | §9 |

---

## 2. Engine API inventory (as built on this branch)

**WS methods** (`crates/lux-api/src/session.rs`):
* `session.*`, `sys.ping`, `sys.status`, `engine.status`, `schema.get`;
* `sub.add` / `sub.remove`;
* `doc.snapshot` / `doc.get` / `doc.query`;
* `cmd.apply` / `cmd.validate`, `undo` / `redo`, `history.list` / `history.jump`, `txn.*`;
* `gesture.begin` / `update` / `end`;
* `live.set` / `release` / `trigger` / `capture`, `panic`, `transport.*`;
* `output.blackout` / `freeze` / `dim` / `test_pattern` / `identify` / `arm`;
* `patch.lookup` / `find` / `summary` / `guardrails` / `fix`;
* `params.list`, `graph.types`;
* `stage.pixel_geometry` (base64 LXPG over WS; also REST `GET /api/v1/stage/pixel-geometry`);
* `project.*`, `asset.upload.*`;
* `stream.open` / `update` / `close`.

**Topics:** `doc.patch`, `doc.reset`, `history.changed`, `diag`, `ctl.slots`, `live.state`, `stage.layout`, `telemetry.layout`, `engine.status`, `health`, `telemetry`, `log`, `project.saved`, `devices`, `presence`.

**Streams:** `pixels` (`decimate`, `range`, `format`, `encoding`) and `values` are implemented. Other kinds are enumerated but refused.

### Gaps that block M1c-A

1. **LXPG emitter table:**
   * `bulb_m` is always 0 and `color` is always `0xFFFFFF`;
   * `pos_local` equals world positions;
   * there is no emitter → prop id mapping.

   These block per-prop picking, the "design" colour mode, bulb sizing and transform prediction.
2. There is no selection parse/resolve API. It is needed for the selection builder's errors and counts, and the highlight on stage.
3. There is no compiled canvas info (resolution, fit bounds, invalid members), and no uv section in the LXPG.
4. There is no buffer-map preview.
5. `output.test_pattern` has no prop target, so walk pixels cannot walk one prop's wire order.
6. The colour-order wizard has no wire-byte lighting and no apply-from-answers method. The pure `lux_output::color_order::order_from_answers` exists (M1e).
7. `patch.summary` has no per-run or per-universe-span detail. It is needed for port strips, the universe map and the installer sheet.
8. There is no handler for show lock (`sys.config.set`) or `presence.set`. Exit test 7 needs show lock.
9. There is no clip launch / stop method and no clip state topic.
10. The `meters` topic exists only in the M1d tree (`MetersMsg`). It arrives with the M1d merge.

---

## 3. Architecture

### 3.1 Modules

These rows are new. Boundaries are enforced by `MODULE_DEPS` in `eslint.config.js` and tested in `eslint-rules/config.test.ts`.

| Module | Purpose | May import | Banned packages |
|---|---|---|---|
| `@/model` | Typed read models of the mirror Document, command builders, provisional API types. Pure functions only. | `@/net`, `@/gen/*` | react, react-dom, zustand, @vanilla-extract/css |
| `@/viewport` | Renderer (WebGL2 / WebGPU), camera maths, LXPG parse, picking, quality controller, worker runtime and main-thread host. No DOM framework, so it runs inside a worker. | `@/preview`, `@/gen/*` | react, react-dom, zustand, @vanilla-extract/css |
| `@/views` | Mode views, inspectors, view-local stores and hooks. | design, net, preview, state, router, shell, model, viewport | — |
| `@/routes` | gains `@/views` | | |

The shell never imports `@/views`, so the module graph stays acyclic. Instead, `@/routes` wraps `StudioShell` in `ShellContributionsProvider value={WORKBENCH}`.

### 3.2 Contributions seam (`src/shell/contributions.tsx`)

```ts
interface InspectorProps { readonly selection: SelRef }
interface InspectorContribution { readonly kinds: readonly SelKind[]; readonly component: ComponentType<InspectorProps> }
interface ShellContributions {
  readonly modes: Partial<Record<WorkspaceMode, ComponentType>>;
  readonly inspectors: readonly InspectorContribution[];
}
```

* `ModeView` renders the contributed mode if there is one, else the built-in placeholder.
* `InspectorPanel` renders the first inspector whose `kinds` include `selection.k`. If none matches and the kind has no built-in inspector (anything except track, controller and graph), it shows the hint "No inspector is available for this selection yet."
* **Rule:** an owner adds its entry to `WORKBENCH` (`src/views/index.ts`) only in the same change that makes the component render for real. This keeps the app and every existing test green while skeletons exist.

`SelRef` (shell services) was extended additively:

```ts
type SelRef =
  | { k: 'track'|'controller'|'graph'|'prop'|'group'|'assembly'|'subprop'|'canvas'|'scenery'|'view'|'selection'|'bus'; id: string }
  | { k: 'port'; id: string /* controller id */; port: number };
```

`useReveal` routes the new kinds:
* stage kinds → `/stage`;
* `port` → `/output`;
* `bus` → `/perform`.

### 3.3 Stores

All of these are vanilla Zustand stores, one per window, created by the mode view and provided by context. They hold UI state only; the document stays in `@/state`'s mirror.

* **`stageStore`:** tool, view, canvas, split, colour mode, exposure, bulb scale, overlay toggles, multi-selection `{primary, items}`, hover, gizmo space and snapping, bookmarks (persisted in prefs per project), walk.
* **`outputStore`:** controller, port, run, test target, test level (default **1.0**), walk, find query, wizard state, panel.
* **Perform and Show:** hook state only (`useMeters`, `useClipState`, `useShowLock`).

The stage multi-selection is mirrored into the shell selection: its primary item becomes a `SelRef`, which drives the inspector. It is also published as presence once B9's `presence.set` lands.

### 3.4 Preview renderer

**Decision:** a **custom renderer in `@/viewport`**. There is no three.js dependency (deviation, §11). The renderer has two backends:

* **WebGL2** is the reference backend. It is used for goldens, for SwiftShader in CI, and as the fallback.
* **WebGPU** is used when `navigator.gpu.requestAdapter()` succeeds and the quality probe allows it.

Both implement `RendererBackend` (`backend/types.ts`), and a parity test is required (§7).

**Rendering pipeline:**
* Bulbs are instanced quads drawn with vertex pulling from a position texture/buffer.
* The colour buffer is updated per frame from decoded frames, in RGB8 / RGB565 → RGBA8 or half.
* The target is RGBA16F. Bloom uses a 5-level mip chain (downsample/upsample). Tonemapping is **AgX**, with an exposure control.
* A ¼-resolution blurred copy of the viewport is published for glass panels over 3D (§7.2, SC-07-5).
* Picking uses a CPU BVH (`picking.ts`) over LXPG positions, so a pick never needs a GPU readback.
* Overlays (wiring, labels, selection outline) are a second instanced pass. DOM handles sit on top.

**Threading:**
* `createViewportHost` probes `OffscreenCanvas` + `transferControlToOffscreen` + a worker WebGL2/WebGPU context. If all are available, the viewport runs in `viewport.worker.ts`. Otherwise `createViewportRuntime` runs on the main thread (the fallback).
* Main → worker messages follow `MainToViewport`: init, resize, camera, geometry, frame (colour buffers are **transferred**), overlay, pointer, quality, theme.
* Worker → main messages follow `ViewportToMain`: ready, stats, pick, lost/restored.
* The theme crosses as data, because workers may not import `@/design`.

**Data path:**
1. `usePixelPreview` opens a refcounted `pixels` stream with `{decimate, format, hz}` chosen by `PreviewQualityController`.
2. The existing `@/preview` decode worker decodes LXB1 frames.
3. Decoded buffers are transferred to the viewport host, which posts them to the worker without a main-thread copy.
4. LXPG geometry comes from `PixelGeometryCache`, keyed by `(topo, geom)`. It is refreshed on `stage.layout` and requested with the `lxpgFieldsQuery` field mask.

**Quality controller** (`quality.ts`):
* **Inputs:** GPU tier (a probe with a timed draw), link class (RTT and throughput from `@/net`), visible pixel count, viewport size, measured fps, and low-FX mode.
* **Outputs:** stream `{hz, decimate, format}`, bloom on/off, and render scale.
* `POINT_BUDGET` limits the rendered point count per tier.
* Switches use a hysteresis of `HYSTERESIS_MS`, so quality never flaps.
* The effective parameters are shown as a corner badge ("30 Hz · 1/2 · rgb565", 07 §5.5).

**2D:** `raster2d.ts` draws a canvas-2D raster of the decimated frame. It is used for the PiP on tier < 2 and for the Show layout on tablets.

---

## 4. File ownership

The **foundation** files (already written) are typed skeletons. An owner fills in the bodies and may refine the types, but must not rename exports used by other owners without telling them.

| Owner | Files |
|---|---|
| **stage** | `src/model/stage/{doc,commands,read,paths}.ts`; `src/viewport/**` (all: lxpg, camera, protocol, backend/*, quality, runtime, worker, host, raster2d, synthetic, geometryCache, picking); `src/views/stage/**` |
| **patch** | `src/model/patch/{view,commands}.ts`; `src/views/output/**` |
| **design** | `src/design/widgets/{SegmentedControl,Select,Slider,TagInput,Vec3Field,Toolbar,InspectorSection,TreeList,SwatchPicker,PerfHud}.tsx` (+ `.css.ts`, tests); `src/model/mixer/doc.ts`; `src/views/perform/**`; `src/views/show/**`; the `/design` page additions; the mode-specific dock panel contribution (§11); every visual golden |
| **backend** | `src/model/api.ts` (provisional, deleted type by type as generated); `crates/lux-api` handlers and protocol types for B1–B10; `crates/lux-stage` / `lux-output` read functions behind them; `src/gen/proto.ts` regeneration |
| shared (additive only, report each change) | `src/shell/{services,contributions,StudioShell,reveal,index}.tsx`, `src/shell/panels/InspectorPanel.tsx`, `src/routes/*`, `src/views/index.ts` (`WORKBENCH` entries), `src/design/index.ts`, `src/model/index.ts`, `eslint.config.js` |

---

## 5. API additions (backend owner)

Each item below lists the Rust request/response shapes. The provisional TS mirror is in `src/model/api.ts` under the same names. Field names are snake_case on the wire. Each item needs a protocol type in `lux-api` with `ts-rs` export. After that, run `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated` and delete the provisional TS type.

| # | Method / topic | Permission | Request | Response |
|---|---|---|---|---|
| B1 | `stage.emitters` | read | `{ topo?: u64 }` (`Conflict` if it differs) | `{ epoch, topo_version, geom_version, emitters: [{ index, kind: "prop"\|"fixture", prop: Id?, first, len, node_count, strand_first, strand_count, native: [w,h], bounds_min: [x,y,z], bounds_max }] }` |
| B2 | LXPG fixes + `canvas` param on `stage.pixel_geometry` / REST | read | `PixelGeometryParams + { canvas?: Id }` | LXPG with real `bulb_m` and `color` (the prop's design colour) in the emitter table, true `pos_local` (prop-local, before the prop transform), and a `uv` section (field bit 64) for `canvas` |
| B3 | `stage.selection.resolve` | read | `{ text, ranges_limit? }` or `{ expr: SelectionExpr, ranges_limit? }` | `{ ok: true, canonical, expr, count, emitters, ranges: [[first,end)], truncated, dynamic, epoch }` or `{ ok: false, error: { offset, len, message } }` |
| B4 | `stage.canvases` | read | `{}` | `{ epoch, canvases: [{ id, slot, projection, resolution: [w,h], bounds: [[min],[max]], fit_bounds, members, invalid }] }` |
| B5 | `stage.buffer_map` | read, bytes | `{ target: {prop}\|{group}\|{subprop}, style?: BufferStyle }` | LXBM bytes (base64 over WS): header `{magic "LXBM", w, h, count}`, then `count` × `(pixel u32, x u16, y u16)` |
| B6 | `output.test_pattern` gains `target` | live.output | `TestPatternParams + { target?: IdentifyTarget }` | `null`. With a prop target, `single_node.k` counts that prop's wire nodes. `level` defaults to 1.0. |
| B7a | `output.wire_byte` | live.output | `{ controller, port, byte: 0..=3, on }` | `null`. Lights wire byte `byte` of pixel 1 at full level, bypassing colour order. Cleared by blackout and panic. |
| B7b | `output.color_order.apply` | doc.edit | `{ controller, port, answers: [SeenColor], seq }` | `ApplyResult`. Runs `order_from_answers`, then `Set` on the port's `color_order` as one undo entry. `WizardError` → `InvalidParams` with the reason. |
| B8 | `patch.summary { detail: true }` | read | `PatchSummaryParams + { detail?: bool }` | Each `PortSummaryInfo` gains `runs: [RunSummaryInfo]`. Each universe gains `spans: [UniverseSpanInfo]` (shapes in `api.ts`). |
| B9a | `sys.config.set` | admin | `{ show_lock?: bool }` | `null`. `engine.status.show_lock: ShowLockInfo?` (`{by, name, since_ms}`). While it is set, non-admin `cmd.apply` gets `ShowLocked`. |
| B9b | `presence.set` | read | `{ mode, selection: [SelRef], camera? }` | `null` (fan-out on `presence`) |
| B10a | `clip.launch` | live.perform | `{ track, slot }` | `null` |
| B10b | `clip.stop` | live.perform | `{ track? }` | `null` |
| B10c | topic `clips.state` | read | — | `{ epoch, tracks: [{ track, playing: u32?, queued: u32? }] }`, sent on change |
| D1 | topic `meters` (M1d) | read | — | `{ epoch, strips: [{ path, levels: {mean, peak, color: [r,g,b]} }], master_pre, master_post }` |

**RT rules** (B6, B7a): the overlays reuse the M1e Render overlay path (`Arc<RenderOverlay>` handover, alloc-free `apply`). They add no limiter and no cap, and `level` stays a user multiplier.

**Coordination:** B10 and D1 must be coordinated with the M1d team. Their mixer owns clip-slot instances and the meters topic, so B10 should land in their handler module, or with their review.

### 5.1 Backend status (M1c part A)

B1–B9 are implemented and generated into `src/gen/proto.ts`; `src/model/api.ts` keeps only the B10/D1 shapes and a narrowed `SelectionResolveResult`. Protocol types are in `lux-api` (`stage.rs` for B1, B3–B5 and `stage.export_points`; `patch.rs` for B6–B8; `proto.rs` for B2 and B9), the reads in `lux-engine` (`stage_service.rs`, `patch_service.rs`).

| # | Status | Notes |
|---|---|---|
| B1 | done | `topo` / `geom` mismatch → `Conflict` with `detail: {kind: "stage", expected, current}` (new `ConflictDetail::Stage`). Bounds are finite (non-finite → 0). |
| B2 | done | New LXPG sections `node` (bit 16, u32 wire node), `native_xy` (bit 32, 2 × u32), `uv` (bit 64, 2 × f32, NaN = invalid; needs `canvas`, else `InvalidParams`). The flags section is padded to 4 bytes when a later section follows. `pos_local` comes from the compiled prop geometry (`CompiledStage.geometry`). `color` is the prop's single design colour converted to sRGB (white otherwise). **Deviation:** the model has no preview style, so `bulb_m` is half the median spacing of the prop's consecutive nodes, clamped to 4 mm – 25 cm (35 mm for a single node). |
| B3 | done | `ok` is `boolean` in the generated type (serde has no boolean tags); `api.ts` narrows it to `true` / `false`. `error.offset` is a **byte** offset into `text`, `len` the length of the offending character. |
| B4 | done | `bounds` is derived from the compiled sampling parameters; `projection` is the projection's `kind`. |
| B5 | done | LXBM: `"LXBM"`, u32 `w`, u32 `h`, u32 `count` (little-endian, 16-byte header), then `count` × (u32 pixel, u16 x, u16 y). Without `style`, groups and subprops use the precompiled buffer; with one, `buffer_for`. Missing target → `NotFound`. |
| B6 | done | `target` and `controller` together → `InvalidParams`. The overlay covers the prop's wire runs. |
| B7a | done | Render overlay on the port's lowest wire node, `len` 1, with the solid component mapped through the port's wire order (no Output command). Cleared by blackout and panic; listed in `engine.status.overlays` as `wire_byte`. A byte beyond the port's channel count → `InvalidParams`. |
| B7b | done | One `Set` on `/stage/controllers/{c}/ports/{i}/color_order`, one undo entry; `WizardError` → `InvalidParams`. Rate limited like `cmd.apply`. |
| B8 | done | `runs` / `spans` are omitted unless `detail`. **Mapping:** `overlaps` = the plan reports the run overlapping another (also `spans[].conflict`), `truncated` = the plan addresses fewer nodes than the run's node range asks for, `duplicate` = a mirror run (a second copy of a string), `disabled` = not in the plan or the controller is disabled. |
| B9a | done | The lock lives in the API hub and is merged into `sys.status` / `engine.status` and the status topic. While set, every `doc.edit` method (WS and REST) gets `ShowLocked` (-32012) unless the caller holds the `show_lock` permission (admin only). |
| B9b | done | `presence` topic carries full snapshots `{clients: [{client, name, mode, selection, camera?}]}`, so latest-wins delivery is safe; a client's entry is removed when it disconnects. |
| B10, D1 | **not done** | Owned by the M1d mixer work (coordination rule above); the provisional shapes stay in `api.ts`. |

Also added: `stage.export_points` (WS, read) → `{epoch, csv}`, `GET /api/v1/stage/points.csv`, and `lux-engine export-points` (03 §20 `csv_points`, M1e 03-5). Tests: `crates/lux-api/tests/m1c_api.rs` (permission matrix, show lock, presence), `crates/lux-engine/tests/m1c_api.rs` (every method end to end, wire bytes checked on loopback receivers).

---

## 6. Test obligations

### Unit (vitest)

* **model/stage:**
  * TS builders and readers against the Rust canonical JSON, in both directions. Fixtures are produced by a lux-model test that writes `apps/studio/tests/fixtures/stage/*.json`; the TS test parses them, re-serialises the commands, and the Rust test applies them back.
  * `classifyStagePath` matches the Rust dirty classifier for every path in the fixture.
  * `effectiveEmitterOrder` is tested, and so is `propsTree` stability.
* **model/patch:**
  * `portStrip` / `universeRows` / `installerRows` against the 09 C.2 golden tables (170 / 128, split on/off, `port_alignment`, pins);
  * `installerCsv` with RFC 4180 quoting;
  * the `colorOrderWizard` reducer against the 6 RGB + 24 RGBW truth table.
* **model/mixer:** `readMixer` on the demo project, and the shapes produced by `mixerCommand`.
* **viewport:**
  * `parseLxpg` against fixtures from the Rust writer (every field bit, plus truncation and bad-magic errors);
  * camera maths properties (orbit/zoom invariants, `frameBounds` contains the AABB);
  * `EmitterBvh` pick equals brute force;
  * quality controller hysteresis (no flapping under a noisy fps trace);
  * `syntheticStage` determinism.
* **views:**
  * `stepDraw` state machine and `GizmoDrag` (one gesture per drag, `gesture.end` on cancel);
  * the `predictEmitters` result equals the engine geometry after the round trip (mock engine);
  * every component: render with the mock engine, keyboard operation, `axe` clean.
* **design widgets:** keyboard and ARIA patterns (APG), controlled/uncontrolled behaviour, and the reduced-motion path.
* **shell seam:** `src/shell/contributions.test.tsx` (done).

### Rust (backend)

* B1–B10 handler tests in `lux-api`: permission matrix, shapes, `Conflict` on stale `topo`.
* LXPG `bulb_m`, `color`, `pos_local` and `uv` goldens.
* `selection.resolve` errors carry the same offsets as the 03 parser proptests.
* The colour-order apply produces one undo entry.
* A wire-byte overlay is visible on the next tick, and cleared after blackout and after panic.
* Show lock refuses edits from operators but not from admins.

### Renderer parity

* **WebGL2 vs WebGPU:** the same synthetic scene, compared after tonemap with ΔE2000 ≤ 2 at the 99th percentile. It runs only where an adapter exists; in CI it is skipped with a recorded reason.
* **CPU reference:** `raster2d` vs WebGL2 on gradient sample points (exit test 9).

### Playwright e2e (`tests/e2e`, mock engine)

* stage: place a prop, transform it with the gizmo (one undo entry), draw a polyline/matrix, the multi-select inspector, a selection builder error;
* canvases fit;
* output: drag-to-patch, click-to-address ↔ `patch.lookup`, find address ↔ `patch.find`, walk pixels → `TestPattern::SingleNode` with `target`, colour-order wizard, installer CSV download;
* perform: fader gesture, mute/solo, clip launch;
* show: lock banner.

---

## 7. Visual goldens

Goldens are generated **only** in the pinned container (`pnpm e2e:docker:update`), on Chromium, using the WebGL2 backend with SwiftShader.

| Golden | Content |
|---|---|
| VD-5 light as content | Stage, synthetic 10 k-pixel gradient scene with bloom on, fixed camera |
| VD-5b | the same scene with bloom off (low-FX) |
| VD-6 low-FX variants | the Stage, Output and Perform screens with low-FX forced |
| VD-7 glass over 3D | a floating toolbar over the viewport, using the ¼-res copy |
| VD-9 per mode | the Stage, Output, Perform and Show default screens on the demo project |
| Stage screens | prop inspector (matrix, tree, polyline), props list with tags, selection builder with an error, canvas view, wiring overlay, import review |
| Output screens | devices panel, port strips with an overflow segment, universe map with a conflict, guardrails, colour-order wizard steps, installer sheet (print CSS) |
| Perform screens | strips with meters frozen (deterministic meters fixture), clip grid with playing and queued slots |
| Show screens | locked and unlocked |
| `/design` | one section per new widget × state matrix (VD-3 geometry asserts for Slider, SegmentedControl, ToolButton) |

---

## 8. Performance plan (§23.2 Stage scenario, M1c exit criterion)

**Target:**
* UI holds 60 fps;
* the viewport renders at ≥ 50 fps;
* main-thread p95 ≤ 12 ms (hard gate 16.7 ms on CI runners);
* scenario: 1 M pixels, 3D, bloom, 30 Hz decimated stream.

**Harness:**
* A `syntheticStage(1_000_000)` LXPG and `syntheticColours` frames, served by the mock engine as a real LXB1 `pixels` stream with `decimate` honoured. This exercises the same decode path as the engine.
* The dev-only route `/__perf/stage` mounts `StageMode` against the mock engine. It is compiled out of production builds.

**Measurement** (Playwright `tests/e2e/perf.spec.ts`):
* main-thread rAF deltas through a `PerformanceObserver` on long tasks plus rAF timestamps, over 10 s after a 3 s warm-up;
* viewport fps, decode ms and upload ms from `ViewportStats` (posted by the worker, read through `window.__luxPerf`);
* stream bytes/s.

The results are written as a JSON artifact and a `PerfHud` screenshot.

**Caveat:** SwiftShader is not representative for GPU fps. On CI the main-thread p95 and the decode budgets gate the build, while viewport fps is recorded but does not gate. The viewport fps gate runs on the reference laptop (spine §15) using `pnpm e2e --project=e2e --grep @perf` with a hardware GPU, and the result is recorded in the M1c verification report.

---

## 9. 07 §27.6 exit tests

| # | Test | Status in part A | Notes |
|---|---|---|---|
| 1 | connect, mirror equals snapshot | in scope | already covered for the shell; extend to the Stage view |
| 2 | node palette, ghost, auto-converter glyph | **done in part B2** (mock: `tests/e2e/graph-panels.spec.ts`; real engine: `tests/real/graph.spec.ts`, `tests/real/graph-editor.spec.ts`) | the engine checks the new node and edge (`doc.get`), the converter glyph and that `graph.diagnostics` clears |
| 3 | fader in edit/show mode, undo entries | **done** (`tests/e2e/perform.spec.ts`, `shell.spec.ts`, real engine: `tests/real/perform.spec.ts`) | Perform strips; bus/send/insert drags commit one `Set`; on the real engine the document is unchanged mid-drag while the render follows `live.set` |
| 4 | kill WS mid-gesture | **done** (`tests/e2e/perform.spec.ts`) | Perform fader shows the engine value after resync |
| 5 | resume within / after 60 s | in scope | |
| 6 | two contexts, same fader, preemption | **done**, without the holder name (`tests/e2e/perform.spec.ts`) | last writer wins on both clients |
| 7 | show lock from context A | **done** (`tests/e2e/perform.spec.ts`, `showViews.test.tsx`, real engine: `tests/real/perform.spec.ts`) | the mock and the real engine refuse edits with `ShowLocked` for sessions without `show_lock`; the real test pairs a second profile as `editor` |
| 8 | thumbnails ≤ 8 tap streams | **done in part B2** (mock e2e, `decideTaps` unit tests; real engine: `tests/real/graph.spec.ts`) | 12 visible nodes → ≤ 8 open `node_tap` streams on the engine; the set changes after settle, never during a pan |
| 9 | pixel preview of a gradient vs expected colours | **done** (`tests/visual/stage.spec.ts` static gradient golden; real engine: `tests/real/stage.spec.ts` live pixels, dark when muted) | WebGL2 + SwiftShader |
| 12 | blackout NOT SENT while disconnected | **done** for Perform/Show (`tests/e2e/perform.spec.ts`) | buttons disabled with a reason; the shortcut is refused too |

The §23.2 Stage scenario is covered by §8.

---

## 10. Order of work

1. **backend:** B1, B2, B3, B8 first, because the stage and patch views depend on them. Then B6, B7, B4, B5, B9, B10.
2. **stage:** `@/viewport` (lxpg → camera → WebGL2 backend → runtime/host → quality), then `StageMode`/`StageViewport`, then the inspectors and lists. Register `modes.stage` and the stage inspectors in `WORKBENCH` once they render.
3. **patch:** `model/patch`, then `OutputMode` and its panels, then the wizard and installer sheet. Register `modes.output` and the `port` inspector.
4. **design:** widgets first (the stage and patch owners consume them), then Perform, Show, the dock-panel contribution and the goldens.

---

## 11. Deviations

| Spec | Says | Decision | Why |
|---|---|---|---|
| 07 §10 | three.js-based preview | custom WebGL2/WebGPU renderer in `@/viewport` | Instanced bulbs + bloom + AgX is a small, fixed pipeline. A custom renderer avoids roughly 600 kB, runs the same in a worker, lets the parity test cover both backends, and keeps the colour path exactly specified. |
| 07 §6.3 | port selection `{controller, port}` | `SelRef {k:'port', id: <controller>, port}` | Every `SelRef` keeps an `id`, so focus keys and reveal stay uniform |
| 07 §4 module layout | editors inside the shell | separate `@/views` contributed through `ShellContributions` | Keeps the shell free of editor imports and the module graph acyclic |
| 07 §6.2 | mode-specific dock panels | deferred to a design-owner change | `layoutModel` / `PANEL_IDS` changes affect persisted prefs and need a migration |
| — | generated API types | provisional `src/model/api.ts` until B1–B10 land | lets the editors be built in parallel; `tsc` flags drift on regeneration |
| 07 §27.6 | tests 2 and 8 | deferred to part B | they need the node editor |
| 07 §13.2/§13.3 | meters (D1) and clip launch (B10) | negotiated features `meters.v1` / `clips.v1` (hello `features`) | the engine on this branch serves neither; Perform hides meters and makes the clip grid read-only with a reason until it advertises them (the mock does) |
| 07 §13.2 | insert reorder | `Set` of the whole reordered `inserts` array | `MixerCommand` has no `move_insert`; `Insert` has exactly the fields the reader keeps |
| 04 §6 / 09 C.6 | identify/test caps | none; defaults 100 % | user decision (no brightness/strobe caps) |
| — | entity ids `prefix_random` | ULIDs (`newUlid`, `@/model`) | the engine (`lux_core::id::Id<T>`) refuses any other id; found by the real-engine integration (§12) |

## 12. Integration with the real engine (part A)

`lux-engine studio` serves the built Studio; `pnpm e2e:real` (`tests/real`, CI job `studio-real`)
runs every flow below against the debug engine on a copy of `examples/first-light`, checking the
engine side with a scripted client (`doc.get`, `sys.status`, `stage.*`, the decoded `pixels`
stream) and the wire with `tools/lux-recv`.

| Area | Real-engine test | What is checked on the engine / wire |
|---|---|---|
| Stage geometry fast path | `stage.spec.ts` › stage edits | `geom_version` moves, `topo_version` and pixel count do not; the preview stays live |
| Stage topology remap | same | node count 300 → 200: stream and preview remap; undo/redo remap back and forth |
| Undo/redo, save, reopen | same | one history entry per edit; `stage/props.json` on disk; reopen restores the saved stage |
| Live preview | `stage.spec.ts` › 3D preview | the viewport glows with the show; muting both tracks darkens it |
| Click-to-address (09 C.4) | `stage.spec.ts` › click-to-address | a click on a lit LED selects its prop and shows `patch.lookup`'s address |
| Selections, groups (B3) | same | `stage.selection.resolve` count and parse-error column; *Save as group* adds `/stage/groups/*` |
| Canvases (B4) | same | *Add* compiles a canvas (`stage.canvases`); the 2D view opens and returns |
| Place / delete | same | the engine renders the placed prop (pixel count up) and drops it on Delete |
| Test pattern, Esc, Output blackout, find | `patching.spec.ts` | red at 100 % lights the wire with the master at 0; Esc blacks it; blackout `Confirmed`; `patch.find` |
| Walk pixels (B6) | `patching.spec.ts` | one LED at a time on sACN, node 300 at the far end, wrap, Stop |
| Port settings, wizard, universe map (B7) | `patching.spec.ts` | reverse round trip + undo; `output.wire_byte` lights the wire; `color_order.apply` one entry; `patch.lookup` from the map |
| Guardrails | `patching.spec.ts` | a capacity edit raises S0809 from the engine's patch check; undo clears it |
| Perform | `perform.spec.ts` | opacity drag: document unchanged mid-drag, render follows, one entry; blend; mute blacks the wire; meters/clips feature state |
| Show | `perform.spec.ts` | entering Show stops a running test pattern; the show lock refuses a paired editor's edits, the admin keeps editing; Show blackout on the wire |
| Output basics | `output.spec.ts` | arming, controller health, master fader and blackout on sACN, Art-Net and DDP |

Fixes made during the integration:

* **Entity ids.** New props, groups, assemblies, canvases, views and saved selections used
  `prefix_random` ids, which the mock accepted and the engine refused (`invalid ULID length`), so
  placing a prop or adding a canvas failed against a real project. The Studio now makes ULIDs
  (`src/model/ulid.ts`, tested against the ULID spec), and the mock engine refuses non-ULID ids
  the way the engine does, so the mock suites catch a regression.
* **Click-to-address in the stage viewport** (09 C.4, requested by the patch owner): a pick shows
  `AddressReadout` (`patch.lookup`) in the viewport.
* **Show mode stops test patterns** on entry and whenever one starts while Show is open, with a
  toast (07 §12, §19.6 item 7; requested by the patch owner).
* **Prop inspector patch line** uses the patch model's 1-based `portLabel` ("Port 1").
* **Shell landmark** (axe `aria-allowed-role`): `<main>` now wraps the mode `tabpanel` instead of
  carrying the role; the axe filters in the Stage and Output visual specs are gone.
* CI: the `studio` matrix job also runs `pnpm build`; `studio-real` runs the new specs.

Known limits: the real engine does not serve `meters` (D1) or `clip.*` (B10) yet, so those are
covered by the mock only; the 60 fps / 1 M-pixel target is measured only on hardware GPUs (§8);
the S0806/S0807 one-click fixes are exercised against the mock and by the engine's own
`patch.fix` tests, because First Light has one run per port (no overlap or pin gap to fix).
