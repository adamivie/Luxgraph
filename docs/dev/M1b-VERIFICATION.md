# M1b (Studio web foundations): independent verification

This is an independent review of M1 wave B in `apps/studio` on branch `claude/m1b-studio-web`. The reviewer did not write the code under review. The fixes listed below were made during the review. No git write commands were run.

Specs checked against: 07 §2–§7, §27, M1 "Foundations" + wave-B items; 01 §10–§12 (and `lux-api` in the M1a checkout, which 01 §10.2 makes the schema source of truth); ERRATA-review-1.

## Gates (after fixes)

| Gate | Result |
|---|---|
| `pnpm install --frozen-lockfile` | lockfile up to date |
| `pnpm -C apps/studio lint` (ESLint `--max-warnings 0` incl. `no-raw-color`/`no-raw-shadow`, then `prettier --check`) | clean |
| `pnpm -C apps/studio typecheck` (`tsc -b`) | clean |
| `pnpm -C apps/studio test` (vitest) | 46 files, 1034 passed, 2 skipped (the skipped tests wait for Rust LXB1 fixtures) |
| `pnpm -C apps/studio e2e` (`PW_CHROMIUM_PATH=/opt/pw-browsers/chromium`) | 17 passed: 9 functional (including a real net worker over a real WebSocket to the MockEngine bridge) and 8 visual goldens |
| Production build (`vite build`) | ok; `net.worker` and `decode.worker` chunks emitted |

Suppression scan: no `TODO`/`FIXME`/`@ts-ignore`/`@ts-expect-error`/`any` in `src`, `tests` or `eslint-rules`. There are two `eslint-disable-next-line`, both justified inline: `no-dynamic-delete` in `state/patch.ts`, where the JSON-Patch `remove` is the operation itself, and `no-empty-pattern` for the Playwright fixture signature. No placeholder logic: Stage, Content, Arrange and Show are honest "arrives in M1c/M1e/M2" empty states and are not faked UIs.

## Screenshots

Production build, Chromium, 1440×900 at DPR 1, full effects. They are in `docs/dev/screens/m1b/`:

1. `01-design-tokens.png`: `/design` header, toolbar and the colour-token grid (VD-1).
2. `02-design-controls.png`: clip pads in every state, knobs, faders, buttons/safety, value fields, meters.
3. `03-perform-mixer.png`: shell connected to the mock engine, Perform mixer.
4. `04-output-controllers.png`: Output mode controllers table with health chips, plus the History dock.
5. `05-reconnecting-banner.png`: engine dropped; reconnect banner, workspace kept on screen.

### Visual comparison with the approved prototypes (`docs/design/prototype`)

The prototypes were rendered statically (template bindings stripped) and compared with the screenshots above.

- **/design page: PASS.** It reads like `Controls`/`Main`: black glass with gradient edges, grain and vignette, coloured bloom backdrop, brushed-metal knobs with glowing arcs, cap-bar fader caps, pads with full-height glowing colour bars, armed BLACKOUT ring.
- **Shell: FAIL before the fixes, PASS after.**
  - *No ambient light.* The shell sat on flat `base.0` with no ambient light, vignette or grain. The glass had nothing to refract, so the panels read as flat grey. That is not the prototypes' "black glass". **Fixed:** the shell now has a token-built stage-ambience backdrop (cyan/violet content colours as in the `Perform` board), the shared `vignette` and the shared `grain`.
  - *Mixer layout.* Faders had a fixed 180 px throw centred in ~700 px strips, leaving large dead bands. The knob used the compact size. The master strip repeated its value. **Fixed:** the fader throw now fills its slot (ResizeObserver, clamped to 120–520 px), knobs use the default size, and the duplicate value is gone.
  - *Chips not full height.* Track colour chips were 10–12 px dots; the prototypes (and the user's brief) use full-height glowing chips. **Fixed:** mixer strips carry a full-height glowing colour bar (glow = live opacity, 0 when muted), and Browser rows use the `bar` chip shape.
- **Toast: FAIL, fixed.** Clicking a toast action such as "Keep full effects" ran the action but left the toast on screen. `ToastView` now dismisses after running the action, and a unit test was added.
- **Remaining visual notes (not fixed, minor).**
  - Panel fill is slightly lighter than the prototype (`glass.fill` α 0.66 vs 0.62). The design owner chose this deliberately for AA contrast and documented it.
  - The beat readout shows "—" while stopped.
  - The master fader's baseline is ~20 px off the track faders' baseline.
  - Auto low-FX switches on in headless SwiftShader Chromium within seconds. That is correct per §7.6 (p95 > 20 ms), but screenshots must opt out (prefs `fxMode`, or the toast action).

## Audit: 07 M1 Foundations

| Item | Status | Evidence |
|---|---|---|
| Scaffold: Vite + React + TS strict, ESLint incl. `no-raw-color`/`no-raw-shadow`, vitest, Playwright, in workspace CI | PARTIAL | All gates green locally on Linux. A `studio` job (ubuntu/macOS/Windows) is in `.github/workflows/ci.yml`, but it has never run; the exit criterion "CI green on Linux/macOS/Windows" is unverified. |
| `tokens.ts` + `recipes.css.ts` + vanilla-extract vars + `/design` with GlassPanel, GlassPopover, raised card, ClipSlot/Pad, Knob, Fader, Button/Toggle, ColorChip/GlowChip, Meter, ValueField in all states | PASS | `src/design/**`. The `/design` page shows every widget × {idle, hover, pressed, active, disabled, focus} (screenshot 02). |
| VD-1, VD-2, VD-3, VD-8, VD-10 goldens committed and green; contrast test on `base.*` + glass fills | PASS | 17 PNGs in `tests/visual/__screenshots__`; `design/contrast.test.ts` covers every text token over every surface including bloom. |
| `preview/lxb1.ts` parser + reassembler + **wasm `lz4_flex`** + delta XOR, **against Rust-generated fixtures** | PARTIAL | Parser, reassembler, delta and LZ4 are done and tested. LZ4 is pure TypeScript, not wasm (no wasm toolchain offline), cross-checked against `lz4_flex` 0.14.2 vectors. Rust-generated LXB1 fixtures do not exist yet; 2 consumer tests skip until M1a ships them. |
| No heap growth over 10k frames | PASS | `tests/node/lxb1-heap.test.ts` (< 512 KB over 10k delta frames). |

## Audit: wave-B "Then" items in scope

| Item | Status | Evidence |
|---|---|---|
| EngineClient: net worker, handshake/resume, subscriptions, RPC, error mapping | PASS | `src/net/**`; `EngineClient.test.ts` (18 tests against MockEngine through the real net core). e2e runs the real `net.worker` over a real WebSocket. |
| Pairing screen (web) | PARTIAL | UI plus `POST /api/v1/pair` client per 01 §15.3. M1a has not implemented `/api/v1/pair` yet (M2 there), and there is no pairing e2e test. |
| State sync: mirror + RFC 6902, pending overlay, ghosts, gestures, LiveBus, EngineClock | PASS | `src/state/**`; patch property test (fast-check); gestures, live, sync and doc tests. The LiveBus uses the 07 §5.6 per-message fallback instead of the SAB ring (documented). |
| Web build served by engine | PARTIAL | Same-origin `/api/v1/health` probe and auto-connect exist. Not tested against the real engine; the engine must send COOP/COEP. |
| Shell layout, modes, docking, palette, command registry, shortcuts, history, diagnostics, banners/toasts/status chips, project dialogs, undo/redo | PASS | `src/shell/**`, 46 test files overall. e2e covers connect, mode switch, fader live.set → commit → palette undo, and the reconnect banner with backoff. |
| Perform (basic) | PARTIAL | Strips with opacity, intensity, mute, solo and blend, plus master. Inserts, sends, groups, meters and clip slots (05 M1) are not built. |
| Output (basic) | PARTIAL | Controllers list with health and enable. Port strips, drag-to-patch, port inspector and identify (R10) are not built. |
| Stage / Content modes | Deferred | Node editor and stage editor are wave C. Honest empty states. |
| Low-FX auto mode | PASS | `startAutoLowFx` wired in `app/main.tsx`, with a toast and a "Keep full effects" pref. |
| Tauri shell, node/stage editor, 3D preview | Out of scope | Wave C. |

## Audit: §7.9 design acceptance checklist

| # | Item | Status | Evidence |
|---|---|---|---|
| 1 | No raw colours/shadows/filters outside tokens/recipes | PASS | ESLint clean; the rules have RuleTester tests and a config-placement test. The new shell backdrop uses `vars` only. |
| 2 | ≥ 3 elevation levels distinguishable | PASS | VD-2 golden plus luminance metrics. |
| 3 | Physical controls: hover/press/disabled/focus; press sinks | PASS | VD-3 golden plus computed-transform asserts. |
| 4 | Glows driven by engine data; freeze test | PASS (design page) / PARTIAL (shell) | VD-4 freezes the synthetic engine and asserts zero DOM writes. Shell chips use the document opacity, not LiveBus `values`. |
| 5 | 60 fps on reference laptops | NOT VERIFIED | No perf scenario (§23.2) was run; headless SwiftShader triggers auto low-FX. |
| 6 | WCAG AA; state not by colour alone | PASS | VD-10 axe clean; glyph DOM check; contrast tests. |
| 7 | Reduced motion | PASS | VD-8. |
| 8 | Previews render with bloom | FAIL (deferred) | VD-5 / §7.10 need the viewport and thumbnail compositor (wave C). |
| 9 | Low-FX matches normal within tolerance | PASS | VD-6. |

## Audit: VD-1…VD-10

| VD | Status | Note |
|---|---|---|
| VD-1 tokens | PASS | Golden plus DOM label = `tokens.ts` value. |
| VD-2 elevation | PASS | Golden plus metrics. |
| VD-3 state matrix | PASS | |
| VD-4 data-driven glow | PASS | Synthetic engine; real LiveBus wiring is shell/wave C. |
| VD-5 bloom previews | FAIL (deferred) | No stage preview or thumbnails yet. |
| VD-6 low-FX | PASS | |
| VD-7 glass over viewport | PASS | Main-thread canvas copy (σ 4.5 px, documented); the worker copy is wave C. |
| VD-8 motion | PASS | |
| VD-9 per-mode screenshots | FAIL (not done) | There are no per-mode goldens with the canonical mock projects (§27.4). Modes now exist, so this is fixable next; the screenshots in this document are a manual substitute. |
| VD-10 contrast/CVD | PASS | |

## Protocol conformance: client vs 01 §10–§12 and `lux-api`

01 §10.2 makes the Rust types in `lux-api` the schema source of truth. Where 01's prose (no serde rename) and `lux-api` (snake_case) disagree, the client now follows `lux-api`, which is what the engine will actually parse.

| # | Message / field | Client before | Spec 01 | `lux-api` (M1a) | Action |
|---|---|---|---|---|---|
| 1 | `gesture.begin`/`gesture.end` `gesture` id | 26-char ULID **string** | "client-chosen id" (type unstated) | `u64` | **Fixed.** `GestureId = number`: a random 52-bit page seed plus a counter, always a safe integer. MockEngine and the M1a emulation now reject non-u64 ids, as serde does. Before this fix, every fader drag would have failed with `InvalidParams` on the real engine. |
| 2 | `gesture.preempted.gesture` | string guard | — | `u64` | **Fixed** (guard requires a number). |
| 3 | `Command` tag for property writes | type said `'Set'`; shell sent `'set'`; MockEngine accepted only `'Set'` | `Set` (no rename) | `set` (`rename_all = "snake_case"`) | **Fixed.** The type, MockEngine and tests now use `set`; the client is consistent end to end. |
| 4 | `GroupRef` | `{Gesture: string}` / `{Txn: string}` | `Gesture(GestureId)` | `{gesture: u64}` / `{txn: u64}` | **Fixed** (type; not sent by M1 code paths). |
| 5 | `ClientKind` CoPilot | `co-pilot` | kebab-case → `co-pilot` | `copilot` (explicit rename) | **Fixed** to `copilot`. **Spec/engine divergence**, reported to M1a/spec owners. |
| 6 | `live.state` overrides | read `overrides: string[]` (paths) | "live overrides list" | `live_slots: u32[]` plus `epoch` | **Fixed.** `LiveBus.setLiveSlots(epoch, slots)` ignores messages from a different epoch; unit test added. |
| 7 | `hello` params/result | `protocol`, `client{name,version,kind}`, `auth{token}\|{pairing_code}`, `resume{session,last_seq,doc_rev}`, `features` | same | same (`limits.max_streams` extra) | OK |
| 8 | Error object `data` tag / codes | tag `code`; -32001…-32029 | §21 | `#[serde(tag="code")]`, same codes, `retry_after_ms`, `supported` | OK |
| 9 | `stream.open` / `stream.update {stream_id, force_keyframe}` / `stream.close` | matches | §10.8 | matches | OK |
| 10 | LXB1 header (32 B LE, flags bit0–4, chunking) | matches | §10.8 | — | OK (fixtures from Rust pending) |
| 11 | `cmd.apply` envelope `{seq, commands, label, undo, group, base_rev, dry_run}`, `ApplyResult` | matches | §6.3 | matches | OK |
| 12 | `POST /api/v1/pair {code, device_name}` | implemented | §11/§15.3 | not implemented yet (M2 in M1a) | Open on the M1a side. |
| 13 | `sub.add` topics | `doc.patch`, `doc.reset`, `history.changed`, `diag`, `ctl.slots`, `live.state`, `devices` | §10.4 | all in `Topic` | OK. The `devices` payload schema is still undefined in M1a (tolerant parse). |
| 14 | Doc paths for mixer | shell writes `/mixer/tracks/<id>/mixer/<p>`, live params `/tracks/<id>/mixer/<p>` | — | M1a layout | OK in the shell. The base MockEngine still models doc path = param path; the M1a emulation (`tests/unit/support/m1aEngine.ts`) covers the real layout. |

## Changes made during verification

- `src/shell/shell.css.ts`, `src/shell/StudioShell.tsx`: stage-ambience backdrop plus vignette plus grain behind the docked glass.
- `src/shell/modes/PerformMode.tsx`, `src/shell/modes/modes.css.ts`: faders fill strip height; full-height glowing track chip bars; default knob size; duplicate master value removed.
- `src/shell/panels/BrowserPanel.tsx`: full-height bar chips on track rows.
- `src/design/widgets/Toast.tsx` (+ test): an action dismisses its toast.
- `src/net/protocol.ts`: `GestureId`/`TxnId`, `set` command tag, snake_case `GroupRef`, `copilot`, numeric `gesture.preempted` guard.
- `src/state/gestures.ts`, `src/state/liveBus.ts`, `src/state/sync.ts` (+ tests): numeric gesture ids; `live_slots` handling.
- `tests/mock-engine/MockEngine.ts`, `tests/unit/support/m1aEngine.ts`: `set` command and strict u64 gesture ids.

## Open items (honest)

1. CI on macOS and Windows has never run.
2. VD-5 and VD-9 are missing; the §7.9 #5 perf check was not run.
3. LZ4 is TypeScript rather than wasm, and the Rust LXB1 fixtures are not available yet.
4. Perform and Output lack the remaining 05/R10 M1 features (inserts, sends, meters, clip slots; port strips, patching, identify).
5. Shell glows use document values rather than LiveBus data; there is no stale marking on device health chips.
6. Spec 01 vs `lux-api` naming divergences (rows 3–5): the spec text should be updated to `rename_all = "snake_case"` and `copilot` so both sides stay aligned.
7. `/api/v1/pair` is missing on the engine side.
