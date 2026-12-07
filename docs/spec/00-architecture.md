# LuxGraph — Architecture Spine

> **Status:** v0.1 draft. **Codename:** LuxGraph (placeholder until a name is chosen).
> This document is the *spine*: the decisions every subsystem spec (`01-…` to `08-…`) must agree with.
> If a subsystem spec needs to break a decision here, it must say so explicitly under **"Spine changes proposed"**. It must not silently diverge.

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

1. **The engine is headless and authoritative.** All state lives in `lux-engine`. The UI is a client. Remote UIs (tablet, second laptop), MIDI surfaces, OSC and AI agents use the *same* command API. Nothing is UI-only.
2. **The real-time path never waits.** Render and output threads never block on locks, I/O, the UI, disk, network requests to clients, or AI. They do not allocate in steady state. Edits are compiled off-thread and swapped in atomically.
3. **The show must go on.** If a node errors, it outputs black/last-good for that node only. If a frame is late, the output keeps the last good frame. A watchdog, panic/blackout, autosave and crash recovery are core features, not polish.
4. **Pixels live in physical space.** Every output pixel has a 3D position and a topological index. Effects can be defined in 2D canvas space, 3D space, or prop-topology space. Everything resolves to the same pixel buffer.
5. **Linear light, float internally.** Mixing happens in linear-light float (f16/f32). Gamma, white extraction, calibration, dithering and bit depth are per-output concerns at the very end.
6. **Protocols and ICs are data plus encoders, not special cases.** Adding a protocol is one encoder module. Adding an LED chip is one database entry.
7. **Everything is an addressable parameter.** Any parameter on any node, clip, track, bus or output can be automated, modulated, MIDI/OSC-mapped and set via API, using one parameter-addressing scheme (§7).
8. **AI is first-class but never in the real-time path.** AI features produce documents (graphs, clips, mappings, arrangements) through the command API. They are always previewable and undoable.
9. **Open formats.** The project file is versioned, diffable JSON plus assets, with forward migrations. Importers for xLights, WLED, ISF and FSEQ; exporters for FSEQ/FPP.
10. **Runs on anything.** Desktop (macOS/Windows/Linux) with a GPU, *and* a CPU-only fallback that runs on a Raspberry Pi 5 / Linux SBC for permanent installs.

## 3. Process & deployment model

```
┌──────────────────────┐   WebSocket (JSON cmds + binary streams)  ┌────────────────────────────┐
│  lux-studio (UI)     │ ◄────────────────────────────────────────► │  lux-engine (headless)     │
│  Tauri 2 + React/TS  │                                            │  Rust                      │
└──────────────────────┘     ┌─────────────────────────┐            │                            │
┌──────────────────────┐     │ MCP server (AI agents)  │◄──────────►│  control · render · output │
│  Remote UI (browser) │◄───►│ OSC / MIDI / HTTP REST  │            │  audio · io · persistence  │
└──────────────────────┘     └─────────────────────────┘            └──────────────┬─────────────┘
                                                                                   │ Art-Net / sACN / DDP / KiNET /
                                                                                   │ TPM2 / OPC / WLED UDP / serial /
                                                                                   ▼ NDI / Spout / Syphon / displays
                                                                         controllers · WLED · projectors
```

* **Desktop:** Studio launches a bundled engine as a sidecar process and connects via `ws://127.0.0.1`. If the UI crashes, the show keeps running. Reopening the UI reattaches.
* **Install / headless:** `lux-engine --project show.lux --serve 0.0.0.0:7700` on an SBC or server; edit it from any browser running the Studio web build.
* **Engine ↔ UI protocol** is versioned and generated from Rust types into TypeScript (`specta`/`ts-rs`), so both sides compile against one schema.

## 4. Technology choices

| Concern | Choice | Why |
|---|---|---|
| Engine language | **Rust** (stable, 2024 edition) | Deterministic performance, no GC pauses, safe concurrency, good cross-platform support |
| GPU | **wgpu** (Vulkan/Metal/DX12/GL) + **WGSL** shaders | One backend everywhere; naga can transpile GLSL for ISF/Shadertoy imports |
| CPU fallback | Same node graph, CPU implementations (SIMD via `wide`, parallel via `rayon` on a dedicated pool) | SBC installs; GPU-less CI |
| User code nodes | **WGSL** for GPU nodes; **WASM** (wasmtime, sandboxed, fuel-limited) for CPU nodes | Safe, hot-loadable, language-agnostic |
| UI | **Tauri 2** + **React** + **TypeScript**, node editor on **React Flow** (xyflow), 3D preview in **three.js** (WebGPU renderer where available) | Mature node-editor ecosystem; same build runs as a remote web UI |
| UI state | Zustand store mirrored from engine state patches | Engine is the source of truth |
| Async I/O | tokio (control/API/discovery only; *never* on render/output threads) | |
| Real-time threads | Dedicated OS threads with elevated priority, lock-free channels (`rtrb`, `crossbeam`), `arc-swap` for snapshot publication, `triple_buffer` for frames | |
| Audio | `cpal` for input; FFT via `realfft`; onset/beat tracking built in | |
| MIDI / OSC | `midir`, `rosc` | |
| Tempo sync | Ableton Link (`rusty_link` bindings) | |
| Video I/O | NDI (SDK, runtime-loaded), Syphon (macOS), Spout (Windows), native fullscreen windows via `winit` | |
| Serialization | `serde` + JSON; `schemars` JSON Schema published for the file format and API | |
| AI runtime | ONNX Runtime (`ort`) for local models; pluggable LLM providers via the agent API; MCP server built in | |
| Testing | `cargo test`, `proptest`, `insta` snapshots, golden-packet tests per protocol, headless render golden images, Playwright for UI | |

## 5. Engine internals

### 5.1 Threads

| Thread | Priority | Responsibility | May block? |
|---|---|---|---|
| **Control** | normal | Owns the mutable `Document`. Applies `Command`s, maintains undo/redo, validates, **compiles** the document into an immutable `CompiledShow`, publishes it via `ArcSwap`. Emits state patches to clients. | yes |
| **Render** | high | Every tick: reads the latest `CompiledShow` + `ControlState`, advances the clock, evaluates modulators, evaluates track graphs, mixes, runs the output colour pipeline, and writes a `FrameOut` into a triple buffer. | **no** |
| **Output** | highest | Paces packet transmission per output device at its own rate, packs `FrameOut` into protocol packets with preallocated buffers, sends sync packets, and tracks per-device health. | **no** (non-blocking sockets) |
| **Audio** | high | Captures audio, runs FFT/onset/beat/BPM analysis, and publishes `AudioFeatures` lock-free. | no |
| **IO** | normal | MIDI, OSC, HID, Art-Net/sACN *input*, timecode in. Converts to `ControlEvent`s pushed into an SPSC ring to Render (for low latency) and Control (for state). | yes |
| **API** | normal (tokio) | WebSocket/HTTP/MCP servers; translates requests into `Command`s; streams previews. | yes |
| **Workers** | low | Asset decoding (video/image), shader compilation, AI jobs, analysis, autosave. | yes |

### 5.2 Two kinds of state

* **Document** (persistent, undoable): stage, graphs, clips, mixer layout, mappings, arrangement. It is changed only by `Command`s on the Control thread.
* **ControlState** (ephemeral, real-time): fader positions being moved, playing clips, transport position, modulator phases, MIDI values. It lives in a lock-free structure written by Control/IO and read by Render. Parameter *values* that a performer moves live are ControlState; their *defaults* and automation live in the Document. Moving a fader does **not** create undo entries unless the change is "committed" (e.g. on mouse-up in edit mode, or "Capture" in show mode).

### 5.3 Compilation

`Document → CompiledShow` runs on the Control thread (heavy parts on Workers). It is incremental per dirty subsystem and produces:

* **PixelTable:** a flat, contiguous list of every output pixel: `{ prop_id, prop_index, pos: [f32;3], uv_canvas: [f32;2] per canvas, channel_layout }`. The pixel table defines the index space of the global pixel buffer.
* **Graph programs:** each node graph is compiled into a topologically ordered schedule of GPU passes and CPU steps, with resources preallocated.
* **Mixer program:** the ordered track → group → bus → master evaluation with send matrices.
* **Output plan:** for each device and port, a list of `(pixel_range | channel_range) → packet byte ranges` with colour-pipeline parameters.

Swapping in a new `CompiledShow` is atomic between frames. Resources whose identity did not change (textures, node state such as feedback buffers or particle systems) carry over by stable ID, so live edits do not reset running effects.

### 5.4 Frame lifecycle (one render tick)

1. `t = clock.now()`; resolve transport (beats, bars, timecode) and Link phase.
2. Drain `ControlEvent`s; update ControlState.
3. Evaluate the **modulation graph** at control rate (once per frame): LFOs, envelopes, audio features, MIDI/OSC, macros, automation lanes → resolved parameter values.
4. For each active clip on each track: evaluate its content graph → a track `Frame`.
5. Track inserts (effect graphs: Frame → Frame), track fader/mute/solo, sends.
6. Groups, return buses, master, crossfader.
7. **Output colour pipeline** per output (calibration, gamut, white extraction, transfer function, brightness, power limit, dithering, bit depth).
8. Publish `FrameOut` + preview taps.

The default render rate is **60 Hz**, configurable from 20 to 240 Hz. The output thread may send at a different rate per device (e.g. 40 Hz to a WLED, 44 Hz DMX-limited to a DMX universe).

## 6. Core signal model

Graphs are typed. The core port types are:

| Type | Rate | Description |
|---|---|---|
| `Frame` | render | **The unit of mixing.** A pixel buffer (`N × RGBW` linear f16, where N = PixelTable size, with an optional per-pixel alpha) **plus** zero or more named `Surface` textures (for projector/video outputs). Masks restrict a Frame to a prop selection. |
| `Texture` | render | A 2D GPU image (any size, RGBA f16). Mapped into a `Frame` through a **Canvas projection** (planar/cylindrical/spherical/per-prop UV). |
| `Field` | render | A spatial function `f(pos3, t) → color`, evaluated directly at pixel positions. It is resolution-independent and suits 3D props. Compiled into WGSL/CPU kernels. |
| `PixelSignal` | render | Values indexed by prop topology (index along a strand, ring, row/column), for xLights-style chases and per-prop effects. |
| `Scalar` / `Vec2-4` / `Color` | control | Control-rate values; any parameter input can accept them (modulation). |
| `Trigger` | event | Edge events (beat, MIDI note, cue go, clip launch). |
| `AudioFeatures` | control | Bands, RMS, onset, beat phase, BPM, plus optional stems. |
| `Selection` | compile | A set of props/pixels (by tag, group, spatial region or query). |
| `Geometry` | compile | Prop/stage geometry exposed to nodes (bounds, normals, topology). |

Conversion nodes (`Texture → Frame` via projection, `Field → Frame`, `PixelSignal → Frame`, `Frame → Texture` for preview/feedback) are explicit but auto-inserted when the user connects compatible ports, ComfyUI-style.

## 7. Parameter addressing

Every parameter has a stable path:

```
/tracks/{trackId}/clips/{clipId}/graph/nodes/{nodeId}/params/{param}
/tracks/{trackId}/mixer/{volume|opacity|blend|send/{busId}}
/buses/{busId}/inserts/{i}/params/{param}
/master/{param}  /transport/{bpm|play}  /outputs/{outputId}/{brightness|...}
/macros/{macroId}
```

IDs are ULIDs (stable across renames). Parameters carry metadata: type, range, unit, default, curve, and whether they are modulatable. Modulation (Bitwig/Ableton style) attaches a modulator to any parameter path with depth, polarity and curve. MIDI/OSC/API mappings bind to the same paths. OSC addresses mirror the path tree automatically.

## 8. Stage model (summary; see `03-stage-mapping.md`)

* **Prop:** a physical object made of pixels: a model type (line, arc, circle, matrix, tree, star, polyline, custom grid, 3D point cloud, imported), transform, pixel positions, node order, strings/segments, tags, and a default render buffer style.
* **Fixture:** a DMX fixture (GDTF / Open Fixture Library), including pixel bars and moving heads. Pan/tilt/gobos arrive in a later milestone; pixel-bearing fixtures must work early.
* **Surface:** a projector or video output region (a display window, NDI/Spout/Syphon sender, LED-processor HDMI) with mesh warp, masks and edge blend.
* **Controller:** a network/serial device with protocol, address, ports, universes. **Port:** IC type, colour order, start channel, null pixels, reverse, grouping, brightness/gamma overrides, max current.
* **Canvas:** a named 2D projection space covering a selection of props (front view, top view, a matrix's native grid, a custom UV). Texture effects render into canvases.

## 9. Mixer & performance (summary; see `05-mixer-performance.md`)

* **Track:** produces a Frame. Has a clip launcher column (Session) and a timeline lane (Arrangement), insert effects, an opacity fader, a blend mode, mute/solo/arm, sends, a scope/mask (Selection), and a crossfader assignment (A/B/thru).
* **Group track**, **Return/FX bus** (receives sends, has inserts), **Master** (inserts, global brightness, blackout, output-safe limiter).
* **Session view:** tracks × scenes grid; clips with launch quantization (none, 1/16 … 8 bars), launch mode (trigger/gate/toggle/repeat), follow actions, and fade-in/out transitions. Scenes launch rows.
* **Arrangement view:** per-track clip timeline plus automation lanes; tempo map; markers; timecode chase. As in Ableton, a track plays either its Session clip or its Arrangement until "Back to Arrangement". The Session performance can be recorded into the Arrangement.
* **Performance layouts:** Jinx/Glediator-style **Deck A / Deck B + crossfader + FX** is a *layout preset* over the same mixer (two tracks, crossfader assigned, curated FX rack), not a separate engine.

## 10. Output (summary; see `04-output-protocols.md`)

* Encoders: Art-Net 4 (ArtDmx, ArtSync, ArtPoll/Reply), sACN E1.31 (incl. universe sync, priority, unicast/multicast, discovery), DDP, KiNET v1/v2, TPM2.net, OPC, WLED realtime UDP (DRGB/DNRGB/WARLS/DRGBW), serial TPM2/Adalight, ENTTEC DMX USB Pro / Open DMX, NDI/Spout/Syphon/display for surfaces.
* Discovery: ArtPoll, sACN discovery (universe 64214), DDP discovery, mDNS (`_wled._tcp`, `_ddp._udp`), FPP multisync, and vendor HTTP APIs for config push (Falcon, Kulp/FPP, Advatek, WLED) in a later milestone.
* **IC database** (`lux-ic`): chip name, channel count/order, bit depth (8/16), white semantics, current per channel, voltage, protocol hints. Used by the colour pipeline, power estimation, config push and (later) our own firmware.
* **Colour pipeline per output:** calibration matrix (measured primaries) → white balance → RGB→RGBW/RGBWW extraction → transfer curve (gamma/LUT) → brightness → **power limiting** (per-PSU current model) → temporal dithering → quantize to 8/16-bit.

## 11. AI (summary; see `08-ai.md`)

1. **Agent API / built-in MCP server:** the complete command and query API is exposed as MCP tools. An LLM can build graphs, map props, program clips and run the show, using the same commands as the UI, with undo.
2. **Text → patch / shader:** generate node graphs and WGSL shader nodes, validated by the compiler and previewed before commit.
3. **Music intelligence:** offline track analysis (beats/downbeats/sections/energy/stems) → auto-arranged first draft; a live "co-pilot" that suggests or auto-launches clips by energy (Jinx auto-change, made smarter).
4. **Camera auto-mapping:** a phone or webcam captures binary-coded pixel flashes → 3D pixel positions for arbitrary props.
5. **Generative video input:** real-time diffusion (e.g. ComfyUI / StreamDiffusion) as a texture source over NDI/Spout/WebSocket.

## 12. Project file

`show.lux` is a directory (or a zip of one):

```
show.lux/
  project.json        # version, metadata, settings
  stage/              # props, fixtures, surfaces, controllers, canvases
  content/graphs/     # one JSON per reusable graph / effect preset
  performance/        # tracks, clips, scenes, arrangement, automation
  mappings/           # midi/osc/modulation/macros
  assets/             # media, shaders, wasm, audio (content-addressed)
  .autosave/          # rolling snapshots
```

Every file has `"schema": "luxgraph/<kind>@<semver>"`. Migrations are pure functions `vN → vN+1` with tests.

## 13. Repository layout

```
luxgraph/
  Cargo.toml                  # workspace
  crates/
    lux-core/      # ids, math, time, color types, errors, param metadata
    lux-model/     # Document, Commands, undo/redo, serialization, migrations
    lux-stage/     # props/models/fixtures/surfaces/controllers, PixelTable compile, importers
    lux-graph/     # graph types, type system, compiler, scheduler, node registry & SDK
    lux-render/    # wgpu backend, CPU backend, built-in nodes, shader/ISF/WASM nodes
    lux-mixer/     # tracks, groups, buses, sends, blend modes, crossfader
    lux-show/      # clock, transport, session, arrangement, automation, Link, timecode
    lux-color/     # output colour pipeline, white extraction, dithering, power limiting
    lux-output/    # protocol encoders, output scheduler, discovery, device health
    lux-ic/        # LED IC database
    lux-io/        # MIDI, OSC, audio capture & analysis, DMX/Art-Net input
    lux-api/       # control protocol, WebSocket/HTTP server, MCP server, TS schema export
    lux-ai/        # analysis models, auto-mapping, generators (feature-gated)
    lux-engine/    # binary: wires everything, CLI, headless mode
  apps/studio/                # Tauri 2 + React + TS
  firmware/                   # (later) open receiver firmware for ESP32/RP2040
  docs/spec/                  # this spec
  tools/                      # packet sniffer/virtual receiver, golden-file generators
```

Crate dependency direction: `core ← ic ← color ← output`; `core ← model ← stage ← graph ← render ← mixer ← show ← engine`; `api` depends on `model` and its command types only. The real-time crates (`render`, `mixer`, `color`, `output`) never depend on `api`, `ai` or tokio.

## 14. Milestones

| M | Name | Exit criteria |
|---|---|---|
| **M0** | **First light** | Workspace builds in CI. Art-Net, sACN and DDP encoders pass golden-packet tests. Line and matrix props compile to a PixelTable. CPU render of ≥5 generator nodes. Basic two-track mixer. Paced output scheduler. Headless engine streams a pattern to real hardware and to a bundled **virtual receiver** that decodes packets and renders them in a terminal/PNG. |
| M1 | Studio | Tauri app with node editor, 2D/3D stage preview, prop editor, live engine connection, undo/redo, project save/load. wgpu backend. |
| M2 | Live | Session grid, clips/scenes, quantized launch, buses/sends/groups, crossfader + deck layout, modulators, MIDI/OSC learn, audio analysis, Ableton Link, **MCP server**. |
| M3 | Stage | xLights/WLED import, controller discovery, full colour pipeline, power limiting, all remaining protocols, surfaces with warping/blending, NDI/Spout/Syphon. |
| M4 | Arrangement | Timeline, automation lanes, record session → arrangement, tempo map, LTC/MTC, FSEQ import/export, xLights `.xsq` import (baked), show mode. |
| M5 | AI | Text → patch/shader, music analysis + auto-arrangement, live co-pilot, camera auto-mapping, generative video nodes. |
| M6 | Scale | Own receiver firmware, multi-engine clustering, DMX fixtures/GDTF with movers, vendor config push. |

## 15. Performance targets

* 1,000,000 pixels at 60 Hz on a desktop GPU. 100,000 pixels at 40 Hz CPU-only on a Raspberry Pi 5.
* Input-to-photon (MIDI → packet on wire) < 1 frame + 2 ms.
* Output packet pacing jitter < 1 ms at p99.
* Graph edit → visible within 2 frames; no dropped frames during an edit.
* Zero heap allocations per frame in render/output steady state (enforced by a test allocator in CI).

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

## 17. Subsystem spec index

| File | Subsystem |
|---|---|
| `01-engine-runtime-api.md` | Threads, scheduling, Document/Commands/undo, CompiledShow, control protocol, REST/WS/MCP API, persistence of runtime state, watchdog/recovery |
| `02-node-graph.md` | Type system, graph compiler, evaluation, node SDK, WGSL/ISF/WASM nodes, built-in node catalogue, subgraphs, presets |
| `03-stage-mapping.md` | Props/models, PixelTable, canvases & projections, buffer styles, fixtures, surfaces/warping, importers (xLights/WLED/CSV/scan) |
| `04-output-protocols.md` | Byte-level protocol encoders, output scheduler, sync, discovery, device health, IC database, colour pipeline, power limiting, serial/USB, video outs |
| `05-mixer-performance.md` | Tracks/groups/buses/sends, blend modes, crossfader/decks, Session view, launch/quantize/follow actions, modulation, mapping (MIDI/OSC/HID), audio analysis, Link |
| `06-arrangement-persistence.md` | Timeline, automation, recording, tempo map, timecode, FSEQ/xsq, project file format, migrations, autosave |
| `07-studio-ux.md` | Studio UI: layout, views, node editor, previews, prop editor, performance layouts, mapping UX, show mode, remote UI |
| `08-ai.md` | MCP/agent API, text→patch/shader, music intelligence, co-pilot, camera mapping, generative video, safety and evaluation |
