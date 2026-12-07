# 09 — Expandable decks, multi-display windows, patching without channel maths, uncapped strobe, camera discovery and verification

> **Status:** v0.1 draft, normative amendment. Where this file conflicts with 02, 03, 04, 05 or 07, **this file wins**, as `ERRATA-review-1.md` does. Each amended section is named in the part that changes it. **Depends on:** `00-architecture.md`, `01-engine-runtime-api.md`, `ERRATA-review-1.md`.
>
> **Origin:** product direction from the owner after reviewing the design prototype ("Decks", "Displays", "Patch" and "Scan" boards):
> * take the deck depth of Jinx! (two effects per channel, two channels per deck, a master section) without inheriting its fixed counts;
> * run one window per display (deck A, master, deck B);
> * make LED-to-DMX mapping obvious, because channel maths was the main pain in Jinx!;
> * do not cap strobe;
> * let people wire however they like, then map and verify the result with a webcam.

## Contents

0. Decisions
1. Part A — Decks without fixed limits (amends 05 §7, 02 §clip content)
2. Part B — Multi-window, multi-display (amends 07 §2.1, §8)
3. Part C — Patching without channel maths (amends 03 §12, 04 §3 and §13, 07 §11)
4. Part D — Strobe is not capped (amends 00 §5.4, 01 §15.2, 02 F17/Q14, 05 §1.1, §16, §19)
5. Part E — Wire anything, map and verify with a camera (amends 08 §13, 03 §12 and §14.5, 00 §16 milestones)
6. Milestones
7. New diagnostics, API and permissions
8. Tests
9. Open questions

---

## 0. Decisions

| # | Decision | Why |
|---|---|---|
| D1 | **Every container is a stack of N items.** A channel is a stack of N effect layers. A deck is a stack of N channels. The master mixes N decks. Nothing in the document or the engine has a fixed count. | Borrow Jinx's depth without its limits. |
| D2 | **Exactly two items show a pair fader.** It drives the two item levels through the shared `XfadeCurve` maths. Three or more items show a level per item. The data model is the same in both cases, and switching between them never makes the output jump (§A.3). | Keeps Jinx's A↔B feel where it fits and scales past it. |
| D3 | "Jinx! style" is a **preset** (2 decks × 2 channels × 2 effects), not a structure. | Users are not limited. |
| D4 | **Each Studio window is a role on a display.** Layouts are saved per monitor set. A lost display moves its windows to tabs elsewhere and restores them when it returns. The engine and the output are never affected. | Two- and three-screen rigs. |
| D5 | **Addresses are derived, never typed** (unless the user pins one). Every pixel resolves to its address and every address to its pixel, both ways, everywhere in the UI. | Removes the Jinx! mapping pain. |
| D6 | **Controller config is read, compared and, optionally, written.** A mismatch between what LuxGraph sends and what the controller expects is a visible, one-click-fixable state. | The other half of "it doesn't light up". |
| D7 | **No photosensitivity limiter, no strobe safe mode, no rate cap.** An optional `fx.flash_limit` insert stays in the library, off unless the user adds it. Hardware protection is unchanged: power limiting, `SafetyCaps` and the identify ceilings stay. | Owner decision: "This is not for photosensitivity, cap nothing." |
| D8 | **The camera discovers the wiring.** Users patch only "this port has up to N pixels". A webcam scan finds pixel count, null pixels, gaps, props (shape and size), matrix wiring, colour order and positions, then proposes the whole patch. A short **verify** pass checks any patch against what the camera sees and names the fault. | People wire however they want; correctness is checked visually, not by reading channel tables. |

---

## 1. Part A — Decks without fixed limits

Amends 05 §7.2–§7.3 and replaces `DeckPresetOptions`. 05 §7.1 (crossfader curves) is reused unchanged.

### A.1 Model mapped onto existing concepts

No deck-specific engine concept is added. This keeps 05's rule: "Nothing in the engine is deck-specific".

| UI word | Document object | Notes |
|---|---|---|
| Master | 05 master + the **main crossfade group** (§A.2) | Main mix, master FX rack, scenes, master level, master gamma insert |
| Deck | 05 **group track** (bus) with `xfade` assignment A, B or Thru in the main group | Any number of decks. A and B are sides, not slots: decks C and D can sit on side A or B. |
| Channel | 05 **content track** inside the deck group | Any number per deck |
| Effect layer | a **layer of a stack clip** on the channel track (§A.4) | Any number per channel |

### A.2 Crossfade groups (generalises 05 §7.1)

```rust
pub struct XfadeGroup {
    pub id: XfadeGroupId,
    pub scope: XfadeScope,               // Master | Bus(BusId) | Clip(ClipId)
    pub settings: CrossfaderSettings,    // 05 §7.1 unchanged: curve, sharpness, reverse, apply
    // position is a live param: /master/crossfader (Master), /buses/{id}/xfade (Bus), /clips/{id}/stack/xfade (Clip)
}
pub enum XfadeSide { A, B, Thru }
```

* The master crossfader is the `Master` group. Its param path `/master/crossfader` is unchanged.
* A **deck's channel fader** is a `Bus(deck)` group. Its members are the deck's child tracks with a side each, so channel 1 is on A and channel 2 on B.
* An **effect pair fader** is a `Clip` group over the two layers of a stack clip (§A.4).
* Gains use 05 §7.1's table. A member's effective gain is its own level × the group gain for its side. Thru members get gain 1.
* The group gain is applied in the compiled `MixerProgram` exactly where 05 already applies crossfader gains. For `Clip` groups it is a stack-node param (§A.4). So there is one implementation of the curve maths (`lux-mixer::xfade::gains(x, settings) -> (gA, gB)`), shared by all three scopes.

### A.3 Pair fader ↔ per-item levels (no jumps)

A container's mode follows its item count. It is not a separate setting.

| Items | UI | Authority |
|---|---|---|
| 1 | level only | the item's level |
| 2 | **pair fader** (+ blend mode) | the group position `x`. The two members' effective gains are `level_i × g_side(x)`. |
| ≥ 3 | a level per item (+ the container's blend mode, applied as a layer stack bottom-up) | each item's level |

Transitions are commands in one undo batch, so the output does not change:

* **2 → 3 (add an item):** set each existing member's `level := level × g_side(x)` (materialising the current gains), detach the group (members become Thru), and add the new item at level 1.0 on top.
* **3 → 2 (remove an item):** read the remaining levels `lA` and `lB`. Set `x := lB / (lA + lB)` for the Linear curve (for other curves, solve `g_B(x)/g_A(x) = lB/lA` by bisection in 20 steps; the shapes are monotonic), and set `level := max(lA, lB)` on both members. Then reattach them as A and B. The result matches to within ±1/255 per channel. This is a test (§7).
* **2 → 1:** the remaining item keeps its effective gain as its level.

Blend semantics for N ≥ 3 follow 05 §5.3. Layer 1 is at the bottom, and each layer above composites with its blend mode and opacity = level. For constant light in the 2-item case, the deck preset uses **Add**, as 05 §7.2 requires.

### A.4 Stack clips (effect layers on one channel)

A channel plays one clip at a time (Ableton semantics, 05 §10). A *stack clip* is how one channel runs two or more effects at once.

```rust
pub enum ClipContent { Graph(GraphRef), Stack(LayerStack), /* existing variants unchanged */ }
pub struct LayerStack {
    pub layers: Vec<Layer>,              // bottom → top, len ≥ 1, no maximum
    pub blend: BlendMode,                // 05 §5.3 set; used for N ≥ 3 and for the pair
    pub pair: Option<XfadeGroupId>,      // Some iff layers.len() == 2 (A.3)
}
pub struct Layer {
    pub id: LayerId,
    pub content: GraphRef,               // effect graph or preset instance
    pub level: f32,                      // [0, 1]; live param /clips/{id}/layers/{layerId}/level
    pub speed: f32,                      // time scale for this layer's clock, live param …/speed, [0, 8], default 1
    pub invert: bool,                    // live param …/invert
    pub bypass: bool,
}
```

* **Compilation (02):** a stack clip expands via 02's `Expand` macro node (02 §Expand) into one graph instance per layer feeding a generated `mix.stack` node. The node's inputs are N fields; its params are per-input level, invert and the blend mode, plus `xfade` when N = 2. Each layer's own clock is the clip clock × `speed`, integrated as a phase on Render: changing speed never jumps the phase. This is the behaviour the prototype demonstrates.
* **State carry-over:** layer instances key their state by `LayerId` (stable across reorder), so adding or removing a layer does not reset the others (01 §7.6 rules apply).
* **Cost:** a stack costs the sum of its layer graphs plus one pointwise pass. The Studio estimates the cost per layer from 02's node cost classes and warns when a deck's estimated render time exceeds its share of the frame budget (`W09-DECK-BUDGET`, §6). There is no hard limit.

### A.5 Deck preset v2 (replaces 05 §7.3 `DeckPresetOptions`)

```rust
pub struct DeckPresetOptions {
    pub decks: u16,                      // default 2 (A, B); 3 → A, B, Thru; 4 → A, B, A, B; any n allowed
    pub channels_per_deck: u16,          // default 2
    pub layers_per_channel: u16,         // default 2
    pub bank_size: u16,                  // clip slots per channel, default 16
    pub with_fx_rack: bool,              // master FX rack, default true
    pub fx: Vec<FxRackEntry>,            // default: strobe, flash, invert, mirror, freeze, hue rotate, trails, blur
    pub master_gamma: bool,              // adds a master `fx.gamma` insert (display-referred tone curve), default true
    pub scenes: u16,                     // deck-state snapshot slots, default 8
    pub mapping_template: Option<ProfileTemplateRef>,
    pub auto_pilot: bool,
}
```

| Named preset | decks × channels × layers |
|---|---|
| Minimal | 2 × 1 × 1 |
| **Jinx! style (default)** | 2 × 2 × 2 |
| Wide | 4 × 2 × 3 |

* Presets expand into ordinary commands (05 §3.7) in one undo batch, and every count can be changed afterwards with `AddDeck`, `AddChannel`, `AddLayer`, `RemoveDeck`, `RemoveChannel`, `RemoveLayer` and `ReorderLayer`. All of them follow §A.3.
* **Master gamma** is a master insert (`fx.gamma`, one `gamma` param in [0.2, 4], default 1.0). It is not 04's per-port `LookCurve`/`EncodeCurve`. Those stay calibration, and this one is performance.
* **Scenes** in the deck layout are 05 scenes/presets that snapshot the deck subtree: stacks, levels, pair positions, blend modes, crossfader position and curve. Recall is a live op (no undo) in show mode and a command in edit mode (05 §9.4 unchanged).
* **Auto-fade** on any crossfade group: `FadeTo { group, target: A | B, time: Seconds(f32) | Beats(f32) }` and `PingPong { group, time }`. Both are 05 auto-pilot fades (§7.4) addressed to a group. A manual touch cancels them (05 §7.4 rule).

### A.6 Deck previews

Each deck window shows its deck's output. That needs a preview tap on a bus.

* **R17 (01 + 05):** the `pixels` tap target gains `{ bus: BusId }` and `{ track: TrackId }`. Each is computed from the mixer arena buffer after that strip's inserts and level, at the same decimation options as the master tap. A tap costs one extra copy per subscribed strip only. Unsubscribed strips cost nothing.

### A.7 Studio (amends 07 §12)

* The Decks layout (`ui.layout = "decks"`) renders decks as columns. Side A decks sit left of the master column and side B decks to the right. Thru decks sit under the master. Each deck shows its preview, its channels in order, and its deck mix block. The deck mix block sits between channels 1 and 2 when there are exactly 2, and after the channels otherwise.
* Each channel shows its layers as cards with: effect picker (‹ › plus a searchable list), speed, invert, a level when N ≥ 3, and remove. Under the cards: "+ Effect", then the pair fader or the stack note. The deck shows "+ Channel".
* The prototype's "Decks" board is the visual reference (Black Glass tokens, 07 §7).

---

## 2. Part B — Multi-window, multi-display

Amends 07 §2.1 (processes and windows) and §8 (layout). The foundation already exists: every window is an independent engine client with its own WebSocket (07 §2.1). A stalled window never stalls another window, the engine or the output.

### B.1 Window roles

```ts
type WindowRole =
  | { kind: 'main' }                       // full Studio (all modes)
  | { kind: 'deck'; deck: BusId }          // one deck: preview + channels + deck mix
  | { kind: 'master' }                     // master preview, main mix, FX rack, scenes, master level
  | { kind: 'stage' }                      // 3D/2D stage preview only (07 §10)
  | { kind: 'session' } | { kind: 'mixer' } | { kind: 'patch' } | { kind: 'output-monitor' }
  | { kind: 'panels'; panels: PanelId[] }; // any detached panel set (07 §8 detached panels)
```

* Each role is a route of the same front end (`/w/deck/{id}`, `/w/master`, …). Its subscriptions are filtered to what it shows (07 §4.3 filtered subscriptions). A deck window subscribes to `/buses/{deck}` and its children plus the R17 tap for that deck.
* Any panel or section can be **popped out**: the ⧉ button on its header, or dragging the panel out of the window. **Bring back** returns it to the window it came from.
* Roles are not exclusive. Two windows may show the same deck, for example the operator's and a monitor.

### B.2 Display layouts

```ts
interface DisplayLayout {
  id: string; name: string;                      // "1 display", "2 displays", "3 displays", user-named
  windows: WindowPlacement[];
}
interface WindowPlacement {
  role: WindowRole;
  monitor: MonitorMatch;                         // which display
  rect?: { x: number; y: number; w: number; h: number }; // in that monitor's logical px; absent = maximised
  fullscreen: boolean;                           // borderless fullscreen on that monitor
  tabsWith?: number;                             // index of another placement to share a window as tabs
}
interface MonitorMatch { name?: string; manufacturer?: string; serial?: string; index: number; size: [number, number]; position: [number, number] }
```

* **Built-in layouts:**
  * **1 display:** `main` in the Decks layout.
  * **2 displays:** decks control on display 1; `master` + `stage` full screen on display 2.
  * **3 displays:** `deck A` | `master` | `deck B`, each full screen, ordered by monitor x position.
* **Matching:** the monitor identity known to the OS (name/manufacturer/serial where the platform exposes them) scores highest, then size, then position, then index. The best-scoring assignment over all placements wins (Hungarian algorithm on ≤ 8 monitors). The same three monitors re-plugged in a different order still land each window correctly.
* **Storage:** layouts live in the user's prefs, keyed by a **monitor-set fingerprint** (sorted identities). Switching between the studio (1 display) and the venue (3 displays) restores each automatically. A show file may carry a *suggested* layout, applied only on request.
* **Identify displays** overlays each display's number for 3 s.

### B.3 Display hot-plug (must never lose a window)

| Event | Behaviour |
|---|---|
| A display disappears | Its windows move, within 1 s, to the best remaining display as **tabs** in the window already there, or as a new window if none. Subscriptions are kept, nothing reconnects, and engine output is untouched. Toast: "Display 3 disconnected. Deck B moved to display 2 and returns when the display is back." |
| The display returns (same identity) during the session | The moved windows return to their saved placements, fullscreen state included. |
| Resolution or scale change | The window keeps its relative rect on that monitor. Canvases resize via ResizeObserver; DPR caps from 07 U19 apply. |
| All external displays lost | Everything becomes tabs in `main`. |

* Detection: the shell's `WindowManager` listens to platform monitor-change notifications where Tauri exposes them, and also polls `available_monitors()` every 2 s, because notification support differs by platform (VERIFY per OS).
* In **show mode** (05 show lock), window moves never prompt, never steal focus from a performance window, and never change a performance window's z-order.

### B.4 Input routing across windows

* MIDI/OSC/HID mappings are engine-side (05 §13) and unaffected by window focus.
* **Global performance keys** (blackout, panic, tap, FX pads, scene recall; 07 §18) work from any LuxGraph window. They are registered once in the shell's app menu accelerators, not per webview. They do not fire when another application is focused, unless the user enables OS-global shortcuts in prefs (off by default).
* Text input and editing shortcuts go to the focused window only.

### B.5 Performance budget

* Target: three full-screen windows (deck, master, deck) at 60 fps on 07's tier-2 laptop, with each preview using a decimated tap (07 §5).
* Hidden or occluded windows (Page Visibility API) drop to 4 fps and keep their subscriptions, so they are current when shown again.
* Each webview has its own GPU context. Heavy canvases follow 07's DPR caps per window.

### B.6 UI windows are not outputs

A projector or LED-processor output is a **Surface** (03 §13, 04 display sinks): an engine-owned window driven by the Output thread. It is never a Studio webview. Display layouts place only Studio windows. The Displays panel shows Surface sinks on their monitors read-only, so the user can see that a display is taken by an output.

### B.7 Web and tablet builds

`platform/web` opens roles with `window.open('/w/…')`. Where the Window Management API is available (`getScreenDetails`, `screenschange`; Chromium), placements and hot-plug follow B.2–B.3. Otherwise windows open where the browser puts them and the user places them; layouts still save sizes.

---

## 3. Part C — Patching without channel maths

Amends 03 §12 (controllers, ports, PatchTable), 04 §3 (`UniverseLayout`) and §13 (discovery), and 07 §11 (Output/Patch mode). It keeps 03's model and its key live-safety rule: a disabled prop keeps its address space as dark nodes.

### C.1 Principles

1. **Derived by default.** Users place props on ports in wire order. Universes and channels are computed. Typing an address is an explicit choice (pin), never a requirement.
2. **Both directions, everywhere.** Any pixel → its address. Any address → its pixel and colour component. Available in the stage view, the patch view, tooltips and the API.
3. **Physical truth in one click.** Identify, walk pixels and colour-order tests are next to every prop and port.
4. **Overlaps cannot happen silently.** Auto never overlaps. Pins that collide are errors with one-click fixes.
5. **What we send must match what the controller expects.** Controller config is read, compared and optionally written (C.6).

### C.2 Address model

```rust
// 03 PortRun::String gains one field (default Auto; serde default keeps old files valid)
pub enum PortRun {
    String { emitter: EmitterId, string: u16, nodes: Option<Range<u32>>, mirror: bool, start: StartAddress },
    Fixture { fixture: FixtureId },
    Gap { nodes: u32 },
}
pub enum StartAddress {
    Auto,                                            // continue after the previous run on this port
    Pin { universe: u16, channel: u16 },             // 1-based; universe-based ports only
}
// 04 UniverseLayout gains one field
pub struct UniverseLayout {
    /* existing: channels_per_universe, split_pixels, rgb_pixels_per_universe, rgbw_pixels_per_universe, always_full_universe */
    pub port_alignment: PortAlignment,               // NewUniverse (default) | Continue
}
pub enum PortAlignment { NewUniverse, Continue }
```

* **Auto resolution** (in 04's `compile_output_plan`, in port order):
  * The first run of a port starts at `PortAddressing`. `Sequential` means: after the highest universe used by earlier ports when `port_alignment = NewUniverse`, or at the next free channel when `Continue`.
  * Later runs continue at the next pixel boundary.
  * With `split_pixels = false`, a pixel that does not fit in the current universe starts the next one.
  * `Pin` moves the cursor to that address, and later `Auto` runs continue from there.
* `PortNative` ports (DDP and port-native controllers) have no universes. The same tables carry byte offsets instead, and the UI shows "port 3 · byte 1,230" in place of universe/channel.

### C.3 `AddressMap` (derived, compiled with the OutputPlan)

```rust
pub struct AddressMap {                 // built by 04 compile_output_plan from PatchTable + PixelTable + layouts
    pub by_pixel: Box<[PixelAddr]>,     // indexed by PixelId; unpatched = PixelAddr::NONE
    pub by_universe: Box<[UniverseSpans]>, // per (controller, universe): sorted, non-overlapping spans after diagnostics
}
pub struct PixelAddr { pub controller: u32, pub port: u16, pub wire_index: u32,
                       pub parts: [AddrPart; 2], pub nparts: u8 }   // 2 parts only when a pixel splits across universes
pub struct AddrPart { pub universe: u16, pub channel: u16, pub len: u8, pub component0: u8 /* index into colour order */ }
pub struct UniverseSpans { pub controller: u32, pub universe: u16, pub spans: Box<[Span]> }
pub struct Span { pub first_channel: u16, pub len: u16, pub emitter: u32, pub first_pixel: u32, pub step: i8 }
```

* Built once per OutputPlan compile; cost is O(pixels). Memory is 24 B per pixel: 24 MB at 1 M pixels. It is built only when a client subscribes or the patch view is open (lazy, then cached per plan version).
* **API (R18, 01 + 04):**
  * `patch.lookup { pixel }` → `PixelAddr` with names.
  * `patch.find { controller?, universe, channel }` (or `{ controller, port, byte }`) → `{ prop, pixel, component: 'R'|'G'|'B'|'W', wire_order }` or `{ unused }`.
  * `patch.summary { controller }` → per-port and per-universe occupancy (feeds 07 §11.4).

### C.4 Studio Patch UX (amends 07 §11)

* **Click-to-address:** in every stage view, clicking a pixel shows a readout bar, for example "Garage matrix · pixel 137 of 512 · column 9, row 5 → Falcon F16 · port 3 · U3 ch 409–411 · wire order G R B". `Alt+A` toggles address labels on all visible pixels at sufficient zoom.
* **Find address:** universe + channel (or port + byte) inputs anywhere in Patch mode. The pixel is highlighted and the component named.
* **Walk pixels:** a slider over the selected prop's wire order. It drives `TestPattern::SingleNode{k}` (07 §11.5) on the hardware and the highlight in the preview, with the readout updating live. This is the "is pixel 1 where I think it is" check.
* **Wiring pictures:** matrix, panel-chain and custom-grid props pick their wiring from pictures, not words. There are 8 pictures (start corner × rows/columns), a serpentine toggle, and a live path overlay drawn through the prop with "1" at the data entry point. Changing the picture re-addresses the prop immediately; the PixelTable bijection is unchanged (03 §6).
* **Colour-order wizard:** lights pixel 1 at pure channel 1, then channel 2, then channel 3 (and 4 for RGBW), and asks "what colour do you see?" with three or four big colour buttons. The answers set the port's `color_order` (03 `Port.color_order`). The wizard writes the order only if the answers form a permutation; otherwise it repeats with an explanation.
* **Prop-first patching:** the prop inspector shows "Output: Falcon F16 › Port 3 › Auto (U3.1 → U6.6)" with a port picker. Dragging a prop onto a port strip remains (07 §11.3).
* **Port strips and universe map** (07 §11.3–11.4) show the derived ranges under each run, prop colours in the universe rows, and conflict stripes. Two toggles sit in the toolbar: "Each port starts a new universe" (`port_alignment`) and "Split pixels across universes" (`split_pixels`, disabled with a tooltip when the controller model does not support it).
* **Installer sheet:** print, PDF or CSV per controller. It lists port → runs in order with pixel counts, start/end addresses, IC, colour order, null pixels and power-injection notes, so the person on the ladder needs nothing else.
* The prototype's "Patch" board is the visual reference.

### C.5 Guardrails

| Code | Severity | Condition | One-click fixes |
|---|---|---|---|
| S0806 | error | Two runs (same or different controllers sending to the same receiver IP) write the same universe/channel | "Set all to Auto", "Move later run to next free universe" |
| S0807 | warn | A pinned run leaves a gap of unused universes larger than 8 before it | "Set to Auto" |
| S0808 | error | `split_pixels = true` on a controller model whose DB entry says it cannot reassemble split pixels | "Turn off split" |
| S0809 | warn | A run crosses `max_pixels` of its port (existing S0803 is the hard truncation; this is the advance warning at 90 %) | "Move to next free port" |

Overlap errors keep 03's existing rule: the later run is not output, and the earlier one keeps working.

### C.6 Controller config sync (amends 04 §13)

```rust
pub trait ControllerConfigAdapter: Send + Sync {
    fn id(&self) -> &'static str;                           // "wled", "fpp", "falcon-v4", "espixelstick", "artnet-node"
    fn matches(&self, d: &DiscoveredDevice) -> bool;
    async fn pull(&self, ep: &Endpoint) -> Result<ControllerConfigSnapshot, AdapterError>;
    async fn push(&self, ep: &Endpoint, want: &ControllerConfigSnapshot) -> Result<PushReport, AdapterError>; // optional per adapter
}
pub struct ControllerConfigSnapshot {
    pub protocol: Option<ProtocolKind>, pub ports: Vec<PortConfig>, pub raw: serde_json::Value, pub firmware: Option<String>,
}
pub struct PortConfig { pub index: u16, pub start_universe: Option<u16>, pub start_channel: Option<u16>, pub pixels: Option<u32>,
                        pub color_order: Option<ColorOrder>, pub ic: Option<IcRef>, pub null_pixels: Option<u16>, pub reverse: Option<bool> }
```

* **Flow:** Pull, then diff against our patch, then show a table per port, with "Ours" vs "Controller" and differences highlighted. The two actions are **Push our patch to the controller** and **Adopt the controller's values**.
* **Push** requires the new `output.config_push` permission (never granted to agents by default, 01 §15.2). It needs a confirmation that lists every change, is refused under show lock, and writes a backup of the pulled `raw` config into the show's history before writing.
* **Adapters (VERIFY each API and its version):**
  * `wled`: JSON API `cfg.json` LED outputs and realtime start universe; read and write.
  * `fpp`: channel outputs REST; read and write.
  * `falcon-v4`: web API; read, with write after verification.
  * `espixelstick`: read and write.
  * `artnet-node`: ArtPollReply port addresses (read); ArtAddress (write, where supported).
  * Unknown devices get no adapter, and diffing is not offered.
* **Live mismatch:** 04's W0422 (pixel count) is extended into a general `ConfigMismatch` health reason. The patch view shows it per port with the same diff table.

### C.7 Importers

xLights start-channel forms (03 §14, "Start channels → patch") import as `StartAddress::Pin` only when the xLights model was explicitly absolute. Chained (`>Model:1`) and controller-relative forms import as `Auto` in the same order, so imported shows get the derived behaviour.

---

## 4. Part D — Strobe is not capped

Owner decision D7. This removes, everywhere:

| Spec | Removed | Replacement |
|---|---|---|
| 00 §5.4 step 6, 01 §8.1 | "photosensitivity strobe limiter" in the master epilogue | The epilogue is grand master → fade-to-black → flash layer. |
| 05 §1.1, §3.2 `MasterDoc.safety: SafetySettings`, §4.3 `SafetyRt`, §16.5, F13, Q6, W05-LIMITER-OFF, §16.2 step 4's "limiter engaged for 2 s", §16.4 "flash buttons are subject to the limiter" | the limiter, its settings, state, events and diagnostics | nothing |
| 02 `fx.strobe` / `gen.strobe_gen` "safe mode", F17, Q14 | node-level 3 Hz default | Strobe nodes produce exactly the requested rate and duty: `rate` in Hz [0, 60] or in beats, from 1/64 to 64. At rates above half the output frame rate the UI notes that flashes alias with the frame clock. This is a note, not a cap. |
| 01 §15.2 `safety.config` row | "strobe limiter mode" | `safety.config` keeps its other scope (`SafetyCaps`, power-limit configuration, brightness ceilings) and stays non-grantable to agents. |

* **Optional tool:** `fx.flash_limit` (02 effect catalogue) implements 05's former §16.5 algorithm as an ordinary insert with params `max_hz`, `min_area` and `red_rule`. It is absent from every preset and template and never added automatically. A user who needs it for a venue inserts it on the master.
* **Unchanged hardware protection:** 04 power limiting (PSU and injection zones), `SafetyCaps` brightness ceilings and `identify_max` for test patterns remain. They protect power supplies and cabling, not viewers.

---

## 5. Part E — Wire anything, map and verify with a camera

Amends 08 §13 (camera auto-mapping), 03 §12 (patch) and §14.5 (scan import), and the milestone table in 00 §16. It reuses 08's emission, codes, capture, alignment and decoding (08 §13.2–§13.6) unchanged. What is new is what gets scanned (wire indices of ports, not props) and what is done with the result (discovery and verification).

### E.1 Flow

```
Discover:  pick controller(s) + ports ─► "up to N pixels per port" (default: controller DB max_pixels)
           ─► webcam scan (2D, 08 §13.7) or phone views (3D, 08 §13.8)
           ─► per wire index: position | unseen ─► analysis (E.3) ─► proposed props + patch (E.4)
           ─► user reviews, names, merges/splits ─► one undoable batch
Verify:    any time (setup, doors, after a repair) ─► ≤ 30 s pass (E.5) ─► per-pixel status + named faults + one-click fixes
```

### E.2 Scan target over wire indices

```rust
pub enum ScanTarget {                                   // 08 §13.9, extended
    Existing { emitter: EmitterId },
    NewProp { name: String, node_count: u32 },
    Discover { ports: Vec<(ControllerId, u16 /* port */, u32 /* max nodes */)> },   // new
}
```

* `Discover` creates one **hidden placeholder emitter per port**: a `PointCloud` prop with `max nodes` nodes, patched alone and in wire order to that port, and excluded from content rendering. This is the mechanism 08 §13.8.6 already uses for new props. 04's `ScanMode` and Render's override (ERRATA E13) apply unchanged, because the placeholders give every wire index a PixelTable index.
* The placeholders exist only for the scan session. If the scan is cancelled, they are removed and the previous patch is restored exactly (the session holds the inverse command batch).
* The scan ColorProgram (04 §10.8.1) sends identical bytes on every colour channel, so a wrong colour order cannot hide a pixel.

### E.3 Analysis (per port, after decoding)

1. **Count and nulls.**
   * Leading never-lit indices become `null_pixels_start`. They are confirmed by a second, longer exposure of only those indices, to tell null pixels from occluded ones.
   * The last decoded index + 1 is the **actual pixel count**. Trailing indices up to `max nodes` that never light mean "end of strip".
   * The report reads, for example: "Port 3: 514 wired, 2 null at start, 512 lit".
2. **Runs.** The lit wire sequence is split where:
   * (a) consecutive positions jump more than 4× the local median pitch;
   * (b) 3 or more consecutive indices are unseen with seen neighbours on both sides. If the neighbours are farther apart than the gap's length × pitch, these become a `Gap` run of dark nodes; otherwise they are occluded and their positions are interpolated (confidence 0.4).
3. **Model fitting per run.** Each candidate is scored by residual + description length, and the lowest total wins.
   * **Line/polyline:** Douglas–Peucker, tolerance 0.5 pitch.
   * **Arc/arch:** least-squares circle, ≤ 200° span.
   * **Ring:** closed circle.
   * **Matrix:** robust lattice fit. Two principal directions from the nearest-neighbour vectors, positions quantised to the lattice, then W × H.
     * The wiring is read straight off the index → cell permutation: start corner, rows/columns, serpentine.
     * If the permutation matches none of the 8 × 2 standard pictures, the prop becomes an exact `CustomGrid` (03 §5.13). Any wiring is representable.
     * Adjacent runs that share one lattice (a matrix wired as separate rows with jumps) are merged into one matrix.
   * **Tree:** runs that converge on a common apex.
   * Otherwise **custom/point cloud** keeps the scanned positions as they are.
4. **Colour order.**
   * Bypassing the colour order, three frames light every pixel on wire byte 0 only, then byte 1, then byte 2. For RGBW detection, a fourth frame lights byte 3.
   * Each blob's camera colour is classified by dominant hue. Majority per run gives the run's order. If runs on one port disagree, they are flagged as a spliced strip type, and a per-run colour order is proposed (03 `PortRun` gains `color_order: Option<ColorOrder>` overriding the port's).
   * A fourth byte that produces a white or warm-white blob marks an RGBW IC.
5. **Scale.** Pitch priors (08 §13.8.4) or one known dimension the user enters give metric positions. The 2D webcam result sits on a plane that the user can drag onto the stage.

### E.4 Proposal and review

* The Studio shows the camera frame with the detected runs overlaid, coloured per proposed prop. Each run is labelled with its model, size and wiring picture, for example: "Matrix 32 × 16 · starts bottom-right · columns · serpentine · GRB".
* Per proposal the user can rename it, change the model type (refit), merge it with the next run, split it at a picked pixel, or mark it ignored (stays dark).
* **Apply** is one undoable `StageCommand` batch:
  * create props with scanned geometry (03 `ApplyScan`);
  * set each port's `PortRun`s in wire order, with `Gap` runs, `null_pixels_start` and colour orders;
  * remove the placeholders.
* Addresses are then derived (Part C): the user never sees a channel number unless they ask.

### E.5 Verify (visual validation of any patch)

A fast pass that compares what the camera sees with what the current PixelTable + patch predict. It works for hand-built patches, imported xLights shows and discovered ones alike.

* **Emission** (≤ 30 s for 5 000 pixels, one webcam view):
  * (a) a short 08-style Gray code over **prop index × run** (few bits, so fast) to identify which prop lights where;
  * (b) per-prop Gray code over pixel index, using sparse multiplexing only where props are dense;
  * (c) the three colour-order frames.
* **Per-pixel status:**
  * `Ok`;
  * `Moved` (observed position differs from predicted by more than 1.5 pitch after the per-view similarity fit);
  * `Dark`;
  * `WrongProp`;
  * `WrongColourOrder`;
  * `Unseen` (out of view, which is not an error).
* **Fault naming** turns per-pixel results into named faults with one-click fixes:

| Pattern | Fault | Fix |
|---|---|---|
| Two whole ports each show the other's props | ports swapped | swap the ports' runs |
| A run's observed order is the predicted order reversed | run reversed | toggle reverse |
| A matrix decodes as another of the 8 pictures | wrong wiring picture | set the detected picture |
| All pixels from index k to the end of a run are dark | data break after pixel k | none (physical); the report names the two pixels either side of the break |
| Scattered dark pixels | dead LEDs or power | none (physical); counts per prop |
| Uniform hue mismatch on a run | colour order | set the detected order |
| Offset of n pixels along a whole port | null pixels or count wrong | set `null_pixels_start` to n |

* Verify results are stored with the show (time, camera, per-prop pass rate), so "last verified" is visible in the Patch view and before entering show mode.

### E.6 Capture and constraints

* **Webcam on the engine host** (08 §13.4) is the primary path for discover and verify, in 2D. Phone upload and stream add 3D (08 §13.8).
* Desktop Studio webcams are captured by the engine (`nokhwa`), not the webview, so the scan works on a remote engine host as well. The Studio shows the engine's preview frames.
* Existing rules stay:
  * needs `scan.run`;
  * refused under show lock;
  * cancelled by blackout or panic;
  * brightness at `SafetyCaps.identify_max` × the user's scan brightness. That is a hardware/power ceiling, unaffected by Part D.
* Ambient light is handled by complement pairs (08 §13.2). The UI suggests dusk or dimmed rooms only when the decode rate in the first pass is below 80 %.

### E.7 Tests

* **Synthetic generator** (CI, deterministic seeds):
  * random rigs of lines, arches, rings, matrices with any of the 16 standard wirings plus random permutations, trees, null pixels, gaps, spliced colour orders;
  * rendered through a simulated camera with projection, defocus blur, noise, auto-exposure drift and 5 % occlusion.
* **Acceptance:**
  * prop segmentation ≥ 98 % correct;
  * matrix wiring recovered exactly whenever ≥ 95 % of the matrix is visible;
  * colour order 100 %;
  * null/count exact.
* **Verify:** injected faults (swap, reverse, wrong picture, break, colour order, offset) detected and named 100 %, with ≤ 1 % false `Moved`/`Dark` on clean rigs.
* **Rig test:** a real 2 000-pixel test wall, webcam at 3 m, under the 08 G7 accuracy targets.

---

## 6. Milestones

| Item | Milestone | Notes |
|---|---|---|
| Part D removal | **now** (spec) / M1 (code) | M0 code has no limiter, so there is nothing to remove in code. |
| C.2 `StartAddress`, `port_alignment`; C.3 `AddressMap` + R18 API; click-to-address, find address, walk pixels, wiring pictures | **M1** | Patch clarity is a core differentiator; the M1 stage already has Line/Matrix props. |
| C.4 colour-order wizard, installer sheet; C.5 guardrails | M1 | |
| C.6 controller config sync (WLED first, then FPP, ESPixelStick, Falcon, Art-Net) | M3 | Alongside 04's discovery work. |
| A.2–A.5 crossfade groups, stack clips, deck preset v2, auto-fade on groups | **M2** | With the rest of Live. |
| A.6 R17 strip taps | M2 | |
| B.1–B.5 window roles, layouts, hot-plug, global keys | **M2** | Pop-out of the 3D preview already exists in M1 (07 §8). |
| B.7 web Window Management API | M4 | |
| E.1–E.5 discover + verify with a **webcam, 2D** | **M3** (moved from 08's M5) | Builds on 08 §13.2–§13.7, which is all 2D, and on M3's controllers and discovery. Pulling it forward replaces 08's 2D camera mapping milestone. |
| E with phone views, 3D (08 §13.8) | M5 | unchanged |

---

## 7. New diagnostics, API and permissions

* **Diagnostics:** S0806–S0809 (§C.5); `W09-VERIFY-STALE` (warn: entering show mode when the patch changed since the last passing verify); `W09-DECK-BUDGET` (warn: estimated deck render time > 1/(decks+1) of the frame budget); `I09-DISPLAY-MOVED` (info: windows re-homed after a display loss).
* **API:**
  * `ScanTarget::Discover`; `scan.discover.proposal { session }`; `scan.discover.apply { session, edits }`; `scan.verify.start { controllers? }`; `scan.verify.report { session }`.
  * R17 `pixels` tap targets `{bus}` / `{track}`.
  * R18 `patch.lookup`, `patch.find`, `patch.summary`.
  * `controller.config.pull { controller }`, `controller.config.diff { controller }`, `controller.config.push { controller, confirm }`.
  * Mixer commands `AddDeck`, `AddChannel`, `AddLayer`, `RemoveDeck`, `RemoveChannel`, `RemoveLayer`, `ReorderLayer`, `SetXfadeSide`.
  * Live ops `FadeTo`, `PingPong`.
* **Permissions:** `output.config_push` (new; default granted to the local owner, never to agents), plus the narrowed `safety.config` (Part D).

---

## 8. Tests

* **A.3 no-jump transitions (property test):**
  * For random levels, curves and positions, 2 → 3 → 2 round trips change the output by at most 1/255 per channel.
  * 3 → 2 recovers `x` within 1e-4 for Linear and within 1e-3 for the other curves.
* **Stack equivalence (golden):**
  * A 1-layer stack is identical to the plain graph clip.
  * A 2-layer stack with the pair fader at x equals two tracks with the same blend and crossfader at x, bit for bit on the CPU backend.
* **Phase continuity:** changing `speed` mid-run gives continuous phase (max step ≤ one frame of the old speed).
* **B.2 matching:** permutations of 1–4 monitor sets land placements on the same physical monitors. A removed monitor gives tabs; restoring it reinstates placements; and no window is ever closed (UI test with a mocked `WindowManager`).
* **C.2 addressing (golden tables):**
  * 170/128 pixels per universe; `split_pixels` on and off; `port_alignment` both ways.
  * Pins before, inside and after auto runs.
  * DDP byte offsets.
* **C.2/C.3 property tests:**
  * Auto-only patches never overlap.
  * `find(lookup(p)) == p` for every patched pixel.
  * Every channel in `by_universe` maps back to exactly one pixel component.
* **C.4 colour-order wizard:** a truth table over all 6 RGB and 24 RGBW orders; non-permutation answers never write.
* **C.6 adapters:**
  * Recorded fixtures for each adapter (pull → snapshot → push request bodies), with round trip `pull(push(x)) == x` for supported fields.
  * Push is refused under show lock and without `output.config_push`.
* **Part D:** the master epilogue contains no limiter stage, and a 20 Hz full-rig strobe at 40 fps output produces alternating full-on/full-off frames exactly as authored.

---

## 9. Open questions

| # | Question | Recommendation |
|---|---|---|
| Q9-1 | Should side A/B be a fixed pair, or allow N sides with an XY or multi-point "crossfader"? | Keep A/B/Thru on the main group. Add a **multi-point morph** control later as a separate modulator (05 §12) so there is still one gain path. |
| Q9-2 | Push to controller: write immediately or stage and reboot? | Per adapter. Default to "write and verify by pulling again". Some firmware needs a reboot, so the adapter reports that and the UI asks before rebooting. |
| Q9-4 | Auto-apply a discovery when every run fits with high confidence? | No. Always show the proposal. Apply is one click when nothing needs attention. |
| Q9-3 | Do OS-global shortcuts (B.4) need per-platform consent? | Yes. macOS accessibility permission is requested only when the user enables them. |
