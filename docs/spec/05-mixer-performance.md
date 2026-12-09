# 05 — Mixer & Live Performance

> **Status:** v0.2 draft, reconciled with `ERRATA-review-1.md` (normative; it overrides this file wherever they conflict). **Crates:** `lux-mixer` (mixer program, blend/composite execution, crossfader, safety limiter), `lux-show` (tempo-input semantics — tap, nudge, Link, MIDI clock, AudioFollow arbitration and flywheel — session, launch scheduling, follow actions, auto-pilot, cue lists, modulation; the transport state itself is owned by `06` §7, `lux-show::transport`, ERRATA E1), `lux-io` (MIDI/OSC/HID decoding, mapping engine, controller profiles, LED feedback, audio capture and analysis).
> This spec agrees with `00-architecture.md` (the spine) and plugs into the frameworks of `01-engine-runtime-api.md` (threads, `RtState`, slots, `SourceTag`, `ControlEvent`, `LiveOp`, `CompiledShow`, swap), `02-node-graph.md` (graph programs, `GraphOwner`, `BlendMode` kernels, `ModSink`/`ModBlock`, presets, transitions), `03-stage-mapping.md` (`SelectionExpr`, `PixelSet`, `ChannelTable`) and `06-arrangement-persistence.md` (`TransportState`/`TransportSnapshot`/`TransportOp`, project file layout and schema tags). The spine changes this spec originally proposed have all been accepted and folded into the spine (§22).

## Table of contents

1. Goals, non-goals, terminology
2. Crate & module map; thread placement
3. Document model (tracks, buses, master, clips, scenes)
4. Mixer: topology, evaluation order, compiled `MixerProgram`
5. Frame mixing math: opacity, intensity, alpha, blend modes
6. Scope/masks, inserts, sends & returns, solo/mute, metering
7. Crossfader, decks, auto-change / auto-pilot
8. Tempo inputs: tap tempo, nudge, Ableton Link, MIDI clock, AudioFollow (transport state owned by 06)
9. Session view: clips, slots, scenes, launch scheduling
10. Launch modes, legato, follow actions, transitions, stop
11. Session ↔ Arrangement ("Back to Arrangement")
12. Modulation system
13. Mapping: MIDI / OSC / HID, learn, takeover, controller profiles, LED feedback
14. Audio analysis pipeline
15. Cue lists and action macros (theatre-style operation)
16. Performance safety: panic, blackout, freeze, flash/bump, strobe limiter
17. Real-time budget and per-thread responsibilities
18. Live-show failure modes and edge cases
19. Testing strategy
20. Milestone breakdown
21. Interfaces with other subsystems
22. Spine changes (folded into spine)
23. Open questions

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

* One mixer model that serves **three operator styles** without separate engines: the VJ/DAW performer (Session grid + mixer), the DJ-style LED jockey (Deck A/B + crossfader + FX, Jinx/Glediator), and the theatre operator (cue list with GO).
* Physically meaningful compositing: **linear light, premultiplied alpha**, explicit difference between *opacity* (coverage) and *intensity* (light level).
* Beat-accurate, sub-frame-correct launch timing that is Link-aware and robust to late MIDI hits, tempo changes, recompiles and missing graphs.
* Bitwig/Ableton-style modulation of **any** parameter path (spine §7), including modulation depths themselves.
* MIDI/OSC/HID mapping with learn, takeover modes, controller profiles and LED feedback, all on the IO thread fast path (< 1 frame + 2 ms input-to-photon, spine §15).
* Audio analysis (bands, onsets, beat/BPM) with explicit latency compensation.
* Safety as a feature: panic, blackout, freeze, flash/bump, and a photosensitivity **strobe limiter** on the master that is on by default.

### 1.2 Non-goals (owned elsewhere)

| Topic | Owner |
|---|---|
| Graph type system, node catalogue, blend kernel implementations, transition nodes | 02 |
| PixelTable, selections, canvases, ChannelTable, surfaces | 03 |
| Colour pipeline (gamma, white extraction, power limit, brightness per output), encoders | 04 |
| Timeline, automation lanes, recording, tempo map, timecode, file layout | 06 |
| Visual design of mixer/session/controllers UI | 07 |
| AI co-pilot logic (it drives our API) | 08 |

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Track** | Content track (has clip slots) or Group track (has children). Produces a `Frame`. |
| **Bus** | Return/FX bus: receives sends, has inserts, blends into master. |
| **Master** | Final mix stage: inserts, grand master intensity, flash layer, strobe limiter. |
| **Clip** | A launchable unit: graph reference + param snapshot + timing + launch settings. |
| **Slot** | A cell in the Session grid at (track, scene). Holds `Option<ClipId>` and a stop-button flag. |
| **Scene** | A row of slots; launching it launches every slot in the row. |
| **Instance** | A running evaluation of a clip's graph on a track (02 `GraphRuntime`). |
| **Opacity** | Coverage: scales colour **and** α. Lower opacity reveals what is underneath. |
| **Intensity** | Light level: scales colour only (α unchanged). Lower intensity darkens but still occludes in Normal mode. |
| **Quantum** | Link term: the beat length of the phase-alignment cycle (we use beats-per-bar). |
| **Modulator** | A control-rate signal source (LFO, envelope, audio band …). |
| **Route** | A modulator → parameter connection with depth, polarity, curve. |
| **Mapping** | An input (MIDI/OSC/HID/key) → parameter or action binding. |
| **Takeover** | How an absolute hardware control rejoins a parameter whose value changed elsewhere. |

---

## 2. Crate & module map; thread placement

```
lux-mixer/
  model/        Track, Bus, Master, Insert, Send, TrackScope (Document parts) + MixerCommand handlers
  compile/      MixerProgram builder (topology, liveness, buffer plan, op list)
  rt/           MixerExec: op interpreter, fused composite kernels (CPU SIMD + WGSL via lux-render::blend)
  xfade/        crossfader curves, deck assignment
  safety/       strobe/flash limiter (CPU + WGSL), flash layer
  meter/        luminance meters (reductions)
lux-show/
  transport/    (06 owns TransportState/TransportSnapshot/TransportOp, 06 §7) — 05 part: tempo-input semantics:
                TapState, nudge, MidiClockRt, AudioFollow arbitration, flywheel (source_state); calls 06's accessors
  link/         Link thread (rusty_link) + LinkSnapshot
  session/      Clip, Scene, SessionCommand handlers; LaunchScheduler; follow actions; transitions
  autopilot/    auto-change state machine
  cue/          CueList, CuePlayer
  modulation/   Modulator, ModRoute, ModulationProgram compiler + evaluator
lux-io/
  midi/         midir ports, decoders (14-bit, NRPN, relative), MIDI clock
  osc/          rosc, custom pattern mappings, feedback
  hid/          hidapi + gilrs
  mapping/      MappingTable compiler, IO-thread engine, takeover, learn
  profiles/     controller profile loader, LED feedback engine
  audio/        cpal capture, analysis thread (FFT, bands, onset, beat, BPM)
```

| Component | Thread (01 §3.1) | May block / allocate? |
|---|---|---|
| Command handlers (Mixer/Session/Modulation/Mapping/Cue) | Control | yes |
| `MixerProgram`, `ModulationProgram`, `MappingTable`, `CueProgram` compile | Compiler (M0: Control, one synchronous full compile at load; there is no Compiler thread in M0) | yes |
| Tempo-input processing inside 06's transport advance (step 1b: tap, nudge, Link extrapolation/slew, MIDI clock, AudioFollow, flywheel), launch scheduler, follow actions, auto-pilot, cue player, modulation eval, mixer exec, safety limiter, meters | **Render** | **no** |
| Link session polling, tempo/phase requests | Link thread (publishes `link_state` C18; consumes `link_cmd_rt` C33 and `link_cmd_ctl` C34; M2) | yes (non-RT) |
| MIDI/OSC/HID decode, mapping fast path, takeover, learn capture, LED feedback | IO | yes (but bounded latency) |
| Audio capture callback | cpal callback | **no** (copies into C12 ring only) |
| Audio analysis | Audio analysis thread (M2) | **no** (preallocated FFT plans) |
| Controller profile loading, MIDI port enumeration/hotplug | IO (setup) / Workers | yes |

In M0 only the Control, Render (+ rayon render pool), Output and Supervisor threads exist (ERRATA unified M0 scope): 05's M0 work is the mixer compile on Control and `MixerExec` on Render. The IO, Audio analysis, Link and Compiler placements above apply from M1/M2.

---

## 3. Document model

All types live in `lux-mixer::model` / `lux-show::session` and are part of `Document` (01 §5.1). IDs are ULIDs (`Id<T>`, 01). Collections are `imbl`.

### 3.1 Tracks

```rust
pub type InsertId = Id<Insert>;   // stable; see §22 SC-05-1 (agrees with 02 §23.1)

pub struct Track {
    pub id: TrackId,
    pub name: CompactString,
    pub color: [u8; 3],
    pub kind: TrackKind,
    pub mixer: ChannelStrip,                  // opacity, intensity, blend, mute, solo …
    pub inserts: imbl::Vector<Insert>,        // order = processing order
    pub sends: imbl::OrdMap<BusId, Send>,
    pub scope: Option<TrackScope>,            // None = whole stage
    pub xfade: XfadeAssign,                   // A | B | Thru
    pub session: TrackSessionSettings,
    pub slots: imbl::Vector<Slot>,            // len == Document.scenes.len() (invariant M3)
    pub playback_default: PlaySource,         // Arrangement (default) | Session — at project load
    pub ui: serde_json::Value,                // opaque (07)
}

pub enum TrackKind {
    Content,
    Group { children: imbl::Vector<TrackId>, folded: bool },
}

pub struct ChannelStrip {
    pub opacity: f32,             // [0,1], default 1.0          /…/mixer/opacity
    pub intensity: f32,           // [0,4], default 1.0 (>1 = HDR boost) /…/mixer/intensity
    pub blend: BlendMode,         // 02 lux-render::blend, default Add (see §23 Q1)  /…/mixer/blend
    pub mute: bool,               // /…/mixer/mute
    pub solo: bool,               // /…/mixer/solo
    pub solo_safe: bool,          // never implicitly muted by another track's solo (doc only)
    pub fader_target: FaderTarget,// which of opacity/intensity the "main fader" controls (UI/controller hint)
    pub evaluate_when_muted: bool,// default false; true keeps stateful graphs (feedback, particles) running
}
pub enum FaderTarget { Opacity, Intensity }

pub struct Insert {
    pub id: InsertId,
    pub name: CompactString,
    pub graph: GraphRef,          // must resolve to a 02 `GraphKind::Effect` graph
    pub bypass: bool,             // /…/inserts/{insertId}/bypass  (live)
    pub mix: f32,                 // dry/wet [0,1], default 1      /…/inserts/{insertId}/mix
}

pub struct Send {
    pub amount: f32,              // [0,1] (≤ 4 allowed with HDR flag) /tracks/{t}/mixer/send/{busId}
    pub tap: SendTap,             // Pre | Post
    pub enabled: bool,
}
pub enum SendTap { Pre /* after inserts+scope, before opacity/intensity/xfade */, Post }

pub struct TrackScope {
    pub selection: SelectionExpr,       // 03 §7.4
    pub invert: bool,
    pub feather_m: f32,                 // spatial feather (metres) using 03's precomputed boundary distance
    pub canvas: Option<CanvasId>,       // default canvas for graphs on this track (02 GraphSettings.default_canvas = None)
}

pub enum XfadeAssign { Thru, A, B }

pub struct TrackSessionSettings {
    pub transition: TransitionSpec,              // default clip→clip transition on this track
    pub launch_quantize: Option<Quantize>,       // None = use global
    pub stop_quantize: Option<Quantize>,         // None = use global
    pub auto_change: Option<AutoChangeSpec>,     // §7.4
}

pub struct Slot { pub clip: Option<ClipId>, pub has_stop: bool /* default true */ }
pub enum PlaySource { Arrangement, Session }
```

### 3.2 Buses and master

```rust
pub struct Bus {
    pub id: BusId,
    pub name: CompactString,
    pub color: [u8; 3],
    pub input: BusInputMode,                 // how incoming sends accumulate
    pub inserts: imbl::Vector<Insert>,
    pub mixer: ChannelStrip,                 // blend into master, opacity, intensity, mute, solo
    pub sends: imbl::OrdMap<BusId, Send>,    // only to buses later in bus_order (invariant M6)
    pub xfade: XfadeAssign,
}
pub enum BusInputMode { Add /* default */, Max, Over /* in send order */ }

pub struct Master {
    pub inserts: imbl::Vector<Insert>,
    pub intensity: f32,                       // grand master [0,1]  /master/intensity
    pub crossfader: CrossfaderSettings,       // §7
    pub flash: FlashSettings,                 // §16.4
    pub fade_to_black: FadeToBlackSettings,   // §16.3 (soft DBO)
    pub safety: SafetySettings,               // §16.5 strobe limiter
    pub bus_order: imbl::Vector<BusId>,       // processing order of returns
    pub layer_order: LayerOrder,              // FirstIsBottom (default) | FirstIsTop — see §23 Q2
}
```

The Document fields `tracks`, `track_order`, `buses`, `master`, `clips`, `scenes`, `modulators`, `macros`, `mappings` are those of 01 §5.1. We add `mod_routes`, `cue_lists`, `controller_profiles_in_use`, `session_settings` (§22 SC-05-5).

```rust
pub struct SessionSettings {           // Document.settings.session (ProjectSettings extension)
    pub global_quantize: Quantize,     // default Bar(1)
    pub global_stop_quantize: Quantize,// default = global_quantize
    pub late_grace: Beats,             // default 1/16 beat (§9.4)
    pub launch_starts_transport: bool, // default true
    pub select_on_launch: bool,        // UI hint
    pub record_quantize: Quantize,     // 06 recording
    pub default_transition: TransitionSpec, // Cut
    pub wait_for_ready: WaitForReady,  // §9.6; default ShowModeOnly
}
```

### 3.3 Clips

```rust
pub struct Clip {
    pub id: ClipId,
    pub name: CompactString,
    pub color: [u8; 3],
    pub graph: GraphRef,                      // 02 Content graph
    pub params: ParamSnapshot,                // values applied to the instance (see below)
    pub timing: ClipTiming,
    pub launch: LaunchSettings,
    pub follow: FollowActions,
    pub fades: ClipFades,
    pub ref_bpm: Option<f64>,                 // authored reference tempo; 06 §6 `Warp::Beats` uses it for clip_t (None = current tempo)
    pub envelopes: IdMap<EnvelopeId, ClipEnvelope>, // clip envelopes; types and evaluator owned by 06 (ERRATA E10)
    pub tags: SmallVec<[CompactString; 4]>,   // for auto-pilot candidate sets / AI
    pub energy: Option<f32>,                  // 0..1 hint for auto-pilot/co-pilot (08)
    pub thumbnail: Option<AssetId>,           // 07
}

// Persisted one file per clip as performance/clips/<ClipId>.json with 06's tag `luxgraph/clip@1` (06 §16.1, ERRATA E18).

pub enum GraphRef {
    /// The clip owns a private graph (created with the clip, deleted with it).
    Owned(GraphId),
    /// The clip instantiates a shared library graph; only exposed params can differ.
    Shared { graph: GraphId, follow: FollowPolicy /* 02 */ },
}

pub struct ParamSnapshot {
    /// For Owned graphs this is usually empty (the graph's own node params are the snapshot).
    /// For Shared graphs: overrides of exposed params (02 ExposedKey) or (node path, ParamKey).
    pub overrides: imbl::OrdMap<ParamAddr, Value>,   // ParamAddr from 02 §16.1
    pub launch_preset: Option<PresetId>,             // live-recalled at launch (02 §16.2), optional morph time
    pub reset_live_on_launch: bool,                  // default true: drop performer live overrides on this instance at launch
}

pub struct ClipTiming {
    pub base: TimeBase,               // Beats (default; follows tempo) | Seconds
    pub length: Option<f64>,          // None = infinite (typical for generators)
    pub looping: bool,                // default true
    pub loop_start: f64,              // in `base` units
    pub loop_end: Option<f64>,        // None = length
    pub start_offset: f64,            // where playback starts at launch
    pub rate: f32,                    // playback-rate multiplier (clip time speed), default 1
}
pub enum TimeBase { Beats, Seconds }

pub struct LaunchSettings {
    pub mode: LaunchMode,                 // §10.1
    pub quantize: QuantizeSetting,        // Global | Override(Quantize)
    pub legato: bool,
    pub velocity_amount: f32,             // 0..1: how much launch velocity scales clip gain
    pub retrigger: Retrigger,             // Restart (default) | Continue | Ignore
}
pub enum QuantizeSetting { Global, Override(Quantize) }
pub enum Retrigger { Restart, Continue, Ignore }

pub struct ClipFades {
    pub fade_in: Duration2,               // in beats or seconds
    pub fade_out: Duration2,
    pub curve: FadeCurve,                 // Linear | Smooth | EqualPower | Exp
}
pub enum Duration2 { Beats(f64), Seconds(f64) }
```

### 3.4 Scenes

```rust
pub struct Scene {                         // Document.scenes: imbl::Vector<Scene>
    pub id: SceneId,
    pub name: CompactString,
    pub color: [u8; 3],
    pub tempo: Option<f64>,                // set BPM on launch
    pub time_sig: Option<TimeSig>,         // set time signature on launch
    pub quantize: Option<Quantize>,        // overrides global for this scene's launch
    pub transition: Option<TransitionSpec>,// overrides tracks' transitions for this launch
    pub follow: Option<FollowActions>,     // scene follow actions (subset; §10.4)
}
pub struct TimeSig { pub num: u8 /*1..=32*/, pub den: u8 /* 1,2,4,8,16 */ }
```

### 3.5 Quantization

```rust
#[derive(Copy, Clone, PartialEq, Serialize, Deserialize)]
pub enum Quantize {
    None,
    Bars(u8),          // 1, 2, 4, 8 (bars use the current time signature)
    Beats(BeatDiv),    // 1/2, 1/4 (=1 beat), 1/8, 1/16, 1/32 of a whole note
}
pub enum BeatDiv { Half, Quarter, Eighth, Sixteenth, ThirtySecond, QuarterTriplet, EighthTriplet }

impl Quantize {
    /// Grid size in quarter-note beats for the given time signature.
    pub fn grid_beats(self, ts: TimeSig) -> Option<f64> {
        let bar = ts.num as f64 * 4.0 / ts.den as f64;
        match self {
            Quantize::None => None,
            Quantize::Bars(n) => Some(n as f64 * bar),
            Quantize::Beats(d) => Some(match d {
                BeatDiv::Half => 2.0, BeatDiv::Quarter => 1.0, BeatDiv::Eighth => 0.5,
                BeatDiv::Sixteenth => 0.25, BeatDiv::ThirtySecond => 0.125,
                BeatDiv::QuarterTriplet => 2.0 / 3.0, BeatDiv::EighthTriplet => 1.0 / 3.0,
            }),
        }
    }
}
```

### 3.6 Document invariants

| ID | Invariant | Checked |
|---|---|---|
| M1 | Every track appears exactly once in the tree formed by `track_order` (top-level) and `Group.children`. | handler + D1 |
| M2 | Group nesting depth ≤ 8; a group cannot contain itself transitively. | handler |
| M3 | Every **Content and Group** track has `slots.len() == scenes.len()`. Group slots never hold clips (they are virtual "launch the children" cells). | handler; `AddScene`/`RemoveScene` update all tracks in the same batch |
| M4 | A `ClipId` is referenced by at most one slot (a clip lives in one place; duplicate = copy with new IDs). | handler |
| M5 | `Insert.graph` resolves to an `Effect` graph; `Clip.graph` to a `Content` graph. A broken graph is *not* an invariant violation (D6): it compiles to black/bypass + diagnostic. | compile (L5) |
| M6 | Bus sends only target buses that come later in `master.bus_order` (acyclic by construction). | handler (reject `E05-SEND-CYCLE`) |
| M7 | `Mapping`, `ModRoute` targets are `ParamPath`s that resolve in the `ParamRegistry` **or** are allowed to dangle (the target was deleted) — dangling targets are kept, inert, and reported (`W05-DANGLING`), so undoing the delete revives them. | compile |
| M8 | Clip and insert graphs with `GraphRef::Owned` are referenced by exactly one owner. | handler |

### 3.7 Commands

Concrete variants of 01's `Command::{Mixer, Session, Modulation, Mapping}`, plus a new `Cue` variant (§22 SC-05-5). All are undoable and declare dirt (01 §7.2).

```rust
pub enum MixerCommand {
    AddTrack { id: TrackId, kind: TrackKindInit, at: TreePos, name: Option<CompactString> },
    RemoveTrack { id: TrackId, children: OnRemoveChildren /* Delete | Ungroup */ },
    MoveTrack { id: TrackId, to: TreePos },
    GroupTracks { group: TrackId, members: Vec<TrackId> },
    Ungroup { group: TrackId },
    AddBus { id: BusId, at: usize }, RemoveBus { id: BusId }, MoveBus { id: BusId, to: usize },
    AddInsert { owner: InsertOwner, insert: Insert, at: usize },
    RemoveInsert { owner: InsertOwner, id: InsertId },
    MoveInsert { owner: InsertOwner, id: InsertId, to: usize },
    SetSend { from: SendOwner, bus: BusId, send: Option<Send> },
    SetScope { track: TrackId, scope: Option<TrackScope> },
    ApplyLayoutPreset { preset: LayoutPreset, at: TreePos },   // §7.3 decks; expands to the above
    // Scalar properties (opacity, blend, mute…) use the generic 01 `Set { path, value }`.
}
pub enum SessionCommand {
    CreateClip { clip: Clip, track: TrackId, slot: u32, graph_init: GraphInit },
    DeleteClip { id: ClipId },
    MoveClip { id: ClipId, track: TrackId, slot: u32 },
    DuplicateClip { src: ClipId, new_id: ClipId, track: TrackId, slot: u32, deep: bool },
    SetSlotStop { track: TrackId, slot: u32, has_stop: bool },
    AddScene { id: SceneId, at: u32 }, RemoveScene { id: SceneId }, MoveScene { id: SceneId, to: u32 },
    DuplicateScene { src: SceneId, new_id: SceneId },
    CaptureScene { id: SceneId, at: u32 },     // new scene from currently playing clips (copies refs)
    SetFollowActions { clip: ClipId, follow: FollowActions },
    SetTransition { target: TransitionTarget, spec: TransitionSpec },
}
```

---

## 4. Mixer topology, evaluation order, compiled `MixerProgram`

### 4.1 Signal flow

```
 Content track ─► [instances 0..2 → transition] ─► scope mask ─► inserts ─► ┬─► pre sends ─────────────┐
                                                                             └─► gain (opacity·intensity  │
                                                                                 ·xfade·mute/solo·flash) │
                                                                                 ├─► post sends ──────────┤
                                                                                 └─► blend into parent    │
 Group track  ─► [children composited in layer order] ─► scope ─► inserts ─► gain ─► sends ─► blend into parent
 Return bus   ◄─ Σ sends (BusInputMode) ─► inserts ─► gain ─► (sends to later buses) ─► blend into master
 Master       ─► [top-level tracks, then buses in bus_order] ─► master inserts ─► grand master intensity
              ─► fade-to-black ─► flash layer ─► strobe limiter ─► (04 colour pipeline per output)
```

**Evaluation order** (deterministic, computed at compile):

1. Depth-first, post-order traversal of the track tree in **layer order** (`FirstIsBottom`: `track_order[0]` is the bottom layer and composites first). Within a group, children are composited bottom→top into the group accumulator; then the group's scope/inserts/gain/sends; then the group blends into its parent.
2. All tracks (any depth) are evaluated before any bus, since any track may send to any bus.
3. Buses in `master.bus_order`. A bus may send to later buses (M6).
4. Buses blend into the master accumulator **above** all tracks, in `bus_order` (return FX layer over the dry mix — matches the audio intuition where returns add on top).
5. Master chain.

### 4.2 Solo/mute resolution (compile-time structure, runtime values)

Mute/solo are live bool slots; the *structure* needed to resolve them is compiled.

```text
fn audible(node, any_solo) -> bool:      // evaluated per frame on Render (cheap bit ops)
    if muted(node): return false
    if any ancestor muted: return false
    if !any_solo: return true
    if solo_safe(node) || is_bus(node) && !bus_soloed_any: return true   // returns stay audible (solo-in-place)
    return soloed(node) || any_ancestor_soloed(node) || any_descendant_soloed(node)
```

* Per frame, Render computes `solo_mask`, `mute_mask` (u64 bitsets per 64 strips; up to `MAX_STRIPS = 512`) from slots, then `audible_mask` using precompiled `ancestor_mask[i]` and `descendant_mask[i]` bitsets: `audible[i] = !muted_or_ancestor_muted[i] && (!any_solo || solo_safe[i] || (soloed & (ancestors[i] | descendants[i] | self[i])) != 0)`.
* **Solo-in-place:** a soloed track still passes through its group chain, its sends still reach returns, returns stay audible (unless a bus itself is soloed, in which case non-soloed buses go silent too). This keeps the soloed look identical to how it appears in the full mix.
* **Preview solo (cue):** `/tracks/{t}/mixer/cue` (live bool, not stored). If any cue is active, the mixer additionally evaluates a **cue mix** (cued tracks with their full chain, through master inserts but *not* to outputs) into a preview accumulator published on a preview tap (01 C9). The live output is unchanged. Budgeted: cue mix costs ≈ the cost of the cued tracks' composites again; graphs are **not** re-evaluated (their output slots are reused).
* Inaudible tracks are **not evaluated** (graphs skipped) unless `evaluate_when_muted`. Clip time continues to advance (time is derived from launch beat/time, not accumulated), so unmuting resumes in phase. Stateful nodes (feedback/particles) freeze while skipped; on resume, 02 receives `discontinuity = true` for that instance.

### 4.3 Compiled program

```rust
pub struct MixerProgram {
    pub strips: Box<[StripRt]>,             // tracks + groups + buses + master, dense indices
    pub ops: Box<[MixOp]>,                  // linear op list in evaluation order
    pub frames: FramePlan,                  // accumulator + scratch buffer plan (liveness-packed)
    pub ancestor_mask: Box<[StripMask]>,
    pub descendant_mask: Box<[StripMask]>,
    pub solo_safe: StripMask,
    pub is_bus: StripMask,
    pub track_play: Box<[TrackPlayRt]>,     // per content track: slot→clip→program-instance table
    pub scopes: Box<[ScopeRt]>,             // PixelSet handle + feather distances (03)
    pub xfade: CrossfaderRt,
    pub safety: SafetyRt,                   // zone tables for the strobe limiter (§16.5)
    pub meters: MeterPlan,
    pub cue_ops: Box<[MixOp]>,              // cue-mix op list (subset), only run if any cue active
    pub max_instances_per_track: u8,        // 2 (§10.5); told to 02 for exported-slot sizing
}

pub struct StripRt {
    pub kind: StripKind,                    // Content | Group | Bus | Master
    pub slot_opacity: SlotId, pub slot_intensity: SlotId, pub slot_blend: SlotId,
    pub slot_mute: SlotId, pub slot_solo: SlotId, pub slot_cue: SlotId, pub slot_flash: SlotId,
    pub xfade_slot: SlotId,                 // live enum A/B/Thru
    pub parent: u16,                        // strip idx of parent accumulator owner
    pub inserts: Range32,                   // into insert instance table
    pub sends: Range32,                     // into SendRt table
    pub meter: u16,
}

pub enum MixOp {
    /// Zero an accumulator (premultiplied transparent black).
    Clear { acc: FrameRef },
    /// Produce the track's own frame from its playing instances (§10.5). Writes `out`.
    /// If nothing plays: marks `out` EMPTY (subsequent ops on this strip are skipped cheaply).
    EvalTrack { strip: u16, out: FrameRef },
    /// Multiply by scope mask (α and colour; premultiplied ⇒ one multiply).
    Scope { strip: u16, io: FrameRef, scope: u16 },
    /// Insert chain: each insert graph instance Frame→Frame with bypass and dry/wet.
    Inserts { strip: u16, io: FrameRef },
    /// Pre-fader sends (read io, accumulate into bus inputs).
    SendsPre { strip: u16, src: FrameRef },
    /// Fused: gain (opacity, intensity, xfade, flash, velocity) + post sends + blend into parent.
    Composite { strip: u16, src: FrameRef, dst: FrameRef },
    /// Meter reduction (mean/peak luminance), may be fused into Composite.
    Meter { strip: u16, src: FrameRef },
    /// Master chain epilogue: grand master, fade-to-black, flash layer, strobe limiter → final Frame.
    MasterOut { acc: FrameRef, out: FrameRef },
}
```

`FrameRef` indexes the `FramePlan`: either an **exported slot** of a graph instance (02 §6.13, read-only to the mixer except via copy-on-write for scope/inserts) or a **mixer-owned buffer** from the mixer arena.

### 4.4 Buffer plan (liveness)

* Accumulators: one per group on the current DFS path (max = nesting depth + 1 for master) + one per bus + master + cue accumulator (optional).
* Scratch: one "track working" buffer per concurrently-processed track (= 1, since tracks are sequential) plus one for transition output and one for insert ping-pong.
* Total mixer-owned Frames = `depth + buses + 4` (+1 cue). With N = 1 M pixels × RGBW+α f16 (10 B/px) ≈ 10 MB per Frame on GPU; CPU f32 SoA (02 §23.3) = 20 B/px.
* Zero-copy aliasing: `EvalTrack` with exactly one playing instance at weight 1 and no scope/inserts aliases the instance's exported slot directly as `src` (no copy). Scope or inserts force a write into the scratch buffer (the exported slot is never mutated in place, because preview taps may read it).

### 4.5 MixerExec (Render, per frame)

```text
fn mixer_exec(prog, rt, fx, arena, enc):
    masks = resolve_solo_mute(prog, rt.slots)                    // §4.2, bit ops
    for op in prog.ops:
        match op:
            Clear{acc}                => clear(acc)              // GPU: clear pass; CPU: memset
            EvalTrack{strip, out}     => if !masks.audible(strip) && !eval_when_muted(strip): mark_empty(out); continue
                                         session::produce_track_frame(strip, rt, fx, arena, out)   // §10.5
            Scope{..}                 => if !empty(io): mask_mul(io, scope)
            Inserts{strip, io}        => if !empty(io): for ins in inserts(strip): run_insert(ins, io)  // §6.2
            SendsPre{strip, src}      => if audible && !empty(src): for s in pre_sends(strip): accumulate(bus_in(s.bus), src, amt(s))
            Composite{strip, src, dst}=> if audible && !empty(src):
                                             g = gains(strip, rt)                                      // §5.2
                                             if g.is_zero() && no_post_sends(strip): continue           // skip work
                                             fused_composite(src, dst, blend(strip), g, post_sends(strip))
            Meter{..}                 => issue reduction (GPU: readback ring; CPU: inline)
            MasterOut{acc, out}       => master_epilogue(acc, out, rt)                                 // §16
    if any_cue_active(rt): run(prog.cue_ops) → preview tap
```

`empty` is a per-FrameRef flag (cleared per frame) so silent tracks cost nothing beyond the op dispatch. Fused composite kernels: one per `(BlendMode, has_post_sends)` pipeline on GPU (pipelines prebuilt at compile for every mode used or reachable by a live enum change — all modes are prebuilt once per device since the set is small); on CPU one SIMD loop with a `match mode` hoisted outside the loop.

---

## 5. Frame mixing math

### 5.1 Representation (agrees with 02 §3.8)

* Pixel: `(R, G, B, W, α)` linear light, **premultiplied**, `R,G,B,W ≥ 0`, ≤ `FRAME_MAX = 64.0`, `α ∈ [0,1]`. W is an explicit additive white request (02 §22.4) and is treated as a fourth colour channel in every formula below.
* Notation: source (the strip being composited) `s = (s_c, s_a)`, destination (accumulator) `d = (d_c, d_a)`, where `_c` ranges over R, G, B, W.
* A Frame "without alpha" is α = 1 inside its domain and α = 0 outside (02). Generators that fill the domain with black are therefore **opaque black** in Normal mode — that is why Add is the default track blend for LED work (§23 Q1).

### 5.2 Gain stage: opacity vs intensity

Per strip per frame (control rate, uniforms):

```
o  = opacity · xfade_gain(assign, x) · flash_o · (if audible {1} else {0})
i  = intensity · clip_velocity_gain · flash_i
s'_c = s_c · o · i
s'_a = s_a · o
```

| Control | Affects | In Normal mode | In Add/Screen/Max modes |
|---|---|---|---|
| Opacity `o` | colour **and** α | lower ⇒ more of the layer below shows through | identical to intensity (α unused) |
| Intensity `i` | colour only | lower ⇒ layer gets darker but still hides what is below (fade *to black*, not *to below*) | identical to opacity |

* Intensity > 1 is allowed up to 4 (HDR boost into headroom; the colour pipeline/limiter in 04 handles final clipping).
* `FaderTarget` only chooses which of the two the "main fader" UI/controller fader moves; both are always addressable.
* The crossfader multiplies **opacity** by default (`CrossfaderSettings.apply = Opacity | Intensity`).

### 5.3 Blend modes (mixer set)

All modes operate on premultiplied `s'` (after gain) and `d`. Separable modes are per channel c ∈ {R,G,B,W}. α output for all modes except Subtract/Mask/HTP/LTP is the union `A = s'_a + d_a·(1 − s'_a)`.

Let `B(Sc, Dc)` be the un-premultiplied blend function on straight colours (`Sc = s'_c / s'_a`, `Dc = d_c / d_a`, with 0/0 := 0). The general W3C Compositing premultiplied form used for separable modes is

```
C = s'_a·d_a·B(Sc, Dc) + s'_c·(1 − d_a) + d_c·(1 − s'_a)
```

For fully opaque d (the common case: the accumulator is opaque wherever anything has been drawn) and `s'_a = o`, this reduces to `C = o·B(S, D) + (1 − o)·D` — opacity is a lerp between "no layer" and "fully blended layer", which is what operators expect.

| Mode | `B(S,D)` / formula (premultiplied where given directly) | Notes |
|---|---|---|
| **Normal** (alpha/over) | `C = s'_c + d_c·(1 − s'_a)` | Porter-Duff over |
| **Add** | `C = d_c + s'_c` (A = union) | default for new tracks; physically correct for light; may exceed 1 (headroom) |
| **Screen** | `B = S + D − S·D` on HDR-split values (§5.4) | soft add; never exceeds max(S,D,1) |
| **Multiply** | `B = S·D` | darkens; useful for colour gels and textures as filters |
| **Max / Lighten** | `B = max(S, D)` | black is transparent; never brighter than the brightest layer |
| **Min / Darken** | `B = min(S, D)` | |
| **Subtract** | `C = max(d_c − s'_c, 0)`, `A = d_a` | uses premultiplied `s'` so opacity scales the subtraction |
| **Difference** | `B = |S − D|` | |
| **Overlay** | `B = D ≤ 0.5 ? 2·S·D : 1 − 2·(1 − S)·(1 − D)` on HDR-split values | |
| **Mask** (luma mask) | `C = d_c · (1 − o + o·m)`, `A = d_a · (1 − o + o·m)`, `m = clamp(luma(s_c), 0, 1)` on the premultiplied, pre-gain source (so transparent areas mask out) | the strip itself is invisible; its brightness reveals the layers below. Variant **InverseMask** uses `1 − m`. Variant **AlphaMask** uses `m = s_a`. |
| **HTP** | `C = max(d_c, s'_c)` per channel, `A = max(d_a, s'_a)` | "highest takes precedence", ignores alpha coverage semantics; for opaque frames equal to Max. Used for DMX intensity-like data (§5.6). |
| **LTP** | `C = s'_a > 0 ? s'_c + d_c·(1 − s'_a) : d_c` | equal to Normal except fully transparent pixels never overwrite; listed for DMX parity |
| Soft light, Hard light, Exclusion, Hue, Saturation, Color, Luminosity | as defined in 02 §15.5 (`lux-render::blend`) | available in the mixer; M3 |

`luma(c) = 0.2126 R + 0.7152 G + 0.0722 B + k_w · W` with `k_w = 1.0` (W in calibrated-white units; VERIFY with 04 that calibrated white has luminance 1 relative to R+G+B white).

### 5.4 HDR handling for display-referred formulas

Screen and Overlay are defined on [0,1]. For HDR values we split: `S = S₁ + Sₑ` with `S₁ = min(S, 1)`, `Sₑ = S − S₁` (same for D); compute `B(S₁, D₁)` and add back `max(Sₑ, Dₑ)` (Screen, Overlay) — agrees with 02 §15.5 ("clamped to [0,1] per channel with the HDR excess added back"). Documented in node/mixer help.

### 5.5 Worked golden values (also used by tests, §19.1)

d opaque `(0.2, 0.4, 0.6, W 0.0, α 1)`; s straight colour `(1.0, 0.0, 0.5, W 0.0)` at α 1, `o = 0.5`, `i = 1` → `s' = (0.5, 0, 0.25, 0, α 0.5)`.

| Mode | Result RGB (W = 0, α = 1) |
|---|---|
| Normal | `(0.5+0.1, 0+0.2, 0.25+0.3)` = **(0.60, 0.20, 0.55)** |
| Add | **(0.70, 0.40, 0.85)** |
| Max | `0.5·max(S,D) + 0.5·D` = `0.5·(1,0.4,0.6) + (0.1,0.2,0.3)` = **(0.60, 0.40, 0.60)** |
| Min | `0.5·(0.2,0,0.5) + (0.1,0.2,0.3)` = **(0.20, 0.20, 0.55)** |
| Multiply | `0.5·(0.2,0,0.3) + (0.1,0.2,0.3)` = **(0.20, 0.20, 0.45)** |
| Screen | `B = (1, 0.4, 0.8)` → **(0.60, 0.40, 0.70)** |
| Subtract | `(max(0.2−0.5,0), 0.4, max(0.6−0.25,0))` = **(0.00, 0.40, 0.35)** |
| Difference | `B = (0.8, 0.4, 0.1)` → **(0.50, 0.40, 0.35)** |
| HTP | `max(d, s')` = **(0.50, 0.40, 0.60)** |

### 5.6 HTP for DMX channels

Two places where HTP/LTP matter:

1. **Pixel colour of DMX colour cells** (pixel bars, RGBW pars): they are normal pixels in the PixelTable (03 K10); tracks use Max/HTP blend if the operator wants console-like behaviour.
2. **Non-colour fixture attributes** (dimmer, strobe channel, …) in the 03 `ChannelTable`, `AttrSource::Param`: each attribute is one slot. Until the M6 attribute plane (03 SC-03-4), multiple performers' contributions to one attribute merge through the **modulation stack** with a per-attribute merge policy:

```rust
pub enum AttrMerge { Htp, Ltp }   // from Attribute class: intensity-like → Htp, others → Ltp (03 provides class)
```

* `Htp`: `resolved = max(base, each route's contribution)` — implemented as modulation route mode `ModMode::Max` (§12.3).
* `Ltp`: the most recent writer wins: the slot's live value carries `last_change_frame` (01 SlotState) and `Replace` routes are ordered by their source's last-change frame.
* M6: the Frame gets an attribute plane; tracks contribute attribute values and the mixer merges them per strip with `AttrMerge` instead of the colour blend mode. (Op `CompositeAttrs`, out of scope until M6.)

### 5.7 Numeric rules

* Kernels are branch-free per pixel; NaN/Inf cannot arise from these formulas given sanitized inputs (02 sanitize epilogue) except straight-colour division, which is avoided by using the premultiplied forms directly (Normal, Add, Subtract, HTP, LTP, Mask) or computing `B` with `S = s'_c / max(s'_a, 1e-6)` and multiplying back by `s'_a` (other modes).
* The master output is sanitized again (`MasterOut` epilogue) before the colour pipeline.
* CPU path: f32 SoA planes, `wide::f32x8`, 256-pixel blocks, parallel over blocks on the render pool for N > 32 k.

---

## 6. Scope, inserts, sends & returns, metering

### 6.1 Track scope (Selection mask)

* `TrackScope.selection` is resolved at compile to a `PixelSet` (03) plus, if `feather_m > 0`, a per-pixel `f16` mask computed from 03's precomputed boundary distance (`mask = smoothstep(0, feather, dist_inside)`). Stored as a per-scope mask buffer (1 B/px u8 or f16 on GPU; shared between tracks with an identical `SelectionKey` and feather).
* Effects of the scope:
  1. **Domain:** graphs of clips on this track are compiled with `domain = selection ∩ graph domain` (02 kernels write only domain pixels — saves work).
  2. **Canvas default:** `scope.canvas` becomes the graph's default canvas when the graph does not set one (02 §4.1 `GraphSettings.default_canvas = None`).
  3. **Mask:** the track output is multiplied by the mask (colour and α, premultiplied ⇒ one multiply per channel) — guarantees nothing leaks outside the scope even from canvas projections or inserts (inserts like blur can spread light outside; the mask is applied *after* inserts by default; option `scope_stage: PreInserts | PostInserts` default PostInserts).
* An empty selection compiles to a track that contributes nothing + diagnostic `W05-SCOPE-EMPTY`.
* Group scope intersects with children's scopes (the group mask multiplies the composite).
* Surfaces (projector textures inside a Frame) are **not** masked by pixel scopes; a scope may list surfaces explicitly (`SelectionExpr` surface terms if 03 supports them; else `TrackScope.surfaces: Option<Vec<SurfaceId>>`). VERIFY with 03.

### 6.2 Insert FX chains

* Each insert is a 02 `GraphKind::Effect` instance (`GraphOwner::Insert { owner, insert }`), in order.
* Bypass (live bool) skips evaluation entirely (the instance is not run; state freezes; on un-bypass, `discontinuity = true`).
* Dry/wet `mix`: `out = lerp(in, fx(in), mix)` in premultiplied linear (fused into the insert's output or a separate cheap kernel). `mix = 0` is equivalent to bypass but keeps the effect running (useful for feedback/trails that should be "warm" when faded in).
* Faulted insert (02 `ErrorPolicy::Bypass` for FX nodes) ⇒ passes input through.
* Ping-pong between two scratch buffers; no allocation.
* Master and bus inserts are identical in mechanics. Master inserts run *before* grand master intensity and the safety limiter.

### 6.3 Sends and return buses

* `SendTap::Pre`: taps after scope + inserts, **before** the gain stage — independent of opacity, intensity and crossfader. **Mute and solo silence pre sends too** (lighting operators expect a muted track to vanish completely; differs from some DAWs — §23 Q4).
* `SendTap::Post`: taps the gained frame (fused into `Composite`).
* Accumulation into the bus input per `BusInputMode`:
  * `Add` (default): `in += amount · src` (premultiplied add; α union).
  * `Max`: per-channel max of `amount·src`.
  * `Over`: Normal-over in send order (track order).
* A bus with no incoming non-zero sends this frame is skipped (empty flag).
* Typical uses: a "Strobe FX" return with a strobe insert fed by several tracks; a "Trails" return with feedback; a "Mirror" return.

### 6.4 Metering

* Per strip: mean luminance and peak luminance of the post-gain frame (what the strip contributes), plus master pre-/post-limiter. `MeterBlock` in `Readback` (01 §5.6):

```rust
pub struct MeterBlock {
    pub strips: Box<[StripMeter]>,       // preallocated per epoch
    pub master_pre: StripMeter, pub master_post: StripMeter,
    pub limiter: LimiterMeter,           // engaged zones bitset, max gain reduction
    pub psu: Box<[f32]>,                 // filled by 04 (power estimate)
}
#[derive(Copy, Clone, Default)] pub struct StripMeter { pub mean: f32, pub peak: f32, pub color_avg: [f16; 3] }
```

* GPU: meter reductions are fused into `Composite` via workgroup partial sums into a meter buffer, read back with the 01 §8.4 ring (1–2 frames latency, fine for UI). CPU: computed inline (one extra add per pixel, ~2 % cost; disable with `meters.enabled=false` on SBCs).
* `color_avg` drives the glowing clip/track chips in Studio (spine §16).

---

## 7. Crossfader, decks, auto-change / auto-pilot

### 7.1 Crossfader

```rust
pub struct CrossfaderSettings {
    pub curve: XfadeCurve,        // /master/xfade_curve (live enum)
    pub sharpness: f32,           // /master/xfade_sharpness [1, 50] for Shaped
    pub reverse: bool,            // "hamster" switch
    pub apply: XfadeApply,        // Opacity (default) | Intensity
}
pub enum XfadeCurve { Linear, DipFree, EqualPower, Cut, Shaped }
pub enum XfadeApply { Opacity, Intensity }
```

Position `x ∈ [0,1]` (`/master/crossfader`, live; 0 = full A). Gains (`gA` for A-assigned strips, `gB` for B; `Thru` = 1):

| Curve | gA(x) | gB(x) | At x = 0.5 (A+B) |
|---|---|---|---|
| Linear (constant sum) | `1 − x` | `x` | 0.5 + 0.5 = 1.0 (constant light for identical content under Add) |
| DipFree | `min(1, 2(1 − x))` | `min(1, 2x)` | 1 + 1 |
| EqualPower | `cos(xπ/2)` | `sin(xπ/2)` | 0.707 + 0.707 (≈ +41 % light for identical content; perceptually smoother for different content) |
| Cut | `x < 1 − w ? 1 : (1 − x)/w` | `x > w ? 1 : x/w` with `w = 0.04` | 1 + 1 |
| Shaped(k) | `clamp(k(1 − x), 0, 1)` | `clamp(kx, 0, 1)`, `k = sharpness` | k = 1 ⇒ Linear, k = 2 ⇒ DipFree, k ≥ 25 ⇒ Cut |

* `reverse` swaps `x → 1 − x`.
* The crossfader is a normal live param: mappable, modulatable (an LFO on the crossfader = auto-fade), automatable.
* Applies to tracks **and** buses (bus `xfade` assignment), so FX returns can follow a deck.
* Crossfader moves are smoothed with the param's dezipper (`smoothing_ms` default 10 ms from `ParamMeta`; 0 for `Cut` curve so scratch cuts are instant).

### 7.2 Deck semantics

For a correct constant-light crossfade between decks, deck tracks blend with **Add** (or Max). With Normal blend on Deck B, `out = gB·B + (1 − gB)·gA·A`, which is not constant-sum; the deck preset therefore sets Add and the Studio warns (`W05-XFADE-NORMAL`) when an A/B-assigned track uses Normal blend.

### 7.3 Deck layout preset (Jinx/Glediator style)

`MixerCommand::ApplyLayoutPreset { preset: LayoutPreset::Decks(DeckPresetOptions) }` expands into ordinary commands in one undo batch:

```rust
pub struct DeckPresetOptions {
    pub bank_size: u16,              // clip slots per deck (default 16 = Jinx-like effect bank)
    pub with_fx_rack: bool,          // master FX rack (default true)
    pub fx: Vec<FxRackEntry>,        // default: strobe, mirror, kaleido, hue rotate, invert, trails, blur, colorize
    pub per_deck_fx: u8,             // inserts per deck (default 2, bypassed)
    pub mapping_template: Option<ProfileTemplateRef>, // e.g. "apc-mini-mk2/decks"
    pub auto_pilot: bool,
}
```

Result:

| Created | Configuration |
|---|---|
| Track "Deck A" | Content, `xfade = A`, blend Add, `bank_size` slots (scenes created if fewer), transition Cut, per-deck inserts bypassed |
| Track "Deck B" | same, `xfade = B` |
| Master FX rack | master inserts from `fx`, all `bypass = true`; each insert's bypass exposed as a pad target ("FX buttons", momentary or toggle per mapping) |
| Crossfader | Linear curve; mapped to the controller's crossfader/fader if template given |
| Auto-pilot | `AutoChangeSpec` on the deck pair (§7.4), disabled until toggled |
| Session layout hint | `ui.layout = "decks"` → 07 shows two big deck columns + crossfader + FX pads instead of the full grid |

Nothing in the engine is deck-specific: decks are two tracks with crossfader assignment. Additional decks (C/D) are just more tracks assigned A/B/Thru.

### 7.4 Auto-change / auto-pilot

Two forms, one state machine:

* **Track auto-change:** periodically launches the next clip on a single track (using the track's transition).
* **Deck auto-pilot:** loads the next clip into the *inactive* deck, then animates the crossfader to it (Jinx "auto change", made beat-aware).

```rust
pub struct AutoChangeSpec {
    pub target: AutoTarget,             // Track(TrackId) | Decks { a: TrackId, b: TrackId }
    pub every: ChangeInterval,          // Bars(n) | Beats(f64) | Seconds(f64) | Phrase { bars: u8 /*16/32*/ } | OnAudio(AudioTrigger)
    pub fade: Duration2,                // crossfader / transition duration, e.g. Beats(8)
    pub policy: PickPolicy,             // Sequential | Random { no_repeat: u8 } | Weighted | EnergyMatch
    pub candidates: CandidateSet,       // AllInTrack | Tags(SmallVec<..>) | Slots(Range)
    pub manual_hold: Duration2,         // suspend after manual intervention, default Bars(8)
    pub xfade_curve: Option<XfadeCurve>,
}
pub enum AudioTrigger { EnergyChange { threshold: f32 }, Break { min_beats: f32 } /* low energy for N beats */ }
```

Runs **on Render** at the end of step 2 (01 §8.1 normative order: after the transport events/advance and arrangement steps 1a–1c and after launch scheduling, before step 3 modulation): cheap decisions, exact beat timing, survives a busy Control thread. Randomness from a per-project seeded `SplitMix64` (deterministic in tests).

```
             toggle on                                  boundary reached
   Off ───────────────────► Armed{next_change_beat} ───────────────────► Loading
    ▲                         ▲      │ manual touch                         │ launch candidate on inactive deck
    │ toggle off (any state)  │      ▼                                      │ at boundary (quantized, legato off)
    │                         │   Suspended{until_beat} ──timeout──► Armed  ▼
    │                         │                                          Fading{start_beat, from_x, to_x}
    │                         └─────────── fade done: swap active deck ◄────┘  (writes crossfader live slot,
    │                                                                            SourceTag::AutoPilot)
```

* **Manual touch detection:** any `SetSlot` on the crossfader slot with source ≠ `SourceTag::AutoPilot` (`SourceTag` is defined once in 01 §5.3, ERRATA E11), or a manual clip launch on either deck ⇒ `Suspended{until = now + manual_hold}`. During `Fading`, a manual crossfader touch cancels the fade and leaves the crossfader where the performer put it.
* **Loading readiness:** if the candidate's graph is not `Ready` (02 `GraphCompileState`) at the boundary, pick the next candidate; after 3 failures, skip this change (`RtEvent::AutoPilotSkipped`).
* `EnergyMatch`: choose the candidate whose `Clip.energy` is closest to the current smoothed audio energy (`AudioFeatures.energy`, §14). The M5 co-pilot (08) replaces/extends this policy by issuing launches via the API; auto-pilot then just stays `Suspended` while co-pilot is active.
* `Phrase{bars}` boundaries are multiples of `bars × beats_per_bar` on the transport beat timeline (aligned with Link quantum if Link is on).

---

## 8. Tempo inputs: tap tempo, nudge, Ableton Link, MIDI clock, AudioFollow

### 8.0 Ownership (ERRATA E1, SC-06-1)

There is **one** transport. `06` §7.2 defines the single `TransportState` (in `RtState`, single writer Render) and `TransportSnapshot`, the single `TransportSource` enum, and §7.3 the full `TransportOp`; 06 §7.4 holds the one stop-semantics table for session and arrangement tracks. Transport events are drained at 01 §8.1 step 1a and the advance runs at step 1b, so a `Locate`/`Play` lands in the same tick (ERRATA E19).

05 owns only the **input semantics** that feed that state: tap tempo, nudge, Ableton Link, MIDI clock in/out, AudioFollow, source arbitration and the flywheel. 05 code calls 06's accessors (`beat_at(t)`, `set_bpm_at(t, bpm)`, `bpm_eff()`, `time_sig`, …) and never declares a second transport struct. This section is the normative behaviour of those inputs; the field layout is 06's.

### 8.1 Time model and the fields 06's `TransportState` absorbs from 05

* **Show time** (`fx.time.show_t`) always runs (engine monotonic, 01 §4). Clips with `TimeBase::Seconds` and free-running modulators use it.
* **Beat time** (`Beats`, quarter notes, f64) advances only while the transport plays (or always, in install mode: `transport.always_play = true`).
* Beat time is defined by an **anchor** (piecewise linear), so tempo changes never make it jump.

Per ERRATA E1, 06 §7.2 `TransportState` carries the following fields with the semantics given here (05 specifies the sub-state types `TapState`, `LinkRt`, `MidiClockRt` and `SourceState`; 06 embeds them):

| Field / accessor (in 06 `TransportState`) | 05 semantics |
|---|---|
| `anchor_beat: f64`, `anchor_mono: MonoNs` | beat anchor: `beat(t) = anchor_beat + (t − anchor_mono)·bpm_eff/60e9` while playing; `anchor_beat` while stopped |
| `bpm` (nominal, [20, 999]) and `nudge: f32` | `bpm_eff() = bpm · (1 + nudge)`; nudge is a temporary rate offset (e.g. ±0.04 while a nudge button is held) and never changes `bpm` |
| `time_sig: TimeSig` (05 §3.4 type) | bar length for quantization and the Link quantum |
| `beat_at(t: MonoNs) -> f64` | the formula above; used by tap alignment and by the launch scheduler (§9.3) through `TransportSnapshot::beat_at()` |
| `set_bpm_at(t, bpm)` | re-anchor at `t` (`anchor_beat = beat_at(t)`, `anchor_mono = t`), then apply the clamped tempo — beat stays continuous |
| `beat_at_wire: f64` | beat at `frame_time + output_latency` (for beat-locked looks, §14.6) |
| `tap: TapState` | §8.4 |
| `link: LinkRt` | last `LinkSnapshot`, `ClockMap`, slew state (§8.5) |
| `midi_clock: MidiClockRt` | last `MidiClockSnapshot`, lock state (§8.6) |
| `source_state: SourceState` | `Locked | Flywheel { since } | Unavailable` (§8.2) |

Reference semantics of the beat accessors (normative; the implementation lives in 06's `impl TransportState`):

```rust
// semantics only — 06 §7.2 owns the struct and the impl
#[inline] fn bpm_eff(&self) -> f64 { self.bpm * (1.0 + self.nudge as f64) }
#[inline] fn beat_at(&self, t: MonoNs) -> f64 {
    if !self.is_playing() { return self.anchor_beat; }
    self.anchor_beat + (t.0 as f64 - self.anchor_mono.0 as f64) * self.bpm_eff() / 60e9
}
fn set_bpm_at(&mut self, t: MonoNs, bpm: f64) {
    self.anchor_beat = self.beat_at(t); self.anchor_mono = t; self.bpm = bpm.clamp(20.0, 999.0);
}
```

**Invariant T1:** while playing and with no explicit relocate/loop jump, `beat` at successive frames is non-decreasing and continuous (|Δbeat − dt·bpm/60| < 1e-9 except during slew corrections, bounded by `max_slew`). Property-tested (§19.3) against 06's implementation.

### 8.2 Tempo sources and arbitration

The source enum is 06's single `TransportSource` = {`Internal`, `AudioFollow`, `AudioRef`, `Link`, `MidiClock`, `Timecode(kind)`} (ERRATA E1). 05 defines the behaviour of the tempo-input sources:

| `TransportSource` | Meaning | Owner of semantics |
|---|---|---|
| `Internal` | manual BPM / tap / scene tempo (or the 06 tempo map when following it) | 05 (session tempo), 06 (tempo map) |
| `Link` | Ableton Link session | 05 |
| `MidiClock` | external MIDI clock (24 ppqn) — follower | 05 |
| `AudioFollow` | BPM + phase from the audio beat tracker (§14) | 05 |
| `AudioRef` | audio-reference playback clock | 06 |
| `Timecode(kind)` | arrangement chases LTC/MTC/Art-Net TC/FPP through the tempo map | 06 |

Exactly one source is active (`/transport/tempo_source`, live enum; default Internal). Behaviour when the configured source is unavailable:

| Configured | Unavailable when | Fallback behaviour |
|---|---|---|
| Link | Link disabled or zero peers | **Keep running** at last tempo (Link itself is fine with zero peers: it is still the session timeline; we stay on Link) |
| MidiClock | no clock pulses for 500 ms | **Flywheel**: continue at last measured tempo, `source_state = Flywheel`; resume locking when pulses return (phase slewed) |
| AudioFollow | beat confidence < `follow.min_conf` (default 0.5) for 4 s, or audio stale | Flywheel at last confident tempo; phase held |
| Timecode / AudioRef | TC lost / audio stopped | 06 rule (§12.6: freewheel N frames, then stop or continue) |

Flywheel is a first-class state because a light show must never stop just because a cable fell out.

### 8.3 Transport operations — 05's part

`TransportOp` is defined once in 06 §7.3 (01 §5.4 references it). 06 defines `Play{from}`, `Stop`, `Continue`, `Locate(LocateTarget)`, loop/punch/record/source/chase ops and the state machine; 05 owns the semantics of `SetBpm`, `TapTempo` and `Nudge`, the Link-specific behaviour of `Play`/`Stop`/`Locate`, and the rules for **session tracks** that 06 §7.4's stop table includes:

| Op | 05 semantics |
|---|---|
| `Play` (session part) | Session clips that are playing keep their *relative* phase (they are re-based: `clip.launch_beat -= old_beat` so clip_beat continues). With Link start/stop sync on, `is_playing = true` is requested on the Link session and applied at the next quantum boundary (Link semantics). |
| `Stop` (session part) | Beat time freezes (06). Session clips **keep running in show time** (lights never freeze because the transport stopped) unless `transport.stop_stops_clips = true` (default false; Ableton-like behaviour for arrangement work). Pending quantized launches stay pending until play, unless `launch_starts_transport`. Arrangement tracks follow 06's `arrangement_stop` policy; both rules are tabulated in 06 §7.4. |
| `Locate` (Link mode) | 06 re-anchors and sets `discontinuity` (02 nodes reset accumulators per `seek_policy`). In Link mode, a locate is a local phase offset request: `RequestBeatAt{beat, at, quantum}` on `link_cmd_rt` (VERIFY rusty_link name for `request_beat_at_time`), which Link honours only if no peers are playing; otherwise we keep the shared phase and only shift the *arrangement* offset. |
| `SetBpm(v)` | Internal: `set_bpm_at(frame_time, v)`. Link: request a tempo change on the Link session (`link_cmd_ctl` `SetTempo`, propagates to peers). MidiClock/AudioFollow: rejected with `E05-TEMPO-SLAVED` (UI shows "tempo follows <source>"). |
| `Nudge{dir, amount}` | While held: `nudge = ±amount` (default 4 %). On release: 0. Nudge does not change `bpm`. In Link mode nudge is local only (VERIFY that local rate deviations re-converge with Link; we instead implement nudge in Link mode as a series of small `RequestBeatAt` phase shifts). |
| `TapTempo` | §8.4 |

### 8.4 Tap tempo

```text
TapState { taps: [MonoNs; 8], n: u8, last: MonoNs }      // embedded in 06 TransportState.tap

on tap(t):                                  // t = input timestamp from IO (MIDI/OSC/key), not frame time
    if n > 0 and (t − last > 2.0 s  or  t − last > 2.5 × current_interval): n = 0      // reset
    push t (ring of 8); last = t
    if n < 2: return                         // need ≥ 2 taps (1 interval) — BPM shown as "…"
    intervals = diffs of taps (≤ 7)
    med = median(intervals)
    keep = intervals where |iv − med| ≤ 0.25·med  // outlier rejection (double/missed taps)
    if keep.len() < 1: return
    period = mean(keep); bpm = 60 / period, clamped to [40, 300]; snap to 0.1 BPM if within 0.05
    if n ≥ 3 (≥ 2 intervals): apply tempo (source Internal → set_bpm_at; Link → request tempo)
    if tap.align_phase (default true) and n ≥ 4:
        // the last tap is a beat: shift phase so that beat_at(t) is an integer
        err = round(beat_at(t)) − beat_at(t)              // ∈ [−0.5, 0.5]
        schedule phase slew of err beats over 1 beat (no discontinuity) — or Link RequestBeatAt
    if tap.downbeat_mode and this is the first tap of a new sequence: mark it bar start (err to next bar multiple)
```

Timestamps come from the IO thread's arrival `MonoNs` (MIDI: `midir` timestamp mapped to mono), not frame times, so tap accuracy is not limited to the 16.7 ms frame grid. Tap events arrive as `ControlEvent::Transport` and are applied at step 1a (01 §8.1).

### 8.5 Ableton Link (M2)

* Library: `rusty_link` (Rust bindings to Link's C extension `abl_link`). VERIFY exact crate API names; the semantics used below are Link's documented model: a shared **timeline** (tempo + beat↔time mapping), **phase** relative to a **quantum**, and optional **start/stop sync**.
* **Link thread** (01 §3.1, SC-05-10): owns the `AblLink` instance. Every 2 ms (500 Hz) it captures the *app* session state (not RT-safe; fine on this thread) and publishes on `link_state` (C18):

```rust
#[derive(Copy, Clone)]
pub struct LinkSnapshot {
    pub captured_at: MonoNs,       // engine mono at capture
    pub link_micros: i64,          // Link clock at capture (Link's `clock_micros`)
    pub tempo: f64,
    pub beat_at_capture: f64,      // session beat at link_micros for our quantum
    pub quantum: f64,              // = beats per bar of our time signature
    pub is_playing: bool,          // only meaningful with start/stop sync
    pub num_peers: u32,
    pub enabled: bool,
}
```

* **Clock mapping:** Link's clock (`clock_micros`) is monotonic but may not equal our `MonoNs` source (01 §4.2 VERIFY). The Link thread maintains a `ClockMap` from paired samples `(link_micros, MonoNs)` taken back-to-back (min-RTT filtering over the last 32 pairs).
* **Render use** (inside 06's step-1b advance, state in `TransportState.link: LinkRt`): `beat_at(t) = snap.beat_at_capture + (map(t) − snap.link_micros)·tempo/60e6`, i.e. linear extrapolation from the latest snapshot (tempo is piecewise constant). When a new snapshot differs from extrapolation by > 0.002 beats (tempo change by a peer), Render **slews** to it over `link.slew_beats` (default 0.25 beats) unless the error exceeds 0.25 beats (then it steps and sets `discontinuity`).
* **Requests to the Link thread** go over two SPSC rings, one per producer (ERRATA E20): `link_cmd_rt` (C33, Render → Link: `RequestBeatAt{beat, at, quantum}`, `SetPlaying{bool, at}`, and the Lead-policy tempo/phase publication of 06 §7.7) and `link_cmd_ctl` (C34, Control → Link: `SetTempo{bpm, at}`, `Enable(bool)`, `StartStopSync(bool)`), capacity 64 each. The Link thread commits via app session state.
* **Quantum:** `quantum = time_sig.num · 4 / time_sig.den` (bar length). Launch quantization uses the Link-aligned beat timeline, so a `Bars(1)` launch lands on the same downbeat as Ableton Live peers with the same quantum. Quantization grids larger than the quantum (2/4/8 bars) are aligned to multiples of `n·quantum` on the *session beat timeline* — Link only guarantees phase within one quantum, so two apps may disagree about "which bar of 4" unless their beat counts agree (they do when both joined with the same beat origin; VERIFY in Live interop testing). Option `link.big_quantum = 4 bars` uses `quantum = 16` for phase alignment when all peers are LuxGraph or set equally.
* **Start/stop sync** (`link.start_stop_sync`, default **off** for lighting — a DJ stopping Live should not stop lights): when on, `Play/Stop` are proposed to the session and applied at the next quantum boundary when observed.
* **Latency compensation:** we evaluate the Link beat at the frame's *wire* time (`frame_time + output_latency`, §14.6) for `beat_at_wire`, so beat-locked looks hit when Live's audio hits (Live already compensates its own output latency against the Link timeline; VERIFY).
* Link disabled ⇒ `TransportSource::Internal` continues seamlessly from the last tempo/phase.
* Interaction with the arrangement tempo map (Lead/Follow policy) is 06 §7.7.

### 8.6 MIDI clock in/out (M4)

* **In:** 0xF8 timing clock (24 PPQN), 0xFA Start, 0xFB Continue, 0xFC Stop, 0xF2 Song Position Pointer (14-bit, in MIDI beats = 16th notes = 6 clocks). The IO thread timestamps each 0xF8, fits tempo with a 2nd-order PLL over the last 48 pulses (2 beats), jitter-robust (median of 24-pulse intervals for lock-in), and publishes `MidiClockSnapshot { bpm, beat_at, locked }` on `midi_clock` (C36), consumed in 06's step-1b advance (`TransportState.midi_clock: MidiClockRt`).
* **Out:** a dedicated timer on the IO thread sends 0xF8 at `bpm·24/60` Hz extrapolated from 06's `TransportClock` (`transport_clock`, C22, published by Render each tick), with `midi_clock_out.offset_ms` latency compensation. Start/Stop/SPP follow transport. MIDI is not an output socket, so this stays on IO (01 T2 / SC-04-5 concern UDP output sockets only). VERIFY achievable jitter on each OS (target < 1 ms).

---

## 9. Session view: clips, slots, scenes, launch scheduling

### 9.1 Runtime state (fixed capacity, in `RtState.session`)

```rust
pub struct SessionState {
    pub tracks: Box<[TrackPlay]>,          // one per content track (dense idx), preallocated by Compiler
    pub scene_pending: Option<PendingScene>,
    pub autopilot: Box<[AutoPilotRt]>,     // one per AutoChangeSpec
    pub cue: CuePlayerRt,                  // §15
    pub back_to_arr_pending: Option<Beats>,// §11
}

pub struct TrackPlay {
    pub source: PlaySource,                // Session | Arrangement (§11)
    pub inst: [Option<ClipInstance>; 2],   // [current, outgoing] (§10.5)
    pub held: HeldFrame,                   // snapshot buffer state for interrupted transitions
    pub pending: Option<PendingLaunch>,
    pub gate_held: Option<GateRef>,        // which input holds a Gate/Repeat clip
    pub last_launched_slot: Option<u16>,   // for follow actions "Next/Previous"
}

#[derive(Copy, Clone)]
pub struct ClipInstance {
    pub clip: u32,                         // dense clip idx in this epoch
    pub program_instance: u32,             // 02 ProgramInstance idx
    pub voice: u8,                         // 02 GraphOwner::Clip{track, clip, voice} (ERRATA E9): 0 normally; 1 when the
                                           // other instance on this track (or a timeline placement, 06 §6.3) already uses
                                           // voice 0 of the same clip (A→A retrigger/crossfade)
    pub launch_beat: f64,                  // beat of the (quantized) launch boundary
    pub launch_mono: MonoNs,               // engine time of the boundary
    pub offset: f64,                       // start offset (legato/start_offset), in clip time base
    pub velocity: f32,
    pub phase: InstPhase,                  // FadingIn{start,dur} | Playing | FadingOut{start,dur} | Transition{…}
    pub loops_done: u32,
    pub follow_due: Option<f64>,           // beat (or mono for Seconds) when follow action fires
}

#[derive(Copy, Clone)]
pub struct PendingLaunch {
    pub kind: PendingKind,                 // Launch{clip, velocity} | Stop | StopAndBackToArr
    pub at_beat: f64,                      // NaN when Quantize::None (next frame)
    pub requested_mono: MonoNs,
    pub source: SourceTag,                 // 01 §5.3 (single definition, ERRATA E11)
    pub legato: bool,
    pub transition: Option<TransitionRef>, // scene override
}
```

All capacities are fixed at compile (number of tracks, clips); `SessionRemap` (01 §7.6) maps old dense indices to new by `ClipId`/`TrackId` at swap.

### 9.2 Launch request path

```
Pad press (MIDI) ─► IO: MappingTable → Action::LaunchSlot{track_idx, slot} ─► ControlEvent::Clip(ClipEvent) ─► Render
API clip.launch ─► Control: resolve ids → indices (current epoch) ───────────► ControlEvent::Clip(ClipEvent) ─► Render
```

```rust
#[derive(Copy, Clone)]
pub struct ClipEvent {                     // concrete definition of 01's ControlEvent::Clip payload. `ClipEvent` names
                                           // only this control payload; 02's graph lifecycle events are
                                           // NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop} (ERRATA E10)
    pub kind: ClipEventKind,
    pub track: u16, pub slot: u16,         // dense indices in `epoch`
    pub quant: QuantOverride,              // UseClip | Force(Quantize) | Now
    pub velocity: f32,                     // 0..1 (1 if not velocity-sensitive)
    pub ts: MonoNs,                        // input arrival time (for late-grace)
    pub source: SourceTag,
    pub gate_id: u32,                      // identifies the physical control (for Gate/Repeat release)
    pub epoch: Epoch,
}
pub enum ClipEventKind { Press, Release, StopTrack, StopAll, LaunchScene, BackToArrangement }
```

The API's `clip.launch` returns `scheduled_at_beats` computed by Control from the readback transport state (best-effort prediction; the authoritative schedule is Render's and is confirmed by `RtEvent::ClipQueued{at_beat}`).

### 9.3 Quantized scheduling algorithm

```text
fn schedule(ev, snapshot: &TransportSnapshot /* 06 §7.2 */, settings) -> f64 /* at_beat or NaN */:
    q = effective_quantize(ev.quant, clip.launch.quantize, track.launch_quantize, settings.global_quantize)
    playing = snapshot.is_playing()                // 06 accessor (PlayState Playing or Chasing)
    if q == None or !playing && !settings.launch_starts_transport && !install_mode: return NaN  // next frame
    if !playing: start transport now (Play, applied through 06), beat origin 0 → boundary = 0 → launch this frame
    g = q.grid_beats(snapshot.time_sig)
    b_in = snapshot.beat_at(ev.ts)                 // beat when the performer pressed, not when we processed it
    prev = floor(b_in / g) * g
    if b_in − prev <= settings.late_grace and prev >= last_boundary_consumed[track]:
        return prev                                // late hit: launch "on the beat that just passed"
    return prev + g
```

* **Late grace** (default 1/16 beat ≈ 117 ms at 128 BPM): a pad hit slightly after the downbeat launches *as if* on the downbeat; the clip starts with `clip_beat = beat_now − prev` (phase-correct, no visible lag apart from the first frame). Set to 0 for strict Ableton behaviour.
* **Execution:** at step 2 of each tick (after 06's transport steps 1a–1b and arrangement step 1c, 01 §8.1), for each track with `pending.at_beat ≤ beat_at_frame_end` (the frame interval `[beat(t_k), beat(t_{k+1}))` contains the boundary) the launch executes in this frame. Sub-frame offset: the instance's `clip_beat` at this frame is `beat_frame − at_beat` (may be slightly positive) — clip animation is exactly phase-locked to the grid even though the visual start is quantized to the frame grid.
* **Tempo changes while pending:** the boundary is stored in *beats*, so it moves with tempo automatically.
* **Re-press while pending:** replaces the pending launch (latest wins). Pressing the *same* pending clip again with `quant = Now` (double-tap within 300 ms, configurable) forces an immediate launch ("launch now" for long quantization such as 8 bars).
* **Countdown:** readback exposes `pending.at_beat − beat` per track so UI/controllers can blink in time (07; controller LED blink rate = quantization grid).

### 9.4 Scenes

Launching scene `s` (`ClipEventKind::LaunchScene`):

1. For every content track: slot `(t, s)` holds a clip ⇒ pending launch of that clip; empty slot with `has_stop` ⇒ pending stop; empty slot without stop ⇒ no change.
2. Group tracks: no own clips; the group's scene cell in the UI launches the scene restricted to its descendants (`LaunchScene { restrict: Some(group) }`).
3. Quantization: `scene.quantize` if set, else global (per-clip overrides are ignored for scene launches so the whole row lands together — Ableton-like; VERIFY).
4. Scene tempo/time signature apply at the same boundary (re-anchor at that beat).
5. Scene transition (if set) overrides each track's transition for this launch.
6. `RtEvent::SceneLaunched{scene, at_beat}`; scene follow actions start counting (§10.4).

`StopAll` stops every track at global stop quantization with each track's fade-out.

### 9.5 Graph readiness at launch

02 provides `GraphCompileState::{Ready, Pending, Failed}` per instance and allocates persistent state lazily on **arm** (02 §24 Q6).

* When a launch is *scheduled* (pending), Render emits `RtEvent::ArmRequest{clip}` so Control/02 can allocate state ahead of the boundary.
* At the boundary, if the instance is `Pending` and `wait_for_ready` applies (default: show mode yes, edit mode no): the launch slides to the next grid boundary (max 4 slides, then launches anyway and renders black until ready); `RtEvent::LaunchDelayed`. In edit mode: launch on time and render black until ready (fast iteration).
* `Failed` ⇒ launch proceeds, instance renders black (principle 3), slot LED shows an error colour.

---

## 10. Launch modes, legato, follow actions, transitions, stop

### 10.1 Launch modes (Ableton semantics)

| Mode | Press | Release | Press while playing |
|---|---|---|---|
| **Trigger** | schedule launch | ignored | relaunch per `retrigger` |
| **Gate** | schedule launch | schedule stop (stop quantize) — if released before the launch boundary, the pending launch is cancelled | n/a (held) |
| **Toggle** | schedule launch | ignored | schedule stop |
| **Repeat** | schedule launch, then relaunch every quantization grid while held | stop (immediate, with fade-out) | n/a |

VERIFY Repeat release behaviour against Ableton (we stop on release; Ableton documentation describes repeated triggering "as long as the mouse switch/key is held"). Gate/Repeat track the physical control by `gate_id`; if the input device disconnects, all its gates release (§18).

`retrigger` (Trigger mode, press on the playing clip): `Restart` (default: relaunch quantized; 02 `NodeEvent::ClipRetrigger`), `Continue` (no-op), `Ignore`.

Velocity: `gain = 1 − velocity_amount · (1 − velocity)` multiplies the instance's intensity.

### 10.2 Legato

If the launched clip has `legato = true` and another clip is playing on the track, the new instance starts at the **same clip position** as the outgoing instance (`offset = outgoing.clip_pos mod new.loop_len`), not at its start offset, and still waits for quantization (Ableton behaviour). Useful for switching between variations of the same pattern without losing phase. Legato also suppresses the 02 `NodeEvent::ClipLaunch` reset (sent as `NodeEvent::ClipRetrigger{continue_phase}`), so stateful nodes continue.

### 10.3 Clip time and looping

```
clip_pos_base = (base == Beats) ? (beat − launch_beat)·rate : (show_t − launch_mono)·rate
clip_pos = offset + clip_pos_base
if length is Some(L):
    if looping:  if clip_pos ≥ loop_end: clip_pos = loop_start + (clip_pos − loop_start) mod (loop_end − loop_start); loops_done++ (edge → loop event)
    else:        if clip_pos ≥ L: clip ends → stop with fade-out → follow action (if Linked) / ClipStopped
```

Passed to 02 as `TimeInfo.clip_t`, `clip_beat`, `clip_progress = clip_pos / L` (finite clips), with `discontinuity = true` on loop wrap if the graph's `time_mode` is ClipTime and the node requests it.

### 10.4 Follow actions

```rust
pub struct FollowActions {
    pub enabled: bool,
    pub time: FollowTime,                 // Linked { loops: u16 } (= clip length × loops) | Beats(f64) | Bars(f64)
    pub action_a: FollowAction, pub action_b: FollowAction,
    pub chance_a: u8,                     // 0..=100; chance_b = 100 − chance_a
    pub repeat: bool,                     // re-arm after firing PlayAgain etc. (default true)
}
pub enum FollowAction { None, Stop, PlayAgain, Previous, Next, First, Last, Any, Other, Jump(u16 /* slot */), Scene(SceneId) }
```

* `follow_due` is computed at launch: `launch_beat + time` (beats) — exact grid timing; follow actions fire **unquantized at that beat** (they are already grid-aligned).
* Group of clips (for Next/Previous/First/Last/Any/Other) = the maximal run of contiguous non-empty slots containing the current clip; Next on the last wraps to the first of the run. VERIFY against Ableton 11+ (which may treat the whole track column as the group and added "Jump"); our rule is documented and deterministic.
* `Any` may pick the same clip; `Other` never does (if the group has one clip, `Other` = `PlayAgain`).
* Random choice uses the session RNG (`SplitMix64` seeded from project seed ⊕ track id) ⇒ reproducible in tests and offline renders.
* Launched-by-follow clips use legato = their own setting and their own transition.
* **Scene follow actions** (subset: None, Next, Previous, First, Last, Any, Other, Jump, Stop) with `FollowTime` in bars; fire a scene launch at the due beat. VERIFY parity with Live 12 scene follow actions.
* A manual launch on the track cancels its pending follow action.

### 10.5 Transitions between clips on a track

```rust
pub struct TransitionSpec {
    pub kind: TransitionKind,
    pub duration: Duration2,              // Beats(1.0) default for Crossfade
    pub curve: FadeCurve,                 // progress shaping
}
pub enum TransitionKind {
    Cut,                                  // instant (default)
    Crossfade,                            // linear-light dissolve: out = (1−p)·A + p·B (premultiplied)
    FadeThroughBlack,                     // p<0.5: A·(1−2p); p≥0.5: B·(2p−1)
    UseClipFades,                         // A's fade_out and B's fade_in run concurrently (independent curves), summed
    Graph(GraphId),                       // 02 transition graph: interface (a: Frame, b: Frame, progress: Scalar) → out: Frame
}
pub enum FadeCurve { Linear, Smooth /* smoothstep */, EqualPower, ExpIn, ExpOut }
```

Instances per track: **2** (current + outgoing) plus one **held frame** buffer per track. Instance identity is 02's `GraphOwner::Clip { track, clip, voice }` (02 owns the enum, ERRATA E9): different clips on the two instances both use `voice: 0`; when the incoming and outgoing instance are the **same clip** (retrigger or A→A crossfade, from the session or from overlapping timeline placements in 06), the incoming one takes the voice not in use (0 ↔ 1), so their `StateKey`s never collide. Voice 0 is shared by a clip's session slot and all its timeline placements (06 §6.3).

```text
fn produce_track_frame(t):                       // MixOp::EvalTrack
    cur, out = tp.inst[0], tp.inst[1]
    if cur none and out none and !held.active: mark_empty; return
    a = out.map(eval_instance) ; b = cur.map(eval_instance)          // 02 eval_instance → exported slots
    src_a = a or (held.active ? held.buf : None)
    p = progress(transition, now)                                    // 0..1, shaped
    match (src_a, b):
        (None, Some(b))      → frame = b · fade_in_gain(cur)
        (Some(a), None)      → frame = a · fade_out_gain        (track stopping)
        (Some(a), Some(b))   → frame = transition_kernel(kind, a, b, p)   // Graph: run transition instance
    when p reaches 1: retire `out` (02 NodeEvent::ClipStop), held.active = false
```

* **Interrupted transition** (launch C while A→B is in progress): render the current transition output into `held.buf` (one copy, already computed this frame), retire A, make B the outgoing instance? — No: B is replaced as well. Rule: `held ← current composite`; outgoing = none; current = C; transition runs `held → C`. The held frame is static (frozen) during the new transition; with typical transition lengths (≤ 2 beats) this is visually acceptable and bounds the instance count to 2. Alternative designs: §23 Q5.
* **Retrigger of the playing clip with a non-Cut transition:** same mechanism: `held ← current frame`, restart instance (on the other voice, so the restarted instance gets fresh state while the old one is retired), transition `held → restarted`.
* Transition graph instances: one per (track, transition graph) pair in use (`GraphOwner::Transition { track }`, 02 §4.2; SC-05-6 folded into spine). The progress value is fed through the graph's `progress` interface port; `a`/`b` exported slots are bound as inputs.
* Stopping a track: outgoing = current with `FadingOut` using `fade_out` (or Cut). Stop with transition kind `Graph` uses black as `b`.

### 10.6 Stop buttons

* Track stop (`/tracks/{t}/stop`, action): pending stop at stop quantization; clip fades out per `fades.fade_out`.
* Empty slot with `has_stop` acts as a track stop in scene launches and when pressed.
* Global "Stop all clips" (`SceneOp::StopAll`).
* Stopping in **Arrangement** context: §11.

---

## 11. Session ↔ Arrangement ("Back to Arrangement")

Shared rules with 06 (06 owns the timeline, recording and automation lanes; 05 owns this state machine and the per-track source switch).

### 11.1 Per-track playback source

```
                launch session clip / stop session clip / session stop button
   Arrangement ───────────────────────────────────────────────────────────────► Session
       ▲                                                                           │
       └─────────── Back to Arrangement (global, optionally quantized) ────────────┘
```

| Rule | Behaviour |
|---|---|
| R1 | A track in `Arrangement` plays what the arrangement program (06 `ArrangementProgram`) says is active at the current beat. |
| R2 | Launching **or stopping** a Session clip on a track switches that track to `Session`. The arrangement content of that track is silenced (its lane shows "overridden" in 07). |
| R3 | Moving a live param that has an **automation lane** (06) sets `live_active` on that slot (01 base-value resolution: live value beats arrangement value) ⇒ "automation overridden" for that param. |
| R4 | **Back to Arrangement** (`/transport/back_to_arrangement` action; button lit while any track is in Session or any automated param is overridden): all tracks → `Arrangement`, and `ReleaseSlot` for every slot that has an automation lane and is `live_active`. Non-automated live overrides are kept (a performer's master intensity setting is not reset). |
| R5 | Back to Arrangement is immediate by default; option `back_to_arr_quantize` (default None) schedules it at the next grid boundary. The transition from session clip to arrangement clip uses the track's transition spec. |
| R6 | Transport `Stop` does not change sources. `Locate` does not change sources. (What session and arrangement tracks render while stopped is the single stop table in 06 §7.4.) |
| R7 | Scene launch switches only tracks whose scene slot launches a clip or has a stop button. |
| R8 | Arrangement recording (06) captures session launches as arrangement clips and live param changes as automation; while recording, R2 does **not** silence the arrangement for tracks being recorded (Ableton-like: recording overwrites). 06 defines the details; 05 emits `RtEvent::ClipStarted/ClipStopped{track, clip, at_beat, song_secs, content_offset, transition, …}` (§21.1; 06 §10 uses these names, ERRATA E10) and param changes come from readback. |
| R9 | At project load, every track starts in `playback_default` (default `Arrangement`). |

### 11.2 Arrangement clips evaluation

Arrangement clips are evaluated by the same `produce_track_frame` path: 06's `ArrangementProgram` exposes, per track, `active(beat) -> Option<ArrClipRef { clip: u32, start_beat, offset, fade_in, fade_out, xfade_with_prev }>`; 05 maps it into `ClipInstance`s (current/outgoing) so overlaps/crossfades on the timeline reuse the transition machinery.

---

## 12. Modulation system

### 12.1 Model

```rust
pub struct Modulator {                       // Document.modulators (01)
    pub id: ModulatorId,
    pub name: CompactString,
    pub kind: ModulatorKind,
    pub enabled: bool,
    pub scope: ModScope,                     // Global | Track(TrackId) | Clip(ClipId) (clip-scoped: resets on clip launch, runs only while clip plays)
    pub color: [u8; 3],
}

pub type ModRouteId = Id<ModRoute>;
pub struct ModRoute {                        // Document.mod_routes (§22 SC-05-5)
    pub id: ModRouteId,
    pub source: ModSource,
    pub target: ParamPath,
    pub component: Option<u8>,               // for Vec/Color params: which component (Color: in OKLCh L/C/h)
    pub depth: f32,                          // [-1, 1] in normalized param units  (/mod_routes/{id}/depth — modulatable)
    pub polarity: Polarity,                  // Unipolar (source 0..1) | Bipolar (source −1..1)
    pub curve: ModCurve,                     // shaping of the source before depth
    pub mode: ModMode,                       // Add (default) | Scale | Max | Replace
    pub smoothing_ms: f32,                   // per-route one-pole smoothing (0 = off)
    pub enabled: bool,
}
pub enum ModSource {
    Modulator { id: ModulatorId, output: u8 },
    Macro(MacroId),
    Param(ParamPath),                        // any param's resolved value, normalized (e.g. crossfader drives hue)
}
pub enum Polarity { Unipolar, Bipolar }
pub enum ModCurve { Linear, Exp(f32), Log(f32), SCurve(f32), Steps(u8), Invert, Table(SmallVec<[(f32, f32); 8]>) }
pub enum ModMode { Add, Scale, Max, Replace }

pub struct Macro {                           // Document.macros (01); value slot at /macros/{id}
    pub id: MacroId, pub name: CompactString, pub default: f32 /* 0..1 */, pub color: [u8; 3],
    pub kind: MacroKind,                     // Knob (continuous) | Button { momentary: bool }
}
```

### 12.2 Modulator types

| Kind | Params (all live slots under `/modulators/{id}/params/…`) | Outputs | Notes |
|---|---|---|---|
| **LFO** | shape (sine, triangle, saw up, saw down, square, pulse(duty), S&H random, smooth random, custom curve), rate (Hz or beat division), sync (Free / Beat / Retrigger-on-clip-launch / Retrigger-on-trigger), phase offset, swing, smoothing | value | Beat-synced LFO phase = `fract(beat / period_beats + phase)` ⇒ stateless, always Link-aligned, survives restarts |
| **Envelope follower** | source (audio band index / RMS / onset strength / any `ModSource::Param`), attack, release, gain, gate threshold, auto-gain | value | Audio-rate followers run in the analysis thread (AudioFeatures bands are already smoothed); this one adds control-rate shaping |
| **ADSR** | gate source (MIDI note/velocity, trigger param, clip launch, macro button), A/D/S/R (s or beats), curves, retrigger (Restart/Legato), velocity sens. | value, gate | |
| **Step sequencer** | steps 1–64 (value, gate, probability), rate (beats), direction (fwd/rev/pingpong/random), swing, glide | value, gate (trigger), step index | beat-synced: step = floor(beat / rate) mod n (stateless except random direction) |
| **Random / S&H** | rate or trigger, distribution (uniform/gauss), smooth (glide), seed | value | deterministic from seed + step index |
| **Audio** | feature (band k, low/mid/high, RMS, peak, onset strength, beat phase, bar phase, energy), normalization | value, trigger (onset/beat) | edge detection via AudioFeatures counters (§14.4) |
| **MIDI** | port filter, channel, CC / note (gate+velocity) / aftertouch / pitch bend / 14-bit CC | value, gate | values come from IO fast path into a modulator input slot |
| **OSC** | address (exact), arg index, input range | value | same mechanism as MIDI |
| **Macro** | — (it *is* the macro slot) | value | macros may also be used directly as `ModSource::Macro` |
| **Math** | op (add, sub, mul, min, max, avg, crossfade, abs, invert, quantize, threshold, slew), inputs a, b (ModSources) | value | lets users build "audio band × macro" etc. |
| **Transport** | beat phase, bar phase, n-bar phase, playing | value | |
| **Clip signal** | clip/track, signal key (02 `struct.signal_out`) | value | **one frame latency** (graphs run after modulation, spine §5.4) |
| **Graph** | `GraphId` of a 02 `GraphKind::Control` graph | its Scalar outputs | uses 02 control nodes; evaluated at control rate in step 3 |

### 12.3 Routing math

All routing happens in **normalized parameter space** `n ∈ [0,1]` via `ParamMeta.curve` (01 §5.2), so the same depth means "the same fraction of the knob travel" on any parameter (Hz, degrees, BPM…).

```text
for each target slot T (routes grouped by target at compile):
    n0 = to_norm(T.smoothed)                      // base after live/arrangement/doc + dezipper (01)
    add = 0; scale = 1; mx = −inf; repl = None
    for r in routes(T) (compile order = creation order; Replace ordered by source last-change):
        v = source_value(r)                        // unipolar 0..1 or bipolar −1..1 per source type
        if r.polarity == Bipolar and source is unipolar: v = 2v − 1
        if r.polarity == Unipolar and source is bipolar: v = (v + 1)/2
        v = shape(r.curve, v)
        v = smooth(r, v)                           // per-route one-pole, coefficient precomputed for render_hz
        d = depth(r)                                // depth slot (may itself be modulated: resolved earlier in topo order)
        match r.mode:
            Add     → add += d · v
            Scale   → scale *= 1 − |d| + |d| · (d ≥ 0 ? v : 1 − v)     // ducks toward 0 by depth
            Max     → mx = max(mx, n0 + d·v)        // HTP-style merge (§5.6)
            Replace → repl = lerp(n0, v, |d|)
    n = repl.unwrap_or(n0)
    n = n · scale + add
    if mx > −inf: n = max(n, mx)
    n = clamp(n, 0, 1)   (wrap instead of clamp for params with `wrap: true`, e.g. hue)
    T.resolved = from_norm(n)
```

* Graph params: live storage is 01's `RtState.slots: [SlotState]` addressed by `SlotId` — the only live-value store (ERRATA E6; there is no `LiveParamTable`/`LiveBindingId`). 02's `ParamLayout` holds, per param slot, the 01 `SlotId` allocated by the Compiler from `ParamTable`, and 02 composes the `ParamBlock` as base = `slots[id].smoothed` → in-graph wiring → `ModBlock` offset → clamp (02 §3.7). 05 therefore writes `resolved − smoothed` (the offset, in native units) through 02's `ModSink::add(slot, offset)` into `ModBlock` (02 owns `ModSink`/`ModBlock`), and never writes graph params any other way. For graph params that are **wired in-graph** (02 "driven"), modulation still applies as an offset to the wired value (documented). Mixer/transport/output params (not in a graph) use `SlotState.resolved` directly.
* Enum/bool targets: modulation is applied in normalized space then quantized (`Steps(n)` curve implicit) — e.g. an LFO cycling blend modes. Allowed only if `ParamMeta.modulatable`.
* Trigger targets: a modulator gate/trigger output can drive a Trigger param (route with `mode = Replace`, edge ⇒ trigger).
* Colour targets: per-component in OKLCh (hue wraps).

### 12.4 Evaluation order and cycles

`ModulationProgram` is compiled from modulators, routes, macros and the slot table:

```rust
pub struct ModulationProgram {
    pub mods: Box<[ModRt]>,              // in topological order
    pub routes: Box<[RouteRt]>,          // grouped by target slot, targets in topo order
    pub targets: Box<[TargetRt]>,        // slot, range of routes, sink (Slot | ModBlock{instance, param_slot})
    pub back_edges: Box<[u32]>,          // routes that read previous-frame values (cycles)
    pub morphs: MorphTable,              // timed recalls / preset morphs (02 §16)
}
```

* Dependency graph nodes: modulators, macro slots, target slots. Edges: route source → target slot; a target slot that is a modulator param (e.g. LFO rate) → that modulator; `ModSource::Param(p)` → reader.
* Topological sort (Kahn). **Cycles** (e.g. LFO1 rate ← LFO2, LFO2 rate ← LFO1; or route depth modulated by a modulator whose param is targeted by that route) are broken by marking the lowest-priority edge (latest-created route) as a **back edge** that reads the source's value from the **previous frame** (z⁻¹). Diagnostic `W05-MOD-CYCLE` lists the cycle. Never an error: a cycle is well-defined with one frame of delay.
* Per frame (Render step 3):
  1. Update modulator input slots (MIDI/OSC values arrived in step 2).
  2. Execute timed recalls/morphs (02 §16.2: write `live_value` along a curve).
  3. For each modulator in topo order: resolve its own param slots (apply routes targeting them), then evaluate it (`ModRt::eval(&TimeInfo, &AudioFeatures, &mut ModState) -> [f32; 4]`).
  4. Resolve remaining target slots.
* Cost: ≤ 256 modulators and ≤ 4096 routes in < 0.15 ms on a Pi 5 (all scalar math, no allocation). Limits enforced at command validation (L4).
* Clip-scoped modulators: evaluated only while the clip has a live instance; their state resets at clip launch (unless legato).
* Determinism: all random modulators derive from `(project_seed, modulator_id, step_index)` — stateless hashing ⇒ identical values on restart and in offline bakes (06).

### 12.5 Modulation of mixer and session params

Everything with `ParamMeta.modulatable` is a target: opacity, intensity, blend (enum), send amounts, crossfader, xfade curve sharpness, insert params, transition time, master intensity, BPM (*not* modulatable by default: modulating tempo breaks Link — allowed only when Link is off, flag `bpm_modulatable`), macro values (macro ← macro allowed, cycles handled).

### 12.6 Commands

```rust
pub enum ModulationCommand {
    AddModulator { m: Modulator }, RemoveModulator { id: ModulatorId },
    AddRoute { r: ModRoute }, RemoveRoute { id: ModRouteId },
    AddMacro { m: Macro }, RemoveMacro { id: MacroId },
    // Scalar edits via 01 Set on /modulators/{id}/params/…, /mod_routes/{id}/{depth|polarity|curve|mode|enabled}
}
```

---

## 13. Mapping: MIDI / OSC / HID, learn, takeover, controller profiles, LED feedback

### 13.1 Model

```rust
pub struct Mapping {                          // Document.mappings (01)
    pub id: MappingId,
    pub name: Option<CompactString>,
    pub source: InputSource,
    pub target: MapTarget,
    pub transform: MapTransform,
    pub takeover: Takeover,
    pub feedback: FeedbackSpec,
    pub layer: Option<LayerRef>,             // active only when a controller layer/shift/bank is active
    pub enabled: bool,
    pub origin: MappingOrigin,               // User | Learned | Profile { profile, template, control }
}

pub enum InputSource {
    Midi(MidiPattern),
    Osc(OscPattern),                         // custom addresses; the canonical /lux tree needs no mappings (01 §12)
    Hid(HidPattern),                         // generic HID usage / gamepad axis/button
    Key(KeyChord),                           // computer keyboard via a client (Studio sends `input.key`, §21)
    DmxIn(DmxInPattern),                     // Art-Net/sACN input channel (console as controller), M3
}

pub struct MidiPattern {
    pub port: PortMatch,                     // Any | Name(regex) | ProfileDevice(DeviceRef)
    pub channel: Option<u8>,                 // 0..15 or any
    pub msg: MidiMsgKind,
}
pub enum MidiMsgKind {
    Note { note: u8 },                       // velocity → value; note-off (or note-on vel 0) → release
    Cc { cc: u8, enc: CcEncoding },
    Cc14 { msb: u8 /* 0..31 */ },            // LSB = msb + 32
    Nrpn { param: u16, hi_res: bool },       // CC 99/98 select, 6/38 data
    PitchBend,                               // 14-bit
    ChannelPressure, PolyPressure { note: u8 },
    ProgramChange { program: Option<u8> },
}
pub enum CcEncoding {
    Absolute,
    RelTwosComplement,  // 1..63 = +n, 127..65 = −1..−63
    RelBinaryOffset,    // 64 = 0, 65 = +1, 63 = −1
    RelSignMagnitude,   // 1..63 = +n, 65..127 = −(v − 64)
}

pub enum MapTarget {
    Param(ParamPath),
    Action(Action),
    Relative(RelTarget),                     // resolved at runtime by the controller session (§13.6)
}

pub enum Action {
    LaunchSlot { track: TrackId, slot: u32 }, LaunchScene(SceneRef), StopTrack(TrackId), StopAll,
    Transport(TransportOp), TapTempo, BackToArrangement,
    Panic, Blackout(ButtonMode), Freeze(ButtonMode), FadeToBlack(ButtonMode),
    Flash { target: FlashTarget, mode: ButtonMode }, Solo(TrackId, ButtonMode), Mute(TrackId, ButtonMode),
    CueGo(CueListId), CueBack(CueListId), CueGoto(CueListId, CueId),
    RecallPreset { instance: GraphOwnerRef, preset: PresetId, morph: Option<Duration2> },
    AutoPilot(AutoPilotOp), Capture, ReleaseAllLive,
    Bank { dir: BankDir }, Layer { layer: LayerRef, mode: ButtonMode }, // controller navigation
}
pub enum ButtonMode { Toggle, Momentary, On, Off }

pub struct MapTransform {
    pub in_range: (f32, f32),                // raw normalized input sub-range (e.g. fader dead zones)
    pub out_range: (f32, f32),               // normalized target sub-range
    pub curve: ModCurve,
    pub invert: bool,
    pub rel_sensitivity: f32,                // for relative encoders: normalized change per tick (default 1/128)
    pub rel_accel: bool,                     // speed-dependent acceleration
    pub button: Option<ButtonBehavior>,      // for notes/buttons → param: Toggle | Momentary | Set(value) | Step(delta)
    pub smoothing_ms: Option<f32>,           // overrides ParamMeta.smoothing_ms (e.g. 0 for strobe rate)
}

pub enum Takeover { Jump, Pickup { window: f32 /* default 0.03 */ }, Scale }
```

### 13.2 MappingTable (compiled, IO-thread fast path)

```rust
pub struct MappingTable {                     // in CompiledShow (01 §7.4), read by IO via ArcSwap
    pub midi: HashMap<MidiKey, Range32>,     // MidiKey = (port_idx, status_nibble, channel, data1) → entries
    pub midi_any_port: HashMap<MidiKey, Range32>,
    pub nrpn: HashMap<(u8 /*ch*/, u16), Range32>,
    pub osc_custom: OscPatternSet,           // compiled glob matchers
    pub hid: HashMap<HidKey, Range32>,
    pub keys: HashMap<KeyChord, Range32>,
    pub entries: Box<[MapEntryRt]>,
    pub feedback: Box<[FeedbackRt]>,         // for LED/OSC feedback (slot → device message)
}
pub struct MapEntryRt {
    pub target: TargetRt,                    // Slot(SlotId, ParamMetaRt) | Action(ActionRt) | Relative(RelTargetRt)
    pub transform: TransformRt,              // precomputed LUT for curve (256 entries)
    pub takeover: Takeover,
    pub takeover_idx: u32,                   // index into IO-thread TakeoverState array
    pub layer: Option<u16>,
}
```

The IO thread owns `TakeoverState`, `ControllerSession`s (bank offsets, layers, shift), 14-bit/NRPN assemblers and the learn capture. Per message (target < 50 µs):

```text
fn on_midi(port, bytes, ts):
    msg = decode(bytes, running_status[port])              // handles running status, note-on vel 0 = note-off
    if learn.active: learn.capture(port, msg, ts); return   // §13.4 (and still pass through? no: learn swallows)
    if msg is clock/start/stop/spp: midi_clock.feed(msg, ts); return
    raw_tap.push(ControlEvent::MidiRaw{…}) if any graph consumes raw MIDI (02)
    for e in table.lookup(port, msg) (+ any-port, + layer filter):
        v = assemble(e, msg)            // 14-bit MSB/LSB pairing (LSB within 10 ms window, else MSB-only), NRPN state machine
        match e.target:
            Slot(s, meta)  → norm = transform(e, v); norm = takeover(e, norm)?;   // may swallow
                             io_to_render.push(SetSlotNorm{slot: s, norm, source: SourceTag::Midi, epoch})   // SourceTag: 01 §5.3
                             (coalesced per slot when the ring is congested, 01 C4)
            Action(a)      → dispatch_action(a, msg, ts)      // ClipEvent / Transport / overrides (§13.3)
            Relative(r)    → resolve via ControllerSession then as Slot/Action
```

### 13.3 Action dispatch latency classes

| Action | Path | Latency |
|---|---|---|
| Blackout / Freeze | write `OutputOverrides` atomics directly (01 §16.2) + event to Render/Control for state | next device send (≤ 1 output period) — works even if Render is stalled |
| Panic | `OutputOverrides.blackout = true` immediately + `ControlEvent::Panic` to Render + message to Control | blackout ≤ 1 output period |
| Launch/Stop/Scene, Flash, Solo/Mute, Transport, Tap, Cue | `ControlEvent` → Render (C4) | next tick (≤ 1 frame) + quantization |
| RecallPreset, Capture, AutoPilot toggle | Control (needs doc lookup) | ≤ 1 Control loop (≤ 5 ms typical) |
| Bank/Layer | IO-local (ControllerSession) + feedback refresh | immediate |

### 13.4 MIDI/OSC/HID learn

* Client calls `mapping.learn.begin { target: MapTarget, source_filter? }` (Control → IO via `io_cmd` ring). IO enters learn mode (global, one target at a time; a second client's learn preempts with notification).
* Capture rules: ignore note-offs and clock/active-sensing; first **note-on** ⇒ Note mapping; first **CC** ⇒ wait 150 ms collecting messages on the same channel/CC:
  * values clustered around 1 / 127 or 63 / 65 ⇒ relative encoder (encoding inferred: twos-complement vs binary offset vs sign-magnitude by value histogram);
  * a paired CC n+32 seen ⇒ 14-bit;
  * CC 99/98 then 6 ⇒ NRPN;
  * otherwise absolute.
* OSC learn: first message whose address is not in the canonical `/lux` tree; arg type decides scalar/bool/vector. HID learn: first axis movement > 10 % or button press.
* `mapping.learn.end` ⇒ Control issues `MappingCommand::Bind` (undoable). Conflicts (same source already mapped in the same layer) ⇒ the client gets `conflicts: [MappingId]` and chooses replace / add (multiple targets per source are allowed).
* Learn times out after 30 s.

### 13.5 Takeover modes

Absolute controls (faders, knobs) disagree with a param after it was changed elsewhere (another controller, UI, scene recall, preset). Per mapping:

```text
TakeoverState { last_hw: f32 /*NaN unknown*/, engaged: bool, scale_anchor: (f32 hw, f32 param) }

fn takeover(e, hw):                                   // hw, param in normalized units
    p = current_param_norm(e.slot)                     // from latest readback (≤ 33 ms old) + our own last write
    match e.takeover:
        Jump   → return Some(hw)
        Pickup → if st.engaged or |hw − p| ≤ window or crossed(st.last_hw, hw, p):
                      st.engaged = true; return Some(hw)
                 else: st.last_hw = hw; feedback "ghost" (07 shows hw position vs value); return None
        Scale  → // value scaling: move the param proportionally toward the hardware end so both meet at the end stop
                 if st.last_hw is NaN: st.last_hw = hw; return None
                 dh = hw − st.last_hw; st.last_hw = hw
                 if dh > 0: np = p + dh · (1 − p) / max(1 − st.last_hw_prev, ε)
                 else:      np = p + dh · p / max(st.last_hw_prev, ε)
                 if |np − hw| < window: st.engaged = true (now behaves like Jump)
                 return Some(np)
```

* `engaged` resets whenever the param changes from another source (detected via `SlotState.last_change_frame`/source tag in readback differing from this mapping's last write).
* Default: **Pickup** for faders/knobs mapped to opacity/intensity/master (avoids jumps on stage), **Jump** for everything else; profiles may override per control (motorized faders ⇒ Jump + feedback).
* Relative encoders need no takeover.

### 13.6 Controller profiles

A profile is a data file (JSON, schema tag `luxgraph/controller-profile@1` per 06 §16.1, which is the single authority for files and tags — ERRATA E18; shipped in `assets/controllers/`, user-overridable in the project under `mappings/profiles/`) describing a device's controls, init messages, LED feedback protocol and default templates.

```rust
pub struct ControllerProfile {
    pub id: CompactString,                       // "akai-apc-mini-mk2"
    pub name: String,
    pub match_: DeviceMatch,                     // port name regexes + optional SysEx identity reply pattern
    pub init: Vec<MidiBytes>,                    // sent on connect (e.g. enter programmer/user mode)
    pub deinit: Vec<MidiBytes>,                  // sent on disconnect/shutdown (LEDs off, leave mode)
    pub controls: Vec<ControlDef>,               // id, kind, MIDI message, grid position
    pub grids: Vec<GridDef>,                     // e.g. 8×8 pad matrix: control ids by (row, col)
    pub feedback: FeedbackProtocol,
    pub templates: Vec<TemplateDef>,             // "session", "decks", "mixer", "cues": control → target pattern
}
pub enum ControlKind { Pad { velocity: bool }, Button, Fader { motor: bool }, Knob, Encoder(CcEncoding), Jog, TouchStrip }
pub enum FeedbackProtocol {
    None,
    VelocityPalette { palette: Vec<[u8; 3]>, channel_behaviors: Vec<ChannelBehavior> }, // colour = velocity index, channel = brightness/blink/pulse
    SysexRgb { template: SysexTemplate },        // per-pad RGB via SysEx
    CcRing { cc_base: u8, channel: u8 },         // encoder LED rings (value echo)
    Mixed(Vec<(ControlSelector, FeedbackProtocol)>),
}
```

Device identification: on port open, send MIDI **Identity Request** `F0 7E 7F 06 01 F7` (Universal Non-Real-Time, General Information) and match the Identity Reply (`F0 7E <ch> 06 02 <manufacturer> <family> <model> <version> F7`) against `match_` when names are ambiguous.

**Shipped profiles** (all byte details are VERIFY against vendor documentation before release; listed values are our current understanding):

| Profile | Milestone | Controls (summary) | Feedback (VERIFY) |
|---|---|---|---|
| Akai APC mini mk2 | M2 | 8×8 pads (notes 0x00–0x3F), 8 track buttons, 8 scene buttons, 9 faders (CC 0x30–0x38) | velocity = colour palette index; MIDI channel 0–6 = brightness levels, 7–15 = pulse/blink rates; RGB custom colours via SysEx |
| Akai APC40 mkII | M2 | 8×5 clip grid, scene launch, track faders, master, crossfader, 8+8 knobs (with LED rings), transport, tap tempo | velocity palette + channel-coded blink/pulse; knob rings via CC; mode-switch SysEx at init |
| Novation Launchpad X / Mini mk3 | M2 | 8×8 pads (programmer mode: notes `row·10 + col`, 11–88), top/side buttons as CC | enter programmer mode via SysEx at init; RGB via SysEx LED lighting message; palette via note velocity, channel 1/2/3 = static/flash/pulse |
| Ableton Push 2 | M3 | 8×8 pads (notes 36–99), 8 relative encoders (CC 71–78) + tempo/swing encoders, touch strip, buttons | user mode; pads velocity palette; display (USB bulk, libusb) **M6** |
| DJ TechTools MIDI Fighter Twister | M3 | 16 push encoders (CC 0–15) in 4 banks | encoder ring = value echo; RGB via CC on another channel (hue index) |
| DJ TechTools MIDI Fighter 3D / Spectra | M3 | 4×4 arcade buttons (notes 36–51), banks | velocity colour |
| Generic DJ controller (2 decks) | M3 | jog (relative), pitch faders, crossfader, EQ knobs, pads, play/cue/sync | play/cue LEDs (note on/off) |
| Pioneer DDJ-FLX4, Hercules DJControl Inpulse | M4 | via generic DJ template with device-specific message tables | as vendor docs |
| TouchOSC / Open Stage Control layouts (OSC) | M2 | generated from the `/lux` tree (01 §12) | OSC feedback |

**Templates** map control groups to targets with patterns:

| Template | Mapping |
|---|---|
| `session` | pad grid ⇒ `Relative::SessionSlot { col_offset: bank.x, row_offset: bank.y }`; scene buttons ⇒ `Relative::SceneLaunch{row}`; track buttons ⇒ stop/solo/mute (shift layers); faders ⇒ `Relative::TrackParam{col, FaderTarget}` with Pickup |
| `decks` | left/right pad halves ⇒ deck A/B clip banks; faders ⇒ deck opacity; crossfader ⇒ `/master/crossfader`; top row ⇒ master FX rack bypass (momentary); tap ⇒ TapTempo |
| `mixer` | faders ⇒ opacity, knobs ⇒ sends/intensity, buttons ⇒ mute/solo |
| `cues` | big button ⇒ CueGo, others ⇒ CueBack / goto |
| `focused-clip` | encoders ⇒ `Relative::PlayingClipExposed{track: focused, index}` (exposed params of the currently playing clip on the focused track) |

**Relative targets** (`RelTarget`) are resolved by the IO thread's `ControllerSession` (bank offsets, focused track, layers) against the current epoch's layout tables (`SessionLayoutRt` in `MappingTable`: `(track_col, scene_row) → (track_idx, slot)`) — bank changes do not require recompiling the MappingTable. `PlayingClipExposed` is resolved on **Render** (it depends on which clip is playing *now*): IO sends `ControlEvent::SetRelNorm{track_idx, exposed_idx, norm}` (§22 SC-05-7) and Render looks up the playing instance's exposed-param slot.

### 13.7 LED / OSC feedback engine (IO thread)

* Runs at `feedback_hz` (default 30 Hz, aligned with readback): diff the latest `ReadbackSnapshot` (session snapshot, slot values) against the last sent state per device; emit only changes, up to `max_msgs_per_tick` (default 64 per device; USB MIDI devices choke on floods — VERIFY per device) with priority: clip states > transport > values.
* Clip LED states (session template): `Empty` (off), `HasClip` (clip colour, dim), `Queued` (blink at quantization rate, phase-locked to the beat via `beat` from readback — or device-native blink if the profile supports channel-coded blink synced to MIDI clock; we send MIDI clock to such devices when `profile.needs_clock`), `Playing` (bright / pulse), `Stopping` (fast blink), `Error` (red), `Recording` (06).
* Colour mapping: clip RGB → nearest palette entry in OKLab (precomputed per profile palette: 4096-entry LUT on 12-bit RGB).
* Full refresh on connect, on bank change and every 10 s (recovers from devices that lost state).
* Motorized faders: send value only when not touched (touch messages if available) and when change > 1/127.

### 13.8 HID and gamepads

* `hidapi` for generic HID controllers (usage page/usage, report parsing via descriptor), `gilrs` for gamepads (axes/buttons normalized). Polled on the IO thread at 250 Hz. Hotplug via device enumeration every 2 s.
* Stream Deck-style devices with displays: M5+ (images = UI feature, 07).

### 13.9 Commands

```rust
pub enum MappingCommand {
    Bind { m: Mapping }, Unbind { id: MappingId }, Update { id: MappingId, patch: MappingPatch },
    ApplyTemplate { device: DeviceRef, profile: CompactString, template: CompactString, options: TemplateOptions },
    RemoveDeviceMappings { device: DeviceRef },
    SetProfileOverride { profile: CompactString, json: serde_json::Value },   // user-tweaked profile stored in project: mappings/profiles/ (06 §16.1)
}
```

---

## 14. Audio analysis pipeline

### 14.1 Threads and data flow

```
cpal callback (device thread) ──C12 rtrb f32 ring (per device)──► Audio analysis thread ──C13 triple_buffer──► Render
   copies interleaved samples + callback timestamp                    downmix/select → HPF → STFT → features         AudioFeatures
```

* Device selection: `audio.input = { device, channels: Mono(ch) | Stereo(l, r) | Mix }`, sample rate as offered (44.1/48/96 kHz; analysis resamples nothing — parameters are in Hz/seconds and converted).
* Callback: copy into the ring only (no allocation, no locks); on overflow drop + `xruns++`. Callback timestamp (cpal `StreamInstant` capture time where available, else arrival time minus buffer duration) feeds a `ClockMap` (01 §4.2) from sample index → `MonoNs`.

### 14.2 Analysis frame

| Parameter | Default (48 kHz) | Notes |
|---|---|---|
| FFT size | 1024 (21.3 ms) | `realfft`, plan preallocated |
| Hop | 256 (5.33 ms) | → onset envelope at 187.5 Hz |
| Window | Hann | |
| Pre-filter | DC-block (1-pole HPF 20 Hz) | |
| Magnitude | `|X_k|`, then log compression `log(1 + γ|X_k|)` (γ = 100) for onset; linear power for bands | |

### 14.3 Bands

* **Fixed 3-band** (low 20–250 Hz, mid 250–4000 Hz, high 4–16 kHz) and **N log bands** (N ∈ {8, 16, 32}, log-spaced 30 Hz–16 kHz) computed from power spectrum bins (bin-edge weights precomputed; partial bins weighted).
* Per band: `dB = 10·log10(power + 1e-12)` → **auto-gain normalization**: `norm = clamp((dB − floor) / (peak − floor), 0, 1)` where `peak` tracks the max with slow decay (release 5 s) and `floor` = peak − `range_db` (default 40 dB) → attack/release smoothing (attack 5 ms, release 120 ms; configurable). Manual gain mode available (fixed dB range) for installations with known levels.
* RMS and peak (time-domain, per hop), `energy` = slow (2 s) smoothed RMS normalized like a band — used by auto-pilot `EnergyMatch` and co-pilot.

### 14.4 Onsets

* **Spectral flux** per hop: `SF(n) = Σ_k max(0, L_k(n) − L_k(n−1))` over log-compressed magnitudes, computed full-band and per 3-band.
* Adaptive threshold: `θ(n) = δ + λ · median(SF[n−M_pre … n+M_post])` with a small look-ahead `M_post` = 2 hops (adds 10.7 ms latency; configurable 0–4) and `M_pre` = 16 hops; peak-pick local maxima above θ; refractory period (default 60 ms).
* Output: onset strength (0..1 normalized) and a **monotonic counter** per band (`onset_count: u32`), so Render detects every onset between snapshots (`count − last_seen`) without missing events even if two onsets occur within one render frame; the event timestamp (`last_onset_mono`) allows sub-frame `TriggerEvent.offset` (02 §3.9).

### 14.5 Beat tracking and BPM

Two-stage tracker (in the spirit of autocorrelation tempo estimation + causal beat phase tracking, e.g. BTrack/Ellis DP; our design, not a port):

1. **Tempo:** every 0.5 s, autocorrelate the onset envelope over the last 6 s window (1125 samples at 187.5 Hz), enhanced with a comb (sum of ACF at lags τ, 2τ, 3τ, 4τ), weighted by a log-Gaussian tempo prior centred at `prior_bpm` (default 120, σ = 1 octave) and restricted to `[bpm_min, bpm_max]` (default 70–180, user-set for genre: e.g. 120–135 for house). Pick best lag, refine by parabolic interpolation. Hysteresis: switch tempo only if the new candidate wins for 3 consecutive estimates or confidence ratio > 1.5; prefer tempo continuity (octave errors: ×2/÷2 candidates scored with continuity bonus).
2. **Phase:** a cumulative score / phase-locked oscillator: predicted next beat = last beat + period; search window ±20 % around the prediction for the onset-envelope peak weighted by a Gaussian; update phase with gain 0.2 (PLL) and period with gain 0.05.
3. **Confidence** = normalized ACF peak height × phase consistency (variance of recent beat-error). Downbeat detection is **M5** (08 music intelligence); until then bar phase comes from the transport (`beat mod beats_per_bar`) or from a user "tap downbeat".

Outputs `bpm`, `beat_phase` (0..1, extrapolated to snapshot time), `beat_count` (monotonic), `last_beat_mono`, `confidence`. `TransportSource::AudioFollow` (06 enum; semantics §8.2) drives the transport from these (slewed; `follow.min_conf`).

### 14.6 Latency compensation

Total latencies (all in ns, measured or configured):

| Symbol | Meaning | Source |
|---|---|---|
| `L_in` | acoustic + ADC + driver buffer until the callback | cpal timestamps (if reliable) + `audio.input_latency_ms` (user) |
| `L_an` | analysis delay: window/2 + look-ahead | computed (≈ 10.7 + 10.7 ms) |
| `L_render` | frame presentation offset `L` (01 §4.3) | engine |
| `L_out` | output pipeline: FrameLocked offset + network + receiver buffering + LED refresh | 04 per-output estimate + `output_latency_ms` user trim |

* Every `AudioFeatures` carries `t_audio` = engine time at which that audio **arrived at the microphone** (`callback_time − L_in` for the analysis window centre).
* **Predictable features** (beat phase, bar phase, BPM-synced LFOs): evaluated at **wire time** `t_wire = frame_time + L_out`: `beat_phase(t_wire) = phase(t_audio) + (t_wire − t_audio)·bpm/60`. Lights then hit exactly on the audible beat.
* **Reactive features** (bands, onsets) cannot be predicted: they lag by `L_in + L_an + L_render + L_out` (typ. 40–70 ms). We minimize (hop 256, small look-ahead, FrameLocked outputs) and document. Option `audio.reactive_mode = Lowest | Smooth`.
* Calibration helper (M4): "tap along" — the operator taps to the audible beat for 16 beats; the median offset between taps and tracker beats sets `audio.sync_offset_ms`.
* When the transport is synced (Link/MIDI clock), **beat-synced looks follow the transport**, not the tracker, avoiding tracker jitter; audio features remain available for reactive modulation.

### 14.7 `AudioFeatures`

```rust
#[derive(Copy, Clone)]
pub struct AudioFeatures {                   // C13 triple buffer; 02 FrameCtx.audio
    pub t_audio: MonoNs,                     // see §14.6
    pub status: AudioStatus,                 // Ok | Stale | NoDevice | Silent(below gate)
    pub rms: f32, pub peak: f32, pub energy: f32,
    pub bands3: [f32; 3],
    pub bands: [f32; 32], pub n_bands: u8,
    pub onset_strength: [f32; 4],            // full, low, mid, high
    pub onset_count: [u32; 4],
    pub last_onset: [MonoNs; 4],
    pub bpm: f32, pub beat_phase: f32, pub beat_count: u32, pub last_beat: MonoNs, pub confidence: f32,
    pub stems: Option<StemFeatures>,         // M5 (08): [rms, onset] per stem (drums/bass/vocals/other)
}
```

* Stale handling: if the analysis thread stalls > 500 ms (01 §16.1), Render decays band/energy values to 0 with a 200 ms release and stops producing onset/beat triggers (`status = Stale`). Modulation routes from audio thus fade out instead of freezing at a bright value.
* Silence gate: below `gate_db` (default −60 dBFS RMS) bands read 0, preventing auto-gain from amplifying noise.

---

## 15. Cue lists and action macros (theatre-style operation)

A simpler alternative for operators who think in **cues and GO**, built on the same primitives (launches, live values, timed recalls).

### 15.1 Model

```rust
pub type CueListId = Id<CueList>; pub type CueId = Id<Cue>;

pub struct CueList {                          // Document.cue_lists (SC-05-5); file performance/cues.json, tag per 06 §16.1
    pub id: CueListId, pub name: CompactString,
    pub cues: imbl::Vector<Cue>,              // ordered; numbering is display-only (1, 1.5, 2 …)
    pub mode: CueListMode,                    // Tracking (default) | NonTracking
    pub release_on_end: bool,
    pub priority: u8,                         // when several lists run: later-GO wins (LTP) for the same param
}
pub struct Cue {
    pub id: CueId,
    pub number: CueNumber,                    // decimal, e.g. 12.5
    pub label: CompactString,
    pub actions: SmallVec<[CueAction; 8]>,
    pub fade_in: Duration2,                   // default time for SetValues in this cue
    pub delay: Duration2,                     // wait after GO before starting
    pub follow: CueFollow,                    // Manual | AutoFollow { after: Duration2 } (after this cue completes) | AutoContinue { after: Duration2 } (after GO)
    pub notes: String,                        // stage manager notes
}
pub enum CueAction {
    SetValues { values: SmallVec<[(ParamPath, Value); 8]>, time: Option<Duration2>, curve: FadeCurve },
    Launch { track: TrackId, clip: ClipId, quantize: QuantOverride },
    LaunchScene { scene: SceneId },
    Stop { track: Option<TrackId> },
    RecallPreset { instance: GraphOwnerRef, preset: PresetId, time: Option<Duration2> },
    Macro { id: MacroId, value: f32, time: Option<Duration2> },
    Transport(TransportOp),
    Release { scope: Option<DocPath> },       // ReleaseLive
    Blackout(bool), FadeToBlack { time: Duration2 },
}
```

* **Tracking** (console convention): values set by a cue persist into later cues until changed. **NonTracking**: each cue releases values set by the previous cue that it doesn't set itself.
* `SetValues` executes as a **timed live recall** (live values ramped by the modulation step's morph table, §12.4) — not Document edits (no undo spam). "Record cue from current state" = Control reads current live values from readback for a chosen scope (like Capture) and writes a `CueCommand::RecordCue` (undoable).

### 15.2 CuePlayer (Render)

```text
CuePlayerRt { lists: [ListRt; MAX_LISTS=16] }   ListRt { current: u16, state: Idle | Delay{until} | Fading{start, dur} | Waiting{follow_at} , ... }

on GO(list):  next = current+1; if next exists: start cue(next): state = Delay(until = now + delay) → on expiry execute actions (launches go to the scheduler with their quantize; values to morph table with fade times)
              → Fading until max(fade times) → Complete → if AutoFollow: schedule GO at complete + after
on BACK:      go to previous cue with its *own* fade times (default) or `back_time` (setting)
on GOTO(c):   jump: compute tracked state of cue c (precomputed at compile per cue: CueProgram.tracked_values[c]) and fade to it
on GO while fading: complete the current fade instantly (`go_while_fading = Jump`, default) or start next cue from the current values (`Overlap`)
```

* `CueProgram` (compiled into `MixerProgram`): per cue, resolved slot indices, the **tracked state** table (so GOTO/BACK are O(values) with no history replay), and action lists. Capacity fixed per epoch.
* Timing runs on Render, so GO latency = 1 frame, and auto-follows are frame-accurate even when Control is busy.
* Cue list UI (07): big GO button, current/next cue, countdown, notes; GO mappable to any input (MIDI note, keyboard space, OSC `/lux/cue/{list}/go`).

### 15.3 Action macros

An **action macro** is a single-cue list without tracking: a button that runs a list of `CueAction`s (e.g. "Drop": launch scene 5, set master intensity 1.0 over 0 s, flash all for 1 beat). Stored as `CueList { mode: NonTracking, cues: [one] }` with `ui.kind = "macro"`. Distinct from **macro knobs** (`/macros/{id}`, §12.1), which are continuous modulation sources.

```rust
pub enum CueCommand {
    AddList { l: CueList }, RemoveList { id: CueListId },
    AddCue { list: CueListId, cue: Cue, at: u32 }, RemoveCue { list: CueListId, id: CueId }, MoveCue { .. },
    RecordCue { list: CueListId, at: u32, scope: Option<DocPath>, label: Option<CompactString> },
    UpdateCue { list: CueListId, id: CueId, patch: CuePatch },
}
pub enum CueOp { Go(CueListId), Back(CueListId), Goto(CueListId, CueId), Release(CueListId), Pause(CueListId) }  // LiveOp extension
```

---

## 16. Performance safety

### 16.1 Overview

| Function | Where | Latency | Latched? | Persisted? |
|---|---|---|---|---|
| **Panic** | 01 §16.3 (+ 05 part below) | ≤ 1 output period (blackout) + 1 frame | blackout latched | blackout yes |
| **Blackout** (hard) | `OutputOverrides.blackout` (01) | ≤ 1 output period | yes | yes |
| **Fade to black** (soft DBO) | master epilogue (§16.3) | ramp | toggle | no |
| **Freeze** | `OutputOverrides.freeze` (01) | next send | toggle/momentary | no |
| **Flash / bump** | strip gain + master flash layer (§16.4) | 1 frame | momentary (default) | no |
| **Grand master** | `/master/intensity` (mixer, linear) | 1 frame | — | doc/live |
| **Strobe limiter** | master epilogue (§16.5) | 0 frames (same-frame) | auto | settings |
| **Output-safe limits** | 04 colour pipeline (per-output brightness, power limiting) | — | — | config |

Master level and limiter hand-off to 04 (ERRATA E8, SC-05-9): the master `Frame` leaves 05 **already scaled by `/master/intensity` and strobe-limited**. 04's colour stage 1 is `output · port · prop_brightness` only; there is no `/master/brightness` slot and no limiter-multiplier slot, so master is applied exactly once (here).

### 16.2 Panic — 05's responsibilities within 01 §16.3

On `ControlEvent::Panic` in Render step 2 (same tick):

1. Session: clear all `pending` launches, scene pending, back-to-arrangement pending; stop all instances with **no fade** (inst = none, held inactive); gates released.
2. Auto-pilot → `Off`; cue lists → `Idle` (current cue pointers kept, so the operator can resume with GO).
3. Modulation: reset modulator phases/envelopes/ADSR/state; clear morph table (timed recalls).
4. Flash states cleared; fade-to-black reset to off; strobe limiter state reset to "engaged" for 2 s (any content resuming after panic is rate-limited first).
5. Emit `RtEvent::PanicApplied`.
6. IO (on receipt of the Control notification): send profile `deinit`-like LED refresh (all clip LEDs to Empty/HasClip), release pickup engagement.

### 16.3 Fade to black (soft DBO) and grand master

`master_epilogue` (Render, fused into one kernel with the limiter apply):

```
g_master = intensity_slot · ftb_gain(t)        // ftb_gain ramps 1 → 0 over fade_to_black.time (default 1 s), and back on release
out = acc · g_master                            // colour only (premultiplied α irrelevant at master: master output is light)
out = flash_layer(out)                          // §16.4
out = strobe_limiter(out)                       // §16.5
out = sanitize(out)
```

### 16.4 Flash and bump

```rust
pub struct FlashSettings {
    pub master_color: [f32; 4],          // RGBW linear, default white (1,1,1,0) or W-only on RGBW rigs
    pub master_level: f32,               // default 1.0
    pub track_mode: TrackFlashMode,      // FullOn (default) | FullOnSolo
    pub attack_ms: f32, pub release_ms: f32,   // default 0 / 0 (instant); small values soften
}
pub enum FlashTarget { Track(TrackId), Master, Selection(SelectionKey) }
```

* **Track flash** (`/tracks/{t}/flash`, live bool, momentary by default): while held, the strip's opacity and intensity are forced to 1 (`flash_o = flash_i = 1/opacity…` implemented as override of `o, i` to 1), and with `FullOnSolo` all other non-flashed tracks are temporarily muted (solo-flash, Resolume "bypass/solo bump" style).
* **Master flash** (`/master/flash`): after grand master, `out = lerp(out, master_color, level)` per pixel (Normal-over of an opaque colour at opacity `level`), optionally restricted to a selection mask (`FlashTarget::Selection`). Blackout (Output) still wins over flash; fade-to-black does **not** suppress flash (an operator can flash during a DBO — console convention; VERIFY with LD users, setting `ftb_blocks_flash`).
* Flash buttons are subject to the strobe limiter: mashing a flash button at 8 Hz produces a rate-limited result unless safety is Off.

### 16.5 Strobe / flash limiter (photosensitivity safety)

**Purpose.** Reduce the risk of photosensitive seizures by limiting large-area luminance flashing above ~3 flashes per second. This is a *risk-reduction* feature, not a compliance certification for any venue regulation. On by default; turning it off requires an explicit, logged acknowledgement and shows a persistent warning (Studio + status). Changing `SafetySettings` requires the `safety.config` permission, which is never grantable to agents or the co-pilot (01 §15.2, SC-08-1). Agrees with 02 §F17/Q14 (node-level strobe defaults) — this limiter is the engine-level backstop.

**Reference criteria** (adapted from WCAG 2.x SC 2.3.1 "Three Flashes or Below Threshold" and its definitions of *general flash* and *red flash* thresholds; VERIFY exact current definitions, especially the WCAG 2.2 red-flash definition, and their applicability to stage lighting):

* A **general flash** is a pair of opposing changes in relative luminance of ≥ 10 % of the maximum relative luminance where the darker state is below 0.80 relative luminance.
* Content is below threshold if there are no more than **3 flashes in any 1-second period**, or if the flashing area is small (WCAG uses 0.006 sr / 25 % of any 10° visual field at typical viewing distance — for physical lighting we approximate "area" by fraction of the rig's emitting area per spatial zone; VERIFY).
* **Red flash**: transitions involving saturated red (WCAG 2.2 defines saturated red via the proportion `R / (R + G + B) ≥ 0.8` — VERIFY) are counted separately with the same limit.

**Algorithm** (Render, after flash layer, before 04 colour pipeline; GPU-resident or CPU):

```text
Compile (SafetyRt):
  zones: partition pixels into Z spatial zones (default 4×4 grid over the stage's front-view canvas bounds; pixels without
         a front-view position → nearest zone by 3D pos); per-pixel zone index (u8) + trilinear weights to 4 neighbouring
         zone centres for seam-free gain interpolation
  area[z] = Σ pixel area weight (03 emitter class default 1) / total
  zones with area[z] < min_area (default 0.05) are merged into neighbours

Per frame:
  1. Reduce: Y[z] = Σ w_i · lum(i) / Σ w_i,  Yr[z] = Σ w_i · red_lum(i) / Σ w_i      // lum relative to calibrated white, clamped [0,1]
     (red_lum counts only pixels with R/(R+G+B) ≥ 0.8)
  2. Per zone state machine (also one "global" pseudo-zone = whole rig):
       detect transitions on Y_in (input) with hysteresis: a transition is a change of ≥ 0.10 from the last extremum,
       with the dark extremum < 0.80; two opposing transitions = one flash; push flash timestamps into a 1 s window ring (cap 16)
       if count_in_window(z) ≥ 3 and area_effective(z) ≥ min_area: engaged[z] = true, hold until 2 s without input flashes
  3. If engaged[z]: rise-rate limit the zone output luminance:
       Y_out[z] = min(Y_in[z], Y_out_prev[z] + r_up · dt)          // falls are instant; rises limited
       r_up = 0.10 / (1 / (2 · f_max)) = 0.6 /s  for f_max = 3 Hz     // a 10 % rise takes ≥ 1/6 s ⇒ ≤ 3 flash pairs/s
       gain[z] = Y_out[z] / max(Y_in[z], 1e-4)  (≤ 1)
     else: Y_out[z] = Y_in[z]; gain[z] = 1
  4. Apply: pixel colour ·= Σ_j trilinear_w_ij · gain[z_j]   (fused into master epilogue kernel)
```

* Only ever **dims** (gain ≤ 1): it cannot create light. Dark phases pass instantly; bright phases are slowed — a 10 Hz full-rig strobe becomes a slow rise to a steady mid level instead of flashing.
* Small-area flashing (a single prop under `min_area`) is unaffected; the global pseudo-zone catches many small zones flashing in sync.
* GPU implementation: pass 1 workgroup reduction with shared-memory partial sums per zone → zone buffer; pass 2 single workgroup updates zone states (persistent storage buffer, `StateObj::GpuBuffer`); pass 3 = gain apply fused into master epilogue. No CPU readback in the loop; `engaged` bitset read back (1–2 frames late) for UI/meters. CPU: same in one pass + scalar state update.
* Settings (`SafetySettings`): `mode: Standard (3 Hz, default) | Strict (2 Hz, min_area 0.02) | Off`, `zones: (4,4)`, `min_area`, `red_rule: bool (default true)`, `acknowledged_off_by: Option<(ClientId, timestamp)>`.
* Cost: ≈ 1 extra read pass over the master frame (CPU 100 k px Pi 5 ≈ 0.4 ms; GPU 1 M px ≈ 0.05 ms).
* Telemetry/log: `RtEvent::LimiterEngaged{zone, flashes}` (rate-limited) → status, so operators know why their strobe looks soft.

---

## 17. Real-time budget and per-thread responsibilities

### 17.1 Render step mapping (spine §5.4, 01 §8.1 — normative order, ERRATA E19)

| Step | 05 work | Budget (desktop GPU, 1 M px) | Budget (Pi 5 CPU, 100 k px, 40 Hz) |
|---|---|---|---|
| 0 swap | apply `ShowSwap` (new `MixerProgram`/`ModulationProgram`/`CueProgram`, `SessionRemap`) | — | — |
| 1a transport events | (06) drain `ControlEvent::Transport`; 05's tap/nudge/SetBpm semantics applied here | — | — |
| 1b transport advance | (06 owns the advance) 05 tempo inputs: Link extrapolation/slew (C18), MIDI clock snapshot (C36), AudioFollow, flywheel | 2 µs | 5 µs |
| 1c arrangement | (06) — 05 consumes its per-track output in step 4 | — | — |
| 2 drain + launch | remaining `ControlEvent`s → slots, clip events, cue ops; launch scheduler (using this frame's `snapshot.beat_at()`/`time_sig`); follow actions; auto-pilot; cue player; back-to-arr | 20 µs | 60 µs |
| 3 modulation | ModulationProgram (≤ 256 mods, ≤ 4096 routes), morphs | 50 µs | 150 µs |
| 4–6 | track frames (02 graphs), transitions, scope, inserts (02), composite, sends, buses, master, flash, limiter, meters | mixer-own ≈ 0.1 ms per strip (bandwidth-bound) | ≈ 0.5 ms per strip (8 strips ≈ 4 ms) |

* **No allocation**: all state in fixed-capacity arrays sized at compile (`SessionState`, `ModState`, `CuePlayerRt`, mixer arena); events are `Copy`. Verified by 01 §19 allocation guard (CPU backend) — test in §19.5.
* **No blocking**: Render only touches SPSC rings, triple buffers, atomics. The Link thread is never waited on (snapshot + extrapolation).
* **Bounded work**: max strips 512, max scenes 1024, max clips 65 535, max concurrently playing instances = 2 × content tracks; launch events beyond 4096/tick deferred (01 C3/C4 bound).

### 17.2 Other threads

| Thread | 05 work | Constraints |
|---|---|---|
| IO | MIDI/OSC/HID decode, MappingTable lookup, takeover, learn, ControllerSession, LED feedback (30 Hz), MIDI clock in PLL / out timer | MIDI in → `io_to_render` push < 50 µs; no blocking on Control; feedback sends via non-blocking `midir` output (VERIFY midir send is non-blocking on all OSes; else a dedicated MIDI-out thread with an SPSC ring) |
| Audio analysis | STFT, bands, onsets, tempo/phase | per hop < 0.5 ms (Pi 5); preallocated |
| Link | session capture (500 Hz), commands from `link_cmd_rt` (C33, Render) and `link_cmd_ctl` (C34, Control) | may block briefly; never waited on |
| Control | commands, readback-driven API predictions, Capture/RecordCue, learn begin/end | normal |
| Compiler | MixerProgram, ModulationProgram, MappingTable, CueProgram, SafetyRt zones | normal; incremental per dirty class: `MIXER`, `SESSION`, `MODULATION`, `MAPPING` (01 §7.2 classes). M0: no Compiler thread — Control compiles the `MixerProgram` once, synchronously, as part of the full show compile at load |

### 17.3 Recompile and carry-over

* `SessionRemap` (01 §7.6): playing/pending instances carried by `(TrackId, ClipId, voice)`; graph state follows 01 §7.6's `StateKey` (instance = 02 `GraphInstanceId` = hash of `GraphOwner::Clip{track, clip, voice}`); a removed playing clip fades out using its own `fade_out` (or a 250 ms default); a moved clip (other slot, same track) keeps playing; a clip moved to another track keeps playing on the **new** track (its instance key changes ⇒ 02 state is not carried: documented).
* Modulator state carried by `ModulatorId` (phase continuity); route smoothing state by `ModRouteId`.
* Auto-pilot and cue player carried by value; the transport (06 `TransportState`, including 05's tap/Link/MIDI-clock sub-state) is carried by 06.
* IO-side state (takeover, ControllerSession) is keyed by `MappingId` and device, survives MappingTable swaps.

---

## 18. Live-show failure modes and edge cases

| # | Situation | Behaviour |
|---|---|---|
| F1 | MIDI controller unplugged mid-show | IO detects port loss (enumeration every 1 s + send errors); all Gate/Repeat clips held by that device release; Pickup engagement reset; `device.lost` notification; mappings kept. On replug (matched by port name / identity reply): init messages, full LED refresh. |
| F2 | Two controllers fight over a param | last writer wins per frame; Pickup prevents jumps from the "stale" controller; readback source tag shows who moved it (07). |
| F3 | Audio interface lost | `AudioStatus::NoDevice`; bands decay to 0 (200 ms); AudioFollow tempo → Flywheel; reconnect attempted every 2 s by device name. |
| F4 | Link peer changes tempo drastically / joins with different phase | slewed tempo/phase changes; > 0.25 beat error steps with `discontinuity`; pending launches (beats) follow. |
| F5 | Launch of a clip whose graph is still compiling | §9.5 (slide up to 4 boundaries in show mode, else black until ready). |
| F6 | Recompile during a transition | instances carried by ClipId; transition progress carried (it is time-based). |
| F7 | 8-bar quantization at slow tempo (32 s at 60 BPM) | countdown in UI and controller blink; double-tap = launch now; Stop button cancels pending. |
| F8 | Pad hit just after the downbeat | late grace (§9.3) launches on the passed downbeat, phase-correct. |
| F9 | MIDI flood (encoder spinning, faulty device) | per-slot coalescing in IO (01 C4); per-port rate cap (default 2000 msg/s) with drop counter; learn ignores floods. |
| F10 | Feedback loop: our sACN/Art-Net output looped into DMX input mapping | DMX input sources filter own CID/IP (04 / 01 E20); mapping compile warns if a DmxIn mapping targets params that feed outputs on the same universe. |
| F11 | Solo left on accidentally | solo indicator in status bar; `Release all solos` action; solo/cue never persisted as "on" in show mode autosave restore (setting `restore_solo=false`). |
| F12 | Everything muted / master at 0 / FTB engaged and operator panics | status shows "OUTPUT DIMMED: reason" list (blackout, FTB, master 0, all muted, limiter engaged, disarmed). |
| F13 | Strobe limiter makes intended strobe soft | limiter event in status with zone; operator may switch to Off with acknowledgement (logged with client identity). |
| F14 | Follow-action loop with all-zero-length clips | follow time min = 1/32 beat; max 64 follow launches per track per beat (excess ignored + warning). |
| F15 | Cue GO pressed rapidly | `go_while_fading = Jump` completes fades; debounce 50 ms per input. |
| F16 | Transport stopped with Link start/stop sync and a launch arrives | `launch_starts_transport`: request play at next quantum (Link) — launch is scheduled at that boundary. |
| F17 | Track deleted while playing / while mapped | playing instance fades out; mappings become dangling (inert) and revive on undo. |
| F18 | Scene count changed while a scene launch is pending | pending scene resolved at launch time by `SceneId`; if deleted, pending cancelled. |
| F19 | Tempo source MidiClock with jittery clock | median+PLL; jitter > 5 ms p99 ⇒ warning; tempo display smoothed. |
| F20 | Render restart (01 §16.4) | Session/transport/modulator state is part of `RtState` and is re-seeded from the last readback snapshot (01 §16.4 live values preserved): playing clips relaunch at their recorded beat positions; pending launches are lost (documented). |
| F21 | Crossfader at center with Normal-blend decks | warning W05-XFADE-NORMAL (§7.2). |
| F22 | Insert graph faults | Bypass policy: input passes through (02). |
| F23 | Very large rig on CPU with many tracks | compile-time budget estimate (strips × pixels) vs measured; `W05-MIX-BUDGET` with suggestion (scope tracks, fewer buses, disable meters). |
| F24 | Photosensitive content from imported xLights sequences (M4) | baked sequences pass through the same master limiter. |
| F25 | Grand master modulated by audio and audio stops | decays to the route's zero contribution (Add) — operators should use Scale mode for "audio ducks master" so silence = full or zero as chosen; documented. |

---

## 19. Testing strategy

All RT logic is written against `VirtualClock` (01 §4.1) and fake input/Link/audio sources, so tests are deterministic and run in CI without devices.

### 19.1 Unit tests — blend and mixer math (`lux-mixer`)

| Test | Cases |
|---|---|
| Golden blend table | §5.5 values for every mode, CPU and GPU kernels, tolerance 1e-5 (f32) / 2e-3 (f16) |
| Opacity/intensity | Normal: `o=0` ⇒ identity; `i=0, o=1` ⇒ opaque black over d; Add: `o` and `i` equivalent |
| Alpha | a fully transparent source (α=0, colour 0) is the identity for every mode **except** Mask/AlphaMask (transparent mask = fully masked, by definition) and InverseMask (identity) — table-driven per mode |
| HDR split | Screen/Overlay with S=3, D=0.5 equals spec formula; result ≥ max(S,D) for Screen |
| Mask modes | white mask ⇒ identity; black mask ⇒ transparent; `o=0.5` half-way |
| Sends | Pre unaffected by opacity/xfade, silenced by mute; Post scales with gain; Add/Max/Over accumulation |
| Solo matrix | table-driven: tree with groups/buses × solo/mute/solo_safe combinations → expected audible set (≥ 40 cases incl. soloed child inside muted group = inaudible) |
| Crossfader curves | gA/gB at x ∈ {0, 0.25, 0.5, 0.75, 1} per curve; Shaped(1) == Linear, Shaped(2) == DipFree; reverse symmetry |
| Scope | feather 0 = hard mask; empty selection = no contribution; group ∩ child scopes |

### 19.2 Golden image/frame tests

* Headless engine renders 2–8 tracks × modes onto a 64×64 matrix + a 300-px line prop; CPU output dumped as `insta` binary snapshots; GPU output compared to CPU within tolerance (per spine §4 testing).
* Transition goldens: Crossfade/FadeThroughBlack/Graph(`comp.transition` wipe) at p ∈ {0, .25, .5, 1}.
* Limiter golden: 10 Hz full-white strobe for 3 s → recorded per-frame mean luminance curve matches snapshot; flash count (measured by an independent WCAG-style counter in the test) ≤ 3 per any 1 s window after engagement; 2 Hz strobe passes untouched; single small prop at 10 Hz untouched.

### 19.3 Property tests (`proptest`)

* **Mixer vs reference:** random track trees (≤ 4 levels, ≤ 16 strips, random modes/opacity/sends/solo/mute) evaluated by `MixerExec` equal a naive recursive reference evaluator (straightforward per-pixel recursion) within 1e-5.
* **Normal-over associativity** for opaque/transparent mixes; Add commutativity; all outputs finite, ≥ 0, α ∈ [0,1].
* **Transport T1:** random sequences of SetBpm/Nudge/Play/Stop/Link snapshots with bounded tempo changes ⇒ beat continuous and non-decreasing while playing (except explicit Locate).
* **Quantization:** for random `(beat_in, q, time_sig, late_grace)`: result is a multiple of grid; ≥ beat_in − grace; < beat_in + grid.
* **Modulation:** results always within param range; Add with depth 0 is identity; cycles never panic and produce bounded values; topo order respects dependencies.
* **Takeover:** Pickup never emits a value until crossing; Scale converges so that at hw end stop param = end stop.
* **Tap tempo:** random jittered taps (σ = 10 ms) around a BPM in [60, 200] converge within ±0.5 BPM after 8 taps; single outlier tap rejected.
* **Serialization:** Track/Clip/Scene/Mapping/ModRoute/CueList round-trip (01 D5).

### 19.4 Session/launch scenario tests (script DSL)

A tiny scripted harness drives `VirtualClock`, events and asserts on `RtEvent`s and readback:

```
bpm 120; quantize 1bar; play
at 0.95s press A1                      # beat 1.9 → next bar beat 4.0
expect ClipStarted(A1) at beat 4.0
at 2.05s press A2 (late, grace 1/16)   # beat 4.1 > 4.0+0.0625 → next bar 8.0
expect ClipStarted(A2) at beat 8.0
set late_grace 1/8; at 4.03s press A3  # beat 8.06 ≤ grace → launches at 8.0 with clip_beat 0.06
expect ClipStarted(A3) at beat 8.0 clip_beat≈0.06
```

Cases: each launch mode (Gate release before boundary cancels; Toggle stop; Repeat cadence), legato offset, retrigger modes, follow actions (deterministic seed; Next wrap; Other with single clip; Jump), scene launch with stop buttons/empty slots, scene tempo change at boundary, transitions incl. interruption (held frame), tempo change while pending, Back to Arrangement rules R1–R9 (with a stub ArrangementProgram), auto-pilot state machine (manual touch suspends; candidate not ready skip), cue list GO/BACK/GOTO tracking vs non-tracking, panic clears everything in one tick.

### 19.5 Real-time conformance

* Allocation guard (01 §19) around 10 000 frames of: 16 tracks, 4 groups, 4 buses, 64 modulators, 512 routes, crossfading auto-pilot, cue list with fades, limiter on — zero allocations (CPU backend).
* Worst-case timing benchmark (criterion) per op on reference machines; regression gate +15 %.
* IO latency test: virtual MIDI port (ALSA seq on Linux CI) → note → packet on the virtual receiver (`tools/lux-recv`); assert p99 < 1 frame + 2 ms (spine §15) with `FrameLocked` outputs.

### 19.6 Decoder and device tests

* MIDI decoder corpus: running status, note-on vel 0, 14-bit pairs with missing LSB, NRPN sequences (with and without data LSB), relative encodings (all three), SysEx passthrough boundaries, identity reply parsing.
* Profile tests: every shipped profile JSON validates against schema; template application produces expected mappings; LED feedback for a scripted session produces expected MIDI byte streams (`insta` snapshots).
* OSC: custom pattern mappings, bundles with timetags (via 01's timer wheel).

### 19.7 Audio analysis tests

| Signal | Expectation |
|---|---|
| Click track 128 BPM (and 90, 174) | BPM within ±0.5 after 6 s; beat phase error < 20 ms rms; confidence > 0.8 |
| Click track with tempo ramp 120→130 over 30 s | tracks within ±1 BPM, no octave jump |
| Sines at 60 Hz / 1 kHz / 8 kHz | energy lands in low/mid/high band respectively (> 90 % of band energy) |
| Impulses at known times | onset detected within ±1 hop (5.3 ms) + look-ahead; no double detection inside refractory |
| Silence / −70 dB noise | bands 0 (gate), no onsets, no beats |
| Recorded music excerpts (licensed test corpus, ~20 tracks) | BPM accuracy (±2 %, octave-tolerant) ≥ 85 % — tracked metric, not a hard gate |
| Latency | `t_audio` alignment validated with a synthetic loopback (sample-accurate generator → analysis) within 2 ms |

### 19.8 Integration tests

* Two engines in one process with Link enabled on loopback: tempo change on one propagates; quantized launches on both land on the same beat (± 1 ms in virtual time). Plus a manual interop checklist with Ableton Live (M2 exit).
* End-to-end show: load sample project → MIDI script launches scenes/flash/panic → `tools/lux-recv` frames compared to golden dump (with 02/03/04).
* Soak: 12 h auto-pilot run with random launches/recompiles every 30 s; no leaks (RSS stable ±2 %), no dropped frames beyond budget, no stuck gates.

---

## 20. Milestone breakdown

| M | 05 scope | Exit tests |
|---|---|---|
| **M0 First light** (unified M0 scope, ERRATA-review-1) | **Exactly the unified M0 mixer item:** two content tracks (`Track`, `TrackKind::Content` only, no groups, buses, inserts, sends, scopes or solo), each with **one fixed graph** given in `performance/mixer.json` (one clip per track, owner `GraphOwner::Clip { track, clip, voice: 0 }`, playing from load — no slot grid, scenes, launch scheduling, quantization or transitions); `ChannelStrip` opacity / intensity / mute / blend with 5 modes {Normal, Add, Multiply, Screen, Max} (the 02 M0 `lux-render::blend` set); `Master` with linear `/master/intensity` only (no flash, fade-to-black or strobe limiter); `MixerProgram` with ops `Clear` / `EvalTrack` / `Composite` / `MasterOut` on the **CPU** backend, zero-alloc in steady state. `mixer.json` is deserialized directly into the imbl Document by 06's read-only M0 loader (SchemaTag major check); there are no `MixerCommand`s, undo or save, and the `MixerProgram` is built by Control in the synchronous full compile (no Compiler thread). Live values: `/tracks/{t}/mixer/{opacity,intensity,blend,mute}` and `/master/intensity` slots, set only via `lux-engine run --set path=value` → Control → `ControlEvent::SetSlot` (no network API). **Not in 05's M0:** transport (06 M0 owns it: Internal source, constant BPM, Play/Stop CLI flags, `TransportSnapshot` → `TimeInfo`), tap/Link/MIDI clock/audio, mapping, modulation, panic/flash/limiter, IO/Audio/Link threads. Blackout is 01/04's SIGUSR1 toggle and `OutputOverrides`, not a 05 feature. | §5.5 blend golden values (5 M0 modes, CPU); two-track golden frame end to end through `tools/lux-recv`; blocking CI steady-state zero-allocation test covering the mixer (with render, colour and output); demo project load (`mixer.json` deserialization) |
| **M1 Studio** | `MixerCommand`s (`AddTrack`, `RemoveTrack`, `MoveTrack`, …) with undo and `Set` paths via the live-ops API; Document serialization round-trip for mixer types; Compiler-thread incremental `MixerProgram` compile; all blend modes in §5.3 incl. Mask/HTP/LTP (soft light etc. per 02); groups; inserts (track/bus/master) with bypass & dry/wet; buses + sends (pre/post); solo-in-place, solo_safe; track scope (selection, feather, canvas); GPU mixer kernels; meters + `MeterBlock`; undoable mixer commands; tap tempo, BPM edit; simple **clip slots without quantization** (launch = immediate, Cut) so Studio can switch content | solo matrix, property mixer-vs-reference, GPU/CPU parity goldens, serialization round-trip |
| **M2 Live** | Full Session: clips (timing, launch settings, fades), scenes, global/clip quantization with late grace, launch modes, legato, retrigger, follow actions, transitions (Cut/Crossfade/FTB/UseClipFades/Graph), stop buttons, graph readiness; crossfader + curves + XfadeAssign; **deck layout preset** + auto-change/auto-pilot; modulation system (all types except Clip signal/Graph → M2 late), routes, macros, cycles; MIDI/OSC mapping + learn + takeover; controller profiles: APC mini mk2, APC40 mkII, Launchpad X / Mini mk3, TouchOSC; LED feedback; audio analysis (bands, onsets, beat/BPM, AudioFollow) + latency compensation (configured offsets); **Ableton Link** (tempo, phase, quantum; start/stop sync optional); panic/flash/FTB; **strobe limiter (on by default)**; cue mix (preview solo) | §19.4 scenario suite; Link two-engine test + Live interop checklist; audio corpus metrics; limiter goldens; IO latency p99 |
| **M3 Stage** | Push 2 (no display), MIDI Fighter Twister/3D, generic DJ profile; HID/gamepads; DMX input as mapping source; HTP/LTP `AttrMerge` for fixture attribute params; blend of `Surface` textures per strip (projector content); remaining non-separable blend modes; OSC custom pattern feedback | surface blend goldens; HID tests |
| **M4 Arrangement** | Back to Arrangement state machine wired to 06; ArrangementProgram-driven track playback; session→arrangement recording events; cue lists + action macros (CueProgram, tracking); show-mode wait_for_ready; MIDI clock in/out; DJ controller profiles (DDJ-FLX4, Hercules); tap-along latency calibration; time signatures & scene time-sig changes fully | R1–R9 tests; cue tests; MIDI clock jitter tests |
| **M5 AI** | Stems in `AudioFeatures`; downbeat/section info from 08 feeding phrase-aware auto-pilot; co-pilot integration (auto-pilot yields to co-pilot); Stream Deck-style devices | co-pilot hand-off tests |
| **M6 Scale** | Frame attribute plane + `CompositeAttrs` HTP/LTP for movers; multi-engine shared transport (Link already covers tempo; cluster sync of session state); Push 2 display; per-zone limiter calibrated to venue geometry/viewing distance | cluster sync tests |

---

## 21. Interfaces with other subsystems

### 21.1 Types 05 provides (crate)

| Type | Crate | Consumers |
|---|---|---|
| `Track`, `TrackKind`, `ChannelStrip`, `Insert`, `InsertId`, `Send`, `SendTap`, `TrackScope`, `XfadeAssign`, `Bus`, `BusInputMode`, `Master`, `Slot`, `PlaySource` | lux-mixer | 01 (Document), 06 (file format), 07, 08 |
| `Clip` (incl. `ref_bpm`, `envelopes` of 06's `ClipEnvelope` type), `GraphRef`, `ParamSnapshot`, `ClipTiming`, `LaunchSettings`, `LaunchMode`, `FollowActions`, `FollowAction`, `TransitionSpec`, `TransitionKind`, `Scene`, `Quantize` (the one quantizer name; 06 uses it, ERRATA E10), `TimeSig`, `SessionSettings` | lux-show | 01, 02 (clip owners), 06, 07, 08 |
| `MixerCommand`, `SessionCommand`, `ModulationCommand`, `MappingCommand`, `CueCommand` + handlers | lux-mixer / lux-show / lux-io | 01 (Command enum), 07, 08 |
| `MixerProgram`, `ModulationProgram`, `MappingTable`, `CueProgram`, `SafetyRt`, `SessionRemap` | lux-mixer / lux-show / lux-io | 01 (`CompiledShow`, `ShowSwap`) |
| `SessionState`, `SessionSnapshot`, `MeterBlock`, `StripMeter`, `ModState` | lux-show / lux-mixer | 01 (`RtState`, `Readback`), 07 |
| Tempo-input sub-state embedded in 06's `TransportState`: `TapState`, `LinkRt`, `MidiClockRt`, `SourceState` (§8.1); semantics of `SetBpm`/`TapTempo`/`Nudge` | lux-show (`transport` module, 06 owns the struct) | 06 |
| `ClipOp`, `SceneOp`, `ClipEvent` (the 01 `ControlEvent::Clip` payload only), `SceneEvent`, `CueOp`, `PerfOp` (concrete) | lux-show | 01 (`LiveOp`, `ControlEvent`) |
| `RtEvent` 05 variants (below) | lux-show | 01 (C6), 06 (recording), 07 |
| `AudioFeatures`, `AudioStatus`, `StemFeatures` | lux-io | 01 (C13), 02 (`FrameCtx.audio`), 08 |
| `LinkSnapshot`, `LinkCmd`, `MidiClockSnapshot` | lux-show / lux-io | 01 (C18 `link_state`, C33 `link_cmd_rt`, C34 `link_cmd_ctl`, C36 `midi_clock`), 06 (step 1b) |
| `ControllerProfile`, `Mapping`, `InputSource`, `MapTarget`, `Action`, `Takeover` | lux-io | 07 (mapping UX), 08 (MCP tools) |
| `Modulator`, `ModulatorKind`, `ModRoute`, `ModSource`, `Macro`, `CueList`, `Cue`, `CueAction` | lux-show | 06, 07, 08 |
| `TimeInfo` population (beat, bpm, phases, clip_t, clip_beat, clip_progress, discontinuity) | lux-show | 02 |

```rust
// 05's RtEvent variants (Render → Control, Copy; 01 C6)
pub enum SessionRtEvent {
    ClipQueued { track: u16, clip: u32, at_beat: f64 },
    // ClipStarted/ClipStopped carry the fields 06 §10 recording needs (ERRATA E10); 06 uses these names.
    ClipStarted { track: u16, clip: u32, at_beat: f64, frame: u64,
                  song_secs: f64,          // song position (06 SongTime secs) at the boundary
                  content_offset: f64,     // clip position at start (legato / start_offset / late-grace phase)
                  transition: TransitionTag },   // Cut | Crossfade | FadeThroughBlack | UseClipFades | Graph (u8)
    ClipStopped { track: u16, clip: u32, at_beat: f64, reason: StopReason,
                  song_secs: f64, content_offset: f64, transition: TransitionTag },
    SceneLaunched { scene: u32, at_beat: f64 },
    FollowActionFired { track: u16, action: u8 },
    LaunchDelayed { track: u16, clip: u32, new_beat: f64 },
    ArmRequest { clip: u32 },
    TransportChanged { playing: bool, bpm: f32, source: u8 },
    Tap { bpm: f32 },
    AutoPilot { idx: u16, state: u8 },
    Cue { list: u16, cue: u16, state: u8 },
    LimiterEngaged { zone: u8, flashes: u8 },
    PanicApplied,
}

pub struct SessionSnapshot {         // in Readback (01 §5.6), fixed capacity
    pub tracks: Box<[TrackSnap]>,    // per content track: source, playing clip idx, outgoing, pending {clip, at_beat}, clip_pos, progress
    pub scene_pending: Option<(u32, f64)>,
    pub autopilot: Box<[(u8 /*state*/, f64 /*next change beat*/)]>,
    pub cues: Box<[(u16, u16, u8)]>,
}
// TransportSnapshot is 06's (§7.2, single owner, ERRATA E1). It must expose for 05/07: is_playing(), beat, beat_at(t),
// bpm, time_sig, source, source_state, Link peer count and the current tap BPM.
```

### 21.2 Per spec

| Spec | We consume | We provide |
|---|---|---|
| **01 engine-runtime-api** | `Document`, `Id<T>`, `IdMap`; `ParamPath`, `ParamMeta`, `ParamRegistry`, `Value`; `SlotId`, `SlotState`, `RtState` (`slots` is the only live-value store, ERRATA E6); `SourceTag` (01 §5.3) and `ClientKind`/`Origin` (01 §6.5) — referenced, never re-declared (ERRATA E11); `ControlEvent` framework (incl. `SetSlot{source: SourceTag}`, `SetSlotNorm`, `SetRelNorm`, epoch tagging), `LiveOp`; `Command` framework, `CommandHandler`, `DirtyClass`/`DirtySet`; `CompiledShow`, `ParamTable`, `ShowSwap`, `SessionRemap` slot, `StateKey`; `Readback`; `OutputOverrides` (blackout/freeze/dim); panic protocol §16.3; normative Render tick order §8.1 (ERRATA E19); `MonoNs`, `Beats`, `ClockMap`, `Clock`/`VirtualClock`; channels C3/C4/C6/C12/C13/C18/C33/C34/C36 (01 §9 single table); `RtGuardAlloc`; OSC tree & timer wheel (§12); API methods `clip.*`, `scene.*`, `transport.*`; permissions incl. `safety.config` (§15.2) | Concrete `ClipOp`, `SceneOp`, `ClipEvent`, `SceneEvent`, `CueOp`, `PerfOp`; `SessionState`, `ModState`; `MixerProgram`, `ModulationProgram`, `MappingTable`, `CueProgram`, `SessionRemap`; `MeterBlock`, `SessionSnapshot`; `AudioFeatures`, `LinkSnapshot`, `LinkCmd`, `MidiClockSnapshot`; command handlers (`Command::Cue` included); API methods `mapping.learn.begin/end`, `cue.go/back/goto`, `perf.flash`, `autopilot.set`, `input.key` (keyboard source); `LiveOp` variants `Perf`, `Cue` and `ControlEvent` `SetRelNorm`, `Cue` (SC-05-7, folded; ≤ 48 B, `Copy`). `TransportOp` is 06's (01 §5.4 references 06 §7.3). |
| **02 node-graph** | `GraphKind::{Content, Effect, Control}`; `GraphOwner::{Clip { track, clip, voice }, Transition { track }, Insert, Modulator, Preview}` (02 owns the enum, ERRATA E9) and `GraphInstanceId`; `GraphRuntime`/`eval_instance` → `InstanceResult` (exported Frame slot, clip signals), `ParamLayout` (per param slot: the 01 `SlotId`)/`ParamSlotInfo`/`ExposedParam`, `ModSink`/`ModBlock` (02-owned offset buffer), `BlendMode` + `blend::wgsl_fn`/`blend::cpu_blend`, `comp.transition`/`TransitionNode`, `Preset`/`MorphState` and recall semantics (writing `SlotState` fields only), `GraphCompileState`, `NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop}` (clip lifecycle, ERRATA E10), `ControlNode` implementations, `TriggerEvent`, `FRAME_MAX`, Frame semantics (premultiplied, sanitize), `TimeInfo`/`FrameCtx` | Clip/insert/transition owners with stable `InsertId` and clip `voice` selection (§10.5); `TrackScope` (domain + default canvas); `TimeInfo` clip values (beat/bpm/phases come from 06's `TransportSnapshot`); `AudioFeatures`; modulation offsets via `ModSink`; clip lifecycle triggers; `ExternalTriggers` routing (MIDI notes → graph Trigger params); `max_instances_per_track = 2` (voices 0/1, +1 transition instance per track using Graph transitions) for exported-slot sizing; arm requests |
| **03 stage-mapping** | `SelectionExpr`, `SelectionKey`, `PixelSet`, selection resolution + boundary distance for feather; `CanvasId`; front-view canvas bounds + pixel positions for limiter zones; `ChannelTable`/`ChannelEntry`/`AttrSource::Param` + attribute class (for `AttrMerge`); `SurfaceId`; per-pixel area weight / `EmitterClass` | Track scopes as selection consumers; live param slots for `/stage/...` attrs participate in modulation/mapping; surface routing per track (M3) |
| **04 output-protocols** | Per-output latency estimate (`OutputLatency { ns }`) for `L_out`; FrameLocked timing; colour pipeline consumes our master `Frame`; black templates (blackout is 01/04); calibrated white luminance (for `lum`, limiter); DMX input (Art-Net/sACN in) decoded channels for `DmxIn` mappings + own-CID filter | Master output `Frame` (linear, premultiplied, sanitized, **already scaled by `/master/intensity` and strobe-limited**); 04 stage 1 is `output · port · prop_brightness` only — no `/master/brightness` and no limiter-multiplier slot (ERRATA E8, SC-05-2, SC-05-9); `MeterBlock.power` slot for 04's power estimate |
| **06 arrangement-persistence** | Single transport (ERRATA E1): `TransportState` (absorbing 05's beat anchor, time_sig, nudge, `beat_at`, `beat_at_wire`, tap/Link/MIDI-clock sub-state, `source_state`), `TransportSnapshot` (`beat_at()`, `time_sig`), `TransportSource`, `TransportOp`/`TransportEvent`, `TransportClock` (C22), stop-semantics table (06 §7.4); `ArrangementProgram::active(track, beat) -> Option<ArrClipRef>`; automation lane presence per slot (for Back-to-Arrangement R3/R4); arrangement start marker; tempo map (Timecode source, Link Lead/Follow §7.7); recording hooks; `ClipEnvelope`/`EnvelopeId`; project files and schema tags (06 §16.1 is the single authority, ERRATA E18): `performance/mixer.json` (`luxgraph/mixer@1`), `performance/clips/<ClipId>.json` (`luxgraph/clip@1`), `performance/scenes.json` (`luxgraph/scenes@1`), `performance/cues.json`, `mappings/{modulators,macros,mappings,routes}.json`, `mappings/profiles/`; read-only M0 loader subset (incl. `performance/mixer.json`); migrations framework (M1+) | Tempo-input semantics (§8) and the session-track stop rule for 06 §7.4; Back-to-Arrangement rules R1–R9; `SessionRtEvent`s for recording (`ClipStarted`/`ClipStopped` with `song_secs`, `content_offset`, `transition`); `Quantize`; `Clip.ref_bpm`/`Clip.envelopes`; JSON-serializable doc types (Track…CueList) with `schemars` schemas under 06's per-file tags; deterministic RNG seeds for offline bake parity |
| **07 studio-ux** | — (requirements only: mixer/session/deck/cue layouts, learn UX, ghost takeover indicator, limiter/output-dimmed status) | Snapshots (session, transport, meters with `color_avg` for glowing chips), `RtEvent`s, profile/template catalogue, layout hints (`ui.layout = "decks"`), diagnostics (`W05-*`/`E05-*`) |
| **08 ai** | Co-pilot launches via API (`clip.launch`, `scene.launch`, `autopilot.set`) with `ClientKind::CoPilot` / `SourceTag::CoPilot` (01); downbeat/section analysis (M5) → `AudioFeatures.stems` / phrase info | MCP-exposed commands and live ops (mixer, session, modulation, mapping, cue); `Clip.energy`/`tags` for selection; auto-pilot yields to co-pilot; safety: co-pilot and agents cannot disable the strobe limiter or change `SafetySettings` (the `safety.config` permission is never grantable to agents, 01 §15.2, SC-08-1) and cannot panic-release (human role) |

### 21.3 Diagnostics codes (05)

| Code | Severity | Meaning |
|---|---|---|
| E05-SEND-CYCLE | error (command rejected) | bus send to earlier bus |
| E05-TEMPO-SLAVED | error (op rejected) | SetBpm while following an external source |
| W05-SCOPE-EMPTY | warning | track scope resolves to no pixels |
| W05-DANGLING | warning | mapping/route target missing |
| W05-MOD-CYCLE | warning | modulation cycle broken with one-frame delay |
| W05-XFADE-NORMAL | warning | A/B-assigned strip uses Normal blend |
| W05-MIX-BUDGET | warning | estimated mixer cost exceeds frame budget |
| W05-LIMITER-OFF | warning (persistent) | strobe limiter disabled (with who/when) |
| I05-LAUNCH-DELAYED | info | launch slid to next boundary (graph not ready) |

---

## 22. Spine changes (folded into spine)

All of 05's proposed spine changes were **accepted** in ERRATA-review-1 and are folded into the spine; they are kept here as a record of what this spec relies on, with the amendments the errata attached. None remains a pending proposal.

| ID | Spine § | Folded change (as accepted) | Errata amendment / consequence |
|---|---|---|---|
| SC-05-1 | §7 | **Folded into spine.** Insert paths use stable IDs, and track/bus/master inserts exist: `/tracks/{trackId}/inserts/{insertId}/{params/{key}\|bypass\|mix}`, `/buses/{busId}/inserts/{insertId}/…`, `/master/inserts/{insertId}/…`. OSC may offer index aliases. | Same as 02's accepted change. |
| SC-05-2 | §7 | **Folded into spine.** Mixer/perf paths: `/tracks/{t}/mixer/{opacity\|intensity\|blend\|mute\|solo\|cue\|xfade}`, `/tracks/{t}/mixer/send/{busId}`, `/tracks/{t}/flash`, `/tracks/{t}/scope/feather`, `/tracks/{t}/transition/time`, `/buses/{b}/mixer/…`, `/master/{intensity\|crossfader\|xfade_curve\|xfade_sharpness\|flash\|ftb}`, `/transport/{bpm\|play\|tempo_source\|nudge\|back_to_arrangement}`, `/modulators/{id}/params/{p}`, `/mod_routes/{id}/{depth\|enabled}`, `/cue_lists/{id}/{go\|back}`, `/scenes/{sceneId}/launch`. "volume" is dropped for opacity and intensity. | 04 follows: `/master/intensity`, no `/master/brightness` (ERRATA E8). `/transport/*` slots act on 06's single transport. |
| SC-05-3 | §6 / §9 | **Folded into spine.** Frames are premultiplied in the mixer; opacity ≠ intensity semantics (§5.2) are normative. | Consistent with 02 and 04 (SC-04-6). |
| SC-05-4 | §5.4 | **Folded into spine.** Graph-produced modulation sources (clip signals, `ctl.probe`) arrive one frame late; step 6 ends with the master flash layer and strobe limiter before step 7. | Part of 01 §8.1's normative tick order (ERRATA E19). |
| SC-05-5 | §12 / 01 §5.1 | **Folded into spine.** Document gains `mod_routes: IdMap<ModRouteId, ModRoute>`, `cue_lists: IdMap<CueListId, CueList>`, `settings.session: SessionSettings`; `Command` gains `Cue(CueCommand)`. | Files `performance/cues.json`, `mappings/routes.json` and `mappings/profiles/` are listed in 06 §16.1 with 06's tags (ERRATA E18). |
| SC-05-6 | (02 §4.2) | **Folded into spine** within 02's unified `GraphOwner`: `Clip { track, clip, voice }` plus `Transition { track }` (transition graphs: `a: Frame, b: Frame, progress: Scalar → out: Frame`). | 02 owns the enum (ERRATA E9); 05 selects voices per §10.5. |
| SC-05-7 | (01 §5.4, §9) | **Folded into spine.** `LiveOp` gains `Perf(PerfOp)` and `Cue(CueOp)`; `ControlEvent` gains `SetRelNorm { track, exposed_idx, norm, source, epoch }` and `Cue(CueOpRt)`. | `ControlEvent` stays ≤ 48 B and `Copy`. |
| SC-05-8 | §9 | **Folded into spine.** `track_order[0]` is the bottom layer (`LayerOrder::FirstIsBottom`, configurable); buses composite above tracks; default track blend is Add. | — |
| SC-05-9 | §9 | **Folded into spine.** "Output-safe limiter" = (a) 05's photosensitivity strobe limiter on the master and (b) 04's per-output brightness/power limiting. The grand master `/master/intensity` is linear in the mixer. | 04 removes its limiter-multiplier and `/master/brightness` inputs (ERRATA E8). |
| SC-05-10 | §5.1 thread table | **Folded into spine.** Link thread and Audio analysis thread (separate from the cpal callback) are in the thread inventory. | Listed in 01 §3.1; Link requests split into `link_cmd_rt`/`link_cmd_ctl` (ERRATA E20). |

---

## 23. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | Default blend mode for new tracks | Normal / Add / Max | **Add**: light adds physically, black is transparent, decks crossfade at constant light. Normal stays one click away; Studio shows a "will occlude" hint when a Normal track sits over others. |
| Q2 | Layer order: is the first track the bottom or the top? | FirstIsBottom (Resolume layers count up) / FirstIsTop (Photoshop) | **FirstIsBottom** default, per-project setting `layer_order`. Session columns left→right = bottom→top is natural for Ableton users. |
| Q3 | Do muted tracks keep evaluating graphs? | always / never / per track | **Never by default** (saves budget), per-track `evaluate_when_muted` for stateful looks. Time stays phase-correct anyway. |
| Q4 | Do pre-fader sends survive mute? | yes (some DAWs) / no | **No**: in lighting, mute must make the track vanish everywhere. |
| Q5 | Interrupted transitions: held frame (static) vs 3 live instances | held frame / 3 instances / cut oldest | **Held frame** (bounded cost, 2 instances); revisit if users notice frozen motion in long (> 4 beats) transitions — then allow `max_instances = 3` per track as an opt-in. |
| Q6 | Strobe limiter default | on (Standard 3 Hz) / off / on only in show mode | **On everywhere**, disabling requires acknowledgement + logging; consult a photosensitivity expert before 1.0 (VERIFY criteria; we are adapting screen-based WCAG guidance to physical lighting). |
| Q7 | Area model for the limiter | screen-space zones (front view) / 3D zones / per-prop | **Front-view 4×4 zones + global pseudo-zone** now; M6: zones from audience viewpoint and distance (true visual angle). |
| Q8 | Link start/stop sync default | on / off | **Off**: a DJ stopping playback must not stop lights; opt-in per project. |
| Q9 | Follow-action group definition | contiguous run (Ableton ≤ 10) / whole column (later Ableton) | **Contiguous run** (more control, matches many existing workflows); setting `follow_group = Column` later if users ask. VERIFY current Ableton behaviour for parity docs. |
| Q10 | Should scene launches respect per-clip quantization overrides? | scene quantize only / per clip | **Scene/global only** so rows land together; per-clip quantization applies to single-clip launches. |
| Q11 | Where do auto-pilot decisions run? | Render / Control | **Render** (exact timing, robust under Control load); co-pilot (08) remains off-thread via API. |
| Q12 | Crossfader applies to opacity or intensity? | Opacity / Intensity | **Opacity** default (identical under Add, the deck default); Intensity offered for Normal-blend rigs that want fade-to-black per deck. |
| Q13 | Late-grace default | 0 (strict) / 1/16 beat / 1/8 beat | **1/16 beat** — forgiving for pads without visible lag; set 0 in "strict Ableton" preference. |
| Q14 | Cue lists: tracking default | Tracking / NonTracking | **Tracking** (console convention theatre operators expect); NonTracking per list. |
| Q15 | Modulation in normalized vs native units | normalized (Ableton/Bitwig) / native | **Normalized** (uniform depth semantics across units); UI shows the resulting native range. |
| Q16 | MIDI output thread | send from IO thread / dedicated MIDI-out thread | **IO thread** if `midir` sends are non-blocking on all OSes (VERIFY); otherwise a dedicated MIDI-out thread with an SPSC ring — decide during M2 bring-up. |
| Q17 | Track/group clip slots for groups | virtual only / allow group clips (affect all children) | **Virtual only** (Ableton-like). A group "clip" concept would duplicate scenes. |
| Q18 | Solo/cue persistence across restart | persist / reset | **Reset** cue always; solo reset in show mode, persisted in edit mode. |

---

Reconciled with ERRATA-review-1 (E-items: E1, E6, E8, E9, E10, E11, E15, E18, E19, E20, E22; spine-change verdicts SC-05-1…SC-05-10, SC-06-1, SC-08-1; unified M0 scope).
