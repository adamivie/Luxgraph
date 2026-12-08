# M1c A2: independent verification (new-user walkthrough)

Branch `claude/m1c-a2`, 2026-12-08. I did not write the A2 code. I checked it three ways:

- **Gates:** every gate re-run from this tree.
- **Walkthrough:** followed `RUNNING.md` as a new user would. One engine, two headless Chromium clients, with a TCP proxy in front of each so their sockets could be cut.
- **Audit:** went through the A2 work list (`M1c-A2.md` §0, W1–W13) and 07 §27.6 tests 1 and 3–7.

I fixed every defect I found that could be fixed here (§3). The tree is shared with two other teams, so every binary I used was built from this checkout and then copied to a private folder before use. The shared `target/` can hold another tree's build.

## 1. Gates

| Gate                                                                                                                         | Result                                                                                         |
| ---------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| `cargo fmt --all --check`                                                                                                    | clean                                                                                          |
| `cargo clippy -p lux-api -p lux-engine -p lux-commands -p lux-output -p lux-mixer -p lux-stage --all-targets -- -D warnings` | clean (after the test fix in §3, item 7)                                                       |
| `cargo test -p lux-api -p lux-commands -p lux-output -p lux-mixer --no-fail-fast`                                            | all pass (25 test binaries)                                                                    |
| `cargo test -p lux-engine --no-fail-fast`                                                                                    | all pass, `zero_alloc` included. The new `session_a2::history_origins_name_the_client` passes. |
| `pnpm lint && pnpm typecheck && pnpm test && pnpm build` (apps/studio)                                                       | clean; 1282 tests in 67 files                                                                  |
| `pnpm e2e:docker:update` (visual goldens, pinned container)                                                                  | 28 passed; 4 goldens regenerated (§3)                                                          |
| `pnpm e2e:docker` (e2e + visual, pinned container)                                                                           | 64 passed, 1 flaky (see below)                                                                 |
| `pnpm e2e:real` (debug engine and `lux-recv` built from this tree, `LUX_REQUIRE_GPU=1` on lavapipe)                          | 30 passed                                                                                      |

**The flaky test** is `perform.spec` "exit 3 (show)". A `mouse.move` timed out after 30 s while the machine's load average was 12 on 4 cores, with three teams running at once. It passed on retry. I then ran `perform.spec` alone in the container 3 times with no retries: 33/33 passed.

## 2. Walkthrough (`RUNNING.md` §0 and §11, release engine, two clients)

**How I ran it:**

- Engine: `lux-engine studio --port 0 --project <copy of examples/neon-garden> --studio-dir apps/studio/dist`. The per-user dirs pointed at a temp folder. The engine picked the GPU backend (llvmpipe).
- Client A: the local admin session.
- Client B: paired as an editor from a `#pair=` launch link, and named itself "FOH editor" in the Engine connection dialog.
- Each client reached the engine through its own loopback TCP proxy that can cut or refuse its socket.
- A scripted owner-token probe checked the engine side: `live.state`, `ctl.slots`, `history.list` and `doc.get`.

**Result:** 28/28 checks passed on the final build. Screenshots are in `docs/dev/screens/m1c-a2/`.

| #   | Step                                                                                                                                                                  | Result                      | Screenshot |
| --- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------- | ---------- |
| 1   | Engine advertises `meters.v1` and `clips.v1`                                                                                                                          | PASS                        |            |
| 2   | Perform strip meters show the engine's levels and move (e.g. `0.443,0.254 → 0.445,0.246`)                                                                             | PASS                        | 01         |
| 3   | Fader drag commits to the document as one undo entry                                                                                                                  | PASS                        | 01         |
| 4   | A clip press launches on the engine: `live.state.session` reports playing slot 1                                                                                      | PASS                        | 02         |
| 5   | The playing tile's live thumbnail draws the track's pixels (canvas RGB sum > 0)                                                                                       | PASS                        | 02         |
| 6   | Keyboard: arrow + Enter launches the other clip; with a track selected, `2` launches its slot 2; Shift+Esc stops all                                                  | PASS                        |            |
| 7   | B grabs the master fader that A is holding: A shows "Held by FOH editor"                                                                                              | PASS                        | 04         |
| 8   | A locks the show from Show mode                                                                                                                                       | PASS                        | 05-a       |
| 9   | B is moved to Show and shows "Show locked by … Edits are refused …"; the edit tabs are disabled with a reason ("Show locked by Studio …")                             | PASS                        | 05-b       |
| 10  | B: Ctrl+1 says "Stage is not available: show locked by …"; Ctrl+Z shows "Undo refused: show locked by …" inline plus a toast                                          | PASS                        | 06         |
| 11  | Unlock: B sees "Show unlocked by …" and "Back to Perform"                                                                                                             | PASS                        | 07         |
| 12  | Edit mode, socket cut mid-drag: the engine drops the override 2.1 s after the drop, makes no document edit, and the fader returns to the engine value after reconnect | PASS                        | 08, 09     |
| 13  | Show mode, socket cut mid-drag: the override still holds 3.5 s later; the `L Live` badge is back after reconnect                                                      | PASS                        | 10, 11     |
| 14  | Connection dialog: "Last reconnect: Session resumed at …: nothing missed."                                                                                            | PASS                        | 12         |
| 15  | Guardrail S0809: the message says "port 1 run 1", matching the inspector heading "Roofline sACN · Port 1"; the card now names "Roofline sACN · Port 1 · Run 1"        | PASS                        | 13         |
| 16  | Stage: selecting the matrix turns the wiring overlay on (Auto tag); the "Show wiring" toggle is kept                                                                  | PASS                        | 14         |
| 17  | Preview PiP is mounted in Perform, Show and Output; presence avatars show in the top bar                                                                              | PASS                        | 15, 16     |
| 18  | History names its origins: "FOH editor" for B's commit, "Studio d968" for A's                                                                                         | PASS (after fix §3, item 6) | 13         |
| 19  | No page errors on either client                                                                                                                                       | PASS                        |            |

## 3. Defects found and fixed

I reviewed the screenshots against 07 §7 and the §7.9 checklist (glass, elevation, accent only for state, glyph + text + colour, legibility). These are the defects I found, in the order found:

1. **In low-FX the preview PiP disappeared (VD-6 broken).** This shows up at once on a slow machine, which switches to low-FX automatically.
   - The PiP's layer was `position: fixed`. It only stayed in the main area because the main panel's glass `backdrop-filter` happened to be its containing block.
   - Low-FX drops the `backdrop-filter`. The PiP then escaped to the window corner, under the right panel. It was invisible but still in the accessibility tree.
   - The low-FX golden had recorded the bug: it had no PiP.
   - Fix: the layer is now `position: absolute` (`views/stage/stage.css.ts`).
2. **In Perform the PiP covered the master strip**, including its Blackout button. This happens with neon-garden at 1440 px with both side panels open.
   - Fix: following 07 §6.1 (the PiP sits beside the dock), Perform reserves a column for the preview at the bottom right (`FloatingPreview docked`, `PreviewPip placement="column"`).
   - Tracks and buses now scroll sideways in their own scroller, and the master strip always stays in view (`PerformMode.tsx`, `perform.css.ts`).
3. **The playing clip tile's label was dimmed.** The absolutely positioned thumbnail painted over the in-flow label, so "Projector ▶ Playing" read grey on grey. Fix: the label rows are positioned so they paint above the thumbnail (`design/widgets/clipSlot.css.ts`).
4. **Clip grid columns took the width of the track name.** Fire's empty slots were narrow squares beside wide tiles. Fix: every track column is 120 px, and long names truncate with an ellipsis (`perform.css.ts` `gridHead`).
5. **Insert rack names were cut to "T..".** Two related problems:
   - The insert row (toggle, name, knob) did not fit a 128 px strip. It now has three rows: toggle and name; mix knob with its value ("50%"); then the actions (`InsertRack.tsx`, `perform.css.ts`).
   - The "Held by …" chip stacked with `L Live` over the master's Safe chip and over the strips' knob values. Strip fader rows now keep 28 px of room above the travel for these badges.
6. **History named every edit "lux-studio"** (07 §21.7 asks for "Undo 'Set opacity' (by iPad FOH)").
   - Cause: the engine's command origin used the hello's `client.name`, not the display name that A2 (E2) introduced.
   - Fix (`crates/lux-api/src/session.rs`): the origin now carries the display name. It is taken from the pairing name or the hello at connect, and updated on `session.set {name}`.
   - Test: `lux-engine/tests/session_a2.rs::history_origins_name_the_client`.
7. **Guardrail cards showed the raw 0-based path** `controllers/01JFG…/ports/0/runs/0` next to the 1-based message "port 1 run 1". That contradicts the W9 goal.
   - Fix: the card now reads "Roofline sACN · Port 1 · Run 1", with the raw path in a tooltip (`GuardrailsPanel.tsx` `guardrailTargetLabel`, unit test in `outputViews.test.tsx`).
   - Also fixed: a clippy `redundant_closure` in my new engine test.
8. **While reconnecting, an admin's Show header said "Only an admin can lock the show."** Fix: admins keep the Lock show toggle, disabled, with the tooltip "Not connected to the engine …" (`useShowLock.ts` `admin`, `ShowMode.tsx`, test in `showViews.test.tsx`).

**Goldens regenerated in the pinned container:**

- `perform.spec.ts/vd9-perform-mixer.png`
- `perform.spec.ts/vd9-perform-clips.png`
- `perform.spec.ts/vd6-lowfx-perform.png`, which now shows the PiP
- `output.spec.ts/output-guardrails.png`

I reviewed each one by eye.

## 4. Audit

### 4.1 07 §27.6 tests 1 and 3–7

| Test                                                              | Status             | Evidence                                                                                                                                                                                                                                                                                                       |
| ----------------------------------------------------------------- | ------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 1 mirror deep-equals the real `doc.snapshot`                      | PASS               | Real `a2.spec` exit 1, run in my `e2e:real` (30/30). The palette command "Download document snapshot" exists and the Diagnostics panel has a button for it (screenshot 14).                                                                                                                                    |
| 3 Show mode: zero undo entries and the live badge                 | PASS               | Real `a2.spec` exit 3 and the mock twin. Walkthrough step 13: no history entry, and the `L Live` badge releases the override.                                                                                                                                                                                  |
| 4 WS drop mid-gesture: edit reverts after 2 s, Show holds         | PASS               | Real `a2.spec` exit 4 and walkthrough step 12 (revert 2.1 s after the drop, document unchanged). Step 13 (Show held through the drop). Engine `session_a2::edit_gesture_reverts_two_seconds_after_drop` and `show_live_value_survives_drop_and_expiry`.                                                        |
| 5 resume within the window, resync after it, idempotent `seq`     | PASS (deviation 1) | Real `a2.spec` exit 5 uses `--session-keep-s 4`. The default stays 60 s, so this needs no 61 s sleep. Engine `session_a2::retransmit_after_resume_is_idempotent` and `resume_after_keep_window_requires_resync`. Walkthrough step 14 shows "Session resumed … nothing missed". I did not run a real 61 s wait. |
| 6 the preempted client shows the holder's name                    | PASS               | Walkthrough step 7 ("Held by FOH editor"), real `a2.spec` exit 6, engine `preemption_names_the_holder_and_ignores_the_loser`.                                                                                                                                                                                  |
| 7 show lock: others go to Show, lose editing, `ShowLocked` inline | PASS               | Walkthrough steps 8–11, real `perform.spec` show-lock test, engine `gesture_commit_under_show_lock_is_refused_and_keeps_the_live_value`.                                                                                                                                                                       |

### 4.2 A2 work list

| Item                                                                  | Status                          | Evidence / note                                                                                                                                                                                                                                                                                                                                                                |
| --------------------------------------------------------------------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| W1 snapshot comparison                                                | PASS                            | §4.1 test 1.                                                                                                                                                                                                                                                                                                                                                                   |
| W2 live badge, Show sends live values only                            | PASS                            | Walkthrough steps 11 and 13; screenshot 11.                                                                                                                                                                                                                                                                                                                                    |
| W3 drop mid-gesture                                                   | PASS                            | §4.1 test 4.                                                                                                                                                                                                                                                                                                                                                                   |
| W4 resume / resync / reconnect report                                 | PASS                            | §4.1 test 5; screenshot 12.                                                                                                                                                                                                                                                                                                                                                    |
| W5 holder name                                                        | PASS                            | Screenshot 04. Badge placement was fixed in §3, item 5.                                                                                                                                                                                                                                                                                                                        |
| W6 show lock UX                                                       | PASS                            | Screenshots 05–07. The offline toggle was fixed in §3, item 8.                                                                                                                                                                                                                                                                                                                 |
| W7 meters from the real engine                                        | PASS                            | Walkthrough step 2; real `a2.spec` W7 and `clips.spec`.                                                                                                                                                                                                                                                                                                                        |
| W8 clip launch and thumbnails                                         | PASS, with a visual reservation | Press, keyboard and stop work on the real engine; `clips.spec` passes on both CPU and GPU. Reservation: a track scoped to part of the stage, like neon-garden's Projector on the matrix, draws as a small, faint dot cluster. The thumbnail frames the whole stage, uses one cell per pixel and is dimmed to 55 %. This is legible but weak "light as content" (VD-5). See §5. |
| W9 1-based diagnostics                                                | PASS                            | Real `patching.spec` checks the exact strings. Walkthrough step 15 checks message against UI. The card location was fixed in §3, item 7.                                                                                                                                                                                                                                       |
| W10 wiring overlay automatic, PiP, `buffer_map`, presence, points CSV | PASS                            | Walkthrough steps 16–17 (PiP fixed in §3, items 1 and 2). `BufferMapView.tsx` and the toolbar's "Export points CSV…" have unit tests (`stageViews.test.tsx`); presence avatars appear in screenshots 04, 05 and 13.                                                                                                                                                            |
| W11 B3 columns in characters                                          | PASS                            | The engine fills `char_offset`/`char_len` (`stage_service.rs`) and sends the inner message, so the `at byte` text from lux-stage's `Display` never reaches the user. The Studio uses `char_offset` (`selectionSpan.test.ts`, including an emoji case).                                                                                                                         |
| W12 visual nits                                                       | PASS                            | Select chevrons and labelled fields are visible in screenshots 13 and 14. I found and fixed further nits (§3).                                                                                                                                                                                                                                                                 |
| W13 `perf.spec` through LXB1 over a WebSocket                         | PASS                            | `tests/e2e/perf.spec.ts` streams LXB1 frames from `fixtures/perfStreamServer.ts` through the net worker and decode path; it passes in docker.                                                                                                                                                                                                                                  |
| No brightness or strobe caps                                          | PASS                            | Opacity and intensity faders go to 100 %; neon-garden's 4 Hz strobe clip launched without a limiter.                                                                                                                                                                                                                                                                           |

## 5. Remaining issues (not fixed)

1. **Clip thumbnails of scoped tracks are small and faint** (see W8 in §4.2). Two possible fixes: fit the thumbnail to the bounds of the track's lit pixels, or splat each pixel with a glow sprite in the decode worker. I left this as a design follow-up rather than reworking the decoder during verification.
2. **Mixer overflow is not obvious.** With the PiP column and both side panels at 1440 px, the bus strip (Glow) scrolls out of view and the scroll position has no visible affordance: overlay scrollbars, no edge fade. The master strip stays visible.
3. **Unnamed clients get cryptic default names**, e.g. "Studio 76c0", in the lock banner and history. The name can be set in the connection dialog. A first-run prompt or the OS device name would be friendlier.
4. **Fader heights differ between strips.** A strip with inserts gets a shorter fader than its neighbours (pre-existing layout).
5. **Diagnostics messages show ULIDs** instead of names, e.g. `graph 01JNG… (track 01JNG…) runs on the CPU …` (M1d engine wording).
6. **Under heavy shared load**, the mock e2e can time out on a pointer move (the flaky test in §1).
7. **Engine deviations from `M1c-A2.md` still stand:**
   - 11: `Busy` carries no message.
   - 12: a removed track's tap goes silent.
   - 14: a live value racing a recompile can be dropped.
8. **Unchanged from part A:** no 60 fps evidence on GPU hardware, and no controller add/adopt UI.

## 6. Files changed in this verification

**Studio:**

- `apps/studio/src/views/stage/stage.css.ts`
- `apps/studio/src/views/stage/PreviewPip.tsx`
- `apps/studio/src/views/perform/PerformMode.tsx`
- `apps/studio/src/views/perform/perform.css.ts`
- `apps/studio/src/views/perform/InsertRack.tsx`
- `apps/studio/src/design/widgets/clipSlot.css.ts` (shared design system: positioning only)
- `apps/studio/src/views/output/GuardrailsPanel.tsx`
- `apps/studio/src/views/output/output.css.ts` (additive `cardTarget`)
- `apps/studio/src/views/output/outputViews.test.tsx`
- `apps/studio/src/views/show/useShowLock.ts`
- `apps/studio/src/views/show/ShowMode.tsx`
- `apps/studio/src/views/show/showViews.test.tsx`

**Visual goldens:** the 4 named in §3.

**Engine:**

- `crates/lux-api/src/session.rs` (command origin carries the display name)
- `crates/lux-engine/tests/session_a2.rs` (new test)

**Docs:**

- `docs/dev/screens/m1c-a2/*.png` (16 screenshots)
- this file

No git write commands were run by me. The WIP snapshot commits on the branch come from the harness.
