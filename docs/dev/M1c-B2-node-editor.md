# M1c part B2: the node editor

Branch `claude/m1c-node-editor`. Part A (`docs/dev/M1c-frontend.md`) built every M1c editor except
the node editor (S7 / 07-8). This document plans part B2: the Content-mode graph editor.

It covers the graph canvas, the node palette, typed ports and wires, auto-converter previews,
inline diagnostics, live thumbnails, the parameter inspector, subgraphs, presets, opening graphs
from Perform, keyboard paths, and large-graph performance. It closes 07 §27.6 tests 2 and 8 and
VD-5 for node thumbnails, which part A deferred (M1c-frontend §9).

M1c B1 (WGSL shader nodes and the GPU texture path) is a separate run. The WGSL code editor of
07 §8.11 waits for B1 to merge. This run designs the inspector seam it will plug into (§4.4).

**Skeleton convention (same as part A):** a body that is not written yet is
`throw new Error('owner: <key> agent')`. The app builds, typechecks, lints and passes its tests,
because no skeleton is reachable at runtime. `WORKBENCH` registers neither `modes.content` nor
the `node` inspector until the change that makes each one render for real (M1c-frontend §3.2 rule).

**User decisions that apply everywhere:**

* There are **no brightness or strobe caps** anywhere. Param widgets use the descriptor's range
  and nothing narrower. No widget adds a limiter or a level warning.
* Users are **unlimited**. There is no node-count, wire-count or preset-count limit in the UI.
  The only bound is the engine's 8 preview slots for live thumbnails, and even then every node
  keeps its last thumbnail (§4.3).
* The goal is **not a Jinx! clone**. We borrow the strongest ideas from TouchDesigner, ComfyUI,
  Resolume and Bitwig wire editors, then go further. Examples: converter glyphs on the wire,
  resolved-type wire colours, drop-class previews, and delete-with-reconnect.

Owner keys: **canvas** and **panels**.

---

## 1. Scope

| Brief item | 07 / 02 section | Owner | Where (`src/…`) |
|---|---|---|---|
| Graph canvas: pan, zoom, minimap, box select, multi-drag, snapping | 07 §8.1 | canvas | `views/graph/canvas/*` |
| Wire drag with type-checked compatibility and auto-converter insertion preview / glyph | 07 §8.3, §8.4; 02 §3.5, §3.6 | canvas | `model/graph/types.ts`, `canvas/interaction.ts`, `canvas/WireLayer.ts`, `canvas/ConverterGlyphs.tsx` |
| Reroute | 07 §8.10 | canvas | `lux.struct.reroute@1` nodes, drawn as dots (§3.5) |
| Copy, paste, duplicate, delete with reconnect | 07 §8, §4.5 | canvas | `model/graph/fragment.ts`, `commands/clipboard.ts` |
| Undo per gesture via graph commands | 07 §4.7; 01 §6.5 | canvas | `commands/graphEdits.ts` |
| Node palette: search, categories, ghost node preview | 07 §8.2 | panels | `model/graph/catalogue.ts`, `panels/NodePalette.tsx`, `panels/GhostNode.tsx` |
| Nodes with type-coloured ports | 07 §8.3 | canvas | `canvas/NodeCard.tsx`, `canvas/PortHandle.tsx` |
| Inline diagnostics (`graph.diagnostics`) and quick-fixes | 07 §21.4; 02 §19 | panels | `panels/NodeDiagnosticBadge.tsx`, `DiagnosticsGutter.tsx`, `QuickFixMenu.tsx` |
| Bypass and mute | 02 §8.6 | canvas (card toggles, actions) | `set_bypass` |
| Live thumbnails through `node_tap`, at most 8 tap streams, driven by visibility | 07 §8.6, §7.10 | panels | `views/graph/thumbnails/*` |
| Inspector with a widget for every `ParamKind`, built from the part A widgets | 07 §8.7 | panels | `views/graph/inspector/*`, `model/graph/params.ts` |
| Subgraph enter/exit and exposed params | 07 §8.5; 02 §4.3 | canvas (navigation), panels (banner, dialog) | `graphEditorStore` (`enter` / `exitTo`), `panels/Breadcrumb.tsx`, `SubgraphBanner.tsx`, `ExposeParamDialog.tsx` |
| Presets: apply and save | 07 §8.9; 02 §16 | panels | `panels/PresetBar.tsx`, `inspector/NodePresetsMenu.tsx`, `panels/nodePresets.ts` |
| Choosing a track's or clip's graph from Perform or Content | 07 §8.6 "which instance" | panels | `panels/graphNavigation.ts`, `panels/GraphPicker.tsx` |
| Keyboard paths and accessible names | 07 §22 | both | §8 |
| Large-graph performance: virtualised, a 500-node graph stays interactive | 07 §23.2 | canvas | §6 |
| Comments and frames (`Graph.ui`) | 07 §8.10 | canvas | `model/graph/doc.ts` `GraphUiDoc` |
| 07 §27.6 tests 2 and 8, VD-5 for thumbnails | 07 §27.6, §7.11 | both | §9 |

Not in this run:

* the WGSL code editor (after B1; seam in §4.4);
* the per-node perf overlay (§8.8 needs the engine's `telemetry_frames` stream, which is not
  served yet; see §11);
* ELK auto-layout (§11).

---

## 2. Engine API inventory

### 2.1 What the editor uses (all present)

| Need | Method / topic / stream | Shape (generated `src/gen/proto.ts` unless noted) |
|---|---|---|
| Graph document | `doc.snapshot` + `doc.patch` | `/graphs/{id}`: `Graph` JSON (02 §4.1). Nodes and edges are `IndexMap`s keyed by ULID. `ui` is opaque to the engine and owned by the editor. |
| Graph edits | `cmd.apply` with `{kind: "graph", args: GraphCommand}` | `GraphCommand` (`lux-commands/src/command.rs`), tagged by `op`: `add_graph`, `remove_graph`, `replace_graph`, `add_node`, `remove_node(s)`, `connect` (replaces the edge into an input), `disconnect`, `set_param` (`value: null` resets), `move_nodes` (UI-only, coalescable), `set_bypass`, `set_subgraph`, `expose_param`, `unexpose_param`, `group_into_subgraph`, `explode_subgraph`, `save_preset`, `delete_preset`, `recall_preset`, `apply_node_preset`, `set_shader_source`. Typed mirror: `model/graph/commands.ts` `GraphOp`. |
| Node label, error policy, `Graph.ui` | `cmd.apply` `set` | `/graphs/g/nodes/n/label`, `/graphs/g/nodes/n/on_error`, `/graphs/g/ui` (the `GraphField::Ui` anchor) |
| Inner params of an inline subgraph | `cmd.apply` `set` | `/graphs/g/nodes/host/subgraph/Inline/nodes/inner/params/k` (02 §4.4) |
| Undo / redo / history | `undo`, `redo`, `history.list`, `history.jump` | one entry per envelope or per gesture group |
| One undo entry per multi-envelope gesture | `gesture.begin` / `gesture.end` + `cmd.apply {group}` | `GroupRef {gesture}` |
| Live param scrubs | `live.set` / `live.release` / `live.capture` | the live path of the focused instance from `ctl.slots`, for example `/tracks/{t}/clips/{c}/graph/nodes/{n}/params/{k}`. Its document home is `/graphs/g/nodes/n/params/k` (`lux-commands` `live_to_doc`). |
| Built-in node catalogue | generated `src/gen/nodes.ts` | `NODE_DESCRIPTORS` (115 types). `ParamSpec` kinds: `float`, `int`, `bool`, `enum`, `color`, `vec`, `seed`, `selection`, `text`. `unit` ∈ `None`, `Percent`, `Seconds`, `Beats`, `Hz`, `Degrees`, `StageMeters`. |
| Port compatibility (M0 summary) | generated `src/gen/compat.ts` `COMPAT`, `RATE` | `same` / `promote` / `rasterize` |
| Resolved port types (R8) | `graph.types` | `{graph, instance?}` → `{epoch, ports: [{node, port, dir, resolved: PortType JSON, rate, latency}]}` |
| Diagnostics and quick-fixes (02 §19) | `graph.diagnostics`, plus the `diag` topic for compile diagnostics | `{graph}` → `{diagnostics: [{diagnostic, fixes: [{label, commands}]}]}` |
| Thumbnails (R14) | `stream.open {kind: "node_tap", rate_hz, params: NodeTapParams}` | `{graph, instance?, node, port, preview: {thumb: [w, h]} \| "scalar"}`. Frames are kind 3: a 6-byte image sub-header, then RGBA8 (codec 1) or f32×4 (codec 16, scalar). The engine has **8 preview slots in total** (`lux-engine` `NODE_SLOTS`), shared by every client. Tap changes are debounced 150 ms. A tap recompiles only the tapped graph. |
| Library graphs (linked subgraphs) | document `/graphs/{id}` with `kind: "Library"` | — |
| Show lock / read-only | `engine.status.show_lock`; `ShowLocked` on `cmd.apply` | part A B9 |
| Session mode (edit/show) | `session.set {show_mode}` | inspector gestures: commit vs live only |

### 2.2 Added by this run (implemented, tested, generated)

| # | Item | Shape | Files |
|---|---|---|---|
| G1 | **Full `plan_conversion` matrix for the Studio** | `compat.ts` now also exports `AutoConverterName` (11 converters), `AUTO_CONVERTERS: Record<name, {nodeType, glyph, label}>` (from `AutoConverter::node_type/glyph/label`), `ConversionPlan = {ok: true, chain, promote} \| {ok: false, code: 'E0301' \| 'E0202', message}` and `PLAN[from][to]` (a missing entry means `E0201`). Every entry is generated from `lux_graph::convert::plan_conversion`, so the editor's drop classes and glyphs equal what the compiler inserts. | `crates/lux-api/tests/generated.rs` (`plan_ts`), `apps/studio/src/gen/compat.ts` |
| G2 | **`graph.node_types`** (read) | params `GraphNodeTypesParams {graph}`, result `GraphNodeTypesResult {descriptors: NodeDescriptor JSON[], diagnostics: Diagnostic[]}`. Returns the descriptors of the graph's **registered user types** (`user.shader:<sha256>`, including those inside inline subgraphs), sorted by type ref, in the same JSON shape as `nodes.ts`, plus `E0701` for sources that do not reflect. Built-in types stay in the generated catalogue. Unknown graph → `InvalidParams`. Permission: `read`. | `lux-api` `proto.rs`, `schema.rs`, `control.rs` (`RequestBody::GraphNodeTypes`), `session.rs`; `lux-engine` `graph_fixes.rs` (`graph_node_types`, two tests), `service/control.rs`; `lux-graph` `registry.rs` (`descriptor_json` extracted from `export_descriptors`, additive) |

Regenerate with `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`. The TS views of both
are re-exported from `@/model` (`model/graph/index.ts`).

### 2.3 Gaps (not implemented here; exact shapes for the owners)

| # | Gap | Effect on the editor | Proposed shape | Decision for B2 |
|---|---|---|---|---|
| X1 | Graph commands cannot address an **inline subgraph** (`graph_mut` only resolves `doc.graphs`) | structural edits inside an inline subgraph | every node/edge `GraphCommand` gains `#[serde(default, skip_serializing_if = "Vec::is_empty")] at: Vec<NodeId>` (inline host chain from `graph`), resolved by `view::graph_mut_at(doc, g, &at)`; inverses carry `at` | B2 sends **one `set_subgraph`** with the rewritten inline graph per gesture (`editAt`, §3.6). This is correct and gives one undo entry, but it recompiles the whole subgraph. Inner **param** edits use `set` on the inner pointer, so they stay on the value fast path. **Closed in M1c-C1** (`GraphEdit.at`, feature `graph.at.v1`; real e2e `c1-graph.spec.ts`). |
| X2 | No `MaterializeConverter` command (02 §4.7) | "Materialize" on a converter glyph | `materialize_converter {graph, edge}` → hidden converter node with its derived id, so its state survives | B2 materializes with `add_node` per chain step + `connect`s (fresh ids, so converter state restarts). Recorded deviation. **Closed in M1c-C1** (`materialize_converter`, `graph.materialize.v1`: the hidden node's derived id; a node-less Rasterize is not materializable). |
| X3 | No edge `conv` params (`EdgeConversionParams`, 02 §3.6; the model says "not in M1") | glyph mini-inspector has nothing to edit | `Edge.conv: Option<EdgeConv>` + `set_edge_conv {graph, edge, params}` | inspector shows the chain read-only |
| X4 | No project-level **node preset** store (02 §16.1 `NodePreset` has no document home) | "Presets ▾" in the node inspector | `/project/node_presets/{id}: {ty, name, values}` + `save_node_preset` / `delete_node_preset` | node presets live in Studio **prefs** per type (`nodePresets.ts`); graph presets are the document feature. **Closed in M1c-C1** (`/project/node_presets`, `node_presets.v1`; prefs presets migrate). |
| X5 | `telemetry_frames` stream is not served | per-node perf overlay (07 §8.8) | 01 §17.1 `FrameStats.nodes` | out of B2 (§11). **Closed in M1c-C1** (`telemetry_frames` kind 7, `telemetry.frames.v1`; CPU per-step and GPU timestamp timings). |
| X6 | `ReplaceNodeType`, `PasteGraphFragment` (02 §4.7) | — | — | not needed: paste is `add_node`×n + `connect`×m in one envelope with client ULIDs (07 §4.5 ghosts) |
| X7 | Preview slots are global (8 per engine), not per graph instance (02 §8.9) | two Studios compete for thumbnails | per-session slot budget in `NodeTapRegistry` | the scheduler handles refusals: "busy" chip, retry on the next decision, last bitmap kept. **Closed in M1c-C1** (8 taps per session and instance from a 16-slot pool; `Busy` carries a message). |

---

## 3. Architecture

### 3.1 Rendering decision

07 §8 names React Flow. We render the editor ourselves, in the same way part A built its own
viewport instead of using three.js (M1c-frontend §11). The reasons:

* React Flow is not a dependency, and adding it means about 150 kB of extra code and styling
  that we would have to override for the black-glass recipe;
* we need deterministic geometry (no DOM measuring) so 500 to 2 000 nodes stay inside the frame
  budget;
* we need canvas-drawn wires with glow, and an imperative thumbnail path (07 §8.1 already asks
  for imperative thumbnails).

| Layer (back to front) | Technique | Why |
|---|---|---|
| Background dot grid | CSS gradient on the canvas element, scaled with zoom | no draw cost |
| Wires | **one `<canvas>` 2D** (`WireLayer`), redrawn in the shared frame scheduler only when dirty. A glow stroke plus a core stroke, colour from the **resolved** type, culled to the visible world rect. | 1 000+ wires as SVG nodes cost layout/paint per pan. A canvas costs O(visible wires) per dirty frame, and glow is a second stroke instead of a filter. |
| Nodes | **DOM** cards (`NodeCard`, `memo`) inside **one transformed layer** (`translate(…) scale(…)`). Pan/zoom changes one style, with no React render. | Glass styling, focus, ARIA and text all come with the DOM. Only visible cards are mounted (§6). |
| Converter glyphs | DOM buttons at curve midpoints, only for visible `auto` edges | keyboard and screen-reader reachable |
| Ghosts, marquee, drag wire | overlay elements / the wire canvas | follow the pointer within the same frame |
| Thumbnails | per-node `<canvas>` (`bitmaprenderer`) fed `ImageBitmap`s from **one shared WebGL2 bloom compositor** per editor | respects DOM z-order (dragged cards cover others); bloom per 07 §7.10 at ≤ 0.3 ms per update |
| Minimap | small `<canvas>` in a floating glass panel | type-coloured blocks, viewport rectangle |

**Hit testing** never uses the DOM:

* nodes come from the `SpatialIndex`;
* ports come from `nodeGeometry` anchors;
* wires use the sampled distance to the curve (≤ 6 screen px).

The canvas therefore resolves `pointermove` in O(log n) without forcing layout, and the
interaction reducer is testable with no DOM at all.

**Visual language** (07 §7):

* the canvas is the `canvas` elevation; node cards are `raised` glass, using the pre-composited
  fill without `backdrop-filter` because the canvas behind them is flat;
* the palette, minimap, popovers and the edge inspector are `floating` glass with blur;
* category accent chips glow, and the glow intensity follows live state: a tap is active, or
  the thumbnail luminance;
* selection is an accent ring with a 1 px lift;
* bypass dims the card and shows a bypass glyph; errors show a red header glyph (never colour
  alone, VD-10);
* port shapes follow the 07 §8.3 table;
* wire colour comes from `tokens.color.port`;
* low-FX drops the glow stroke and card parallax;
* reduced motion turns off wire activity pulses and the 160 ms subgraph zoom.

### 3.2 Modules

There are no new top-level modules. B2 lives in `@/model` (pure) and `@/views` (React), so
`MODULE_DEPS` in `eslint.config.js` is unchanged.

```
src/model/graph/            pure: no React, no store (banned packages as for @/model)
  doc.ts                    canvas: GraphDoc/NodeDoc/EdgeDoc/GraphUiDoc read, GraphTarget, pointers
  types.ts                  canvas: PortType/Spec parse, portLook (colour/shape/wire), DropClass from PLAN
  commands.ts               canvas: GraphOp mirror, graphCommand, LocalEdit, editAt (inline rewrite)
  fragment.ts               canvas: copy/paste/duplicate, delete-with-reconnect
  catalogue.ts              panels: NodeCatalogue (built-in + graph.node_types), categories, searchNodes
  params.ts                 panels: ParamWidgetKind per ParamSpec/unit, values, clamp, format
  index.ts                  barrel + generated API re-exports (graph.types/diagnostics/node_types, NodeTap*, PLAN)
src/views/graph/
  GraphMode.tsx             canvas: the Content mode view (composition)
  graphEditorStore.ts       canvas: UI store (target, viewport, selection, interaction, palette, pinned, instance)
  graphContext.ts           canvas: store/read hooks; panels: useCatalogue/useResolvedTypes/useGraphDiagnostics
  canvas/                   canvas: GraphCanvas, NodeLayer, NodeCard, PortHandle, WireLayer, ConverterGlyphs,
                            Minimap, interaction (reducer), viewportMath, spatialIndex, nodeGeometry, wireGeometry
  commands/                 canvas: graphEdits (submit/predict/ghost/gesture), graphActions (registry + keys), clipboard
  panels/                   panels: NodePalette, GhostNode, Breadcrumb, GraphPicker, graphNavigation, SubgraphBanner,
                            ExposeParamDialog, PresetBar, nodePresets, DiagnosticsGutter, NodeDiagnosticBadge, QuickFixMenu
  inspector/                panels: NodeInspector, ParamRow, paramWidgets, paramPanels (extension seam),
                            NodePresetsMenu, EdgeInspector
  thumbnails/               panels: tapScheduler, useNodeTaps, imageFrame, thumbnailCache, bloomCompositor, NodeThumbnail
```

Styles go in `*.css.ts` next to their components, are created by their owners, and use tokens
only (lint `no-raw-color` / `no-raw-shadow`). No two files may differ only by case or by
`.ts`/`.tsx`, because `tests/node/hygiene.test.ts` guards this for Windows and macOS. For
example, do not add `graphMode.ts` next to `GraphMode.tsx`.

### 3.3 Shell integration (shared files, additive)

* `SelRef` gains `{k: 'node', id, graph}` (`src/shell/services.tsx`). `useReveal` routes it to
  `/content` like `graph` (`src/shell/reveal.ts`). Exhaustive switches over `SelRef['k']` gained
  the case, of which there is one: `views/stage/OrgInspector.tsx`, `body = null`.
* `WORKBENCH` (`src/views/index.ts`) gets two entries, each added in the change that makes it
  render:
  * `modes.content = GraphMode` (canvas);
  * `{kinds: ['node'], component: NodeInspector}` (panels).

  The barrel already exports both, outside `WORKBENCH`.
* The editor mirrors its primary selection into the shell selection as `{k:'node', id, graph:
  target.root}`, which drives the inspector panel. An empty selection selects `{k:'graph', id}`.
* Perform's strips and clip grid get an "Edit graph" action through `useOpenGraph`
  (`graphNavigation.ts`). This is a small additive change in `views/perform/*`, coordinated
  with the A2 team in `/home/user/luxgraph`. Until it merges, the graph picker covers the flow.
* `DiagnosticsPanel` (`src/shell/panels/DiagnosticsPanel.tsx`) maps `/graphs/{g}/nodes/{n}`
  targets to `{k:'node'}` (panels, additive).
* Dev-only perf route `/__perf/graph` (`src/routes/routes.tsx`, canvas): it loads a synthetic
  500/2 000-node graph into the mock document (§6).

### 3.4 Stores and data flow

```
mirror ⊕ pending (state/doc)                     graph.types / graph.diagnostics / graph.node_types (RPC caches)
        │ memo selector (readGraphAt(view, target))          │
        ▼                                                    ▼
   GraphRead {graph, issues} ──► geometry (nodeGeometry per node, cached by node ref + LOD)
        │                         │
        │                         ▼
        │                   SpatialIndex (incremental) ──► visible set ──► NodeLayer / WireLayer / glyphs
        ▼
 graphEditorStore (UI only: target, viewport, selection, interaction, palette, pinned, focusedInstance)
        │ gestures → interaction.step → effects
        ▼
 commands/graphEdits → EngineSync.submit({commands, label, predict | ghost, group})
```

* **The document is never copied into the editor store.** `readGraphAt` is memoized on the graph
  subtree's identity. Immer's structural sharing keeps untouched nodes identical, so geometry and
  cards recompute only for nodes that changed (07 §8.1 "memo with ids + version counters").
* **Optimistic edits** follow 07 §4.5 exactly:

  | Op | Behaviour until confirmed |
  |---|---|
  | `move_nodes`, `set_param`, `set_bypass`, the label `set`, `set /ui` | **predicted**: the prediction writes the same JSON the engine will |
  | `add_node`, `connect`, paste | **ghosts**: `GhostSpec {kind: 'create', path: /graphs/g/nodes/n, value}`, drawn dashed |
  | `remove_nodes`, `disconnect` | ghost `remove`: faded with strike-through |
  | `group_into_subgraph`, `explode_subgraph`, inline `set_subgraph` rewrites | spinner on the invoking card |

  A rejection drops the op, so the view returns to the mirror, and the failure is reported
  (toast plus the inline error at the control, through `reportFailure`).
* **Drags.** The offset is transient store state applied by transform. The drop sends one
  `move_nodes`, and the prediction keeps the nodes where they were dropped, so there is no
  snap-back.
* **Scrubs.** Inspector scrubs use the existing `GestureController` (`useLiveParam` style):
  * if the focused instance has a slot: `live.set` while dragging, then commit;
  * if not: `set_param` inside a `gesture.begin` group.

  Either way it is one undo entry. In Show mode it is live only.
* **The RPC caches** (`useResolvedTypes`, `useGraphDiagnostics`, `useCatalogue`) refetch:
  * when the graph subtree changes (debounced 250 ms);
  * on `diag` messages (compile epochs);
  * when the focused instance changes.

  Responses older than the latest request are dropped (by sequence number).

### 3.5 Wires, converters, reroutes

* **Wire colour** is the source port's *resolved* type from `graph.types` (07 §8.3, R8). Before
  the first answer, or for an unknown type, the wire is grey with a "?" glyph.
* **Drop classification.** `classifyDrop(from, to)` looks up `PLAN[from][to]` from the
  generated plan (G1):

  | Plan result | Drop class |
  |---|---|
  | `chain: []`, no promote | `exact` |
  | `chain: []`, `promote: true` | `promote` |
  | non-empty chain | `auto`, with its glyph from `AUTO_CONVERTERS` |
  | `E0301` with a registered reduction node | `explicit`, offered in a popover (07 §8.4) |
  | other errors / `E0201` | `none`, with the reason |

  For polymorphic ports (`Var` / `Lifted` specs) the classification uses the best class among the
  types the port admits.
* **Highlighting while dragging** (07 §8.4 table):

  | Class | Port highlight |
  |---|---|
  | `exact` / `promote` | solid port-colour ring |
  | `auto` | ring + converter glyph preview |
  | `explicit` | dashed ring |
  | `none` | dimmed, cursor "not allowed" |

  Dropping onto an input that already has a wire replaces that wire: the old wire fades out, and
  it is one `connect` (02 I1).
* **Converter glyphs.** A converter glyph sits on every edge whose types plan an `auto` chain.
  Clicking it opens the `EdgeInspector`, which shows the chain and offers "Materialize" (X2).
* **Reroutes** are real `lux.struct.reroute@1` nodes (the catalogue has them). They are drawn as
  12 px dots with no card. Alt-click on a wire inserts one (`add_node` + `disconnect` +
  2×`connect`, one envelope). The 07 §8.10 `Graph.ui.reroutes` polyline points are not used,
  because the engine types reroutes and the dot is draggable like any node.

### 3.6 Subgraphs

* `GraphTarget {root, chain}`:
  * **inline** host: `enter(host)` pushes the host onto the chain;
  * **linked** host: opens the library graph as a new root, with `readOnlyReason` set and the
    `SubgraphBanner` shown ("Edit library…" clears read-only; "Unlink" sends `set_subgraph`
    with an inline copy).
* Exit: `exitTo(depth)` (breadcrumb), or Backspace/Escape with nothing selected.
* Entering zooms into the host bounds over 160 ms; with reduced motion the view jumps.
* **Edits inside an inline subgraph** (X1): `editAt(target, outerGraph, edits)` applies the local
  edits to a copy of the inner graph JSON (`applyLocalEdits`). It rebuilds each nesting level
  and emits one `set_subgraph {graph: root, node: chain[0], subgraph: {Inline: …}}`.
* **Param edits** inside an inline subgraph use `set` on the inner pointer, so they stay on the
  value fast path.
* **Group / explode:**
  * Mod+G sends `group_into_subgraph` (the server computes the interface; spinner);
  * Mod+Shift+G sends `explode_subgraph`.
* **Exposed params:**
  * `ExposeParamDialog` sends `expose_param` on the declaring graph (inline: through `editAt`;
    library: native);
  * the host node's inspector lists exposed params as rows bound to `set_param` on the host
    (02 §4.3).

---

## 4. Panels design

### 4.1 Palette and ghost (07 §8.2)

* **Opening:**
  * Tab or a double-click on empty canvas;
  * Space while dragging a wire;
  * releasing a wire on empty canvas. The palette then opens with `fromPort`, and hits are
    filtered and ranked by drop class.
* **Ranking:** text score (label, type ref, category, first doc sentence; trigram + prefix) ×
  compatibility (`exact` 1.0, `promote` 0.95, `auto` 0.8 with the glyph shown, `explicit` 0.5
  labelled "needs conversion") × frecency. Frecency comes from prefs and decays with age.
* **Hits** include library graphs (inserted as linked subgraph nodes) and node presets (the node
  is created with the preset's values in the same envelope).
* **Keys:**
  * Enter creates the node at the cursor and wires `portKey`: `add_node` + `connect`, one
    envelope, with a ghost until confirmed;
  * Shift+Enter creates the node without wiring it;
  * dragging a row onto the canvas creates the node at the drop point.
* **Ghost preview:** `GhostNode` draws the active hit at the creation point with `nodeGeometry`,
  so the ghost and the real card coincide. It includes the would-be wire with its drop class.
* **Accessibility:** the APG combobox + listbox pattern.

### 4.2 Inspector (07 §8.7)

There is one `ParamWidgetKind` for every engine `ParamSpec` kind. Floats and vecs are further
specialised by `unit`:

| `ParamSpec` | `unit` | Widget kind | Part A widgets |
|---|---|---|---|
| float | none / % / s | `float` | `Knob` (compact) + `ValueField` (unit); Shift = fine, Ctrl = coarse |
| float | Degrees | `angle` | `Knob` in 360° mode + `ValueField` (°) |
| float | Hz / Beats | `rate` | `ValueField` with an Hz / beats display |
| int | — | `int` | stepper `ValueField` |
| bool | — | `bool` | `Toggle` |
| enum ≤ 5 / > 5 | — | `enum-segmented` / `enum-select` | `SegmentedControl` / `Select`, ⟳ when structural |
| color | — | `color` | `ColorChip` + `GlassPopover` picker (linear RGBW, alpha, OKLCh wheel) |
| vec | none | `vec` | n `ValueField`s (`Vec3Field` for n = 3) |
| vec | StageMeters | `vec-stage` | `Vec3Field` + "pick on stage" (Stage reveal) |
| seed | — | `seed` | `ValueField` + reroll `ToolButton` |
| selection | — | `selection` | query field + live count from `stage.selection.resolve` (part A B3) |
| text | — | `text` | text field, commit debounced 400 ms |

* `widgetKind` switches exhaustively over `ParamSpec['kind']`. If the engine adds a kind
  (07 §8.7 lists Gradient, Palette, Curve, Trigger, Asset and Canvas for later milestones),
  the typecheck fails until the kind has a widget.
* **Row badges:**
  * `L`: live override; click to release;
  * `driven`: wired as `{"Param": k}`; the row is read-only and shows the incoming value;
  * `⟳`: structural, meaning `!modulatable` (`lux_graph::preset`);
  * `E`: exposed.
* **Row context menu:** Reset (`set_param` null), Expose on subgraph…, Copy param path, Set as
  default (`live.capture`).

### 4.3 Thumbnails (07 §8.6, §7.10, test 8, VD-5)

* **Scheduler** (`tapScheduler.decideTaps`, pure). Candidates are visible nodes with a
  previewable output:

  | Output type | Tap |
  |---|---|
  | Frame / Field / PixelSignal | image tap 192 × 108 |
  | Scalar / Color | scalar tap; does not count toward the cap |
  | Texture | not tappable (`W01-NODE-TAP`); shows the type glyph |

  Priority, the 07 formula: `1000·selected + 500·hovered≥400ms + 300·graph output +
  200·pinned + 100·area + 50·edited≤5s`. The editor holds the top **8** image taps.
* **When the tap set changes:** only when all of these hold, which is the hysteresis that keeps
  taps from churning while panning (test 8):
  * the viewport has been settled ≥ 500 ms;
  * no gesture is running;
  * the desired set differs from the open set by ≥ 2 nodes, or the selected node is missing.
* **Transport** (`useNodeTaps`): one refcounted lease per tap through `EngineClient.openStream`:

  ```
  {kind: 'node_tap', rate_hz: 15, params: {graph, instance: instanceJson(focused), node, port, preview: {thumb: [192, 108]}}}
  ```

  Kind-3 payloads are parsed by `parseTapImage`, bloomed by the shared compositor, and stored as
  `ImageBitmap`s in the `ThumbnailCache` (an LRU with a 64 MB cap; bitmaps are closed on
  eviction). Each card's `<canvas>` redraws imperatively from the cache.
* **Nodes without a live tap** show their last bitmap greyed 30 % with the paused glyph. They
  are never blank. Low-res snapshots persist in prefs, so a reopened project shows thumbnails at
  once.
* **Busy slots:** if the engine refuses an open because all 8 slots are taken (X7), the node gets
  a "busy" chip and is retried at the next decision.
* **Which instance** (07 §8.6):
  * the owner the user navigated from (Perform track/clip: `Clip{track, clip, voice: 0}`;
    insert: `Insert{insert}`);
  * else `auto`, meaning the engine picks the first playing instance, else a preview instance.

  The breadcrumb shows the "preview instance" chip when no playing instance exists.
* **Bloom** (07 §7.10): a 2-level pass (threshold 0.8, radii 4/10 px, intensity 0.6) in one
  WebGL2 context per editor. Low-FX uses 1 level. Without WebGL2 the thumbnails are shown
  un-bloomed, and VD-5 records the skip.
* **Bloom budget** (`thumbnails/bloomQueue.ts`): every bloom ends in a synchronous round trip
  to the GPU process (`transferToImageBitmap`). That is well under 1 ms on a GPU but 5–15 ms
  under software GL (SwiftShader on CI and VMs), where 8 taps × 15 Hz saturated the main thread
  (timers seconds late, the 250 ms decisions stalled, 07 §27.6 test 8 timed out on CI). Blooms
  therefore go through one window-wide queue: the latest frame per node, served round robin,
  one at a time, spaced so that they take at most 25 % of the main thread (moving average of
  their measured cost). On a GPU nothing is dropped; under software GL each thumbnail updates
  at a few Hz and the UI stays responsive. The hub publishes a new snapshot when a node gets
  its first bitmap, so the card swaps its empty placeholder for the canvas.

### 4.4 Code-editor seam for `user.shader` nodes

`inspector/paramPanels.ts` exports `ParamPanelContribution {id, matches(ty), component,
hidesParams}` and `PARAM_PANELS`. `NodeInspector` renders the matching panels above the generic
rows and hides `hidesParams`.

After B1 merges, the shader editor adds:

```
{ id: 'wgsl', matches: (ty) => ty.startsWith('user.shader:'), component: ShaderEditorPanel, hidesParams: ['source'] }
```

The panel sends `set_shader_source`. Its directive params already appear as ordinary rows,
because `graph.node_types` (G2) serves the reflected descriptor. Until then, a shader node shows
its `source` as a multiline `text` row and its reflected params normally.

### 4.5 Presets

* **Graph presets:** `PresetBar` pads.

  | Action | Command |
  |---|---|
  | click (edit mode) | `recall_preset`, one undo entry |
  | "+" | `save_preset` with a scope chooser; empty `values` captures the current values |
  | rename / recolour | `save_preset` with the same id |
  | delete | `delete_preset` |

  A ⚠ marks a preset that sets structural params.
* **Node presets:** "Presets ▾" applies with `apply_node_preset`. The library lives in prefs
  (X4).
* Show-mode live recall and morphing are M2. In Show mode the pads are disabled with that
  reason.

### 4.6 Opening graphs from Perform and Content

`graphNavigation.ts` resolves:

* track → fixed clip graph + `Clip{track, clip, voice: 0}`;
* clip slot → slot clip graph;
* insert → Effect graph + `Insert{insert}`.

`useOpenGraph` navigates to `/content`, opens the target, sets the focused instance and selects
the node. `GraphPicker` lists every graph grouped by where it plays (tracks, clip slots, inserts,
library, unused), with search.

---

## 5. File ownership

The foundation files (written in this run) are typed skeletons. Owners fill in the bodies and may
refine the types. They must not rename exports the other owner uses without telling them.

| Owner | Files |
|---|---|
| **canvas** | `src/model/graph/{doc,types,commands,fragment}.ts`; `src/views/graph/GraphMode.tsx`, `graphEditorStore.ts`; `graphContext.ts` (`graphStoreFor`, `useGraphEditor`, `useGraphRead`); `src/views/graph/canvas/**`; `src/views/graph/commands/**`; canvas `*.css.ts`; `/__perf/graph` route + perf harness; mock-engine graph command support (`tests/mock-engine/mockGraph.ts`: apply `GraphCommand`s to the mock document with inverses for undo); `tests/e2e/graph.spec.ts`, `tests/e2e/graph-perf.spec.ts`; canvas goldens |
| **panels** | `src/model/graph/{catalogue,params}.ts`; `graphContext.ts` (`useCatalogue`, `useResolvedTypes`, `useGraphDiagnostics`); `src/views/graph/panels/**`, `inspector/**`, `thumbnails/**`; panel `*.css.ts`; mock-engine `graph.types` / `graph.diagnostics` / `graph.node_types` / `node_tap` streams (`tests/mock-engine/mockGraphApi.ts`, deterministic RGBA8 thumbnails); `tests/e2e/graph-panels.spec.ts`; the real-engine spec `tests/real/graph.spec.ts` (§27.6 tests 2 and 8); `/design` page sections for new widgets (e.g. the angle dial, the colour popover) |
| shared (additive only, report each change) | `src/shell/{services.tsx,reveal.ts}` (done: `SelRef` `node`), `src/shell/panels/DiagnosticsPanel.tsx`, `src/views/index.ts` (`WORKBENCH` entries; exports done), `src/model/index.ts` (done), `src/routes/routes.tsx` (perf route), `src/views/perform/*` ("Edit graph" action, coordinated with A2), `src/design/index.ts` (any new widget), `tests/mock-engine/MockEngine.ts` (method dispatch), `eslint.config.js` (none needed) |
| backend (done in this run) | G1 and G2 (§2.2) |

Order of work:

1. **canvas:** model `doc`/`types`/`commands` → store → geometry/index/wire maths (unit tests) →
   `GraphCanvas` + `NodeLayer` + `NodeCard` + `WireLayer` → interaction reducer → edits →
   register `modes.content`.
2. **panels:** `catalogue`/`params` → `useCatalogue`/`useResolvedTypes`/`useGraphDiagnostics` →
   `NodeInspector` + widgets (register the inspector) → palette + ghost → thumbnails → presets,
   subgraph UI, navigation.

The two meet at `NodeCard`, which mounts `NodeThumbnail` and `NodeDiagnosticBadge` (panels), and
at `GraphMode`, which mounts the panels.

---

## 6. Performance plan (07 §23.2 Content scenario)

**Target** (reference laptops):

* a 500-node graph with 8 live thumbnails holds 60 fps while panning and zooming;
* thumbnails update at ≤ 15 Hz without dropped UI frames;
* main-thread p95 ≤ 12 ms (hard gate on CI: 16.7 ms);
* 2 000 nodes stay interactive using LOD (07 §8.1).

| Technique | Detail |
|---|---|
| One transform for pan/zoom | the node layer and the dot grid move by CSS transform. Cards are not re-rendered; only the wire canvas redraws (dirty flag, frame scheduler). |
| Pan/zoom off the React path | the viewport is applied imperatively (node layer transform, wire worker message, grid, minimap, glyph overlay subscribe to it); the canvas re-renders only when the mounted set changes. One inert extent box keeps all cards in one compositor layer (Chromium splits sparse chunks above the composited wire canvas: 92 → 13 layers). |
| Wires off the main thread | the wire `<canvas>` is transferred to a module worker (`wires.worker.ts`, `OffscreenCanvas`); content and viewport are separate messages, drawn once per frame. Main-thread fallback where `OffscreenCanvas` is missing. |
| Grid in motion | while the viewport moves the dot grid is a separate layer moved (and scaled within ±20 %) by the compositor; 160 ms after the last change the exact background returns, so resting frames and goldens are unchanged. The grid's size/phase are never inherited custom properties (those restyled every card per frame). |
| Progressive overscan | on-screen cards mount at once; the overscan ring (¼ screen, `full` LOD) is admitted 8 cards per frame and only while the zoom holds still, so a LOD crossing is no longer one long task. Mounted cards stay until a screen away. |
| Empty thumbnails | a thumbnail slot mounts its `<canvas>` only once the cache holds a frame (an empty canvas is still a layer re-uploaded every frame). |
| Virtualisation | `SpatialIndex` (256-unit buckets) answers the visible set for viewport + 1 screen of margin. Only those cards, plus selected and dragged ones, are mounted. A 2 000-node graph at fit-all mounts 0 cards at `blocks` LOD. |
| LOD with hysteresis | `full` ≥ 0.55 zoom (ports, wired params, thumbnail); `compact` 0.3–0.55 (header + ports); `blocks` < 0.3 (no DOM cards: the wire canvas draws coloured blocks). ±5 % hysteresis. |
| Deterministic geometry | `nodeGeometry` from descriptor + LOD, cached per node object. No `getBoundingClientRect` on hot paths. |
| Incremental index | moves update only the moved nodes' buckets. A drag of n nodes costs O(n) per frame, with no React render (transform on the dragged subset). |
| Memoized cards | `memo` comparator on node object identity (immer sharing), the LOD, selection membership, the diagnostics array identity and the resolved-type epoch |
| Wire culling | bounds test per edge against the visible world rect. Glow is a stroke, never `shadowBlur`. Low-FX uses a single stroke. |
| No `backdrop-filter` on cards | only floating panels blur (07 §7.2), so 500 cards cost no compositor blur |
| Thumbnails off the React path | bitmaps go canvas-to-canvas. Tap decisions run every 250 ms and on settle, not per frame. |
| Patch batching | `doc.patch` already applies once per animation frame (07 §4.4). Geometry recomputes only for changed nodes. |

**Harness:**

* `/__perf/graph?nodes=500&taps=8` (dev-only, code-split): it seeds the mock engine with a
  synthetic layered graph of 500 nodes and ~700 edges, using real catalogue types, plus 8
  synthetic tap streams at 15 Hz.
* `tests/e2e/graph-perf.spec.ts` scripts a 10 s pan/zoom loop after a 3 s warm-up and measures
  rAF deltas, long tasks and the `PerfHud` sample. It writes a JSON artifact.
* The same spec with `nodes=2000` checks LOD and the mount count: no more than 150 cards mounted
  at fit-all.
* As in part A, CI gates main-thread p95. Hardware numbers go into the M1c verification report.

---

## 7. Tests

### Unit (vitest; every module, `axe` on components)

* **model/graph:**
  * `readGraphJson` against the real `examples/neon-garden` graphs (fixtures copied by a
    lux-model test, the same pattern as part A stage fixtures), plus malformed entities →
    `GraphReadIssue`;
  * `parsePortType` / `parsePortTypeSpec` for every `PortTypeName` and spec form;
  * `classifyDrop` against `PLAN` for every pair (property: `auto` ⇔ a non-empty chain;
    `none` ⇔ a missing entry or an error);
  * `editAt` / `applyLocalEdits`: inline rewrites at depth 1 and 2 equal the native op applied
    to the inner graph;
  * every `GraphOp` builder round-trips through `lux-commands` (a Rust test deserialises the TS
    fixture outputs, as for stage commands);
  * `copyFragment` / `pasteEdits`: ids are re-minted, internal edges kept, external edges
    dropped;
  * `deleteEdits` with reconnect, on chains, fans and type-incompatible bridges (no bridge);
  * `searchNodes` ranking (an exact label beats doc text; drop class weights; frecency);
  * `widgetKind` exhaustive over all `NODE_DESCRIPTORS` params (every built-in param maps to a
    widget);
  * `normalizeValue` clamps exactly like L3 and **never below the descriptor range**.
* **canvas:**
  * `viewportMath` properties (`zoomAt` keeps the anchor fixed; `fitBounds` contains the
    bounds);
  * `SpatialIndex.query` equals a brute-force scan (fast-check);
  * `wireGeometry` distance/crossing against sampled references;
  * `interaction.step` for every gesture:
    * marquee modes;
    * drag → exactly one `move_nodes`;
    * Alt-drag duplicate;
    * wire drop `exact` / `auto` / `explicit` popover / `none` refused;
    * drop on empty → palette with `fromPort`;
    * detach;
    * cut;
    * read-only refusals;
  * `graphEditorStore` actions;
  * `graphEdits`: prediction for moves, ghosts for structural ops, rollback on rejection, one
    gesture group per multi-envelope gesture.
* **panels:**
  * `decideTaps`: never more than 8; no change while unsettled or mid-gesture; a change of ≥ 2;
    selected-node override; busy retry;
  * `parseTapImage` for codec 1/16, short and size errors;
  * `ThumbnailCache` eviction closes bitmaps at the cap;
  * every `ParamWidget` kind renders, operates by keyboard, and commits / gestures correctly;
  * `NodeInspector` with the mock engine;
  * palette combobox keyboard path;
  * quick-fix applies its command batch.
* **Rust (done):**
  * `graph_fixes::tests::node_types_*` (shader descriptors including inline subgraphs, `E0701`,
    empty graph, unknown graph);
  * `generated.rs` staleness of `compat.ts` including `PLAN`.

### Playwright e2e (mock engine, `tests/e2e`)

* open a graph from the picker and from Perform;
* palette → ghost → node; wire with an auto converter → glyph; explicit converter popover;
* box select + multi-drag (one undo entry; undo restores);
* copy/paste between graphs; delete with reconnect;
* enter/exit an inline subgraph; edit inside it; linked subgraph read-only banner;
* expose a param;
* presets save/recall/undo;
* thumbnails: ≤ 8 streams with 12 visible nodes; the set changes only after settle (mock counts
  `stream.open`);
* keyboard-only path: add, wire and set a param without a pointer;
* axe on the editor.

### Real engine (`tests/real/graph.spec.ts`, CPU backend)

* **07 §27.6 test 2:** add a node through the palette → ghost → solid. Connect a
  `Field<Color>` output to a `Frame` input → the `▦` glyph is visible. The diagnostic
  (unconnected required input) clears. The engine side is checked with `doc.get` and
  `graph.diagnostics`.
* **07 §27.6 test 8:** open a graph with 12 visible nodes → the engine reports ≤ 8 open
  `node_tap` streams (`sys.status` stream count). Select another node → the set changes after
  settle, never during a scripted pan.
* edits round-trip: move, param, bypass, undo/redo, save and reopen, `examples/first-light` copy.

### Real engine: the editor flows (`tests/real/graph-editor.spec.ts`)

Both tests run on a copy of `examples/first-light` and check every step on the engine
(`doc.get`, `graph.diagnostics`, the decoded `pixels` stream) and on disk.

1. **Track graph from Perform.** Picking the "Rainbow chase" track and switching to Content opens
   the graph it plays, on its clip instance ("Clip instance" chip). The compiler's converter on
   the output wire shows `▦`. Rainbow and Chase thumbnails are live `node_tap` streams with lit
   pixels (VD-5). Tab opens the palette from Rainbow's output; Blur lands wired through an auto
   Rasterize (`▦`) at a free spot. A pointer drag wires Blur's `Frame` into the output, replacing
   the old wire; the graph compiles without errors. Params of five kinds reach the engine: int
   (radius, typed), bool (beat sync), colour (popover lightness), enum (blend mode), float
   (opacity, intensity). Rainbow intensity 0 turns the roofline black (only this track lights
   it); undo relights it and redo darkens it again.
2. **Subgraph, presets, persistence.** Mod+G groups Chase into an inline subgraph and the output
   still renders. Enter goes into the host, an inner param is edited (the host's subgraph JSON
   follows), and the breadcrumb exits. A graph preset "Warm" is saved, then recalled after an
   edit (opacity comes back). Mod+S saves; an unsaved bypass is dropped by reopening the project.
   SIGTERM on the engine shows the reconnect banner. After a relaunch on the saved project, the
   editor reconnects, the host is there and its thumbnail is live again.

Engine fixes these flows needed (shared crates, additive):

* `lux-graph` compile: tapped nodes that do not reach the output (a fresh palette node, a graph
  without an output) used to be removed by DCE, so `node_tap` failed (`W01-NODE-TAP`). They are
  now kept live when tapped (`keep_tapped`; test `tapped_dead_nodes_are_compiled_for_preview`).
* `lux-engine` GPU show: preview instances (`GraphOwner::Preview`) no longer report
  `I01-GPU-FALLBACK` (a tap's CPU instance is not a fallback of the show).
* `lux-commands` `GroupIntoSubgraph`: the interface nodes are laid out left and right of the
  grouped nodes, 300 px out and 120 px apart. Before, they all sat at the group centre, on top of
  the inner nodes.
* `examples/first-light` graph positions: the seeded cards no longer overlap.

---

## 8. Keyboard and accessibility

* The canvas is a focusable `role="application"` region named "Graph {name}", with
  `aria-describedby` pointing at its keyboard help.
* Node cards are `role="group"` with the accessible name from `NodeCard`. The roving focus order
  follows document order, grouped spatially.
* **Keys** (the full table is in `commands/graphActions.ts`):

  | Keys | Action |
  |---|---|
  | arrows | move focus between nodes (nearest in direction) |
  | Shift+arrows | nudge (snap step), as one `move_nodes` per key-up burst |
  | `[` / `]` | cycle ports |
  | Enter on a port | starts a keyboard wire: a port picker lists compatible targets with their drop class; Enter connects |
  | Enter on a node | enters the subgraph or opens the inspector |
  | Escape | cancels or exits |
  | Tab | opens the palette at the focused node's right side, with `fromPort` = its first output |

* Ports are buttons named "{port} {direction}, {type spoken}[, connected to {node} {port}]".
  Wires are reachable through their ports and the edge inspector.
* State is never shown by colour or glow alone:
  * port shapes (07 §8.3);
  * error / warning / bypass / paused / busy glyphs;
  * converter glyphs with tooltips and accessible names.
* Reduced motion: no wire pulses and no subgraph zoom animation. Low-FX: no glow strokes and no
  parallax.

---

## 9. Visual goldens (pinned container only: `pnpm -C apps/studio e2e:docker:update`)

| Golden | Content |
|---|---|
| VD-9 Content mode | demo project graph with live (frozen deterministic) thumbnails, inspector open |
| Graph canvas states | selected + hovered nodes; a dragged wire over an `exact`, an `auto` (glyph preview) and a `none` port; marquee; bypassed node; node with error and warning badges; ghost create/remove |
| LOD | the same graph at `full`, `compact` (thumbnails kept) and `blocks` zoom; regenerated with the gutter and compact-thumbnail changes |
| Palette | search results with a drop-class column; ghost preview on the canvas |
| Inspector | one node per widget kind (a fixture graph covering all 13 `ParamWidgetKind`s), the colour popover, the structural ⟳ and `driven` badges |
| Subgraph | breadcrumb at depth 2; linked banner; expose dialog |
| Presets | pad row with a structural ⚠ preset |
| Diagnostics | gutter with quick-fix buttons |
| **VD-5 node thumbnails** | a thumbnail panel showing a single lit bulb on black: halo pixels 4–20 px above threshold (bloom present), unlit bulbs as dim discs; golden match |
| VD-6 low-FX | the canvas and palette in low-FX |
| `/design` | sections for any new widgets (angle dial, colour popover, port glyph set) × state matrix |

---

## 10. 07 §27.6 tests owned by B2

| # | Test | Plan |
|---|---|---|
| 2 | Node palette → ghost → solid; connect with auto-converter → glyph visible; diag clears | **done:** `tests/real/graph.spec.ts` and `tests/real/graph-editor.spec.ts` (real engine), `tests/e2e/graph-panels.spec.ts` (mock) |
| 8 | Thumbnails: 12 visible nodes → ≤ 8 tap streams; selection changes the set after settle, not during pan | **done:** `tests/real/graph.spec.ts` (open `node_tap` streams counted per stream id) + mock e2e + `decideTaps` unit tests |

---

## 11. Deviations

| Spec | Says | Decision | Why |
|---|---|---|---|
| 07 §8 | React Flow | custom canvas: DOM cards in one transformed layer, canvas-2D wires, spatial-index virtualisation (§3.1) | deterministic geometry, no DOM hit tests, glow wires and an imperative thumbnail path at 500–2 000 nodes; no 150 kB dependency to restyle; same reasoning as part A's custom viewport |
| 07 §8.10 | `Graph.ui.reroutes` polylines | reroutes are `lux.struct.reroute@1` nodes | the engine types them, they are draggable like nodes, and no second edge model is needed |
| 02 §4.7 | inline subgraph edits as ordinary commands | one `set_subgraph` rewrite per gesture (X1); **closed in M1c-C1** (commands with `at`) | graph commands only address document graphs; correct and one undo entry, but it recompiles the subgraph |
| 02 §4.7 | `MaterializeConverter` keeps the hidden node id | `add_node` + `connect`s with fresh ids (X2); **closed in M1c-C1** (`materialize_converter`) | no command; converter state (EdgeDetect bit) restarts |
| 02 §16.1 | node preset library in the project | Studio prefs per node type (X4); **closed in M1c-C1** (`/project/node_presets`) | no document home in M1 |
| 07 §8.6 | ≤ 8 taps per graph instance | ≤ 8 per editor; engine-wide 8 slots, refusals shown as "busy" (X7); **closed in M1c-C1** (8 per session and instance, 16-slot pool) | engine `NODE_SLOTS` is global |
| 07 §8.8 | per-node perf overlay | not in B2; **closed in M1c-C1** (`P` overlay on `telemetry_frames`) | `telemetry_frames` stream not served (X5) |
| 07 §8.10 | ELK auto-layout (`L`) | not in B2; align/distribute only | no ELK dependency; a layered layout worker is a later item |
| 07 §8.11 | WGSL code editor | after M1c B1; seam in §4.4 | brief |
| 07 §8.7 | Gradient, Palette, Curve, Trigger, Asset, Canvas param kinds | not in M1 `ParamSpec`; `widgetKind` is exhaustive so they fail the typecheck when added | the engine has 9 kinds in M1 |
| 07 §8.9 | node preset hover preview into the preview instance | only when the focused instance has live slots; never in Show mode | live writes need a slot path |
| 07 §8.2 | catalogue from `catalog.nodes` cached by build hash | generated `nodes.ts` + `graph.node_types` for user types (G2) | built-ins are compile-time constants of the Studio build; only user types are dynamic |
| 07 §8 "LOD cards" | thumbnails only at full detail | thumbnails at `full` and `compact`; only `blocks` drops them | light is the content (VD-5): a fitted 4–12 node graph sits at compact zoom and must still show its light |
| 07 §8 | diagnostics gutter | opens by itself while there are errors or warnings, collapsed for notes only (a note count chip); entity ids in messages are shown as names | an info note (e.g. GPU fallback) must not take canvas space; raw ULIDs are unreadable |
| 07 §8.2 | palette ghost at the pointer / view centre | the new card goes to the nearest free spot (`placement.ts`), preferring the right | a card dropped on top of another hides its ports |
| 07 §8 | open graphs from Perform | selecting a track opens the graph it plays, on its clip instance | the editor edits what is playing (Perform → Content) |
