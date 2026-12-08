# M1c part A: independent verification

Branch `claude/m1c-editors`, verified 2026-12-08 as a new user would meet it: the gates, a
from-scratch walkthrough with `pnpm app` driven by headless Chromium against the real release
engine with `tools/lux-recv` on the wire, and an audit of every M1c-A exit criterion. The node
editor items (07 §27.6 tests 2 and 8, `graph.types` glyphs) belong to part B and are out of scope.

Status words: **PASS** means verified with the evidence named. **PARTIAL** means part of the
criterion is verified and the rest is named. **FAIL** means not met.

## 1. Gates

| Gate | Result |
|---|---|
| `pnpm lint` (ESLint + Prettier + design lints) | PASS |
| `pnpm typecheck` (`tsc -b`, strict) | PASS |
| `pnpm test` (vitest) | PASS: 64 files, 1256 tests (1246 before this pass; 10 added) |
| `pnpm build` | PASS |
| `cargo fmt --all --check` | PASS |
| `cargo clippy -D warnings` (lux-commands, lux-model, lux-stage, lux-api, lux-engine, lux-persist, lux-output) | PASS |
| `cargo test` on the same crates | PASS: 0 failures; release `zero_alloc` 7/7 |
| `pnpm -C apps/studio e2e:docker` (pinned container: e2e + visual) | PASS: 55 passed, 1 flaky (`exit 3` passed on retry), 0 failed; final perf and perform specs then passed 18/18 with `--repeat-each=3 --workers=1 --retries=0` |
| `pnpm e2e:real` (release `lux-engine` + `lux-recv`) | PASS: 21/21 (one new test: unpatch and drag back) |

This pass changed no Rust code. Visual goldens were regenerated only in the pinned container
(`e2e:docker:update`), and every changed golden was reviewed (§4).

Two things to know when rerunning:
- `e2e:docker` bind-mounts `apps/studio/test-results`. A host Playwright run in the same
  checkout at the same time loses its trace files (`ENOENT …/.playwright-artifacts-*`). Such
  failures are interference, not product bugs, so run the two one after the other.
- The Perform exit e2e tests (`exit 3`, `exit 6`) were each flaky once in a docker run (they
  passed on retry). When a host run overlapped, the cause was the ENOENT above.
- Do not use `--repeat-each` without `--workers=1` on `perf.spec`: parallel 1 M-pixel
  SwiftShader instances starve each other's feed.

## 2. Walkthrough (`pnpm app`, real engine, headless Chromium)

The steps follow README and `docs/dev/RUNNING.md` §0: `pnpm -C apps/studio build`, then the
release `lux-engine studio --port N` with fresh XDG dirs. Chromium opened the printed URL and
connected by itself. `lux-recv` listened on the controllers' endpoints. All 17 steps passed,
with no console errors:

1. **Open:** the First Light project, Stage mode, live 3D preview.
2. **Place props:** a Line, a second Matrix (auto-named "Matrix 2") and Arches.
3. **Polyline:** a polyline of 195 px renamed to "Garage arch". The Studio and the engine
   report the same count.
4. **Arrange:** a numeric transform in the inspector, one undo entry.
5. **Canvas:** added "Canvas 1" and opened the 2D canvas view.
6. **Wiring and labels overlays:** IN and END markers and the path arrows on the selected
   matrix, with labels on every prop.
7. **Selection builder:** a malformed query shows an inline error with its column.
8. **Patch:** dragged the unpatched "Garage arch" string onto Roofline sACN Port 1. The patch
   view shows the run and the capacity.
9. **Save and arm:** `lux-recv` receives lit sACN, Art-Net and DDP frames.
10. **Walk pixels:** node 1 lights exactly one bulb on the wire (14 lit PNG pixels at
    `lux-recv` scale).
11. **Identify:** the controller's pixels light at 100 %.
12. **Guardrail:** pinning run 2 to U1.1 raises S0806 (overlap). The one-click "Set all to
    Auto" fix applies as one undo entry ("S0806: Set all to Auto") and the guardrail clears.
13. **Perform:** a fader drag reaches the engine (51 %).
14. **Show:** the operator surface, armed.
15. **Design page:** `/design` renders.
16. **Save and reopen:** the props are on disk (Roofline, Matrix, Line, Matrix 2, Arches,
    Garage arch).
17. **Restart:** the engine was killed and relaunched. The Studio showed its reconnect banner,
    reconnected by itself and kept the project. After re-arming, the wire is lit (20 000 lit
    PNG pixels).

## 3. Defects found and fixed

Each fix comes with a test that fails without it.

| # | Defect (found by) | Fix | Test |
|---|---|---|---|
| 1 | Placing a second prop of the same model failed on the real engine with "name … already used". The engine requires names to be unique, case-insensitively; the Studio sent the bare model name and the mock accepted it. (walkthrough) | `model/stage/names.ts` `uniqueName`/`namesOf`, used by place/polyline/matrix tools, canvases, groups, assemblies, views and selections. The mock now enforces the engine's rule and message. | `names.test.ts` (4); e2e "placing the same model twice gives the second prop a free name" |
| 2 | Drag-to-patch failed on the real engine with "type mismatch". The run carried `start: {kind:'auto'}`, which the engine skips in serialization, so the payload is not its stored form. (walkthrough) | `stringRun` omits `start`. The mock refuses an explicit auto start, as the engine does. | `patch.test.ts`; real e2e "unpatching a string and dragging it back onto its port round trips with the engine" |
| 3 | A Pitch polyline counted 176 nodes in the Studio and 175 in the engine. The Studio rounded the total length; the engine rounds each lit segment, with Bezier flattening. (walkthrough) | `polylinePitchNodes` mirrors `lux-stage` (per segment `max(1, round(len/pitch))`, cubic flattening at 0.5 mm). | `stage.test.ts` (cases 176, 11, 157) |
| 4 | **Show wiring** and **Show labels** toggled state but drew nothing (07 §9.5). (walkthrough) | `stageOverlays.ts` (`wirePath`, `rangeCentroid`, `arrowheads`) and an SVG layer in `StageViewport`: halo, path, arrowheads, IN/END markers on the selected props, and labels at each prop's centroid. | `stageOverlays.test.ts` (5); e2e "the wiring and label overlays draw over the 3D view" |
| 5 | The Stage toolbar overflowed at 1440 px: the model picker shrank to about 16 px, groups were clipped, and the layout scrolled sideways. (screenshot review) | The header wraps, toolbar groups do not shrink, and the picker has a minimum of 12ch. | visual `stage-*` goldens |
| 6 | Opening the selection query collapsed the props tree to zero height. (screenshot review) | The props section keeps at least 240 px and the lists panel scrolls. | `stage-query-error` golden |
| 7 | The matrix "Size" vec2 row overflowed the inspector. (screenshot review) | A Derived/Set row with "Size W" and "Size H" rows below it. | `stage-prop-inspector` golden |
| 8 | Guardrail cards had a list indent, and the commands of the two fixes ran together on one line ("→ auto ∘ set start …"). (golden review) | Card list reset; each fix is a column (button over its commands) with its own `fixList` class, so the shared `fixRow` is unchanged. | `output-guardrails` golden |
| 9 | Show: the armed chip doubled its glyph ("◉ ◉ Armed"), and the master card stretched to the full height. (screenshot review) | The chip label is "Armed"; the master card aligns to the top. | `vd9-show` goldens |
| 10 | `perf.spec` did not measure the main thread at all (07 §23.2 "main-thread p95 ≤ 12 ms"). | The test now measures the lag of a 16 ms timer over 5 s with the 1 M stream and asserts p95 ≤ 12 ms on hardware and ≤ 50 ms under software rendering. In a loaded container the lag reached 22 ms once, so 12 ms would be flaky there; 50 ms still catches frame work on the main thread. rAF was rejected as the measure: under SwiftShader the compositor is starved, so rAF fired once in 5 s in the container while the main thread was idle. | `tests/e2e/perf.spec.ts` |

## 4. Screenshot review (07 §7, §7.9)

The screenshots in `docs/dev/screens/m1c/` come from the final walkthrough on the fixed code:

| File | What it shows |
|---|---|
| `01-stage-first-light.png` | First light |
| `02-stage-placed-props.png` | Placed props |
| `03-stage-polyline.png` | Polyline |
| `04-stage-prop-inspector.png` | Prop inspector |
| `05-stage-canvas-inspector.png` | Canvas inspector |
| `06-stage-canvas-2d.png` | 2D canvas |
| `07-stage-wiring.png` | Wiring and labels |
| `08-stage-query-error.png` | Query error |
| `09-output-default.png` | Output default |
| `10-output-patched.png` | Patched |
| `11-output-walk.png` | Walk pixels |
| `12-output-identify.png` | Identify |
| `13-output-guardrail.png` | Guardrail |
| `14-output-guardrail-fixed.png` | Guardrail fixed |
| `15-perform.png` | Perform |
| `16-show.png` | Show |
| `17-reconnecting.png` | Reconnecting |
| `18-stage-after-restart.png` | After restart |
| `99-design-page.png` | Design page |

Against §7 and the §7.9 checklist:

- **Dark base and glass:** the dark near-black base, black-glass panels with an inner highlight
  and three or more elevation levels hold on every screen. Low-FX shows in the status bar and
  keeps the same layout.
- **Accent colour:** the accent is used only for selection and state. State is always shown
  as glyph plus text plus colour ("✓ Sending 40 fps", "✕ Error S0806", "● Armed").
- **Type:** the compact sans and the mono for numbers and addresses are correct. Show mode
  uses large targets.
- **Light as content:** in the 3D preview, props glow with live engine colour (bloom). The
  wiring overlay reads clearly over the light: an accent path, a dark halo, and IN in green
  and END in red, each with text.

Visual nits left as they are (not defects against §7.9):
- Native selects have no custom chevron.
- The pinned universe/channel fields in a run row have no visible labels; they have
  aria-labels.
- In the canvas inspector, "Members" and "Member query" repeat a heading.
- Prop labels can overlap the geometry of dense props.

## 5. Audit

### 5.1 07 §27.6 integration tests in scope (1, 3–7, 9, 12)

| Test | Status | Evidence |
|---|---|---|
| 1 mirror equals `doc.snapshot` | PARTIAL | `sync.test.ts` deep-compares the mirror with the snapshot against the mock. The real engine is covered behaviourally (`real/app.spec` "connects by itself and shows the seeded First Light project"; stage edits round trip and reopen). No deep compare against the real engine's snapshot. |
| 3 one undo entry in edit mode; zero entries and a live badge in show mode | PARTIAL | Edit mode: e2e `perform.spec` exit 3, real "master fader drag … as one undo step", real Perform "one undo entry". The show-mode half (zero entries plus the live badge) has no test. |
| 4 WS drop mid-gesture: revert in edit mode, stays in show mode | PARTIAL | e2e exit 4 covers the reconnect and resync after a drop. Neither the 2 s engine revert in edit mode nor the show-mode hold is asserted. |
| 5 resume within 60 s; full resync after 61 s; idempotent seq | PARTIAL | Unit tests: resume replay and duplicate-seq suppression (`sync`/`connection` tests). The real crash/restart tests recover with a full resync. A timed > 60 s resync is not tested. |
| 6 second client preempts the first; the first shows the holder name | PARTIAL | e2e exit 6: two clients mix and see each other immediately (last writer wins). No preemption-with-holder-name UI exists. |
| 7 show lock: B switches to Show and loses editing affordances; ShowLocked inline errors | PARTIAL | e2e exit 7 and real Perform "the show lock refuses another client's edits until it is released". Edits are refused with `ShowLocked` toasts, but client B does not switch to Show and its editing affordances stay. |
| 9 decode the master stream and compare a known gradient | PASS | Visual `renderer: static gradient frame` (WebGL2 under SwiftShader, 0.5 % tolerance) and real "the 3D preview draws the engine's live pixels" (decodes the engine's stream and samples pixel colours). |
| 12 blackout while disconnected shows NOT SENT; connected sets `engine.status.blackout` within one RTT | PASS | e2e exit 12. The Output blackout disables with a reason and shows "NOT SENT" while disconnected. Real `output.spec` and `patching.spec`: blackout reaches the wire (`lux-recv` goes dark). |
| 2, 8 | n/a | Node editor (part B). |

### 5.2 M1-plan §3.3 exit criteria, part A

| Criterion | Status | Evidence |
|---|---|---|
| §27.6 tests 1, 3–7, 9, 12 | PARTIAL | §5.1: 2 PASS, 6 PARTIAL. |
| §23.2 Stage scenario: 1 M px, UI 60 fps, viewport ≥ 50 fps, main-thread p95 ≤ 12 ms | PARTIAL | The main thread is measured and now asserted: timer-lag p95 ≤ 12 ms on hardware, ≤ 50 ms under SwiftShader (the container measured up to 22 ms under parallel load; the host was well under 12 ms). Host rAF p50/p95 16.67 ms, one long task in 10 s. Viewport fps cannot be verified here: no GPU, SwiftShader draws 1 M bulbs at about 0.3 fps. `perf.spec` feeds frames to the worker directly, not through the LXB1/WebSocket decode path. |
| §23.2 Content scenario | n/a | Node editor (part B). |
| §7.9 checklist and VD-1 … VD-10 green on Chromium | PASS (with VD-5 PARTIAL) | §5.3. |
| 3D preview holds 60 fps with a 1 M-pixel decimated stream on the reference laptop | NOT VERIFIABLE HERE | No reference laptop or GPU in this environment. The harness is ready (`LUX_PERF_MIN_FPS=60` on hardware). |
| Patch round trips: click-to-address ↔ `patch.lookup` | PASS | Real `stage.spec` "click-to-address …". Walkthrough step 10. |
| Patch round trips: find address ↔ `patch.find` | PASS | Real `patching.spec` "… Output blackout and find reach the real engine". |
| Patch round trips: walk pixels drives `TestPattern::SingleNode` | PASS | Real `patching.spec` "walk pixels lights one roofline node at a time on the wire". Walkthrough step 10. |
| Node editor types and converter glyphs | n/a | Part B. |

### 5.3 VD-1 … VD-10 (07 §7.11)

All in `tests/visual/*.spec.ts`, green in the pinned container.

| VD | Status | Evidence |
|---|---|---|
| VD-1 colour tokens | PASS | `design.spec` "every swatch shows and paints its tokens.ts value"; lint `no-raw-color`. |
| VD-2 elevation ladder | PASS | `design.spec` "elevation ladder: well, panel, raised, floating". |
| VD-3 widget state matrices | PASS | `design.spec` "widget state matrices" and "editor widget matrices and geometry". |
| VD-4 glow follows data and freezes | PASS | `design.spec` "glow follows data and freezes with the engine". |
| VD-5 light as content | PARTIAL | The stage preview has bloom (`stage-renderer-gradient` golden, walkthrough screenshots). Node and clip thumbnails are not covered: node thumbnails are part B, and the real engine does not serve clip thumbnails (B10). |
| VD-6 low-FX | PASS | `design.spec` low-FX; `perform.spec` "low-FX perform keeps the layout". |
| VD-7 glass over the viewport | PASS | `design.spec` "pre-blurred copy matches CSS backdrop". |
| VD-8 motion | PASS | `design.spec` easing and reduced motion. |
| VD-9 per-mode screens | PASS | `output.spec` (devices, port strips, guardrails, installer), `perform.spec` (clip grid, mixer, show, lock banner), `stage.spec` (workspace, inspector, canvas view, query error, import review). |
| VD-10 accessibility | PASS | `design.spec` axe clean, state = colour + glyph, CVD palette. `stage.spec` "stage workspace has no axe violations". |

### 5.4 M1e follow-ups (M1e-VERIFICATION open items 1–6)

| Item | Status | Evidence |
|---|---|---|
| 03-6 locks (`CommandEnvelope.force`, refusal) | PASS | M1e-VERIFICATION row 03-6; `lux-commands` lock tests pass. |
| 03-13 canvas auto-resolution hysteresis | PASS | Row 03-13; `lux-stage` tests pass. |
| 03-14 `StageRequests` | PASS | Row 03-14; `lux-stage/src/requests.rs` tests pass. |
| 03-15 mesh UVs and `CustomUv` | PASS | Row 03-15; mesh reader tests pass. |
| 03-5 `csv_points` callers | PASS (backend) | API `stage.export_points`, `GET /api/v1/stage/points.csv`, `lux-engine export-points`. The Studio has no export button (§6). |
| 04-10 W0424 test | PASS | `lux-output/tests/stall_policy.rs`. |
| No brightness or strobe caps | PASS | `SafetyCaps::identify_max` defaults to 1.0. The Studio has no brightness or strobe cap; identify and test patterns run at 100 % (walkthrough step 11). |

## 6. Remaining issues (not fixed, honest)

1. **Diagnostics number ports and runs from 0, the UI from 1.** Engine messages say "port 0
   run 1" for what the UI calls port 1 run 2 (see `13-output-guardrail.png`). This affects 23
   messages in `lux-output` `guardrails.rs` and `plan.rs`. It was not changed here because it
   is a cross-cutting backend change with merge risk; it should be done by the output owner.
2. **Exit gaps (§5.1):**
   - show-mode zero-undo plus live badge;
   - edit-mode revert after a mid-gesture drop;
   - timed > 60 s resync;
   - preemption with the holder name;
   - show lock that switches other clients to Show and hides editing.
3. **The wiring overlay is a toggle only.** It does not appear automatically when a matrix is
   selected (§9.5 allows either).
4. **No 60 fps evidence on a GPU.** The perf harness also bypasses the WebSocket/LXB1 decode
   path. The WebGPU backend is untested here.
5. **Not served by the real engine:** meters (D1) and clip thumbnails (B10).
6. **Missing UI:** no controller add/adopt (discovery is not in M1), and `PreviewPip` is not
   mounted.
7. **Backend APIs not wired into the UI:** B5 `buffer_map`, presence, and the points-CSV export.
8. **B3 query errors** count columns in bytes, so the column is wrong after non-ASCII text.
9. **Visual nits** from §4.

## 7. Files touched in this pass (uncommitted)

**New:**
- `apps/studio/src/model/stage/names.ts` and `names.test.ts`
- `apps/studio/src/views/stage/stageOverlays.ts` and `stageOverlays.test.ts`
- `docs/dev/screens/m1c/*.png`
- this file

**Changed, Stage views:**
- `StageViewport.tsx`
- `StageToolbar.tsx`
- `StageMode.tsx`
- `PropsList.tsx`
- `PropInspector.tsx`
- `CanvasInspector.tsx`
- `SelectionBuilder.tsx`
- `BookmarksMenu.tsx`
- `stage.css.ts`

**Changed, model:**
- `model/stage/models.ts`
- `model/patch/commands.ts`
- their tests

**Changed, Output and Show:**
- `views/output/GuardrailsPanel.tsx`
- `views/output/output.css.ts`, additive: the `fixItem` and `fixList` classes and the `cards` list reset
- `views/show/ShowMode.tsx`
- `views/show/show.css.ts`

**Changed, tests:**
- `tests/e2e/stage.spec.ts`
- `tests/e2e/perf.spec.ts`
- `tests/real/patching.spec.ts`
- `tests/mock-engine/mockStage.ts`
- `tests/mock-engine/mockPatch.ts`
- the visual goldens `stage-default`, `stage-prop-inspector`, `stage-query-error`, `stage-canvas-view` and `output-guardrails`

**Shared files:**
- `apps/studio/src/model/index.ts`: one added export line.
- No stores, routes or tokens were changed.
