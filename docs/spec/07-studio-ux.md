# 07 — Studio UI/UX

> **Status:** v0.2 draft, reconciled with `ERRATA-review-1.md` (normative; it overrides this file wherever they conflict). **Milestones:** the Studio has **no M0 content** (unified M0 scope, ERRATA E15); it starts in M1. **Depends on:** `00-architecture.md` (spine), `01-engine-runtime-api.md` (protocol, gestures, undo, streams), `02-node-graph.md` (descriptors, diagnostics, preview taps), `03-stage-mapping.md` (stage model, commands, PixelTable), `04-output-protocols.md` (device health, discovery, identify), `05-mixer-performance.md` (mixer, session, decks, modulation, mapping, cues), `06-arrangement-persistence.md` (timeline, automation, recording).
> **Owns:** `apps/studio` (Tauri 2 shell + React/TS front end), the remote/tablet web build, the design system (`apps/studio/src/design/`), and the opaque `ui` blobs in the Document (`Graph.ui`, `Track.ui`, `CueList.ui` …).
>
> The Studio is **a client** (spine principle 1). It holds no authoritative state, has no private channel to the engine (01 G3), and must stay usable over a LAN from a tablet. Every feature in this document is expressed as protocol calls defined in 01 (plus the small, explicitly listed additions in §25.3).

---

## Table of contents

1. Goals, non-goals, terminology
2. Process model and app shell (Tauri, sidecar, windows, web build)
3. Component architecture of `apps/studio`
4. State sync architecture (mirror, pending overlay, live bus, latency hiding)
5. Preview streams: transport, decoding, GPU upload
6. Workspace modes and overall layout
7. Visual design system (spine §16 hard requirement: tokens, elevation, glass, physical controls, glow, bloom, low-FX, acceptance tests)
8. Node editor (React Flow)
9. Stage editor (2D/3D)
10. 3D preview and output-faithful preview
11. Output/Patch mode (controllers, ports, universe map, identify, test patterns)
12. Session grid UX
13. Mixer UX
14. Deck layout UX
15. Arrangement / timeline UX
16. Mapping UX (MIDI/OSC/HID/keyboard learn, mapping browser)
17. Modulation UX
18. Cue lists and action macros UI
19. Show mode and the remote/tablet build
20. Onboarding and first run
21. Error surfacing and status
22. Accessibility, keyboard shortcuts, theming, i18n
23. Performance budgets and enforcement
24. Live-show edge cases and failure modes
25. Interfaces with other subsystems
26. Spine changes (status: folded into spine)
27. Testing strategy
28. Milestone breakdown
29. Open questions

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

| ID | Goal | Measured by |
|---|---|---|
| G1 | The UI never affects the show: a crash, freeze, slow network or slow GPU in the Studio has zero effect on output | UI-kill and UI-freeze chaos tests (§27.6) |
| G2 | 60 fps UI on a mid-range laptop (reference: Apple M1 8 GB; Intel i5-1240P/Iris Xe 16 GB) with a 1 M-pixel stage previewed (decimated stream) | Perf harness (§23) |
| G3 | Every interaction gives local feedback within one display frame (≤ 16.7 ms), even when the engine RTT is 50 ms (tablet over Wi-Fi) | Latency-injection tests |
| G4 | One codebase builds the desktop app (Tauri) and the browser/tablet app (static bundle served by the engine at `/`) | CI builds both |
| G5 | Premium-instrument visual language per spine §16 (acceptance criteria, not polish) | Design review checklist (§7.9) + screenshot goldens |
| G6 | Live-safe ergonomics: dangerous actions are guarded, safety actions are instant, state is never communicated by colour alone | Show-mode audit (§19.6), a11y audit |
| G7 | Discoverability: search palette for everything (nodes, commands, params, props, clips) | Usability tests |

### 1.2 Non-goals (for this spec)

* Engine semantics (01–06). Where the UI needs data the protocol does not yet provide, we list it as a request in §25.3 rather than inventing behaviour.
* AI behaviour (08). We define only the UI surfaces 08 needs (approval dialogs, branch diffs, prompt panels, co-pilot indicators) in §21.6 and §28.
* A light theme for the main Studio (spine §16: dark only by default). A high-luminance "Daylight" theme for outdoor tablets is an open question (§29 Q8).
* Native mobile apps. The tablet experience is the web build as a PWA.

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Shell** | The Tauri 2 process (Rust) hosting one or more webview windows. Manages the engine sidecar, native menus, file dialogs, window placement. |
| **Front end** | The React/TS application running in a webview (desktop) or browser (remote). |
| **Mirror** | The client-side copy of the Document's canonical JSON at a server revision (`rev`). Never edited locally. |
| **Pending overlay** | Locally predicted results of commands sent but not yet confirmed by a `doc.patch`. |
| **View doc** | `mirror ⊕ pending overlay`: what React renders. |
| **Live bus** | Non-React, typed-array store of live slot values, meters, transport, fed by binary streams and `live.state`. |
| **Workspace mode** | One of Stage, Content, Perform, Arrange, Output, Show (§6). |
| **Panel** | A dockable region (browser, inspector, preview, mixer, etc.). |
| **Tap** | An engine preview source (01 §10.8, 02 §8.9): master pixels, track pixels, node output, surface. |
| **Ghost** | Visual indicator of a hardware control position that has not yet picked up its parameter (05 §13.5 Pickup). |
| **Hold-to-confirm** | A press that must be held for a fixed time (default 800 ms) with a filling ring before it acts. |

---

## 2. Process model and app shell

### 2.1 Processes and windows

```
┌──────────────── lux-studio (Tauri 2 shell, Rust) ────────────────┐
│ SidecarManager · RuntimeFileWatcher · WindowManager · NativeMenu │
│ FileDialogs · Updater · CrashReporter (UI only) · DeepLinks      │
└──────┬───────────────────────┬─────────────────────┬─────────────┘
       │ webview (main)        │ webview (preview)   │ webview (detached panels…)
       ▼                       ▼                     ▼
   front end (React)       front end (viewport-only route)   front end (panel route)
       │  each webview owns its own WS connection (same client `instance` ULID,
       │  distinct `client_id`), so windows fail independently
       ▼
   lux-engine (sidecar, detached process group; 01 §2.1)  ◄── also reachable from browsers/tablets
```

* **Each window is an independent client.** A detached 3D preview on a second monitor has its own WebSocket and subscriptions. If the main window hangs, the preview window keeps rendering (and vice versa). Presence (01 §14.3) groups windows of one Studio instance by `client.instance`. (SC-07-6, folded into spine §3.)
* **Client kind.** Each window identifies itself in `session.hello` with 01's `ClientKind` (01 §6.5, the single definition, ERRATA E11): `Studio` for the desktop app windows, `StudioWeb` for the browser/tablet editor build, `StudioShow` for the route-split operator/show build (serde names `studio`, `studio-web`, `studio-show`). 07 does not declare its own kind list. Live ops from all three carry `SourceTag::Ui` (01 §5.3), stamped by the engine from `ClientKind`; the Studio never sets a `SourceTag` itself.
* The shell **never** talks to the engine except to (a) read the runtime discovery file (01 §2.3) and hand the URL + local owner token to webviews, (b) spawn/monitor the sidecar, (c) ask `GET /api/v1/health` for liveness. All app behaviour goes through the front end and the public protocol (01 G3).

### 2.2 Sidecar manager (Rust, `apps/studio/src-tauri/src/sidecar.rs`)

```rust
pub struct SidecarManager {
    runtime_file: PathBuf,                 // 01 §2.3 location per OS
    engine_bin: PathBuf,                   // bundled `lux-engine` (Tauri externalBin)
    state: Mutex<SidecarState>,            // non-RT process; a Mutex is fine here
    events: tokio::sync::broadcast::Sender<SidecarEvent>,
}

pub enum SidecarState {
    Probing,                               // reading runtime file, checking pid + /health
    Attached { url: Url, token: Secret, pid: u32, spawned_by_us: bool },
    Spawning { since: Instant },
    Restarting { attempt: u8, since: Instant },
    Failed { reason: SidecarError, last_log_tail: String },
    External { url: Url },                 // user connected to a remote engine; no local sidecar
}

pub enum SidecarEvent { Attached { url: Url }, Lost { code: Option<i32> }, Restarted { attempt: u8 }, SafeMode, Failed(SidecarError) }

#[tauri::command] async fn engine_endpoint(state: State<'_, SidecarManager>) -> Result<EndpointInfo, String>;
#[tauri::command] async fn engine_restart(state: State<'_, SidecarManager>, safe_mode: bool) -> Result<(), String>;
#[tauri::command] async fn engine_logs_tail(state: State<'_, SidecarManager>, lines: u32) -> Result<String, String>;

pub struct EndpointInfo { pub url: String, pub token: String /* local owner token; only to local webviews */, pub spawned_by_us: bool }
```

**State machine:**

```
Probing ──runtime file valid & pid alive & /health ok──► Attached{spawned_by_us:false}
Probing ──no file / stale──► Spawning ──/health ok within 10 s──► Attached{spawned_by_us:true}
Spawning ──timeout / exit──► Failed (show "Engine failed to start" with log tail + "Start in safe mode")
Attached ──process exit (code≠0) or /health fails 3× (1 s apart)──► Restarting{n}
Restarting ──n ≤ 3 within 120 s──► Spawning (engine itself decides safe mode via crash-loop, 01 §16.5)
Restarting ──n > 3──► Failed
any ──user "Connect to remote engine…"──► External
```

Rules:
* The engine is spawned **detached** (01 §2.1). Quitting the Studio does **not** stop the engine if outputs are armed or the transport is playing: the quit dialog offers "Quit Studio, keep show running" (default when armed) / "Stop engine and quit". With nothing armed the engine is stopped with `sys.shutdown`.
* The shell restarts a crashed engine only if it spawned it (`spawned_by_us`). An install engine (systemd) is never restarted by the Studio.
* Webviews get the token only through `engine_endpoint`; it is never put in a URL, `localStorage` or logs (01 §15.1).

### 2.3 Web build (remote/tablet)

* Same front end compiled with `PLATFORM=web`. Served by the engine at `/` (01 §11, `web_ui = true`). Requires `lux-api` (the WebSocket API), which first exists in M1 (01 SC-10: no network API in M0).
* `platform/web` replaces Tauri APIs: file dialogs → `<input type=file>` + HTTP upload (`POST /api/v1/assets`), native menus → in-app menu, multi-window → browser tabs, sidecar → none.
* Auth: a stored device token (from pairing, 01 §15.3) in IndexedDB (encrypted with a non-extractable WebCrypto key; this protects against casual exfiltration, not against a compromised browser profile — documented). If none: pairing screen asks for the 6-digit code.
* Route-level code splitting: `/show` and `/perform` load ≤ 400 KB gzipped JS (no React Flow, no timeline, no stage editor) so a tablet on weak Wi-Fi starts in < 3 s.
* PWA manifest + service worker caching **only static assets** (never API responses). Screen Wake Lock API while in Show mode (fallback: a muted looping video trick is **not** used; we show a "screen may sleep" hint instead).

### 2.4 Platform capability probe

Run once at startup; result in `useCaps()`; drives fallbacks (§5.6, §10.9).

```ts
export interface PlatformCaps {
  webgpu: boolean;                 // navigator.gpu && adapter obtained
  webgl2: boolean;
  offscreenCanvasWebgl: boolean;   // OffscreenCanvas.getContext('webgl2') in a worker
  offscreenCanvasWebgpu: boolean;
  imageDecoder: boolean;           // WebCodecs ImageDecoder
  videoDecoder: boolean;           // WebCodecs VideoDecoder (H.264 for surfaces, §5.4)
  backdropFilter: boolean;         // CSS backdrop-filter supported and not software-rendered
  sharedArrayBuffer: boolean;      // requires COOP/COEP; desktop: yes (Tauri headers), web: engine sends headers
  devicePixelRatio: number;
  gpuTier: 0 | 1 | 2 | 3;          // §23.3 heuristic micro-benchmark
  touchPrimary: boolean;           // (pointer: coarse)
  reducedMotion: boolean;
}
```

VERIFY per webview at M1 bring-up: WKWebView (macOS 13+) WebGPU/ImageDecoder/OffscreenCanvas-WebGL availability; WebKitGTK (Linux) WebGPU and WebCodecs availability (expected: absent or behind flags → WebGL2 + `createImageBitmap` paths); WebView2 (Windows, Chromium) expected full support.

---

## 3. Component architecture of `apps/studio`

### 3.1 Directory layout

```
apps/studio/
  src-tauri/                     # Rust shell: sidecar, windows, menus, dialogs, updater
  src/
    gen/                         # GENERATED, committed, CI-checked (01 §10.2)
      proto.ts                   #   lux-api::proto (specta)
      commands.ts                #   Command enum + subsystem command variants
      doc.ts                     #   canonical Document JSON types
      compat.ts                  #   02 §3.5 compatibility matrix as const data (§25.3 R7)
      curves.ts                  #   01 ParamMeta.curve to_norm/from_norm golden vectors
    design/
      tokens.ts                  #   THE ONLY source of colours/elevation/glow/radius/blur/motion (spine §16)
      tokens.css.ts              #   tokens → CSS custom properties (vanilla-extract)
      recipes.css.ts             #   elevation / bevel / well / glow / press recipes built only from tokens (§7.2–§7.4)
      glass/                     #   GlassPanel, GlassPopover, noise texture, inner-highlight, pre-blurred viewport backdrop
      glow/                      #   GlowChip, GlowDriver (engine data → glow, §7.4)
      widgets/                   #   Knob, Fader, Pad, ClipSlot, Meter, ValueField, ColorChip, Toggle, HoldButton …
      DesignSystemPage.tsx       #   living design-system page (route /design)
    client/
      EngineClient.ts            #   facade used by the app (rpc, commands, live ops, streams)
      net.worker.ts              #   owns the WebSocket; framing; binary demux; reconnect
      rpc.ts                     #   JSON-RPC ids, timeouts, error mapping (LuxError)
      streams.ts                 #   stream.open/close/update lifecycle, refcounting
      clock.ts                   #   engine clock model (offset, drift), beat estimator
    store/                       #   Zustand slices (§4.3)
    live/                        #   LiveBus (typed arrays, subscriptions, rAF scheduler)
    preview/
      lxb1.ts                    #   binary header parse + chunk reassembly (pure, unit-tested)
      decode.worker.ts           #   lz4 / delta-XOR (wasm), image decode (ImageDecoder / createImageBitmap)
      viewport.worker.ts         #   OffscreenCanvas three.js renderer (§10)
      thumbs/                    #   ThumbnailCache, tap scheduler (§8.6)
      pixelGeometry.ts           #   PixelTable geometry fetch/cache by (topo, geom) version
    views/
      shell/  stage/  graph/  session/  mixer/  decks/  arrange/  patch/  show/
      mapping/  modulation/  cues/  inspector/  browser/  diag/  history/  onboarding/  approvals/
    commands/                    #   UI action registry, shortcut resolver, search palette providers
    platform/                    #   tauri.ts | web.ts (dialogs, files, windows, storage)
    a11y/                        #   live-region announcer, focus manager, roving tabindex helpers
    i18n/                        #   ICU message catalogs (en first)
  tests/                         #   vitest unit, fast-check properties, Playwright e2e/visual
```

### 3.2 Technology choices (UI-internal)

| Concern | Choice | Why |
|---|---|---|
| Framework | React 19 + TypeScript (strict) | Spine §4 |
| Bundler | Vite | Fast HMR; workers + wasm first-class |
| State | Zustand (structure) + LiveBus (signals) | Spine §4 for structure; signals must bypass React (§4.6) |
| Immutable patching | immer `applyPatches` (patches converted from RFC 6902) | Structural sharing so selectors stay cheap |
| Styling | vanilla-extract (typed, zero-runtime CSS from `tokens.ts`) | Tokens are TS; no ad-hoc colours (lint rule bans hex literals outside `tokens.ts`) |
| Node editor | React Flow (`@xyflow/react`) | Spine §4 |
| 3D | three.js `WebGPURenderer` (auto-falls back to its WebGL2 backend); TSL for custom point material | Spine §4; one material code path for both backends |
| 2D timeline, meters, universe map | Canvas 2D (OffscreenCanvas where possible) | DOM cannot hold 10⁴–10⁵ elements at 60 fps |
| Graph layout | ELK.js in a worker (auto-layout, tidy) | Deterministic layered layout |
| Fuzzy search | in-house trigram + prefix scorer in a worker | Small, predictable ranking (§8.2) |
| lz4 | `lz4_flex` compiled to wasm (same crate as engine) | Bit-exact with engine; one implementation |
| Widget stories | Ladle | Visual goldens per widget state |
| Testing | vitest, fast-check, Playwright (+ axe-core) | §27 |

### 3.3 Thread model in the front end

| Thread | Owns | Must not |
|---|---|---|
| **Main (React)** | DOM, React tree, Zustand store, input handling, command dispatch, Canvas 2D panels that are cheap | Parse large binary frames, decompress, decode images, run three.js for the main viewport when OffscreenCanvas is available |
| **Net worker** | WebSocket, JSON text pass-through (as strings), binary header parse + chunk reassembly + routing, reconnect/backoff, ping RTT | Touch DOM; parse JSON-RPC bodies (main does; strings are cheap to post) |
| **Decode worker(s)** (1–2) | lz4/delta decompression (wasm), JPEG/WebP decode to `ImageBitmap`, H.264 `VideoDecoder` (M3+) | Hold more than 2 frames per stream (drop-oldest) |
| **Viewport worker** (one per 3D view) | `OffscreenCanvas` + three.js scene, pixel colour/position GPU buffers, camera, bloom | Block on main |
| **Layout/search worker** | ELK layout, fuzzy index, RDP thinning of drawn automation | — |

Messages between threads use **transferable `ArrayBuffer`s**; no structured clone of large data. With `SharedArrayBuffer` available (COOP/COEP), the LiveBus value arrays are shared between net worker and main (written by net worker, read by main in rAF) to avoid a post per frame.

### 3.4 Data flow overview

```
                         ┌──────── net.worker ───────────────────────────────────────┐
 engine ══ WS ══════════►│ text frame ─────────────────────────────► post(string) ───┼──► main: rpc.dispatch
                         │ binary LXB1 → header → reassemble chunks → route by kind:  │
                         │   pixels  ─────────────────────────► decode.worker ───────┼──► viewport.worker (GPU upload)
                         │   node_tap/surface ────────────────► decode.worker ───────┼──► main: ThumbnailCache (ImageBitmap)
                         │   values/meters/audio ─────────────► SAB write / post ────┼──► main: LiveBus
                         └────────────────────────────────────────────────────────────┘
 main: rpc.dispatch
   doc.patch / doc.reset / diag / ctl.slots / devices / presence / history.changed ──► Zustand slices
   live.state / engine.status / health / telemetry                                  ──► LiveBus (+ coarse Zustand mirror)
 user input ──► UI action ──► EngineClient: cmd.apply | live.set | gesture.* | clip.launch …
                          └─► pending overlay (predictable ops) / local echo (gestures)
```

---

## 4. State sync architecture

### 4.1 Principles

1. **The engine is the source of truth** (spine §2.1). The client never "decides" a document state; it mirrors patches.
2. **React renders structure; rAF renders signals.** Document structure (nodes, tracks, props) flows through Zustand and React. High-rate signals (live values, meters, pixel colours, playhead) flow through the LiveBus and are drawn imperatively in `requestAnimationFrame` without React re-renders.
3. **Local feedback first, confirmation second.** Every gesture echoes locally in the same frame. Document edits either predict (whitelisted ops) or show a "pending" visual until confirmed.
4. **Convergence is guaranteed by construction:** the rendered view is always a pure function `view = f(mirror@rev, pending[], localGestures)`; dropping `pending` and gestures always yields exactly the server state.

### 4.2 Connection state machine

```ts
export type ConnState =
  | { kind: 'idle' }
  | { kind: 'connecting'; attempt: number; nextRetryAt?: number }
  | { kind: 'handshaking' }
  | { kind: 'auth_required'; method: 'pairing' | 'token' }
  | { kind: 'incompatible'; serverMajors: number[] }
  | { kind: 'syncing'; phase: 'snapshot' | 'subscriptions' | 'streams' }
  | { kind: 'live'; rev: DocRev; epoch: number; rttMs: number }
  | { kind: 'resyncing'; reason: 'gap' | 'lag' | 'reset' | 'resume_failed' }
  | { kind: 'reconnecting'; since: number; attempt: number; resumable: boolean };
```

```
idle ─connect─► connecting ─ws open─► handshaking ─hello ok, resume "ok"────────────► live (replayed patches)
                                        │            ─hello ok, no resume / resync─► syncing ─► live
                                        ├─ -32001 Unauthorized ─► auth_required ─pair ok─► connecting
                                        └─ -32013 VersionMismatch ─► incompatible (terminal; show upgrade help)
live ─ doc.patch base_rev ≠ rev (unfiltered gap) ─► resyncing(gap) ─ doc.snapshot ─► live
live ─ doc.reset{lag|…} ─► resyncing ─► live
live ─ ws close / 3 missed pongs ─► reconnecting ─► connecting (backoff 250 ms ×2 → max 5 s, jitter ±20 %)
reconnecting ─ session kept (≤ 60 s, 01 §10.9) ─► hello{resume} ─► live | resyncing(resume_failed)
```

* **During `reconnecting` the UI stays navigable but sends nothing new** (see the queued-input rule below). It shows a non-modal banner ("Reconnecting… show is unaffected"), freezes meters at their last value with a hatched overlay, and keeps the 3D preview showing the last frame with a "stale" badge.
* **Queued input while disconnected:** live ops are **dropped** (a fader moved during a disconnect must not jump the rig seconds later). Document commands already sent but unacknowledged are retransmitted on resume with the same `seq` (01 §6.1 rule 4, idempotent). New document edits are refused with an inline hint.
* Subscriptions are declared, not imperatively managed: `SubscriptionManager` holds the desired set (refcounted by mounted views) and re-establishes it after every (re)connect.

### 4.3 Zustand slices

```ts
// store/index.ts — one store, sliced; every slice is serializable for debugging (except Maps)
export interface StudioState {
  conn: ConnSlice;            // ConnState, server info, role, permissions, limits, features
  doc: DocSlice;              // mirror + pending overlay → view (§4.4)
  diag: DiagSlice;            // diagnostics by epoch, indexed by DocPath / NodeId / ControllerId
  slots: SlotsSlice;          // epoch, path → SlotId, SlotId → path, ParamMeta cache
  devices: DevicesSlice;      // DeviceHealth by ControllerId, discovered devices, conflicts (04)
  presence: PresenceSlice;    // other clients, their selections/views/gestures
  history: HistorySlice;      // can_undo/redo, top label/origin, list (lazy)
  status: StatusSlice;        // EngineStatus, Health (coarse, ≤ 2 Hz), safe mode, show lock, armed, blackout
  approvals: ApprovalSlice;   // pending approval.request items (01 §13.6)
  ui: UiSlice;                // workspace mode, panel layout, selection, focus, modals, toasts (local only)
  prefs: PrefsSlice;          // persisted per user (§4.9)
}

export interface DocSlice {
  rev: DocRev;
  mirror: CanonicalDoc;                 // exact server JSON at `rev` (immer-frozen)
  pending: PendingOp[];                 // ordered by local seq
  view: CanonicalDoc;                   // derived: mirror ⊕ pending (recomputed on change)
  applyServerPatch(p: DocPatchMsg): 'ok' | 'gap';
  resetFromSnapshot(rev: DocRev, doc: CanonicalDoc): void;
}

export interface PendingOp {
  seq: number;                          // envelope seq (01 §6.3); matched against patch origin (§25.3 R1)
  sentAt: number;
  label: string;
  predict?: (draft: Draft<CanonicalDoc>) => void;   // present only for predictable ops (§4.5)
  ghost?: GhostSpec;                    // for structural ops: what to draw as "pending" (dashed node/edge/prop)
  status: 'sent' | 'failed';
  error?: LuxError;
}
```

**Selectors** are memoized by structural identity (`useStore(s => s.doc.view.tracks[id])`). Because immer keeps unchanged subtrees identical, a patch to one node re-renders only components selecting that node.

### 4.4 Applying patches

```text
fn applyServerPatch(msg):
    if msg.base_rev != state.rev and !msg.filtered_gap_ok: return 'gap'   // → resyncing(gap)
    immerPatches = msg.ops.map(rfc6902ToImmer)       // "/tracks/01J…/mixer/opacity" → ["tracks","01J…","mixer","opacity"]
    mirror' = applyPatches(mirror, immerPatches)      // structural sharing
    rev' = msg.rev
    if msg.origin.client == me:
        pending' = pending.filter(op => op.seq > msg.origin.seq)   // confirmed (and any older, implicitly confirmed)
    view' = pending'.isEmpty ? mirror' : produce(mirror', d => pending'.forEach(op => op.predict?.(d)))
    commit {mirror', rev', pending', view'} in ONE store set()  // one React render pass
```

* **Patch batching:** patches arriving within one animation frame are applied in one `set()` (net worker forwards text frames immediately; main thread queues them and flushes at the start of the next rAF, before LiveBus drawing). This caps React work at ≤ 1 commit per frame even at the server's 60 patches/s.
* **Large snapshot:** `doc.snapshot` responses (up to 16 MiB) are parsed with `JSON.parse` on the **net worker** and posted as a structured clone (one-time cost ~50–150 ms for 16 MiB; acceptable during `syncing`, with a progress indicator). Normal patches are parsed on main (small).
* **Filtered subscriptions:** the main window subscribes unfiltered. Detached panel windows subscribe with `filter.prefixes` (e.g. a mixer window: `/tracks`, `/buses`, `/master`) and accept `filtered: true` rev jumps (01 §10.5).
* **Invariant UI-P1:** after any sequence of patches, `mirror` equals `doc.snapshot@rev` (property-tested with the engine's patch generator, §27.3).

### 4.5 Pending overlay: what is predicted

01 Q2 recommends no client-side prediction of document edits in M1–M2. We refine it: **predict only ops whose result is a pure, local function of the op itself** (no server-generated data, no cascades, no validation that could clamp differently), and show everything else as a *ghost* until confirmed. Rejected or clamped results are corrected by the confirming patch within one RTT.

| Op | Predicted? | Local behaviour until confirmed |
|---|---|---|
| `Set` on a scalar/bool/enum/string/colour property (rename, colour, flags, param default after gesture end) | **Yes** (`predict` writes the value; L3 clamp is mirrored client-side from `ParamMeta.range`) | Value shown immediately |
| `GraphCommand::MoveNodes` | **Yes** | Nodes stay where dropped |
| `StageCommand::SetTransform` during/after a gizmo drag | **Yes** (transform only; pixel positions are re-derived locally for the preview, §9.4) | Prop stays where dropped |
| Automation `SetPoints` from drawing | **Yes** (points replaced in range; thinning done client-side so prediction == command) | Curve shown immediately |
| `AddNode`, `Connect`, `Disconnect`, `RemoveNodes`, `PasteGraphFragment` | No — **ghost** (client-supplied IDs, 01 §6.1 rule 3) | Dashed outline node/edge at final position; becomes solid on confirm; on failure fades out with a toast |
| `AddProp`, `DuplicateEmitters`, `PatchRun`, `AutoPatch` | No — ghost | Dashed prop / dashed run segment |
| `RemoveProp`, `RemoveClips`, `RemoveTrack` | No — ghost (faded 40 % with strike-through) | Removed on confirm |
| Anything with server-derived results (Import, GroupIntoSubgraph, ApplyLayoutPreset, CommitTake, MakeUnique) | No — spinner on the invoking control | Result appears with the patch |

* **Timeout:** a pending op not confirmed within `max(2 s, 10 × RTT)` is marked `failed?` (amber) and a `doc.get` on its path reconciles. Retransmission is the net layer's job (idempotent `seq`).
* **Error:** `ValidationFailed`/`Conflict`/`ShowLocked`/`Forbidden` → drop the op from `pending`, keep the mirror, show an inline error at the originating control + toast with the reason (`ValidationReason` rendered via i18n).
* **Invariant UI-P2:** `pending` is empty ⇒ `view === mirror` (reference-equal).

### 4.6 Live values: `LiveBus`

Faders, knobs, meters and anything driven by ControlState are **not** in Zustand.

```ts
export class LiveBus {
  epoch = 0;
  resolved = new Float32Array(0);    // per SlotId, scalar component (vec slots: side table)
  liveMask = new Uint32Array(0);     // bit per slot: live override active (01 Readback.live_mask)
  vec = new Map<number, Float32Array>(); // SlotId → [4] for vector/colour slots
  meters: MeterView | null = null;   // decoded per meters.layout (01 §10.8)
  transport: TransportModel;         // §4.8
  session: SessionModel;             // per-track play/queued/pending (from live.state)
  local = new Map<number, LocalOverride>(); // SlotId → value held by a local gesture (wins for display)
  subscribe(slot: number, cb: () => void): Unsubscribe;   // fired in rAF batches, not per message
  read(slot: number): number;        // local override if present, else resolved
}

export interface LocalOverride { value: number; gesture: string; since: number; settleUntil?: number }
```

* Sources: `values` stream (01 §10.8 kind 4: changed slots + 2 s keyframes), `meters` stream, `live.state` (transport, session grid, live overrides list), `audio` stream.
* `useSlotValue(path)` = `useSyncExternalStore` bound to a **rAF-throttled** subscription; components that animate continuously (meters, rings) instead register an imperative `draw(ctx)` callback with the `FrameScheduler` and never re-render.
* **Epoch changes** (`ctl.slots` notification): the slot index map is rebuilt; subscriptions keyed by `ParamPath` are re-resolved; values for unresolved paths read `NaN` and widgets show "—" (e.g. a deleted node's knob in a still-open inspector).

### 4.7 Gestures (edit vs show mode) from the client's side

Implements 01 §5.5 / §6.6.

```ts
type GestureState =
  | { kind: 'idle' }
  | { kind: 'active'; id: string; paths: string[]; start: number[]; last: number[]; mode: 'edit' | 'show'; owned: boolean[] }
  | { kind: 'preempted'; id: string; by: ClientId; path: string }
  | { kind: 'ending'; id: string; commit: boolean };
```

```
pointerdown on Fader(path):
   id = ulid(); LiveBus.local.set(slot, {value: current, gesture: id})
   if session mode == edit: send gesture.begin{gesture:id, paths:[path]}   (fire-and-forget; reply owned[]/preempted[] handled async)
   state = active
pointermove:
   v = widget.valueFromPointer(); LiveBus.local[slot].value = v           // drawn this frame
   LiveSender.queue(path, v)                                               // coalesced; flushed once per rAF as ONE
                                                                           // live.set {items:[…]} JSON-RPC notification
pointerup:
   flush LiveSender; if edit: send gesture.end{gesture:id, commit:true, final:{path: v}}
   LiveBus.local[slot].settleUntil = now + max(300 ms, 2 × RTT)            // hold display until readback agrees
   when values stream reports |resolved − v| < ε or settleUntil passes: delete local override
Escape during drag (edit): gesture.end{commit:false}; local override dropped; value snaps back (animated 120 ms)
gesture.preempted{path, by}: stop sending for path; local override dropped; widget shows holder's avatar for 2 s
```

* **Send rate:** at most one `live.set` notification per animation frame per window (all moved paths in `items`), i.e. ≤ 60/s ≪ `limits.rate.live_per_s` (default 2000).
* **Multi-touch:** each pointer id owns its own gesture; two faders moved with two fingers send one `live.set{items:[a,b]}` per frame.
* **Wheel / keyboard nudges** (no pointerdown): treated as an implicit gesture with an 800 ms idle timeout before `gesture.end{commit:true}` (edit mode), so 10 wheel ticks make one undo entry (01 §6.6 coalescing also helps).
* **Where the values land (engine side, for orientation only):** `live.set` becomes `ControlEvent::SetSlot` into `RtState.slots` (01 §5.3, the only live-value store, ERRATA E6); a committed edit-mode gesture is a `Set` command whose value reaches Render as `ControlEvent::SetDocValue` → `SlotState.doc_value` (ERRATA E5). The Studio addresses everything by `ParamPath`; it never sees `SlotId`-level plumbing beyond the `ctl.slots` index map used by the LiveBus.
* **Automated params in edit mode:** the UI does nothing special; 06 SA-7 writes a breakpoint on commit. The widget shows the automation glyph and, after commit, the new point flashes in the timeline if visible.

### 4.8 Clock model and latency hiding

Engine-driven animations (playhead, clip progress rings, quantized-launch blinking, LFO shape cursors) are **interpolated locally** at 60–120 fps from ≤ 30 Hz engine updates.

```ts
export class EngineClock {                 // client/clock.ts
  // offset: engine MonoNs ≈ performance.now()*1e6 + offsetNs; estimated from sys.ping {t} → {t, server_ns}
  private offsetNs = 0; private driftPpm = 0;
  update(sample: { t0: number; t1: number; serverNs: bigint }) { /* NTP-style: keep the min-RTT sample of the last 8; EWMA drift */ }
  nowEngineNs(): number;
}

export class TransportModel {
  // last authoritative snapshot: live.state.transport, i.e. 06's TransportSnapshot (06 §7.2, the single
  // transport owner, ERRATA E1) plus `at_ns` and f64 `beat` (§25.3 R5, accepted in 01 §10.4)
  beat = 0; bpm = 120; playing = false; atNs = 0; timeSig = { num: 4, den: 4 };
  beatNow(clock: EngineClock): number {
    if (!this.playing) return this.beat;
    return this.beat + (clock.nowEngineNs() - this.atNs) * this.bpm / 60e9;
  }
  onSnapshot(s: TransportSnap) {
    // Snap if error > 1/16 beat, else slew over 100 ms (no visible jitter from network delay variance)
  }
}
```

* Ping every 2 s (`sys.ping`), RTT shown in the top bar's Engine chip in a fixed 5-character slot ("1 ms" … "99 ms"); `rtt ≥ 100 ms` reads "99+ms" in the warn (amber) state, the exact value in the tooltip. A changing RTT never changes the chip's width.
* **Top bar layout:** the safety cluster (Safe/Armed, ARM, BLACKOUT, PANIC) is anchored to the bar's right edge outside the flexible row, so its position depends on the viewport width only, never on chip values, the project name, presence or the bar's fit level. The row degrades by measured levels (values → mode menu → compact transport → LED only → minimal); a level is taken as soon as the row overflows and given back only with ≥ 24 px to spare (hysteresis), so a value at the edge cannot make the row flap.
* **Blink phase-locking:** a queued clip blinks at its quantization grid using `beatNow()`, so blinking in the Studio, on a tablet and on the controller LEDs (05 §13.7, which uses readback beat) agree within one display frame on LAN.
* **Countdown:** pending launch "in 3 beats" text uses `pending.at_beat − beatNow()` (05 §9.3, which computes launch beats from 06's `snapshot.beat_at()` and `snapshot.time_sig`).
* **Transport controls** send 06's `TransportOp` (06 §7.3; 01 §5.4 references it) through `transport.*`; tap, nudge, Link and MIDI-clock input semantics are 05's (05 §8), the tempo source shown in the top bar is 06's `TransportSource` {Internal, AudioFollow, AudioRef, Link, MidiClock, Timecode(kind)}. The stop button's behaviour follows the single stop-semantics table in 06 §7.4 (session clips keep running unless `stop_stops_clips`; arrangement tracks per `arrangement_stop`), and the Studio shows the resulting state from the snapshot rather than predicting it.

### 4.9 Persistence of UI state

| Data | Where | Why |
|---|---|---|
| Node positions | `NodeInstance.pos` (02, in Document) | Remote UIs must agree |
| Graph comments, frames (groups/backdrops), wire reroute points, collapsed state | `Graph.ui` (schema `luxgraph/ui-graph@1`, §8.10) | Shared, part of the content |
| Track UI hints (lane heights, folded, `layout = "decks"`) | `Track.ui` / `CueList.ui` | Shared by 05 convention |
| Camera bookmarks | `Stage.views` (03 §4.3) for shared; prefs for personal | Shared bookmarks are content |
| Panel layout, workspace per mode, zoom levels, last selection, theme, low-FX | `prefs` in app data (desktop: Tauri store; web: IndexedDB), keyed by user + project id | Per user, never in project (no diff noise) |
| Viewport of graphs, timeline scroll | prefs | Per user |

`ui` blobs are written via `Set` commands with `undo: Record` when the user edits them (comments, frames); viewport-like data never goes into the Document.

**Project `.user/` directory (ERRATA E18, SC-06-5 amendment).** 06 §16.1 lists `.user/` as optional, unversioned and non-Document. The Studio decides **not to use it**: per-user presentation state stays client-local in prefs (SC-07-2, folded into spine §2), so opening the same project from two machines or two users never produces conflicting files, zips stay deterministic and git status stays clean. The Studio never reads or writes `.user/`; if a future feature needs project-portable personal state, it is exported explicitly ("Export my layout…") rather than written there silently.

---

## 5. Preview streams: transport, decoding, GPU upload

### 5.1 Stream catalogue used by the Studio

| Stream (01 §10.8 kind) | Opened by | Params (typical) | Consumer |
|---|---|---|---|
| `pixels` tap 0 (master, sRGB8) | 3D/2D stage preview | `rate_hz 30` (60 local if `gpuTier ≥ 2`), `format rgb8`, `encoding delta_lz4`, `decimate` per §5.5 | Viewport worker |
| `pixels` tap 1 (post-pipeline wire values) | Output-faithful preview (M3, until R4 exists), patch view "wire" debug | `rgbw8`, range = selected device's pixels | Viewport / patch canvas |
| `pixels` tap 2 (track N) | Deck previews, clip/track live thumbnails, solo-preview | `rate_hz 15`, `decimate 4`, `rgb565` | Thumbnail rasterizer (§12.3) |
| `node_tap` | Node thumbnails, inspector "big preview" | `w×h 128×72` (thumb) / `480×270` (big), `codec jpeg`, `rate_hz ≤ 15` | ThumbnailCache |
| `surface` | Surface/projector preview, warp editor | `codec jpeg` (M1–M2), `h264` (M3+, §5.4) | Surface panel |
| `values` | Any visible live widget | `rate_hz 30` | LiveBus |
| `meters` | Mixer, deck view, top bar | `rate_hz 30` | LiveBus |
| `audio` | Audio panel, modulator cards | `rate_hz 30` | LiveBus |
| `telemetry_frames` | Performance overlay / profiler (opt-in) | `rate_hz 10` | Perf panel |

All streams are **refcounted by mounted consumers** (`useStream(spec)`): identical specs share one engine stream; unmounting the last consumer closes it after a 2 s grace (avoids open/close churn when switching tabs). The engine fills only taps with subscribers (01 §10.8), so closing streams directly saves engine work.

### 5.2 LXB1 reassembly (net worker)

```ts
// preview/lxb1.ts — pure; exhaustively unit-tested against Rust-generated golden frames (§27.2)
export interface Lxb1Header {
  kind: number; flags: number; streamId: number; seq: number; epochLo: number;
  frameTimeNs: bigint; payloadLen: number; chunkIndex: number; chunkCount: number;
}
export const HEADER_LEN = 32;
export function parseHeader(dv: DataView): Lxb1Header | Lxb1Error;   // magic 'LXB1', little-endian, bounds-checked

class Reassembler {   // one per stream_id
  // Keeps at most ONE frame in assembly. A chunk with a different seq discards the partial frame (counted).
  // Rejects chunkCount > 64 (32 MiB / 1 MiB max chunk, 01 §10.1) and payloadLen > 1 MiB per chunk.
  push(h: Lxb1Header, payload: Uint8Array): AssembledFrame | null;
}
```

* **Seq gaps** increment `dropped` per stream (shown in the perf overlay). For `delta` frames, a gap since the last keyframe makes subsequent deltas undecodable: the decoder discards deltas until the next keyframe and asks for one via `stream.update {force_keyframe: true}` (§25.3 R3), rate-limited to 1/s. Until then the viewport keeps the last good frame (marked stale after 500 ms).
* **Epoch check:** a pixels frame whose `epochLo` differs from the current pixel geometry's epoch is held (max 1) until the geometry for that epoch is loaded (§5.3), then applied; frames with a length mismatch are dropped, never partially applied.

### 5.3 Pixel geometry (positions) for the preview

Colours stream continuously; **positions change rarely** (`GeometryVersion`, 03 §8.4) and are fetched as a binary blob.

* On `stage.layout` notification `{epoch, topo_version, geom_version, len}` (§25.3 R2), `PixelGeometryCache` checks IndexedDB/memory for `(project, topo, geom)`; if absent it fetches `GET /api/v1/stage/pixel-geometry?topo=…&geom=…&fields=pos,emitter,flags` (§25.3 R2) — `application/octet-stream`, layout:

| Offset | Content |
|---|---|
| 0 | magic `LXPG`, u16 version=1, u16 flags |
| 8 | u64 topo_version, u64 geom_version, u32 len, u32 emitter_count |
| 32 | `f32[len×3]` positions (metres, world, 03 §3 axes) |
| … | `u32[len]` emitter index (only if `fields` contains `emitter`) |
| … | `u8[len]` flags (03 `PixelFlags`) |
| … | emitter table: `emitter_count × {u32 first, u32 len, f32 bulb_m, u32 color_rgb, u32 kind}` |

* 1 M pixels ≈ 12 MB pos + 4 MB emitter + 1 MB flags; transferred once per geometry change (with `Content-Encoding: zstd` when the client advertises it). Geometry-only changes during a prop drag are **not** refetched per tick: the client predicts positions locally (§9.4) and refetches once the drag gesture ends and the engine's `geom_version` settles (debounce 250 ms).
* The viewport worker uploads positions once into a GPU storage/vertex buffer; colours update per frame.

### 5.4 Decoding paths

| Payload | Primary path | Fallback | Notes |
|---|---|---|---|
| pixels raw | no decode (transfer to viewport worker) | — | |
| pixels lz4 / delta_lz4 | wasm `lz4_flex` decompress into a reusable buffer; delta: XOR against keyframe buffer (wasm SIMD) | JS lz4 (slow path, warn) | Buffers are pooled: 3 per stream (keyframe, current, in-flight) |
| node_tap / surface jpeg/webp | WebCodecs `ImageDecoder` → `VideoFrame` → `createImageBitmap` | `createImageBitmap(new Blob([bytes]))` in worker | Both off-main-thread |
| surface h264 (proposed codec 4, M3+, §25.3 R6) | WebCodecs `VideoDecoder` (Annex B, low-latency `optimizeForLatency: true`), output `VideoFrame` → `copyTo` / texture | JPEG stream (server falls back when client lacks `videoDecoder`) | For large remote surface previews only; local Studio uses JPEG |
| values / meters / audio | DataView reads into LiveBus arrays | — | |

**Pixel formats → GPU:**

| Format (01) | WebGPU path | WebGL2 path |
|---|---|---|
| rgb8 | `array<u32>` storage buffer of the raw bytes; shader extracts byte `3i+c` | `RGB8` texture `2048 × ceil(N/2048)`, `UNPACK_ALIGNMENT = 1`, `texSubImage2D` |
| rgb565 | `array<u32>` (2 px per word), shader unpacks | `RGB565` texture with `UNSIGNED_SHORT_5_6_5` |
| rgbw8 | `array<u32>` (1 px per word) | `RGBA8` texture (W in A) |
| rgb16f | `array<u32>` (`unpack2x16float`) | `RGB16F` texture with `HALF_FLOAT` |

No per-pixel JavaScript loop exists anywhere on the preview path: bytes go from the socket to the GPU with at most one wasm pass (decompress/XOR).

### 5.5 Decimation and adaptive quality

Requested stream parameters are chosen by the `PreviewQualityController`:

```text
inputs: N (pixels), visible pixel count (frustum culled estimate), on-screen density (pixels per screen px),
        link (local | LAN | WAN by RTT and measured throughput), gpuTier, window visibility, power (battery)
rate:     local & gpuTier≥2 → 60; local → 30; LAN → 30; tablet/WAN → 15; hidden window → 0 (close stream)
decimate: d = max(1, ceil(N_visible_needed / budget)), budget = { tier3: 2M, tier2: 1M, tier1: 300k, tier0: 100k } points
          where N_visible_needed accounts for density: if ≥ 4 pixels map to one screen pixel, d ×= 2 (repeat)
format:   local → rgb8; LAN → rgb8 + delta_lz4; WAN/tablet → rgb565 + delta_lz4
range:    when zoomed onto a subset of props (≥ 80 % of view covered by ≤ 20 % of emitters), request only their
          contiguous index ranges (one stream per merged range, max 4) at d = 1
hysteresis: change params at most every 2 s; never during a pointer gesture
```

The engine's own bandwidth step-down (01 §10.8) composes with this: the client shows the effective parameters (from frame headers) in the preview corner (`30 Hz · 1/2 · rgb565`).

### 5.6 Fallback matrix

| Capability missing | Effect |
|---|---|
| WebGPU | three.js WebGL2 backend; same TSL material; point budget tier lowered by one |
| OffscreenCanvas WebGL/WebGPU in worker | Viewport renders on main thread; pixel upload still uses transferred buffers; budget tier lowered by one; UI animations reduced to protect frame time |
| ImageDecoder | `createImageBitmap(Blob)` in worker |
| SharedArrayBuffer | LiveBus updates posted per stream message (≤ 30/s per stream) |
| backdrop-filter / low GPU tier | "low-FX" glass (§7.6) |
| wasm SIMD | scalar wasm build |

---

## 6. Workspace modes and overall layout

### 6.1 Shell layout (all modes except Show)

```
┌──────────────────────────────────────────────────────────────────────────────────────────────┐
│ TOP BAR  [≡] Project ▾ │ Mode tabs: Stage · Content · Perform · Arrange · Output │ ◀▶■● 128.00 TAP  │
│          Link●3  1.1.1  │ BTA⟲ │ health chips (render · output · devices · audio) │ ARM │ BLACKOUT │ PANIC │
├────────────┬───────────────────────────────────────────────────────────────┬─────────────────┤
│ BROWSER    │ MAIN VIEW (mode-specific)                                     │ INSPECTOR       │
│ (library:  │                                                               │ (selection-     │
│  nodes,    │                                                               │  driven:        │
│  presets,  │                                                               │  params, mod    │
│  clips,    │                                                               │  routes,        │
│  props,    │                                                               │  mappings,      │
│  media,    │                                                               │  diagnostics)   │
│  devices)  ├───────────────────────────────────────────────┬───────────────┤                 │
│            │ DOCK (tabs: Mixer · Clip · Graph · Modulators │ PREVIEW (PiP) │                 │
│            │       · Automation · Diagnostics · History)   │  3D/2D stage  │                 │
├────────────┴───────────────────────────────────────────────┴───────────────┴─────────────────┤
│ STATUS BAR  conn ● 2 ms │ epoch 214 · compiling… │ render 4.1/16.7 ms │ out 41 dev ✓ 2 ⚠ │ CPU/GPU │ clients 3 │
└──────────────────────────────────────────────────────────────────────────────────────────────┘
```

* **Always visible (every mode, including collapsed layouts and the tablet build):** connection state, BLACKOUT, PANIC, ARM state, transport play state. These live in the top bar and are never covered by popovers (z-order token `elevation.safety` above all panels and modals).
* **Panels** are dockable (left/right/bottom/floating/detached window). Each mode stores its own panel layout in prefs. `Ctrl+\`` toggles all side panels ("focus view").
* **The preview PiP** follows the user across modes (except Stage, where the main view *is* the preview). It can be detached to another window/monitor (§2.1).

### 6.2 Modes

| Mode | Shortcut | Main view | Default dock tabs | Primary tasks | Density |
|---|---|---|---|---|---|
| **Stage** (Build) | `Ctrl+1` | Stage editor 3D/2D (§9) | Props list · Canvases · Diagnostics | Place/draw props, groups, canvases, surfaces, import | High |
| **Content** (Graph) | `Ctrl+2` | Node editor (§8) | Graph presets · Clip · Modulators | Build content/effect graphs, shaders, presets | High |
| **Perform** (Session) | `Ctrl+3` | Session grid (§12) or Deck layout (§14) per `Track.ui.layout` | Mixer (§13) · Clip · Modulators · Cues | Launch clips/scenes, mix, modulate, map | Medium |
| **Arrange** (Timeline) | `Ctrl+4` | Timeline (§15) | Mixer · Automation · Clip | Arrange, automate, record, timecode | High |
| **Output** (Patch) | `Ctrl+5` | Patch view (§11) | Devices · Universe map · Power | Controllers, ports, discovery, identify, test, calibration | High |
| **Show** | `Ctrl+6` / `F11` | Show surface (§19) | — | Run the show safely | Low, large targets |

Switching modes never changes engine state. Selection is shared across modes where meaningful (selecting a prop in Stage selects it in Output's patch view; selecting a clip in Perform opens its graph in Content).

### 6.3 Selection model

```ts
export type SelRef =
  | { k: 'prop'; id: PropId } | { k: 'fixture'; id: FixtureId } | { k: 'group'; id: GroupId }
  | { k: 'node'; graph: GraphId; id: NodeId } | { k: 'edge'; graph: GraphId; id: EdgeId }
  | { k: 'track'; id: TrackId } | { k: 'clip'; id: ClipId } | { k: 'slot'; track: TrackId; scene: number }
  | { k: 'tlclip'; id: TlClipId } | { k: 'lane'; id: LaneId } | { k: 'points'; lane: LaneId; idx: number[] }
  | { k: 'controller'; id: ControllerId } | { k: 'port'; controller: ControllerId; port: number }
  | { k: 'param'; path: ParamPath } | { k: 'modulator'; id: ModulatorId } | { k: 'mapping'; id: MappingId };

export interface Selection { primary: SelRef | null; items: SelRef[]; context: WorkspaceMode }
```

* The inspector renders the primary item; multi-selection shows common params (mixed values shown as "—", editing sets all in one envelope).
* Selection is published via `presence.set { selection }` (debounced 200 ms); other clients' selections render as coloured outlines with their avatar initial.

### 6.4 Command registry, search palette, context menus

Every user action is a registered `UiAction` (used by menus, shortcuts, palette, show-mode buttons, and tests):

```ts
export interface UiAction {
  id: string;                          // 'graph.addNode', 'session.launchScene', 'output.blackout'
  label: MessageId;
  group: 'file' | 'edit' | 'view' | 'graph' | 'stage' | 'session' | 'mixer' | 'arrange' | 'output' | 'safety' | 'help';
  when?: (ctx: ActionCtx) => boolean;  // enablement (mode, selection, permissions, show lock)
  run: (ctx: ActionCtx, args?: unknown) => void | Promise<void>;
  defaultKeys?: KeyChord[];            // §22.2
  danger?: 'none' | 'confirm' | 'hold';// §19.4
  permission?: Permission;             // hidden/disabled when the role lacks it (01 §15.2)
}
```

**Search palette** (`Ctrl+K`): one fuzzy box over providers — actions, nodes (catalog), presets, props/groups, clips/scenes, params (by label and path), devices, markers, help topics. Results show type icon, breadcrumb and shortcut. Prefixes narrow: `>` actions, `+` nodes, `@` props, `#` params, `/` paths. Ranking: trigram + prefix score × recency × context boost (in Content mode nodes rank first). Index rebuilt incrementally on patches in the search worker; query latency budget ≤ 8 ms for 50 k entries.

---

## 7. Visual design system (spine §16, hard requirement)

Spine §16 makes the look an **acceptance criterion**: a UI milestone is not done until it meets this section. Everything visual is defined once in `apps/studio/src/design/tokens.ts`, turned into CSS custom properties and recipes by vanilla-extract (`tokens.css.ts`, `recipes.css.ts`), shown on the living design-system page (§7.7) and gated by the Playwright visual-regression suite (§7.11). The first milestone with Studio code, and so with these gates, is **M1** (ERRATA E15).

### 7.0 Compliance map (spine §16 → this spec → test)

| Spine §16 requirement | Where it is specified | Verified by |
|---|---|---|
| Dark only by default; near-black base `#07080B`–`#0E1016` | §7.1 `color.base`, §22.3 | VD-1, lint `no-raw-color` |
| Black-glass panels: translucent fill, backdrop blur, 1 px inner top highlight, faint outer shadow, noise/grain | §7.2 glass panel recipe | VD-2, VD-7 |
| ≥ 3 elevation levels (canvas → panel → floating) via blur, shadow, border luminance, hover parallax | §7.1 `elevation` (5 levels: well, canvas, panel, raised, floating, plus the safety layer) | VD-2 (elevation ladder metrics) |
| Physical 3D controls: bevelled glass, specular top highlight, inset wells, press states that sink | §7.3 recipes (clip pad, knob, fader, button) | VD-3 (state matrix + geometry asserts) |
| Glowing accent colour chips; intensity tracks live state; glow driven by real engine data | §7.1 `glow`, §7.3 colour chip, §7.4 GlowDriver | VD-4 (data-driven glow, freeze test) |
| Light as content: bloom in stage preview, node thumbnails, clip thumbnails | §7.10, §10.2 | VD-5 |
| Compact sans + monospace; dense Build modes; large Show targets | §7.1 `type`, `touch` | VD-1, show audit §19.6 |
| Motion 120–200 ms, eased, never on the real-time path, reduced motion honoured | §7.1 `motion`, §7.5 | VD-8 |
| GPU-composited, 60 fps on a mid-range laptop; low-FX keeps the same look | §7.2 blur budget, §7.6, §23 | VD-6, §23.2 perf scenarios |
| Tokens in `apps/studio/src/design/tokens.ts`; living design-system page; no ad-hoc colours | §7.1, §7.7 | lint, VD-1 |
| WCAG AA on glass; state never by colour/glow alone | §7.8, §22.1, §27.5 | VD-10, axe-core |
| (SC-07-5, folded) pre-blurred viewport copy for glass over 3D; automatic low-FX | §7.2, §7.6 | VD-7, VD-6 |

### 7.1 Tokens (`apps/studio/src/design/tokens.ts`)

The only place colours, elevations, glows, radii, blur, motion and typography are defined (spine §16). A lint rule (`no-raw-color`) fails CI on hex/rgb/hsl/oklch literals anywhere else; a second rule (`no-raw-shadow`) fails on `box-shadow`/`filter`/`backdrop-filter` literals outside `recipes.css.ts`. Values below are normative starting points; changing one is a design-review change and updates the screenshot goldens in the same PR.

```ts
export const tokens = {
  color: {
    base:      { 0: '#07080B', 1: '#0A0C10', 2: '#0E1016' },              // canvas levels (app bg, main view, docks)
    well:      { fill: '#040507', edgeShade: 'rgba(0,0,0,0.70)', edgeLight: 'rgba(255,255,255,0.05)' }, // inset wells
    glass: {
      fill:         'rgba(18,20,28,0.62)',   // panel (elevation 1)
      fillRaised:   'rgba(30,33,44,0.72)',   // cards/controls on a panel (elevation 2; no own backdrop blur)
      fillFloating: 'rgba(16,18,25,0.74)',   // popovers, menus, sheets, modals (elevation 3)
      fillStrong:   'rgba(22,25,34,0.86)',   // under text blocks / nested panels (no own blur)
      lowFx:         '#14161E',              // low-FX solid equivalents (same perceived luminance, ΔE ≤ 6)
      lowFxRaised:   '#1C1F29',
      lowFxFloating: '#171A22',
    },
    border:    { faint: 'rgba(255,255,255,0.06)', normal: 'rgba(255,255,255,0.10)', hi: 'rgba(255,255,255,0.18)' },
    highlight: {
      top:       'rgba(255,255,255,0.09)',   // 1 px inner top edge on panels
      topRaised: 'rgba(255,255,255,0.14)',   // 1 px inner top edge on raised controls
      specular:  'rgba(255,255,255,0.24)',   // specular hotspot on caps/pads (idle)
      specularHover: 'rgba(255,255,255,0.32)',
      specularPressed: 'rgba(255,255,255,0.12)',
      bevelShade: 'rgba(0,0,0,0.38)',        // bottom bevel edge
    },
    cap:       { top: '#3A3F4E', mid: '#22252F', bottom: '#12141A' },     // knob/fader cap body gradient stops
    text:      { primary: '#E8EAF0', secondary: '#A3A8B8', muted: '#6E7486', onAccent: '#0A0C10' },
    accent:    { ui: '#5CB8FF', focus: '#7CC4FF' },                       // UI chrome accent (fixed) and focus ring
    state: {                                                              // semantic; each has an icon+shape too (§22.1)
      ok: '#3DDC97', warn: '#FFB547', error: '#FF5D6C', info: '#5CB8FF',
      live: '#FF8A3D', armed: '#FF3B5C', queued: '#7CF3FF', recording: '#FF2E4D', ghost: '#B48CFF',
    },
    stateCvd: {                                                           // "CVD-safe palette" swap (§22.1)
      ok: '#4DA3FF', warn: '#FFB000', error: '#FF6A00', info: '#9AC8FF',
      live: '#FFB000', armed: '#FF6A00', queued: '#7CF3FF', recording: '#FF6A00', ghost: '#C9B3FF',
    },
    port: {                                                               // §8.3, paired with shapes
      Frame: '#FFC94D', Texture: '#4DD6FF', Field: '#B48CFF', PixelSignal: '#FF7AD9',
      Scalar: '#9BE37A', Int: '#7FCB6A', Bool: '#5FB35A', Vec: '#4DE0C2', Color: '#FFFFFF',
      Trigger: '#FF6B4D', AudioFeatures: '#D4FF4D', Selection: '#6FA8FF', Geometry: '#8C96B0',
    },
    content: [                                                            // 24 luminous swatches offered for tracks/clips/props
      '#FF3B5C', '#FF6B4D', '#FF8A3D', '#FFB547', '#FFD84D', '#E6F55A', '#B5F04D', '#7CE36A',
      '#3DDC97', '#2EE6C5', '#2ED8F0', '#4DB8FF', '#5C8CFF', '#7A6BFF', '#9B5CFF', '#C05CFF',
      '#E85CF0', '#FF5CC8', '#FF5C96', '#FF8FA8', '#FFC2A0', '#E8EAF0', '#A3A8B8', '#8C96B0',
    ],
    safety: { blackout: '#000000', blackoutRing: '#FF3B5C', panic: '#FF2E4D' },
  },
  elevation: {                    // ≥ 3 visible levels required; we use 5 + safety
    well:     { level: -1, blur: 0,  fill: 'well.fill',          border: 'none',   z: 0 },
    canvas:   { level: 0,  blur: 0,  fill: 'base.*',             border: 'faint',  z: 0 },
    panel:    { level: 1,  blur: 18, fill: 'glass.fill',         border: 'normal', z: 100 },
    raised:   { level: 2,  blur: 0,  fill: 'glass.fillRaised',   border: 'normal', z: 200 },  // inherits parent blur
    floating: { level: 3,  blur: 28, fill: 'glass.fillFloating', border: 'hi',     z: 1000 },
    safety:   { z: 10_000 },          // top bar safety cluster: never covered by popovers or modals
  },
  shadow: {                       // recipes consume these; never written inline
    wellInset:   'inset 0 2px 4px rgba(0,0,0,0.70), inset 0 -1px 0 rgba(255,255,255,0.05)',
    panel:       '0 8px 24px rgba(0,0,0,0.45), 0 1px 2px rgba(0,0,0,0.50)',
    raised:      '0 4px 12px rgba(0,0,0,0.50), 0 1px 0 rgba(0,0,0,0.60)',
    raisedHover: '0 6px 16px rgba(0,0,0,0.55), 0 1px 0 rgba(0,0,0,0.60)',
    pressed:     '0 1px 2px rgba(0,0,0,0.60)',
    pressedInset:'inset 0 2px 3px rgba(0,0,0,0.50)',
    floating:    '0 18px 48px rgba(0,0,0,0.60), 0 2px 6px rgba(0,0,0,0.50)',
    capDrop:     '0 2px 4px rgba(0,0,0,0.60)',
  },
  glow: {
    level:    { off: 0, idle: 0.15, active: 0.55, playing: 0.85, alert: 1.0 },
    radiusPx: { sm: 6, md: 12, lg: 22 },
    layerAlpha: { sm: 0.90, md: 0.55, lg: 0.25 },   // per-layer alpha multiplied by intensity g (§7.4 recipe)
    coreLift: 0.15,                                  // chip core mixes toward white by coreLift × g
    minCoreL: 0.28,                                  // OKLCh L floor for chip cores so dark content stays visible
    pulse: {
      armed:     { shape: 'sine',   hz: 1.0, min: 0.55, max: 1.0 },
      queued:    { shape: 'square', grid: 'quantize', duty: 0.5, min: 0.20, max: 0.90 },  // phase-locked to beatNow()
      bta:       { shape: 'sine',   periodMs: 1200, min: 0.20, max: 0.80 },
      recording: { shape: 'sine',   hz: 0.5, min: 0.60, max: 1.0 },
      activity:  { holdMs: 300, decayMs: 160 },     // port/wire activity flash
    },
  },
  radius: { xs: 3, sm: 5, md: 8, lg: 12, xl: 16, pad: 10, pill: 999 },   // panels lg, floating xl, pads `pad`
  blur:   { panel: 18, popover: 28, viewportCopyScale: 0.25, lowFx: 0, saturate: { panel: 1.4, popover: 1.6 } },
  bevel:  {                                                               // gradient overlays for physical controls
    convex:  'linear-gradient(180deg, rgba(255,255,255,0.10) 0%, rgba(255,255,255,0.02) 40%, rgba(0,0,0,0.22) 100%)',
    concave: 'linear-gradient(180deg, rgba(0,0,0,0.25) 0%, rgba(0,0,0,0.05) 50%, rgba(255,255,255,0.04) 100%)',
    capRadial: 'radial-gradient(circle at 35% 30%, #3A3F4E 0%, #22252F 55%, #12141A 100%)',
  },
  press:  { sinkPx: { pad: 2, button: 1, knob: 1, fader: 1 }, liftPx: 1, tiltMaxDeg: 2, perspectivePx: 600 },
  motion: {
    duration: { press: 120, fast: 120, base: 160, slow: 200 },            // spine: 120–200 ms
    easing: {
      standard: 'cubic-bezier(0.2, 0.8, 0.2, 1)',
      enter:    'cubic-bezier(0.0, 0.0, 0.2, 1)',
      exit:     'cubic-bezier(0.4, 0.0, 1, 1)',
      press:    'cubic-bezier(0.3, 0.0, 0.2, 1)',                         // sink: fast start, soft landing
      release:  'cubic-bezier(0.34, 1.30, 0.64, 1)',                      // spring-back with ≤ 1 px overshoot
    },
    glowDataDriven: 'none',     // glow follows engine data per frame; it is never tweened by CSS
  },
  type: {
    ui:   { family: '"Inter var", system-ui, sans-serif', size: { xs: 11, sm: 12, md: 13, lg: 15, xl: 20 }, weight: { normal: 450, strong: 600 } },
    mono: { family: '"JetBrains Mono", ui-monospace, monospace', size: { sm: 11, md: 12 }, features: '"tnum" 1, "zero" 1' },
    show: { size: { md: 18, lg: 24, xl: 36 } },                           // Show mode
  },
  focus:  { ringPx: 2, offsetPx: 2, color: 'accent.focus' },
  touch:  { minTarget: 44, showTarget: 64, buildTarget: 24 },             // px (CSS)
  noise:  { opacity: 0.035, size: 128, blend: 'overlay' },                // grain to avoid banding
} as const;
```

Fonts (Inter var, JetBrains Mono) are **bundled** with the app and the web build (no network fonts), so screenshots are deterministic and offline venues render identically.

VERIFY: final colour values against WCAG AA for text on the glass fills composited over `base.0`..`base.2` and over the brightest expected preview content behind a translucent panel (worst case: panel over a saturated bloom). The contrast test (§27.5, VD-10) composites each text token over sampled worst-case backgrounds.

### 7.2 Glass panels (recipe)

**`GlassPanel` (elevation 1)**, layers bottom → top:

| # | Layer | Value |
|---|---|---|
| 1 | Backdrop | `backdrop-filter: blur(18px) saturate(140%)`; over the 3D viewport: the **pre-blurred viewport copy** instead (below) |
| 2 | Fill | `glass.fill` `rgba(18,20,28,0.62)` |
| 3 | Grain | 128 px tiled blue-noise PNG, opacity 0.035, `mix-blend-mode: overlay` |
| 4 | Header sheen | `linear-gradient(180deg, rgba(255,255,255,0.03), transparent 32px)` on panels with a header |
| 5 | Border | 1 px `border.normal` |
| 6 | Inner top highlight | `box-shadow: inset 0 1px 0 rgba(255,255,255,0.09)` |
| 7 | Outer shadow | `shadow.panel` = `0 8px 24px rgba(0,0,0,0.45), 0 1px 2px rgba(0,0,0,0.50)` |
| — | Radius | `radius.lg` 12 px (docked edges square) |

**`GlassPopover` / sheets / menus / modals (elevation 3):** same stack with `blur(28px) saturate(160%)`, `glass.fillFloating`, `border.hi`, inner highlight `0.12`, `shadow.floating`, `radius.xl` 16 px, enter animation `opacity 0→1, translateY(4px→0), scale(0.98→1)` over 160 ms `easing.enter`.

**Raised cards (elevation 2)** — node cards, mixer strips, modulator cards, inspector groups: `glass.fillRaised`, `border.normal`, inner highlight `highlight.topRaised`, `shadow.raised`, **no own backdrop filter** (they sit on a panel or on the canvas and inherit what is behind). Hover adds `translateY(-1px)` and `shadow.raisedHover`.

* **Blur budget:** at most 6 simultaneously visible backdrop-filtered regions (each costs a full-res blur pass in the compositor). Nested panels inside a glass panel use the solid `fillStrong` without their own backdrop filter.
* **Pre-blurred viewport copy (SC-07-5, folded into spine §16):** behind the 3D viewport, glass panels sample a copy of the viewport that the viewport worker renders at ¼ resolution (`blur.viewportCopyScale`), blurred with a 2-pass separable Gaussian (σ = 6 px at ¼ res ≈ 24 px at full res) and handed to the main thread as an `ImageBitmap` at ≤ 30 Hz; the panel draws it as its layer 1 with the same fill/grain/highlight stack on top. This avoids `backdrop-filter` over a WebGL/WebGPU canvas, which forces expensive readbacks on some compositors (VERIFY per webview). The look must match CSS blur within VD-7's tolerance.
* Elevation must stay readable without blur: border luminance and shadow alone distinguish the levels (this is what low-FX relies on, §7.6).

### 7.3 Physical controls (component recipes)

All controls are **raised objects on a panel**, built from four primitives in `recipes.css.ts`: **well** (inset), **bevel** (convex gradient + specular top edge + shaded bottom edge), **glow** (§7.4), **press** (sink transform + inverted bevel + shrunken shadow). Pointer interaction is applied in the same frame as `pointerdown`; the action (launch, live.set) is sent **before** any animation starts (§7.5).

**Clip pad / `ClipSlot` / `Pad`** (default 88×56 px in the grid, 64×64 min in Show mode, `radius.pad` 10 px):

| State | Recipe |
|---|---|
| Empty | Inset **well**: `well.fill`, `shadow.wellInset`, no border; stop square glyph if `has_stop` |
| Stopped (has clip) | Tile fill = clip colour mapped to OKLCh L 0.35 (chroma kept), overlay `bevel.convex`; `inset 0 1px 0 highlight.specular` (specular top edge), `inset 0 -2px 0 highlight.bevelShade` (bottom bevel); `shadow.raised`; colour chip (left, 4×20 px bar) at `glow.idle`; poster thumbnail inset at 70 % with bloom (§7.10) |
| Hover (desktop) | `translateY(-1px)`, specular → `specularHover`, `shadow.raisedHover`, perspective tilt ≤ 2° toward the pointer (`press.perspectivePx` 600) |
| Pressed | `translateY(+2px)` (sinks), `bevel.concave` replaces `bevel.convex`, specular → `specularPressed`, `shadow.pressed` + `shadow.pressedInset`; 120 ms `easing.press`; release 160 ms `easing.release` |
| Queued | Outline 2 px `state.queued` with `glow.pulse.queued` (square wave phase-locked to the quantize grid via `beatNow()`), ◷ glyph, countdown |
| Playing | Fill L raised to 0.55; full **glow** in the track's live `color_avg` at `glow.playing × clamp(strip.mean × 2, 0.3, 1)`; ▶ glyph; 2 px progress ring |
| Disabled | 40 % opacity, no glow, no hover lift |
| Focus | 2 px `accent.focus` ring at 2 px offset (outside the glow) |

**Knob** (36 px default, 28 px compact, 56 px Show):

| Layer | Recipe |
|---|---|
| Track well | 270° arc (−135°…+135°), 4 px stroke, `well.fill` with an inner-shadow stroke (`edgeShade` above, `edgeLight` below) |
| Value arc | 3 px stroke in track/param colour, `glow` sm layer at `glow.active` while the value is live-overridden, `idle` otherwise |
| Modulation arcs | outside the track at r + 4 px, modulator colour (§17.3) |
| Cap | `bevel.capRadial` body; 1 px bevel ring `rgba(255,255,255,0.12)` (top) → `rgba(0,0,0,0.60)` (bottom); specular ellipse at the top (40 % width, `highlight.specular` → transparent); `shadow.capDrop` |
| Pointer | 2 px line in `text.primary`; live-resolved dot (values stream) |
| Hover | cap lifts 1 px (`shadow` → `0 3px 6px rgba(0,0,0,0.6)`), specular → `specularHover` |
| Active (drag) | cap sinks 1 px (`shadow.pressed`), specular → `specularPressed` |
| Badges | live-override `L`, mapped `⇄`, automated `A`, disabled 40 % |

**Fader** (strip: 120 px travel; Show: full column):

| Layer | Recipe |
|---|---|
| Groove | inset **well**, 6 px wide, `radius.xs`, `shadow.wellInset` |
| Value fill | inside the groove, track colour × live meter level, `glow` sm at the meter's mean luminance (§7.4) |
| Cap | 28×14 px (Show 48×24): `linear-gradient(180deg, cap.top, cap.bottom)`, `bevel.convex` overlay, three grip lines (1 px light `rgba(255,255,255,0.18)` over 1 px dark `rgba(0,0,0,0.5)`), `inset 0 1px 0 highlight.specular`, `shadow.capDrop` |
| Pressed | cap sinks (`scale(0.98)`, `shadow.pressed`, specular → `specularPressed`) |
| Ghost cap | hollow 1 px dashed `state.ghost` cap at the hardware position with a dotted link to the real value (§16.2) |

**Button / Toggle** (`radius.sm` or pill; ≥ 24 px Build, 44 px touch, 64 px Show):

| State | Recipe |
|---|---|
| Off | raised: `glass.fillRaised`, `bevel.convex`, `highlight.topRaised`, `shadow.raised`, label `text.secondary` |
| On | as Off plus a **luminous chip**: 6 px LED dot (or full-width 2 px underline for segmented controls) in the semantic/accent colour with `glow` md at `glow.active`; label `text.primary` |
| Pressed | `translateY(1px)` (sinks), `shadow.pressedInset`, top highlight removed, `bevel.concave` |
| Hold-to-confirm | 2 px ring stroke fills clockwise over 800 ms (linear, so the operator can judge time); releases early cancel |
| Safety (Blackout / Panic) | larger (≥ 64 px in Show), `safety.*` colours, permanent `glow.idle` ring; engaged = steady `glow.alert`; z = `elevation.safety` |

**Colour chip / `ColorChip` / `GlowChip`** (12–16 px, `radius.sm`):

| Layer | Recipe |
|---|---|
| Core | the content colour (linear, from the Document or live data) tonemapped to sRGB (§7.4), OKLCh L floored at `glow.minCoreL`, mixed toward white by `coreLift × g` |
| Bevel | `inset 0 1px 0 rgba(255,255,255,0.35)`, `inset 0 -1px 0 rgba(0,0,0,0.35)` |
| Bloom | glow recipe (§7.4) with sm + md layers at intensity `g` from live data |
| HDR | small "+" corner mark if any linear channel > 1 |
| Black content | hollow chip with `border.hi` ring so it never disappears |

Other widgets follow the same primitives:

| Widget | Construction | States |
|---|---|---|
| **Meter** | Canvas; segmented glow bar; mean (solid) + peak (hairline with 1.5 s hold) in an inset well | limiting overlay |
| **ValueField** | Monospace (`tnum`), drag to scrub (horizontal), double-click to type, units, arrow keys ± step; sits in a shallow well | invalid (shake 120 ms, reverts) |
| **Node card** (React Flow) | raised card (§7.2), header strip in category colour at L 0.30, port handles as colour chips | selected (`accent.ui` 1 px border + glow sm), faulted (`state.error` header) |

Parallax/perspective on hover: ≤ 2° tilt for pads/clip tiles on pointer hover (desktop only; disabled for reduced motion, in low-FX and on touch).

### 7.4 Glow driven by engine data

**Glow recipe.** For colour `c` (sRGB after tonemap) and intensity `g ∈ [0, 1]`, the element gets
`box-shadow: 0 0 6px rgba(c, 0.90·g), 0 0 12px rgba(c, 0.55·g), 0 0 22px rgba(c, 0.25·g)` (layers `glow.radiusPx` × `glow.layerAlpha`; small chips use sm + md only), plus the chip core lift. CSS reads `--glow-r/g/b` and `--glow-g` custom properties; the shadow string is static, so updating glow means writing four custom properties, never re-parsing styles. Canvas-drawn elements (meters, session grid glow layer, mixer canvas) use the same recipe as additive radial sprites.

**Tonemapping live colours.** Engine colours are linear and may exceed 1 (`color_avg` of HDR content). `GlowDriver` maps them with `c' = c / max(1, max(c))` then sRGB-encodes; the overflow `max(c) − 1` (capped at 3) adds up to +0.15 to `g` so HDR content reads brighter without clipping hue.

`GlowDriver` maps live data to glow intensity and colour each frame (rAF, imperatively setting the CSS custom properties on the element, no React re-render; data from the LiveBus `values`/`meters` streams and `live.state`):

| Element | Glow colour | Glow intensity |
|---|---|---|
| Playing clip slot | track strip `color_avg` (05 §6.4) | `glow.playing × clamp(strip.mean × 2, 0.3, 1)` |
| Track header / mixer chip | track colour blended 50 % with `color_avg` | strip mean luminance |
| Queued slot | `state.queued` | `glow.pulse.queued`: square wave at quant grid from `beatNow()` |
| Armed (outputs armed, record arm) | `state.armed` / `state.recording` | `glow.pulse.armed` / `glow.pulse.recording` |
| Port handle (node editor) | port type colour | 1.0 for 300 ms after data activity (thumbnail change / value change) else idle |
| Output device chip | `state.ok/warn/error` | pulse when packets flowing (pps > 0) |
| BTA button | `state.live` | `glow.pulse.bta` while `bta_needed` |
| Blackout button | `safety.blackoutRing` | steady 1.0 when engaged |
| Power chip / PSU meter | `state.warn` | `glow.active` while 04 power limiting is engaged |

* Synthetic animation is allowed only for states that have no continuous engine signal (queued, armed, recording, BTA) and is phase-locked to engine time where a grid exists. Everything else freezes when the engine data freezes (VD-4).
* When data is stale (disconnected, stream stalled) glows drop to `glow.idle` with a hatched overlay rather than holding a bright, misleading value.

### 7.5 Motion

* All UI transitions 120–200 ms with the token easings (`standard` for layout/state, `enter`/`exit` for popovers, `press`/`release` for physical controls); nothing animates on the critical path of an action (a pad press sends the launch on `pointerdown` *before* any animation).
* Engine-driven values (glow, meters, playhead, rings) are **not** tweened by CSS: they are drawn from data each frame (`motion.glowDataDriven = 'none'`), with the local interpolation of §4.8 where the source is slower than the display.
* `prefers-reduced-motion` or the in-app setting: no pulses, no breathing, no parallax; blinking queued states become a static striped pattern + "Q" glyph; glow intensity steps instead of animating; press states still sink (state, not motion) but without easing.

### 7.6 Low-FX mode (fallback recipe)

Triggered manually, by `gpuTier ≤ 1`, by battery saver, when `backdropFilter` is unsupported or software-rendered (§2.4), or automatically when the UI frame time p95 > 20 ms for 5 s (with a toast "Switched to low-FX"; SC-07-5, folded). Low-FX keeps layout, colours, elevation order, glow *colours* and press geometry, and replaces only the expensive parts:

| Component | Normal | Low-FX |
|---|---|---|
| Glass panel / popover | backdrop blur 18/28 px + translucent fill + grain | solid `glass.lowFx` / `lowFxFloating`, no grain; border and inner highlight kept; shadows kept but single-layer (`0 8px 20px rgba(0,0,0,0.45)` / `0 16px 40px rgba(0,0,0,0.6)`) |
| Raised cards | translucent `fillRaised` | solid `glass.lowFxRaised` |
| Glass over viewport | pre-blurred viewport copy | solid fill (no copy rendered; saves the worker pass) |
| Glow | 3-layer box-shadow | 1 layer (`0 0 8px rgba(c, 0.7·g)`); canvas sprites at half resolution |
| Bevel / specular / wells | gradients + inset shadows | kept (cheap) |
| Parallax / tilt | ≤ 2° | off |
| 3D bloom | 5 mips, ¼ res on tier ≤ 2 | 4 mips at ½ the normal resolution |
| Thumbnail bloom (§7.10) | 2-level | 1-level |

Low-FX must hold 60 fps on tier-1 hardware (§7.9 item 5) and stay within ΔE ≤ 6 of the normal look on flat areas (VD-6).

### 7.7 Living design-system page

Route `/design` (desktop and web builds; reachable from Help → Design system): every token swatch with its name, hex value and contrast ratios (against each base and glass fill); the elevation ladder (well, canvas, panel, raised, floating) side by side over a busy synthetic bloom backdrop; every widget in every state (from Ladle stories: idle, hover, pressed, active, disabled, focus, live-override, mapped, automated, ghost); the glow demo driven by a **synthetic meter** (slider + deterministic test waveform) and by a live engine meter when connected; the motion demo (each easing on a 200 ms track); the low-FX toggle and the CVD palette toggle applied page-wide; the bloom demo (§7.10) showing a bulb field with and without bloom. Screenshot-golden-tested (VD-1…VD-8). A UI milestone is not done until new widgets appear here (spine §16).

### 7.8 Iconography and shapes

A single icon set (custom, 16/20/24 px grid, 1.5 px strokes). State icons are mandatory alongside colours (§22.1): ok ✓, warn ▲, error ✕, queued ◷, playing ▶, live ●, armed ◉, recording ⏺, ghost ◌, locked 🔒-equivalent glyph.

### 7.9 Design acceptance checklist (per UI milestone, M1 onward)

1. No raw colours, shadows or filters outside tokens/recipes (lint green).
2. At least three elevation levels distinguishable in screenshots (canvas/panel/floating; raised and well in addition) — VD-2.
3. Physical controls have hover/press/disabled/focus states in the design page, and press states visibly sink — VD-3.
4. Glows that represent live state are driven by engine data (checked by a test that freezes the engine and asserts glows stop changing) — VD-4.
5. 60 fps on reference laptops in the mode's perf scenario (§23.2); low-FX ≥ 60 fps on tier-1.
6. WCAG AA text contrast (§27.5); no state communicated by colour/glow alone — VD-10.
7. Reduced motion honoured — VD-8.
8. Previews (stage, node thumbnails, clip thumbnails) render with bloom — VD-5.
9. Low-FX look matches normal look within tolerance — VD-6.

### 7.10 Light as content: bloom in previews and thumbnails

* **Stage preview:** linear HDR bulbs + physically based bloom + AgX tonemap (§10.2).
* **Node thumbnails and clip thumbnails/posters:** thumbnails are decoded into an `ImageBitmap` and drawn through a small shared WebGL2 compositor canvas (one per panel, not per tile) that applies a 2-level bloom (threshold 0.8 in display-referred luminance, radius 4/10 px at thumbnail size, intensity 0.6) before display; 2D-rasterized live clip tiles (§12.3) use the same pass. Static posters are stored un-bloomed and bloomed at display time so the look follows the tokens.
* **Colour chips** bloom through the CSS glow recipe (§7.4); the mixer and session-grid canvases draw additive glow sprites.
* Bloom budget: ≤ 0.3 ms GPU per visible thumbnail panel per update; tiles beyond the budget fall back to the 1-level low-FX pass.

### 7.11 Acceptance tests: visual regression (Playwright)

Run in CI on every PR touching `apps/studio` (M1 onward), Chromium on Linux GPU runners; WebKit added in M2 for the web build. Determinism: bundled fonts, fixed viewport 1440×900 at DPR 1 and 2, `prefers-reduced-motion` emulated where motion is not under test, a controllable test clock for pulses, mock engine (`tests/mock-engine`) with fixed synthetic meter/colour values. Image comparison: ≤ 0.1 % differing pixels and perceptual ΔE2000 ≤ 2 unless stated. Goldens are updated only together with a token/recipe change in the same PR.

| ID | Test | Pass criteria |
|---|---|---|
| VD-1 | `/design` token page: swatches, typography, palette | Screenshot matches golden; every swatch label equals its `tokens.ts` value (DOM check) |
| VD-2 | Elevation ladder over a fixed bloom backdrop | Golden match; plus metrics: mean top-edge luminance (border + inner highlight) strictly increases canvas < panel < raised < floating; shadow region below each level is darker than the backdrop by ≥ 3 L*; the backdrop under panel/floating has measurably lower high-frequency energy (blur present) |
| VD-3 | Widget state matrix: clip pad, knob, fader, button/toggle, colour chip, meter, ValueField × {idle, hover, pressed, active, disabled, focus} | Golden match per state; computed transform shows pad sinks 2 px, button/knob/fader 1 px when pressed and lifts 1 px on hover; specular highlight alpha decreases when pressed; inset wells present (inner shadow in computed style) |
| VD-4 | Data-driven glow | Mock engine meter at 0, 0.5, 1.0 → glow pixel energy around a playing pad strictly increasing; colour of glow matches `color_avg` within ΔE ≤ 5; engine frozen for 2 s → consecutive screenshots identical for non-synthetic glows |
| VD-5 | Bloom previews | Stage preview and a thumbnail panel rendering a single lit bulb on black: halo pixels at 4–20 px from the bulb above threshold (bloom present); unlit bulbs visible as dim discs; golden match |
| VD-6 | Low-FX | Every VD-2/VD-3 scene in low-FX: no `backdrop-filter` in computed styles; flat-area colour ΔE ≤ 6 vs normal; elevation metrics of VD-2 still hold |
| VD-7 | Glass over 3D viewport | Panel over the viewport using the pre-blurred copy vs a reference CSS-blur render: ΔE ≤ 4 on the panel area; no compositor readback warnings in the trace |
| VD-8 | Motion and reduced motion | With the test clock, a press transition reaches its end state within 120 ms and a popover within 160 ms; with reduced motion, queued pads show the striped pattern + "Q" and no frame-to-frame change |
| VD-9 | Per-mode screenshots | Each workspace mode with the canonical mock projects (§27.4) matches golden |
| VD-10 | Contrast and CVD | Text tokens over worst-case composites ≥ 4.5:1 (body) / 3:1 (large); CVD palette screenshots match golden; state glyphs present for every state cell (DOM check) |

---

## 8. Node editor (React Flow)

### 8.1 Structure

```
GraphEditor
 ├─ Breadcrumb (owner › graph › subgraph › …)       // e.g. Deck A › Clip "Plasma Rain" › Rain (subgraph)
 ├─ ReactFlow (custom nodeTypes / edgeTypes)
 │   ├─ LuxNode (glass card: header, ports, inline params, thumbnail, badges)
 │   ├─ CommentNode / FrameNode (from Graph.ui)
 │   ├─ GraphIONode (struct.graph_input/output)
 │   └─ LuxEdge (typed colour, converter glyph, latency badge, activity dots)
 ├─ Minimap (type-coloured)
 ├─ PaletteOverlay (search; §8.2)
 ├─ PerfOverlay (per-node cost; §8.8)
 └─ DiagnosticsGutter (errors/warnings list with jump-to)
```

* Graph model ↔ React Flow mapping is a memoized selector from `doc.view.graphs[id]` (nodes, edges, `ui`) plus overlays (diagnostics, resolved types, fault state, thumbnails). React Flow state is **derived**, never the source of truth; React Flow's internal change handlers translate into commands (`MoveNodes`, `Connect`, `RemoveNodes`).
* `onlyRenderVisibleElements` on; `LuxNode` is `memo` with a custom comparator (ids + version counters); node thumbnails and activity are drawn imperatively (canvas refs), not via props.
* Large graphs: ≤ 2 000 nodes target at 60 fps pan/zoom on tier 2 (02 limit is 10 000/graph; above 2 000 visible nodes we switch to "LOD cards": header + ports only, no inline params, no thumbnails).

### 8.2 Search palette and node creation

Triggers: `Tab` or double-click on canvas, `Space` while dragging a wire into empty space, drag from a port and release on empty canvas.

```ts
export interface NodeSearchQuery {
  text: string;
  fromPort?: { type: PortTypeSpec; direction: 'out' | 'in' };   // filter by compatibility
  context: GraphKind;                                           // Content / Effect / Library / Control
}
export interface NodeSearchHit {
  ty: NodeTypeRef | { preset: PresetId } | { subgraph: LibraryGraphId } | { converter: ConverterKind };
  score: number;
  compat: 'exact' | 'promote' | 'auto' | 'explicit';            // from compat.ts (02 §3.5)
  portKey?: string;                                             // which port will be wired
}
```

* Ranking: text score (label, keywords, category, doc first sentence) × compatibility (`exact` 1.0, `promote` 0.95, `auto` 0.8 with converter glyph shown, `explicit` 0.5 and labelled "needs conversion") × frecency.
* Results list shows category colour chip, port signature (`Field·Color → Frame`), and a **preview of what the node looks like** (static catalogue thumbnail rendered offline by CI on the canonical stage, shipped as assets).
* `Enter` creates the node at the cursor and wires it (one envelope: `AddNode` + `Connect`, client-supplied IDs, ghost until confirmed). `Shift+Enter` creates without wiring. Presets create the node with preset values in the same envelope.
* Catalogue source: `catalog.nodes` (01 §10.3) fetched on connect and cached by engine build hash; user nodes (WGSL/ISF/WASM) arrive via patches when registered.

### 8.3 Typed ports and wires

| Port type | Colour token | Shape (a11y) | Wire style |
|---|---|---|---|
| Frame | `port.Frame` | rounded square | thick (3 px), solid |
| Texture | `port.Texture` | square | thick, solid |
| Field·E | `port.Field` | circle with inner dot | medium, solid; element suffix label `·C`/`·S` |
| PixelSignal·E | `port.PixelSignal` | circle with bar | medium |
| Scalar / Int / Bool | `port.Scalar` / `Int` / `Bool` | small circle / small square / small diamond | thin (1.5 px) |
| Vec2/3/4 | `port.Vec` | small circle with n ticks | thin |
| Color | `port.Color` (white) + hue ring | circle with hue ring | thin, gradient of the live value if control-rate |
| Trigger | `port.Trigger` | diamond | thin dashed; dots travel on events |
| AudioFeatures | `port.AudioFeatures` | wave glyph | thin |
| Selection | `port.Selection` | hexagon | thin dotted |
| Geometry | `port.Geometry` | triangle | thin dotted |

* **Wire colour** comes from the **resolved** type (02 `ResolvedTypes`, §25.3 R8), so polymorphic ports show what they actually carry after inference. Unresolved/ambiguous: grey with "?" glyph (E0202).
* **Param ports** (02 §3.7): collapsed under the node body; hovering a param row reveals its handle; a wired param row shows "driven" and its value field becomes read-only with the incoming live value.
* **Rate badge:** a clock badge on edges carrying 1-frame-late data (reductions, 02 R2 / W0502).
* **Activity:** a subtle luminance pulse travels along a wire when its source thumbnail/value changes (driven by tap/values data; off in reduced motion).

### 8.4 Connecting and auto-converters

Drag from a port; during drag every compatible target port is highlighted by class:

| Class (02 §3.5) | Highlight | On drop |
|---|---|---|
| `=` / `↑` | solid port-colour ring | `Connect` |
| `A:Name` | ring + small converter glyph preview | `Connect`; the engine inserts the converter at compile; UI draws the glyph on the edge (02 §3.6) |
| `E:Name` | dashed ring | popover: "Insert {Name}" (default) / "Cancel"; inserting sends `AddNode(converter)` + 2×`Connect` |
| `✗` | dimmed, cursor "not allowed" | nothing |

* The converter glyph on an edge (e.g. ▣→• for Project) opens a mini-inspector for `EdgeConversionParams` (projection filter, splat radius) and a "Materialize" button (`GraphCommand::MaterializeConverter`). Lossy conversions (W0203) show an amber glyph.
* Connecting into an already-connected input replaces the edge (02 I1); the old edge animates out.
* Compatibility is evaluated client-side from `compat.ts` (generated from Rust) for instant highlighting; the server remains authoritative (any mismatch shows up as a diagnostic on the next `diag`).

### 8.5 Subgraphs

* **Enter:** double-click a subgraph node or `Enter` with it selected → breadcrumb push; the canvas animates a zoom into the node bounds (160 ms). **Exit:** `Backspace`/`Esc` at empty selection or click a breadcrumb.
* **Inline** subgraphs are editable in place; their inner params are addressable (02 §4.4).
* **Linked** subgraphs open read-only with a banner: "Library graph *Rain* v1.4 (pinned)" + buttons: "Edit library…" (opens the library graph itself; on save offers `UpdateLinkedVersion` to instances), "Unlink" (`UnlinkSubgraph`). In Show mode both are disabled (02 §17, show lock).
* **Group into subgraph:** select nodes → `Ctrl+G` → `GroupIntoSubgraph` (server computes interface; spinner until patch). **Explode:** `Ctrl+Shift+G`.
* **Expose param:** right-click any inner param → "Expose on subgraph…" (dialog for key/label/range narrowing) → `ExposeParam`.

### 8.6 Live thumbnails via preview taps

02 §8.9 allows ≤ 8 active taps per graph instance at ≤ 15 Hz, debounced 150 ms; adding/removing taps is a cheap structural change that can split fused kernels. The Studio therefore treats taps as a scarce, **stable** resource.

**Thumbnail scheduler (per open graph instance):**

```text
candidates = visible nodes with a previewable output (Frame/Texture/Field/PixelSignal → Thumb; Scalar/Color → Scalar)
priority(node) = 1000·is_selected + 500·is_hovered_for_≥400ms + 300·is_graph_output + 200·pinned
               + 100·on_screen_area_fraction + 50·recently_edited(≤5 s)
desired = top 8 by priority (Scalar taps do not count toward 8 if the engine serves them from slot values)
apply desired set only when: viewport settled ≥ 500 ms AND no pointer gesture AND set differs by ≥ 2 nodes
                             (or the selected node is missing)   — hysteresis avoids tap churn/recompiles
for nodes not in desired: show last cached ImageBitmap (greyed 30 %, "paused" glyph); never blank
```

* Tap requests go through `stream.open { kind: "node_tap", params: { graph, instance?: GraphOwner, node, port, preview: { thumb: [128, 72] }, rate_hz: 15 } }` (R14, accepted in 01 §10.8; the engine maps this to 02 `SetPreviewTaps`). One stream per tap, refcounted.
* Scalar/Color outputs: sparkline/swatch drawn from the `values` stream when the output is slot-backed; otherwise `PreviewKind::Scalar` tap.
* **Which instance?** A graph document can have several instances (02 §4.2, `GraphOwner` owned by 02, ERRATA E9). Thumbnails come from the **focused instance**: the instance whose owner the user navigated from (e.g. the clip clicked in Session or on the timeline → `GraphOwner::Clip{track, clip, voice: 0}`, the instance shared by the slot and all timeline placements; during a retrigger/self-crossfade the UI keeps showing voice 0 and marks voice 1 with a "2 voices" chip), else the most recently playing instance, else a **preview instance** (`GraphOwner::Preview{session}`) that the engine runs only while the editor is open and nothing else plays the graph (budget permitting; the editor shows "preview instance" chip).
* `ThumbnailCache`: LRU of `ImageBitmap`s keyed by `(instance, node, port)`, 64 MB cap; persisted low-res (64×36 WebP) snapshots into prefs-cache per graph so reopening a project shows thumbnails instantly.

### 8.7 Parameter inspector

Driven by `ParamDescriptor`/`ParamMeta` (02 §5.2, 01 §5.2). One widget per `ParamKind`:

| ParamKind | Widget | Notes |
|---|---|---|
| Float | Knob (compact) or slider row; ValueField with unit; curve-aware (Log/Exp/Sq via `to_norm`) | Scrub with Shift = fine (×0.1), Ctrl = coarse |
| Int | Stepper ValueField | |
| Bool | Toggle | |
| Enum | Segmented control (≤ 5 options) else dropdown | structural enums show ⟳ "recompiles" hint |
| Color | ColorChip + popover picker (OKLCh wheel, linear values, W slider if `white`, HDR intensity) | |
| Vec | n ValueFields + 2D/3D pad for positions (`StageMeters` → "pick on stage" button) | |
| Angle | Circular dial | |
| Rate | ValueField + Hz/Beats/Bars switch | tempo-synced shows note values |
| Gradient | Gradient strip editor (stops, OKLab interpolation preview) | LUT edits are Value-dirty |
| Palette | Palette chips; pick project palette | |
| Curve | Curve editor (bezier handles) | |
| Seed | Number + 🎲 reroll | |
| Trigger | Momentary pad | mappable |
| Text | Text field (multiline if flagged); debounced commit 400 ms | structural |
| Asset | Asset well (drag from browser / file drop → upload) with thumbnail | |
| Selection | Selection query field (03 §7.4 syntax) with live match count + "pick on stage" | structural |
| Canvas | Dropdown of canvases + "new canvas…" | |

**Every param row** shows: label, widget, value text, and state badges — `L` live override (with "release" on click), `M` modulated (rings), `A` automated, `⇄` mapped (MIDI/OSC), `driven` (wired in-graph), `⟳` structural. Right-click menu: Reset to default · Learn MIDI/OSC (§16) · Add modulation (§17) · Show automation lane · Expose on subgraph · Copy param path · Copy OSC address · Set as default (commit live value, i.e. `live.capture{scope: path}`).

Param edits from the inspector follow the gesture protocol (§4.7): edit mode commits on release (one undo entry); show mode sends live values only.

### 8.8 Performance overlay per node

Toggle `P` in the graph editor or the "perf" button. Data: `telemetry_frames` stream (01 §17.1 `FrameStats.nodes`, top-64 per frame) aggregated client-side into per-node EWMA (α = 0.1) of CPU and GPU ns, mapped to `NodeId` via `telemetry.layout` (§25.3 R9).

* Each node shows a cost badge `0.42 ms · 3 %` (percentage of frame budget) and a heat tint on its header (green < 2 %, amber < 10 %, red ≥ 10 % or W0901).
* Fused kernels (02 Q13): nodes inside one fused kernel share a bracket outline; cost is shown for the kernel with proportional attribution marked "≈".
* Faults (02 §8.6 `FaultState`): red header + icon; `Quarantined` shows a countdown to the next probe and a "Reset node" button (`ResetNode` command); `LastGood` policy shows "holding last good frame".
* The overlay never requests full profiling implicitly; "Record 10 s profile" button calls `sys.profile.start` and offers the Chrome trace download.

### 8.9 Presets

* **Node presets:** inspector header "Presets ▾" lists `NodePreset`s for the node type (library), with hover-preview (live recall into the preview instance only, reverted on hover-out, never in Show mode). Save current as preset.
* **Graph presets/snapshots:** a pad row under the graph (colour from `Preset.color`), click = recall (edit mode: `RecallPreset{commit:true}` with undo; show mode: live recall with optional morph time), plus an A/B morph slider bound to `/…/graph/presets/morph`. Presets containing structural params display ⚠ (02 §16.2).

### 8.10 Comments, frames, layout aids

`Graph.ui` schema (opaque to the engine, owned here):

```ts
export interface GraphUi {               // "luxgraph/ui-graph@1"
  schema: 'luxgraph/ui-graph@1';
  comments: { id: string; pos: [number, number]; size: [number, number]; text: string; color?: TokenRef }[];
  frames:   { id: string; title: string; color?: TokenRef; nodes: NodeId[] }[];   // backdrops that move their nodes
  reroutes: { edge: EdgeId; points: [number, number][] }[];                       // visual only
  collapsed: NodeId[];
}
```

Auto-layout (`L`) runs ELK in the layout worker over the selection (or whole graph) and issues one `MoveNodes`. Align/distribute tools mirror Stage mode's.

### 8.11 Shader nodes

WGSL/ISF nodes open a code editor panel (CodeMirror 6, WGSL grammar, lint markers from `E0701` diagnostics with `ShaderSpan{line,col}`), live recompile on pause-typing (600 ms) — the old program keeps running until the new one compiles (02 §6.16). Directive-reflected params appear in the inspector automatically.

---

## 9. Stage editor (2D/3D)

### 9.1 Views

* **3D perspective** (default) and **orthographic** Front / Top / Side (keys `F`, `T`, `S`; `P` perspective). Axes per 03 §3: right-handed, Y-up, metres, +Z toward audience; Front view looks along −Z (audience view).
* **Canvas view**: the 2D UV space of a selected canvas (03 §10) with pixel positions overlaid, seam lines, auto-bounds rectangle; used to align texture content.
* Split view (2×2) optional.
* Grid: floor grid at `StageSettings.floor_y` with major/minor lines adaptive to zoom; units per `display_units` (metric/imperial display only; storage is metres).

### 9.2 Tools

| Tool | Key | Behaviour | Commands |
|---|---|---|---|
| Select | `V` | click, shift-add, marquee (screen-space; in 3D selects emitters whose projected bounds intersect), lasso (`Alt`-drag) | — (presence only) |
| Move / Rotate / Scale gizmo | `W` / `E` / `R` | world/local toggle (`X`), snapping (grid 0.05 m default; angle 15°; `Ctrl` toggles), numeric entry while dragging (type `1.5↵`) | `SetTransform` gesture (03 §16.3) |
| Place prop | from browser drag or `A` | ghost prop follows cursor on floor/scenery surfaces (raycast), click to place | `AddProp` |
| Draw polyline | `D` | click points (snap to grid, existing pixels, scenery mesh surfaces); `Enter` finishes; spacing field (m) or node count; live pixel dots preview along path | `AddProp{Polyline}` |
| Draw matrix | `M` | drag rectangle on a view plane; set W×H, wiring pattern (start corner, direction, serpentine) | `AddProp{Matrix}` |
| Array / duplicate | `Ctrl+D` / `Shift+A` | count + offset gizmo | `DuplicateEmitters` |
| Mirror / Align / Distribute | toolbar | | `Mirror`, `Align` |
| Measure | `U` | distance between points; pixel spacing readout | — |
| Paint selection | `B` | brush over pixels to build a sub-prop / selection | `AddSubProp` / `SaveSelection` |

* **Gizmo drag pipeline:** pointerdown → gesture id → per pointermove: local predicted transform applied to the prop's preview geometry (§9.4) in the same frame; commands `SetTransform{group: Gesture(id)}` sent at most every 33 ms (matching 03's `gesture_compile_interval`) with the latest transform; pointerup → final `SetTransform` + gesture end. One undo entry (01 §6.6).
* **Locked props** (03 `locked`) show a lock glyph and refuse gizmos (with a tooltip "Unlock to move").

### 9.3 Prop inspector

Model-specific forms generated from the `PropModel` JSON schema (03 §5) with custom widgets for: node counts, strings/strands editor, start corner + wiring pattern picker (visual 2×2 diagram), hidden-node ranges (text + "pick on stage"), colour model, lights per node, bulb preview size, tags (chips with autocomplete), buffer style, notes. Edits via `Set` on `/stage/props/{id}/model/...` (03 §16.1).

### 9.4 Local geometry prediction

For responsive drags of large props without waiting for compile + geometry refetch:

* `PixelGeometryCache` holds per-emitter **local** positions (fetched once with `fields=pos_local` per emitter range — or derived: world positions × inverse of the emitter's current world matrix, computed in the viewport worker when the emitter is first grabbed).
* During a transform gesture the viewport worker applies the predicted world matrix to that emitter's range on the GPU (a per-emitter transform uniform/instance attribute), so a 100 k-pixel prop moves at display rate.
* When the engine publishes the new `geom_version` after the gesture, the worker refetches and swaps (positions should match; a mismatch > 1 mm is logged as a prediction bug in debug builds).
* Model-parameter edits that change topology (node count) are **not** predicted: the prop renders with a "recompiling" shimmer until the new geometry arrives.

### 9.5 Matrix wiring visualizer

Toggle `Shift+W` or automatically when a matrix/tree/custom-grid prop is selected:

* Draws the wire path as a polyline through pixels in wire order with arrowheads every N nodes, a green "IN" marker at node 0 and a red "END" marker, strand/string boundaries in alternating colours, hidden nodes as hollow dots, null pixels (from the port) as grey ticks before the first node.
* Zoomed in (> 20 px per node): node numbers (wire index, 1-based display to match xLights conventions — VERIFY xLights display base) render as labels.
* "Walk" scrubber: drag a slider to highlight node k on stage *and* (optionally, Output mode) light that physical node via test pattern "single node k" (§11.5) — the fastest way to verify start corner and direction on a real matrix.

### 9.6 Import flows

```
File drop / Import… ─► detect importer by extension/content (xlights_rgbeffects.xml, .xmodel, WLED JSON / mDNS device, CSV, scan result)
   ─► options dialog (units, scale, axis mapping, merge vs replace, name collisions policy)
   ─► dry run: cmd.apply{ commands:[Stage(Import{…, opts.dry_run})], dry_run: true } → ImportReport (03 §14.1)
   ─► Review screen:
        left: report (n props/groups/controllers created; warnings S0xxx; unsupported model types; renamed items)
        right: 3D preview of the stage diff (new props as cyan ghosts, replaced as amber, removed as red outline)
   ─► Apply → real Import (one undo entry, label "Import xLights layout (312 models)") → camera frames new content
```

* Large imports show progress from the engine job (`diag` "importing…" with progress), cancellable before apply.
* After import: optional "Patch now?" jump to Output mode with imported controllers pre-selected.

### 9.7 Groups, selections, canvases, surfaces

* **Props list** (dock): tree by assembly, filter by tag, search; drag to reorder `emitter_order` (`ReorderEmitters`) with a warning that this changes pixel order (topology change; state remapped, 03 §8.4).
* **Selection builder:** query field with syntax highlighting and autocomplete (03 `parse_selection` errors shown inline); live match count and highlight on stage (dynamic globs show "dynamic" chip per 03 Q12).
* **Canvas editor:** canvas bounds handles in the Canvas view; projection kind; resolution; "Fit to members".
* **Surface/warp editor (M3):** surface preview (surface stream) with mesh-warp control points (`SetWarpPoints` gesture), masks drawing, soft-edge blend widths with a live gradient overlay; keyboard nudge of selected points (arrow = 1 px, Shift = 10 px in output space).

---

## 10. 3D preview and output-faithful preview

### 10.1 Renderer architecture (viewport worker)

```ts
// preview/viewport.worker.ts
interface ViewportInit {
  canvas: OffscreenCanvas; backend: 'webgpu' | 'webgl2'; dpr: number;
  quality: { bloom: boolean; bloomScale: 0.25 | 0.5; msaa: 0 | 4; maxPoints: number };
}
type ViewportMsg =
  | { t: 'geometry'; topo: bigint; geom: bigint; pos: ArrayBuffer; emitter?: ArrayBuffer; flags?: ArrayBuffer; emitters: EmitterInfo[] }
  | { t: 'pixels'; epoch: number; format: PixelFormat; first: number; count: number; decimate: number; data: ArrayBuffer; stale?: boolean }
  | { t: 'camera'; cam: CameraState; animateMs?: number }
  | { t: 'input'; ev: PointerLikeEvent }                    // orbit/pan/zoom handled in-worker
  | { t: 'overlay'; layer: OverlayLayer; data: unknown }    // selection outlines, gizmo, wiring, labels
  | { t: 'emitterTransform'; emitter: number; mat4: Float32Array }   // §9.4 prediction
  | { t: 'mode'; colour: 'design' | 'output' | 'wire'; exposure: number; showScenery: boolean; bulbScale: number }
  | { t: 'resize'; w: number; h: number; dpr: number };
```

Picking (click → which pixel/emitter) is done in the worker by GPU ID-buffer readback (async, 1–2 frames; acceptable for clicks) or CPU BVH over emitter bounds for hover.

### 10.2 Point rendering

* **Instanced quads via vertex pulling**: one draw call; vertex shader reads `pos[i]` and colour `col[i]` (from the storage buffer / texture per §5.4), outputs a camera-facing quad sized `max(bulb_m · scale projected, minPx)`; fragment draws a soft disc with a hot core (Gaussian falloff) in **linear HDR** into an `RGBA16F` target. WebGPU has no point-size > 1 px, hence quads, not `POINTS`.
* **Decimated instances:** when the stream is decimated by `d`, instance i maps to pixel `first + i·d`, and quads are scaled by `√d` in area so overall light flux stays comparable.
* **Additive blending** (light adds) with depth test against scenery but no depth write for bulbs; ordering-independent.
* **Unlit/dark pixels** render as a faint physical bulb (dim grey disc, toggle "show unlit bulbs") so geometry stays visible in blackout.
* **Bloom:** threshold-free physically-based bloom (mip chain downsample/upsample, 5 levels, ¼ res on tier ≤ 2), then tonemap (AgX default; ACES option) and sRGB output. "Light as content" (spine §16).
* **Scenery:** meshes/images (03 Scenery) rendered with a dim, desaturated material, receiving *no* lighting from LEDs in M1 (optional "light spill" approximation: screen-space glow onto scenery, M3).

### 10.3 Budgets (viewport worker, per frame)

| Item | Budget (tier 2, 1080p) |
|---|---|
| Colour upload (1 M px rgb8 = 3 MB) | ≤ 1.0 ms (`writeBuffer`/`texSubImage2D`) |
| Bulb pass (1 M quads, small) | ≤ 3.0 ms GPU |
| Bloom + tonemap | ≤ 1.5 ms GPU |
| Overlays (selection, gizmo, labels) | ≤ 0.5 ms |
| Total viewport GPU | ≤ 6 ms at 60 Hz |

Over budget for 2 s → step down: bloom scale ½ → ¼, then point budget halves (requests higher `decimate`), then preview rate 30 → 15 Hz. Steps back up after 10 s of headroom.

### 10.4 Cameras and bookmarks

* Orbit (LMB/one finger), pan (MMB/Shift-LMB/two fingers), zoom (wheel/pinch, toward cursor), fly mode (`Shift+F`, WASD) for big stages.
* `Home` frames all; `.` frames selection.
* **Bookmarks:** `Ctrl+1..9` in the viewport (when focused) saves personal bookmarks; `1..9` recalls with a 200 ms eased move. Shared bookmarks are `Stage.views` (03 `View`), managed in a bookmarks popover ("Save as shared view" → `AddView`). An "Audience" view (front, eye height 1.7 m at a configurable distance) is auto-created for new projects.

### 10.5 Colour modes: design vs output-faithful vs wire

| Mode | Source | What it shows | Use |
|---|---|---|---|
| **Design** (default) | `pixels` tap 0 (master linear → sRGB8) or `rgb16f` locally | What the content *intends*, before per-output processing | Content creation |
| **Output-faithful** | Proposed `pixels` tap 3 `output_light` (§25.3 R4): per-pixel emitted light after 04's colour pipeline in its normative order (SC-04-1, 04 §5.1: output · port · prop brightness and power limiting on linear duty → look curve → calibration → gamut → explicit-W merge and W extraction → encode curve → dither/quantize; the master Frame already arrives intensity-scaled and strobe-limited from 05, ERRATA E8), converted to linear display RGB by the engine using each emitter class's primaries and calibrated white | What the LEDs will actually emit (dimmer when power-limited, quantization steps at low brightness, W channel rendered as its CCT) | Pre-show checks, power planning |
| **Wire** | `pixels` tap 1 (post-pipeline wire bytes, rgbw8) | False-colour per channel byte values; hover shows `R G B W` bytes and the device/port/universe/channel | Debugging colour order, gamma, patch |

* R4 is accepted (01 §10.8 tap 3). When the engine runs 04's GPU colour path, tap 3 frames carry the readback latency (+1–2 frames, 01 SC-11, ERRATA E7) and their header epoch is the epoch of the encoded bytes; the viewport matches them against geometry by that epoch (§5.2), so a swap never mixes layouts.
* Until the engine implements R4 (M1–M2), Output-faithful is approximated client-side from tap 1 for RGB8 linear-encode outputs only (inverse encode curve unknown otherwise) and the toggle shows "approximate".
* Output-faithful mode adds an **LED look** panel: diffuser (bulb size multiplier), viewing distance (bloom radius), exposure (EV ±3), "show power-limited props" (props whose PSU is limiting get an amber outline, from `MeterBlock.power` + 04 PSU mapping, and every PSU with a `PowerLimiting` health issue).
* **Overrides indication:** when blackout/freeze/dim (01 §16.2) is active, the preview shows a corner badge and, for blackout in output-faithful mode, renders black (because that is what the rig shows), with a ghost of design colours at 10 % to keep orientation.

### 10.6 Overlays in the 3D view

Selection outlines (emitter bounds + pixel highlight), other clients' selections (presence colours), gizmo, wiring visualizer (§9.5), labels (prop names, toggled `N`), device-health tint (props whose controller is Offline: red dashed outline; Degraded: amber), unpatched strings (03 S0802: grey hatched), DMX fixture beams (M6: cone approximation), canvas bounds, surface quads.

### 10.7 2D preview (lightweight)

For the PiP on tier-0/1 devices and the tablet build: a Canvas 2D or WebGL2 orthographic front-view raster of the decimated pixel stream (cached projected positions → screen bins, max 300 k points), additive glow via a precomputed sprite. Same colour modes.

### 10.8 Multiple viewports

Each viewport is a worker with its own camera; all share one pixels stream per (tap, params) via the decode worker fan-out (the decoded buffer is transferred to the first viewport and copied — `ArrayBuffer.slice` — for others; with SAB, shared read-only).

### 10.9 Failure behaviour

* GPU context lost (worker): recreate context and re-upload geometry (kept in worker memory); show "Preview restarting" for ≤ 1 s. Three consecutive losses in 60 s → fall back to the 2D preview and toast.
* Stream stalls (> 500 ms without frames while connected): "stale" badge; the last frame stays.
* Geometry fetch fails: retry with backoff; preview keeps the last good geometry if any; otherwise it draws an approximate bounding box per prop computed from the Document (transform × model extent from the `PropModel` parameters), with a "geometry unavailable" banner.

---

## 11. Output/Patch mode

### 11.1 Layout

```
┌ Devices (left) ──────────┬ Patch canvas (centre) ─────────────────────────────────┬ Inspector ─────────┐
│ ▸ Configured controllers │ Controller "Falcon F16" 10.0.1.50 ● Online 41 fps 3 ms │ Port 3             │
│   ● Falcon F16           │  P1 ███ Arch 1 ███ Arch 2 ░gap░ ███ Arch 3 ▏ 450/1024 px │ IC  WS2811 ▾       │
│   ⚠ WLED garage          │  P2 ███████ Megatree s1-8 ██████████   ▏ 800/1024        │ order GRB ▾        │
│   ✕ ArtNet node (offl.)  │  P3 ▒▒ (empty) — drop props here                        │ null 1/0  rev ☐    │
│ ▸ Discovered (not added) │  …                                                      │ brightness ▬▬▬○ 80% │
│   ◌ WLED-kitchen  [Adopt]│ ───────────────────────────────────────────────────────│ max current 6 A    │
│   ◌ ArtNet 2.0.0.7 [Adopt]│ Universe map ▾ (sACN, net 10.0.1.0/24)                 │ [Identify] [Test ▾]│
│ ▸ Serial / USB           │  U1 ████████████████▏ U2 ████████░░░ U3 ⚠ collision…   │ power est 4.1 A    │
└──────────────────────────┴─────────────────────────────────────────────────────────┴────────────────────┘
```

### 11.2 Devices panel

* **Configured controllers** from `/stage/controllers` (03) with live `DeviceHealth` (04 §12.2) from the `devices` topic: state chip (Online ● / Degraded ▲ / Offline ✕ / Unknown ◌ / Stale ◷ / SendOnly ↗ / Disabled –), fps, RTT, errors/s, reasons on hover (`HealthReason` → text: "Not subscribed to universe 12", "Send errors: host unreachable", "Power limiting").
* **Discovered** (04 `DeviceEvent::Discovered`): name, IP, MAC, vendor/model/firmware, protocols, LED count (WLED). `[Adopt]` → `StageCommand::Controller(Adopt{discovery_key, template})` using `suggested` (04 §13.1); one click gives a working DDP controller for a WLED.
* **Conflicts:** `SourceConflict` (another sACN source with ≥ priority), `DuplicateCid` → red banner with remedy buttons ("Regenerate CID", "Raise priority").
* Context menu: Enable/Disable (`Set /stage/controllers/{id}/enabled` — the one `enabled` field, on 03's `Controller`; 04 reads it as `/outputs/{controllerId}/enabled`), Identify, Open device web UI (opens `http://ip/` in system browser; desktop only), Rename, Remove.

### 11.3 Port strips (patch canvas)

* One horizontal strip per port; segments proportional to node count: `PortRun::String` (prop colour + name + string index), `Gap` (hatched), null pixels (grey ticks), `Fixture` (DMX: address range). Capacity bar against `max_pixels` (04 controller DB) — over capacity turns the overflow red (S0803, truncated output).
* **Drag & drop:** props/strings from the props list or directly from the 3D view (drag a prop onto a port strip) → `PatchRun`; reorder within/between ports → `MoveRun`; `Delete` → `UnpatchRun`. Ghosted until confirmed (§4.5).
* **Auto-patch:** select controller + props → "Auto-patch ▾ Fill ports / One prop per port / Balance current" → `AutoPatch` (03 §12.5), with a preview diff before apply.
* **Duplicate patch** (S0801) shows both segments, second one striped red with "not output" label and a "Make mirror copy" fix (sets `mirror: true`).
* **Unpatched strings** list (S0802) at the bottom: drag targets.
* **Port inspector** edits two documents that the UI presents as one form (ERRATA E3):
  * **Wiring/addressing** — 03 `Port` and `PortAddressing` (`/stage/controllers/{id}/ports/{portIndex}/…`): runs, null pixels, reverse, grouping, addressing mode, universe/start channel. This is the single addressing description.
  * **Protocol, colour, power** — 04's embedded `PortOutput` (data-only types in `lux-stage::output_doc`, field specs owned by 04): IC (`IcDb::search` with autocomplete), colour order (with a visual RGB test), `ColorProfile` brightness, `LookCurve`/`EncodeCurve` (two separate curves per SC-04-1; there is no single "gamma" field), `PowerModel` current limits. Universe packing conventions (170/128 per universe, split, pad) come from 04's `UniverseLayout`; controller-wide protocol options from `ControllerOutput`/`ProtocolSettings` (one name; the former 03 `ProtocolConfig`, `rate_hz`, `universe_size`, `Port.gamma`, `Port.brightness` and `Port.max_current_ma` no longer exist).
  * Live-adjustable port params use the path `/outputs/{controllerId}/ports/{portIndex}/{param}` (ERRATA E4, SC-03-5 amended), where `portIndex` is the physical port number shown on the strip (stable by definition), e.g. `/outputs/01J…/ports/3/brightness`. Port selection (`SelRef { k: 'port', controller, port }`, §6.3) uses the same physical number.

### 11.4 Universe map

Canvas grid (Canvas 2D, virtualized): one row per universe (or per DDP port range), 512 cells (channels) wide, cells coloured by the prop occupying them (from `output.plan` summary, 04 `PlanSummary`, §25.2), pixel boundaries every 3/4 channels, unused channels dark.

* Collisions (W0461 / S0805) render as diagonal red stripes with a tooltip listing both claimants.
* Hover a cell: universe, channel (1-based), pixel index, prop + node, IC/colour-order slot (R/G/B/W).
* Click a cell → selects the prop/port; double-click → identify that pixel (test pattern "single node").
* Header row: protocol, destination (unicast IP / multicast group), packets/frame, bytes/s per NIC (`PlanSummary`).

### 11.5 Identify and test patterns

| Action | API | Pattern | Safety |
|---|---|---|---|
| Identify device | `output.identify { controller, port?: null, pattern: "blink" }` (01 §10.3, R10) → 04 `OutputCmd::Identify` (emergency identify) | Byte-level whole-device blink at `identify_max` (04 §6.6, default 100 %: the user does not want brightness caps; still adjustable) | Works even if Render stalls (04 §10.8); auto-off after 10 s unless held |
| Identify port | `output.identify { controller, port, pattern: "blink" }` → `OutputCmd::Identify{dev, port}` | Whole-port blink (no pixel identity needed) | Works even if Render stalls |
| Identify port number | `output.test_pattern { controller, port, pattern: { kind: "Count" }, on }` | Port/pixel numbering on the first pixels (Render-generated) | — |
| Identify prop | `output.identify { target: { prop } }` (R10) | Chase first 10 pixels of the prop, then blink (Render-generated, needs pixel identity) | — |
| Test pattern per port | `output.test_pattern` with 04's `TestPatternRequest { controller, port?, pattern: TestPattern, on, confirm? }` (R10) | 04 `TestPattern`: `SolidR/G/B/W`, `ColorOrder` (R,G,B,W on pixels 1–4 then repeat), `Chase{speed_hz}`, `SingleNode{k}`, `GradientRamp` (gamma check, 04 O25), `Count`, `FullWhite` | Brightness at `SafetyCaps.identify_max` (default 100 %, no cap unless the user lowers it; adjustable in `[0, 1]`); `FullWhite` (power test) requires hold-to-confirm, shows estimated amps first and sends the `confirm` token |
| Walk nodes | slider → `SingleNode{k}` at 15 Hz max | §9.5 | — |

* **Where patterns are generated (ERRATA E13).** Everything that needs pixel identity (test patterns, identify-prop, walk nodes, and 08's camera scan) is generated **on Render** as a master-Frame override over the covered devices' pixels and passed through 04's *scan* `ColorProgram` (calibration and dither off, fixed W policy). Output only does the byte-level emergency identify and records `pattern_sent` timestamps. The Studio therefore uses exactly 04's `TestPattern`/`TestPatternRequest` (04 §10.8.1, mirrored in `lux-api::proto` and generated into `src/gen/proto.ts`); it declares no pattern enum of its own. Test-pattern frames are ordinary frames, so the 3D preview in Output-faithful/Wire mode shows them too.
* **Scan mode (M5, 08 camera auto-mapping).** The Studio's camera-mapping wizard drives 04's exclusive `ScanMode { program, devices }` through 08's tools (01 `LiveOp::Output(Scan)`), gated by the `scan.run` permission (SC-08-1). The UI shows the scanned devices with a "SCAN" chip, other devices keep running; scan is refused under show lock (the wizard explains why) and is cleared by blackout or panic, which the wizard reports as "scan aborted".

* Identify/test buttons glow while active; an "Active test patterns: 3 — Stop all" chip appears in the status bar whenever any test overlay is on (so a forgotten test pattern is never on during a show). Entering Show mode stops all test patterns (with toast).
* When outputs are **disarmed** (01 §16.2), identify/test still works only if the device is enabled; the UI explains "Outputs disarmed — test patterns are sent; show content is not".

### 11.6 Power panel

* PSUs and their assignments (04 power model) with live meters from `MeterBlock.power`/`PsuMeter`: estimated amps vs rated (bar with derate line), watts, limiting indicator (glow `state.warn` when `limiting`), min gain this second.
* "Measure" calibration wizard (M3, 04 §6.2): lights a port at full white (hold-to-confirm, explicit current warning), user enters measured amps, wizard sets `ma_per_channel` scale.
* Colour calibration wizard (M3): white balance and gamma check patterns, primaries entry (xy) with a chromaticity diagram preview using 04's `primaries_to_matrix`/`cct_to_xy` helpers (exported to TS via wasm or reimplemented with golden parity tests).

---

## 12. Session grid UX

### 12.1 Layout

```
          Track 1 ▾   Track 2 ▾   Deck A    Deck B   │ Master  ▏Scenes
 ┌──────┬──────────┬──────────┬─────────┬─────────┬─┴──────┬────────────┐
 │  1   │ [▶ Plasma]│ [■ Chase]│ [  ]    │ [◷ Rain]│        │ ▶ Intro     │
 │  2   │ [  Fire ] │ [  ]     │ [■ Wave]│ [  ]    │        │ ▶ Verse     │
 │  3   │ [  ]      │ [  Noise]│ [  ]    │ [  ]    │        │ ▶ Drop  ◷2  │
 │ stop │   ■       │   ■      │   ■     │   ■     │  ■ all │             │
 ├──────┴──────────┴──────────┴─────────┴─────────┴────────┴────────────┤
 │ track headers: colour chip (glow = color_avg), name, xfade A/B/Thru, mute/solo/cue, mini meter   │
 └──────────────────────────────────────────────────────────────────────────────────────────────────┘
```

* Columns = tracks in `track_order` (layer order per 05 SC-05-8: left = bottom layer, with a toggle "show top layer first"); groups fold/unfold (children indented, group column launches the scene restricted to descendants, 05 §9.4).
* Rows = scenes. Virtualized both directions (≥ 64 tracks × 512 scenes smooth).
* The grid is rendered as DOM for focus/a11y with `content-visibility: auto`; clip tiles are lightweight (one element + a shared canvas layer for glows/progress rings).

### 12.2 Clip slot states

From `SessionSnapshot` (05 §21.1) via `live.state`, plus the Document (clip present, colour, follow actions, launch mode) and 05 `SessionRtEvent`s (`ClipStarted`/`ClipStopped` carry `song_secs`, `content_offset` and `transition`, ERRATA E10, so the same events drive the session grid and the timeline's growing record blocks).

| State | Visual (colour + shape/glyph; never colour only) | Source |
|---|---|---|
| Empty | dark inset well; stop square if `has_stop` | doc |
| Has clip (stopped) | bevelled tile in clip colour at 35 % glow; name; static thumbnail | doc |
| Queued (pending launch) | tile outline blinks at quant grid (phase-locked §4.8) + ◷ glyph + countdown "2.3" beats | `pending.at_beat` |
| Playing | tile at full glow; glow colour = track `color_avg`; ▶ glyph; progress ring (loop position) | `TrackSnap.playing`, `clip_pos`, `progress` |
| Outgoing (transition) | dimming tile with ⇢ glyph and transition progress | `TrackSnap.outgoing` |
| Stopping (pending stop) | fast blink + ■ glyph | pending Stop |
| Launch delayed (graph not ready) | amber ◷ + "waiting for compile" tooltip | `LaunchDelayed` / I05-LAUNCH-DELAYED |
| Error (graph failed) | red ✕ corner, tile still launchable (renders black) | diag + `GraphCompileState::Failed` |
| Recording | red ⏺ ring | 06 record state |
| Overridden arrangement (track) | header shows "SESSION" chip; BTA button glows | 06 SA-2 |

Launch modes and follow actions are indicated by small corner glyphs: gate ⏵|, toggle ⏯, repeat ↻; follow action ⤳ with a countdown ring to `follow_due` when the clip plays (requires `follow_due` in `TrackSnap`, §25.3 R11).

### 12.3 Clip thumbnails

* **Static poster:** `Clip.thumbnail` (05, `AssetId`). Generated automatically the first time a clip has played for ≥ 2 s while visible: the Studio rasterizes the clip's track tap (tap 2, see below) to a 160×90 front-view image, uploads it as an asset and sets `clip.thumbnail` with `undo: Skip` (cosmetic, system-like op; §25.3 R12). User can "Set thumbnail from current frame" or "Choose image".
* **Live thumbnail:** for *playing* clips on visible tracks, a `pixels` tap 2 stream (track N, `rate_hz 15`, `decimate 4..16`, `rgb565`) is rasterized client-side into the tile using the cached **front-view projection** of pixel positions (computed once per geometry version: each pixel → tile bin). Cost: ≤ 0.2 ms per tile per update in the decode worker (bins precomputed; one pass over ≤ 60 k decimated pixels). Max 16 live tiles; beyond that, posters.
* Hover a non-playing clip for 600 ms (edit mode only): optional "preview on cue bus" (05 cue mix, M2) shows its live output in the PiP without affecting the main output.

### 12.4 Interactions

| Input | Action | Protocol |
|---|---|---|
| Click / tap clip | Launch (quantized) | `clip.launch {track, clip}` on **pointerdown** (not click) for minimum latency |
| Release (gate/repeat modes) | Release | `clip.launch`… `ClipOp::Release` on pointerup / pointercancel |
| Double-tap pending clip within 300 ms | Launch now (05 §9.3) | `clip.launch {quantize: "now"}` |
| Click stop square / track stop | Stop track | `clip.stop {track}` |
| Scene ▶ | Launch scene | `scene.launch {scene}` |
| Stop all | `scene.stop_all` | |
| Drag clip to slot | Move (Alt = copy) | `SessionCommand::MoveClip` / copy |
| Drag graph/preset from browser to slot | Create clip | `SessionCommand::CreateClip` (+ graph create) |
| `Ctrl+Enter` on a selected slot | Launch selection (multi-select launches together in one envelope of live ops) | `clip.launch` ×N batched in one JSON-RPC batch |
| Arrow keys / `Enter` | Navigate / launch focused slot | |
| Right-click | Clip menu: rename, colour, launch settings, follow actions, quantize, duplicate, delete, open graph, set thumbnail | |

* **Velocity:** pointer pressure (if available) or fixed 1.0; MIDI pads send real velocity via mappings (05).
* **Multi-touch:** each finger launches independently; gate clips track their pointer id.
* **Selection vs launch:** in edit mode, clicking the clip *name area* selects without launching; the tile body launches. In Show mode the whole tile launches. A preference "Click selects, double-click launches" exists for editing-heavy users.

### 12.5 Clip detail (dock)

Clip properties (05 §3.3): timing (base, length, loop, start offset, rate), launch (mode, quantize, legato, velocity amount, retrigger), follow actions (A/B with chance %, time), fades (in/out, curve), tags, energy, transition override, launch preset; plus the clip's exposed params (graph presets pads and knobs) and clip envelopes (06 §4.5) editor.

---

## 13. Mixer UX

### 13.1 Channel strip

```
┌──────────────┐
│ ● Deck A  ▾  │  colour chip (glow = color_avg × mean), name, kind
│ ┌──────────┐ │
│ │ inserts  │ │  insert slots: name, bypass toggle, dry/wet mini-knob; drag to reorder; + to add effect graph
│ │ ▣ Mirror │ │
│ │ ▢ Trails │ │
│ └──────────┘ │
│ sends ◔ ◔ ◔  │  send knobs per bus (pre/post toggle on long-press)
│ blend [Add ▾]│  blend mode (warning badge W05-XFADE-NORMAL / "will occlude")
│ scope ◎ Tree │  track scope chip (selection) + feather
│  A  THRU  B  │  crossfader assign
│ ┌──┐ ┌──┐    │
│ │▓▓│ │█ │    │  fader (opacity or intensity per fader_target) + meter (mean bar, peak hairline, colour fill)
│ │▓▓│ │█ │    │
│ └──┘ └──┘    │
│ int ◔ 1.00   │  intensity knob (HDR > 1 marked)
│ [M] [S] [C]  │  mute / solo / cue (preview)
└──────────────┘
```

* **Meters show output light, not "audio level":** mean luminance (solid fill, colour = `color_avg` tonemapped) and peak luminance (hairline, 1.5 s hold) of what the strip contributes (05 §6.4). Scale: linear 0–1 with an HDR region above 1 (up to 4, compressed) marked with a hatched band.
* **Master strip:** grand master (`/master/intensity`), crossfader, FTB (fade-to-black time), flash, master inserts (FX rack), master pre/post meters, **strobe limiter** indicator (engaged zones count + gain reduction; persistent red "LIMITER OFF" badge with who/when if disabled, W05-LIMITER-OFF), output-safe status (blackout/freeze/dim chips). Ownership (SC-05-9, ERRATA E8): `/master/intensity` and the strobe limiter are 05's and act on the master Frame; per-output brightness and power limiting are 04's and are shown on the power meters and in Output mode. There is no `/master/brightness` and the UI never offers one. Disabling the limiter (and editing `SafetyCaps`/`PowerModel`) needs the `safety.config` permission (SC-08-1, never grantable to agents); the control is hidden for roles without it.
* **Power meters** in the master section: total estimated amps / watts across PSUs, with the worst PSU's ratio; click opens Output mode power panel.
* **Bus strips** (returns): same anatomy minus clip slots; input mode; xfade assign.
* **Group strips:** fold/unfold children.
* Inserts open the effect graph in Content mode (double-click) or show their exposed params inline (expand arrow).

### 13.2 Interactions

* Fader/knob gestures per §4.7. Double-click resets to default (edit mode: committed; show mode: live value = default). `Alt`-drag = fine.
* Solo-in-place, solo-safe toggle (long-press S).
* Drag a strip header to reorder tracks (`ListOp::Move` on `track_order`).
* Strips width: normal (88 px) / narrow (44 px: fader + meter + M/S only) / wide (exposed params). Mixer scrolls horizontally with master pinned right.
* Meters and faders are drawn on one canvas per visible strip group (imperative, rAF, ≤ 0.5 ms per 32 strips).

---

## 14. Deck layout UX

Shown in Perform mode when the session has `Track.ui.layout = "decks"` on the deck tracks (05 §7.3) or the user switches the Perform view to "Decks". Inspired by the *workflow* of Jinx!/Glediator (two decks, crossfader, fast effect switching, auto-change) — **not** their visual design: our layout, typography and styling follow §7 exclusively.

### 14.1 Layout

```
┌──────────── DECK A ─────────────┐ ┌──────── CENTER ────────┐ ┌──────────── DECK B ─────────────┐
│  ┌───────────────────────────┐  │ │  ┌──────────────────┐  │ │  ┌───────────────────────────┐  │
│  │  live deck preview        │  │ │  │  master preview  │  │ │  │  live deck preview        │  │
│  │  (track tap, 2D front)    │  │ │  │  (output-faithful│  │ │  │                           │  │
│  └───────────────────────────┘  │ │  │   optional)      │  │ │  └───────────────────────────┘  │
│  bank 1/4 ◂ ▸                   │ │  └──────────────────┘  │ │  bank 2/4 ◂ ▸                   │
│  ┌──┬──┬──┬──┐                  │ │  FX RACK (8 pads)      │ │  ┌──┬──┬──┬──┐                  │
│  │▶ │  │  │  │  4×4 clip pads   │ │  [Strobe][Mirror]      │ │  │  │◷ │  │  │                  │
│  ├──┼──┼──┼──┤  (thumbnails)    │ │  [Kaleido][Hue]        │ │  ├──┼──┼──┼──┤                  │
│  │  │  │  │  │                  │ │  [Invert][Trails]      │ │  │  │  │  │  │                  │
│  └──┴──┴──┴──┘                  │ │  [Blur][Colorize]      │ │  └──┴──┴──┴──┘                  │
│  deck FX: [FX1] [FX2]           │ │  momentary ◉ / latch ○ │ │  deck FX: [FX1] [FX2]           │
│  ┌─┐ deck level                 │ │  AUTO ◉ next in 6 bars │ │                 deck level ┌─┐  │
│  │█│ (opacity, pickup ghost)    │ │  BPM 128.0  [TAP] Link │ │                            │█│  │
│  └─┘                            │ │ A ═════════○════════ B │ │                            └─┘  │
└─────────────────────────────────┘ │   crossfader (large)   │ └─────────────────────────────────┘
                                    └────────────────────────┘
```

### 14.2 Behaviour

* Deck pads = the deck track's slots, banked by `bank_size` (05 `DeckPresetOptions`, default 16) with bank arrows; pad states as §12.2.
* **Crossfader:** large horizontal fader bound to `/master/crossfader`; curve selector (Linear/DipFree/EqualPower/Cut/Shaped) and reverse ("hamster") in a long-press menu; `Cut` curve gets a snappier visual. Keyboard: `,`/`.` nudge, `Shift+,`/`.` slam to A/B.
* **Active deck** indication: the deck with crossfader gain ≥ 0.5 gets a brighter frame; during auto-pilot fades the crossfader cap animates from engine values (not locally).
* **FX rack pads** bind to master insert bypass (05 §7.3: momentary or toggle per pad; long-press switches mode). Momentary pads send `live.set bypass=false` on pointerdown and `true` on pointerup/pointercancel; multi-touch supported.
* **Auto-pilot:** toggle + state text from `SessionSnapshot.autopilot` (Off / Armed "next in 6 bars" / Loading / Fading / Suspended "manual hold 8 bars"); settings popover maps to `AutoChangeSpec` (interval, fade, policy, candidates). Manual touches visibly suspend it (05 §7.4).
* **Deck preview** tiles render the deck track tap (§12.3 rasterizer at larger size, 30 Hz when local).
* Adding Deck C/D: just more tracks assigned A/B/Thru; the layout grows to 4 columns at ≥ 1600 px width.

---

## 15. Arrangement / timeline UX

### 15.1 Structure

```
┌ Ruler: bars.beats │ timecode/seconds (toggle) │ loop region │ punch region │ markers ─────────────────┐
├ Tempo lane (collapsible): tempo points & ramps; meter changes                                          │
├ Audio reference lane: waveform (peaks), offset handle (06 §11)                                         │
├ Track lane "Deck A"  [SESSION override chip]  ████ Plasma ████   ██ Wave ██                            │
│   ├ automation: Opacity        ───────╱‾‾‾‾╲______                                                      │
│   └ automation: Plasma › speed ...                                                                      │
├ Global lanes: Master / Buses / Macros / Outputs / Stage / Transport groups (06 §4.4)                     │
└ Playhead (interpolated, §4.8) · follow toggle · record arm ● · BTA ⟲                                    │
```

* Rendered on **one Canvas 2D layer per region** (ruler, lanes, overlay) in a worker via OffscreenCanvas where available; DOM only for headers/inspectors. Virtualized lanes; visible-range culling of clips/points.
* Time mapping uses 06's tempo map compiled locally into a TS `TempoMapRt` (piecewise beats↔seconds), from `/arrangement/tempo` in the mirror; parity with Rust guaranteed by golden vectors (§27.2).

### 15.2 Zoom, scroll, snap

| Control | Behaviour |
|---|---|
| `Ctrl+wheel` / pinch | horizontal zoom around cursor (range: 1 px/bar … 2 000 px/beat) |
| `Alt+wheel` | lane height zoom |
| `Z` | zoom to selection; `Shift+Z` zoom to fit song |
| Wheel / two-finger | scroll; `Shift+wheel` horizontal |
| Snap | adaptive grid: the coarsest of {8 bars … 1/64 beat} whose spacing ≥ 12 px; `Ctrl+1..5` force grid; hold `Alt` (or `Cmd` on macOS) while dragging to bypass snap; snap targets also include markers, clip edges, playhead |
| Time base | lanes in `Beats` or `Seconds` base (06 `TimeBase`); seconds-based lanes show a clock glyph and snap to seconds/frames (at project fps for TC) |

### 15.3 Clips on lanes

* Drag clips from the browser/session to lanes → `PlaceClip{mode: Overwrite}` (06); move (`MoveClips`), resize edges (`ResizeClip`, trimming offset at start), split (`S` at playhead or `Ctrl`-click), duplicate (`Ctrl+D`), make unique, mute (`0`), fades (corner handles), crossfades by overlapping (A-2 enforced by the engine; UI previews the resulting trim/crossfade during drag).
* Drag gestures use `GroupRef::Gesture` with coalescing key `MoveTimelineClips` (06 §5.4); predicted locally (positions only) with snapping applied client-side so prediction matches the command.
* Clip blocks show colour, name, loop boundaries ("notches"), warp mode glyph, and a mini **filmstrip** of the static poster thumbnail repeated (no per-frame render in M4; an offline-rendered filmstrip via 06's offline renderer is M5+).

### 15.4 Automation drawing and editing

| Tool | Key | Behaviour |
|---|---|---|
| Pointer | `V` | select/move points (marquee), drag segments vertically (offset values), `Alt`-drag segment = change curvature (`Curve::Power{k}`), double-click adds a point |
| Pencil | `B` | freehand draw; samples every pointer event; on release (or every 100 ms while drawing for live feedback) thinned with RDP (same tolerance rule as 06 §10.6, run in the layout worker) → `SetPoints{lane, range, points}` with coalescing `AutomationDraw{lane}` gesture; Discrete lanes draw steps |
| Line | `L` | click-drag a straight ramp replacing the range |
| Curve shapes | toolbar | insert LFO-shaped automation (sine/tri/saw/square) over the selected range at grid rate — a client-side generator producing `SetPoints` |
| Eraser | `E` | deletes points in dragged range (`SetPoints` with empty points over range) |

* Values are displayed in **native units** (06 K4) with the param's unit; the vertical axis uses the param's curve (log for Hz) so drawing feels like the knob.
* **Lane creation:** "Show automation" from any param context menu (§8.7), or arm a param and record (§15.5). `AddLane` targets resolve labels via `params.list`; orphan lanes (W0601) show red with "Retarget…" (picker over params).
* **Overridden params** (06 SA-6, `arr_overridden`): lane drawn desaturated with an orange "overridden" bar; BTA per param from the lane header.
* Copy/paste points across lanes of compatible kinds; paste at playhead.

### 15.5 Recording UX

* Global record arm (`R`, red ● in the transport); punch region toggle; count-in/pre-roll indicator (06 §7).
* Automation record modes (Touch/Latch/Write) selector in the transport (06 §10.4); per-param record-enable via the lane header.
* While recording: recorded lanes show a live red trace drawn from the LiveBus values (client-side preview only; the authoritative points arrive with `CommitTake`); session launches appear as growing red clip blocks.
* After commit: one undo entry "Record take N" (06 §10.6) highlighted in the history panel; W0631/W0632 diagnostics surface as lane badges ("lossy segment").

### 15.6 Markers, regions, timecode

* Markers lane: add (`M`), rename inline, colours, marker actions (06 §4.2) via inspector; jump with `[`/`]`.
* Loop/punch regions drag in the ruler.
* Timecode display (big readout toggle) shows chase state (locked/freewheel/lost) from 06's timecode status, with source and offset.
* "Sync calibration" tool (06 §11.4): click track + flash on a chosen prop; slider for `av_offset`.

---

## 16. Mapping UX (MIDI / OSC / HID / keyboard)

### 16.1 Learn mode

* Toggle **MIDI/OSC Learn** with `Ctrl+M` (or toolbar). The UI enters an overlay state: every mappable control (any widget bound to a `ParamPath` with `ParamMeta.live`, every `Action`-capable button: clip slots, scene launch, stop, transport, FX pads, cue GO, blackout) gets a translucent violet overlay with its current mapping badge(s).
* Click a control → it becomes the **learn target** (pulsing outline) → `mapping.learn.begin { target }` (05 §13.4). Move a hardware control → engine captures, infers type (note/CC/relative/14-bit/NRPN) → `mapping.learn.end` → `MappingCommand::Bind` → patch arrives → badge shows `CC 21 · ch1 · APC40` and the next control can be clicked immediately (learn stays on).
* **Conflicts** (same source already mapped in this layer): inline popover "CC 21 is mapped to Deck B level — Replace / Add (both) / Cancel".
* **Preempted** (another client started learn): toast "Learn taken over by iPad FOH".
* Learn auto-exits after 30 s idle (engine timeout) or `Esc`.
* **Keyboard learn** (`Ctrl+Shift+M`): same overlay, but the next key chord is captured locally and bound as `InputSource::Key(KeyChord)`. Mapped keys are forwarded to the engine as `input.key` (05 §13.1, §21) **only** when they are not Studio shortcuts and focus is not in a text field; a conflict with a Studio shortcut is refused at learn time.

### 16.2 Mapping badges and ghost takeover

* Mapped widgets show a small badge (MIDI ⇄, OSC ⌁, HID ⊕, key ⌨); hover lists sources; badges hidden unless "Show mappings" (`Shift+M`) or learn mode, to keep the UI clean.
* **Ghost (Pickup takeover, 05 §13.5):** when a hardware control's last position differs from the param value and the mapping is not engaged, the fader/knob shows a hollow **ghost cap** at the hardware position with a dotted line to the real value, plus "↕ pick up" hint. Data: per-mapping `{hw, engaged}` for currently visible params (§25.3 R13). The ghost disappears on engagement.
* **Source tag:** when a value is being moved by a controller, the widget briefly shows the source (05 F2: "moved by APC40") so operators understand who is in control. The kind of source is 01's `SourceTag` (01 §5.3: `Ui`, `Midi`, `Osc`, `Hid`, `Key`, `Api`, `Agent`, `CoPilot`, `AutoPilot`, `Cue`, `Automation`, `Script`) from the live-overrides list in `live.state`, refined with the device name from the mapping (R13 `source`); each tag has a fixed glyph (MIDI ⇄, OSC ⌁, HID ⊕, key ⌨, agent/co-pilot ✦, auto-pilot ⟳, cue ▷, automation A).

### 16.3 Mapping browser

Dock panel table (virtualized):

| Column | Content / edit |
|---|---|
| Enabled | toggle |
| Source | device/port, message (`Note 36`, `CC 21 rel(2's)`, `/osc/x`), layer; "learn" button to re-learn source |
| Target | resolved label with breadcrumb (`Deck A › Plasma › speed`), click = reveal widget; orphan → red + retarget |
| Transform | in/out range sliders, curve picker, invert, relative sensitivity/accel, button behaviour |
| Takeover | Jump / Pickup(window) / Scale |
| Feedback | LED feedback spec summary |
| Origin | User / Learned / Profile(template) |

Filters: by device, by target subtree, conflicts only, orphans only. Bulk: delete, enable/disable, move to layer. All edits are `MappingCommand`s (05 §13.9).

### 16.4 Devices and templates

* **Controllers panel:** connected MIDI/HID devices (from engine IO status) with matched `ControllerProfile` (05 §13.6), online state, last message activity light. "Apply template ▾ session / decks / mixer / cues / focused-clip" → `ApplyTemplate`.
* A visual **controller view** for profiles with grid definitions: draws the device (pads/faders/knobs) from `ControlDef`s with live LED feedback colours mirrored from engine state, and per-control mapping labels. Clicking a control in the view selects its mapping.

### 16.5 OSC

* OSC address shown on every param (copy button); "Generate TouchOSC layout" export (05 M2 profile) via the engine.
* OSC learn: same overlay; first non-canonical address captured (05 §13.4).

---

## 17. Modulation UX

### 17.1 Modulators panel

Dock tab listing modulators (05 §12.1) as cards: kind icon, name, colour, enable toggle, scope chip (Global/Track/Clip), compact live visualization (LFO shape with moving phase cursor; envelope follower bar; step sequencer steps with current step lit; ADSR curve with gate state; audio band level). Visuals are driven by the modulator's output slot from the `values` stream (and interpolated phase for beat-synced LFOs using `beatNow()` so it looks smooth at 60–120 fps).

Card expands to its params (live slots under `/modulators/{id}/params/…`). "+" adds a modulator (`AddModulator`).

**Macros:** an 8-knob macro row (scrollable for more) at the top of the panel; `/macros/{id}`; rename/colour inline; button macros as pads.

### 17.2 Drag-to-modulate (Bitwig-style)

```
1. Each modulator card (and macro knob, and audio band in the audio panel) has a "mod handle" (⊕ with the modulator colour).
2. Drag the handle: every modulatable control in view lights up as a drop target (non-modulatable ones dim).
3. Drop on a knob/fader/param row → AddRoute { source, target: path, depth: 0, polarity: default per source, mode: Add }
   (ghosted until confirmed) → the target enters DEPTH-EDIT for 3 s or until pointerup:
4. Drag vertically on the target (or keep dragging after drop) → sets depth (−1..1) via Set /mod_routes/{id}/depth,
   using the gesture protocol (one undo entry for create+depth via a txn: txn.begin → AddRoute → depth sets → txn.commit).
5. Alt+drag on an existing ring edits that route's depth; double-click ring resets depth to 0; Delete on a focused ring removes the route.
```

* **Depth-edit mode** can also be entered by selecting a modulator and pressing `Ctrl` while hovering knobs (all knobs show depth handles for the *selected* modulator — fast assignment of one LFO to many params).
* For Vec/Color params, the drop asks for the component (Color: L/C/h in OKLCh, 05 §12.1).

### 17.3 Modulation rings on knobs

```
           value arc (base, track colour)
        ╭────────────╮
       ╱  ┄┄┄┄┄┄┄┄┄   ╲   ← modulation range arc per route (modulator colour), from base to base+depth (normalized space),
      │   ●            │     bipolar routes draw symmetric arcs
       ╲              ╱   ← resolved-value dot moves live (values stream, rAF)
        ╰────────────╯
```

* Up to 3 route rings drawn concentrically; more routes collapse into one "Σ" ring with a count badge.
* Rings are drawn in normalized param space (05 Q15) while the value tooltip shows the resulting **native** range ("120–480 Hz").
* Route inspector (click ring): source, depth, polarity, curve (with preview plot), mode (Add/Scale/Max/Replace), smoothing, enable; "show in modulators panel".
* W05-MOD-CYCLE diagnostics show a ↻ badge on the involved rings with explanation "one-frame delay".

### 17.4 Modulation overview

A matrix view (sources × targets) for the whole project: cells show depth as a filled bar; click to edit; filters by track/clip. Useful for auditing and for agents' work review (08).

---

## 18. Cue lists and action macros UI (M4)

* **Cue list panel** (05 §15): table of cues (number, label, fade in, delay, follow, notes, action summary) with current (green ▶) and next (amber ▷) rows; big **GO** button (hold-free, instant), BACK, PAUSE, GOTO (double-click row), "Record cue" (`CueCommand::RecordCue` with scope picker), countdown for delays/auto-follow, fade progress bar.
* Notes column is prominent for stage managers; font size adjustable.
* GO is mappable (learn overlay) and defaults to `Space` **only in Show mode with a cue list focused** (to avoid accidental launches while editing).
* **Action macros** (`ui.kind = "macro"`): appear as labelled pads in Perform/Show; editing opens a single-cue action editor.

---

## 19. Show mode and the remote/tablet build

### 19.1 Entering and leaving

| Step | Effect |
|---|---|
| Enter (`Ctrl+6`/`F11`, or automatically when `show_lock` becomes true, 01 §14.4) | `session.set {mode: "show"}` (01 §5.5: faders send live values only, no undo entries); stop all test patterns; close editors with uncommitted text (prompt if dirty); switch to the show layout; fullscreen; Screen Wake Lock (web) |
| Optional show lock | Admin/operator with permission can also toggle `sys.config.set show_lock = true` from the Show surface ("Lock show") — then *all* clients are restricted (01 §14.4) |
| Leave | Hold `Esc` for 2 s (ring indicator) **or** enter a PIN if configured (`prefs.showModePin`, stored hashed locally; it gates only this client's UI, it is not a security boundary — show lock is) |
| Leave while show-locked | Allowed back to edit layouts, but document edits fail with `ShowLocked` until unlocked; the UI shows a lock banner and disables editing affordances |

### 19.2 Show surface layout

Configurable grid of large **show widgets** (stored per project in `/extensions/studio.show_layouts` via `Command::Extension`, 01 §6.1 — round-tripped, no engine effect; or per user in prefs). Default layout (landscape tablet / laptop):

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ ● LIVE  128.0 BPM  [TAP]  1.3.2  Link●   │ out ✓ 41/41  power 62%  │ BLACKOUT │
├───────────────────────────────────────────────────────────────────────────────┤
│  ┌──────────────── preview (2D/3D) ────────────┐   ┌──────── SCENES ────────┐ │
│  │                                              │   │ ▶ Intro               │ │
│  │                                              │   │ ▶ Verse               │ │
│  └──────────────────────────────────────────────┘   │ ▶ Drop     ◷ in 2     │ │
│  ┌─ CUE ───────────────────────────────┐            │ ▶ Outro               │ │
│  │ 12  Verse 2 wash   →  13 Drop       │            └───────────────────────┘ │
│  │ [        G O        ]  [BACK]       │  ┌ MASTER ┐ ┌ FTB ┐ ┌ FLASH ┐        │
│  └─────────────────────────────────────┘  │  ▓▓▓▓  │ │ ●   │ │  ◉    │ [PANIC]│
└───────────────────────────────────────────────────────────────────────────────┘
```

Available widgets: scene list, clip grid subset (selected tracks/scenes), deck panel, crossfader, macro knobs, master fader, FTB, flash, cue list (GO/BACK), action-macro pads, transport, tap, preview, status, BTA, timecode readout, notes, power summary, device summary, blackout, panic.

### 19.3 Touch and ergonomics

* Minimum target 64 px (`touch.showTarget`); spacing ≥ 8 px; no hover-dependent UI; long-press (500 ms) replaces right-click.
* Faders: **relative drag** on touch (touching anywhere on the fader does not jump the value; dragging moves it relative), with an optional "absolute" per widget; vertical faders get large hit areas (full column).
* Multi-touch everywhere (independent pointers); palm rejection heuristics: ignore touches with `width > 40 px` on faders (VERIFY reliability of `PointerEvent.width` on iPadOS Safari).
* Haptics where available (`navigator.vibrate` on Android; none on iOS web).
* Text is ≥ 18 px; state glyphs ≥ 16 px.
* Orientation: landscape primary; portrait layout stacks preview above widgets.

### 19.4 Danger model

| Action class | Examples | Interaction |
|---|---|---|
| **Safety, engage** | Blackout on, Panic, FTB, Freeze | **Instant** on pointerdown; never confirm; always visible |
| **Safety, release** | Blackout off (after panic or manual), unfreeze | Hold-to-confirm 800 ms (prevents accidental "lights on" during a blackout cue) — configurable to instant for operators who use blackout as a performance effect (then the button is labelled "Blackout (momentary)") |
| **Performance** | Launch clip/scene, GO, faders, flash | Instant |
| **Disruptive** | Stop all, disarm outputs, change BPM source, toggle Link, release all live, auto-pilot off | Hold-to-confirm 800 ms in Show mode; instant in edit mode |
| **Destructive/doc** | Delete, structural edits | Not available in Show mode |
| **Limiter off / safety config** | Disable strobe limiter, edit `SafetyCaps` or `PowerModel` | Requires the `safety.config` permission (01 §15.2, SC-08-1); modal with explicit acknowledgement text + logged (05 §16.5); never available in Show mode; agent approval sheets can never contain it |

### 19.5 Remote/tablet specifics

* **Pairing** (01 §15.3): the desktop Studio's "Add remote device" dialog calls `auth.pairing.start {role: operator|viewer|editor, name, ttl_s: 120}` and shows the code + a QR code encoding `http(s)://<engine-ip>:7700/#pair=<code>` (the code is single-use and expires; the QR never contains a long-lived token). The tablet opens the URL, the web build posts `POST /api/v1/pair` and stores the returned token.
* Role-aware UI: viewer sees previews/status only (blackout visible but disabled unless `viewer_can_blackout`); operator sees Show/Perform; editor gets everything the build includes.
* **Bandwidth:** tablet defaults: preview 2D, 15 Hz, rgb565, decimated to ≤ 100 k points; thumbnails 10 Hz; meters 15 Hz. "Data saver" turns off previews entirely (status + controls only, < 20 kB/s).
* **Disconnection UX:** full-width amber bar "Disconnected — show continues on engine. Reconnecting…"; all controls disabled (greyed with hatch) so nothing is "pressed into the void"; reconnect is automatic; on reconnect, state resyncs before controls re-enable.
* **TLS:** if the engine uses a self-signed cert (01 §15.1, Q3), the first visit shows the fingerprint for comparison with the desktop's "Remote access" dialog (fingerprint pinning UX, M3).
* Multiple tablets: presence shows who holds which fader (01 §14.2 gesture takeover): a preempted fader shows the other user's name for 2 s.

### 19.6 Show-mode audit checklist (release gate)

1. Blackout and Panic reachable in ≤ 1 tap from every show layout; ≥ 64 px; never occluded.
2. No modal can appear in Show mode except: approval requests (non-blocking sheet), safe-mode/engine-restart banner, disconnect bar.
3. No document-editing affordance visible.
4. All controls operate with touch only.
5. Disconnect → all controls disabled within 1 s; reconnect → enabled only after resync.
6. Wake lock active; no idle dimming of our UI.
7. A test pattern cannot remain active in Show mode.

---

## 20. Onboarding and first run

### 20.1 First-run flow (desktop)

```
Welcome ─► Engine check (sidecar start, GPU backend detected: "GPU: Apple M1 (Metal)" / "CPU fallback")
   ─► Choose: [New from template] [Open project] [Import xLights show] [Connect to remote engine]
   ─► Templates: Home holiday display · Club / DJ decks · Permanent install · Theatre cues · Empty
   ─► Discover devices (live list from 04 discovery: WLED via mDNS, Art-Net nodes via ArtPoll, DDP devices)
        each row: [Adopt] → controller created with suggested protocol + pixel count
   ─► Quick props: for each adopted device (or manually): "What is connected?" chips:
        Strip (n px, length m) · Matrix (W×H, wiring) · Arches (count × px) · Tree (strings × px) · Ring · Custom later
        → props created, placed in a row on the floor, auto-patched to the device's port(s) (AutoPatch)
   ─► Test: "Run a rainbow test?" → test pattern per port (at `identify_max` brightness, default 100 %); user confirms "I see it"
        per device; failures open a troubleshooter (colour order picker with live R/G/B pattern, start-node check)
   ─► Controllers: detected MIDI devices with known profiles → "Use APC mini for: Session / Decks?" → ApplyTemplate
   ─► Done: demo clips on 2 tracks (rainbow, plasma), Perform mode, outputs still DISARMED with a glowing
        "Arm outputs" button and a one-line explanation
```

* **Outputs are never armed implicitly** (01 Q12 desktop default false). Arming is an explicit, visible action.
* Every onboarding step is skippable and re-runnable from Help → "Setup assistant".
* The onboarding uses only public commands; an agent (08) could drive the same flow.

### 20.2 Contextual help

* Empty states teach: an empty graph shows "Press Tab to add a node" with a 3-node example button; an empty session shows "Drag a graph or preset onto a slot".
* `?` overlay lists shortcuts for the current mode; `F1` opens docs for the hovered node/param (node `doc` markdown from descriptors, 02 §5.2).
* Coach marks (one-time, dismissible) for: drag-to-modulate, learn mode, gizmo snapping, ghost takeover.

---

## 21. Error surfacing and status

### 21.1 Severity and channels

| Channel | Used for | Lifetime | Show mode |
|---|---|---|---|
| **Banner** (top of main view, full width) | Safe mode (with reason + crash signature, 01 §16.5), show lock, disconnected/reconnecting/resyncing, recovery available, autosave failing (01 §16.6), strobe limiter disabled, version mismatch, approval pending count | while condition holds | yes (compact) |
| **Status chips** (top bar / status bar) | Health (render, output, devices, audio, clock), compile state, RTT, clients, active test patterns | live | yes |
| **Inline badges** | Node errors/faults, prop issues (S-codes), device offline on stage props, port over capacity, orphan lanes/mappings, launch-failed clip | while diagnostic exists | yes (glyph only) |
| **Toast** (bottom-right, max 3 stacked) | Command failures, transient events (switched to low-FX, mapping learned, gesture preempted) | 4 s (errors 8 s, sticky if action needed) | suppressed except safety-relevant |
| **Diagnostics panel** | Full list of `Diagnostic`s by severity/subsystem with jump-to (DocPath targets, 03 §18) and quick-fixes (02 `QuickFix`) | per epoch (`diag` full replace, 01 §10.4) | hidden |
| **Log panel** | `log` topic, filterable | ring buffer 10 k lines | hidden |

### 21.2 Mapping engine signals to UI

| Engine signal | UI |
|---|---|
| `HealthIssue::RenderOverBudget` | render chip amber/red with p99 ms; click → perf panel with suggestions (lower render rate, reduce canvas resolution, disable heavy nodes listed from telemetry) |
| `FramesSkipped` | render chip red + count/min |
| `OutputLate{device}` / `DeviceOffline{device}` / `DeviceHealth` changes | output chip "41 ✓ 2 ⚠ 1 ✕"; device panel states; stage props of offline devices outlined red dashed (§10.6); toast on transition to Offline (rate-limited 1 per device per minute) |
| `NodeFault` / 02 `FaultState` | node red header; clip slot error corner; diag entry |
| `AudioXruns`, audio device lost (01 E12) | audio chip; modulator cards show "no audio" |
| `GpuLost` (01 E9) | Critical banner "GPU lost — running on CPU fallback" |
| `CompileSlow` / compile progress (01 E5) | status bar "compiling… 2.1 s" with progress; edits still accepted |
| `ClockUnlocked` (timecode/Link) | transport chip amber; timecode readout "freewheel"/"lost" |
| `PowerLimiting{psu}` (04 §6.5) | power chip amber; output-faithful preview outlines |
| `AutosaveFailing` | banner with "Save as…" |
| `EventsDropped` | perf panel counter (dev info) |
| `client.error` (async live.set errors) | inline flash on the widget + toast once per path per 10 s |
| `LuxError` from requests | mapped messages (i18n) with code; `Internal{incident}` shows the incident ULID with "copy for bug report" |
| `doc.reset{lag}` | brief "Resyncing…" banner; preview unaffected |
| `approval.request` (01 §13.6) | approval sheet (§21.6) + badge count |

### 21.3 De-duplication and rate limiting

* Diagnostics are keyed by `(code, at)`; toasts by `(code, entity)` with exponential suppression (1st immediately, then not more than once per 10 s, then per minute).
* During Show mode, only safety- and output-relevant toasts appear (device offline, limiter engaged repeatedly, power limiting); everything else goes to the panel silently.

### 21.4 Node error UX

A faulted node: red header, error icon, message on hover (`FaultState` + last message), policy shown ("outputting black" / "holding last good" / "bypassed"), actions: Reset node, Change error policy, Open shader editor at error line (E0701 spans). Downstream nodes are *not* marked as errored (the graph keeps working, principle 3), but their thumbnails show the substituted content.

### 21.5 Device-offline UX during a show

Offline devices never trigger modal dialogs. The status chip turns red, a single toast appears, the affected props are outlined on the preview, and the device row shows "offline since 21:43:07 · last reply 12 s ago". Recovery (device back) clears the indicators automatically and logs a "recovered" entry.

### 21.6 Approval requests (agents, 01 §13.6; 08)

Non-blocking bottom sheet: agent name, label, summary, semantic diff (from `branch.diff` or the request's `diff`: entities added/removed/changed, rendered as a list with jump-to and a 3D/graph highlight), expiry countdown, **Approve** / **Deny**. In Show mode the sheet is compact and defaults focus to Deny. Multiple pending requests queue with a badge.

### 21.7 History panel

`history.list`: labels, origin (avatar + `ClientKind` from 01 §6.5: Studio/StudioWeb/StudioShow/Remote/Agent/CoPilot/Osc/Script), time; click = `history.jump`. The undo button tooltip shows "Undo 'Set opacity' (by iPad FOH)" from `history.changed.top_origin` (01 E-simultaneous undo) so users never unknowingly undo someone else's change; when the top entry is from another client the undo button shows that client's avatar.

---

## 22. Accessibility, keyboard shortcuts, theming, i18n

### 22.1 Accessibility

| Requirement | Implementation |
|---|---|
| WCAG 2.2 AA text contrast on glass | Token contrast tests (§27.5) over worst-case backgrounds; text on glass uses `fillStrong` beneath text blocks when needed |
| State never by colour/glow alone (spine §16) | Every state has a glyph/shape/label (§7.8, §12.2, §8.3 port shapes) |
| Keyboard operability | All features reachable by keyboard; roving tabindex in grids (session grid `role="grid"`, cells `role="gridcell"`); node editor: arrow keys move selection between nodes by spatial proximity, `Enter` opens, `C` starts a connection from the focused port, arrows choose target ports, `Enter` connects |
| Screen readers | Faders/knobs `role="slider"` with `aria-valuetext` in native units ("Opacity 72 percent, live override"); clip slots announce name + state; state changes announced via a polite live region, rate-limited to 1 per 2 s and only for focused or explicitly watched items (to avoid flooding during a show); toasts are `role="status"`, errors `role="alert"` |
| Focus visibility | 2 px focus ring token visible on all glass surfaces |
| Reduced motion | §7.5 |
| Colour-vision deficiency | Port colours chosen for distinguishability under deuteranopia/protanopia (VERIFY with a simulator in the design page) plus shapes; a "CVD-safe palette" toggle swaps state colours to a blue/orange scheme |
| Target size | ≥ 24 px (WCAG 2.5.8) everywhere in Build modes; 44 px touch; 64 px Show |
| Photosensitivity | Preview bloom of strobing content can itself flash on screen: a "calm preview" option clamps preview temporal change (max 3 Hz luminance flips on the *preview only*) — independent of the engine's strobe limiter (05 §16.5) |
| Text scaling | UI scale setting 80–150 %; layouts reflow; Show mode font scale separate |

### 22.2 Keyboard shortcuts (defaults; all rebindable in prefs; macOS uses `Cmd` for `Ctrl`)

| Scope | Keys | Action |
|---|---|---|
| Global | `Ctrl+K` | Search palette |
| Global | `Ctrl+1…6` | Modes Stage/Content/Perform/Arrange/Output/Show |
| Global | `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / redo (global scope, 01 §6.5) |
| Global | `Ctrl+S` / `Ctrl+Shift+S` | Save / Save as |
| Global | `Space` | Play/stop transport (not in text fields; in Show mode with a focused cue list: GO) |
| Global | `Ctrl+M` / `Ctrl+Shift+M` / `Shift+M` | MIDI/OSC learn / Key learn / Show mappings |
| Global | `Ctrl+Shift+B` | **Blackout toggle** (engage instant; release honours §19.4) |
| Global | `Ctrl+Shift+Esc` | **Panic** (instant) |
| Global | `Ctrl+Shift+A` | Arm/disarm outputs (hold-to-confirm in Show mode) |
| Global | `T` (Perform/Arrange) | Tap tempo |
| Global | `Ctrl+\`` | Toggle side panels |
| Global | `?` / `F1` | Shortcut overlay / contextual help |
| Content | `Tab` / double-click | Node search |
| Content | `Ctrl+G` / `Ctrl+Shift+G` | Group into subgraph / explode |
| Content | `Enter` / `Backspace` | Enter subgraph / exit |
| Content | `P` | Performance overlay |
| Content | `L` | Auto-layout selection |
| Content | `F` | Frame selection |
| Content | `Ctrl+B` | Toggle bypass (live in show mode; committed in edit mode) |
| Content | `Ctrl+D`, `Ctrl+C/V`, `Del` | Duplicate, copy/paste (`PasteGraphFragment`), delete |
| Stage | `V W E R` | Select / move / rotate / scale |
| Stage | `D` / `M` / `B` / `U` | Draw polyline / draw matrix / paint selection / measure |
| Stage | `F T S P` | Front / top / side / perspective |
| Stage | `1…9`, `Ctrl+1…9` (viewport focused) | Recall / save camera bookmark |
| Stage | `Shift+W`, `N` | Wiring visualizer, labels |
| Perform | arrows / `Enter` | Navigate / launch slot |
| Perform | `Ctrl+Enter` | Launch scene of focused row |
| Perform | `,` `.` / `Shift+,` `Shift+.` | Crossfader nudge / slam |
| Arrange | `B L E V` | Pencil / line / eraser / pointer |
| Arrange | `S`, `Ctrl+D`, `0`, `M`, `[` `]`, `Z` | Split, duplicate, mute clip, add marker, prev/next marker, zoom to selection |
| Arrange | `R` | Record arm |
| Output | `I` | Identify selected device/port/prop |

Shortcut resolver: a chord trie with scope precedence (focused widget > panel > mode > global); conflicts are detected in prefs editing; keys mapped as `InputSource::Key` are excluded from Studio shortcuts (§16.1).

### 22.3 Theming

* **Dark only by default** (spine §16). Themes are token sets: `dark` (default), `dark-high-contrast` (stronger borders, solid panels, larger focus rings, no blur), and `low-fx` (§7.6) as a modifier.
* Accent hue for UI chrome is fixed by tokens; **content colours** (track/clip/prop colours) come from the Document and are rendered as glow chips; the palette offered to users is a fixed set of 24 luminous swatches (tokens) plus custom RGB for content.
* Daylight/outdoor theme for tablets: §29 Q8.

### 22.4 Internationalisation

ICU MessageFormat catalogs; English first; all strings via `t('id')`; units formatted with `Intl.NumberFormat`; layouts tolerate +40 % string length; RTL deferred (M6).

---

## 23. Performance budgets and enforcement

### 23.1 Frame budget (main thread, 60 Hz = 16.7 ms)

| Work | Budget per frame (p95) |
|---|---|
| Patch application + React commit | ≤ 4 ms (≤ 1 commit/frame, §4.4) |
| LiveBus draw callbacks (meters, rings, glows, playhead) | ≤ 3 ms |
| Input handling + command dispatch | ≤ 1 ms |
| Browser style/layout/paint/composite (incl. backdrop blur) | ≤ 5 ms |
| Slack | ≥ 3 ms |
| Long tasks (> 50 ms) | 0 during interaction; allowed only during `syncing` and project open (with progress UI) |

### 23.2 Scenario targets (reference laptops, §1.1 G2)

| Scenario | Target |
|---|---|
| Stage mode, 1 M pixels, 3D, bloom, 30 Hz stream (decimated per §5.5) | UI 60 fps; viewport ≥ 50 fps; main-thread p95 ≤ 12 ms |
| Content mode, 500-node graph, 8 live thumbnails | 60 fps pan/zoom; thumbnail update ≤ 15 Hz without dropped UI frames |
| Perform mode, 32 tracks × 32 scenes visible, 16 live clip tiles, mixer 32 strips with meters | 60 fps |
| Arrange mode, 64 lanes, 200 k automation points total, playing | 60 fps scroll/zoom; playhead jitter < 1 display frame |
| Tablet (iPad 9th gen class), Show layout with 2D preview 15 Hz | 60 fps UI; ≤ 25 % CPU |
| Cold start to interactive (desktop, 10 MB project) | ≤ 2.5 s after engine ready |
| Gesture echo (pointer → widget redraw) | same frame (≤ 16.7 ms) |
| Pointer → `live.set` on wire | ≤ 1 frame (flushed at the next rAF) |
| Pad pointerdown → `clip.launch` sent | ≤ 2 ms (sent synchronously in the event handler, not deferred to rAF) |

### 23.3 GPU tier heuristic

At startup a 300 ms micro-benchmark renders 250 k instanced bulbs offscreen and reads `navigator.gpu` adapter limits; tiers: 0 (no WebGL2/very slow), 1 (integrated, < 60 fps at 250 k), 2 (≥ 60 fps at 250 k), 3 (≥ 60 fps at 1 M). Persisted per device; re-run on GPU change.

### 23.4 Memory budgets

| Item | Cap |
|---|---|
| Mirror (Document JSON) | engine-limited (≤ 256 MiB project); typical < 50 MB in JS heap |
| Thumbnail cache | 64 MB |
| Pixel geometry (per viewport worker) | 1 M px ≈ 17 MB CPU + GPU copy |
| Decode buffers | 3 × frame size per stream |
| Total JS heap target (desktop, large show) | < 1 GB; warning toast at 1.5 GB |

### 23.5 Enforcement

* CI perf job (Playwright + Chrome tracing on a GPU runner) runs the scenarios against a mock engine replaying recorded streams; fails on p95 regressions > 15 %.
* In-app **perf HUD** (`Ctrl+Shift+P`): UI fps, main-thread p95, long tasks, viewport fps/GPU ms, stream rates/drops, RTT, heap.
* Dev-mode React profiler guard: warns when a single patch triggers > 200 component renders.

---

## 24. Live-show edge cases and failure modes

| # | Situation | Behaviour |
|---|---|---|
| U1 | Studio window crashes / is force-quit mid-show | Engine unaffected (01 E1). Relaunch reattaches via runtime file, resumes session if ≤ 60 s (01 §10.9), restores layout from prefs; Show mode is re-entered automatically if `show_lock` is on |
| U2 | Webview hangs (main thread blocked) | Other windows (detached preview) unaffected; engine unaffected; open gesture → engine ends it `commit:false` after 2 s (01 §6.6) in edit mode; in show mode the live value stays where it was (no jump) |
| U3 | Wi-Fi drop on tablet during a fader move | Live ops stop being sent; the value stays at the last received live value (engine keeps it, show mode). On reconnect the fader UI resyncs to the engine value before re-enabling (no jump) |
| U4 | Two operators move the same fader | Latest gesture wins (01 §14.2); loser sees "held by iPad FOH" on the fader for 2 s and their local echo snaps to the engine value |
| U5 | Doc patch gap / lag reset during a show | `resyncing` banner (compact); live widgets and preview unaffected (they use streams, not the mirror); edits disabled ≤ snapshot time |
| U6 | Engine restarted (crash) | Shell restarts sidecar if spawned by us; UI shows "Engine restarting" banner; reconnect → new session (resume fails) → full resync; if safe mode → safe-mode banner with reason and "Restart normally" (01 §16.5); outputs disarmed in safe mode → glowing "Arm outputs" |
| U7 | Engine reachable but compile takes seconds | Status "compiling…" with progress; previous show keeps running (01 E5); UI never blocks; ghosted ops remain ghosted until patches arrive |
| U8 | Accidental key press in Show mode | Only safety/performance shortcuts are active; disruptive ones need hold-to-confirm; text input fields absent |
| U9 | Blackout pressed while the UI is lagging | Blackout sent on keydown/pointerdown synchronously; the button shows "sent" immediately (local echo) and "confirmed" when `engine.status` reports it; a failed send (disconnected) shows red "NOT SENT — engine unreachable" and the button stays unpressed (never fake success) |
| U10 | Preview GPU too slow | Adaptive quality steps down (§10.3); never affects the engine (the engine fills taps at its pace; slow clients just drop frames, 01 §10.7) |
| U11 | Massive project (100 k props, 10 k-node graphs) | Virtualized lists; LOD node cards; mirror kept; search index built in worker with progress; perf HUD warns |
| U12 | Stale pixel geometry (epoch changed, fetch slow) | Pixel frames for the new epoch held (max 1) until geometry arrives; the old geometry keeps showing the last frame; "updating stage" shimmer |
| U13 | Test pattern left on | Status chip "Active tests: n"; auto-off after 10 min idle; entering Show mode stops all |
| U14 | User edits while an agent transaction is open | Edits interleave in the engine's total order (01 §14.1); history panel shows both origins; undo targets the global top (with origin shown) |
| U15 | Approval request arrives during a show | Compact sheet, focus on Deny, auto-expires (120 s) → denied; never blocks controls |
| U16 | Clock skew between tablet and engine | `EngineClock` offset model; blink sync relative to engine time, not wall clock |
| U17 | Laptop sleeps with Studio open | On wake: WS likely dead → reconnect/resume; previews reopen; if the engine was on the same laptop it handles its own resume (01 E11) |
| U18 | Browser tab hidden / minimized | Streams paused (closed after 2 s grace, reopened on visibility) to save engine and network resources; LiveBus keeps last values; no `live.*` sent |
| U19 | High-DPI 5K display | Canvases sized by DPR with a cap (`max 2×` for heavy canvases); 3D viewport renders at ≤ 1.5× DPR on tier 2 with TAA-free upscaling |
| U20 | Locale with comma decimal | ValueFields parse locale decimals; protocol always uses JSON numbers |
| U21 | Pending op never confirmed (engine dropped it?) | After timeout, `doc.get` reconcile; op dropped; toast "Change was not applied" |
| U22 | Project opened by another client (`doc.reset` new project) | All views reset; unsaved local UI state for the old project kept in prefs; toast "Project changed by Laptop-2" |
| U23 | Strobe content on preview could itself trigger photosensitivity in operators | "Calm preview" option (§22.1); defaults on for remote viewer role |
| U24 | Version skew: engine minor older than Studio | Features gated by negotiated `protocol.minor` and `features`; UI hides unsupported features with "requires engine ≥ x.y" tooltips |

---

## 25. Interfaces with other subsystems

07 consumes the public protocol only. It provides requirements and UI-owned data formats. Type names below are the owning spec's.

### 25.1 What 07 consumes

| From | Items (type names) | Used for |
|---|---|---|
| **01 engine-runtime-api** | Protocol (`lux-api::proto`, TS-generated into `src/gen/proto.ts`): `session.hello/set/bye`, `sys.ping/status/logs/profile.start`, `doc.snapshot/get/query`, `cmd.apply/validate`, `txn.*`, `undo/redo`, `history.list/jump`, `gesture.begin/end`, `live.set/release/trigger/capture`, `transport.*`, `clip.*`, `scene.*`, `output.arm/disarm/blackout/freeze/dim/identify`, `panic`, `sub.add/remove`, `stream.open/close/update`, `project.*`, `asset.upload.*`, `catalog.nodes`, `params.list`, `presence.set`, `approval.respond`, `branch.*` (M5), `auth.pairing.start`; notifications `doc.patch`, `doc.reset`, `history.changed`, `diag`, `ctl.slots`, `live.state`, `engine.status`, `health`, `telemetry`, `log`, `devices`, `presence`, `gesture.preempted`, `approval.request`, `client.error`; binary `LXB1` streams (pixels, surface, node_tap, values, meters, audio, telemetry_frames); REST `/api/v1/health`, `/assets`, `/pair`, `/profile/last.json`. Types: `CommandEnvelope`, `ApplyResult`, `Command` (+ `SetProperty`, `ListOp`), `LiveOp`, `ParamPath`, `DocPath`, `ParamMeta`, `Value`, `Curve`, `Unit`, `Diagnostic`, `Severity`, `LuxError`, `ValidationReason`, `EngineStatus`, `Health`, `HealthIssue`, `FrameStats`, `NodeTiming`, `UndoEntry` (list view), `Origin`, `ClientKind` (01 §6.5), `SourceTag` (01 §5.3; both single definitions, ERRATA E11, referenced and never re-declared here), `PatchOrigin` (incl. `seq`, R1), `GroupRef`; permissions incl. `scan.run` and `safety.config` (01 §15.2). Runtime discovery file (§2.3 of 01) | Everything |
| **02 node-graph** | `Graph`, `NodeInstance`, `Edge`, `PortRef`, `PortKey`, `GraphKind`, `GraphInterface`, `SubgraphRef`, `ExposedParam`, `GraphCommand` variants (§4.7), `NodeDescriptor`, `PortDescriptor`, `ParamDescriptor`, `ParamKind`, `Category`, `PortTypeSpec`, `AutoConverter`, `ConverterKind`, `EdgeConversionParams`, `Diagnostic` codes E01xx–W09xx + `QuickFix`, `ResolvedTypes`, `FaultState`, `ErrorPolicy`, `NodePreset`, `Preset`, `MorphState`, `GraphOwner` (`Clip{track, clip, voice}`, `Transition{track}`, `Insert`, `Modulator`, `Preview{session}`; ERRATA E9), `GraphCompileState`, preview taps (`PreviewKind::{Thumb, Frame, Scalar}`), compatibility matrix (§3.5) as generated data | Node editor, thumbnails, perf overlay, presets |
| **03 stage-mapping** | `Stage`, `Prop`, `PropModel` (+ JSON Schema for forms), `Transform3`, `Assembly`, `Group`, `SubProp`, `Tag`, `NamedSelection`, `SelectionExpr` (string syntax + parse errors), `Canvas`, `Surface`, `Controller` (identity, endpoint, ports, runs, `enabled`, tags, discovery), `Port`, `PortRun`, `PortAddressing` (the single addressing description), the hosted data-only output types in `lux-stage::output_doc` (fields owned by 04, ERRATA E3), `Scenery`, `View`, `CameraSpec`, `StageCommand` (§16.1), `ImportReport`/`ImportPlan` (dry run), diagnostics `S0001–S1999`, `PixelTable` versions (`TopologyVersion`, `GeometryVersion`) and emitter ranges (via R2), coordinate convention (SC-03-3) | Stage editor, patch view, import, preview geometry |
| **04 output-protocols** | `DeviceHealth`, `HealthState`, `HealthReason`, `DeviceEvent` (`Discovered`, `Updated`, `Lost`, `Health`, `SourceConflict`, `InterfaceChanged`), `DiscoveredDevice`, `SuggestedController`, `PlanSummary` (`output.plan` read API), `PsuMeter` (in `MeterBlock.power`), `SafetyCaps.identify_max`, `IcDb::search` results (via a query method), `ControllerOutput`/`PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, `LookCurve`, `EncodeCurve`, `PowerModel`, `Psu` (field specs; hosted in `lux-stage::output_doc`), `OutputCmd::Identify` (emergency identify), `TestPattern`/`TestPatternRequest` and `ScanMode` (04 §10.8.1; Render-generated, ERRATA E13), port param paths `/outputs/{controllerId}/ports/{portIndex}/{param}` (ERRATA E4), calibration helpers (`primaries_to_matrix`, `cct_to_xy`) as wasm or golden vectors, diagnostics E04xx/W04xx | Output mode, power panel, wizards |
| **05 mixer-performance** | `Track`, `ChannelStrip`, `Insert`, `Send`, `TrackScope`, `XfadeAssign`, `Bus`, `Master`, `Slot`, `Clip`, `ClipTiming`, `LaunchSettings`, `LaunchMode`, `FollowActions`, `TransitionSpec`, `Scene`, `Quantize`, `CrossfaderSettings`, `DeckPresetOptions`, `AutoChangeSpec`, `Modulator`, `ModulatorKind`, `ModRoute`, `ModSource`, `Polarity`, `ModCurve`, `ModMode`, `Macro`, `Mapping`, `InputSource`, `MidiPattern`, `MapTarget`, `Action`, `MapTransform`, `Takeover`, `ControllerProfile`, `ControlDef`, `CueList`, `Cue`, `CueAction`; commands `MixerCommand`, `SessionCommand`, `ModulationCommand`, `MappingCommand`, `CueCommand`; runtime `SessionSnapshot`, `TrackSnap`, `MeterBlock`, `StripMeter` (`color_avg`), `SessionRtEvent`; API methods `mapping.learn.begin/end`, `cue.go/back/goto`, `perf.flash`, `autopilot.set`, `input.key`; tempo-input semantics (tap, nudge, Link, MIDI clock, AudioFollow arbitration and flywheel, 05 §8); param paths `/master/{intensity\|crossfader\|…}`, `/tracks/{t}/mixer/…` (SC-05-2); diagnostics `W05-*`/`E05-*`/`I05-*`; layout hint `Track.ui.layout = "decks"` | Perform mode, mixer, decks, modulation, mapping, cues |
| **06 arrangement-persistence** | Transport (single owner, ERRATA E1): `TransportState`/`TransportSnapshot` (06 §7.2, incl. `beat_at()`, `time_sig`, `TransportSource`), `TransportOp` (06 §7.3), stop semantics (06 §7.4); `Arrangement`, `TempoMap`, `TempoPoint`, `MeterPoint`, `Marker`, `TrackLane`, `TlClip`, `Warp`, `Fade`, `AutomationLane`, `LaneKind`, `Breakpoint`, `Curve` (Hold/Linear/Power/Bezier/Smooth), `ClipEnvelope`, `Region`, `RecordSettings`, `TimeBase`, `TlPos`; `ArrangementCommand` (§5.1) incl. `SetPoints`, `CommitTake`; record modes; Readback bits `arr_overridden`, `bta_needed`; timecode status; FSEQ/xsq import reports; project open/recover flows; thinning tolerance rule (§10.6) for client-side drawing parity; project layout and per-file schema tags (06 §16.1, the single authority, ERRATA E18) | Arrange mode, recording UX, import dialogs |
| **08 ai** | Agent origins in history/presence; `approval.request` payloads; branch diffs (`branch.diff`); co-pilot state (M5; `ClientKind::CoPilot` / `SourceTag::CoPilot`, 05 auto-pilot yield + 08 status topic); camera-mapping job progress (08 §13.3 over 04 `ScanMode`, `scan.run`); prompt endpoints for text→patch/shader (via 08 tools) | Approval sheet, AI panels (M5) |

### 25.2 What 07 provides

| To | Item | Notes |
|---|---|---|
| **01** | Protocol validation by a real client; requirements R1–R16 (§25.3, accepted and consolidated into 01 §10–§11 per ERRATA E22; R11 is 05's); `instance` ULID per Studio install; uses 01's `ClientKind::{Studio, StudioWeb, StudioShow}` (serde `studio`/`studio-web`/`studio-show`) — no 07-local kind list (ERRATA E11) | |
| **02** | `Graph.ui` schema `luxgraph/ui-graph@1` (§8.10); `NodeInstance.pos` writes via `MoveNodes`; preview-tap demand profile (≤ 8 stable taps, hysteresis) | 02 treats `ui` as opaque |
| **03** | Prop editor operations as commands (gizmo gestures at ≤ 30 Hz, `SetTransform`, `AddProp`, `PatchRun`…); import dry-run review UX; shared camera bookmarks via `AddView` | |
| **04** | Device list/adoption UI, identify/test UI, power and calibration wizards, plan diagnostics display | |
| **05** | Session/mixer/deck/cue/modulation/mapping UIs; `Track.ui` keys: `layout`, `width`, `folded_ui`; `CueList.ui.kind = "macro"` respected; keyboard source events (`input.key`) | |
| **06** | Timeline UI; client-side RDP thinning identical to 06 §10.6 (golden-tested) so drawn automation commands are deterministic; `AutomationLane.height` written as a UI hint | |
| **08** | UI surfaces for approval/branch review; all onboarding flows are command-based (agents can replicate); the search palette's action registry IDs are stable for agent "explain UI" features | |

### 25.3 Protocol requests (status: all accepted)

**Status (ERRATA E22).** All requests are accepted. R1–R10 and R12–R16 are consolidated into 01 (§10.3 method catalogue, §10.4 notifications, §10.8 binary streams, §11 REST; payload owners as listed); R11 is accepted by 05 (`TrackSnap.follow_due_beat`, `pending_kind`). R10's pattern enum is **04's** `TestPattern` (one enum, one shape, ERRATA E13). The table records the rationale; the owning specs are normative for shapes.

| ID | Owner | Request | Why |
|---|---|---|---|
| R1 | 01 | `doc.patch.origin` gains `seq: u64` (the originating envelope's seq) for the originating client | Match pending ops to confirmations exactly (§4.4) |
| R2 | 01 + 03 | New notification `stage.layout {epoch, topo_version, geom_version, len, emitter_count}` (per epoch, reliable) and `GET /api/v1/stage/pixel-geometry?topo&geom&fields=pos,emitter,flags,pos_local` returning the `LXPG` blob (§5.3) | Preview positions; pixel stream index space |
| R3 | 01 | `stream.update { force_keyframe: true }` | Recover delta streams after a gap without waiting 2 s |
| R4 | 01 + 04 | `pixels` tap value `3 = output_light`: per-pixel emitted light after the colour pipeline, as linear display RGB (`rgb16f`) or sRGB8, computed by Render's colour pass only when subscribed | Output-faithful preview (§10.5) |
| R5 | 01 + 05 | `live.state.transport` includes `at_ns` (engine `MonoNs` of the snapshot frame) and `beat` as f64 | Local playhead/blink interpolation (§4.8) |
| R6 | 01 | `surface` stream codec `4 = h264` (Annex B, baseline/constrained, I-frame every 2 s, `max_kbps`), negotiated by a `video.h264` client feature (01 Q5) | Remote surface previews at low bandwidth (M3+) |
| R7 | 01 + 02 | Generated TS artefacts: `compat.ts` (02 §3.5 matrix), `curves.ts` golden vectors for `ParamMeta.curve` normalize/denormalize, `ConverterKind` glyph metadata | Instant client-side highlighting identical to the compiler |
| R8 | 02 + 01 | Query `graph.types { graph, instance? } → { ports: [{node, port, resolved: PortTypeSpec, rate, latency}] , epoch }` (or included per graph in `diag`) | Wire colours from resolved types |
| R9 | 01 | Notification `telemetry.layout { epoch, instances: [{ idx, owner: GraphOwner, graph: GraphId, nodes: [NodeId], kernels: [{id, nodes:[u32]}] }] }` | Map `NodeTiming{instance,node}` indices to ids for the perf overlay |
| R10 | 01 + 04 | `output.identify { controller, port?, target?: {prop} \| {fixture}, pattern, duration_s? }`; `output.test_pattern` taking 04's `TestPatternRequest { controller, port? (physical port number), pattern: TestPattern, on, confirm? }`, generated on Render as a master-Frame override (04 §10.8.1; `OutputCmd::TestPattern` is bookkeeping only); `engine.status` lists active test overlays | Patch-mode tools (§11.5) |
| R11 | 05 | `TrackSnap` gains `follow_due_beat: Option<f64>` and `pending_kind` | Follow-action countdown ring, stop vs launch pending |
| R12 | 01 + 05 | Allow `UndoPolicy::Skip` for cosmetic clip thumbnail updates (`Set /clips/{id}/thumbnail`), or a dedicated non-undoable `SessionCommand::SetThumbnail` | Auto-thumbnails must not pollute undo |
| R13 | 05 + 01 | Subscription topic `mapping.takeover { filter: {paths} }` → `{ items: [{mapping, path, hw_norm, engaged, source}] }` latest-wins ≤ 15 Hz | Ghost caps (§16.2) |
| R14 | 01 + 02 | `stream.open {kind:"node_tap", params:{graph, instance?: GraphOwner, node, port, preview:{thumb:[w,h]} \| "scalar", rate_hz}}` creating a `GraphOwner::Preview{session}` instance when no running instance is specified (budgeted, released on close) | Thumbnails for graphs not currently playing |
| R15 | 06 | `arrangement.audio.peaks { from, to, buckets } → f32 min/max pairs` (or a peaks asset) | Waveform in the timeline |
| R16 | 05 | `mapping.devices` query/topic: connected MIDI/HID devices, matched profile, activity counter | Controllers panel |

Sketch of the additive Rust types as accepted (in `lux-api::proto`, generating TS; 01 is normative). `TestPattern`/`TestPatternRequest` are **not** re-declared here: they are 04's (04 §10.8.1), mirrored into `lux-api::proto`.

```rust
#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct PatchOrigin { pub client: ClientId, pub kind: ClientKind /* 01 §6.5 */, pub label: Option<String>, pub seq: Option<u64> }   // R1

#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct StageLayout { pub epoch: u32, pub topo_version: u64, pub geom_version: u64, pub len: u32, pub emitter_count: u32 } // R2

// R10: uses lux_output::TestPattern / TestPatternRequest (04 §10.8.1), re-exported by lux-api::proto.

#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct TakeoverItem { pub mapping: MappingId, pub path: ParamPath, pub hw_norm: f32, pub engaged: bool, pub source: CompactString } // R13

#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct TelemetryLayout { pub epoch: u32, pub instances: Vec<TelemetryInstance> }                                                      // R9
#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct TelemetryInstance { pub idx: u32, pub owner: GraphOwner, pub graph: GraphId, pub nodes: Vec<NodeId>, pub kernels: Vec<KernelInfo> }
#[derive(Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct KernelInfo { pub id: u32, pub nodes: Vec<u32> }
```

---

## 26. Spine changes (status: folded into spine)

All six proposals were **ACCEPTED** in `ERRATA-review-1` and are **folded into the spine** (`00-architecture.md` §18). They are kept here as a record of what 07 relies on; the spine text is normative.

| ID | Spine § | Change (as folded) | Status |
|---|---|---|---|
| SC-07-1 | §15 | UI targets: the Studio UI holds 60 fps on a mid-range laptop with a 1 M-pixel stage previewed via a decimated stream; local gesture echo within one display frame; pad press → launch request sent ≤ 2 ms (§1.1 G2/G3, §23) | Folded into spine |
| SC-07-2 | §2 principle 1 (clarification) | "Nothing is UI-only" applies to engine state and capabilities. Per-user presentation state (panel layout, viewport, camera, zoom) is client-local and not in the Document; shared presentation data (node positions, comments, camera bookmarks, show layouts) is in the Document. 06's `.user/` is optional and non-Document; the Studio does not use it (§4.9, ERRATA E18) | Folded into spine |
| SC-07-3 | §14 milestones | Basic Show mode (locked layout, big touch targets, blackout/panic/FTB, scene list, master, tablet pairing and operator web build) in **M2**; M4 keeps the full show-layout editor, cue lists and the show-mode audit gate | Folded into spine (§14 M2/M4) |
| SC-07-4 | §4 tech table (additive) | Studio-internal choices: vanilla-extract, ELK.js, CodeMirror 6, `lz4_flex` compiled to wasm, Ladle, OffscreenCanvas workers for 3D/timeline | Folded into spine (§4 "Studio internals") |
| SC-07-5 | §16 (clarification) | Glass over the 3D viewport may use a pre-blurred viewport copy instead of CSS `backdrop-filter`; low-FX may be entered automatically when UI frame time exceeds budget. Does not relax §16 (§7.2, §7.6) | Folded into spine (§16 clarification) |
| SC-07-6 | §3 (clarification) | Each Studio window is an independent API client (`ClientKind` per 01 §6.5); the remote web build includes route-split operator/show bundles and a PWA manifest | Folded into spine (§3) |

07 proposes no further spine changes.

---

## 27. Testing strategy

### 27.1 Unit tests (vitest)

| Area | Cases |
|---|---|
| `lxb1.ts` | Header parse of every kind; bad magic; truncated header; `payload_len` > buffer; `chunk_count` 0/65; out-of-order chunks; mixed seq during reassembly (partial discarded); seq wrap at 2³²; epoch mismatch hold |
| lz4/delta | Keyframe then 10 deltas decode == raw frames (fixtures from Rust `lux-api` tests); delta after missing keyframe → rejected; buffer pool reuse (no growth over 10 k frames) |
| RFC 6902 → immer conversion | `~0`/`~1` escaping; array `-` append; `move`; `remove` on map keys; `add` replacing existing |
| Patch application | gap detection; filtered patches; coalesced multi-rev patches |
| Pending overlay | predict → confirm (seq match) removes op; error removes op and restores; timeout reconcile; out-of-order confirmations; UI-P2 (empty pending ⇒ view === mirror) |
| Gesture state machine | begin/move/end; Esc cancel; preempted mid-drag; disconnect mid-drag (show vs edit); wheel implicit gesture timeout; multi-touch two gestures; `live.set` coalescing per rAF |
| EngineClock / TransportModel | min-RTT sample selection; drift; snap vs slew thresholds; beatNow across tempo change |
| Param curves | `to_norm/from_norm` vs Rust golden vectors (R7) for Linear/Exp/Log/Steps; Int/Enum quantization |
| Compat | Every row/column of 02 §3.5 via `compat.ts` drives the correct highlight class |
| Thumbnail scheduler | priority ordering; hysteresis (no change for < 2-node difference); never > 8; selected node always included |
| Preview quality controller | decimation thresholds per tier; hysteresis 2 s; no change during gesture |
| RDP thinning | Identical output to Rust 06 implementation on golden inputs (R7-style vectors) |
| Shortcut resolver | scope precedence; conflicts; Key-mapped chords excluded; macOS Cmd mapping |
| Danger model | hold-to-confirm timing; instant safety actions; disabled when disconnected |
| TempoMapRt (TS) | beats↔seconds parity with Rust golden vectors incl. ramps and meter changes |

### 27.2 Golden / cross-language fixtures

* Rust test suites in `lux-api` (01), `lux-graph` (02), `lux-show` (06) emit JSON/binary fixtures into `apps/studio/tests/fixtures/` (CI regenerates and diffs): LXB1 frames of all kinds/encodings, LXPG geometry blobs, curve vectors, compat matrix, tempo map vectors, thinning vectors, sample `doc.patch` sequences with their snapshots.
* Any divergence fails both CI jobs (the Rust job checks fixtures are up to date; the TS job consumes them).

### 27.3 Property tests (fast-check)

* **UI-P1:** for random documents and random command sequences executed by a headless engine (or a recorded corpus), `applyAll(snapshot@r0, patches) deepEquals snapshot@rN`.
* **Convergence:** random interleavings of local predicted ops, server confirmations, rejections and foreign patches always converge to the server mirror once pending is drained.
* **Decoder fuzz:** random byte streams never throw past the decoder boundary (errors are values) and never allocate unboundedly.
* **Selection/marquee:** selection results are invariant under camera roll for orthographic views.

### 27.4 Visual tests (Playwright screenshots)

The normative visual-regression suite for spine §16 is **§7.11 (VD-1…VD-10)**; the items below are its inputs and environment.

* Design-system page: every token swatch, every widget state, elevation and glow demos (deterministic: glows driven by a fixed synthetic meter value; animations paused via `prefers-reduced-motion` emulation + a test clock).
* Each mode against a **mock engine** (`tests/mock-engine`, a TS server replaying recorded protocol traffic) with canonical projects: empty, demo (2 tracks), large (200 props, 300-node graph, 32×32 session).
* Thresholded pixel diffs (≤ 0.1 % pixels, perceptual ΔE ≤ 2) on Chromium; WebKit run in M2+ for the web build.

### 27.5 Accessibility tests

* axe-core in every Playwright mode scenario: zero serious/critical violations.
* Contrast test: each text token composited over worst-case backgrounds (glass over brightest bloom, sampled from the 3D preview) ≥ 4.5:1 (body) / 3:1 (large) — VERIFY the backdrop sampling approach yields stable results.
* Keyboard-only scripts: build a 3-node graph and connect it; launch a scene; move a fader; enter/leave Show mode; trigger blackout.
* Screen-reader smoke (NVDA/VoiceOver manual checklist per milestone).

### 27.6 Integration tests (Playwright + real headless engine, CPU backend)

1. Spawn `lux-engine --serve 127.0.0.1:0 --project fixtures/demo.lux` → Studio web build connects with a test token → mirror equals `doc.snapshot`.
2. Add node via palette → ghost → solid; connect with auto-converter → glyph visible; diag clears.
3. Drag a fader in edit mode → exactly one undo entry; undo restores; in show mode → zero undo entries and a live badge.
4. Kill the WS (proxy) mid-gesture: edit mode → value reverts after 2 s (engine), UI shows reverted value after reconnect; show mode → value stays.
5. Resume within 60 s → `resume: ok` replay; after 61 s → full resync, no duplicate commands (idempotent seq).
6. Two browser contexts move the same fader → second preempts first; first shows holder name.
7. Show lock on from context A → context B switches to Show mode and editing affordances disappear; doc edit attempts produce `ShowLocked` inline errors.
8. Thumbnails: open a graph with 12 visible nodes → ≤ 8 tap streams open; select another node → set changes after settle, not during pan.
9. Pixel preview: decode master stream; compare a rendered frame of a known pattern (gradient) against expected colours sampled at known pixel positions (WebGL2 headless with SwiftShader).
10. MIDI learn using the engine's virtual MIDI test port (05 test hook) → binding created; mapping browser lists it; ghost appears when the hardware value differs.
11. Approval flow: agent test client triggers destructive apply → sheet appears → approve → applied; deny → rejected; timeout → denied.
12. Blackout while disconnected → button shows "NOT SENT"; while connected → `engine.status.blackout = true` within one RTT.

### 27.7 Chaos and soak

* UI freeze injection (busy-loop main thread for 5 s) → engine output unaffected (virtual receiver frame continuity check), gesture policies honoured.
* 8-hour soak: Perform mode with auto-pilot, 4 tablets connected, random reconnects every 10 min; JS heap growth < 5 %; no stream leaks (engine-side stream count stable).
* Network shaping (tc/netem or Playwright route throttling): 100 ms RTT, 2 % loss, 5 Mbit/s → UI stays responsive; preview steps down; no lagging resets under normal edits.

### 27.8 Performance tests

The scenario suite of §23.2 on GPU runners (Chromium + one WebKit) with Chrome tracing: main-thread p95, long tasks, viewport fps, decode worker time per frame. Budgets in §23.1 are CI-enforced (regression > 15 % fails).

---

## 28. Milestone breakdown

### M0 — First light

**No 07 items.** The unified M0 scope (ERRATA E15, spine §14.1) excludes `apps/studio` and `lux-api`; there is no network API and no stream to decode in M0 (01 SC-10). The former 07 M0 content (Studio scaffold, design tokens and `/design` page, LXB1 parser and lz4/delta decoder) moves to the start of M1. Nothing in M0 depends on 07.

### M1 — Studio

**Foundations (formerly 07 M0; the first M1 deliverables):**

| Item | Exit criterion |
|---|---|
| `apps/studio` scaffold (Vite + React + TS strict, ESLint incl. `no-raw-color`/`no-raw-shadow`, vitest, Playwright) in the workspace CI | CI green on Linux/macOS/Windows runners |
| `src/design/tokens.ts` + `recipes.css.ts` + vanilla-extract CSS vars + `/design` page with GlassPanel, GlassPopover, raised card, ClipSlot/Pad, Knob, Fader, Button/Toggle, ColorChip/GlowChip, Meter, ValueField in all states (synthetic data) | VD-1, VD-2, VD-3, VD-8, VD-10 goldens committed and green; contrast test passes for text tokens on `base.*` and glass fills |
| `preview/lxb1.ts` header parser + reassembler + wasm `lz4_flex` decode + delta XOR, against Rust-generated fixtures from 01 §10.8 (`lux-api` exists from M1) | Unit tests (§27.1 LXB1, lz4/delta) green; no heap growth over 10 k frames (heap snapshot test) |

**Then:**

* Tauri shell + SidecarManager (spawn/attach/restart, runtime file, quit-with-show-running); web build served by engine (editor role, desktop browsers).
* EngineClient: net worker, handshake/resume, subscriptions manager, RPC, error mapping, pairing screen (web).
* State sync: mirror + RFC 6902 patches, pending overlay (whitelist §4.5), ghosts, gestures (edit/show), LiveBus, EngineClock.
* Shell layout, modes Stage/Content/Perform(basic)/Output(basic), panels/docking, search palette, command registry, shortcuts, history panel, diagnostics panel, banners/toasts/status chips, project new/open/save/recover dialogs, undo/redo.
* Node editor: palette, typed ports, resolved-type wires (R8), auto-converter glyphs + materialize, subgraph enter/exit/group/explode/expose, inspector for all M1 `ParamKind`s, node + graph presets, live thumbnails (R14), perf overlay (R9), shader editor with diagnostics, comments/frames.
* Stage editor: 3D + ortho views, select/gizmos (predicted drags), place props, draw polyline/matrix, prop inspector, props list, groups/tags/selection builder, canvases, matrix wiring visualizer, shared bookmarks.
* 3D preview (instanced bulbs, bloom, tonemap, decimation controller, OffscreenCanvas worker + main fallback), 2D PiP preview, design colour mode; pixel geometry (R2).
* Perform (basic, per 05 M1): mixer strips (opacity/intensity/blend/mute/solo, inserts with bypass/mix, sends, groups), meters, simple clip slots (immediate launch).
* Output (basic): controllers list with health, port strips with drag-to-patch, port inspector, identify device/port (R10).
* Design system complete for all M1 widgets (§7: glass, ≥ 3 elevations, physical controls, data-driven glow, bloom in stage preview and node thumbnails, pre-blurred viewport glass); a11y basics (keyboard, ARIA sliders/grid, reduced motion); low-FX auto mode.
* Exit: §27.6 tests 1–9, 12; §23.2 Stage and Content scenarios; design checklist §7.9 and VD-1…VD-10 (§7.11) green on Chromium.

### M2 — Live

* Session grid full (§12): states, quantized blink, countdowns, follow-action indicators (R11), live clip tiles + auto posters (R12), scene launch, multi-touch, clip detail panel.
* Mixer full: buses, sends pre/post, master section with limiter indicator, power summary; cue/preview bus.
* Deck layout (§14) with crossfader, FX rack, auto-pilot UI.
* Modulation UX (§17): modulators panel, macros, drag-to-modulate, rings, route inspector.
* Mapping UX (§16): learn overlay (MIDI/OSC/key), conflicts, badges, ghosts (R13), mapping browser, controllers panel + controller view (R16), templates.
* Audio panel (bands, beat, BPM), tap/Link UI, transport (06 `TransportOp`, tempo-source selector over 06 `TransportSource`, stop semantics per 06 §7.4).
* Basic Show mode + tablet operator build + pairing QR (SC-07-3).
* Approval sheet for agents (MCP arrives in M2).
* Bloom on live clip tiles and posters (§7.10); data-driven glows on session grid, mixer and decks (§7.4).
* Exit: §27.6 tests 10–11; Perform and Tablet scenarios of §23.2; show audit items 1–5; VD-1…VD-10 also green on WebKit (web build).

### M3 — Stage

* Output mode full: discovery/adopt, conflicts, universe map, test patterns + walk nodes, active-tests chip, power panel, calibration wizards (power, white/gamma, primaries).
* Import flows with dry-run review (xLights, WLED, CSV, scan results).
* Output-faithful and Wire colour modes (R4); LED look panel; power-limited outlines.
* Surfaces/warp/mask/blend editor; surface preview streams (R6 for remote).
* TLS fingerprint pinning UX; HID devices in controllers panel.
* FSEQ import dialog with report (06 FSEQ reader and `lux.media.seq@1` node are M3, SC-06-10).
* Exit: patch a 50-controller imported show end to end via UI; output-faithful matches virtual-receiver capture within ΔE ≤ 3 on the golden scene.

### M4 — Arrangement

* Timeline (§15): lanes, clips, tempo/meter lane, markers, regions, zoom/snap, automation tools, overridden lanes, BTA, recording UX, timecode readout, sync calibration tool, audio waveform (R15).
* Cue lists and action macros UI (§18).
* Full Show mode: layout editor (`studio.show_layouts`), all show widgets, audit gate §19.6 complete.
* xLights `.xsq` import dialog with report; FSEQ export dialog (06 M4).
* Exit: Arrange scenario of §23.2; record a 10-minute session performance and edit it; show-mode audit passes.

### M5 — AI

* Prompt panels for text→patch/shader with branch preview (preview-only `CompiledShow`, 01 §13.5) and diff review; co-pilot indicators/suggestion chips in Perform; camera auto-mapping wizard over 04 `ScanMode` (requires `scan.run`; capture guidance, progress, SCAN device chips, abort on blackout/panic, apply `ApplyScan` with review); generative video node UI; modulation matrix view; offline-rendered filmstrips for timeline clips.

### M6 — Scale

* Multi-engine cluster view (which engine renders which domain, health per node); fixture programmer for movers (pan/tilt pad, position presets, gobo/colour wheel pickers); vendor config push preview/apply dialogs (04 §13.6); Push 2 display and Stream Deck images (05); RTL layouts.

---

## 29. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | Where does the WebSocket live? | (a) main thread; (b) dedicated net worker | **(b)**: binary streams never touch the main thread and a main-thread stall does not delay safety acknowledgements' display in other windows; cost is one string post per JSON message |
| Q2 | Scope of optimistic document updates | (a) none (01 Q2); (b) whitelist of pure ops + ghosts (§4.5); (c) full prediction by running `lux-model` compiled to wasm client-side | **(b)** for M1–M4. Evaluate **(c)** in M5 for high-latency remote editing; it requires deterministic handlers and ID generation parity |
| Q3 | Node editor at very large scale | (a) React Flow + LOD; (b) custom WebGL graph renderer | **(a)** (spine choice); LOD cards above 2 000 visible nodes. Revisit only if 5 000-node graphs become common |
| Q4 | 3D viewport thread | (a) main; (b) OffscreenCanvas worker | **(b)** where supported, (a) fallback with lower budgets. VERIFY WKWebView/WebKitGTK OffscreenCanvas WebGL/WebGPU support at M1 bring-up |
| Q5 | Node thumbnails beyond 8 taps | (a) stable 8 live + cached stills (§8.6); (b) engine "snapshot tap" that renders one-off thumbnails for any node at 1 Hz without changing the fused schedule (debug path with fusion off); (c) no thumbnails for non-focused nodes | **(a)** now; propose **(b)** to 02 for M2 if users miss thumbnails on large graphs |
| Q6 | Pixel geometry transport | (a) HTTP blob (cacheable, zstd); (b) WS binary stream kind | **(a)**: large, rare, cacheable by `(topo, geom)` and parallel to the WS |
| Q7 | Where show layouts are stored | (a) Document extension (shared); (b) per-user prefs | **(a)** with per-device override in prefs: operators and tablets must see the same show surface |
| Q8 | Daylight/outdoor theme | (a) none (dark only); (b) high-luminance theme for Show mode only | **(b)** as an opt-in Show-mode theme after M4 field tests outdoors; spine §16 permits non-default themes. Until then `dark-high-contrast` |
| Q9 | Clip tile click semantics in edit mode | (a) click launches; (b) click selects, double-click launches; (c) body launches, name selects | **(c)** default, (b) as a preference |
| Q10 | Blackout release interaction | (a) instant toggle; (b) hold-to-confirm release | **(b)** default (prevents accidental lights-on), per-button "momentary/instant" option for performers |
| Q11 | Linux webview limitations (WebKitGTK: WebGPU/WebCodecs) | (a) accept fallbacks; (b) bundle a Chromium-based runtime (CEF) on Linux | **(a)** for M1–M3 (WebGL2 + createImageBitmap are adequate); reassess at M3 with measurements on target distros |
| Q12 | Clip poster generation | (a) client rasterizes track tap (§12.3); (b) engine offline render (06 §15) | **(a)** in M2 (cheap, immediate), **(b)** in M5 for consistent posters including never-played clips |
| Q13 | Timeline renderer | (a) Canvas 2D; (b) WebGL | **(a)**; switch dense automation lanes to WebGL only if > 200 k visible points per frame is a real case |
| Q14 | Undo scope in Studio with several human editors | (a) global (01 Q1); (b) "mine" by default when ≥ 2 editors are connected | **(a)** with the origin-aware undo button (§21.7); offer "Undo my last change" as a separate action using `scope: "mine"` |
| Q15 | Remote tablet auth persistence | (a) device token in IndexedDB (WebCrypto-wrapped); (b) re-pair each session | **(a)** with token expiry configurable by admin (01 `TokenRecord.expires`), and a visible "Forget this device" |

---

Reconciled with ERRATA-review-1 (E-items: E1, E3, E4, E5, E6, E7, E8, E9, E10, E11, E13, E15, E18, E22; spine-change verdicts SC-07-1 … SC-07-6 folded, SC-08-1/SC-08-5 and SC-05-9 applied to the UI).
