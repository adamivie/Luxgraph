# M1c part B2 (node editor): independent verification

Branch `claude/m1c-node-editor` (worktree `/home/user/luxgraph-b2`), 2026-12-08.
Verified as a new user would meet it: RUNNING.md from scratch, the real `lux-engine studio`
serving `apps/studio/dist`, headless Chromium (Playwright), pixels confirmed with `tools/lux-recv`.
The WGSL shader code editor is out of scope for this run.

## 1. Gates

| Gate                                                                                                                                                     | Result                                                                                |
| -------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `pnpm lint` (eslint, max-warnings 0, prettier)                                                                                                           | pass                                                                                  |
| `pnpm typecheck` (`tsc -b`)                                                                                                                              | pass                                                                                  |
| `pnpm test` (vitest)                                                                                                                                     | 83 files, 1427 tests, all pass                                                        |
| `pnpm build`                                                                                                                                             | pass (the usual >500 kB chunk notice)                                                 |
| Mock e2e + visual graph specs in the pinned container (`scripts/playwright-docker.sh --project=e2e --project=visual tests/e2e/graph tests/visual/graph`) | 14 pass, 1 fail: the 500-node lag budget (§4)                                         |
| Real engine (`--project=real tests/real/graph.spec.ts tests/real/graph-editor.spec.ts`)                                                                  | 4 of 4 pass. Test 8 timed out once at load average 8 and passed on the rerun (57.7 s) |
| Rust                                                                                                                                                     | not touched, so the cargo gates were not rerun                                        |

No visual golden changed: the subgraph-host and vec-row fixes are not covered by any golden,
and live thumbnails are masked in `graph-canvas` goldens.

## 2. New-user walkthrough (real engine)

Screenshots are in `docs/dev/screens/m1c-b2/`.

| Step                                | Result                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | Screens             |
| ----------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------- |
| Create a graph from Content         | **Fixed.** Content had no way to start an empty effect except on an empty project, and that path opened the old graph because the patch had not arrived yet. Now **Graphs… → New graph** creates "Graph N" with its output node already placed, and the editor waits for the patch before opening it.                                                                                                                                                                                                       | 01                  |
| Palette search, ghost, add          | Works. **Fixed:** new cards overlapped existing ones, because placement assumed a 4-port card; it now uses the real card size. A new card could also land with its header off screen; the view now pans to reveal it.                                                                                                                                                                                                                                                                                       | 02, 03              |
| Wire with auto converter            | Field<Color> → Frame shows the ▦ preview while dragging and the Rasterize glyph once connected. E0103 clears on the engine.                                                                                                                                                                                                                                                                                                                                                                                 | 04, 05              |
| Palette from a wire with no match   | **Fixed.** Searching "kaleido" from an output nothing accepts gave an empty list. It now shows unconnected hits with the note "Nothing here takes this wire; these are added unconnected."                                                                                                                                                                                                                                                                                                                  | —                   |
| Params of every reachable ParamKind | All work: float (Scale), int (Complexity), bool (Beat sync), colour (popover; HDR R=2.50 accepted, no cap), enum (OKLCh), vec (Size X), text (Tag), seed reroll, select region / select by tag. **Fixed:** vector fields were clipped in the inspector; vec rows now put their fields on a second line.                                                                                                                                                                                                     | 07, 07b, 08–10b     |
| Thumbnails                          | The Plasma tap is live; at most 8 taps. **Fixed:** after deleting a tapped node, one removal was below `MIN_SET_CHANGE`, so the tap stayed open and the engine kept reporting W01-NODE-TAP. Taps on nodes that left the graph now close at the next settled decision. **Fixed:** subgraph hosts reserved a thumbnail slot that could never fill (the engine inlines hosts and cannot tap them); hosts no longer get one.                                                                                    | 06, 11, 12          |
| Delete                              | Works, one undo entry.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | 12                  |
| Subgraph                            | Ctrl+G groups; enter, inner inspector and exit through the breadcrumb all work.                                                                                                                                                                                                                                                                                                                                                                                                                             | 15–17               |
| Preset                              | "Warm" saved, then recalled after edits.                                                                                                                                                                                                                                                                                                                                                                                                                                                                    | 13, 14              |
| Put it on a track and perform       | **Fixed (missing feature).** A new graph could not reach a track from the UI: tracks were created only with a graph and the engine has no `clip.launch` (clips.v1 is not negotiated). Added **Play on track…** (Content toolbar, root Content graphs). It adds a clip slot to an existing content track, or a new track with that clip as one envelope and one undo entry. "Add and play" uses the track's `autoplay` slot when `clip.launch` is not available. The editor then focuses that clip instance. | 18, 19, 19a, 20     |
| Pixels on the stage preview         | The plasma shows in the Stage preview.                                                                                                                                                                                                                                                                                                                                                                                                                                                                      | 21                  |
| Pixels on the wire (`lux-recv`)     | With the other tracks muted and the output armed: 0 lit pixels before play, 4462 lit (max 255) after.                                                                                                                                                                                                                                                                                                                                                                                                       | 22-before, 22-after |

## 3. Audit

| Item                                                                                   | Status                  | Evidence                                                                                                                                                                                                                                                                                                                     |
| -------------------------------------------------------------------------------------- | ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 07-8 palette: search, categories, ghost                                                | PASS                    | Walkthrough steps 2 and 4; `graphPanels.test.tsx`, `playOnTrackDialog.test.tsx` (unwired fallback); real test 2                                                                                                                                                                                                              |
| 07-8 typed ports, resolved-type wires, converter glyphs + materialize                  | PASS                    | 04/05; real test 2 (E0103 clears on the engine); `graph-canvas` goldens                                                                                                                                                                                                                                                      |
| 07-8 subgraph UI (enter/exit, expose)                                                  | PASS                    | 15–17; real `graph-editor.spec.ts` subgraph test. The inline host header reads kind "Library" (nit)                                                                                                                                                                                                                          |
| 07-8 inspector for all M1 ParamKinds                                                   | PASS                    | 07–10b; real `graph-editor.spec.ts` (five kinds)                                                                                                                                                                                                                                                                             |
| 07-8 presets                                                                           | PASS                    | 13/14; real `graph-editor.spec.ts` preset save + recall                                                                                                                                                                                                                                                                      |
| 07-8 live thumbnails (R14)                                                             | PASS                    | Live Plasma tap; stale-tap fix with a unit test; real test 8. Thumbnails are off inside inline subgraphs (X1)                                                                                                                                                                                                                |
| 07-8 perf overlay (R9)                                                                 | FAIL (deferred)         | The engine does not serve `telemetry_frames` (plan X5)                                                                                                                                                                                                                                                                       |
| 07-8 shader editor                                                                     | FAIL (out of scope)     | Excluded from this run by the brief                                                                                                                                                                                                                                                                                          |
| 07-8 comments/frames                                                                   | PASS                    | Covered by `graph-canvas` goldens and unit tests (not re-exercised by hand)                                                                                                                                                                                                                                                  |
| 07 §27.6 test 2                                                                        | PASS                    | `tests/real/graph.spec.ts:128` passed on the real engine; mock twin passed in the container                                                                                                                                                                                                                                  |
| 07 §27.6 test 8                                                                        | PASS (flaky under load) | `tests/real/graph.spec.ts:182` passed in 57.7 s. A first run at load average 8 on 4 cores hit the 180 s timeout. `decideTaps` unit tests pass                                                                                                                                                                                |
| VD-5 node thumbnails                                                                   | PARTIAL                 | The bloom compositor exists and real specs assert lit tap pixels. The planned "single lit bulb with halo" golden does not exist (thumbnails are masked in goldens), so the visual claim has no golden                                                                                                                        |
| 500-node perf target (07 §23.2 Content)                                                | FAIL on this host       | Virtualisation holds (106 of 500 cards mounted, frames keep coming). Main-thread lag p95 was 84–184 ms against a 50 ms budget in five runs, while other agents' `rustc` builds kept all 4 CPUs at 100 % (load 6–9). None of my changes is on the per-frame path. A clean measurement on an idle runner or CI is still needed |
| M1-plan §3.3: node editor shows resolved types and converter glyphs from `graph.types` | PASS                    | Walkthrough step 3; real test 2                                                                                                                                                                                                                                                                                              |
| M1-plan §3.3: §27.6 tests 2 and 8 (B2's share of 1–9, 12)                              | PASS                    | See above                                                                                                                                                                                                                                                                                                                    |
| M1-plan §3.3: §23.2 Content scenario                                                   | FAIL (environment)      | See the 500-node row                                                                                                                                                                                                                                                                                                         |
| M1-plan §3.3: §7.9 checklist / VD on Chromium (B2 surfaces)                            | PARTIAL                 | Graph goldens pass in the container; VD-5 node thumbnails as above                                                                                                                                                                                                                                                           |
| New user can go from an empty graph to light on the wire                               | PASS (after fixes)      | Steps 1–12, `lux-recv` 0 → 4462 lit pixels                                                                                                                                                                                                                                                                                   |

## 4. Fixes made in this run

1. **New graph:** a "New graph" button in the Graphs picker. The graph is created with its
   output node, and the editor opens it only once the patch has arrived (`panels/awaitDoc.ts`
   `whenDoc`). The empty-project path uses the same code.
2. **Play on track…:** new files `panels/playOnTrack.ts` and `panels/PlayOnTrackDialog.tsx`.
   It adds the clip to a new or existing track and launches it with `clip.launch`, or with the
   track's `autoplay` slot when clips.v1 is absent.
3. **Palette placement:** cards are placed using their real size (`placement.ts` `cardSize`,
   palette `place` callback), and a just-created card is revealed (`viewportMath.revealRect`,
   graph event `reveal`).
4. **Palette from a wire:** when no wireable hit exists, it falls back to unconnected hits and
   explains why.
5. **Thumbnails:** a tap on a removed node now closes even when the change is below
   `MIN_SET_CHANGE` (`tapScheduler` `exists`). Subgraph hosts no longer get a thumbnail slot that
   can never fill.
6. **Inspector:** vec rows wrap their fields onto a second line instead of clipping them.
7. **Mock engine:** handles `add_track` / `add_clip_slot`, and `MixerCommand` gains both ops.

New tests:

- `playOnTrack.test.ts` (8)
- `playOnTrackDialog.test.tsx` (4: new graph, new track, existing track, unwired palette)
- `placement.test.ts` (+4: `cardSize`, `revealRect`)
- `thumbnails.test.ts` (+1)

Shared files changed (all additive):

- `src/model/mixer/doc.ts` (`MixerCommand` union)
- `tests/mock-engine/mockMixer.ts` (two new cases)
- `graphEditorStore.ts` (`PaletteState.place`)
- `commands/graphActions.ts` (`reveal` event)

## 5. Remaining issues

- **500-node perf:** p95 lag is over budget on this loaded host. Re-measure on an idle machine
  or CI before calling the §23.2 Content scenario done.
- **VD-5:** no golden for node thumbnail bloom.
- **Perform:** reports clips as read-only and meters as not served (clips.v1 is A2 scope). Play
  on track works around this with `autoplay`.
- **Breadcrumb:** with defaults it reads "Graph 1 › Graph 1 › Graph 1" (track, clip and graph
  all named after the graph). A distinct default track name would help.
- **Diagnostics gutter:** when collapsed (notes only) it still leaves an empty column of about
  170 px. The minimap is large and opaque over the nodes.
- **Preset "+" button:** has an aria-label but no visible text label.
- **Inline subgraph header:** shows kind "Library".
- **Thumbnails inside inline subgraphs:** disabled, because the engine inlines hosts.
- **Missing features:** no per-node perf overlay (`telemetry_frames`) and no shader code editor
  (out of scope).
