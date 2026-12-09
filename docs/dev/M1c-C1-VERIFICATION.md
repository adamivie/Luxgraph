# M1c C1 verification (new-user walkthrough against the real engine)

This is an independent check of C1 on branch `claude/m1c-c1`, done the way a new user would
meet it:

- follow `RUNNING.md` from scratch;
- run the real engine (`lux-engine studio`) with the built Studio in headless Chromium, on the
  GPU backend (lavapipe, `LUX_REQUIRE_GPU=1`) and the CPU backend (`--gpu off`);
- check pixels on the wire with `tools/lux-recv`.

Every C1 item was exercised. Screenshots are in `docs/dev/screens/m1c-c1/`. Defects found
during the walkthrough were fixed at the root; what could not be fixed is listed in §6.

## 1. Gates

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked -D warnings` (before the fixes); `-p lux-engine -p lux-commands` (after) | clean |
| `cargo test --workspace --all-targets` (before the fixes) | 97 binaries, 1224 passed, 0 failed, 1 ignored (GPU tests on lavapipe) |
| `LUX_REQUIRE_GPU=1 cargo test -p lux-commands -p lux-engine --all-targets` (after the fixes, includes `zero_alloc`, `gpu_e2e`) | 345 passed, 0 failed |
| Studio `pnpm lint && pnpm typecheck && pnpm test && pnpm build` | clean; 118 files, 1775 tests |
| `pnpm e2e:docker` (mock e2e and visual, pinned container) | 107 passed |
| `pnpm e2e:real` (real engine, lavapipe GPU) | 45 passed |

The goldens were regenerated in the pinned container (`e2e:docker:update`):
`perform-mixer-overflow-start`, `perform-mixer-overflow-middle`, `perform-mixer-equal-faders`
and `shader-editor-docked`.

## 2. Walkthrough (real engine, GPU and CPU)

The project is First Light (RUNNING.md §2). The steps below were run on each backend; the
screenshots are `gpu-NN-*` and `cpu-NN-*`.

| Step | GPU | CPU |
|---|---|---|
| Arm, then `lux-recv` on the roofline: frames lit | 722 px lit | 722 px lit |
| Group Chase (Ctrl+G), enter the subgraph, thumbnails live inside (X1) | `gpu-03`, `gpu-04` | `cpu-03`, `cpu-04` |
| Palette inside the subgraph: Hue shift added **and wired** (after fix F2), one history entry | yes | yes |
| Diagnostics inside the subgraph name nodes, never ULIDs (§3.7) | `gpu-05` | `cpu-05` |
| `P` perf overlay: per-node badges from `telemetry_frames` (X5) | Rainbow 73 µs (CPU 2 µs + GPU 71 µs); a group sums its inner nodes | CPU time only, no GPU part |
| Converter glyph, then **Materialize converter**: one history entry, the derived id, the wire stays lit (X2) | `gpu-07`, `gpu-08` (placed clear of its ends after fix F3) | `cpu-07`, `cpu-08` |
| Save a node preset; it lands in `/project/node_presets` (X4) | `gpu-09` | `cpu-09` |
| A second Studio sees the preset and gets live thumbnails of its own (X4, X7) | `gpu-10`, `gpu-11` | `cpu-10`, `cpu-11` |

Neon Garden, Perform (`ng-*`):

| Step | Result |
|---|---|
| Faders: every strip, the bus and the master have the same fader height | 7 faders, all equal (303 px travel, 193 px track) |
| Tap tempo: 6 taps on `T` | one history entry "Tap tempo"; BPM 124 → about 141 |
| Engine chip popover; the low-FX toast does not cover it | `ng-03` |
| Clip grid with scoped tracks | `ng-02` (see §6, item 1) |
| Remove the track Projector while its clip tile is tapped (dev 12) | `stream.closed` `target_removed` "Track "Projector" was removed"; the tile goes and is not reopened (`ng-04`) |
| Mixer overflow at 1440, 1024 and 900 px | `ng-05a`, `ng-05b`, `ng-05` (after fixes F5 and F6) |

First Light, other screens (`fl-*`):

| Step | Result |
|---|---|
| Shader node: the inspector opens 420 px wide, params above a one-line problems summary | `fl-01` |
| **Dock**: the editor moves under the canvas | `fl-02`: two columns, about 16 code lines (after fix F4; before it showed about 5) |
| Add controller: a bad host is refused; an IPv4 address with a port is accepted; the controller appears as "No report" | `fl-03`, `fl-04`, `fl-05` |
| Adopt ("Add like this…") pre-fills the sheet | covered by `patching.spec.ts` (real) |
| Connection dialog: "Name this Studio", pre-filled with the browser and OS | `fl-06`, "Chrome on Windows" (Playwright's Desktop Chrome UA says Windows) |

There were no page errors and no console errors in any run.

## 3. Audit

| Item | Status | Evidence |
|---|---|---|
| X1 graph commands inside inline subgraphs (at-path, exact inverses, thumbnails with `at`) | PASS (after F2) | walkthrough; `c1-graph.spec.ts` "X1" (palette add plus wire in one entry, pointer wire, undo/redo); `node_tap_ws::inline_subgraph_node_tap_streams_and_closes_with_its_host`; lux-commands props |
| X2 `materialize_converter` | PASS (after F3) | walkthrough on both backends, wire stays lit; `c1-graph.spec.ts` "X2"; `materialize.rs`; `graph::tests::materialized_converters_do_not_overlap_their_ends` |
| X4 project node presets with migration | PASS | walkthrough with a second Studio; `c1-graph.spec.ts` "X4" (reopen and recall) |
| X5 `telemetry_frames` and the perf overlay | PASS | badges on GPU (CPU+GPU split) and CPU; `telemetry_frames.rs`; `zero_alloc.rs`; `c1-graph.spec.ts` "X5" on both backends. Converter-edge costs are not drawn (§6) |
| X7 per-session preview-slot budget (16 slots, 8 per session per instance) | PASS | two Studios both live (`gpu-11`, `cpu-11`); `node_tap::each_session_has_its_own_budget_per_instance`; `graph.spec.ts` test 8 |
| Dev 11 `Busy.message` | PASS | engine refusals carry a message; Studio `busyMessage` unit tests; thumbnail chip text |
| Dev 12 `stream.closed` on track removal | PASS | walkthrough log; `c1-graph.spec.ts` "dev 12" |
| Dev 14 live values during recompiles | PARTIAL | engine test `live_a2::set_during_recompile_lands` passes. Not provoked by hand in the browser: a recompile window is too short to hit by pointer |
| §3.7 diagnostics use names | PASS | `diag_names.rs`; walkthrough diagnostics show names. The E0103 text names the input, not the node (§6) |
| §3.8 GPU feedback history survives recompiles | PASS (fixed here, F1) | new `gpu_e2e::feedback_history_survives_a_param_recompile`; it fails with carry-over disabled and passes with it |
| §3.8 / §10.3 feedback history across a stage topology change (pixel remap), both backends | PASS (fixed after this verification, F9) | `gpu_e2e::feedback_history_follows_an_emitter_reorder`, `…_a_prop_added_in_front`, `…_a_prop_removal`: the CPU history follows its pixels (equal to the unedited render at the old index) and the GPU matches the CPU frame by frame. Unit tests: `remap::tests` (planar jobs, plan), `gpu_show::tests::gpu_remap_resolves_feedback_jobs_by_key`, `lux-render` `gpu_remap.rs` (table upload, frame gather against the CPU planar gather, bit-exact words) |
| §3.9 tap tempo: one undo entry per run | PASS | walkthrough (6 taps, one entry); `mixer_ws::meters_backend_and_tempo_over_the_api` (8 + 4 taps, 2 entries) |
| §3.10 controller add/adopt | PASS | `fl-03`…`fl-05`; `patching.spec.ts`; output component tests |
| Polish: StatusBanner layout | PASS | `/design` banner golden; widget tests |
| Polish: low-FX toast vs the engine chip popover | PASS | `ng-03`; `desktop-chip-popover-toast` golden |
| Polish: faint/small clip thumbnails of scoped tracks | PARTIAL | raster tests pass. Under lavapipe the walkthrough's playing tile showed the text-only "Playing" state, not a thumbnail (`ng-02-tile-*`) |
| Polish: mixer overflow is obvious | PASS (after F5, F6) | edge fades and "N more" chips (`ng-05a`); 1024 and 900 px no longer collapse or overlap (`ng-05b`, `ng-05`) |
| Polish: uneven fader heights | PASS | 7 equal faders; `c1-graph.spec.ts` "polish"; `perform-mixer-equal-faders` golden |
| Polish: cryptic default client names | PASS (after F7) | history and presence now show "Chrome on Windows", not "Studio b2f1"; `deviceName.test.ts`, `prefs.test.ts` |
| Polish: Tauri GTK menu contrast | PARTIAL | code (`theme: Dark`, `set_theme`, `GTK_THEME` fallback) and unit tests. A GTK window cannot be run headless here |
| Polish: `stream.closed` routing and `busyMessage` | PASS | `net` unit tests; dev 12 flow |
| Shader editor layout (420 px, dock, params above problems) | PASS (after F4) | `fl-01`, `fl-02`; `shader-inspector-420` and `shader-editor-docked` goldens |
| 07 §7.9 on changed screens (tokens only, elevation, AA, reduced motion, low FX) | PASS | the new styles use tokens and recipes only; the design e2e checks pass in docker |
| M1c exit: 07 §27.6 tests 1–9 and 12 | PASS | e2e and real suites green (a2, graph, perform, clips, restart specs) |
| M1c exit: §23.2 Stage and Content scenarios | PASS | `stage.spec.ts`, `graph*.spec.ts` (mock and real) |
| M1c exit: §7.9 and VD-1…VD-10 on Chromium | PASS | the visual project (50) is green in the pinned container |
| M1c exit: resolved types and converter glyphs from `graph.types` | PASS | `gpu-06b`, `gpu-07`; `c1-graph.spec.ts` "X2" |
| M1c exit: 3D preview holds 60 fps with a 1 M-pixel stream on the reference laptop | PARTIAL | the perf specs pass on this 4-core VM with software GL; the reference laptop was not available. 2026-12-09 (§7): on the macOS CI runner's virtualised Metal GPU every per-frame app budget passes with a 1 M-pixel engine stream (GPU p95 10.9 ms, frame work p95 0.5 ms). 60 fps presentation is environment-capped there; dedicated hardware and the laptop are still unmeasured |
| M1c exit: patch UI round trips (lookup, find, walk pixels) | PASS | `patching.spec.ts` (real) and `output` e2e |

## 4. Fixes made in this verification

| | Defect | Fix |
|---|---|---|
| F1 | §3.8: a GPU feedback loop lost its history on every recompile | `lux-engine/src/gpu_show.rs`: `GpuStatePool` keeps persistent feedback frames by `StateKey` and hands them to the new program unless the pixel count changes or a remap is pending (a remap is handled by F9). New test `gpu_e2e::feedback_history_survives_a_param_recompile` |
| F2 | The palette inside an inline subgraph added the node unwired (E0103), unlike on the top level | `NodePalette.tsx` `paletteWireFrom`: inside a subgraph it wires from the selection using the declared port types. Unit test; `c1-graph.spec.ts` "X1" updated (auto-wire, then a pointer wire, undo/redo) |
| F3 | Materialized converters landed on top of their end nodes | Engine `materialized_positions` (spaced on the wire, or in a row under the midpoint when cramped), mirrored by the Studio fallback (`materializedPositions`) and the mock engine. Tests on both sides |
| F4 | The docked shader editor showed only about 5 code lines | `NodeInspector` plus `graphPanels.css.ts`: at ≥ 880 px of container width the inspector splits into a side column (summary, docs, preview) and a main column (params, editor) |
| F5 | The "N more →" chip sat over the fader travel and took the drag | The chip sits at the strips' name row |
| F6 | Perform at 1024 and 900 px: strips collapsed to zero width, then (once stacked) drew their rows over each other, and the preview covered them | Perform is a size container. Below 720 px the preview stacks under the mixer; the strips keep a minimum usable height (`STRIP_MIN_HEIGHT`), the body scrolls, and the preview row keeps its own height. The mixer viewport is never narrower than one strip |
| F7 | A web Studio went by "Studio b2f1" in history and presence until named | `knownBrowserDeviceName(ua)`; `defaultDisplayName` uses "<Browser> on <OS>" on the web (desktop: the hostname) |
| F8 | The `shader-editor-docked` golden was flaky once the live preview showed beside the editor | The visual spec masks canvases in the bottom dock too |
| F9 | (follow-up to remaining issue 13) A stage topology change lost feedback history. The GPU started the loop black. The CPU did not remap it either: `plan_pixel_remap` only knew kernel state (`SLOT_PIXELS`), so a reorder carried the buffer with its rows at the old indices, and a count change prefix-copied the planar `r,g,b,w,a` buffer, smearing its planes into each other | `lux-engine/src/remap.rs`: feedback buffers (`SLOT_FEEDBACK`) get planar remap jobs (`PixelRemapJob::planes`), gathered plane by plane at the swap; a feedback buffer is never prefix-migrated (without a remap it starts fresh, 02 §6.7). `gpu_show.rs`: a remapped feedback pair gets a fresh frame gathered from the previous one (`GpuStatePool::feedback_remapped`, `lux_render::gpu::remap::frame_gathers`) in the existing first-tick gather pass. The gather kernel now moves `u32` words (bit-exact for packed f16 and `f32` alike); it stays a system kernel warmed off Render. Tests: see the §3.8 / §10.3 row |

## 5. Shared files touched (minimal, additive)

- `crates/lux-engine/src/gpu_show.rs`
- `crates/lux-engine/tests/gpu_e2e.rs`
- `crates/lux-commands/src/handlers/graph.rs`
- `apps/studio/src/views/graph/panels/NodePalette.tsx`
- `apps/studio/src/views/graph/panels/panels.test.ts`
- `apps/studio/src/views/graph/panels/graphPanels.css.ts`
- `apps/studio/src/views/graph/inspector/NodeInspector.tsx`
- `apps/studio/src/views/graph/inspector/materialize.ts`
- `apps/studio/src/views/perform/perform.css.ts`
- `apps/studio/src/shell/prefs/prefs.ts` (+ test)
- `apps/studio/src/shell/StudioShell.tsx`
- `apps/studio/src/shell/connection/ConnectionPanel.tsx`
- `apps/studio/src/state/connection.ts`
- `apps/studio/src/state/index.ts`
- `apps/studio/src/state/deviceName.test.ts` (new)
- `apps/studio/tests/mock-engine/mockNodeEditor.ts`
- `apps/studio/tests/unit/mockNodeEditor.test.ts`
- `apps/studio/tests/real/c1-graph.spec.ts`
- `apps/studio/tests/visual/shader-inspector.spec.ts`
- four goldens
- `docs/dev/M1c-C1.md` §10 (the X1 row, and §10.3: §3.8 closed)
- F9: `crates/lux-engine/src/remap.rs`, `crates/lux-render/src/gpu/remap.rs`,
  `crates/lux-render/tests/gpu_remap.rs` (new), `crates/lux-graph/src/feedback.rs`
  (`FEEDBACK_PLANES`), `docs/spec/02-node-graph.md` §6.7 and §8.5

## 6. Remaining issues

Status after the `claude/c1-followups` branch: **Fixed** items name the root cause, the fix
and the test that fails without it.

1. **Clip tile thumbnails. Fixed.** The live thumbnail worked. Neon Garden's "Strobe bars"
   (`lux.fx.strobe`, 4 Hz, 50 % duty) was in its off phase when the poster snapshotted it, so
   the stopped tile showed a black poster. Now the decode worker reports the lit pixel count of
   each thumbnail. `PosterFrames` (`useClipThumbnails.ts`) keeps the latest lit frame of the
   last second, and the poster is built from that frame. Tests: `posterFrames.test.ts`,
   `thumbRaster.test.ts` (`lit`), and e2e `perform.spec.ts` "a strobing clip leaves a lit
   poster" (mock `trackStrobe`).
2. **Palette placement after redo. Partly fixed.** Enter on a focused port opened the palette at
   a fixed offset from the node and placed the new node there, even on top of a card. Right of
   Chase is where the restored, wired Hue shift sits in the X1 subgraph. The port path now uses
   the free-spot search, as Tab does. Test: e2e `graph.spec.ts` "Enter on an output port adds
   the node clear of the cards".
   The walkthrough's exact sequence (undo/redo, then a Tab palette add) did not reproduce on
   the real engine in several attempts. One residual case is understood but not fixed: a redo
   still in flight when the next node is placed. Placement cannot see the node that the redo
   will restore.
3. **Minimap over cards. Fixed.** Fit (`fitBoundsClear`) frames the graph in the area clear of
   the minimap's corner when that keeps the cards at the same level of detail and at ≥ 0.6× the
   zoom. The minimap also steps aside (`data-yielded`, inert) while a card is under it. The real
   X1 spec no longer hides it. Tests: `minimapClear.test.ts`, and e2e `graph-panels.spec.ts`
   "the minimap never covers a card or a port".
4. **Narrow top bar. Fixed.** The top bar measures its own content (`useFitLevel`) and
   collapses by priority until nothing overflows: status values, then the mode tabs (to a
   menu), compact transport, LEDs only, and minimal. It steps back up only when the flexible
   gaps have room to spare, so it does not oscillate. Font metrics no longer matter. The
   safety cluster never shrinks. Tests: `useFitLevel.test.ts`, and e2e `shell.spec.ts` "the
   top bar degrades by priority at narrow widths".
5. **Low-FX toast under lavapipe.** Expected (unchanged).
6. **Shader templates in subgraphs. Fixed.** The engine already creates (`add_shader_node` with
   `at`), expands, types and renders shader nodes inside inline subgraphs. New GPU test:
   `gpu_shaders::field_shader_inside_an_inline_subgraph_matches_its_twin`. The gaps were
   `templatesOffered` (top level only, from before graph commands took `at`) and
   `shader.status`, which listed top-level nodes only (M1c-B3 R3).
   - `shader.status` now walks inline subgraphs. Each entry carries its `at`.
   - Templates are offered inside subgraphs when the engine negotiated `graph.at.v1`.
   - The editor's build banner matches node and host chain.
   Tests: `graph_fixes::shader_status_reports_shader_nodes_inside_inline_subgraphs`,
   `shaderParts.test.ts`, `shaderModel.test.ts`, and e2e `shader-editor.spec.ts` "inside an
   inline subgraph the palette offers the templates".
7. **E0103 text. Fixed.** The message is now `required input "in" of "Blur" (Frame) is not
   connected; node outputs black`. The node is named by its label, else its type label. Test:
   `compiler.rs` `e0103_names_the_node_and_its_input`.
8. **Perf overlay. Fixed.** `telemetry_frames` already timed the hidden converter nodes, and
   their layout origins name the wire they convert. New engine test:
   `telemetry_origins_name_converter_edges`. The Studio aggregated them per edge but never drew
   them. A heat pill now shows beside the converter glyph (`data-perf-edge`). Tests:
   `perf.test.tsx`, and e2e `graph-c1.spec.ts` "the perf overlay draws the cost of a wire's
   hidden converter".
9. **Selection after reopen. Fixed.** `doc.reset` (`project_open` and `recover`, not `lag`)
   bumps `docGeneration`. Each graph editor follows it and clears its selection, hover,
   interaction, palette, pins and focused instance (`resetForDocument`). Tests: `followDocument.test.ts`,
   `sync.test.ts`, and the real `graph-editor.spec.ts` reopen step.
10. **Dev 14.** Still covered by the engine test only.
11. **Tauri GTK menu.** Still not checked on a real desktop.
12. **3D preview at 60 fps.** The reference-laptop measurement has still not been taken.
    On the macOS CI runner (virtualised Metal GPU) the app budgets now pass at 1 M pixels
    (§7). Presentation at 60 Hz needs a real display: the `studio-presentation` CI job or
    the laptop run in docs/dev/PERF.md §2.
13. **GPU feedback on stage topology change. Fixed (F9).** The feedback history follows its
    pixels across a remap on both backends, with CPU/GPU parity across the swap.
14. **Session listing.** Still open: there is no `session.list` method.
15. **Graph view jump after a palette add. Fixed.** On the first E0103 the diagnostics gutter
    opened, which widened it from its collapsed auto width (~159 px) to its open width
    (~237 px). That narrowed the canvas, and the late reveal of the new node panned the view.
    The gutter now has one constant width, open or collapsed. Test: e2e `graph-panels.spec.ts`
    "a diagnostic that opens the gutter does not resize the canvas or move the cards".

## 7. 3D preview performance evidence (2026-12-09)

Branch `claude/gpu-60fps-evidence` (PR #20), commit `988309a`, job `studio 3D preview
(macos-15)` of `.github/workflows/gpu-perf.yml` (run 48251292563, artifact
`studio-gpu-perf-macos-15`). Spec `apps/studio/tests/gpu-perf/stage-1m.spec.ts`; method and
budgets: docs/dev/PERF.md §2.

**Setup.** Headed Chromium 153 on macOS. The WebGL renderer is "ANGLE Metal Renderer: Apple
Paravirtual device", class `virtual`: a real GPU behind the hypervisor, not dedicated
hardware. Viewport backend `webgl2`. Input is the 1 M-pixel engine stream at 60 Hz. 20 s
are measured per scenario; the bulbs are drawn as point sprites in every frame.

| Check (per frame) | Budget | stream | orbit |
|---|---|---|---|
| GPU time (timer queries) p95 / p99 | ≤ 12.5 / ≤ 16.7 ms | 10.89 / 13.26 | 9.17 / 10.00 |
| … bulbs pass p95 / p99 | — | 9.56 / 11.34 | 8.25 / 9.10 |
| viewport frame work p95 / p99 | ≤ 8.3 / ≤ 16.7 ms | 0.46 / 0.62 | 0.49 / 0.91 |
| decode → draw p95 / p99 | ≤ 16.7 ms | 4.91 / 6.23 | 5.44 / 12.17 |
| decoded frames/s | ≥ 55 | 58.0 | 56.0 |
| main-thread lag p95 | ≤ 12 ms | 8.27 | 8.40 |
| decode / colour upload per frame | ≤ 8 / ≤ 4 ms | 2.71 / 0.10 | 2.21 / 0.10 |
| **result** | | **PASS** | **PASS** |

Presentation (reported, not gated on this runner): draw rate 56.9 fps (stream) and
59.2 fps (orbit). The idle-page display baseline is 59.7 / 60.0 Hz (vsync-count fit),
with 33 % / 21 % of idle intervals spanning more than one vsync. The runner's virtual
display, not the app, caps the rate.

**What changed to get here.** Before the change the bulbs pass drew an instanced 4-vertex
quad per bulb. On the same runner the stream's GPU time was p95 15.18 / p99 23.16 ms (at
`dc7f9b1`), which fails the budget. It now draws one point sprite per bulb (docs/dev/PERF.md
§2, "The bulb pass"), with a quad fallback when a sprite could exceed the device point size.
Both paths render identical pixels: the gradient golden is unchanged, and a local sprite-vs-quad
comparison differs in 0 pixels.

**Run-to-run variance on the hosted runner.** The same renderer code (point sprites in every
frame) was measured six times, in four runs of this branch and of #21 (#21's `f6dc1ef` and
`d2bba17` merge this branch and change nothing in the Studio):

| Run (commit) | Overlaps the bench's release build | stream GPU p50 / p95 | orbit GPU p50 / p95 | frame work p50 | decode p50 | bloom p50 / p95 (stream) |
|---|---|---|---|---|---|---|
| `4125177` | no (bench done) | 7.95 / 11.14 | 7.36 / 8.88 | 0.22 | 2.66 | 0.45 / 0.60 |
| `988309a` | no (bench measuring) | 8.05 / 10.89 | 7.38 / 9.17 | 0.23 | 2.71 | 0.44 / 0.61 |
| `f6dc1ef` (#21) | yes | 8.46 / **12.99** | 7.76 / 9.99 | 0.29 | 3.82 | 0.40 / 2.09 |
| `d2bba17` (#21) | yes | 8.61 / **14.63** | 8.07 / **16.21** | 0.32 | 3.18 | 0.40 / 3.48 |

All values are in ms.

* **Not the engine sharing the GPU.** The studio job runs no engine: the 1 M-pixel stream
  comes from the Node fixture (`perfStreamServer.ts`). The engine bench is another job on
  another VM, and in both slow runs it was still compiling, not rendering, during the
  Studio's measurement. The GPU colour pass of #21 cannot have run beside it.
* **The VM itself was slower.** In the slow runs the CPU-side numbers rose by 30–40 % too,
  with the same code: viewport frame work, decode, colour upload. And passes whose own work
  is 0.4 ms (bloom) read 2–5 ms at p95. A timer span on this device measures elapsed GPU
  time, so it includes work from other clients of the host GPU. Both point to load on the
  shared host, not to the preview's own work.
* **Fix.** `gpu-perf.yml` now runs the studio job after the engine bench (`needs: engine`).
  The benchmark no longer competes with this workflow's own 8–10 min release build. Load
  from other workflows and other tenants on the host remains outside the repository's
  control. The budget is unchanged.
* **The real app.** Engine and Studio on one machine do share one GPU. Once #21 moves the
  colour pass to the GPU, that is real contention. These runs have not measured it, because
  the studio spec uses the fixture stream. It needs a combined run: the Studio against
  `lux-engine studio` on a 1 M-pixel rig.

**Not proven.** No dedicated GPU, and no reference laptop. 60 fps presentation on a real
60 Hz display has not been run: the gated job needs a self-hosted `gpu-display` runner,
which does not exist yet.
