# M1 integration (engine + Studio as one app): independent verification

This is an independent review of branch `claude/m1-integration`, checking that LuxGraph is now a
working app. One command starts the engine, which serves the Studio on its own origin; the page
connects by itself; the real project is shown; faders move the LEDs; undo, redo, save, reopen and
an engine restart all work. The reviewer did not write the code under review. The fixes listed
below were made during the review. No git write commands were run.

Specs checked against: 07 §2 (process model), §4 (state sync), §27; 01 §10–§12 and §15.3
(pairing, lockout); 05 §4.2 (solo); M1-plan §3.2 (M1b exit criteria); ERRATA-review-1.

## Verdict

**The app works.** A new user who follows the README and `RUNNING.md` §0 gets the following.
`pnpm app` builds the Studio, runs `lux-engine studio` and prints
`Open: http://127.0.0.1:7700/`. The page opens cross-origin isolated and connects by itself
as admin, with no token copied. It shows the seeded First Light project. Moving the faders
changes what `lux-recv` receives over sACN, Art-Net and DDP. Undo, redo, save, reopen, new
project and engine restart all work. The independent Playwright drive passed 34 of 34
checks; one of them is a weak check for solo, see below.

There is one functional gap and it belongs to another wave. **Solo has no effect on the
output.** The Studio stores `solo` in the document, but the mixer runtime that applies it
(05 §4.2, M1-plan item 05-8) is M1d work, which is being built in parallel. Every other
mixer control reaches the wire.

The review found five defects that tests had not caught, and fixed all of them: one
security issue (local DoS through the lockout), one state-sync bug (stale undo state after an
engine restart), and three visual defects in the real project. A flaky visual test was also
made robust. The details are under "Fixes made during the review".

## Gates (after fixes)

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo test --workspace` | 642 passed, 0 failed, 1 ignored (641 before the review, plus 1 new) |
| `cargo test --release -p lux-engine --test zero_alloc` | 5 passed |
| `pnpm lint` (ESLint `--max-warnings 0`, including `no-raw-color`/`no-raw-shadow`, then Prettier) | clean |
| `pnpm typecheck` | clean |
| `pnpm test` | 49 files, 1059 passed (1056 before the review, plus 3 new) |
| `pnpm build` | ok |
| `pnpm e2e`, functional project (`--project=e2e`) | 9 passed |
| `pnpm e2e:docker` (pinned image, `e2e` + `visual`) | 17 passed, run under load after the VD-4 fix; goldens unchanged |
| `pnpm e2e:real` (real engine + `lux-recv`, debug binaries of this tree) | 11 passed |

The shared `target/` directory is rebuilt from other agents' trees from time to time. Every
real-engine run therefore used private copies of binaries built from this tree, passed in with
`LUX_ENGINE_BIN` and `LUX_RECV_BIN`.

## How-to-run proof (new user, clean shell)

These steps follow README "Run the app" and `RUNNING.md` §0 exactly. Every per-user directory
was fresh (`XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` and
`XDG_RUNTIME_DIR` set to empty folders):

```sh
pnpm install
pnpm app --port 7700     # = pnpm -C apps/studio build && cargo run --release -p lux-engine -- studio --open --port 7700
```

What the engine printed (trimmed):

```
created the default project from the First Light example project=…/data/luxgraph/projects/first-light
serving the Studio web app studio=directory /home/user/luxgraph/apps/studio/dist origin=Checkout
LuxGraph Studio is running.
  Open:    http://127.0.0.1:7700/
  Project: …/data/luxgraph/projects/first-light
  Stop:    Ctrl+C
WARN could not open a browser; open the URL yourself error=No such file or directory (os error 2)
```

The warning is correct: this container has no `xdg-open`, so the engine says so and keeps
running. SIGINT stopped it cleanly (`stopped frames=1063 late=0 … rt_violations=0`).

Next, a scripted user drove the app with the Playwright library in Chromium (1440×900,
`deviceScaleFactor` 1, full effects). It started the release engine with the same command
(`lux-engine studio --port 7700`, from the checkout, so the build is discovered from the
current directory), ran `lux-recv --png` on the layout exported by
`lux-engine validate --export-layout`, and summed the RGB bytes of every received frame. All
34 checks passed on a fresh profile:

| Step | Observed |
|---|---|
| Connect | Auto-connect with a local session (`local browser session started device=local: Chrome on Linux`). `crossOriginIsolated === true`. No pairing screen. Local and session storage are empty (`{}`). |
| Perform | 2 real tracks (Rainbow chase, Matrix sparkle) and Master. |
| Disarmed | 0 frames on the wire. |
| Arm (top bar) | `lux-recv` receives lit frames (sum ≈ 225 000), about 25 frames/s in the PNG writer, animated. |
| Master fader drag to 51 % | Wire sum 222 051 → 113 297 (≈ 51 %). |
| Master fader drag to 0 | Wire sum 0 (black on sACN, Art-Net and DDP). History holds 2 entries, one per drag. |
| Ctrl+Z / Ctrl+Shift+Z / Ctrl+Z ×2 | Wire 113 483 (half) → 0 → 217 512 (full). |
| Mute Rainbow chase | Wire 225 152 → 55 045 (only the sparkle remains). |
| Solo Matrix sparkle | Button pressed and stored in the document, but the wire is unchanged (225 152 → 222 796, animation noise). **Gap: solo runtime is M1d.** |
| Blend Rainbow chase Add → Multiply | Document and strip updated; wire changed. |
| Matrix sparkle opacity → 0 | Wire 229 332 → 204 023. |
| Ctrl+S | `performance/mixer.json` written (`master.intensity: 0.94`); dirty marker cleared; toast "Project saved (10 files written)". |
| Output mode | 3 controllers, sACN, Art-Net and DDP, each `Sending 41 fps`; "3 configured · 3 sending". |
| Page reload | Saved master value shown. |
| SIGTERM engine | Exit 0; reconnect banner within 1 s. |
| Relaunch | Reconnects by itself; the saved state is back; outputs come back **disarmed** (safe default); History is empty with Undo disabled (fixed in this review, see 2 below). |
| New project (palette) | "Driver Show" created on disk and opened. |
| Open project → Recent | Both projects listed; double-click reopens First Light with its saved state. |
| Hygiene | No console or page errors. No request URL contains a token or pairing code. The engine log holds no token-like string. |

`pnpm e2e:real` (11 tests) covers the same flows as a maintained suite, plus a second tab,
crash recovery from the autosave journal and the Vite dev proxy.

## Security review

Probed live against a running `lux-engine studio` with `curl`. The code was also read:
`lux-api` `rest.rs`, `auth.rs`, `server.rs`, `studio.rs` and `pairing.rs`.

| Attack | Result |
|---|---|
| CSRF: `POST /api/v1/pair/local` with `Origin: https://evil.example` | 403 `origin not allowed` |
| CSRF as a "simple" request (`text/plain`) | 415, and the Origin check still applies |
| CORS preflight from evil.example | 405; no `Access-Control-Allow-Origin` on any response |
| A page on another loopback port (`Origin: http://127.0.0.1:8080`) | 403 (`the page is not served by this engine`) |
| `Origin: null` | 403 |
| DNS rebinding: `Host: evil.example:7711`, `127.0.0.1.nip.io`, `localhost.evil.com` (with matching Origin) | 403 `host not allowed`. Static files and `/metrics` are also refused. |
| Cross-site fetch with the right Origin but `Sec-Fetch-Site: cross-site` | 403 |
| No Origin (a non-browser client) | 403. A local session needs a browser page. |
| `https://` origin on the engine's port | was 200 (harmless: no other server can own the port), **now 403** (fix 3) |
| WebSocket upgrade from evil.example (cross-site WebSocket hijacking) | 403 before `session.hello` |
| Static traversal: `/../`, `%2e%2e`, `%2f`, `%5c`, `%00`, `%c0%ae` overlong, `C:/`, `/.env`, `.map`, symlink escape (unit test) | 404. `%252e%252e` decodes once to a literal name and falls back to the SPA. `//etc/passwd` also falls back to the SPA, so `index.html` is served and nothing is read outside the build. |
| Headers | COOP `same-origin`, COEP `require-corp`, CORP, `nosniff`, `no-referrer`; on HTML also a CSP (`default-src 'self'`, `frame-ancestors 'none'`, `base-uri 'none'`) and `X-Frame-Options: DENY` |
| Pairing-code brute force | After 10 failures, 429 for 10 minutes |
| Tokens in URLs or logs | None. Token replies are `Cache-Control: no-store`; the session token is in memory only; the launch code travels in the URL fragment. Logs carry the peer IP, the refusal reason and the device name only. |
| **Lockout used as a local DoS** | **Found and fixed (fix 1).** 10 bad codes from any local process locked every loopback client out, including the owner's `lux-engine pair` CLI (`session.hello failed: rate limited, retry after 573188 ms`). The Studio's reconnects would have been refused the same way. |

The local session is granted only when all of these hold: the TCP peer is loopback, the
`Host` header is loopback, `Origin` is exactly `http://<Host>`, `Sec-Fetch-Site` (if sent) is
`same-origin`, and `/proc/net/tcp` shows the socket belongs to the engine's own OS user. A
remote website cannot satisfy this, with or without DNS rebinding. Another OS user on the
same machine cannot satisfy it either. A process of the same OS user can, but it can already
read the owner token from the runtime file. The engine's design accepts this boundary.

## Fixes made during the review

1. **Security: the brute-force lockout locked out valid tokens** (`crates/lux-api/src/session.rs`).
   - Cause: `session.hello` checked the per-IP lockout before it checked the credential.
   - Fix: a valid token is now accepted even while the address is locked out. Tokens are
     256-bit random secrets, so the lockout adds nothing against guessing them; it exists to
     protect the 6-digit codes (01 §15.3). Codes and unknown tokens from a locked address are
     still refused with `RateLimited`.
   - Test: `pairing_codes_issue_persistent_device_tokens` (`tests/studio_pairing.rs`) now
     checks that during a lockout the owner token still connects and a wrong token gets
     `RateLimited`.
   - Docs: `RUNNING.md` §8.
2. **State sync: stale Undo after an engine restart** (`crates/lux-engine/src/service/control.rs`).
   - Symptom: after a clean restart the Studio still showed "Last: Set intensity" and an
     enabled Undo, over an empty history.
   - Cause: the hub replays the latest `history.changed` to new subscribers, but a fresh
     engine had never published one.
   - Fix: the control service publishes its boot history state as soon as it is created.
   - Tests: the unit test `a_new_service_publishes_its_history_state`, and a check added to
     the real-engine test `restart.spec.ts` "a clean restart". The new check fails against
     the old binary (`Expected "true", Received ""`) and passes now.
   - Also: the History panel's Undo and Redo buttons are now disabled while disconnected
     (`HistoryPanel.tsx`; new test in `StudioShell.test.tsx`).
3. **Security hardening: local sessions require exactly `http://<Host>`** (`rest.rs`).
   - The code used to accept any scheme, while the docs said `http://` only.
   - Test added to `local_sessions_need_the_engine_page_on_this_machine`.
4. **Visual: mixer strips overflowed with real track names.**
   - Symptom: "Rainbow chase intensity" and "Matrix sparkle opacity" are wider than the
     118 px strip. They widened its grid column, so the M/S buttons and the blend button
     stuck out of the card into the next strip.
   - Fix (`modes.css.ts`, `fader.css.ts`): the strip grid has one `minmax(0, 1fr)` column,
     and fader labels truncate with an ellipsis.
   - Fix (`Fader.tsx`, `Knob.tsx`): a new optional `caption` prop sets a short visible text,
     while `label` stays the accessible name. Strips now show "Intensity" and "Opacity"
     under the track name; screen readers still hear "Rainbow chase opacity".
   - Tests: `widgets.test.tsx`.
   - Goldens are unchanged, because `/design` does not pass a caption.
5. **Visual: long paths widened the Open dialog's Recent list**, which was clipped mid-path
   without an ellipsis.
   - Fix (`ui.css.ts`): `field` and `list` use a `minmax(0, 1fr)` column; the project name
     keeps its width (`leading`) and the path gets the ellipsis.
6. **Flaky test: the VD-4 golden.**
   - Symptom: "no glow writes while frozen" counted 4 mutations under CPU load. The six
     PageUp presses were still landing when the 600 ms window started.
   - Fix: the test first waits for a 200 ms quiet window. A writer that keeps running while
     frozen never gets a quiet window, so this hides no bug.
7. **Robustness: `--open` left a zombie process.** `open_browser` dropped the launcher's
   `Child` without waiting for it. A named thread now reaps it (`lux-engine/src/studio.rs`).
8. **Cleanup: the superseded real-engine smoke test was deleted.** It had been excluded with
   `testIgnore`. Deleted `tests/e2e/real-engine.spec.ts` and
   `tests/e2e/fixtures/realEngine.ts`, removed the `testIgnore`, and updated `M1b-frontend.md`
   and the Studio README to point at `tests/real`.

## Visual review (against `docs/design/prototype` and the M1b goldens)

The screenshots are of the real app on the real project, at 1440×900, DPR 1, full effects.
They are in `docs/dev/screens/integration/`:

1. `01-perform-first-light.png`: First Light in Perform mode right after auto-connect.
   Full-height glowing track chips, brushed knobs with coloured arcs, glowing fader fills,
   and the Browser listing the real tracks, controllers (sACN, Art-Net, DDP) and graphs.
2. `02-perform-edited-history.png`: armed (pulsing Armed chip, lit ARM), Matrix sparkle at
   0 % (its chip glow off), master at 94 %, Inspector on the selected track, and the History
   dock with the engine's entries.
3. `03-perform-blend-menu.png`: the blend popover on glass (Normal, Add, Multiply, Screen, Max).
4. `04-output-sending.png`: Output mode with the 3 real controllers, protocol and endpoint
   chips, `Sending 41 fps` health chips, and the "Project saved" toast.
5. `05-engine-restart-reconnecting.png`: the engine stopped. The reconnect banner shows, the
   status chips go stale (Render "–"), and the workspace stays on screen.
6. `06-open-project-recent.png`: the Open dialog with Recent projects and truncated paths
   (fix 5).

The verdict is **PASS** after fixes 4 and 5. The shell keeps the black glass of the approved
design: gradient edges, grain and vignette over the ambient backdrop, raised strip cards with
depth, glowing chips and armed safety buttons. Remaining visual notes, none of them blocking:

- The master fader's travel is longer and its baseline about 8 px lower than the track
  faders'. This was already noted in M1b.
- Headless SwiftShader Chromium triggers the automatic low-FX switch (07 §7.5) after a few
  seconds. This is correct, but screenshots must choose full effects first. Choosing an FX
  mode in the palette does not stop the automatic monitor while the page stays open; it
  stops after a reload, because the saved choice is read at startup.
- While the engine is unreachable, the safety chip keeps the last known "Armed". That is
  the conservative choice, but it is not marked as stale the way the Render chip is.

## Audit: M1b exit criteria (M1-plan §3.2)

| Criterion | Status | Evidence |
|---|---|---|
| CI green for `apps/studio` on three OSes | PARTIAL | The `studio (ubuntu/macos/windows)` matrix and `studio-real` jobs are in `.github/workflows/ci.yml`. Every step is green locally on Linux; the jobs have not yet run on GitHub. |
| `/design` page with every listed widget in all states | PASS | VD-3 goldens (`vd3-*.png`) in the pinned image. |
| VD-1, VD-2, VD-3, VD-8, VD-10 goldens committed and green | PASS | `tests/visual/__screenshots__` (17 PNGs). Docker run: e2e + visual green. VD-4 was flaky under load and is fixed (fix 6). |
| Contrast test for text tokens on `base.*` and glass fills | PASS | `src/design/contrast.test.ts` |
| LXB1 decoder passes the Rust fixtures (raw, lz4, delta, chunked) with no heap growth over 10 k frames | PASS | `tests/node/lxb1-fixtures.test.ts` reads all of `fixtures/lxb1` (raw rgb8/rgb565, lz4 rgbw8/rgb16f, delta+lz4 plain and chunked, values); `tests/node/lxb1-heap.test.ts` decodes 10 000 frames. The real suite also decodes the engine's live stream. |
| Tauri app spawns or attaches to the engine via the runtime file and survives an engine restart | PASS (M1c-B3) | `apps/studio/src-tauri` (docs/dev/M1c-B3.md §4). The sidecar crate's real-engine tests (`sidecar/tests/real_engine.rs`) spawn `lux-engine studio --sidecar`, attach through the runtime file, open an owner-token WebSocket session (origins `tauri://localhost` and `http://tauri.localhost` accepted, others refused), kill the engine and see it restarted with a new pid and token, stop on `sys.shutdown`, attach to an independently started engine without ever restarting it, ignore a stale runtime file, stop after a crash loop and on a locked project. The headless launch checks (`scripts/smoke.mjs`, xvfb) run the real app in five scenarios: spawn (the webview connects with the owner token and loads the document; quitting stops the engine), attach (an engine started first is attached as not-ours and survives the app), restart (the engine is SIGKILLed; the shell restarts it and the window reconnects to the new process), and quit with the outputs armed through the Studio's quit dialog, keeping (engine survives) or stopping (engine gone) the engine. The Studio side follows restarts through a per-attempt owner-token store (unit-tested against the mock engine). CI: `desktop` job on Linux, macOS and Windows. |
| A project can be created, edited through commands, undone/redone, saved and reopened from the UI | PASS | Independent drive (New project, faders/mute/blend, Ctrl+Z/Ctrl+Shift+Z, Ctrl+S, Open → Recent); `app.spec.ts`; `ProjectDialogs.test.tsx`. |
| Patch gaps trigger a snapshot resync | PASS | `src/state/sync.test.ts` "detects a gap and re-snapshots"; `doc.reset` on project open re-snapshots (`projects.test.ts`, real suite). |
| Edit-mode fader gestures produce exactly one undo entry | PASS | Real engine: one drag gives one "Set intensity" (`app.spec.ts`; the drive saw 2 entries for 2 drags). Unit: `StudioShell.test.tsx`. |

## Audit: this run's goal

| Goal | Status | Evidence |
|---|---|---|
| One command starts the engine | PASS | `pnpm app`. `lux-engine studio` alone also works once the Studio is built. |
| The engine serves the Studio itself, on the same origin, cross-origin isolated | PASS | `origin=Checkout` discovery; COOP/COEP; `crossOriginIsolated === true` |
| Auto-connect without manual token copying on localhost | PASS (Linux) / PARTIAL (macOS, Windows) | Local session on Linux. Elsewhere `studio` prints a single-use `#pair=` launch link (unit-tested; not run on those OSes here). |
| Shows the real project | PASS | First Light: 2 tracks, 3 controllers, 2 graphs |
| Moving faders changes the LEDs (pixel stream and `lux-recv`) | PASS | Wire sums above; `output.spec.ts`; probe-decoded `pixels` in `app.spec.ts` |
| Mute / solo / blend | PARTIAL | Mute and blend reach the wire. Solo is stored but has no output effect until the M1d mixer runtime (05 §4.2). |
| Output mode | PASS | 3 real controllers, protocols, "Sending" health, enable/disable with undo |
| Undo / redo / save / reopen | PASS | See the drive table |
| Engine restart | PASS | Clean SIGTERM and SIGKILL both recover; history is now correct after a restart (fix 2) |
| Security: pairing cannot be abused cross-origin; no traversal; no tokens in URLs or logs | PASS (after fixes 1 and 3) | See the security table |
| Real-time rules kept | PASS | `zero_alloc` green; the only engine-side change runs on the Control thread at construction |
| Tauri not blocked | PASS | No webview-specific assumptions; Tauri origins already allowed; the runtime file is in place |

## Open items

1. **Solo has no output effect** until the M1d mixer runtime lands (05 §4.2, M1-plan 05-8).
   M1d owns the fix. The Studio already writes `/mixer/tracks/<id>/mixer/solo`. Until then,
   consider disabling the S button or marking it as pending.
2. **CI not yet run on GitHub**: the `studio` matrix (3 OSes) and the `studio-real` job.
3. **macOS and Windows local sessions**: these platforms rely on the `#pair=` launch link,
   which was not exercised on a real macOS or Windows machine.
4. **Shared `target/` directory**: the default `target/debug` binaries used by
   `pnpm e2e:real` can be overwritten by other agents' builds. Use
   `LUX_ENGINE_BIN`/`LUX_RECV_BIN` locally; CI is not affected.
5. **Minor UX**:
   - The master fader's baseline is offset from the track faders'.
   - Explicitly choosing an FX mode does not stop the automatic low-FX monitor until reload.
   - The safety chip is not marked stale while disconnected.
   - Each keyboard step on a fader is its own history entry ("Set intensity" ×N). Coalescing
     key repeats into one entry would read better.
6. **Engine-side items carried over from the integration reports** (not re-verified as
   bugs here):
   - The `sys.ping` clock base is offset from `live.state`.
   - `gesture.preempted` carries gesture id 0.
   - There is no Rust LXB1 fixture for a keyframe on an epoch change.
   - Project paths do not expand `~`.
   - `output.plan` is not implemented.
   - The `devices` topic cannot report Online or RTT in M1.
