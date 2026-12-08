# M1c part B3 (WGSL shader editor, Tauri desktop shell): independent verification

Branch `claude/m1c-b3` (worktree `/home/user/luxgraph-b3`), 2026-12-08.
Verified as a new user would meet it, following RUNNING.md from scratch:

- the real `lux-engine studio` serving `apps/studio/dist`, driven from headless Chromium with Playwright;
- pixels confirmed on the stage preview and on the wire with `tools/lux-recv`;
- both the GPU backend (`--gpu require`, lavapipe) and the CPU backend (`--gpu off`);
- the desktop app `lux-studio` under Xvfb (1440x900), driven with xdotool.

Screenshots are in `docs/dev/screens/m1c-b3/`.

## 1. Gates (after the fixes below)

| Gate | Result |
|---|---|
| `pnpm lint` (eslint, max-warnings 0, prettier) | pass |
| `pnpm typecheck` (`tsc -b`) | pass |
| `pnpm test` (vitest) | 102 files, 1670 tests pass. Before the fixes there were 101 files and 1665 tests; 5 tests were added. |
| `pnpm build` | pass (the usual notice about chunks over 500 kB) |
| Mock e2e and visual tests in the pinned container: `pnpm e2e:docker --project=e2e --project=visual tests/e2e/shader-editor.spec.ts` plus `tests/visual/shader-editor.spec.ts` and `tests/visual/desktop.spec.ts` | 5 e2e pass, including the new page-scroll and gutter test. 5 visual tests pass with no golden changes. |
| Root Rust: `cargo fmt --check`; `clippy -p lux-api -p lux-engine --all-targets -D warnings`; `LUX_REQUIRE_GPU=1 cargo test -p lux-api -p lux-engine` | pass; 41 test binaries, 354 tests, 0 failed. These crates were not touched by the fixes. |
| `apps/studio/src-tauri` (its own workspace): `cargo fmt --all --check`; `clippy --workspace --all-targets -D warnings`, with and without `--features smoke` | pass |
| `cargo test --workspace` in `src-tauri`, with and without `--features smoke` | pass: sidecar 51 unit tests and 6 real-engine tests. The app has 16 tests, or 21 with `smoke`. |
| `node scripts/smoke.mjs` (real app under xvfb) | 5 of 5 scenarios pass: spawn, attach, restart, quit-keep, quit-stop |

Every cargo command used `CARGO_TARGET_DIR=/home/user/luxgraph/target`.

## 2. Shader editor walkthrough (real engine, web Studio)

The walkthrough was a Playwright script against `lux-engine studio --project <copy of examples/first-light> --port 0`.

### GPU backend (`--gpu require`)

| Step | Result | Screens |
|---|---|---|
| Palette search "new shader" | Lists Field, Image and Pixel shader templates with their signatures. | 02 |
| Add a Field shader | The node appears with the template source in the inspector editor. Reflected params (Gain, Speed, Colour, Second colour) appear automatically. | 03 |
| Wire it to the output | Works; one undo entry. | 04 |
| Typo after non-ASCII text (`/* Grün 🎨 ünïcödé */ undefined_glow`) | The squiggle sits exactly on `undefined_glow`. Problems lists `21:38 E0701` at the UTF-16 column. There is one gutter marker, and hovering shows E0701. Nothing is sent to the engine while the source is invalid. F8 selects the error. | 05, 06 |
| Fix | Auto-applies after 600 ms. The status is "Applied" and one "Edit shader" history entry is added. Ctrl+Z on the canvas reverts exactly one apply, and redo works. | 07 |
| Arm, then put it on the master stream | The roof becomes green only (`[0, 76500, 0]` summed). | 08 |
| Stage preview | 11268 green pixels, 0 red and 0 blue. | 09 |
| On the wire (`lux-recv`) | Frame sum `[0, 184110, 0]`, green only. | — |
| Param tweak | Gain 4 to 0 makes the output black on the wire. There are no brightness caps (Gain 4 and HDR colours accepted). | — |
| Large editor (⤢) | Full source, same buffer. | 10 |
| Keyboard | Esc Esc leaves the editor and moves focus to Apply. Typing `//! lux.` offers `input`, `node`, `output` and `param` completions. | 11 |
| Save | The project saves, and `shader.status` is `ok`. No page errors. | 12 |

### CPU backend (`--gpu off`)

| Step | Result | Screens |
|---|---|---|
| Templates and inspector | Same as on the GPU. | cpu-02, cpu-03 |
| Banner | "The engine renders on the CPU — shader nodes are GPU-only and render black", with **Retry GPU**. Diagnostics shows E0501 and W0503. | cpu-04 |
| Retry GPU | **Fixed (D5):** before the fix it gave no feedback at all. It now shows the toast "The GPU was not retried: the GPU is disabled for this engine (--gpu off)." | cpu-05 |

## 3. Desktop walkthrough (Xvfb, real app)

The app was built with `cargo build -p lux-studio --features custom-protocol` (see D6). It ran in an isolated HOME and XDG directories, with `LUX_ENGINE_BIN` pointing at this tree's engine.

| Scenario | Result | Screens |
|---|---|---|
| Spawn | The engine starts, the stage is live, and the chip reads "Engine: running". The popover shows the process, project, address, Restart, Restart in safe mode, and Show engine log. | d01, d02 |
| Crash and restart (`kill -9`) | The chip reads "Reconnecting… attempt 1". A new pid starts on a new port and the window reconnects without a reload. | d03, d04 |
| Quit with the show running | With ARM on, Ctrl+Q opens the Studio's quit dialog: "Outputs are armed", Cancel, Stop engine and quit, and Quit Studio keep show running (the default). Pressing Return exits the app with code 0, and the engine keeps running. | d05, d06 |
| Attach | Relaunching attaches to that engine (`Attached { spawned_by_us: false }`). The chip reads "Engine: attached" and the popover says "Connected to an engine that was already running". Ctrl+Q exits at once with code 0, and the attached engine is still running. | d07, d08 |
| Engine that cannot run (an engine stand-in that exits 1) | Restarts after 1, 2 and 4 s, then `Failed { CrashLoop { restarts: 3, window_s: 120 } }`. The screen reads "The engine is not running … crashed 3 times in 120 s", with Start, Start in safe mode, Show engine log and Connect to another engine. | d10 |
| Engine that rejects its arguments (exit 2) | **Fixed (D7):** this now fails immediately instead of crash-looping. | — |

## 4. Defects found and fixed

| # | Defect | Fix | Test |
|---|---|---|---|
| D1 | The editor's line-number gutter was transparent, so horizontally scrolled code drew underneath the numbers (screens 06–09 before the fix). | `editorTheme.ts`: the gutter background is `well.fill`. | e2e: "keeps the page fixed and its gutter opaque…" |
| D2 | After every apply, and after undo, the node card turned red ("Unknown type user.shader:…") and the inspector showed "Unknown type" until the debounced `graph.node_types` refetch arrived. | `graphApi.ts`: `UserTypeMemory` (an LRU of 64 user types) and `withRememberedTypes`, fed by the node-types store and by the apply result in `ShaderEditorPanel`. `useCatalogue` merges them. The change is additive in shared B2 files. | `graphApi.test.ts` (3 tests). The shaderEditor test "never shows the node as an unknown type…" fails without the fix. |
| D3 | With the shader editor mounted, the document became about 1800 px tall, and the whole app scrolled up 105 px (screen 07 before the fix). Cause: `height: 100%` on the theme scope class also applies to CodeMirror's tooltip container in `<body>`. | `editorTheme.ts`: the height moved to `&.cm-editor`. | Same e2e test (scrollHeight equals innerHeight, scrollTop is 0). |
| D4 | Problem messages wrapped into a narrow column. | `shaderEditor.css.ts`: the message spans the full row (two-line layout). | — |
| D5 | Retry GPU gave no feedback when the retry could not start. | `ShaderBuildBanner.tsx`: `retryNote` shows an info toast when the retry started, or a warn toast with the engine's reason when it did not. | `shaderParts.test.ts` "Retry GPU feedback" |
| D6 | RUNNING.md's `cargo run` for the desktop app opened a window that read "Could not connect to localhost: Connection refused". A debug build loads `devUrl` unless `tauri/custom-protocol` is on. | `src-tauri/Cargo.toml`: a `custom-protocol` feature, which `smoke` now implies. RUNNING.md: `cargo run --features custom-protocol`, with an explanation. | smoke 5/5 |
| D7 | An engine exit with code 2 during start (a usage error, for example "the default project dir exists but is not a LuxGraph project") crash-looped 3 times, about 7 s, before failing, even though retrying cannot help. 07 §2.2 sends an exit while spawning to Failed. | `sidecar/src/machine.rs`: `exit::USAGE = 2` fails at once with `ExitedEarly(Some(2))`. The real-engine test is now `an_engine_that_rejects_its_arguments_fails_without_retries` (0 restarts). The doc diagram in M1c-B3.md §4.4 is updated. | unit `special_exit_codes_during_start_fail_without_retries` and the real-engine test |

## 5. Requirement audit

| Requirement | Status | Evidence |
|---|---|---|
| 07 §8.11: CodeMirror 6 editor with WGSL grammar | PASS | Screens 03, 10. The syntax roles visual golden passes. |
| 07 §8.11: lint markers from E0701 at the shader span | PASS | Exact span after non-ASCII text (`21:38`), gutter marker and hover (05, 06). This covers every code, with `len` (an M1c-B3 §8 deviation). |
| 07 §8.11: live recompile on pause-typing (600 ms) | PASS | Auto-apply at 600 ms with one undo entry. Invalid text is never sent (walkthrough). |
| 07 §8.11: old program keeps running until the new one compiles | PASS | While the source was broken the stream stayed on the last good program; `rejected_last_good` is covered by the mock and real specs. |
| 07 §8.11: directive params appear in the inspector automatically | PASS | Gain, Speed, Colour and Second colour; Gain 0 gives black on the wire. |
| Shader output reaches pixels (stage preview and wire) | PASS | 11268 green stage pixels; `lux-recv` `[0,184110,0]`. |
| CPU backend behaviour | PASS (after D5) | Banner, E0501/W0503, Retry GPU feedback (cpu-04, cpu-05). |
| 07 §2.1: Tauri app with native menus | PARTIAL | The File, Edit, View, Engine, Window and Help menus are present. Only Ctrl+Q is a native accelerator, by design (an M1c-B3 §8 deviation). Native menus were checked by hand on Linux only. Updater, CrashReporter, DeepLinks and multi-window are out of scope (deviation). |
| 07 §2.2: SidecarManager spawn | PASS | d01. smoke `spawn`. Real-engine tests. |
| 07 §2.2: attach through the runtime file, never stop an attached engine | PASS | d07, d08. The engine survives quit. smoke `attach`. |
| 07 §2.2: restart with backoff and crash-loop limit | PASS | d03, d04. Backoff 1/2/4 s, then Failed after more than 3 restarts in 120 s (d10 log). |
| 07 §2.2: exit while Spawning goes to Failed | PARTIAL | Codes 0, 2 (D7), 3, 4 and 5 fail at once. Other codes (1, 70, signals) are retried through the crash-loop path: a deliberate deviation so that transient start failures recover. |
| 07 §2.2: quit with the show running (keep or stop) | PASS | d06 shows the dialog. Keep: the app exits 0 and the engine runs. Stop: smoke `quit-stop`. |
| 07 §2.2: module at `src/sidecar.rs` | PARTIAL (deviation) | It lives in its own crate `src-tauri/sidecar/`, which is testable without Tauri. |
| M1-plan 07-4: Tauri shell, SidecarManager, runtime file, quit with the show running; web build served by the engine | PASS | All of the above. The web build is served by `lux-engine studio` (section 2). |
| M1-plan S6: Tauri app, live engine connection, project save/load UI | PASS (Linux) | Live connection in d01–d08. Save in screen 12. The desktop app opens a project given as an argument (`cargo run --features custom-protocol -- <dir>`). Only Linux was exercised here; macOS and Windows rely on the CI `desktop` job and were not observed in this run. |
| §3 exit: "Tauri app spawns or attaches to the engine via the runtime file and survives an engine restart" | PASS | Spawn (d01), attach (d07), kill -9 with reconnect (d03, d04), smoke 5/5, real-engine sidecar tests 6/6. |
| 07 §7.9 item 1: no raw colours outside tokens | PASS | Lint green. The D1 fix uses `vars.color.well.fill`. |
| 07 §7.9 item 2: elevation levels distinguishable | PASS | Canvas, panel, floating dialog and popover are distinct in d06, d08 and 10. |
| 07 §7.9 item 6: WCAG AA text and no colour-only state | PASS | The editor's contrast golden passes. Errors carry a code, a glyph and text, not only red. |
| 07 §7.9 item 5: 60 fps | PARTIAL | Not measurable here. Software GL (lavapipe/llvmpipe) triggers the automatic Low FX switch (toast in d06 and cpu-05). |
| 07 §7.9 items 3, 4, 7, 8, 9 | PASS (unchanged) | No B3 change touches them. The existing design and visual goldens are green. |
| WebDriver (`tauri-driver`) desktop suite | FAIL (deviation) | Not added. In-app smoke scenarios replace it (M1c-B3 §8). |
| No brightness or strobe caps | PASS | Gain up to 4 and HDR colours pass through to the wire unchanged. |

## 6. Remaining issues (not fixed)

- The inspector editor is narrow (about 260 px). Code scrolls horizontally to the cursor, so the line starts are hidden after an edit near the line end (07). The ⤢ large editor and the resizable right panel are the workarounds. TouchDesigner and Shadertoy users will expect a wider default or a docked editor.
- Params sit below the editor and problems, and need a scroll in the inspector.
- The StatusBanner title wraps narrowly when the banner has an action button (cpu-04, cpu-05).
- Under software GL, the automatic "Switched to low effects" toast overlaps the engine chip popover at the bottom right.
- The native GTK menu bar uses the system theme, which has low contrast against the dark Studio (d01–d10).
- The single-instance plugin logs a warning when D-Bus is unavailable (Xvfb without a session bus). Single-instance itself was not verified here.
- Killing `lux-studio` with SIGTERM leaves an engine it spawned running. This is by design (the engine is detached so the show survives), but it surprises in scripts.
- macOS and Windows desktop builds and bundling (`tauri build`) were not run in this verification.
- The templates' default colours use W=1 in RGBW, which on RGBW fixtures adds white to the "colour". That is a product decision to confirm.

## 7. Screenshots

`docs/dev/screens/m1c-b3/`:

- GPU walkthrough: 01-graph-before, 02-palette-shader-templates, 03-field-template-in-inspector, 04-template-wired-to-output, 05-error-squiggle-problems, 06-error-hover, 07-fixed-applied, 08-armed, 09-stage-preview-green, 10-large-editor, 11-directive-completions, 12-saved.
- CPU walkthrough: cpu-02-palette-shader-templates, cpu-03-field-template-in-inspector, cpu-04-cpu-backend-banner, cpu-05-after-retry-gpu.
- Desktop: d01-spawned-running, d02-engine-chip-popover, d03-restarting, d04-restarted-reconnected, d05-armed, d06-quit-dialog, d07-attached, d08-attached-popover, d10-engine-failed. There is no d09: the attached app quits without a dialog, so the frame was empty.
