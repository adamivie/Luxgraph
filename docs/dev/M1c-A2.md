# M1c A2: closing the part A exit gaps (plan)

Branch `claude/m1c-a2`, planned 2026-12-08 from `main` (M1c part A and M1d merged). This run
closes every **PARTIAL** of `M1c-A-VERIFICATION.md` §5.1 and every item of its §6 that does
not depend on the node editor (part B, other tree) or on hardware (GPU laptop, controllers).

Read with: `M1c-A-VERIFICATION.md` (§4 nits, §5.1 exit table, §6 work list),
`M1c-frontend.md`, `M1d-VERIFICATION.md`, 07 §4 (state sync), §4.7 (gestures), §6.1, §9.5,
§12, §14, §27.6, 01 §5.5, §6.6, §10.2–§10.9, §14.2, §14.4, 05-14.

Owner keys: **engine** (Rust: `lux-api`, `lux-engine`, `lux-commands`, `lux-output`,
`lux-stage`, TS regeneration) and **studio** (everything under `apps/studio`). The two work in
parallel: the protocol types are already in place (§1).

---

## 0. Work list at a glance

| # | Item (source) | Owner | Engine part | Studio part |
|---|---|---|---|---|
| W1 | 07 §27.6 test 1: mirror deep-equals the real engine's `doc.snapshot` | studio | none | snapshot download command + real/mock e2e (§3.7) |
| W2 | Test 3: show mode = zero undo entries + live badge | studio (+engine E4) | show-lock gesture safety net | `L` live badge, show controls live-only, e2e (§3.2) |
| W3 | Test 4: WS drop mid-gesture: edit reverts after 2 s, show holds | both | verify grace and show persistence, tests (E1) | proxy drop, assertions, mock parity (§3.3) |
| W4 | Test 5: resume ≤ window, resync after, idempotent `seq` | both | injectable keep window, dedupe kept across resume (E1) | reconnect report UI, e2e (§3.4) |
| W5 | Test 6: preemption with the holder's name | both | display names, real gesture ids, `by_name` (E2, E3) | holder chip on faders/knobs, e2e (§3.5) |
| W6 | Test 7: show lock moves other clients to Show, hides editing, `ShowLocked` inline | both | gesture-end safety net under lock (E4) | lock UX (§3.6) |
| W7 | Meters (D1) in Perform from the real engine | both | advertise `meters.v1` (E6) | generated types, `/tracks/…` paths (§3.8) |
| W8 | Clip launch (B10) + clip thumbnails | both | `clip.launch`/`clip.stop`, `live.state.session`, track preview taps, `clips.v1` (E5, E7) | grid wired to the engine, live thumbnails, session posters (§3.8) |
| W9 | Diagnostics number ports/runs 1-based (§6.1) | engine | `lux-output` messages + tests (E8) | mock messages, golden (§3.9) |
| W10 | Wiring overlay automatic on matrix selection; mount `PreviewPip`; wire B5 `buffer_map`, presence, points CSV (§6.3, §6.6, §6.7) | studio | none | §3.10 |
| W11 | B3 query errors count columns in characters (§6.8) | engine (done) + studio | fields + computation done (§1), test (E9) | use `char_offset` (§3.11) |
| W12 | Visual nits (§4, §6.9) | studio | none | §3.12 |
| W13 | `perf.spec` frames through the real LXB1/WebSocket path (§6.4) | studio | none | §3.13 |

Out of scope (unchanged): tests 2 and 8 (node editor, part B), 60 fps evidence on a GPU
laptop, controller add/adopt (discovery is not M1), WebKit.

---

## 1. Protocol additions already made (this planning step)

Additive, all optional on the wire; `src/gen/proto.ts` is regenerated
(`LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`).

| Type / table | Change | Behaviour status |
|---|---|---|
| `proto::GesturePreemptedMsg` | `by_name: String` (serde default) | **engine E2/E3** fills it (Control sends `""`; the hub fills it at delivery) |
| `proto::LiveStateMsg` | `session: Vec<TrackSessionMsg>` (serde default) | **engine E5** fills it (hub sends `[]` today) |
| `proto::TrackSessionMsg` (new) | `{ track, playing?: u32, queued?: u32, stopping: bool, queued_at_beat?: f64 }`, 0-based slots, content tracks in document order | E5 |
| `proto::ClipLaunchParams` (new) | `{ track: TrackId, slot: u32 }` | E5 |
| `proto::ClipStopParams` (new) | `{ track?: TrackId }` (absent = every track) | E5 |
| `proto::ClipLaunchResult` (new) | `{ scheduled_at_beats?: f64 }` (absent = next frame) | E5 |
| `schema.rs` `METHODS` | `clip.launch` → `ClipLaunchParams`/`ClipLaunchResult`; `clip.stop` → `ClipStopParams`/`ClipLaunchResult` | handlers **E5**; until then `MethodNotFound` |
| `dispatch::method_permission` | `clip.launch`, `clip.stop` → `live.launch` | done |
| `proto::PixelsStreamParams` | `track_id?: TrackId` for `tap: "track"` (wins over `track`) | **engine E7** |
| `stage::SelectionErrorInfo` | `char_offset`, `char_len` (Unicode scalar values) next to the byte `offset`/`len` | **done** in `lux-engine/src/stage_service.rs`; test E9 |

The Studio must keep gating on negotiated features: the engine adds `"meters.v1"` and
`"clips.v1"` to `SERVER_FEATURES` only in the change that makes them work (E5, E6).

Files touched by this step (report to both owners; minimal and additive):
`crates/lux-api/src/{proto.rs, stage.rs, schema.rs, dispatch.rs, hub.rs}`,
`crates/lux-engine/src/{service/control.rs, stage_service.rs}`, `apps/studio/src/gen/proto.ts`.
Verified: `cargo test -p lux-api` green, `cargo test -p lux-engine --test m1c_api` green,
`cargo clippy -p lux-api -p lux-engine --all-targets -D warnings` clean, `pnpm typecheck` clean.

**Build gotcha seen while verifying:** with the shared target dir, `cargo clippy --all-targets`
once reported `CommandEnvelope has no field force` / missing `StageRequests` although the
sources have them (stale test-profile artifacts marked Fresh). `touch
crates/{lux-model,lux-stage,lux-commands,lux-output}/src/lib.rs` forced the rebuild and it was
clean. Do not create another target dir.

---

## 2. Engine work (owner **engine**)

Order: E1 → E2 → E3 → E4 → E6 → E5 → E8 → E9 → E7 (largest last; E5/E6 unblock the Studio's
Perform work early). Regenerate TS after any API change and tell the studio owner.

### E1. Sessions: injectable keep window, idempotent `seq` across resume (W3, W4)

Findings in the current code:
- `HubConfig.session_keep` / `ServerConfig.session_keep_s` exist (default 60) but no CLI can
  set them, so a real test would have to sleep 61 s.
- **Bug:** `CommandProcessor::on_disconnect` drops the client's dedupe window
  (`self.dedupe.remove(&client)`), but a resumed session keeps its `ClientId`
  (`hub::attach`). A command applied just before the drop and retransmitted after resume
  with the same `seq` (the Studio does this, `EngineClient` "retransmitted with the same seq")
  is applied **twice**. This breaks 01 §6.1 rule 4 and test 5.
- **Bug:** `ControlService` removes the `ClientSession` (mode, strict) on `Disconnected` and
  `Connected` re-inserts a default one, so a resumed session silently loses `strict` and its
  mode.

Design:
1. Hidden test flag on `studio` and `serve` (`WebArgs`): `--session-keep-s <1..=3600>`
   (`env = "LUX_SESSION_KEEP_S"`, `hide = true`, default 60) → `ServeOptions` →
   `ServerConfig.session_keep_s`. Default behaviour is unchanged (01 §10.9: 60 s); the flag
   exists so real e2e tests can prove the expiry path in seconds. Document it in
   `docs/dev/RUNNING.md` under the test section.
2. `lux-commands`: `on_disconnect` keeps the dedupe window; new
   `CommandProcessor::forget_client(client)` drops dedupe (and anything else per-client).
3. `Hub::expire_sessions` returns the expired `ClientId`s; the server loop
   (`server.rs`, live tick) sends one new internal `RequestBody::SessionExpired` per id to
   Control (client = that id, origin = system). Control then removes the `ClientSession` and
   calls `forget_client`. `Disconnected` keeps the `ClientSession`; `Connected` uses
   `entry().or_default()` so a resumed session keeps its mode and strictness.
4. The gesture grace (2 s, `ProcessorConfig.gesture_grace_ms`) stays as is: a client that
   resumes within 2 s does not reclaim its gesture (the Studio already drops edit-mode
   gestures on disconnect, 07 §4.7), so edit mode always reverts.
5. Show mode: live values set with `live.set` are never released on disconnect or session
   expiry (01 §5.5 / E1). Assert it with a test (no code change expected).

Tests:
- `lux-commands`: dedupe survives `on_disconnect`, is gone after `forget_client`.
- `lux-api` hub unit: `expire_sessions` returns exactly the expired ids; resume after expiry
  is `resumed: Some(false)`.
- `lux-engine` WS tests (`tests/common/ws.rs`), new file `tests/session_a2.rs`:
  `retransmit_after_resume_is_idempotent` (send `cmd.apply` seq N, close the socket before
  reading the reply, resume, resend seq N → same `ApplyResult`, one history entry, doc rev
  +1 once); `resume_after_keep_window_requires_resync` (server built with
  `session_keep_s: 1`, wait 1.5 s, `resume: "resync_required"`);
  `session_mode_and_strict_survive_resume`;
  `edit_gesture_reverts_two_seconds_after_drop` (begin, live.set, drop: the slot is live
  until ≥ 2 s, then released, doc unchanged, no history entry);
  `show_live_value_survives_drop_and_expiry`.

### E2. Display names (W5, W6)

- Hub `ClientState.name: Option<String>`; kept with detached sessions (resume keeps it).
- `session.set {name}`: validated (trimmed, 1..=64 chars, no control characters, else
  `InvalidParams` with `path: "name"`), stored in the hub; if the client has presence, the
  presence snapshot is re-broadcast.
- `Hub::display_name(client)` = session name, else the token's user (`origin.user`, e.g. the
  pairing name "FOH editor"), else `client {id}`. Used by: presence entries (replaces the
  inline `origin.user`/`client N` in `session.rs` `presence.set`), `ShowLockInfo.name`, and
  `GesturePreemptedMsg.by_name`.
- Tests: hub unit (default chain, validation, survives resume); WS: presence and show-lock
  info carry the `session.set` name.

### E3. Preemption with the real gesture id and holder name (W5)

Findings: `service/control.rs` sends `gesture: 0` and loops over every preempted client ×
every contested path, so a client that held only one of several paths is told about paths it
never held.

Design:
- `lux-commands::GestureBeginResult` gains (internal, not on the wire — the wire mirror
  `wire::GestureBeginResult` keeps `owned`/`preempted`) a list of
  `(ClientId, GestureId, ParamPath)` actually taken over. Control sends one
  `Outbound::GesturePreempted` per entry with the real `gesture` id.
- The hub fills `by_name` from `display_name(by)` when it delivers the notification.
- Tests: `lux-commands` scenario (three paths, two holders → exactly the right triples); WS:
  two clients, B named "Operator B" preempts A → A receives `{gesture: <A's id>, path,
  by: B, by_name: "Operator B"}`; A's later `live.set` on that path is ignored.

### E4. Show lock safety net for gestures (W2, W6)

Finding: `gesture.end` needs only `live.set`, so under an engaged show lock an edit-mode
`gesture.end {commit: true}` from a client without the `show_lock` permission still writes
the document (the lock check in `session.rs` runs only for `doc.edit` methods). 01 §14.4
says document commands are refused for everyone but admins.

Design: in `session.rs`, a `gesture.end` with `commit: true` while the lock is engaged and the
grant lacks `show_lock` ends the gesture **without** a document change and **keeps** its live
overrides (show semantics: the value the operator set stays live, never a doc change), then
replies `ShowLocked`. Implement as a new internal `RequestBody::GestureAbandon { gesture }`
(`GestureTable::abandon`: ownership released, no `release` paths returned). The Studio does
not send gestures in show mode (07 §4.7), so this only protects against older or scripted
clients. `live.capture` is already `doc.edit` and refused.

Test (WS): admin locks; editor client begin → live.set → end(commit) gets `ShowLocked`; doc
unchanged; no history entry; the slot is in `live.state.live_slots`.

### E5. Clip launch and session grid (W8; B10 final shape)

Spec: 01 §10.3 `clip.launch` / `clip.stop` (ids → `{scheduled_at_beats}`, `live.launch`),
01 §10.6 session grid in `live.state`, 05-14 simple clip slots. The M1d mixer already
launches through the live enum slot `/tracks/{t}/session/slot` (requested slot + 1, 0 = stop).

Design:
- `session.rs`: `clip.launch` / `clip.stop` parse the §1 types and go to Control as a new
  `RequestBody::Clip(ClipRequest)`.
- Control validates: track exists and is a content track (else `NotFound` / `InvalidParams`
  with `path: "track"`); `slot < slots.len()` (else `InvalidParams`, `path: "slot"`); an empty
  slot without a stop button is refused with a message naming track and slot (1-based in the
  text, 0-based in the field). Then it issues `SetLive` of `slot + 1` (stop: `0`, for one or
  every content track) through the same path as `live.set` (so show-lock rules for live ops
  apply: allowed for operators). `scheduled_at_beats` = next grid line of the effective
  quantize (`SessionSettings.launch_quantize`; per-track quantize if the model has one) from
  the readback transport; absent for `Quantize::None`.
- Session grid: Render writes each content strip's `PlayState` (`playing`, `pending`) into a
  **preallocated** per-strip array in `Readback` (no allocation on Render; `zero_alloc` must
  stay green). `ReadbackSnapshot.session` carries it; the API side names strips by track id
  exactly as the meters are named (`readback.rs`), and `hub::publish_live_state` fills
  `LiveStateMsg.session` (document track order). `live.state` already dedupes unchanged
  messages, so session changes publish on change.
- Add `"clips.v1"` to `SERVER_FEATURES` in the same change.
- Known M1 limits (deviations §5): no per-call quantize override (`clip.launch {quantize:
  "now"}` of 07 §12.4 double-tap); launching the already playing slot does not retrigger
  (the executor acts on change); no `scene.*`.
- Tests: WS `clip_launch_and_stop_report_session_state` (CPU; GPU variant behind the GPU
  gate like `mixer_e2e`): launch slot 1 of a track with two clips → `live.state.session`
  shows `playing: 1`, meters change, stop → `playing` absent; errors for unknown track, slot
  out of range, empty slot without stop; permission matrix (viewer refused, operator
  allowed); allowed under show lock for an operator; with a `Bars(1)` quantize,
  `queued` + `queued_at_beat` appear before `playing`. `zero_alloc` with clip launches.

### E6. Meters feature flag (W7)

Meters are served (`meters` topic, `MetersMsg`, M1d). Add `"meters.v1"` to
`SERVER_FEATURES`. Strip paths are `/tracks/{id}` and `/buses/{id}`; the master is
`master_pre`/`master_post`. Test: the hello result negotiates `meters.v1`.

### E7. Track preview taps for clip thumbnails (W8)

Spec 07 §12.3: live clip thumbnails come from a `pixels` stream on tap 2 (track) at 15 Hz,
decimated, rgb565, rasterized client-side. Today `PreviewTap::Track` exists in
`preview_bus.rs` but **Render never fills it** (only the master tap is written,
`render.rs::publish_master_preview`), and the index addresses a buffer, not a track.

Design (mirror the `node_tap` pattern, 01-10):
- `stream.open {kind: "pixels", params: {tap: "track", track_id, …}}`. Control's new
  `TrackTapRegistry` binds up to `TRACK_SLOTS` (8) buffers to track ids, reference counted
  per stream and released on `stream.close` / disconnect; a 9th distinct track is refused
  with `Busy` ("all 8 track preview taps are in use"). The legacy `track` index means the
  content track at that position in document order.
- The registry's bindings are resolved to strip indices at each install (epoch) so a stream
  follows its track across recompiles, reorders and renames; a removed track ends the stream
  with the usual stream-closed notification.
- Render (CPU backend): for each bound and wanted slot, copy that strip's output frame (after
  inserts, opacity and intensity; before it is blended into the master) into
  `PreviewTap::Track(slot)` — bounded copy into the preallocated frame, no allocation.
  `MixerRt` needs a `strip_frame(strip) -> Option<FrameRef>` accessor.
- GPU backend: per bound slot a decimating copy kernel (stride = the stream's `decimate`,
  output ≤ 65 536 pixels) into a small storage buffer, downloaded through a `ReadbackRing`
  with `try_consume` (never waits), at most every 4th frame (≤ 15 Hz at 60 Hz). The Preview
  thread then encodes as for the master (range/decimate already applied on GPU: the header
  says so).
- Tests: WS CPU `track_tap_streams_one_tracks_output` (a solid-colour track decodes to its
  colour while the master differs); `track_tap_follows_reorder`; `ninth_track_tap_is_busy`;
  GPU parity (track tap CPU == GPU within the existing tolerance); `zero_alloc` with a track
  tap open.

### E8. 1-based port and run numbers in diagnostics (W9)

Every human-readable message in `lux-output` `guardrails.rs` and `plan.rs` (23 messages per
the verification, e.g. "controller {:?} port {} run {} overlaps …") prints `port + 1` and
`run + 1`, matching the UI ("Port 1", "run 2"). Also check `node {end}` (wire nodes are
1-based in the UI, 07 §9.5) and the messages built in `lux-engine` `patch_service.rs` and
`graph_fixes.rs`/`guardrail_fixes` labels. **Diagnostic paths stay 0-based**
(`/stage/controllers/{c}/ports/{port}/runs/{run}` are document indices). Update the tests
that assert message text (`lux-output` unit/integration tests, `lux-engine/tests/
guardrail_fixes.rs`). Tell the studio owner the exact new strings (the mock copies them).

### E9. B3 columns in characters (W11)

Fields and computation are done (§1). Add a test in `lux-engine/tests/m1c_api.rs`:
`tag:é & ?` → `char_offset` < `offset`, `char_len` = 1. Check `lux-stage`
`SelectionParseError`'s message text: if it embeds a byte position ("at 7"), print the
character column (1-based) instead and update its tests.

### Engine gates

`cargo fmt --all`; `cargo clippy -p lux-api -p lux-engine -p lux-commands -p lux-output
-p lux-stage --all-targets -- -D warnings` (+ latest stable clippy on the touched crates);
`cargo test` on those crates; release `zero_alloc`; `LUX_UPDATE_GEN=1 cargo test -p lux-api
--test generated` after API changes. Build `lux-engine` and `lux-recv` (debug) for
`pnpm e2e:real`.

---

## 3. Studio work (owner **studio**)

General rules: TypeScript strict, no `any`, no `ts-ignore`, no placeholder UI, no TODOs; every
changed screen passes 07 §7.9 and gets its goldens regenerated **in the pinned container**
(`pnpm -C apps/studio e2e:docker:update`), each changed golden reviewed. Keyboard paths and
accessible names for everything new. Run host Playwright and docker runs one after the other
(shared `test-results`, see the verification §1).

The mock engine (`tests/mock-engine/*`, `tests/unit/support/m1aEngine.ts`,
`tests/e2e/fixtures/mockEngineServer.ts`) must mirror the engine semantics of E1–E9 so the
mock suite tests the same contract as the real suite: configurable keep window, dedupe kept
across resume, 2 s gesture grace revert (on the harness's timers), show-mode persistence,
show-lock gesture safety net, `session.set {name}` and `by_name`, `char_offset`, 1-based
messages, `clip.*` + `live.state.session`, meters with `/tracks/…` paths, track taps,
`stage.export_points`, presence.

### 3.1 Session mode and name (shared by W2–W6)

- `sync.ts` re-asserts `session.set {mode, name}` on **every** entry into `live` (fresh hello
  and resume), not only when the local mode changes (today `useModeSync` skips the call after
  a reconnect because `sync.mode()` already equals the wanted mode, while the engine has a new
  session after a resync).
- Mode = `show` when the route is Show **or** when the show lock is engaged and the session is
  not exempt (§3.6); else `edit`.
- Name: new pref `displayName` (prefs key in `shell/prefs/prefs.ts`), edited in
  `ConnectionPanel` ("Your name", 1–64 characters, validated inline, saved on Enter/blur);
  default `Studio <first 4 chars of the instance id>`.
- `net/protocol.ts` guards accept the new optional fields (`by_name`, `session`,
  `char_offset`).

### 3.2 W2 — Show mode: zero undo entries and the live badge (test 3)

- `LiveBadge` part (design widget, `@/design`): an `L` glow chip in the accent colour with
  text "Live" (state = glyph + text + colour), shown on `Fader`, `Knob` and `Toggle` when the
  bound slot's live mask bit is set (`LiveBus.isLive`; expose `live: boolean` from
  `useLiveParam`). Activating it (click / Enter) sends `live.release {path}`; accessible name
  "Live override on <label>, press to release". Its menu (context menu / Shift+F10) offers
  "Keep as default" = `live.capture {scope: path}` (needs `doc.edit`; hidden under the show
  lock, 07 §8.7).
- Show mode controls are live-only: track **Mute** becomes `live.set` on
  `mixerPaths.trackParam(id, 'mute')` (today it is a document `Set`, which is an undo entry
  and is refused under the show lock); master intensity is already a gesture in show mode
  (no `gesture.begin`).
- Tests: widget unit (badge iff mask bit, release call); `showViews.test.tsx` (mute sends
  `live.set`, never `cmd.apply`); mock e2e `perform.spec`/new `show.spec`: drag master in
  Show → `undoLabels()` unchanged and badge visible, release clears it; real e2e
  (`tests/real/perform.spec.ts`): probe `history.list` unchanged, probe `doc.get` unchanged,
  probe `live.state.live_slots` has the slot, the badge is visible; edit half stays as is.

### 3.3 W3 — Drop mid-gesture (test 4)

- Behaviour exists in `GestureController.onDisconnected` (edit: drop override; show: keep and
  settle). After reconnect the edit fader must show the engine's reverted (document) value,
  and the show fader its live value with the `L` badge.
- **Dropping the WebSocket in real e2e:** the Studio's socket lives in the net worker. First
  try `context.routeWebSocket('**/ws', …)` (Playwright 1.63) with `connectToServer()` and a
  `drop()` that closes both sides; if worker sockets are not routed, add
  `tests/real/fixtures/wsProxy.ts`: a Node HTTP + WebSocket pass-through in front of the
  engine (the page is opened through the proxy origin; pass `--allow-origin` /
  `--allowed-host` to the engine if its origin check refuses the proxy port) with controls
  `drop()`, `blockFor(ms)` (refuse new connections) and `swallowNextReplyTo(method)`.
- Tests: mock e2e (harness drop, manual timers past 2 s); real e2e: edit — drag, drop mid
  drag, hold the socket down 3 s, probe shows the slot released and the doc value unchanged,
  after reconnect the fader's `aria-valuenow` equals the document value; show — same drag in
  Show, probe still sees the live value after 3 s, the UI keeps it with the badge.

### 3.4 W4 — Resume vs resync (test 5)

- `ConnectionPanel` gets a "Last reconnect" row: "Resumed at 14:02:11 · 3 patches replayed"
  or "Re-synchronized at 14:02:11 · session expired" (glyph + text); the reconnect banner's
  final text says which happened. `EngineClient` already distinguishes the cases and
  rejects unacked commands after a failed resume; surface the count of replayed patches and
  rejected commands.
- Real e2e (engine launched with `--session-keep-s 4`, fixture option):
  (a) drop for 1 s while the probe edits → "Resumed", the mirror has the probe's edit;
  (b) idempotency: the proxy swallows the reply to the Studio's next `cmd.apply` and then
  drops; the Studio retransmits the same `seq` on resume; the probe's `history.list` gains
  exactly one entry and the doc rev advances once;
  (c) block reconnects for 6 s → "Re-synchronized", full snapshot, a command left unacked
  at the drop is reported as not applied and is **not** retransmitted (history unchanged by
  the Studio). Mock e2e covers the same with the harness keep window.

### 3.5 W5 — Holder name on preemption (test 6)

- `GestureState.preempted` gains `byName: string` (from `by_name`; fallback: the presence
  name of `by`; fallback `client {by}`). `onPreempted` matches the real gesture id (E3) and
  still accepts `0` from older engines.
- Fader/Knob show a holder chip for 2 s (`PREEMPTED_DISPLAY_MS`): accent outline, avatar
  initial, "Held by FOH editor"; `aria-live="polite"` announcement.
- Tests: `gestures.test.ts` (byName, id match); widget unit; mock e2e exit 6 updated
  (preemption instead of last-writer-wins); real e2e: page A (owner) and B paired as
  "FOH editor" drag the same master fader, A shows "Held by FOH editor", A's further moves
  do not reach the engine.

### 3.6 W6 — Show lock (test 7)

For a session without the `show_lock` permission, while `engine.status.show_lock` is set:
- navigate to Show (remember the previous mode), mode tabs other than Show are disabled with
  the reason "Show locked by A" (tooltip + `aria-disabled` + description), `Ctrl+1…5`
  show the same reason inline instead of navigating; a deep link to an edit mode lands on
  Show with the reason;
- editing affordances disappear: undo/redo buttons, history jump, the lock toggle (admins
  only anyway), "Keep as default", Stage/Output edit commands in the palette;
- edit **attempts** that remain reachable by keyboard (`Ctrl+Z`, `Ctrl+Shift+Z`, palette
  document commands) are still sent; the engine's `ShowLocked` refusal is shown as an inline
  error inside the lock banner ("Undo refused: show locked by A") and recorded in
  `doc.errors` (toast as today);
- on unlock: banner "Show unlocked by A" with a "Back to Perform" button (the previous mode);
  no automatic jump during a show.
- Tests: unit (route guard, disabled tabs reason), mock e2e exit 7 extended (B switches to
  Show, tabs disabled, Ctrl+Z gives the inline `ShowLocked` error, unlock offers the way
  back); real e2e extends "the show lock refuses another client's edits" with the same
  assertions on the paired editor page.

### 3.7 W1 — Mirror equals the real `doc.snapshot` (test 1)

- A real support feature instead of a test hook: "Download document snapshot" (palette
  command and a button in the Diagnostics panel) saves `luxgraph-doc-rev<rev>.json` =
  `{rev, doc}` of the **mirror** (not the view with pending ops; disabled while ops are
  pending, with the reason).
- Real e2e: after a session of edits (place and rename a prop, a mixer gesture, a patch drag,
  an undo), wait until no op is pending and the probe's rev equals the Studio's, download,
  probe `doc.snapshot`, `expect(mirror.doc).toEqual(snapshot.doc)` and equal revs. Mock e2e
  likewise. Keep `sync.test.ts`.

### 3.8 W7/W8 — Meters, clip slots, thumbnails in Perform

- `model/api.ts`: delete the provisional B10/D1 types; re-export the generated `MetersMsg`,
  `StripMeterMsg`, `MeterLevels`, `ClipLaunchParams`, `ClipStopParams`, `ClipLaunchResult`,
  `TrackSessionMsg` from `@/gen/proto` in `model/index.ts` (same names where consumers use
  them; `tsc` flags drift).
- Meters: `meterPath` becomes `/tracks/{id}` / `/buses/{id}` (engine naming); master via
  `master_pre`/`master_post`. Strip meters show real levels from the real engine; frozen and
  hatched while reconnecting (07 §4.2).
- Clips: `useClipState` reads `live.state.session` (no `clips.state` topic; feed it from the
  existing `live.state` handling in `sync.ts` into the LiveBus session model, 07 §4.6);
  launch on **pointerdown** with `clip.launch {track, slot}`, stop square / track stop
  `clip.stop {track}`, "Stop all" `clip.stop {}`; arrow keys move focus in the grid, Enter
  launches, `Ctrl+Enter` launches the selection in one JSON-RPC batch (07 §12.4). States per
  07 §12.2: playing (full glow, ▶), queued (outline blink phase-locked to the beat grid, ◷,
  beat countdown from `queued_at_beat`), stopping (fast blink, ■). Refusals are toasts with
  the engine's message.
- Live thumbnails: for playing clips on visible tracks open a `pixels` stream `{tap: "track",
  track_id, rate_hz: 15, decimate: 4…16 (from pixel count), format: "rgb565"}` through the
  stream manager (≤ 8 concurrent: the engine limit; extra tiles show posters), rasterize a
  160 × 90 front view with the cached projection bins of the 2D raster (`viewport/raster2d`)
  in the decode worker, draw with the bloom recipe (VD-5). Session posters: after ≥ 2 s of
  play the last frame is kept per (track, slot) as an `ImageBitmap` and shown on the stopped
  tile at 35 % glow; without one the tile shows colour + name.
- Tests: unit (feeds, raster bins, poster cache); mock e2e (launch/stop/queued, thumbnails
  draw, meters move); real e2e: on First Light (add a second clip slot with a command if the
  example has none), launch → probe `live.state.session` shows it playing, the tile shows ▶
  and a non-black live thumbnail, the strip meter reports a level (`data-level` on the
  meter); visual goldens with a deterministic meters/thumbnail fixture.

### 3.9 W9 — Diagnostics numbering

Copy the engine's new 1-based strings into `mockPatch.ts`; regenerate `output-guardrails`
and any golden that shows a guardrail message; real `patching.spec` asserts "port 1 run 2"
in the S0806 card.

### 3.10 W10 — Stage and shell wiring

- **Wiring overlay:** drawn when `showWiring` is on **or** the selection contains a
  matrix/tree/custom-grid prop (07 §9.5 allows both; keep `Shift+W`). The toolbar toggle
  shows "Auto" when the overlay is up because of the selection. Unit + e2e.
- **PreviewPip:** mounted floating in every mode except Stage (07 §6.1): Perform, Output,
  Show (bottom right, below `elevation.safety`, never over BLACKOUT/PANIC), collapsible, the
  collapsed state per mode in prefs, a keyboard toggle registered in the command registry.
  e2e + goldens.
- **Presence:** publish `presence.set {mode, selection, camera?}` debounced 200 ms (07 §6.3);
  top bar avatar stack (initial, colour from the client id, name and mode in the tooltip,
  "clients N" in the status bar); other clients' selections as coloured outlines with
  avatar initials in the stage viewport. Mock + real (two contexts) e2e.
- **B5 `buffer_map`:** a "Buffer" section in `OrgInspector` (groups, subprops) and
  `PropInspector`: decoded LXBM (`model/stage/lxbm.ts`, unit-tested against the engine's
  layout) drawn as a w × h dot grid coloured by pixel order, size readout, refreshed on
  `topo` change. e2e + golden.
- **Points CSV:** "Export points CSV…" in the Stage toolbar overflow and the palette:
  `stage.export_points` → download `<project>-points.csv`. Mock + real e2e (file content
  header and row count equal the pixel count, 812 on First Light).

### 3.11 W11 — Selection errors in characters

`SelectionBuilder` slices with `char_offset`/`char_len` converted from code points to UTF-16
indices (helper in `model/stage/selection.ts`, unit tests with `é` and an emoji) and shows
`Column {char_offset + 1}`. Mock computes the same fields.

### 3.12 W12 — Visual nits

- Native `<select>` elements that remain get the design chevron (the `Select` widget's
  glyph, token colours; keep them native so `selectOption` still works).
- Pinned universe/channel fields in run rows get visible labels ("Universe", "Channel").
- `CanvasInspector`: one "Members" section, the query field labelled "Query".
- Prop labels: greedy collision avoidance in `stageOverlays.ts` (priority selected >
  hovered > larger props; overlapped labels hidden, revealed on hover), unit-tested.

### 3.13 W13 — `perf.spec` through LXB1 and the WebSocket

`/__perf/stage` connects through a real `EngineClient` to a Node WS fixture
(`tests/e2e/fixtures/perfStreamServer.ts`) that answers the hello and `stream.open` and
pushes 1 M-pixel LXB1 frames (rgb565, delta + LZ4, keyframes as the engine) at 60 Hz from a
precomputed ring (encoding 1 M px per frame in Node at 60 Hz is too slow; ~120 frames are
encoded once with `tests/mock-engine/lxb1Encoder.ts`). Frames go net worker → decode worker
→ viewport worker exactly as in the app. Keep the existing assertions (main-thread timer lag,
frames flowing) and add: decoded frames per second at the decode worker, decode time per
frame reported (07 §27.8), no keyframe-request loop. `--workers=1` as before.

### Studio gates

`pnpm lint && pnpm typecheck && pnpm test && pnpm build`; `pnpm -C apps/studio e2e:docker`
(e2e + visual) after `e2e:docker:update` with every changed golden reviewed;
`pnpm e2e:real` against the debug `lux-engine` + `lux-recv` built from this tree.
`tests/node/hygiene.test.ts` must stay green (no case-only filename collisions).

---

## 4. Shared files (minimal, additive; report every change)

| File | Who | Change |
|---|---|---|
| `apps/studio/src/gen/proto.ts` | engine (generated only) | regenerated after each API change |
| `apps/studio/src/model/index.ts`, `model/api.ts` | studio | generated re-exports; provisional types removed |
| `apps/studio/src/net/protocol.ts` | studio | guards for the new optional fields |
| `apps/studio/src/shell/prefs/prefs.ts` | studio | `displayName`, PiP collapsed keys |
| `apps/studio/src/shell/commands/builtins.ts` | studio | snapshot download, export points, PiP toggle |
| `crates/lux-api/src/{proto,schema,dispatch,session,hub,server}.rs` | engine | E1–E7 |
| `docs/dev/RUNNING.md` | engine | `--session-keep-s` (test flag) |
| `crates/lux-commands/src/{gesture,processor,lib}.rs` | engine | dedupe kept across disconnect, `forget_client`, `gesture_abandon`, preempted triples |
| `crates/lux-mixer/src/{exec,lib}.rs` | engine | `StripTap` / `run_tapped` (strip outputs for track taps; `run_with` unchanged) |
| `crates/lux-output/src/{plan,guardrails}.rs` | engine | 1-based port/run numbers in messages (E8) |

---

## 5. Deviations (decided here; record again in the verification)

1. **Keep window injectable** by a hidden flag (`--session-keep-s`, default 60 s, 01 §10.9
   unchanged), so test 5's expiry runs in seconds instead of sleeping 61 s.
2. **No `clips.state` topic** (the provisional B10c of `M1c-frontend.md` §5): the session grid
   rides in `live.state` as 01 §10.6 specifies.
3. **`clip.launch` without a per-call quantize** (07 §12.4 double-tap "launch now") and no
   `scene.*` in M1; launching the playing slot does not retrigger.
4. **≤ 8 live clip thumbnails** (engine `TRACK_SLOTS`) instead of 07 §12.3's 16; further tiles
   show posters.
5. **Session-only posters:** the document has no `Clip.thumbnail` field and asset upload of
   posters is not in the M1 model; the Studio keeps posters for the session only.
6. **Show lock + `gesture.end {commit}`** (spec silent): refused with `ShowLocked`, the live
   value is kept, no document change.
7. **`GesturePreemptedMsg.by_name`** added (01 §14.2 names only `by`), so the holder's name
   shows even when the holder publishes no presence.
8. **Test 1 through a user-visible snapshot download** rather than a window debug hook.
9. If Playwright cannot route the net worker's WebSocket, the real drop tests use a Node
   proxy fixture in front of the engine (07 §27.6 test 4 says "Kill the WS (proxy)").

---

## 6. Engine status (owner **engine**, for the studio owner)

All of E1–E9 are implemented and tested; `src/gen/proto.ts` is regenerated and unchanged by
E5–E9 (the wire types were added in §1). `SERVER_FEATURES` now advertises `"meters.v1"` and
`"clips.v1"`: gate on the negotiated list as planned.

| Item | Status | Tests |
|---|---|---|
| E1 sessions | done: `--session-keep-s` / `LUX_SESSION_KEEP_S`; dedupe survives disconnect until the session expires (`SessionExpired` → `forget_client`); `session.set` mode/strict survive resume | `lux-commands` scenarios, `lux-api` hub units, `lux-engine/tests/session_a2.rs` (retransmit after resume is idempotent, resync after the window, settings survive resume) |
| E2 display names | done (chain below) | hub unit, `lux-api/tests/m1c_api.rs` |
| E3 preemption | done: one `gesture.preempted` per path actually taken, real gesture id, `by_name` filled at delivery | scenarios + `session_a2.rs::preemption_names_the_holder_and_ignores_the_loser` |
| E4 show lock | done: `gesture.end {commit: true}` under the lock abandons the gesture (live value kept, no document change, no undo entry) and answers `ShowLocked` | scenarios + `session_a2.rs` |
| E5 clips | done (`clip.launch`, `clip.stop`, `live.state.session`) | `lux-engine/tests/clips_a2.rs`, `zero_alloc.rs` |
| E6 meters | done (`meters.v1`; strip meters keyed by `/tracks/{id}`) | `clips_a2.rs` |
| E7 track taps | done on the CPU and GPU backends (see below) | `track_tap.rs` units, `gpu_show.rs` lane units, `lux-engine/tests/track_tap_a2.rs` (CPU and GPU), `zero_alloc.rs` |
| E8 1-based numbers | done | `lux-output/tests/patching.rs` |
| E9 char columns | asserted | `lux-engine/tests/m1c_api.rs::stage_queries` |

### Display names (E2)

Presence, the show lock holder, `gesture.preempted.by_name` and `sys.config.set` attribution
use, in order: `session.set {name}` (trimmed, 1–64 chars, no control characters, else
`InvalidParams` path `name`; a rename re-broadcasts presence and renames a held show lock) →
the token or pairing name the grant was issued under → `session.hello` `client.name` →
`"client N"`. The Studio should send `session.set {name: prefs.displayName}` after hello.

### Clips (E5)

- `clip.launch {track, slot}` (0-based slot) → `{scheduled_at_beats?}`: absent = next frame;
  present = the quantize grid line (track override, else session quantize) in beats.
  Launching the playing slot does not retrigger. Permission `live.launch` (operator and up),
  allowed in show mode and under the show lock (it is a live action).
- `clip.stop {track?}` → same result; without `track` every content track with clip slots
  stops.
- Errors (exact strings the Studio may show):
  - unknown track: `NotFound` (`what: "track"`);
  - `track "{name}" is a group track; only content tracks launch clips` (path `track`);
  - `track "{name}" has no clip slots` (path `track`);
  - out of range: `InvalidParams` path `slot`, message names the slot 1-based (`slot 6 …`);
  - `slot {N} of track "{name}" is empty and has no stop button` (N 1-based, path `slot`).
- `live.state.session`: one `TrackSessionMsg` per track **that has clip slots** (tracks with a
  fixed clip are not listed), in mixer evaluation order. Key by `track` id, not by position
  (deviation 10). `queued` + `queued_at_beat` while a quantized launch waits; `stopping:
  true` while a quantized stop waits.

### Track preview taps (E7)

`stream.open {kind: "pixels", params: {tap: "track", track_id, format, decimate, range?}}`.
The reply now **waits for Control** (like `node_tap`), so refusals are error responses:
- unknown `track_id` → `NotFound`; malformed → `InvalidParams` path `track_id`; a group
  track → `InvalidParams` path `track_id`;
- legacy `track: N` (no `track_id`) = the N-th content track in document order (layer tree,
  groups expanded); past the end → `InvalidParams` path `track`,
  `track {N+1} does not exist; the show has {K} content track(s)`;
- a 9th distinct track while 8 are tapped → `Busy` (`retry_after_ms: 1000`). Streams of an
  already tapped track share its buffer and never count twice.

Frames show the track's output after inserts and scope, scaled by its live opacity ×
intensity (exactly what it adds to the master), black while the track is stopped or muted.
The stream follows its track across recompiles, reorders and renames. Use `decimate` and
`rgb565` at 15 Hz for thumbnails (07 §12.3).

### Diagnostics numbering (E8)

Port and run numbers in every message are 1-based (targets and `ports/{index}` paths stay
0-based):
- `controller "{name}" port {P}: …` (all plan messages);
- `controller "{name}" port {P} run {R} overlaps controller "{name}" port {P} run {R}[ in
  universe {U} channel {C}]; the later run is not output` (or `both are sent to the same
  receiver`);
- `… port {P} run {R} is pinned at U{u}.{c}, leaving {gap} unused universe(s) after U{prev}`;
- `… port {P} run {R} reaches node {end} of the port limit {limit} (warning at 90%)`.

### Further deviations (engine)

10. **Session grid order:** `live.state.session` lists tracks with clip slots in mixer
    evaluation order, not document order; entries carry the track id.
11. **Track tap `Busy` carries no message** (`LuxError::Busy` has only `retry_after_ms`).
    **Closed in M1c-C1:** `Busy.message` names the resource on every refusal.
12. **A removed track's tap goes silent** (the protocol has no stream-ended notification);
    its buffer stays bound until the stream is closed. **Closed in M1c-C1:** the engine ends
    the tap with `stream.closed {reason: "target_removed"}` naming the track (`stream.closed.v1`);
    the Studio drops the tile and does not reopen it (real e2e `c1-graph.spec.ts`).
13. **Track taps on the GPU backend take turns** (resolved; was a known gap). The GPU mixer
    records a `GpuOp::Tap` before each content strip's composite (`MixerGpu::record_tapped`,
    `GpuStripTap`). `GpuShow` copies a wanted strip's planes into one of a fixed set of
    readback lanes (a `ReadbackRing` each, budget 64 MiB, at most one lane per content track).
    The whole strip is copied, not decimated by a kernel as §2 E7 planned; range and decimation
    are applied on the CPU like the CPU backend. When fewer lanes than tapped tracks exist,
    lanes serve the tracks in turn. Copies are paced at 30 Hz per lane and tagged with a
    per-lane epoch, so a copy that lands after its lane was rebound is dropped. The frame is
    scaled by opacity × intensity on the CPU after readback. A stopped or muted strip publishes
    black. Tests: the `gpu_show` lane units and
    `track_tap_a2.rs::track_tap_streams_one_tracks_output_on_the_gpu` (skips without an
    adapter; CI installs lavapipe).
14. **A live value sent just before a recompile installs can be dropped** (known gap): Render
    discards a `live.set` or `clip.launch` whose epoch is older than the program it is
    running. It was seen once under load. `clips_a2.rs` waits for the new epoch. The fix
    (Control re-sends live values when it installs a program) was not done in A2. **Closed in
    M1c-C1:** Control re-sends the values that raced the new epoch once Render acknowledges it
    (`live_a2.rs::set_during_recompile_lands`).

## 7. Integration status (both halves together)

Every in-scope §27.6 test runs against the real engine in `tests/real/` and against the mock in
`tests/e2e/`:

| Test | Real engine (`pnpm e2e:real`) |
|---|---|
| 1 mirror equals `doc.snapshot` | `a2.spec` exit 1 |
| 3 one undo entry in edit mode; none plus the live badge in show mode | `a2.spec` exit 3 |
| 4 drop mid-gesture: revert in edit mode, held in show mode | `a2.spec` exit 4 |
| 5 resume within the window, resync after it, idempotent `seq` | `a2.spec` exit 5 (short `--session-keep-s`; a retransmitted `seq` returns the same result and adds no history) |
| 6 preemption names the holder | `a2.spec` exit 6 ("Held by FOH editor") |
| 7 show lock switches the other client to Show | `perform.spec` "Show: the show lock refuses another client's edits …" |
| W7/W8 meters, clip launch, thumbnails | `a2.spec` W7, `perform.spec`, `clips.spec` (neon-garden, once with `--gpu off` and once on the GPU backend) |
| W9 1-based diagnostics | `patching.spec` (port limit and overlapping pinned run, exact engine strings) |

The real fixtures negotiate `binary.v1`, `presence`, `meters.v1`, `clips.v1` and `resume.v1`.
`LUX_REQUIRE_GPU=1` (set in CI, which installs lavapipe) makes the GPU runs fail instead of
falling back to the CPU. The mock's guardrail messages use the engine's exact 1-based strings.

Remaining known gaps: none of A2's; deviations 11 (`Busy` has no message), 12 (a removed
track's tap goes silent) and 14 (a live value racing a recompile) are closed in M1c-C1.

