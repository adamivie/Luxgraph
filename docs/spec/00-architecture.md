# LuxGraph — Architecture Spine

> **Status:** v0.2 draft (reconciled with `ERRATA-review-1.md`). **Codename:** LuxGraph (placeholder until a name is chosen).
> This document is the *spine*: the decisions every subsystem spec (`01-…` to `08-…`) must agree with.
> If a subsystem spec needs to break a decision here, it must say so explicitly under **"Spine changes proposed"**. It must not silently diverge.
> `ERRATA-review-1.md` is normative and overrides this file where they conflict. All spine changes it accepted are folded into the body below; the subsystem specs' "Spine changes proposed" tables are kept only as history.

## 1. What we are building

A real-time lighting and pixel-mapping workstation for LEDs, pixel props, matrices, DMX fixtures and projectors. It combines:

| Borrowed from | What we take |
|---|---|
| ComfyUI / TouchDesigner | Node graphs for building content and effects; subgraphs; typed ports |
| Ableton Live | **Session** (clip grid, scenes, launch quantization) *and* **Arrangement** (timeline, automation) modes over the same tracks; tracks/groups/return buses/sends; modulation of any parameter |
| Resolume Arena | Live clip mixing, layers, blend modes, video surfaces, projection warping |
| Jinx! / Glediator | DJ-style two-deck mixing, crossfader, fast effect switching, auto-change |
| xLights | Props/models with real pixel topology and positions; controller/port configuration; sequence import |
| WLED (as a peer, not a target) | Every WLED device becomes an output node of ours (DDP/sACN/realtime UDP) |

**One sentence:** *a headless real-time engine that renders node-graph content through a DAW-style mixer onto a 3D model of a physical stage, then streams it out over any lighting protocol, with a UI, a control surface or an AI agent driving it through the same API.*

## 2. Non-negotiable principles

1. **The engine is headless and authoritative.** All state lives in `lux-engine`. The UI is a client. Remote UIs (tablet, second laptop), MIDI surfaces, OSC and AI agents use the *same* command API. Nothing is UI-only. *Clarification (SC-07-2):* "nothing is UI-only" covers **engine state and capabilities**. Per-user presentation state (panel layout, viewport, camera, zoom) is client-local and deliberately not in the Document; shared presentation data (node positions, comments, camera bookmarks, show layouts) is in the Document.
2. **The real-time path never waits.** Render and output threads never block on locks, I/O, the UI, disk, network requests to clients, or AI. They do not allocate in steady state, and no last reference to a heap object is dropped on them (drops happen on the Graveyard thread). Edits are compiled off-thread and swapped in atomically. Anything that would require the RT path to wait for a result (a GPU→CPU readback, a graph-produced modulation source) is delivered **one frame late** instead.
3. **The show must go on.** If a node errors, it outputs black/last-good for that node only. If a frame is late, the output keeps the last good frame. A watchdog (a dedicated Supervisor thread, independent of the threads it watches), panic/blackout, autosave and crash recovery are core features, not polish.
4. **Pixels live in physical space.** Every output pixel has a 3D position and a topological index. Effects can be defined in 2D canvas space, 3D space, or prop-topology space. Everything resolves to the same pixel buffer. World coordinates are right-handed, Y-up, metres, +Z toward the audience (SC-03-3).
5. **Linear light, float internally.** Mixing happens in linear-light float ("f16 or better": packed f16 on GPU, f32 on CPU). Frames are premultiplied. Look curves, white extraction, calibration, encode curves, dithering and bit depth are per-output concerns at the very end.
6. **Protocols and ICs are data plus encoders, not special cases.** Adding a protocol is one encoder module. Adding an LED chip is one database entry.
7. **Everything is an addressable parameter.** Any parameter on any node, clip, track, bus, modulator, route or output can be automated, modulated, MIDI/OSC-mapped and set via API, using one parameter-addressing scheme (§7).
8. **AI is first-class but never in the real-time path.** AI features produce documents (graphs, clips, mappings, arrangements) through the command API. They are always previewable and undoable. AI can never weaken safety: the `safety.config` permission (strobe limiter, `SafetyCaps`, power limits, output brightness ceilings) is never grantable to Agent or CoPilot tokens (SC-08-1).
9. **Open formats.** The project file is versioned, diffable JSON plus assets, with forward migrations. Importers for xLights, WLED, ISF and FSEQ; exporters for FSEQ/FPP.
10. **Runs on anything.** Desktop (macOS/Windows/Linux) with a GPU, *and* a CPU-only fallback that runs on a Raspberry Pi 5 / Linux SBC for permanent installs.

## 3. Process & deployment model

```
┌──────────────────────┐   WebSocket (JSON-RPC 2.0 + binary streams) ┌────────────────────────────┐
│  lux-studio (UI)     │ ◄──────────────────────────────────────────► │  lux-engine (headless)     │
│  Tauri 2 + React/TS  │                                              │  Rust                      │
└──────────────────────┘     ┌─────────────────────────┐              │                            │
┌──────────────────────┐     │ MCP server (AI agents)  │◄────────────►│  control · compile · render│
│  Remote UI (browser) │◄───►│ OSC / MIDI / HTTP REST  │              │  output · audio · io       │
└──────────────────────┘     └─────────────────────────┘              └──────────────┬─────────────┘
                                                                                     │ Art-Net / sACN / DDP / KiNET /
                                                                                     │ TPM2 / OPC / WLED UDP / serial /
                                                                                     ▼ NDI / Spout / Syphon / displays
                                                                           controllers · WLED · projectors
```

* **Desktop:** Studio launches a bundled engine as a sidecar process and connects via `ws://127.0.0.1`. If the UI crashes, the show keeps running. Reopening the UI reattaches. Each Studio window is an independent API client (SC-07-6), so one window failing does not affect another.
* **Install / headless:** `lux-engine run --project show.lux --serve 0.0.0.0:7700` on an SBC or server; edit it from any browser running the Studio web build. The remote web build is route-split (operator/show bundles load without the editor) and ships a PWA manifest.
* **Control protocol (SC-7):** **JSON-RPC 2.0** over WebSocket (subprotocol `luxgraph.v1`), with document state patches and a binary stream format (32-byte header) for previews and meters. The **MCP** server is served on the same port at `/mcp` (Streamable HTTP), with a stdio bridge subcommand for local agents.
* **Default ports (SC-8):** HTTP/WS/MCP **7700/tcp**; OSC **7701/udp**.
* **Clients:** every connection has a `ClientKind` = {Studio, StudioWeb, StudioShow, Remote, Agent, CoPilot, Osc, Script}, defined once in 01 §6.5. Every live value change carries a `SourceTag` (01 §5.3, `lux-core::rt`, Copy u8) = {Ui, Midi, Osc, Hid, Key, Api, Agent, CoPilot, AutoPilot, Cue, Automation, Script}. Other specs reference these definitions; they do not re-declare them.
* **Engine ↔ UI protocol** is versioned and generated from Rust types into TypeScript (`specta`/`ts-rs`), so both sides compile against one schema.
* **M0** has no network API (SC-10): the engine is driven by CLI flags and signals only. The WebSocket API arrives in M1 with Studio; MCP in M2.

## 4. Technology choices

| Concern | Choice | Why |
|---|---|---|
| Engine language | **Rust** (stable, 2024 edition) | Deterministic performance, no GC pauses, safe concurrency, good cross-platform support |
| GPU | **wgpu** (Vulkan/Metal/DX12/GL) + **WGSL** shaders | One backend everywhere; naga can transpile GLSL for ISF/Shadertoy imports |
| CPU fallback | Same node graph, CPU implementations (SIMD via `wide`, parallel via `rayon` on a dedicated render pool); f32 SoA planes | SBC installs; GPU-less CI |
| User code nodes | **WGSL** for GPU nodes; **WASM** (wasmtime, sandboxed, fuel-limited) for CPU nodes | Safe, hot-loadable, language-agnostic |
| Document model | **`imbl`** persistent collections (SC-6) | O(1) snapshots for compile jobs, autosave, dry-run, transactions and AI branches |
| UI | **Tauri 2** + **React** + **TypeScript**, node editor on **React Flow** (xyflow), 3D preview in **three.js** (WebGPU renderer where available) | Mature node-editor ecosystem; same build runs as a remote web UI |
| UI state | Zustand store mirrored from engine state patches | Engine is the source of truth |
| Studio internals (SC-07-4) | vanilla-extract (typed CSS from design tokens), ELK.js (graph auto-layout), CodeMirror 6 (shader editor), `lz4_flex` compiled to wasm (stream decode, shared with engine), Ladle (widget stories), OffscreenCanvas workers for 3D/timeline | Serve the §16 design-token and performance requirements |
| Control protocol | JSON-RPC 2.0 over WebSocket + binary streams; MCP Streamable HTTP + stdio bridge (SC-7) | Shared framing/errors with MCP; standard tooling |
| Async I/O | tokio (control/API/discovery only; *never* on render/output threads) | |
| Real-time threads | Dedicated OS threads with elevated priority (`lux-core::rt::ThreadClass`), lock-free channels (`rtrb`, `crossbeam`), `arc-swap` plus an SPSC swap ring for show publication, `triple_buffer` for frames | |
| Audio | `cpal` for input and output (audio reference playback, LTC generation); FFT via `realfft`; onset/beat tracking built in | |
| MIDI / OSC | `midir`, `rosc` | |
| Tempo sync | Ableton Link (`rusty_link` bindings) on a dedicated Link thread | |
| Video I/O | NDI (SDK, runtime-loaded), Syphon (macOS), Spout (Windows), native fullscreen windows via `winit` | |
| Serialization | `serde` + JSON; `schemars` JSON Schema published for the file format and API | |
| Hashing | **sha256** for every persisted content hash (assets, library versions, user node type names) (SC-06-6); blake3 only for non-persisted cache keys and derived IDs | One persisted hash family; `sha256sum`-verifiable |
| AI runtime | ONNX Runtime (`ort`) for local models; pluggable LLM providers via the agent API; MCP server built in. **Model weights are not bundled**: they are downloaded on explicit consent into the user data dir, hash-pinned by a signed manifest recording licence and `commercial_ok`; every music-analysis task has a DSP fallback (SC-08-3) | Licence hygiene, installer size, Pi builds |
| Testing | `cargo test`, `proptest`, `insta` snapshots, golden-packet tests per protocol, headless render golden images, allocation-guard CI test, Playwright for UI | |

## 5. Engine internals

### 5.1 Threads

Full inventory, priority classes and per-OS mechanisms are in 01 §3. Abstract classes: `RtHighest`, `Rt`, `RtPool`, `NormalHigh`, `Normal`, `Low` (`lux-core::rt::ThreadClass`; Linux SCHED_FIFO with nice fallback, macOS time-constraint policy, Windows MMCSS; a degraded promotion is a warning, never a failure).

| Thread | Class | Responsibility | May block? |
|---|---|---|---|
| **Supervisor** (SC-1) | RtHighest (sleeps 10 ms) | Heartbeat table, stall detection, Render restart, systemd watchdog pings, crash-loop accounting and safe mode. Independent of the threads it supervises. | sleeps only |
| **Control** | Normal | Owns the mutable `Document` (imbl). Applies `Command`s, maintains undo/redo, validates, schedules compiles, **publishes** each `CompiledShow` (ArcSwap + swap ring), owns the retire list and epoch acks, emits state patches to clients. Never compiles inline (except the M0 synchronous full compile). | yes |
| **Compiler** (SC-2) | Low | One serial compile job at a time, latest-wins coalescing of dirty sets. Per-graph generation coalescing runs inside the job; per-graph codegen and shader compiles fan out to Workers and are gathered back. Pre-builds fresh node state, slot arrays and the Output-side `OutputRtPackage`. Only the Compiler assembles a `CompiledShow`. | yes |
| **Render** | Rt | The only writer of ControlState (`RtState`) and node state (`StateStore`). Every tick (§5.4): applies a pending `ShowSwap`, advances the transport, drains `ControlEvent`s, evaluates modulation, graphs, mixer, runs the colour pipeline, and publishes a `FrameOut` into a triple buffer. Generates scan/test patterns as a master-Frame override. | **no** |
| **Render pool** | RtPool | `rayon` fork-join workers for the CPU backend, the colour pass and the swap-time CPU per-pixel state remap. | **no** |
| **Output** | RtHighest | The **only writer of output sockets** (Invariant T2, SC-04-5): pixel/DMX packets, sync packets, discovery and poll packets, and timecode generators (Art-Net Timecode, FPP multisync master) as periodic `TcGen` jobs on its `TimerQueue`. Paces each device at its own rate, latches from `FrameOut`, applies blackout/freeze/dim/armed overrides, patches headers, tracks per-device health. Feeds serial writers. | **no** (non-blocking sockets) |
| **Serial writer** (SC-04-3) | NormalHigh, one per serial device | Blocking TTY/FTDI writes and break generation, fed by Output through an SPSC latest-wins ring. | yes (its own thread only) |
| **Audio capture** | cpal input callback | Copies samples into an SPSC ring; nothing else. | no |
| **Audio-out** (SC-06-3) | cpal output callback | Audio reference playback and LTC generation, sample-accurate. | no |
| **Audio analysis** (SC-05-10) | Rt | FFT/onset/beat/BPM analysis, publishes `AudioFeatures` lock-free; LTC decoding (publishes `tc_ltc`). Separate from the cpal callback. | no |
| **Link** (SC-05-10) | NormalHigh | Owns the Ableton Link session; publishes `LinkSnapshot` at 500 Hz; receives requests on `link_cmd_rt` (from Render) and `link_cmd_ctl` (from Control). | yes (non-RT) |
| **IO** | NormalHigh | MIDI, OSC, HID, Art-Net/sACN *input*, MTC/Art-Net/FPP timecode in (publishes `tc_io`). *Receives* on cloned handles of Output's sockets (discovery replies) but never sends on them. Resolves compiled MIDI/OSC mappings to `SlotId`s and pushes `ControlEvent`s into an SPSC ring to Render (low latency) and, when needed, to Control. | yes (poll with timeout) |
| **API** | Normal (tokio, 2 workers) | WebSocket/HTTP/MCP servers; translates requests into `Command`s and `LiveOp`s. | yes |
| **Preview** (SC-2) | Low | Preview conversion/encoding for binary streams. | yes |
| **Workers** | Low | Asset decoding, per-graph codegen and shader compilation for the Compiler, autosave serialization, analysis. AI jobs run in a **bounded AI sub-pool** under an **AI governor** that parks/aborts AI work on render-budget pressure and disables ONNX GPU execution providers while outputs are armed unless opted in (SC-08-2). | yes |
| **Media decode** | NormalHigh, per playing video clip (capped) | Decoders feeding preallocated frame rings. | yes |
| **Graveyard** (SC-2) | Low | Drops retired shows, node state, slot arrays and Output packages off the RT threads. Keeps retired orphan node state in a keyed **grace pool** for 60 s (`STATE_GRACE`); when the Compiler's next `StatePlan` references a pooled key, the object is re-injected as a fresh entry through `ShowSwap`. | yes |

**Invariant T1:** no code reachable from `Render::tick`, `Output::run_once` or `Audio::analyze` takes a lock, makes a blocking syscall, allocates or frees heap memory (exceptions listed in 01 §3.1).
**Invariant T2:** Control is the only mutator of the Document. Render is the only mutator of ControlState and node state. Output is the only writer to output sockets (including discovery and timecode generation); IO only receives.
**Single producer per channel:** every lock-free channel has exactly one producer. Timecode is split into `tc_io` (IO: MTC, Art-Net, FPP) and `tc_ltc` (Audio analysis: LTC); the Render-side chase picks the active source. Link requests are split into `link_cmd_rt` and `link_cmd_ctl`. The authoritative channel table is 01 §9.

**M0 thread set:** Control (project load plus synchronous full compile), Render, Render pool, Output, Supervisor (heartbeat logging only). No Compiler, IO, API, Audio, Link or Preview threads in M0; the Graveyard role is folded into Control.

### 5.2 Two kinds of state

* **Document** (persistent, undoable): stage, graphs, clips, mixer layout, mod routes, cue lists, mappings, arrangement. It is changed only by **`Command`s** on the Control thread (SC-5).
* **ControlState** (ephemeral, real-time): fader positions being moved, playing clips, transport position, modulator phases, MIDI values. It is changed by **`LiveOp`s** (live values, launches, transport, output overrides, performance and cue actions), which are not undoable. Both Commands and LiveOps are part of "the same command API" for clients; OSC and MIDI never pollute undo history.
* **Single writer (SC-3):** ControlState lives on the Render thread as `RtState` and Render is its only mutator. Control and IO "write" by pushing epoch-tagged `ControlEvent`s (Copy, ≤ 48 B) through SPSC rings; Render drains them at defined points of the tick (§5.4) and discards events whose slot index belongs to another epoch unless it can remap them. Everyone else reads a **Readback** snapshot published by Render.
* **Live parameter storage** is exactly one structure: `RtState.slots: [SlotState]`, addressed by `SlotId` (01 §5.3). The Compiler allocates one slot per parameter path in the `ParamTable`; graph `ParamLayout`s hold those `SlotId`s. `SlotState` carries the document value (`doc_value`, updated by `ControlEvent::SetDocValue` on the value-only fast path), the performer's live value, the arrangement layer (`arr_value`/`arr_active`/`arr_overridden`, plus clip-envelope values; SC-06-2), the smoothed value and the resolved value. Readback carries an `arr_mask` and a `bta_needed` flag for "Back to Arrangement".
* **Value resolution:** `base = live if live_active else arrangement value if active else doc_value` → dezipper → `smoothed`; graph parameter composition is then `smoothed` → in-graph wiring → `ModBlock` offset (02 owns `ModSink`/`ModBlock`; 05 writes offsets) → clamp.
* Moving a fader does **not** create undo entries unless the change is "committed" (e.g. on mouse-up in edit mode, or "Capture" in show mode), which turns live values into one Command batch.

### 5.3 Compilation and swap

`Document → CompiledShow` runs on the **Compiler** thread (heavy parts fanned out to Workers); Control only schedules and publishes. Compilation is incremental per dirty subsystem, driven by a `DirtySet` that includes `StageDirtyDetail` (geometry / topology / membership; SC-03-7) and `ArrDirtyDetail` (tempo, lanes, groups, automation lanes, markers; SC-06-4). In M0 it is a synchronous full (non-incremental) compile on Control. It produces:

* **`stage: Arc<CompiledStage>`** (03, SC-03-1), holding:
  * **PixelTable** — geometry and topology only: a flat, contiguous list of every output pixel with position, topology and a per-pixel `EmitterClass`. It defines the index space of the global pixel buffer. Order is **emitter order, then wire order**, never controller/port order, so re-patching does not reset effect state. It carries two versions: `TopologyVersion` (index space changed → state remap) and `GeometryVersion` (positions only → uniform-only update, no graph recompile) (SC-03-2).
  * **CanvasTables** (per-canvas UVs, same index space), **BufferTables** (buffer-style grid coordinates), **PatchTable** (controllers/ports → pixel segments, dark and DMX segments), **ChannelTable** (fixture channels) and **surfaces**. Tables other than the PixelTable compile lazily.
* **Graph programs** (02): each graph instance compiled into a topologically ordered schedule of GPU passes and CPU steps, with resources preallocated. Graph instances are identified by `GraphOwner` (owned by 02): `Clip{track, clip, voice}` (voice 0 shared by the session slot and timeline placements, voice 1 for overlaps and self-crossfades), `Transition{track}`, `Insert`, `Modulator`, `Preview`.
* **Mixer program** (05): the ordered track → group → bus → master evaluation with send matrices.
* **Modulation, mapping and arrangement programs** (05, 06) and the **ParamTable** (path ↔ `SlotId`).
* **Output plan** (04): compiled from `&PatchTable` and `&ChannelTable` (`compile_output_plan`); for each device and port, segments mapping pixel/channel runs to packet byte ranges, with colour programs.

**Publication (SC-4).** A new show is published through `ArcSwap` for non-RT readers **plus** an SPSC swap ring carrying a `ShowSwap` to Render: the `Arc<CompiledShow>`, a `StatePlan`, Compiler-built fresh node-state objects (`new_states`), new slot arrays and readback buffers. This is the **only** state-install protocol. Render applies it at tick step 0 without allocating, moves carried state by index, and pushes everything it replaced into the retired ring for the Graveyard; it then acknowledges the epoch. Control keeps every published show alive until both Render's and Output's epoch acks have passed it (Invariant S3: no last-reference drop on an RT thread).

**State carry-over.** Node state carries over by `StateKey{instance: InstanceKey, node, slot, signature}` (01 §7.6; `InstanceKey` is 02's `GraphInstanceId`, `signature` is 02's state fingerprint). Same key → moved; same identity with a different signature → fresh object (optionally migrated on Render via `StateMigrate`); disappeared key → retired to the Graveyard's grace pool; new key → fresh object pre-built by the Compiler. Render's state store is an indexed array, never a hash map, and Render never retains orphans. When the topology changes, CPU per-pixel state is remapped **on Render at swap time** by a gather into a pre-allocated buffer supplied in the `ShowSwap`, split across the render pool and bounded by pixel count; the old buffer is retired. Live slot values carry by parameter key; playing clips carry by `ClipId`. Live edits therefore do not reset running effects.

**Output-side swap (SC-04-4, E7).** The Compiler also pre-builds an `OutputRtPackage`, sent to Output with `OutputCmd::InstallPlan` ahead of the `ShowSwap`. Output activates the pending package exactly when it latches the first `FrameOut` with `FrameOut.epoch == pkg.epoch`; `FrameOut.show` is used only for plan lookups, and runtime mutable state comes from the package. Output acknowledges with `output_epoch_ack`; replaced packages go back to the Graveyard.

### 5.4 Frame lifecycle (one render tick)

0. **Apply pending `ShowSwap`** (atomic between frames; includes the swap-time CPU state remap), retire the old epoch, store the epoch ack.
1. Clocks and transport:
   * **1a.** Drain transport `ControlEvent`s (Play/Stop/Locate/SetLoop/…), so a locate lands in the same tick (SC-06-9).
   * **1b.** `t_k = clock.now()`; the presentation time is `t_k + L` (explicit, jitter-free animation time; SC-9). Advance the transport (06 `lux-show::transport`) using the Link snapshot, the active timecode source (`tc_io`/`tc_ltc`) and the audio reference clock → `TransportSnapshot` (beats, bars, `beat_at()`, `time_sig`, timecode) → `TimeInfo` for graphs.
   * **1c.** Arrangement processing (06): timeline spans, automation evaluation into the slots' arrangement layer.
2. Drain the remaining `ControlEvent`s (Control and IO rings, bounded per tick) and the latest audio features; run **launch scheduling** (05) against this tick's `snapshot.beat_at()`.
3. Evaluate the **modulation graph** at control rate (once per frame): LFOs, envelopes, audio features, MIDI/OSC, macros → resolved slot values. Graph-produced modulation sources (clip signals, `ctl.probe`) and any GPU→CPU dependency are consumed from the previous frame (**one frame late**; SC-05-4).
4. For each active clip voice on each track: evaluate its content graph → a premultiplied track `Frame`.
5. Track inserts (effect graphs: Frame → Frame), transitions, track opacity/intensity/blend, mute/solo, sends.
6. Groups, return buses, master: grand master (`/master/intensity`, linear), crossfader, master flash layer and the photosensitivity **strobe limiter**. When an engine scan or test pattern is active, Render substitutes its pattern as a master-Frame override here (pixel identity = PixelTable index).
7. **Output colour pipeline** per output (§10), in Render as a two-pass kernel (CPU render pool or GPU compute), writing wire-layout bytes into `FrameOut.encoded`. Scan overrides use a dedicated scan colour program (calibration and dither off, fixed W policy).
8. Publish `FrameOut` + readback + preview taps + stats + RT events (clip started/stopped, triggers, overloads). `FrameOut.epoch` and `FrameOut.show` always identify the epoch that produced `encoded`; on the GPU path Render tracks in-flight readbacks tagged with their epoch and show and publishes a `FrameOut` only when its bytes are ready.

The default render rate is **60 Hz**, configurable from 20 to 240 Hz. The output thread may send at a different rate per device (e.g. 40 Hz to a WLED, 44 Hz DMX-limited to a DMX universe), in `FreeRun` or `FrameLocked` timing.

## 6. Core signal model

Graphs are typed. The core port types are:

| Type | Rate | Description |
|---|---|---|
| `Frame` | render | **The unit of mixing.** A pixel buffer (`N × RGBW` linear float, "f16 or better": packed f16 on GPU, f32 SoA planes on CPU; N = PixelTable size) with **premultiplied** per-pixel alpha, **plus** zero or more named `Surface` textures (for projector/video outputs). W is explicit additive calibrated white; α is ignored at output (premultiplied colour is emitted light). Masks restrict a Frame to a prop selection. *(M6, SC-03-4)*: an optional attribute plane carries per-fixture non-colour attributes (pan, tilt, zoom, gobo…) with per-attribute merge rules; until then these are ControlState parameters at `/stage/fixtures/{id}/attrs/{attr}`. |
| `Texture` | render | A 2D GPU image (any size, RGBA f16). Mapped into a `Frame` through a **Canvas projection** (planar/cylindrical/spherical/per-prop UV). |
| `Field` | render | A spatial function `f(pos3, t) → element`, evaluated directly at pixel positions. It is resolution-independent and suits 3D props. Element-typed: `Color` (default), `Scalar`, `Vec2`, `Vec3`. Compiled into WGSL/CPU kernels. |
| `PixelSignal` | render | Values indexed by prop topology (index along a strand, ring, row/column), for xLights-style chases and per-prop effects. Element-typed like `Field`. |
| `Scalar` / `Int` / `Bool` / `Vec2-4` / `Color` | control | Control-rate values; any parameter input can accept them (modulation). `Int` and `Bool` are refinements of `Scalar` for enums, counters and toggles. |
| `Trigger` | event | Edge events (beat, MIDI note, cue go, clip launch). |
| `AudioFeatures` | control | Bands, RMS, onset, beat phase, BPM, plus optional stems. |
| `Selection` | compile | A set of props/pixels (by tag, group, spatial region or query), resolved to a `PixelSet`. |
| `Geometry` | compile | Prop/stage geometry exposed to nodes (bounds, normals, topology). |

Conversion nodes (`Texture → Frame` via projection, `Field → Frame` (Rasterize), `PixelSignal → Frame`, `Frame → Texture` for preview/feedback) are explicit but auto-inserted when the user connects compatible ports, ComfyUI-style.

**Signal-model refinements (all accepted):**

* **Blend modes** and their kernels live in `lux-render::blend` and are shared by the `comp.blend` node and the mixer (`lux-mixer` depends on `lux-render`).
* **GPU→CPU dependencies cost one frame:** any GPU→CPU node edge or Render→Control reduction on the GPU backend is delivered one frame late (principle 2).
* **Layer order (SC-05-8):** `track_order[0]` is the bottom layer (configurable); buses composite above all tracks; the default track blend mode is **Add** (black is transparent; decks crossfade at constant light).
* **Opacity ≠ intensity (SC-05-3):** opacity scales a track's coverage (alpha) in compositing; intensity scales its light; both are normative per 05 §5.2.

## 7. Parameter addressing

Every parameter has a stable path. IDs are ULIDs (stable across renames, reorders and moves); indices are never used where reordering is possible (inserts), except physical port numbers, which are stable by definition.

```
# graphs (clip content; same suffixes under inserts, transitions, modulators)
/tracks/{trackId}/clips/{clipId}/graph/nodes/{nodeId}/params/{param}
…/graph/nodes/{subgraphNodeId}/params/{exposedKey}
…/graph/nodes/{subgraphNodeId}/graph/nodes/{innerId}/params/{p}      # inline subgraphs only
…/graph/edges/{edgeId}/conv/{p}
…/graph/nodes/{nodeId}/bypass
…/graph/presets/morph

# mixer and performance
/tracks/{trackId}/mixer/{opacity|intensity|blend|mute|solo|cue|xfade}
/tracks/{trackId}/mixer/send/{busId}
/tracks/{trackId}/{flash|scope/feather|transition/time}
/tracks/{trackId}/inserts/{insertId}/{params/{key}|bypass|mix}
/buses/{busId}/mixer/…            /buses/{busId}/inserts/{insertId}/…
/master/{intensity|crossfader|xfade_curve|xfade_sharpness|flash|ftb}
/master/inserts/{insertId}/…
/transport/{bpm|play|tempo_source|nudge|back_to_arrangement}
/modulators/{modulatorId}/params/{p}
/mod_routes/{routeId}/{depth|enabled}
/cue_lists/{cueListId}/{go|back}
/scenes/{sceneId}/launch
/macros/{macroId}

# stage and outputs
/outputs/{outputId}/{param}                         # OutputId ≡ ControllerId (pixel/DMX) or SurfaceId (video)
/outputs/{controllerId}/ports/{portIndex}/{param}   # portIndex = physical port number
/stage/…                                            # stage live params, e.g. /stage/fixtures/{id}/attrs/{attr}
```

There is no `volume` (lighting uses opacity *and* intensity) and no `/master/brightness`: the grand master is `/master/intensity`; per-output and per-port brightness belong to 04. OSC may offer index aliases for inserts, resolved at mapping time.

Parameters carry metadata: type, range, unit, default, curve, and whether they are modulatable. Every path resolves through the compiled `ParamTable` to one `SlotId` (§5.2). Modulation (Bitwig/Ableton style) attaches a modulator to any parameter path through a first-class, addressable **mod route** with depth, polarity and curve (normalized units). MIDI/OSC/API mappings bind to the same paths. OSC addresses mirror the path tree automatically. Safety-relevant parameters (strobe limiter, `SafetyCaps`, power limits, brightness ceilings) require the `safety.config` permission.

## 8. Stage model (summary; see `03-stage-mapping.md`)

* **Prop:** a physical object made of pixels: a model type (line, arc, circle, matrix, tree, star, polyline, custom grid, 3D point cloud, imported), transform, pixel positions, node order, strings/segments, tags, and a default render buffer style.
* **Fixture:** a DMX fixture (GDTF / Open Fixture Library), including pixel bars and moving heads. Pan/tilt/gobos arrive in a later milestone (attribute plane in M6); pixel-bearing fixtures must work early.
* **Surface:** a projector or video output region (a display window, NDI/Spout/Syphon sender, LED-processor HDMI) with mesh warp, masks and edge blend.
* **Controller (03):** identity, transport endpoint (address, interface), ports and runs, `enabled`, tags and discovery data. **Port (03):** physical port number, IC type, colour order, addressing (`PortAddressing`: universe / start channel), null pixels, reverse, grouping, and the runs of prop pixels it drives.
* **Output settings (04, embedded):** everything protocol-, timing-, colour- and power-related comes from 04's `ControllerOutput`/`PortOutput` embedded in the controller and port: `ProtocolSettings` (the single name for protocol configuration), `DeviceTiming` (FreeRun/FrameLocked rate), `UniverseLayout` (packing conventions only: 170/128, split, pad), `ColorProfile`/`Calibration`/`LookCurve`/`EncodeCurve` (per-port brightness and curves), `PowerModel`/`Psu`/`InjectionZone` and `SafetyCaps`. These data-only types live in `lux-stage::output_doc` (§13) with field specs owned by 04.
* **Canvas:** a named 2D projection space covering a selection of props (front view, top view, a matrix's native grid, a custom UV). Texture effects render into canvases.
* **Selections:** a small query language (`all`, `prop:`, `tag:`, combined with `|`, `&`, `!`) resolved at compile time to a `PixelSet`.

## 9. Mixer & performance (summary; see `05-mixer-performance.md`)

* **Track:** produces a premultiplied Frame. Has a clip launcher column (Session) and a timeline lane (Arrangement), insert effects (stable `InsertId`s), opacity and intensity faders, a blend mode (default Add), mute/solo/cue, sends, a scope/mask (Selection), clip transitions (transition graphs, `GraphOwner::Transition{track}`), and a crossfader assignment (A/B/thru). `track_order[0]` is the bottom layer.
* **Group track**, **Return/FX bus** (receives sends, has inserts, composites above tracks), **Master** (inserts, grand master `/master/intensity` applied linearly in the mixer, flash, fade-to-black, blackout, and the photosensitivity **strobe limiter**). The former "output-safe limiter" is split (SC-05-9): the strobe limiter belongs to 05 (master); brightness and power limiting belong to 04 (per output). The master Frame reaches the colour pipeline already intensity-scaled and strobe-limited.
* **Session view:** tracks × scenes grid; clips with launch quantization (`Quantize`: none, 1/16 … 8 bars), launch mode (trigger/gate/toggle/repeat), follow actions, and transitions. Scenes launch rows. Up to two voices per track for overlaps and retrigger crossfades. **Cue lists** are an additional operator mode (Document `cue_lists`, `Command::Cue`).
* **Transport:** a single owner, 06 `lux-show::transport` (SC-06-1): one `TransportState`/`TransportSnapshot` including the beat anchor, time signature, nudge, tap, Link and MIDI-clock state, and source arbitration, with one `TransportSource` = {Internal, AudioFollow, AudioRef, Link, MidiClock, Timecode(kind)}. 05 owns the input semantics (tap, nudge, Link, MIDI clock, AudioFollow, flywheel) and calls 06's accessors. Stop semantics are defined in one table in 06 §7.4 (session clips keep running in show time unless `stop_stops_clips`; arrangement tracks follow `arrangement_stop`).
* **Arrangement view:** per-track clip timeline plus automation lanes; tempo map; markers; timecode chase. As in Ableton, a track plays either its Session clip or its Arrangement until "Back to Arrangement". The Session performance can be recorded into the Arrangement.
* **Performance layouts:** Jinx/Glediator-style **Deck A / Deck B + crossfader + FX** is a *layout preset* over the same mixer (two tracks, crossfader assigned, curated FX rack), not a separate engine.

## 10. Output (summary; see `04-output-protocols.md`)

* Encoders: Art-Net 4 (ArtDmx, ArtSync, ArtPoll/Reply), sACN E1.31 (incl. universe sync, priority, unicast/multicast, discovery), DDP, KiNET v1/v2, TPM2.net, OPC, WLED realtime UDP (DRGB/DNRGB/WARLS/DRGBW), serial TPM2/Adalight (serial writer threads), ENTTEC DMX USB Pro / Open DMX, NDI/Spout/Syphon/display for surfaces.
* Discovery: ArtPoll; sACN discovery (both *sending* our universe list on universe 64214 and *listening* for other sources); DDP status queries; mDNS (`_wled._tcp`, `_ddp._udp`); FPP multisync (owned by 06, M4); vendor HTTP APIs for config push (Falcon, Kulp/FPP, Advatek, WLED) in a later milestone. **All** packets on output sockets, including discovery, polls and timecode generation, are sent by the Output thread; IO only receives.
* **IC database** (`lux-ic`): chip name, channel count/order, bit depth (8/16), white semantics, current per channel, voltage, protocol hints, refresh calculators (`max_hz`). Used by the colour pipeline, power estimation, config push and (later) our own firmware.
* **Colour pipeline per output** (SC-04-1, SC-04-2), run in **Render** as a two-pass kernel writing `FrameOut.encoded`:
  **brightness** (`output · port · prop_brightness`; the master is already applied by the mixer) → optional artistic **look curve** → **calibration** incl. white balance → **gamut map** → **explicit-W merge + W extraction** (RGBW/RGBWW) → device response → **safety caps** → **power estimate/limit** (per-PSU current model, on linear duty) → **encode curve** (receiver compensation) → temporal **dithering** → **quantize/pack** to 8/16-bit with colour order. "Gamma" is split into the look curve and the encode curve; defaults are identity.
* Output only latches, merges passthrough input, applies emergency overrides (blackout, freeze, dim, armed), patches headers and sends.
* **Scan and test patterns (SC-08-5, E13):** generated on Render (§5.4 step 6) so bits map to PixelTable indices. 04 defines `ScanMode{program, devices}` (exclusive takeover, refused under show lock, cleared by blackout/panic) and the `TestPattern` enum shared with the Studio API; Output only records `pattern_sent{id, mono_ns}` per device. Requires the `scan.run` permission.

## 11. AI (summary; see `08-ai.md`)

1. **Agent API / built-in MCP server:** the complete command and query API is exposed as MCP tools. An LLM can build graphs, map props, program clips and run the show, using the same commands as the UI, with undo. Agents never hold `safety.config`.
2. **Text → patch / shader:** generate node graphs and WGSL shader nodes, validated by the compiler and previewed before commit.
3. **Music intelligence:** offline track analysis (beats/downbeats/sections/energy/stems) → auto-arranged first draft; a live **co-pilot** (client kind `CoPilot`, `SourceTag::CoPilot`, distinct from external `Agent`s and from the in-engine `AutoPilot`) that suggests or auto-launches clips by energy (Jinx auto-change, made smarter).
4. **Camera auto-mapping:** a phone or webcam captures binary-coded pixel flashes → 3D pixel positions for arbitrary props. Runs in an explicit, exclusive engine **scan mode** (§10), interruptible by blackout/panic and refused under show lock.
5. **Generative video input:** real-time diffusion (e.g. ComfyUI / StreamDiffusion) as a texture source over NDI/Spout/WebSocket.

AI jobs run in the bounded AI Worker sub-pool under the AI governor (§5.1). Model weights are downloaded on consent and hash-pinned (§4).

## 12. Project file

`show.lux` is a directory (or a zip of one). The authoritative layout, file list and per-file schema tags are in **06 §16.1** (SC-06-5); in outline:

```
show.lux/
  project.json        # luxgraph/project@1: identity, metadata, settings (no modified timestamp)
  stage/              # stage.json, props, fixtures, groups, canvases, surfaces, controllers, scenery;
                      # power.json, color_profiles.json, ic_overrides.json (04 schemas)
  content/graphs/     # one JSON per graph (luxgraph/graph@1); content/library/ pinned library graphs
  performance/        # mixer.json, clips/<ClipId>.json, scenes.json, cues.json, arrangement/{arrangement.json, tracks/, groups/}
  mappings/           # modulators.json, macros.json, mappings.json, routes.json, profiles/ (controller profiles)
  assets/             # index.json + blobs/sha256/… (content-addressed, sha256)
  .autosave/          # rolling snapshots, journal, runtime state (unversioned)
  .cache/ .backup/    # regenerable caches; pre-migration backups (unversioned)
  .user/              # optional, non-Document; the Studio (07) decides whether to use it (per-user state is client-local by default)
```

Every JSON file has `"schema": "luxgraph/<kind>@<MAJOR.MINOR.PATCH>"` as its first key, using 06's per-file tags everywhere. Cross-file references are ULIDs only. All persisted content hashes are sha256. Migrations are pure functions `vN → vN+1` with tests, plus **project-level migrations** for cross-file restructurings; semver rules apply (a newer major is refused, a newer minor is loaded preserving unknown fields), and a pre-migration backup of the JSON tree is written first (SC-06-8).

## 13. Repository layout

```
luxgraph/
  Cargo.toml                  # workspace
  crates/
    lux-core/      # ids, math, time (MonoNs/FrameIndex/Beats), clocks, RT primitives (ThreadClass, FixedRing, rt_log!, alloc guard), SourceTag, errors, param metadata
    lux-model/     # Document (imbl), Commands, undo/redo, project store, canonical serialization, migrations, assets
    lux-ic/        # LED IC database
    lux-stage/     # props/models/fixtures/surfaces/controllers, selections, CompiledStage (PixelTable, CanvasTables, BufferTables, PatchTable, ChannelTable)
      output_doc/  #   data-only output document types (field specs owned by 04): ControllerOutput, PortOutput, ProtocolSettings,
                   #   UniverseLayout, ColorProfile, Calibration, LookCurve, EncodeCurve, PowerModel, Psu, InjectionZone, SafetyCaps
    lux-stage-import/ # (feature "import") xLights, WLED, CSV/JSON, scan, GDTF/OFL, mesh importers
    lux-graph/     # graph types, type system, compiler, scheduler, node registry & SDK
    lux-render/    # wgpu backend, CPU backend, built-in nodes, blend kernels (lux-render::blend), shader/ISF/WASM nodes
    lux-mixer/     # tracks, groups, buses, sends, mixer program, crossfader, strobe limiter
    lux-show/      # clock, transport (single owner), session, arrangement, automation, Link, timecode
    lux-seq/       # FSEQ read/write, xsq parse, xLights bridge, offline render driver (not real-time)
    lux-color/     # colour programs and kernels (CPU SIMD + WGSL), white extraction, dithering, power limiting
    lux-output/    # output plan compile, protocol encoders/decoders, output scheduler, discovery, device health, serial writers
    lux-io/        # MIDI, OSC, audio capture & analysis, DMX/Art-Net input
    lux-api/       # control protocol, WebSocket/HTTP server, MCP server, TS schema export
    lux-ai/        # analysis models, auto-mapping, generators (feature-gated)
    lux-engine/    # binary: wires everything, Supervisor, CLI, headless mode
  apps/studio/                # Tauri 2 + React + TS
  firmware/                   # (later) open receiver firmware for ESP32/RP2040
  docs/spec/                  # this spec
  tools/
    lux-recv/                 # virtual receiver (Art-Net/sACN/DDP via lux-output::decode; terminal + spatial PNG)
                              # plus golden-file generators
```

**Crate dependency direction** (`a ← b` means *b depends on a*):

* `core ← ic`
* `core ← model ← stage`; `ic ← stage` (`IcId` on ports). `lux-stage::output_doc` depends only on `lux-core` and `lux-ic` (it may be split into a tiny `lux-output-doc` crate with the same dependencies if needed).
* `stage ← color ← output` — `lux-color` and `lux-output` depend on `lux-stage` (for `output_doc`, `PatchTable`, `ChannelTable`) and on `lux-ic`; **`lux-stage` never depends on `lux-color` or `lux-output`**, so there is no cycle. (This replaces the rejected SC-03-6.)
* `stage ← graph ← render ← mixer ← show ← engine`; `show ← seq ← engine` (`lux-seq` also uses `render`, `color`, `stage`); `color`, `output`, `io`, `api`, `ai` ← `engine`.
* `api` depends on `model` and its command types only.
* The real-time crates (`render`, `mixer`, `color`, `output`) never depend on `api`, `ai` or tokio.

## 14. Milestones

| M | Name | Exit criteria |
|---|---|---|
| **M0** | **First light** | See §14.1 (unified M0 scope, `ERRATA-review-1`). |
| M1 | Studio | WebSocket JSON-RPC API + binary streams (`lux-api`); Compiler, Graveyard, Preview and API threads; incremental compile; Commands and undo/redo; project save (canonical writer) and migration framework; assets. Tauri app with node editor, 2D/3D stage preview, prop editor, live engine connection, project save/load. wgpu backend. Studio stream decoding (LXB1) and the former 07 M0 content. |
| M2 | Live | Session grid, clips/scenes, quantized launch, buses/sends/groups, crossfader + deck layout, modulators and mod routes, MIDI/OSC learn (IO thread), audio analysis (Audio threads), Ableton Link (Link thread), **MCP server**. **Basic Show mode** (locked layout, big touch targets, blackout/panic/FTB, scene list, master) with tablet pairing and the operator web build (SC-07-3). 08's LGX v0. |
| M3 | Stage | xLights/WLED import, controller discovery, full colour pipeline, power limiting, all remaining protocols and serial writers, surfaces with warping/blending, NDI/Spout/Syphon. **FSEQ reader + `lux.media.seq@1` node** (SC-06-10). |
| M4 | Arrangement | Timeline, automation lanes, record session → arrangement, tempo map, LTC/MTC, Art-Net TC and FPP multisync (Output `TcGen` jobs), FSEQ export, xLights `.xsq` import (baked). Full show-layout editor, cue lists and the show-mode audit gate. |
| M5 | AI | Text → patch/shader, music analysis + auto-arrangement, live co-pilot, camera auto-mapping (scan mode, scan codes), generative video nodes. |
| M6 | Scale | Own receiver firmware, multi-engine clustering, DMX fixtures/GDTF with movers and the Frame attribute plane, vendor config push. |

### 14.1 M0 — First light (unified scope)

This list is authoritative (it mirrors `ERRATA-review-1` "Unified M0 scope"); each subsystem spec's M0 section implements its part and adds nothing beyond it.

* **Workspace and CI** on Linux/macOS/Windows. M0 crates: `lux-core`, `lux-model`, `lux-stage`, `lux-graph`, `lux-render` (CPU only), `lux-mixer`, `lux-show` (transport only), `lux-ic`, `lux-color`, `lux-output`, `lux-engine`, `tools/lux-recv`. **Not in M0:** `lux-api`, `lux-io`, `lux-ai`, `apps/studio` (and `lux-seq`, `lux-stage-import`).
* **lux-core:** `Id<T>`/`IdGen`, `MonoNs`/`FrameIndex`/`Beats`, `SystemClock` and `VirtualClock`, hybrid `sleep_until`, `ThreadClass` with Linux SCHED_FIFO promotion and nice fallback (no-op plus warning on macOS/Windows), `rt_log!`, `FixedRing`, allocation-guard global allocator.
* **Threads:** Control (load plus synchronous full compile), Render, rayon render pool, Output, Supervisor (heartbeat logging only). No Compiler, IO, API, Audio, Link or Preview threads.
* **Loader:** read-only directory project subset (`project.json`, `stage/stage.json`, `stage/props.json`, `stage/controllers.json`, `content/graphs/*.json`, `performance/mixer.json`), deserialized directly into the imbl Document, with a `SchemaTag` major-version check. No Commands, undo, save, migrations framework or assets.
* **Stage (03):** Line and Matrix models (orientation, start corner, zigzag, strings × nodes × strands); full CPU PixelTable compile (pos, topo, emitters, strands, wire layouts, topo_version); selections `all`/`prop:`/`tag:` with `|` `&` `!` resolved to `PixelSet::Ranges`; `PatchTable` for Art-Net/sACN/DDP controllers (Sequential/Absolute/PortNative, `null_pixels_start`, reverse, Gap); `layout_json` exporter for the receiver. No canvases, buffer sets, remap or kNN.
* **Graph (02):** PortType subset (Frame, Field/PixelSignal Color, Scalar, Color, Selection), JSON schema `luxgraph/graph@1.0.0`, `NodeRegistry`, minimal compiler (resolve, validate, infer, rate check, cycle error, DCE, schedule, linear-scan allocation, keep/fresh state plan), Rasterize as the only auto-converter, CPU Pixel VM with fusion off, `ParamBlock` reading 01 slots, `StateStore` initial install via `ShowSwap`, `catch_unwind` with Black policy.
* **Built-in nodes (about 15):** `gen.solid`, `gen.gradient`, `gen.rainbow`, `gen.chase`, `gen.sparkle`, `gen.noise`, `gen.test_pattern`, `topo.chase_strand`, `fx.brightness`, `comp.blend` (Normal/Add/Multiply/Screen/Max via `lux-render::blend`), `comp.selection_mask` + `sel.by_tag`, `ctl.lfo`, `ctl.time`, `struct.graph_input`/`output`, `struct.constant_*`. Graphs are hand-written JSON.
* **Mixer (05):** two content tracks, each with one fixed graph from `mixer.json`; ChannelStrip opacity/intensity/mute/blend (5 modes); master linear intensity; `MixerProgram` Clear/EvalTrack/Composite/MasterOut on CPU, zero-alloc.
* **Transport** (single owner, 06 `lux-show::transport`): Internal source, constant BPM, Play/Stop via CLI flags, `TransportSnapshot` feeding `TimeInfo` (beat, bpm, beat_phase).
* **Compile and swap (01):** full non-incremental compile to `CompiledShow` (`CompiledStage`, 2 graph programs, mixer program, output plan), published through ArcSwap plus swap ring plus epoch ack; slots plus `ControlEvent::SetSlot` ring.
* **Colour (04):** CPU pass into `FrameOut.encoded`: output brightness → Native calibration → Preserve gamut → explicit-W merge and greedy W extraction (RGBW) → Linear/ReceiverGamma encode → 8-bit quantize and pack, with colour order.
* **Output (04):** Art-Net ArtDmx+ArtSync, sACN data (+sync, stream-terminated ×3 on shutdown), DDP with push; plan compile for ws2811/ws2812b/sk6812_rgbw/generic_rgb8/generic_rgbw8 (170/128, no split, reverse, nulls, E0401–E0403, E0410); Output thread `TimerQueue`, FreeRun and FrameLocked fixed offset, Burst pacing, armed/blackout atomics, Linux `sendmmsg` with `send_to` fallback; static interface by IP; IC database schema, loader, 5 entries and `max_hz` calculator.
* **CLI:** `lux-engine run --project --hz --arm --set path=value --bpm --play` (`--set` goes to `ControlEvent::SetSlot` via Control); `render-frames` (offline `VirtualClock`); SIGINT/SIGTERM graceful (black plus sACN terminate); SIGUSR1 blackout toggle. `FrameStats` and output counters logged every 5 s.
* **`tools/lux-recv` virtual receiver** (the only receiver; there is no `lux-engine receiver` subcommand): Art-Net, sACN with multicast join, DDP using `lux-output::decode`; terminal and spatial PNG output via `layout_json`.
* **Tests:** golden packets (Art-Net/sACN/DDP, tshark-checked); decoder round-trips; matrix wiring bijection and PixelTable invariant proptests; patch unit tests; 05 §5.5 blend golden values; two-track golden frame end-to-end through `lux-recv`; node panic fault injection; compiler-never-panics proptest; demo project load; blocking CI steady-state zero-allocation test covering render, mixer, colour and output.

**M0 exit criteria:** the workspace builds and tests pass in CI on all three OSes; Art-Net, sACN and DDP encoders pass the golden-packet tests; a hand-written demo project (line and matrix props, two tracks with fixed graphs) loads from the directory subset, compiles to a `CompiledShow` and renders on the CPU; the headless engine streams it, paced, to real hardware and to `tools/lux-recv`, and the two-track golden frame matches end to end through the receiver; `render-frames` produces deterministic output on the `VirtualClock`; the steady-state zero-allocation test is green; shutdown is graceful (black plus sACN stream-terminated).

## 15. Performance targets

* 1,000,000 pixels at 60 Hz on a desktop GPU. 100,000 pixels at 40 Hz CPU-only on a Raspberry Pi 5.
* **Input-to-photon** (MIDI → packet on wire) < 1 frame + 2 ms. This holds when p99 render time is ≤ ~1 ms with the adaptive FrameLocked offset; for heavy shows the bound is `≤ P + p99_render + 1 ms` (P = render period) (SC-11). The **GPU colour path adds its readback latency** (1–2 frames, `gpu.readback_latency_frames`); the CPU colour path, used below the ~200k-pixel threshold, does not.
* Output packet pacing jitter < 1 ms at p99.
* Graph edit → visible within 2 frames; no dropped frames during an edit.
* **Zero heap allocations** per frame in render/output steady state for the CPU backend, enforced by the allocation-guard test in CI. For the GPU backend our code performs no per-frame allocation; only bounded, non-growing allocations attributable to the graphics driver/wgpu are permitted, measured on GPU CI runners.
* **Studio UI (SC-07-1):** the UI holds 60 fps on a mid-range laptop with a 1 M-pixel stage previewed via a decimated stream; local gesture echo within one display frame; pad press → launch request sent ≤ 2 ms.

## 16. Visual design language (hard requirement)

The Studio must look and feel like a premium instrument. These are **acceptance criteria, not polish**: a UI milestone is not done until it meets them.

* **Dark only by default.** A near-black base (`#07080B`–`#0E1016`) with layered **black-glass panels**: translucent dark surfaces with backdrop blur, a subtle 1px inner highlight on top edges, a faint outer shadow, and noise/grain to avoid banding.
* **Depth.** At least three elevation levels (canvas → panel → floating/popover), expressed through blur strength, shadow, border luminance and slight parallax/perspective on hover. Controls (pads, clip slots, knobs, faders, buttons) read as **physical 3D objects**: bevelled glass, specular top highlight, inset wells for faders and knob tracks, and press states that sink.
* **Glowing accent colour chips.** Colour carries meaning: track colours, clip colours, port types, state. It is rendered as luminous chips with soft outer glow (bloom) whose intensity tracks live state. Playing clips pulse with the actual output colour/brightness; armed/queued states have distinct animated glows. Glow is driven by real engine data wherever possible (meters, clip output colour, port activity).
* **Light as content.** Previews (stage 3D, node thumbnails, clip thumbnails) use HDR-ish rendering with bloom, so LEDs look like light, not flat dots.
* **Typography & density.** A compact, legible sans for UI plus a monospace for values. High information density in Build/Arrange modes; large touch targets in Show mode.
* **Motion.** 120–200 ms eased transitions; no motion on the real-time critical path; respects reduced-motion.
* **Performance.** All effects are GPU-composited (CSS backdrop-filter / WebGPU) and must hold 60 fps UI on a mid-range laptop. A "low-FX" fallback keeps the same look with cheaper glass.
* **Design tokens** (colour, elevation, glow, radius, blur, motion) are defined once in `apps/studio/src/design/tokens.ts` and documented in a living design-system page. No ad-hoc colours.
* **Accessibility:** WCAG AA contrast for text on glass; state is never communicated by colour/glow alone (also shape/icon/label).

*Clarification (SC-07-5, does not relax the above):* glass over the 3D viewport may use a pre-blurred viewport copy instead of CSS `backdrop-filter` (same look, avoids compositor readbacks), and "low-FX" may be entered automatically when UI frame time exceeds its budget.

## 17. Subsystem spec index

| File | Subsystem |
|---|---|
| `01-engine-runtime-api.md` | Threads, scheduling, Document/Commands/undo, CompiledShow, compile/swap and state carry-over, channel inventory, `SourceTag`/`ClientKind`, control protocol, REST/WS/MCP API, permissions, persistence of runtime state, watchdog/recovery |
| `02-node-graph.md` | Type system, graph compiler, evaluation, node SDK, `GraphOwner`/`GraphInstanceId`, `ModSink`/`ModBlock`, blend kernels, WGSL/ISF/WASM nodes, built-in node catalogue, subgraphs, presets |
| `03-stage-mapping.md` | Props/models, `CompiledStage` (PixelTable, canvases, buffer styles, PatchTable, ChannelTable), selections, fixtures, controllers/ports, surfaces/warping, importers (xLights/WLED/CSV/scan) |
| `04-output-protocols.md` | Output document types (`lux-stage::output_doc` field specs), byte-level protocol encoders, output scheduler and `OutputRtPackage`, sync, discovery, device health, IC database, colour pipeline, power limiting, scan/test patterns, serial/USB, video outs |
| `05-mixer-performance.md` | Tracks/groups/buses/sends, blend and layer order, crossfader/decks, Session view, launch/quantize/follow actions, cue lists, modulation and mod routes, strobe limiter, mapping (MIDI/OSC/HID), audio analysis, transport input semantics (tap, nudge, Link, MIDI clock) |
| `06-arrangement-persistence.md` | Transport (single owner), timeline, automation, recording, tempo map, timecode (generation via Output jobs), FSEQ/xsq, project file format (authoritative layout and tags), migrations, autosave |
| `07-studio-ux.md` | Studio UI: layout, views, node editor, previews, prop editor, performance layouts, mapping UX, show mode, remote UI |
| `08-ai.md` | MCP/agent API, text→patch/shader, music intelligence, co-pilot, camera mapping (scan mode), generative video, AI governor, safety and evaluation |
| `09-decks-displays-patching.md` | **Normative amendment** (wins over 02/03/04/05/07 where they conflict): expandable decks (N decks × N channels × N effect layers, crossfade groups, stack clips), multi-window/multi-display layouts and hot-plug, patching without channel maths (derived addresses, `AddressMap`, lookup both ways, wiring pictures, controller config sync), removal of the strobe limiter, and wire-anything camera discovery + visual verify (2D webcam moved to M3) |

## 18. Spine changes (status)

The spine itself proposes no changes. Verdicts on the subsystem specs' proposals (`ERRATA-review-1`):

* **Folded into spine** (all ACCEPTED items): 01 SC-1 … SC-11; 02 §23.1–§23.8 (insert IDs, nested paths, f16-or-better, Int/Bool and element-typed fields, one-frame GPU→CPU, zero-alloc scope, `lux-render::blend`, premultiplied alpha); SC-03-1, -2, -3, -4 (M6), -5 (amended: physical port number), -7; SC-04-1 … SC-04-7; SC-05-1 … SC-05-10 (SC-05-6 within the unified `GraphOwner`); SC-06-1 (with the mandatory merge of 05's fields), SC-06-2 … SC-06-10 (SC-06-7: node accepted, `TimelineAlt` replaced by `GraphOwner::Clip{voice}`); SC-07-1 … SC-07-6; SC-08-1 … SC-08-5 (SC-08-5: pattern generated on Render).
* **Rejected and rewritten:** **SC-03-6** (crate edges `lux-output → lux-stage` with a data-only `ProtocolConfig` in the stage) created a cycle because the stage embedded 04 types from `lux-output`/`lux-color`. Replacement: the data-only output document types live in `lux-stage::output_doc` (or an equivalent `lux-output-doc` crate depending only on `lux-core` and `lux-ic`), the type is named `ProtocolSettings`, and `lux-output`/`lux-color` depend on `lux-stage` (§13).

## Changelog

* **v0.2.1 (2026-12-07)** — Added `09-decks-displays-patching.md` (normative amendment). The §5.4 step 6 strobe limiter is removed by 09 Part D.
* **v0.2 (2026-12-07)** — Reconciled with `ERRATA-review-1.md`.
  * §2: principle clarifications (nothing-UI-only scope, one-frame-late rule, Graveyard drops, Supervisor watchdog, f16-or-better, premultiplied, world coordinates, `safety.config` never for agents).
  * §3: JSON-RPC 2.0/`luxgraph.v1` framing, MCP at `/mcp` + stdio bridge, ports 7700/tcp and 7701/udp, independent window clients, `ClientKind`/`SourceTag` owned by 01, no network API in M0.
  * §4: added imbl, Studio internals, control protocol, hashing (sha256 persisted), AI weight policy; cpal output and Link thread.
  * §5.1: full thread inventory (Supervisor, Compiler, Render pool, Serial writers, Audio-out, Audio analysis, Link, Preview, Graveyard with grace pool, AI sub-pool), T1/T2, single-producer channels (`tc_io`/`tc_ltc`, `link_cmd_rt`/`link_cmd_ctl`), M0 thread set.
  * §5.2: Commands vs LiveOps; Render as single ControlState writer; `RtState.slots` as the only live-parameter store; arrangement layer in `SlotState`; value-resolution order.
  * §5.3: Compiler thread; `CompiledStage`; emitter-then-wire order and Topology/Geometry versions; dirty details; `ShowSwap` as the only state-install protocol; `StateKey` with signature; Graveyard grace pool; swap-time CPU state remap on Render; `OutputRtPackage` activation by epoch; output plan compiled from `PatchTable`/`ChannelTable`.
  * §5.4: tick order 0, 1a/1b/1c, 2–8; presentation time; strobe limiter and scan override in step 6; colour pass in Render; FrameOut epoch = epoch of encoded bytes (GPU readback).
  * §6: f16-or-better, premultiplied, W contract, Int/Bool, element-typed Field/PixelSignal, M6 attribute plane, blend kernels, layer order, default Add, opacity ≠ intensity.
  * §7: insert IDs, nested graph paths, mixer/perf/modulation/cue/scene paths, `/master/intensity` (no volume, no `/master/brightness`), OutputId definition, `/outputs/{controllerId}/ports/{portIndex}/…`, `/stage/…`.
  * §8–§11: controller/port vs embedded 04 output settings (`ProtocolSettings`), master and limiter ownership split, single transport owner and `TransportSource`, new colour pipeline order in Render, Output-only sending, scan mode, co-pilot.
  * §12: layout aligned with 06 §16.1 (cues.json, routes.json, mappings/profiles/, optional `.user/`), 06 tags everywhere, sha256, project-level migrations.
  * §13: crate list (lux-seq, lux-stage-import, `lux-stage::output_doc`, tools/lux-recv) and acyclic dependency direction replacing SC-03-6.
  * §14: milestone moves (WS API and Commands/undo/save to M1; basic Show mode and LGX v0 to M2; FSEQ reader to M3; scan codes M5; attribute plane M6) and the unified M0 scope with exit criteria (§14.1).
  * §15: SC-11 latency wording with GPU readback latency; zero-alloc scope per backend; Studio UI targets.
  * §16: unchanged; SC-07-5 clarification appended.
  * §18: spine-change status (all accepted items folded in; SC-03-6 rejected and rewritten).

Reconciled with ERRATA-review-1 (E-items: E1, E2, E3, E4, E5, E6, E7, E8, E9, E10, E11, E12, E13, E14, E15, E16, E17, E18, E19, E20, E21, E22).
