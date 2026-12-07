# 06 — Arrangement, Timeline & Persistence

> **Status:** v0.2 draft, reconciled with `ERRATA-review-1.md` (normative; it overrides this file wherever they conflict). **Owner crates:** `lux-show` (the single transport, tempo map, arrangement, automation, recording, timecode), `lux-model` (project store and loader, canonical serialization, migrations, assets, autosave formats), `lux-seq` (new: FSEQ / xLights sequence I/O, offline render driver).
> Agrees with the spine `00-architecture.md` and builds on `01-engine-runtime-api.md` (single channel table §9, tick order §8.1, `SourceTag`/`ClientKind`), `02-node-graph.md` (`GraphOwner`, `NodeEvent`), `03-stage-mapping.md`, `04-output-protocols.md` (`TcGen` jobs) and `05-mixer-performance.md` (tempo-input semantics, session engine, `Quantize`, `Clip`, `RtEvent` shapes). The remaining open coordination points with other specs are marked **(… to confirm)**.
> The spine changes this spec proposed have been resolved by the errata; their status is recorded in **§28**.

## Table of contents

0. Summary of key decisions
1. Goals, non-goals, terminology
2. Crates, modules and thread placement
3. Time model: units, time bases, tempo map, meter map
4. Arrangement document model
5. Commands, inverses, dirt, coalescing
6. Compilation: `Arrangement → ArrangementProgram`
7. Transport
8. Arrangement playback on the Render thread
9. Session ↔ Arrangement interplay
10. Recording (session performance → arrangement)
11. Audio reference track
12. Timecode: chase, freewheel, jam-sync, generation
13. FSEQ v2 import / export
14. xLights `.xsq` import
15. Offline rendering (FSEQ, video, image sequences)
16. Project file format
17. Schema versioning and migrations
18. Load and save pipelines
19. Autosave, journal, crash recovery, undo persistence
20. Templates and library
21. Collaboration readiness
22. Real-time constraints summary
23. Live-show edge cases and failure modes
24. Diagnostics
25. Testing strategy
26. Milestone breakdown
27. Interfaces with other subsystems
28. Spine changes (resolved)
29. Open questions

---

## 0. Summary of key decisions

| # | Decision | Section |
|---|---|---|
| K1 | Timeline positions are **integers**: musical ticks at **960 PPQ** (`i64`) for beat-based lanes, **microseconds** (`i64`) for time-based lanes. Each track lane, marker and tempo-independent object declares its `TimeBase`. The RT thread works in `f64` song seconds and `f64` beats, derived exactly from a compiled tempo map. | §3 |
| K2 | The tempo map has piecewise **constant or linear-in-beats ramp** segments with closed-form `beats ↔ seconds` conversion. Meter changes fall only on bar boundaries. | §3.3 |
| K3 | A timeline clip **references** a `Clip` entity (05) by `ClipId` and adds placement (start, length, offset, loop, warp, fades). Session slots and timeline clips can share one content clip. `MakeUnique` duplicates it. At most **two** timeline clips may overlap on one lane, and only inside a crossfade. | §4.3 |
| K4 | Automation lanes target any `ParamPath`. They store **native values** (not normalized), with per-segment curves `Hold`, `Linear`, `Power{k}`, `Bezier{x1,y1,x2,y2}` (CSS-style, monotone in time), `Smooth`. Event lanes target `Trigger` params. | §4.4 |
| K5 | Arrangement evaluation writes a per-slot **arrangement layer** (`arr_value`, `arr_active`). A performer touching an automated slot sets the slot's **override** bit. "Back to Arrangement" releases overrides and returns tracks to their timeline clips. This matches 01's base resolution `live ?? arrangement ?? doc`. | §8, §9 |
| K6 | **Single transport owner (SC-06-1, ERRATA E1):** 06 defines the one `TransportState`, `TransportSnapshot`, `TransportSource`, `TransportOp` and stop-semantics table. The struct absorbs 05's beat-anchor model (anchor beat, `time_sig`, nudge, `beat_at()`, tap, Link and MIDI-clock sub-states, flywheel). 05 owns only the input semantics (tap, nudge, Link, MIDI clock, AudioFollow, arbitration, flywheel), launch quantization and the session engine, and calls 06's accessors. | §7 |
| K7 | The Render thread processes a **song-time span** `(from, to]` every tick. Clip starts, event-lane triggers and marker actions inside the span are applied with **sub-frame offsets**, so clip phase is exact and results do not depend on the frame rate (property P-span). | §7.5, §8 |
| K8 | Recording captures clip launches (from `RtEvent`s) and **pre-modulation live values** (from a new `capture_ring`) into a Control-side take buffer. The buffer is checkpointed to disk every second and committed as **one undoable command** at stop, panic or disconnect. Work is never silently discarded. | §10 |
| K9 | When the reference audio plays, the **audio device clock is the transport master**: the song position is derived from the sample position mapped through a `ClockMap`. Latency compensation follows from presentation timestamps plus one user `av_offset`. | §11 |
| K10 | Timecode decoders (LTC, MTC, Art-Net, FPP multisync) run off the RT path. Each fits a `ClockMap` (PLL) and publishes a `TcSnapshot` on its own channel (`tc_io` from IO, `tc_ltc` from Audio analysis; ERRATA E20). Render only evaluates an affine map and picks the active source. The chase state machine handles acquire → lock → freewheel → lost, with jam-sync and relocate thresholds. Network timecode **generation** (Art-Net Timecode, FPP multisync master) runs as Output `TcGen` jobs (ERRATA E12). | §12 |
| K11 | FSEQ v2 is read and written natively (none / zstd / zlib, multi-block, sparse ranges, variable headers). Imported sequences play through a `lux.media.seq@1` node in pixel space. An exact channel passthrough mode is an M6 option (requires 04). | §13 |
| K12 | `.xsq` import, M4: **bake** (with the matching `.fseq`, or by asking xLights to render it) plus timing tracks → markers/event lanes, the media reference → the audio track, and the model map. Partial effect translation of a whitelisted effect set is M6. | §14 |
| K13 | The project format is a directory of **canonical JSON**, one file per large entity (graph, clip, track lane). It uses ULID references, content-addressed assets under `assets/blobs/sha256/`, and atomic per-file writes with a torn-save marker. Volatile data (timestamps, rev, view state) is kept out of versioned files. | §16 |
| K14 | Migrations are pure `serde_json::Value` functions per file kind (`vN → vN+1`), plus ordered **project-level** migrations for cross-file moves. Before migrating, the engine writes a pre-migration backup zip of the JSON tree. A newer major version is refused. A newer minor version loads and preserves unknown fields. | §17 |
| K15 | Autosave uses snapshot directories plus a CRC-protected NDJSON journal (01 §16.6 interplay). Undo history persists optionally, keyed to a content hash of the saved project. | §19 |

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

* An Ableton-grade Arrangement view for lighting: per-track timelines, automation of any parameter, clip envelopes, markers, a tempo map and time signatures, loop and punch, and recording from Session.
* Show playback that is frame-rate independent and sample-accurate-ish: event timing is exact to the nanosecond in song time, quantized only by the render tick at presentation.
* Industry timecode chase (LTC, MTC, Art-Net Timecode, FPP multisync) and generation, robust to dropouts, jumps and drift.
* Interop with the xLights and FPP ecosystem: FSEQ v2 read/write, `.xsq` import, FPP multisync master/remote, and offline render to FSEQ.
* A project file that is diffable, git-friendly, deterministic, migratable, crash-safe and secure against hostile input.

### 1.2 Non-goals (for this spec)

* Mixer semantics, the session engine, Link and modulation (05). Graph evaluation (02). Packet bytes (04). UI behaviour (07). AI auto-arrangement logic (08). 08 produces arrangements through our commands.
* Audio editing (cuts, warping audio). The audio reference track is play-only with offset and gain. Multiple audio tracks are M6.
* Real-time multi-user merge (CRDT). We are merge-*ready* (§21), not live-collaborative.

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Song time** | Position on the arrangement axis, as `SongTime { secs: f64, beats: f64 }`. Zero = arrangement origin. |
| **Tick** | 1/960 of a quarter-note beat (`PPQ = 960`). |
| **TimeBase** | Whether an object is anchored in `Beats` (moves with tempo edits) or `Time` (fixed in seconds). |
| **Track lane** | The arrangement part of a track: timeline clips plus the track's automation lanes. |
| **Timeline clip** (`TlClip`) | A placement of a `Clip` on a track lane. |
| **Content time** | Time inside a clip's content: what the clip's graph sees as `clip_t` / `clip_beat` (02 `TimeInfo`). |
| **Automation lane** | A breakpoint function `song time → value` for one `ParamPath`. |
| **Clip envelope** | A breakpoint function `content time → value` stored on a `Clip`, active while the clip plays. |
| **Override** | A slot that has arrangement automation but is currently driven by a live value. Also a track that plays a Session clip instead of its timeline. |
| **Chase** | The transport following an external time source. |
| **Freewheel** | Continuing at the last known rate after an external source drops out. |
| **Jam-sync** | Locking an internal generator to an external source, then running freely from it. |
| **Take** | The data captured during one record pass. |
| **Kind** | A persisted file type, e.g. `luxgraph/track-lane`. |

---

## 2. Crates, modules and thread placement

```
lux-core::time           Beats, MonoNs (01) + Tick, Micros, TimeBase, SongTime, TimecodePos, TcRate (06 adds)
lux-show::tempo          TempoMap, MeterMap, TempoMapRt (compiled), conversions
lux-show::transport      the single TransportState (+ 05 sub-states TapState/LinkRt/MidiClockRt/SourceState), TransportSource,
                         TransportOp (full enum), stop policy, advance(), TransportSnapshot, TransportClock
lux-show::arrangement    Arrangement document types, ArrangementCommand handler, compiler → ArrangementProgram, ArrangementRt
lux-show::automation     AutomationLane, Breakpoint, Curve, evaluators (shared with clip envelopes)
lux-show::record         Recorder (Control side), TakeBuffer, thinning, CommitTake builder
lux-show::timecode       decoders (ltc, mtc, artnet_tc, fpp), Pll, ChaseMachine, generators
lux-show::audio_ref      AudioRefPlayer (feeder worker + cpal output callback), waveform peaks
lux-model::project       ProjectStore, layout, load/save, zip container, autosave/journal formats
lux-model::canon         canonical JSON writer, CanonFloat, digest
lux-model::migrate       SchemaTag, FileMigration registry, ProjectMigration registry
lux-model::asset         AssetStore, AssetRef, Sha256, external assets, GC
lux-seq                  fseq (read/write), xsq (parse), xlights bridge (model map), offline render driver, video encode (ffmpeg, feature-gated)
```

Dependency direction follows the spine: `lux-core ← lux-model ← … ← lux-show ← lux-seq ← lux-engine`. `lux-seq` depends on `lux-render`/`lux-color` (offline render) and `lux-stage` (model maps). It is not real-time.

| Work | Thread | May block / allocate |
|---|---|---|
| Command apply (arrangement edits, takes) | Control | yes / yes |
| `ArrangementProgram` compile | Compiler (01 SC-2) | yes / yes |
| Transport advance, span processing, automation eval, track resolution | **Render** | **no / no** |
| Capture of live values for recording | **Render** (push to `capture_ring`) | no / no |
| Take buffering, thinning, checkpoints | Control (buffer), Worker (checkpoint I/O) | yes |
| LTC decode | **Audio** analysis thread (consumes the capture samples ring C12; publishes `tc_ltc`, C29) | no / no (preallocated) |
| MTC / Art-Net TC / FPP decode, TC PLL | IO (receives only; publishes `tc_io`, C19) | non-RT, but allocation-free per packet |
| MTC generation (MIDI out) | IO (scheduled from `TransportClock`) | non-RT |
| Art-Net TC / FPP multisync generation | **Output**, as `TcGen` periodic jobs in 04's `TimerQueue` (04 §8.9, §10), reading `transport_clock` (C22); encoders in `lux-output::tc` (ERRATA E12, 01 T2) | no / no |
| LTC generation, audio-reference playback | **Audio output callback** (cpal) | **no / no** |
| Audio decode-ahead, waveform peaks | Worker | yes |
| FSEQ block decompression for playback | Worker (prefetch) → RT reads a ring | Worker yes; RT no |
| Project load/save, autosave serialization, journal writes | Worker / Graveyard-IO worker | yes |
| Offline render | dedicated Worker with its own `RtState` | yes (not RT) |

---

## 3. Time model

### 3.1 Units

```rust
// lux-core::time (06 additions; MonoNs, Beats, FrameIndex from 01 §4.1)
pub const PPQ: i64 = 960;

#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)] pub struct Tick(pub i64);           // musical position, 1/960 beat
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)] pub struct Micros(pub i64);         // absolute song time, µs

#[derive(Copy, Clone, Eq, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
pub enum TimeBase { Beats, Time }

/// A position in a lane: interpretation given by the owner's TimeBase.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)] pub struct TlPos(pub i64);
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)] pub struct TlDur(pub i64);          // ≥ 0

/// RT-side song position (exact derivation from TlPos via TempoMapRt).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct SongTime { pub secs: f64, pub beats: f64 }
```

**Why integers in the document:** sorting, equality, overlap tests and serialization are exact and deterministic (K1). Merges and repeated edits never accumulate float drift. 960 PPQ gives 0.52 ms at 120 BPM. That is finer than any render tick (≤ 240 Hz = 4.17 ms) and finer than FSEQ steps (≥ 10 ms in practice). µs for time-based lanes covers ±292,000 years.

**Why `f64` on the RT side:** at 24 h, an `f64` second has a ulp of about 15 ps, and beats are similar. 02's rule T1/T2 (kernels get phases, not absolute times) applies downstream.

### 3.2 Time bases

| Object | Default TimeBase | Notes |
|---|---|---|
| Track lane (its clips and its automation) | `Beats` | per track; switching converts all positions through the current tempo map (one command, exact to the nearest tick or µs) |
| Marker | `Beats` | per marker (a "hit point" marker on a sound effect is usually `Time`) |
| Audio reference | `Time` | always `Time` |
| Tempo map points | `Beats` (ticks) | by definition |
| Loop / punch region | `Beats` | follows global setting `arrangement.region_time_base` |
| Global lanes (master, buses, macros, outputs) | `Beats` | per lane group (§4.4) |

**Projects with no tempo** (timecode or audio-driven shows with no musical grid): set `ProjectSettings.timeline_mode = Absolute`. All new lanes default to `Time`, the ruler shows `HH:MM:SS.frames`, and the tempo map stays a single 120 BPM segment that drives only musical modulators.

### 3.3 Tempo map

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, DocNode)]
pub struct TempoMap {
    pub points: Vec<TempoPoint>,     // sorted by tick, strictly increasing; points[0].tick == 0
    pub meters: Vec<MeterPoint>,     // sorted by bar, strictly increasing; meters[0].bar == 0
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct TempoPoint {
    pub tick: Tick,
    pub bpm: f64,                    // quarter-note BPM, clamped [10, 999]
    pub ramp: TempoRamp,             // shape from this point to the next
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum TempoRamp { Step, LinearBeats }   // LinearBeats: bpm varies linearly with beats to the next point

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct MeterPoint { pub bar: i32, pub num: u8 /*1..=32*/, pub den: u8 /*1,2,4,8,16*/ }
// num/den ranges equal 05's `TimeSig` (05 §3.4), so the meter at the playhead converts 1:1 into
// `TransportState.time_sig` (§7.2), which 05 uses for launch quantization and the Link quantum.
```

**Invariants T-1…T-5**

| ID | Invariant |
|---|---|
| T-1 | `points` is non-empty, `points[0].tick == 0`, ticks are strictly increasing |
| T-2 | `10 ≤ bpm ≤ 999` |
| T-3 | the last point's ramp is treated as `Step` (no ramp to infinity) |
| T-4 | `meters` is non-empty, `meters[0].bar == 0`, bars strictly increasing; meter changes happen on bar boundaries only (by construction: a meter point is addressed by bar index) |
| T-5 | the denominator affects only bar/beat display and the bar grid; tempo is always quarter-note BPM (Ableton convention) |

**Compiled form** (`TempoMapRt`, built by the Compiler, preallocated, `Copy` elements):

```rust
pub struct TempoSegRt {
    pub beat0: f64, pub sec0: f64,   // segment start
    pub bpm0: f64,  pub bpm1: f64,   // bpm1 == bpm0 for Step
    pub beat_len: f64,               // f64::INFINITY for the last segment
}
pub struct TempoMapRt { pub segs: Box<[TempoSegRt]>, pub bars: Box<[BarSegRt]> }
pub struct BarSegRt { pub bar0: i32, pub beat0: f64, pub beats_per_bar: f64 /* num * 4/den */ }
```

**Conversions** (per segment; `Δβ = β − beat0`, `Δt = t − sec0`, `k = (bpm1 − bpm0) / beat_len`):

```text
beats → secs:
  if |k| < 1e-12:  t = sec0 + 60·Δβ / bpm0
  else:            t = sec0 + (60 / k) · ln( (bpm0 + k·Δβ) / bpm0 )

secs → beats:
  if |k| < 1e-12:  β = beat0 + bpm0·Δt / 60
  else:            β = beat0 + (bpm0 / k) · ( exp(k·Δt / 60) − 1 )

tempo at β: bpm0 + k·Δβ
segment lookup: binary search on beat0 / sec0; RT keeps a cursor (last segment index) → O(1) amortized for forward playback.
```

Precision: the ramp formulas use `ln_1p`/`exp_m1` (`(60/k)·ln_1p(k·Δβ/bpm0)`, `(bpm0/k)·exp_m1(k·Δt/60)`) to stay accurate for small `k`. Round-trip error across a 4-hour map with 500 ramps is below 1 µs (property test P-T1).

**Bars:** `bar_beat_tick(β)` uses `BarSegRt`. Bar numbers are 0-based internally and displayed 1-based ("1.1.1").

**Tempo edits** are commands (§5). Beat-based objects keep their ticks, so they move in seconds. Time-based objects keep their µs, so they move in beats. Ableton calls this "tempo changes move clips". For a time-based lane it is "audio stays".

### 3.4 `TlPos` resolution

```rust
impl TempoMapRt {
    pub fn song_time(&self, pos: TlPos, base: TimeBase) -> SongTime {
        match base {
            TimeBase::Beats => { let b = pos.0 as f64 / PPQ as f64; SongTime { beats: b, secs: self.secs_at(b) } }
            TimeBase::Time  => { let s = pos.0 as f64 * 1e-6;       SongTime { secs: s, beats: self.beats_at(s) } }
        }
    }
}
```

The Compiler resolves **every** document position into both `secs` and `beats` once, at compile time. Render compares in seconds, which is the canonical RT axis. Beat values are used only for musical content time (warp `Beats`) and display.

---

## 4. Arrangement document model

### 4.1 Top level

```rust
// lux-show::arrangement::model    (Document field `arrangement`, 01 §5.1)
#[derive(Clone, DocNode, Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct Arrangement {
    pub tempo: TempoMap,
    pub markers: IdMap<MarkerId, Marker>,
    pub lanes: IdMap<TrackId, TrackLane>,              // one per track that has arrangement content (absent = empty)
    pub global_lanes: IdMap<LaneGroupId, LaneGroup>,   // automation for non-track targets (master, buses, macros, outputs, transport)
    pub audio: Option<AudioReference>,                 // M4; Vec in M6
    pub loop_region: Option<Region>,
    pub punch: Option<Region>,
    pub loop_enabled: bool,
    pub punch_enabled: bool,
    pub end: EndSpec,                                  // where the show ends and what happens then
    pub timecode: TimecodeSettings,                    // chase / generate config (§12)
    pub record: RecordSettings,                        // modes, thinning tolerance, pre-roll (§10)
    #[serde(flatten)] pub extra: serde_json::Map<String, serde_json::Value>,   // forward compatibility
}

pub type MarkerId = Id<Marker>; pub type TlClipId = Id<TlClip>; pub type LaneId = Id<AutomationLane>;
pub type LaneGroupId = Id<LaneGroup>; pub type EnvelopeId = Id<ClipEnvelope>;

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct Region { pub start: TlPos, pub end: TlPos, pub base: TimeBase }   // start < end

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct EndSpec {
    pub at: Option<(TlPos, TimeBase)>,      // None = end of last content (computed)
    pub action: EndAction,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum EndAction {
    Stop,                                   // transport stops; tracks keep last state per StopBehaviour
    StopAndBlack { fade_ms: u32 },
    LoopToStart,                            // installs: seamless loop to 0 (or to marker)
    JumpToMarker(MarkerId),
    Hold,                                   // keep running past end (content-free); default for chase
}
```

### 4.2 Markers

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct Marker {
    pub id: MarkerId,
    pub name: String,                       // ≤ 128 chars
    pub pos: TlPos, pub base: TimeBase,
    pub color: Option<[u8; 3]>,
    pub kind: MarkerKind,
    pub actions: SmallVec<[MarkerAction; 1]>,   // executed when the playhead crosses pos (forward only)
    pub tc_cue: Option<TimecodePos>,        // optional: incoming TC at this value relocates here (§12.8)
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum MarkerKind { Locator, Section /* verse/chorus, from 08 analysis */, Cue, Hit }

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum MarkerAction {
    Stop,
    JumpTo(MarkerId),
    LoopBackTo { marker: MarkerId, count: Option<u16> /* None = forever */ },
    LaunchScene(SceneId),                   // 05 scene, fires through the session engine
    Trigger(ParamPath),                     // any Trigger param
    SetBpm(f64),                            // only meaningful when the tempo source is not the arrangement map
    Blackout(bool),
}
```

Markers are also navigation targets (`Locate(Marker)`), sections for 08, and xLights timing-track labels (§14).

### 4.3 Track lanes and timeline clips

```rust
#[derive(Clone, DocNode, Serialize, Deserialize, JsonSchema)]
pub struct TrackLane {
    pub track: TrackId,
    pub base: TimeBase,
    pub clips: IdMap<TlClipId, TlClip>,            // ordering by start enforced by invariant, map for stable ids
    pub automation: IdMap<LaneId, AutomationLane>, // lanes whose target lives under /tracks/{track}/…
    pub lane_order: Vec<LaneId>,                   // display order of automation lanes
    #[serde(flatten)] pub extra: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, DocNode, Serialize, Deserialize, JsonSchema)]
pub struct TlClip {
    pub id: TlClipId,
    pub clip: ClipId,                    // content (05 Clip). Shared with session slots unless made unique.
    pub start: TlPos,
    pub length: TlDur,                   // > 0
    pub offset: ContentPos,              // content position at `start` (trim-left)
    pub looping: Option<ContentLoop>,    // None = play once; content past its end → per Clip "end behaviour" (05) or hold
    pub warp: Warp,
    pub fade_in: Option<Fade>,
    pub fade_out: Option<Fade>,
    pub muted: bool,
    pub name: Option<String>,            // override of Clip name for display
    pub color: Option<[u8; 3]>,
    pub gain: f32,                       // opacity multiplier 0..1 applied by the track player (default 1)
}

/// Position in clip content: beats or seconds, by the clip's warp mode.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum ContentPos { Beats(Tick), Secs(Micros), Frame(u32) /* baked/media sources */ }

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct ContentLoop { pub start: ContentPos, pub end: ContentPos }   // same variant as offset

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum Warp {
    /// Content time in beats follows song beats 1:1 (generators "ride" tempo changes). Default for graph clips.
    Beats { rate: f32 /* 1.0 */ },
    /// Content time in seconds follows song seconds (ignores tempo). Default for baked/media clips.
    Free { rate: f32 },
    /// Piecewise-linear map song→content, by markers (tempo-stretching baked content to a new tempo map).
    Markers(Vec<WarpMarker>),            // ≥ 2, strictly increasing in both axes
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct WarpMarker { pub song: TlPos /* lane base */, pub content: ContentPos }

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct Fade { pub len: TlDur, pub curve: FadeCurve }
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum FadeCurve { Linear, EqualPower, SCurve, Exp { k: f32 } }
```

**Content time computed for the graph** (fills 02 `TimeInfo.clip_t / clip_beat / clip_progress`):

```text
given song time s (secs & beats), clip placed at S (secs_s, beats_s):
  Warp::Beats{r}:   cb = offset_beats + r·(s.beats − S.beats);  ct = cb · 60 / clip_ref_bpm   (clip_ref_bpm = Clip.ref_bpm (05) or current tempo)
  Warp::Free{r}:    ct = offset_secs + r·(s.secs − S.secs);     cb = ct · bpm / 60    (bpm = TransportState.bpm at s)
  Warp::Markers:    piecewise-linear interpolation in the lane's base, then the same derivations
  looping:          if c ≥ loop.end: c = loop.start + (c − loop.start) mod (loop.end − loop.start)
  progress:         (s − S) / length    (timeline progress, not content progress)
```

Note: `clip_t` with `Warp::Beats` is defined via `clip_ref_bpm` so that a generator whose "speed" is in Hz plays at its authored speed when the song tempo equals the reference. Generators in 02 `TimeMode::Beat` use `clip_beat` directly.

**Invariants A-1…A-8 (TrackLane)**

| ID | Invariant | Enforcement |
|---|---|---|
| A-1 | `length > 0`; `start ≥ 0` | L2 validation |
| A-2 | At most **two** clips overlap at any song time, and an overlap `[b.start, a.end)` must be covered by `a.fade_out` and `b.fade_in` of at least the overlap length (crossfade). | `PlaceClip`/`Move`/`Resize` handlers trim or split existing clips (Overwrite mode) or reject (`Strict` mode) |
| A-3 | `clip` references an existing `Clip` (01 D1) | D1 check; deleting a Clip cascades to its timeline clips, and the inverse restores them |
| A-4 | `offset`, `looping`, warp markers use content-position variants consistent with the warp mode (`Beats` → `ContentPos::Beats`, `Free` → `Secs` or `Frame`) | L2 |
| A-5 | `looping.start < looping.end` | L2 |
| A-6 | Warp markers are strictly increasing in both coordinates; there are at least 2 | L2 |
| A-7 | `fade_in.len + fade_out.len ≤ length` | L3 clamp |
| A-8 | The lane's `track` exists and equals its map key | D1 |

### 4.4 Automation lanes

```rust
#[derive(Clone, DocNode, Serialize, Deserialize, JsonSchema)]
pub struct AutomationLane {
    pub id: LaneId,
    pub target: ParamPath,               // spine §7 path; resolved to SlotId at compile
    pub kind: LaneKind,
    pub enabled: bool,                   // disabled lanes do not write (user "automation off")
    pub points: PointStore,
    pub base: Option<TimeBase>,          // None = owner lane's base
    pub color: Option<[u8; 3]>,
    pub height: Option<u16>,             // UI hint (opaque to engine; kept here for remote UI agreement)
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum LaneKind {
    Scalar,                              // F32/I32 params (I32 rounded at eval; forces Hold)
    Vector { dims: u8 },                 // Vec2/3/4 (per-component interpolation)
    Color { space: ColorInterp },        // interpolate in OkLab (default) | LinearRgb | Hsv
    Discrete,                            // Bool/Enum: always Hold
    Events,                              // Trigger params: point times fire triggers; values ignored
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub enum PointStore {
    Inline(Vec<Breakpoint>),             // ≤ 2048 points (diff-friendly)
    Asset { asset: AssetId, count: u32 },// `.lxauto` binary (§16.8), for dense recorded lanes
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct Breakpoint {
    pub t: TlPos,
    pub v: AutoValue,
    pub curve: Curve,                    // shape of the segment from this point to the next
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum AutoValue { S(f64), V2([f32; 2]), V3([f32; 3]), V4([f32; 4]) }  // Color = V4 (linear RGBA, as in Value::Color)

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "c")]
pub enum Curve {
    Hold,                                // step: value v until next point
    Linear,
    Power { k: f32 },                    // u' = u^(2^k), k ∈ [-8, 8]; k=0 ≡ Linear  (Ableton-like "curvature")
    Bezier { x1: f32, y1: f32, x2: f32, y2: f32 },   // CSS cubic-bezier in the unit segment box; x1,x2 ∈ [0,1]
    Smooth,                              // monotone cubic Hermite (Fritsch–Carlson) using neighbour slopes
}
```

**Values are native** (K4): an opacity lane stores `0.0..1.0` and a hue lane stores degrees. If a parameter's range is later narrowed, values are clamped at eval (L3, with diagnostic `W0611 automation out of range`). This keeps recorded intent across `ParamMeta` revisions.

**Invariants L-1…L-6**

| ID | Invariant |
|---|---|
| L-1 | `points` sorted by `t`. **Equal `t` allowed for at most two consecutive points** (a vertical jump: the first value applies from the left, the second from the right). |
| L-2 | `AutoValue` variant matches `LaneKind` (Scalar → `S`, Vector{n} → `Vn`, Color → `V4`). |
| L-3 | `Discrete`/`Events` lanes use `Curve::Hold` only (normalized on write). |
| L-4 | Bezier `x1, x2 ∈ [0, 1]` (guarantees the segment is a function of time). `y1, y2 ∈ [-1, 2]` (overshoot allowed and clamped to the param range at eval). |
| L-5 | At most one **enabled** lane per `target` across the whole arrangement (two lanes for one param would be ambiguous). A second lane may exist but must be disabled (`E0605` otherwise). |
| L-6 | `target` must resolve to a `ParamMeta` with `modulatable || live`. Unresolvable targets are allowed in the Document (a deleted node). They become **orphan lanes**: inactive, diagnostic `W0601`, retargetable by command. |

**Lane placement:** a lane whose target is under `/tracks/{T}/…` (mixer, inserts, clip graphs of clips owned by T) lives in `lanes[T].automation`. Other targets (`/master/…`, `/buses/{B}/…`, `/macros/{M}`, `/outputs/…`, `/stage/…`, `/transport/…`) live in `global_lanes` grouped by `LaneGroup { id, name, owner: LaneOwner, base, automation, lane_order }` with `LaneOwner = Master | Bus(BusId) | Macros | Outputs | Stage | Transport | Custom`. One group exists per owner. Moving a lane between groups is not needed because the target determines the group. `RetargetLane` across owners moves it (one command).

**`/transport/bpm` automation is forbidden.** The tempo map is the only tempo automation (E0606). It avoids two sources of truth.

### 4.5 Clip envelopes

Clip envelopes are breakpoint functions in **content time**, stored on the `Clip` entity (05). That way session and arrangement playback both use them.

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct ClipEnvelope {
    pub id: EnvelopeId,
    pub target: ClipParamRef,            // relative to the clip: "graph/nodes/{id}/params/{p}" or "mixer/opacity" (track mixer while this clip plays)
    pub mode: EnvMode,
    pub kind: LaneKind,
    pub points: PointStore,              // t in content position units: Tick (Beats warp) or Micros (Free)
    pub loop_mode: EnvLoop,
    pub enabled: bool,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum EnvMode {
    Absolute,                            // replaces the doc value of the target while the clip plays (clip-internal params only)
    Modulate { op: ModOp },              // ModOp::{Mul, Add}: contributes to 05's modulation stack as a modulator source
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub enum EnvLoop { FollowClip /* uses clip loop */, Own { length: TlDur }, Once }
pub struct ClipParamRef(pub DocPath);   // relative path, validated against the clip's graph at compile
```

**Precedence per slot** (consistent with 01 §5.3; full stack is 05's):

```text
base(slot) = if live_active                  → live_value               (override if arr_active)
             else if arr_active              → arr_value                (arrangement automation lane)
             else if env_abs_active          → env_value                (Absolute clip envelope of the playing clip)
             else                            → doc_value
smoothed   = dezip(base)
resolved   = clamp(smoothed + mod_offset)    // ERRATA E6: 05 writes offsets through 02's ModSink/ModBlock;
                                             // Modulate-mode clip envelopes are modulator sources there
```

All addressing is by 01 `SlotId` (ERRATA E6): the arrangement layer (`arr_value`, `arr_active`, `arr_overridden`, `env_value`, `env_abs_active`) consists of `SlotState` fields in `RtState.slots`, and 06 writes nothing else. There is no separate live-parameter table.

If both an arrangement lane and an Absolute envelope target the same slot, the lane wins and the compiler emits `W0612 envelope shadowed by automation`.

### 4.6 Audio reference

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct AudioReference {
    pub asset: AssetId,                  // wav/flac/aiff/ogg/mp3 (decoded via symphonia)
    pub start: Micros,                   // song time where sample 0 plays (may be negative = pre-roll trimmed)
    pub gain_db: f32,                    // −inf..+12
    pub muted: bool,
    pub output: AudioOutputSel,          // device id/name + channel pair; None = system default
    pub clock_master: bool,              // K9; default true
    pub analysis: Option<AssetId>,       // cached offline analysis (beats, sections, features) — 08/05 format
}
```

### 4.7 Settings

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct RecordSettings {
    pub clip_mode: ClipRecMode,          // Replace (default) | Overdub
    pub auto_mode: AutoRecMode,          // Touch (default) | Latch | Write — for gesture sources (01 `SourceTag::Ui`)
    pub midi_auto_mode: AutoRecMode,     // for sources without touch info (`SourceTag::Midi | Osc | Hid | Key`): Latch
    pub thin_tolerance: f32,             // fraction of param range, default 0.002
    pub min_point_spacing_ms: f32,       // default = 1 render period
    pub preroll_bars: u8,                // default 1
    pub count_in_bars: u8,               // default 0
    pub record_crossfader: bool,         // default true
    pub record_scene_markers: bool,      // scene launches → Section markers, default false
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct TimecodeSettings {
    pub chase: Option<ChaseConfig>,      // §12.6
    pub generate: SmallVec<[TcGenerator; 2]>,  // §12.9
    pub offset: TimecodePos,             // TC value at song time 0 (e.g. 01:00:00:00)
    pub rate: TcRate,                    // project TC rate
}
```

---

## 5. Commands, inverses, dirt, coalescing

### 5.1 `ArrangementCommand`

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
#[serde(tag = "op", content = "args")]
pub enum ArrangementCommand {
    // tempo / meter
    SetTempoPoints { range: Option<(Tick, Tick)>, points: Vec<TempoPoint> },  // replace points in range (None = all)
    SetMeters { meters: Vec<MeterPoint> },
    // markers
    AddMarker { marker: Marker },                     // id may be client-supplied (01 rule 3)
    RemoveMarker { id: MarkerId },
    // lanes & clips
    EnsureTrackLane { track: TrackId, base: TimeBase },
    SetLaneTimeBase { track: TrackId, base: TimeBase },          // converts positions (exact rounding rule §5.3)
    PlaceClip { track: TrackId, clip: TlClip, mode: PlaceMode },
    MoveClips { ids: Vec<TlClipId>, delta: TlDur /* signed via i64 */, to_track: Option<TrackId>, mode: PlaceMode },
    ResizeClip { id: TlClipId, edge: Edge, to: TlPos, mode: PlaceMode },  // Edge::Start trims offset accordingly
    SplitClip { id: TlClipId, at: TlPos, new_id: Option<TlClipId> },
    RemoveClips { ids: Vec<TlClipId> },
    DuplicateClips { ids: Vec<TlClipId>, delta: TlDur, new_ids: Vec<TlClipId> },
    MakeUnique { id: TlClipId, new_clip: Option<ClipId> },       // deep-copies the Clip (and its graph) via 05/02 commands
    // automation
    AddLane { owner: LaneOwnerRef, lane: AutomationLane },
    RemoveLane { id: LaneId },
    RetargetLane { id: LaneId, target: ParamPath },
    SetPoints { lane: LaneId, range: (TlPos, TlPos), points: Vec<Breakpoint> }, // universal: draw, erase, paste, record
    SetEnvelopePoints { clip: ClipId, env: EnvelopeId, range: (TlPos, TlPos), points: Vec<Breakpoint> },
    AddEnvelope { clip: ClipId, env: ClipEnvelope },
    RemoveEnvelope { clip: ClipId, env: EnvelopeId },
    // time-range edits (ripple across all lanes, markers, tempo, regions)
    InsertTime { at: TlPos, base: TimeBase, len: TlDur, scope: RippleScope },
    DeleteTime { range: (TlPos, TlPos), base: TimeBase, scope: RippleScope },
    // regions, audio, timecode, recording
    SetRegion { which: RegionKind /* Loop | Punch */, region: Option<Region> },
    SetAudioReference { audio: Option<AudioReference> },
    SetEnd { end: EndSpec },
    CommitTake { take: TakeCommit },                 // §10.6 — one command for a whole record pass
}

pub enum PlaceMode { Overwrite /* trim/split what is underneath (Ableton) */, Strict /* reject on conflict */, Crossfade { len: TlDur } }
pub enum Edge { Start, End }
pub enum RippleScope { All, Tracks(Vec<TrackId>) }
pub enum LaneOwnerRef { Track(TrackId), Group(LaneOwner) }
```

Generic edits (rename a marker, toggle `muted`, change `gain`, set `loop_enabled`) use 01's `Set(SetProperty)` on `DocPath`s like `/arrangement/lanes/{T}/clips/{C}/muted`.

`ProjectCommand` (06): `SetMeta { name?, author?, description? }`, `SetSettings { patch: ProjectSettingsPatch }`.
`AssetCommand` (06): `Register { asset: AssetRef }`, `Remove { id }` (fails if referenced), `Relink { id, sha256, storage }`, `SetStorage { id, storage: Embedded | External }`.

### 5.2 Handler rules

* **Inverse capture.** Every command captures exactly what it overwrites. `SetPoints` captures the old points in `range` (inverse = `SetPoints` with the old points). `PlaceClip{Overwrite}` captures each trimmed or removed clip whole (inverse = `RemoveClips[new]` + re-place the originals with identical IDs). `DeleteTime` captures everything it shifts or removes (inverse = `InsertTime` + restore). This is O(affected), and imbl makes the snapshot restore O(1) on failure.
* **Atomic per command** (01 §6.2): on error the Document is untouched.
* **Client-supplied IDs** for `PlaceClip`, `SplitClip.new_id`, `DuplicateClips.new_ids`, `AddLane`, `AddMarker` allow single-batch create-and-edit (01 rule 3).
* **Clip deletion cascade:** 05's `RemoveClip` handler (05 `SessionCommand`) must call `arrangement::cascade_remove_clip(doc, clip_id) -> Vec<Command>` (inverses) so timeline clips referencing it are removed in the same undo entry **(05 to confirm)**. A `Clip` that is in no session slot and has no timeline clip is *not* garbage-collected automatically. It stays in the clip pool and can be listed with `clips.unreferenced`.

### 5.3 Rounding rule for time-base conversion

`SetLaneTimeBase`, tempo edits that convert positions, and `Warp::Markers` creation all round to the nearest integer unit, ties to even. The command records the original values in its inverse, so undo is exact even though conversion is lossy by ≤ ½ tick or ½ µs.

### 5.4 Dirt and coalescing

| Command | DirtyClass | Notes |
|---|---|---|
| Tempo / meter edits | `ARRANGEMENT` (tempo) | full `TempoMapRt` + re-resolution of all positions (cheap) |
| Clip placement edits | `ARRANGEMENT` (+ `lanes: {T}`) | per-lane incremental compile |
| `SetPoints`, envelope points | `ARRANGEMENT` (+ `auto_lanes: {L}`) | per-lane, no ParamTable change |
| `AddLane` / `RemoveLane` / `RetargetLane` | `ARRANGEMENT` | slot mask changes; ParamTable unchanged (lanes do not create params) |
| `SetAudioReference` | `ARRANGEMENT`, `ASSETS` | decoder job (Worker) |
| `CommitTake` | `ARRANGEMENT` | |
| Marker `Set` (name/colour) | `VALUE_ONLY`-like: no compile unless pos/actions changed | patches only |

We extend 01's `DirtySet` with `arrangement: ArrDirtyDetail { tempo: bool, lanes: SmallSet<TrackId>, groups: SmallSet<LaneGroupId>, auto_lanes: SmallSet<LaneId>, markers: bool }` (SC-06-4).

**Coalescing keys** (01 §6.6): `AutomationDraw { lane }` (pencil drawing across many `SetPoints` envelopes → one entry), `MoveTimelineClips { ids-hash }` (dragging), `MoveMarker { id }`, `TempoDrag { point }`. During a drag gesture (01 `GroupRef::Gesture`) the Compiler debounce `gesture_compile_interval` (33 ms) applies, so the playhead reflects edits about 30 times per second while playing.

---

## 6. Compilation: `Arrangement → ArrangementProgram`

### 6.1 Products

```rust
// lux-show::arrangement::compiled   — fully preallocated, immutable, shared via Arc (01 S1)
pub struct ArrangementProgram {
    pub tempo: Arc<TempoMapRt>,
    pub tracks: Arc<[TrackLaneRt]>,            // indexed by track_idx (05's MixerProgram track order)
    pub lanes: Arc<[AutoLaneRt]>,              // all enabled, resolved lanes (track + global)
    pub points: Arc<[PointRt]>,                // arena; lanes reference slices
    pub markers: Arc<[MarkerRt]>,              // sorted by secs
    pub regions: RegionsRt,                    // loop / punch in secs
    pub end: EndRt,
    pub audio: Option<AudioRefRt>,
    pub lane_ids: Arc<[LaneId]>,               // idx → id (for cursor carry-over and capture mapping)
    pub track_ids: Arc<[TrackId]>,
    pub diagnostics: Arc<[Diagnostic]>,
    pub version: u64,                          // bumps per compile; carry-over keyed by ids, not version
}

pub struct TrackLaneRt {
    pub spans: Box<[ClipSpanRt]>,              // sorted by start_secs; ≤ 2 overlap (A-2)
}
#[derive(Copy, Clone)]
pub struct ClipSpanRt {
    pub tl_clip_idx: u32,                      // index into a per-show TlClip table (ids for events)
    pub instance: u32,                         // ProgramInstance index for the clip's graph (02/01); owner GraphOwner::Clip{track, clip, voice} (§6.3)
    pub voice: u8,                             // 0 = shared instance; 1 = overlapping placement of the same clip (self-crossfade)
    pub start: SongTime, pub end: SongTime,
    pub fade_in_end: f64, pub fade_out_start: f64,   // secs
    pub fade_in_curve: FadeCurve, pub fade_out_curve: FadeCurve,
    pub content: ContentMapRt,                 // warp + offset + loop, resolved
    pub gain: f32,
    pub muted: bool,
}
#[derive(Copy, Clone)]
pub enum ContentMapRt {
    Beats { off_beats: f64, rate: f64, ref_bpm: f64, loop_: Option<(f64, f64)> },
    Free  { off_secs: f64, rate: f64, loop_: Option<(f64, f64)> },
    Markers { first: u32, count: u16, loop_: Option<(f64, f64)> },   // into a warp-marker arena
}

#[derive(Copy, Clone)]
pub struct AutoLaneRt {
    pub slot: SlotId,                          // resolved target (ParamTable)
    pub kind: LaneKindRt,                      // Scalar | Vec(n) | Color(space) | Discrete | Events
    pub first: u32, pub count: u32,            // slice of `points`
    pub clamp: (f32, f32),                     // from ParamMeta.range
    pub owner_track: u32,                      // u32::MAX for global lanes (used for per-track Back-to-Arrangement)
    pub int_round: bool,
}
#[derive(Copy, Clone)]
pub struct PointRt { pub t: f64 /* secs */, pub v: [f32; 4], pub curve: CurveRt }
#[derive(Copy, Clone)]
pub enum CurveRt { Hold, Linear, Power(f32), Bezier([f32; 4]), Smooth { tan: u32 } /* index into a tangent arena: [m0;4],[m1;4] per segment, one per component */ }
// Color lanes: the compiler stores point values converted to the lane's interpolation space (OkLab by default);
// eval interpolates there and converts back to linear RGBA.
```

### 6.2 Compile algorithm

```text
fn compile_arrangement(doc, dirt, prev: Option<&ArrangementProgram>, params: &ParamTable, mixer: &MixerProgram) -> ArrangementProgram:
    tempo = if dirt.tempo || prev.none { build_tempo_rt(doc.arrangement.tempo) } else { prev.tempo.clone() }
    // every position below is resolved to SongTime with `tempo`; if tempo changed, ALL lanes rebuild
    for (track_idx, track_id) in mixer.track_order:
        lane = doc.arrangement.lanes.get(track_id)
        reuse = !dirt.tempo && !dirt.lanes.contains(track_id) && prev has same track at same idx
        tracks[track_idx] = reuse ? prev.tracks[old_idx].clone_arc() : build_spans(lane, tempo, instances)
    for lane in all lanes (track + global) where enabled:
        slot = params.by_path(lane.target)  else → orphan (W0601), skip
        check L-5 uniqueness by slot → E0605 (keep the first by LaneId order; others inactive)
        points = load(lane.points)   // Inline or Asset (asset decoded on Worker; cached by sha256)
        append resolved PointRt (t → secs via tempo, value → [f32;4], curve tangents precomputed for Smooth)
    markers: resolve + sort by secs; regions/end resolved; end default = max(span.end, last point, last marker)
```

Cost target: 1,000 lanes × 1,000 points + 2,000 clips < **5 ms** on the desktop reference machine and < 40 ms on a Pi 5 (benchmark B-06-1). Per-lane reuse keeps typical edits (one lane) below 0.5 ms.

### 6.3 Graph instances for timeline clips

A content clip may appear in a session slot and in N timeline places. 02 §4.2 says instances never share runtime state. 02 owns the instance-identity enum (ERRATA E9): `GraphOwner::Clip { track, clip, voice: u8 }` (plus `Transition{track}`, `Insert`, `Modulator`, `Preview`), and the voice is part of the `GraphInstanceId` hash (= 01 `InstanceKey`).

**Decision:** within one track, all placements of the same `ClipId` **share one graph instance**, `voice: 0`, and the session slot shares it too. Rationale: one track renders at most one clip at a time, except during crossfades. Feedback or particle state carrying across adjacent repeats of the same clip is desirable (no reset at each repetition, like a looping session clip). The exception is two overlapping placements of the **same** clip on one track (a self-crossfade, A→A), which need two instances. The compiler gives the incoming placement `voice: 1`, so the two instances never collide on `StateKey`s. Voice 1 is the same overlap voice 05 uses for session retrigger/A→A crossfades (05 §10.5). When 05's session instance and a timeline placement of the same clip are both live on one track (SA-2 crossfade), the incoming one takes the voice not in use (0 ↔ 1). There is no `TimelineAlt` variant. `max_instances_per_track = 2` (voices 0/1) plus one transition instance (02).

When a span starts (not continuing), the track player sends 02 a `NodeEvent::ClipLaunch` (or `NodeEvent::ClipRetrigger`) so nodes with "reset on launch" semantics reset (ERRATA E10; `ClipEvent` names only 05's control payload). When a span starts because of a relocate or loop wrap, `TimeInfo.discontinuity = true`.

### 6.4 State carry-over across compiles

`ArrangementRt` (§8.1) holds per-lane and per-track cursors. On a `ShowSwap` that carries a new `ArrangementProgram`, Render rebuilds cursors with a binary search at the current song time (O(lanes · log points)). For 1,000 lanes that takes about 20 µs, inside the swap step. The currently playing span per track is matched by `tl_clip_idx → TlClipId` through a carry table in the swap (`arr_carry: Box<[(old_idx, new_idx)]>`, built by the Compiler). A clip that keeps playing across an edit does not retrigger.

---

## 7. Transport

### 7.1 Ownership (K6, SC-06-1, ERRATA E1)

There is **one** transport. This section defines the single `TransportState` (in `RtState`, single writer Render), the single `TransportSnapshot`, the single `TransportSource` enum (§7.2), the full `TransportOp` (§7.3; 01 §5.4 references it instead of keeping its own list) and the single stop-semantics table for session and arrangement tracks (§7.4). 05 §8 owns only the **input semantics** that feed this state: tap tempo, nudge, Ableton Link, MIDI clock, AudioFollow, source arbitration and the flywheel. 05 specifies the sub-state types `TapState`, `LinkRt`, `MidiClockRt` and `SourceState` that 06 embeds, and its code calls 06's accessors (`beat_at`, `set_bpm_at`, `bpm_eff`, `time_sig`, `is_playing`). Nobody else declares a transport struct. 05 consumes the snapshot for launch quantization (05 §9.3: `snapshot.beat_at()`, `snapshot.time_sig`).

### 7.2 Types

Two time axes live in one struct:

* **Song position** (06): `pos: SongTime`, the arrangement axis, advanced by `transport_advance` (§7.5) from the active source.
* **Beat timeline** (05 semantics): a piecewise-linear beat anchor, `beat_at(t) = anchor_beat + (t − anchor_mono)·bpm_eff/60e9` while playing. It drives launch quantization, `TimeInfo.beat`/`beat_phase` and the Link quantum.

When the transport follows the tempo map (`follow_tempo_map = true`, always the case while the arrangement plays, including Link `Follow` where beats come from Link, §7.7), the two axes coincide: Render re-anchors the beat timeline every tick at step 1b (`anchor_beat = pos.beats`, `anchor_mono = frame_time`, `bpm = tempo_rt.bpm_at(pos.beats)`). 05's linear `beat_at` is then exact on constant-tempo segments and first-order accurate inside a ramp over one frame (< 1e-4 beat for ramps ≤ 60 BPM per bar). Session-only use (arrangement empty or stopped, `follow_tempo_map = false`) runs the beat timeline from 05's tempo inputs, and `pos.beats` is display-only.

```rust
// lux-show::transport
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum TransportSource {          // the single source enum (ERRATA E1); exactly one is active
    Internal,                 // engine clock; tempo from the arrangement tempo map, or session tempo (manual/tap/scene) when not following it
    AudioFollow,              // 05: BPM + phase from the audio beat tracker (05 §14); semantics 05 §8.2
    AudioRef,                 // 06 K9: audio-reference playback clock (automatic while audio plays and clock_master)
    Link,                     // 05: beats from the Link session; arrangement follows beats (§7.7)
    MidiClock,                // 05 (M4+): 24 ppqn clock + SPP
    Timecode(TcSourceKind),   // 06: LTC | MTC | ArtNet | Fpp (§12)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    CountIn  { until_secs: f64 },       // metronome/visual count-in; arrangement not advancing yet
    Playing,
    Chasing  { phase: ChasePhase },     // §12.6: transport position owned by external TC
}

/// Lives inside RtState (01 §5.3). Single writer: Render. Copy, no heap.
#[derive(Copy, Clone)]
pub struct TransportState {
    // --- play state and source ---
    pub state: PlayState,
    pub source: TransportSource,
    pub source_state: SourceState,      // 05 §8.2: Locked | Flywheel { since } | Unavailable
    // --- song position (06) ---
    pub pos: SongTime,                  // position at the presentation time of the current frame
    pub prev_pos: SongTime,             // position at the previous frame (span start)
    pub rate: f64,                      // song seconds per engine second (1.0 nominal; ≠1 under chase/varispeed)
    pub song_anchor_mono: MonoNs,       // engine time at which `song_anchor` holds (Internal-source extrapolation)
    pub song_anchor: SongTime,
    pub bar: BarPos,                    // bar, beat-in-bar, fraction (display + 05 quantization)
    pub loop_on: bool, pub punch_on: bool,
    pub recording: RecState,            // Off | Armed | Recording{take_id} | PunchWait
    pub discontinuity: bool,            // set for one frame after relocate/loop wrap/source switch
    // --- beat timeline (fields absorbed from 05 §8.1; semantics owned by 05) ---
    pub anchor_beat: f64,               // beat anchor: beat_at(t) = anchor_beat + (t − anchor_mono)·bpm_eff/60e9 while playing
    pub anchor_mono: MonoNs,
    pub bpm: f64,                       // nominal tempo in force [20, 999]: the tempo map at pos when following it, else session tempo
    pub nudge: f32,                     // temporary rate offset (05 §8.3); never changes `bpm`
    pub time_sig: TimeSig,              // 05 type; the meter at pos when following the map (MeterPoint converts 1:1), else session/scene value
    pub beat_at_wire: f64,              // beat at frame_time + output_latency (05 §14.6, beat-locked looks)
    pub follow_tempo_map: bool,         // true while the arrangement plays; false for session-only use (05 owns tempo)
    pub session_bpm: f64,               // session tempo kept while the map rules; restored when map following ends
    // --- tempo-input sub-states (types specified by 05 §8.4–§8.6) ---
    pub tap: TapState,
    pub link: LinkRt,                   // last LinkSnapshot (C18), ClockMap, slew state
    pub midi_clock: MidiClockRt,        // last MidiClockSnapshot (C36), lock state
}

impl TransportState {   // accessors called by 05 (semantics: 05 §8.1, normative)
    #[inline] pub fn is_playing(&self) -> bool { matches!(self.state, PlayState::Playing | PlayState::Chasing { .. }) }
    #[inline] pub fn bpm_eff(&self) -> f64 { self.bpm * (1.0 + self.nudge as f64) }
    #[inline] pub fn beat_at(&self, t: MonoNs) -> f64 {
        if !self.is_playing() { return self.anchor_beat; }
        self.anchor_beat + (t.0 as f64 - self.anchor_mono.0 as f64) * self.bpm_eff() / 60e9
    }
    /// Re-anchor at t, then apply the clamped tempo; the beat stays continuous (05 §8.1).
    /// While `follow_tempo_map`, the map owns `bpm`: this writes `session_bpm` only.
    pub fn set_bpm_at(&mut self, t: MonoNs, bpm: f64) {
        let bpm = bpm.clamp(20.0, 999.0);
        if self.follow_tempo_map { self.session_bpm = bpm; return; }
        self.anchor_beat = self.beat_at(t); self.anchor_mono = t; self.bpm = bpm; self.session_bpm = bpm;
    }
}

/// Published read-only each tick to 05 (launch scheduling), 02 (→ TimeInfo), readback, IO and Audio threads.
#[derive(Copy, Clone)]
pub struct TransportSnapshot {
    pub state: PlayStateTag, pub source: TransportSource, pub source_state: SourceState,
    pub pos: SongTime, pub rate: f64, pub bar: BarPos,
    pub anchor_beat: f64, pub anchor_mono: MonoNs, pub bpm: f64, pub nudge: f32,
    pub beat: f64,                       // beat_at(frame_time)
    pub beat_at_wire: f64,
    pub time_sig: TimeSig,
    pub frame_time: MonoNs, pub recording: bool, pub loop_on: bool, pub discontinuity: bool,
    pub chase: ChaseStatus,              // lock state, offset error (µs), source
    pub link_peers: u32, pub tap_bpm: Option<f32>,
}
impl TransportSnapshot {
    pub fn is_playing(&self) -> bool;    // PlayState Playing or Chasing
    pub fn bpm_eff(&self) -> f64;        // bpm · (1 + nudge)
    pub fn beat_at(&self, t: MonoNs) -> f64;   // same formula as TransportState::beat_at (used by 05 §9.3 with input timestamps)
    pub fn beat_phase(&self, quantum: f64) -> f64 { self.beat.rem_euclid(quantum) / quantum }
}
// 02 TimeInfo: beat = snapshot.beat, bpm = snapshot.bpm_eff(), beat_phase = snapshot.beat_phase(1.0)
// (bar phase with quantum = time_sig.num · 4 / time_sig.den), discontinuity = snapshot.discontinuity.

/// Affine song-time model published by Render each tick (triple buffer `transport_clock`, C22, 01 §9),
/// so IO (MTC, MIDI clock out), Output (`TcGen` jobs) and Audio-out threads can extrapolate the song position
/// at arbitrary instants without asking Render.
#[derive(Copy, Clone)]
pub struct TransportClock {
    pub playing: bool,
    pub anchor_mono: MonoNs, pub anchor_secs: f64, pub rate: f64,
    pub generation: u32,                 // bumps on relocate/discontinuity (generators re-send full frame on change)
    pub tempo: TempoSnapshotRef,         // index of the current TempoMapRt (for beats at t) – Arc-free handle to show epoch
}
impl TransportClock { pub fn secs_at(&self, t: MonoNs) -> f64 { if self.playing { self.anchor_secs + self.rate * (t - self.anchor_mono).as_secs_f64() } else { self.anchor_secs } } }
```

**Invariant T1 (05 §8.1):** while playing and with no explicit relocate or loop jump, the beat at successive frames is non-decreasing and continuous, except during slew corrections bounded by `max_slew`. It is property-tested against this implementation (05 §19.3).

### 7.3 Transport operations (the single `TransportOp`)

This is the only definition of `TransportOp`. 01's `LiveOp::Transport(TransportOp)` carries it (01 §5.4 references this section; ERRATA E1, SC-06-9). 06 owns the state machine and the semantics of `Play`, `Stop`, `Continue`, `Locate`, loop, punch, record, source, chase and Back-to-Arrangement. 05 owns the semantics of `SetBpm`, `TapTempo` and `Nudge`, the Link-specific behaviour of `Play`/`Stop`/`Locate`, and the session-track rules in the stop table (05 §8.3).

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub enum TransportOp {
    Play { from: Option<LocateTarget> },         // None = from current position (Ableton: from start marker in arrangement-stop state)
    Stop,                                        // first Stop: stop; second Stop while stopped: return to start marker (Ableton)
    Continue,
    Locate(LocateTarget),
    SetLoop(bool), SetPunch(bool),
    Record(RecordOp),                            // Arm | Disarm | Toggle  (§10)
    SetSource(TransportSource),
    SetChase(bool),
    SetBpm(f64), TapTempo, Nudge { dir: i8, amount: f32 },   // semantics: 05 §8.3–§8.4
    BackToArrangement { scope: BtaScope, quantize: Option<Quantize> },  // §9.2; `Quantize` is 05's type (ERRATA E10)
}
pub enum LocateTarget { Song(TlPos, TimeBase), Secs(f64), Beats(f64), Marker(MarkerId), Tc(TimecodePos), NextMarker, PrevMarker, Start }
```

They travel API → Control (validate, resolve `Marker`/`Tc` to song seconds against the current program) → `ControlEvent::Transport(TransportEvent)`. That is a `Copy` payload: `{ op: TransportOpTag, secs: f64, arg: u32, ts: MonoNs, source: SourceTag }` (01 `SourceTag`; `ts` is the input arrival time used by tap tempo). Render drains transport events at **step 1a**, before the advance at step 1b (01 §8.1, ERRATA E19), so a `Locate`/`Play` lands in the same tick.

### 7.4 State machine and the single stop-semantics table

```
            Play                         reach end & EndAction::Stop / Stop
 Stopped ───────────► [CountIn] ──► Playing ─────────────────────────────► Stopped
   ▲  │  chase on & TC locked            │  ▲
   │  └─────────────────────────────► Chasing{Locked} ◄──┐
   │          TC lost (policy=Stop)        │   │ freewheel│ re-lock
   └──────────────────────────────────────┘   └────────► Chasing{Freewheel}
```

| From | Event | To | Action |
|---|---|---|---|
| Stopped | `Play{from}` | CountIn (if `count_in_bars>0` and recording) else Playing | set song and beat anchors; `discontinuity=true`; arrangement chases clips at pos (§8.3); session part per 05 §8.3 (playing session clips are re-based so `clip_beat` continues; Link start/stop sync if on) |
| Playing | `Stop` | Stopped | stop policy (table below); recorder finalizes (§10) |
| Stopped | `Stop` | Stopped | `pos = start marker or 0` (Ableton double-stop; same as `Locate(Start)`) |
| any | `Locate` | same | `prev_pos = pos = target`; `discontinuity=true`; no events fire in the jumped range; when following the map the beat timeline re-anchors with it; in Link mode see 05 §8.3 |
| Playing | span crosses `loop.end` with loop on | Playing | split span (§7.5) |
| Playing | span crosses end | per `EndAction` | |
| Stopped/Playing | chase on, TC locked | Chasing{Locked} | position from TC map (§12.6) |
| Chasing | TC lost after freewheel | Stopped or Playing (`ChaseConfig.on_loss`) | |
| any | `SetSource` | same state | source switch without position step: new source's map is offset-aligned to current pos (seamless), unless the source dictates an absolute position (TC) → relocate |
| any | configured 05 source unavailable (MidiClock, AudioFollow) | same state | `source_state = Flywheel{since}` per 05 §8.2; position and beat continue at the last tempo |

**Stop semantics (the single table, ERRATA E1).** On `Stop` (and on `EndAction::Stop`), song time and beat time freeze. What each track renders depends on its mode (§9.1):

| Track / item | Rule on Stop | Setting (default) | Owner of semantics |
|---|---|---|---|
| Track playing **session** clips (SessionOverride, or any track while the arrangement is empty) | Session clips **keep running in show time**: lights never freeze because the transport stopped. With `stop_stops_clips = true` they stop with their fade-out (Ableton-like, for arrangement work). | `transport.stop_stops_clips = false` | 05 §8.3 |
| Pending quantized session launches | Stay pending until Play, unless `launch_starts_transport` (then the launch starts the transport, 05 §9.3). | `launch_starts_transport` (05) | 05 |
| Track in **Arrangement** mode | Per `ProjectSettings.arrangement_stop`: `StopClips` (tracks render empty, matching Ableton), `HoldFrame` (the timeline clip stays at its last content time, frozen; for theatre, where "stop" must not go dark) or `KeepRunning` (timeline clips keep animating at the stopped position; only song time freezes). | `arrangement_stop = StopClips` | 06 |
| Arrangement automation lanes | `StopClips`/`KeepRunning`: `arr_active = false`, slots glide back to doc values through the dezipper. `HoldFrame`: last automation values are held. | follows `arrangement_stop` | 06 |
| Free-running modulators and show-time content (`fx.time.show_t`) | Keep running. | — | 05 |
| Second `Stop` while stopped | Song position returns to the start marker (or 0). Session clips are unaffected. | — | 06 |
| Panic (01 §16.3) | Not a stop: stops all clips and releases live values (§9.3). | — | 01/05 |

### 7.5 Per-tick advance (Render, steps 1a–1b)

The Render tick order is normative in 01 §8.1 (ERRATA E19): **0** swap; **1a** drain transport events; **1b** transport advance (this section); **1c** arrangement process (§8.2); **2** drain the remaining control events plus 05's launch scheduling, using this frame's `snapshot.beat_at()`/`time_sig`; **3** modulation; and so on.

```text
// step 1a (01 §8.1): apply_pending_transport_events() — every ControlEvent::Transport from C3/C4 is applied
//                    before the advance (SC-06-9), so a Locate/Play takes effect in this frame; tap/nudge/SetBpm
//                    events update the beat timeline per 05 §8.3–§8.4.
// step 1b:
fn transport_advance(ts: &mut TransportState, frame_time: MonoNs, prog: &ArrangementProgram,
                     tc_io: &TcSnapshot /* C19 */, tc_ltc: &TcSnapshot /* C29 */, audio: &AudioClockSnapshot /* C24 */,
                     link: &LinkSnapshot /* C18 */, midi: &MidiClockSnapshot /* C36 */, af: &AudioFeatures /* C13 */) -> SpanList  // fixed-cap list (≤ 8 subspans)
    ts.prev_pos = ts.pos; ts.discontinuity = false
    update tempo-input sub-states (05 semantics): ts.link ← link (slew, 05 §8.5); ts.midi_clock ← midi (05 §8.6);
        AudioFollow tracker; ts.source_state per 05 §8.2 arbitration (Flywheel on loss)
    match ts.state:
      Stopped | CountIn: publish snapshot; return []      // CountIn only advances its counter
      Playing:
        target_secs = match ts.source:
            Internal    => ts.song_anchor.secs + ts.rate * (frame_time - ts.song_anchor_mono).secs
            AudioRef    => audio.song_secs_at(frame_time)        // §11.4 (ClockMap from DAC sample clock)
            Link        => tempo_rt.secs_at(ts.link.beat_at(frame_time) - link_origin_beats)   // §7.7 (Follow policy)
            MidiClock   => tempo_rt.secs_at(ts.midi_clock.beat_at(frame_time) - clock_origin_beats)
            AudioFollow => tempo_rt.secs_at(audio_follow_beat_at(frame_time) - follow_origin_beats)  // flywheel per 05 §8.2
            Timecode(_) => unreachable (Chasing)
      Chasing{..}: tc = active_tc_source(tc_io, tc_ltc, chase_config)   // Render-side chase picks the active source (§12.6, ERRATA E20)
                   target_secs = tc.song_secs_at(frame_time)            // includes freewheel extrapolation
    // monotonicity guard: small backward steps (< relock threshold) are absorbed by slewing (01 rule C2)
    if target_secs < ts.pos.secs and ts.pos.secs - target_secs < BACKSTEP_ABSORB (= 2 ms): target_secs = ts.pos.secs
    else if target_secs < ts.pos.secs or target_secs - ts.pos.secs > JUMP_THRESHOLD (= max(4 frames, 100 ms)·rate):
        relocate(target_secs); return [Span::Jump(target)]
    spans = [(ts.pos.secs, target_secs)]
    if ts.loop_on and region crosses loop.end:  // possibly multiple wraps if loop is shorter than a frame (clamped: loop ≥ 1 frame)
        spans = [(pos, loop.end), Wrap, (loop.start, loop.start + overshoot)]
    if markers with actions in (pos, target]: split at each, append MarkerAction (§7.6)
    if end in (pos, target]: split, EndAction
    ts.pos = SongTime{ secs: final, beats: tempo_rt.beats_at(final) }
    if ts.follow_tempo_map: ts.anchor_beat = ts.pos.beats; ts.anchor_mono = frame_time;
                            ts.bpm = tempo_rt.bpm_at(ts.pos.beats); ts.time_sig = meter_at(ts.pos.beats)   // §7.2
    ts.beat_at_wire = ts.beat_at(frame_time + output_latency); ts.bar = bar_pos(...)
    publish TransportSnapshot (RtState) and TransportClock (C22)
    return spans
```

**Span semantics:** a span is a half-open interval `(a, b]` in song seconds. Events at exactly `a` belong to the previous span. A locate to position `p` produces `Jump(p)`. Events at exactly `p` fire after a jump (so `Play from marker` fires that marker's clip starts), but marker **actions** at exactly `p` do not fire, which prevents loops like "JumpTo self".

**Frame-rate independence (property P-span):** processing `(a, c]` in one tick yields the same set of clip starts (with identical sub-frame content offsets), triggers and marker actions as processing `(a, b]` then `(b, c]`.

### 7.6 Marker actions on the RT thread

| Action | RT handling |
|---|---|
| `Stop` | sets state Stopped at the marker position (rest of span discarded) |
| `JumpTo(m)` / `LoopBackTo` | truncates span at marker, `Jump(m.secs)`, continues the remaining duration from the target (seamless loop for installs). `LoopBackTo{count}` uses a per-marker counter in `ArrangementRt` (reset on manual locate) |
| `LaunchScene(s)` | pushes a `SceneEvent` into 05's session engine for this tick (scene index resolved at compile) |
| `Trigger(path)` | pushes a trigger to slot (resolved at compile) with sub-frame offset |
| `Blackout(b)` | writes `OutputOverrides.blackout` (01 §16.2) and emits `RtEvent::BlackoutByMarker` |
| `SetBpm` | only when source ≠ Internal-with-map; otherwise ignored with compile diagnostic W0620 |

Markers crossed **backwards** (reverse scrub, TC rewinds) never fire actions.

### 7.7 Link and the tempo map

| Situation | Behaviour |
|---|---|
| Link off | tempo map rules (Internal or chase). |
| Link on, arrangement playing, `link_policy = Lead` (**default**) | Arrangement is the tempo authority: Render publishes `bpm` and phase to the Link thread each tick on `link_cmd_rt` (C33, Render's own ring; ERRATA E20), and the Link thread commits them to the session (05 §8.5). Tempo changes from peers are rejected while arrangement plays (we re-assert ours); a status hint is shown. |
| Link on, `link_policy = Follow` | `source = Link`: beats come from Link, secs derived through `TempoMapRt` from beats (so beat-based lanes stay on the beat; time-based lanes/audio drift → warning W0621 when the project has time-based content or audio). |
| Session only (arrangement empty/stopped) | 05's tempo inputs own the beat timeline (`source` = Internal/Link/MidiClock/AudioFollow per 05 §8.2); `follow_tempo_map = false`. |

### 7.8 Count-in, pre-roll

Pre-roll: `Play` with record armed and punch enabled starts at `punch.start − preroll_bars` (bars from `BarSegRt`), not earlier than 0. Count-in: the transport stays in `CountIn` for `count_in_bars` bars at the current tempo. 05's metronome and the Studio show the countdown. Song time does not advance.

---

## 8. Arrangement playback on the Render thread

### 8.1 RT state

```rust
/// Part of RtState (01 §5.3); preallocated from the ArrangementProgram sizes; moved in at swap.
pub struct ArrangementRt {
    pub lane_cursor: Box<[u32]>,               // per AutoLaneRt: index of segment containing pos
    pub track: Box<[TrackArrState]>,           // per track
    pub marker_loop_counts: Box<[u16]>,
    pub tc_cue_armed: bool,
}
#[derive(Copy, Clone)]
pub struct TrackArrState {
    pub mode: TrackMode,                       // Arrangement | SessionOverride
    pub cursor: u32,                           // span index hint
    pub active: [Option<ActiveSpan>; 2],       // ≤ 2 (crossfade)
}
#[derive(Copy, Clone)]
pub struct ActiveSpan { pub span_idx: u32, pub started_at_secs: f64 }

/// Written every tick at step 1c, read by 05's track player (same thread, same tick, steps 2 and 4–6).
pub struct ArrangementOutput {                 // preallocated, len = tracks
    pub per_track: Box<[TrackTimeline]>,
}
#[derive(Copy, Clone, Default)]
pub struct TrackTimeline {
    pub follow: bool,                          // track is in Arrangement mode (05 renders these instead of session)
    pub slots: [Option<TimelinePlay>; 2],
}
#[derive(Copy, Clone)]
pub struct TimelinePlay {
    pub instance: u32,                         // graph instance (§6.3)
    pub clip_t: f64, pub clip_beat: f64, pub progress: f32,
    pub weight: f32,                           // fade × gain (0..1), applied as clip opacity by 05
    pub launched_this_tick: bool,              // → NodeEvent::ClipLaunch (02, ERRATA E10)
    pub launch_offset_secs: f64,               // sub-frame: how far past the span start the content already is
    pub discontinuity: bool,
}
```

### 8.2 Tick processing (step 1c, after `transport_advance`; 01 §8.1, ERRATA E19)

```text
fn arrangement_process(prog, rt: &mut ArrangementRt, ts: &TransportState, spans: &SpanList, out: &mut ArrangementOutput, sink: &mut RtSinks):
    if ts.state is Stopped: apply stop behaviour to out; write arr_active=false for lanes per StopBehaviour (automation keeps last value only with HoldFrame); return
    s = ts.pos
    // 1. tracks
    for t in 0..tracks:
        st = &mut rt.track[t]
        if st.mode == SessionOverride: out[t].follow = false; continue
        spans_t = prog.tracks[t].spans
        if spans.has_jump or discontinuity: st.cursor = bsearch(spans_t, s.secs) else advance cursor while spans_t[cursor].end ≤ s.secs
        active = spans at s (≤2) ; detect starts within (prev, s] even if already ended this tick (very short clips < 1 frame:
                 recorded as "launched_this_tick" with weight of the end state; never silently skipped → they produce one frame)
        for each active span a:
            started = a not in st.active  → launched_this_tick = true; launch_offset = s.secs − a.start.secs
            content = map_content(a.content, s, a.start)              // §4.3 formulas
            weight  = fade_weight(a, s.secs) * a.gain * !a.muted
            out[t].slots[i] = TimelinePlay{..}
        st.active = active
    // 2. automation
    for (i, lane) in prog.lanes.enumerate():
        if lane.owner_track != MAX and rt.track[lane.owner_track].mode == SessionOverride and !settings.automation_follows_override:
            slots[lane.slot].arr_active = false; continue      // default setting is true (SA-5), so lanes normally keep playing
        if rt.slot_overridden(lane.slot): keep evaluating (cursor stays valid) but the live value wins in base resolution
        v = eval_lane(lane, &prog.points, &mut rt.lane_cursor[i], s.secs, spans)  // §8.4
        match lane.kind:
            Events => for each point t in spans' (a,b]: sink.trigger(lane.slot, sub_frame_offset = s.secs − t)
            _      => slots[lane.slot].arr_value = clamp(v); arr_active = true
    // 3. clip envelopes of active timeline/session clips are evaluated by 05's track player using `eval_lane` on the Clip's EnvelopeRt
    // 4. markers / end actions already split into spans by transport_advance → executed here in order
```

Lanes that are disabled, orphaned or shadowed are not in `prog.lanes`. Their slots have `arr_active = false` (the slot falls back to `doc_value`).

**Slots without an active lane** after a swap (a lane deleted while playing): the swap's slot table resets `arr_active=false` for slots no longer targeted. The value then returns to the doc value through the slot's dezipper (`smoothing_ms`), which prevents a hard jump.

### 8.3 Chasing clips on locate/play

Clips started by a locate, play-from or loop wrap begin at the content position corresponding to the playhead (Ableton "chase"). This is always on for graph clips, because content is a function of `clip_t`. Stateful nodes such as feedback and particles start from their reset state (02 `discontinuity`). The arrangement setting `prewarm_on_locate: bool` (default false; M6) would run N frames of the instance offline before the first visible frame so that feedback trails already exist. This is expensive, so it stays opt-in.

### 8.4 Automation evaluation

```text
fn eval_lane(lane, pts, cursor, t, spans) -> [f32;4]:
    seg = &pts[lane.first .. lane.first+lane.count]
    if seg.empty: return doc value (lane not active → caller doesn't set arr_active)
    if t ≤ seg[0].t: return seg[0].v                     // before first point: hold first value
    if t ≥ seg[last].t: return seg[last].v               // after last: hold last
    i = *cursor; if !(seg[i].t ≤ t < seg[i+1].t): i = gallop_search(seg, t, i)   // galloping from cursor: O(1) forward, O(log n) jumps
    // vertical jumps (L-1): if seg[i+1].t == seg[i].t, skip to i+1
    *cursor = i
    a = seg[i]; b = seg[i+1]; u = (t − a.t) / (b.t − a.t)
    w = match a.curve:
        Hold        => 0
        Linear      => u
        Power(k)    => u.powf(exp2(k))
        Bezier(c)   => cubic_bezier_y_at_x(c, u)        // Newton (≤ 8 iters, tol 1e-6) with bisection fallback; deterministic
        Smooth{tan} => per-component hermite(u, a.v[c], b.v[c], m0[c], m1[c]) from the tangent arena (returns values directly)
    v = lerp_by_kind(a.v, b.v, w, lane.kind)          // Color lanes: interpolate in the stored space (OkLab), convert back to linear RGBA
    if lane.int_round: v = round(v)
    return v
```

* Complexity: O(1) amortized per lane per frame. 1,000 lanes take about 15 µs on desktop (B-06-2). Zero allocations.
* **Events lanes** iterate the points inside each span `(a, b]` (cursor-based) and emit `TriggerEvent { slot, offset_secs }` into `RtState.triggers_pending` (01 `FixedRing<_,1024>`). On overflow the trigger is dropped and a counter increments. This cannot happen with realistic lanes; one lane would need more than 1,000 triggers per frame.
* Discontinuity (jump): event lanes fire nothing in the jumped range. Value lanes evaluate at the new position.

### 8.5 Real-time budget

| Step | Desktop target | Pi 5 target |
|---|---|---|
| transport_advance | < 2 µs | < 10 µs |
| track resolution (64 tracks) | < 5 µs | < 30 µs |
| automation (1,000 lanes) | < 20 µs | < 150 µs |
| swap cursor rebuild (1,000 lanes) | < 50 µs (once per swap) | < 400 µs |

All arrays are allocated by the Compiler (01 S1), and the RT code runs inside `rt_section!` (01 §19).

---

## 9. Session ↔ Arrangement interplay

Semantics follow Ableton Live and are restated here as rules for 05's track player; 05 §11 implements them as rules R1–R9 (05 calls the modes `Arrangement`/`Session`; 06's `SessionOverride` is 05's `Session`).

### 9.1 Per-track mode

| Rule | Statement |
|---|---|
| SA-1 | Each track is in **Arrangement** or **SessionOverride** mode (`TrackArrState.mode`, ControlState, not persisted except via runtime-state for installs). Default: Arrangement. |
| SA-2 | Launching a Session clip (or a scene that has a clip on that track) on a track puts it into SessionOverride the moment the launch **takes effect** (after quantization). The timeline clip on that track fades out with the Session launch's transition. |
| SA-3 | Stopping the Session clip (clip stop button) does **not** return the track to the arrangement. The track stays silent and overridden until Back to Arrangement (Ableton behaviour). |
| SA-4 | A scene launch with an empty slot on a track whose scene-stop policy is "stop" also overrides that track (05 setting). |
| SA-5 | Track automation lanes **continue** to play during a SessionOverride (`automation_follows_override = true`, default; Ableton: arrangement automation keeps running). Lanes targeting params *inside* the overridden track's timeline clips are inactive because those clip instances are not rendering. |
| SA-6 | **Param override:** a live value on a slot that has an active arrangement lane (`live_active && arr_active`) sets `arr_overridden` (Readback bit). The automation is ignored for that slot until Back to Arrangement or per-param "re-enable automation". |
| SA-7 | In **edit mode** a committed gesture on an automated param writes a breakpoint at the playhead instead of the doc default (Ableton "change automated value"). Rule: on `gesture.end{commit}` for a slot with an enabled lane, Control emits `SetPoints` at the current position (one point, Linear curve) and `ReleaseLive`. Setting: `edit_on_automated = WritePoint (default) | OverrideOnly`. |
| SA-8 | Recording (§10) captures overrides as they happen; after commit, the recorded data becomes the new arrangement and overrides are cleared for recorded slots/tracks. |

### 9.2 Back to Arrangement

`TransportOp::BackToArrangement { scope, quantize }`, where `scope = All | Track(TrackId) | Params(Vec<ParamPath>)`:

```text
at quantized boundary (05 quantizer; None = next tick):
  for tracks in scope: mode = Arrangement; stop the session clip on that track (05, with its transition/fade) ;
                       the timeline clip at pos is chased in (§8.3) with fade_in = settings.bta_fade (default 0)
  for slots in scope with arr_active: ReleaseSlot (live override dropped) → arrangement value returns through dezipper
  Readback: bta_needed = any(track overridden) || any(arr_overridden)
```

The Studio shows a global Back-to-Arrangement button that glows while `bta_needed` (spine §16 glow rules; 07).

### 9.3 Interaction table

| Situation | Result |
|---|---|
| Arrangement stopped, session clip launched | Session plays as usual. Transport may start (05 setting "launch starts transport"). Tracks are marked overridden as soon as the arrangement plays. |
| Arrangement playing, `Locate` | Overridden tracks stay overridden; following tracks chase. |
| Play pressed while tracks are overridden | Overrides persist (Ableton). |
| Project open | All tracks are in Arrangement mode (desktop); installs restore from `runtime.json` (01 §16.7) including modes and overrides. |
| Panic (01 §16.3) | Stops all clips and releases all live values (so param overrides clear). Track modes reset to Arrangement, but the arrangement stays stopped. |
| Deck layout (spine §9 performance layout) | The Deck A/B tracks are ordinary tracks; arrangement content on them obeys the same rules. |

---

## 10. Recording (session performance → arrangement)

### 10.1 What is recorded

| Source | Recorded as | Capture path |
|---|---|---|
| Session clip launches/stops on any track (manual, scene, follow actions, MIDI, OSC, API, co-pilot from 08) | `TlClip`s on that track's lane referencing the same `ClipId`, with exact start offset (legato/launch phase) | `RtEvent::ClipStarted/ClipStopped { track, clip, at_beat, song_secs, content_offset, transition, … }` (05 §21.1 emits; field names are 05's, ERRATA E10) |
| Live param values (faders, knobs, macros, crossfader, node params) | `SetPoints` on lanes (created if missing) | `capture_ring` (C23 below): `AutoCapture { slot, secs, value, flags }` |
| Triggers fired from mappings into Trigger params | Events lanes | `capture_ring` with `flags = TRIGGER` |
| Scene launches (optional) | `Section` markers named after the scene | `RtEvent::SceneLaunched` |
| Tempo changes during recording (tap, SetBpm) | Tempo points (only when `follow_tempo_map = false` during the take, i.e., session tempo) | Control: from TransportOp log |

**Not recorded:** modulator outputs (they would double-modulate on playback; the modulator itself is in the Document), audio-reactive values, panic, or output overrides other than explicit `Blackout` mapped to a param.

### 10.2 Record state machine

```
 Off ──Arm──► Armed ──(Play | already playing)──► (punch on & pos < punch.start) ? PunchWait : Recording
 PunchWait ──pos ≥ punch.start──► Recording
 Recording ──pos ≥ punch.end (punch on)──► Armed (take sealed, committed)
 Recording ──Stop / Disarm──► Off/Armed (take sealed, committed)
 Recording ──Panic──► Off (take sealed, committed — never discard)
 Recording ──loop wrap──► Recording (new pass: pass_index++, see §10.5)
```

Render owns `RecState` because it needs the exact punch boundary. Control owns the `Recorder` and take buffer.

### 10.3 Capture on the RT thread

```text
// during steps 1a–2 (draining ControlEvents), Render records which slots changed this tick
changed_slots: FixedVec<SlotId, 4096>   // overflow → set "capture_overflow" flag; Recorder fills gap by sampling readback

// at end of step 3 (after base values known), if RecState == Recording:
for slot in changed_slots ∪ latched_slots:                    // latched: Latch-mode slots that were touched in this take
    if slot.record_enable (bit in SlotRtFlags, set by Control when armed: all live && modulatable slots by default):
        push capture_ring AutoCapture{ slot, epoch, secs: pos.secs (sub-frame: event ts if provided by IO), value: base_live_value,
                                       flags: TOUCH_BEGIN/END/TRIGGER (bits 0–2) | (slot.live_source as u8) << 4 }   // 01 SourceTag
for slot released this tick (ReleaseSlot) → push flags=TOUCH_END
```

* `capture_ring`: SPSC Render → Control, capacity 65,536 records × 32 B = 2 MiB, preallocated. On overflow the record is dropped, `capture_dropped` increments, and the Recorder marks the lane segment "lossy" (diagnostic `W0631`).
* Values are the **pre-modulation live values** (`live_value`, falling back to the arrangement or doc value for Write mode).
* MIDI/OSC values carry IO arrival timestamps (`MidiRaw.ts`). When present, `secs` is computed from that timestamp through the `TransportClock` model rather than the frame time. This gives timing better than one frame for recorded automation and triggers (“sample-accurate-ish”).

### 10.4 Automation record modes

| Mode | Writes while | After release |
|---|---|---|
| **Touch** (default for UI gestures, `SourceTag::Ui`) | slot is touched (gesture open or live value changing within `touch_timeout` 500 ms for sources without gesture info) | stops writing; existing automation resumes (with `touch_return_ms` = 200 ms linear glide point) |
| **Latch** (default for `SourceTag::Midi`/`Osc`/`Hid`/`Key`) | from first touch until record stops | keeps writing the last value until stop/punch out |
| **Write** | for all record-enabled slots that have lanes, from punch-in to stop, whether touched or not | — |

The Recorder picks the mode per captured segment from the `SourceTag` packed into `AutoCapture.flags` (01 §5.3 defines `SourceTag`; 06 does not re-declare it): `Ui` → `auto_mode`; `Midi`, `Osc`, `Hid`, `Key` → `midi_auto_mode`; `Api`, `Agent`, `CoPilot`, `Script` → `auto_mode`; `AutoPilot`, `Cue` → `midi_auto_mode`; `Automation` (the arrangement itself) is never captured.

Overdub vs replace for automation: Touch/Latch replace **only the ranges actually written** (merge). Write replaces the entire recorded range on all written lanes.

### 10.5 Clip record modes

* **Replace** (default): on each track that received at least one launch or stop during the pass, the recorded range `[track_first_event, pass_end)` replaces existing timeline clips (`PlaceMode::Overwrite`). Tracks without session activity are untouched.
* **Overdub**: recorded clips are placed with `Overwrite` **only** in the time ranges where a session clip was actually playing. Silent gaps keep the existing timeline content.
* **Loop recording**: each loop pass is a separate pass. Passes are committed at the wrap as their own `CommitTake`, so each pass is undoable separately, and the last pass wins under Replace. Alternative takes ("take lanes") are M6.
* A session clip that was already playing when recording started is recorded from the punch-in/record start with the correct content offset (Ableton behaviour).

### 10.6 Take buffer, thinning, commit

```rust
pub struct TakeBuffer {                       // Control thread; heap OK
    pub id: Ulid, pub pass: u16,
    pub started_secs: f64, pub punch: Option<(f64, f64)>,
    pub clip_events: Vec<RecClipEvent>,       // track, clip, start_secs, content_offset, stop_secs?
    pub auto: HashMap<SlotId /* epoch-remapped */, Vec<RawPoint>>, // (secs, [f32;4], flags)
    pub param_paths: HashMap<SlotId, ParamPath>,   // resolved at first capture (robust to recompiles mid-take)
    pub lossy: Vec<(SlotId, f64, f64)>,
}

pub struct TakeCommit {                       // serialized inside ArrangementCommand::CommitTake (journalled)
    pub take_id: Ulid, pub pass: u16, pub mode: (ClipRecMode, AutoRecMode),
    pub clips: Vec<(TrackId, TlClip)>,        // ids pre-generated
    pub lanes: Vec<LaneWrite>,                // { target: ParamPath, lane_id (existing or new), range: (TlPos,TlPos), points }
    pub markers: Vec<Marker>,
    pub tempo: Option<Vec<TempoPoint>>,
}
```

**Commit algorithm (Control, at seal):**

```text
1. drain capture_ring fully; map slots → ParamPath (epoch-aware via swap slot_carry; unknown → drop with W0632)
2. for each slot's raw points (sorted by secs; duplicates within 0.5 ms keep last):
     segments = split at TOUCH_BEGIN/END (Touch) or [first, seal] (Latch/Write)
     for seg: pts = thin(seg, tol = thin_tolerance × (range.max − range.min), min_spacing)
              Discrete/Enum → keep only value changes (Hold); Events → one point per trigger
              add boundary points: value of existing automation just before/after seg (so splice is continuous, Touch return glide)
3. convert secs → TlPos in the target lane's base (rounding §5.3)
4. clips: for each track: build TlClips from start/stop pairs; stop missing → seal time; offsets from content_offset
5. emit one CommandEnvelope { commands: [CommitTake{..}], label: "Record take N", origin: recorder } — atomic, one undo entry
```

`thin` is Ramer–Douglas–Peucker in (secs, value) space, with time normalized by `1 / 1 s` and value by the tolerance. Each component is checked for vectors, and OkLab distance is used for colours. It is followed by a minimum-spacing pass. Worst case is O(n log n), and it runs on Control. Takes with more than 100,000 raw points per lane are thinned on a Worker, with the commit deferred until the result returns (< 200 ms typical).

### 10.7 Durability during long recordings

* Every 1 s the Recorder hands the new raw records to a Worker, which appends them to `.autosave/take-<take_id>.ndjson` (§19.5). A crash mid-show therefore loses at most about 1 s of a recording. Recovery offers "Recovered take from <time>" and applies it as a `CommitTake`.
* Commit happens at Stop, Disarm, punch-out, Panic, the project switch, the last-client disconnect (installs) and engine shutdown. Never discard (01 §6.3 philosophy).
* Edits during recording are allowed. If an edit removes a lane target or a track mid-take, that part of the take is dropped with W0632. Undo during recording applies only to entries other than the open take; the take is not yet in history.

---

## 11. Audio reference track

### 11.1 Purpose

An audio reference plays the show soundtrack through an audio output, is drawn as a waveform for sync editing, provides offline analysis (beats, sections, features) for 08 auto-arrangement and tempo-map fitting, and drives the transport clock (K9).

### 11.2 Pipeline

```
 asset (wav/flac/aiff/ogg/mp3)
   │ Worker: symphonia decode → rubato resample to device rate → f32 interleaved
   ▼
 AudioFeeder (Worker, normal prio): decode-ahead ring (rtrb SPSC, 4 s @ device rate, preallocated)
   │   seek requests from Control/Render via `audio_seek` ring (latest-wins atomic: target sample + generation)
   ▼
 cpal output callback (Audio-out, OS RT prio): pops samples, applies gain/mute ramps (10 ms), mixes optional
   LTC generator (§12.9) and metronome click (05), writes device buffer; on underrun → silence + counter
   │ publishes AudioClockSnapshot (triple buffer) every callback
   ▼
 Render: transport_advance(source = AudioRef) reads AudioClockSnapshot
```

* The output callback never allocates, locks or decodes (spine principle 2). The feeder refills when the ring drops below 2 s.
* Waveform: a Worker builds a min/max peak pyramid (levels of 64, 256, 1024, 4096 and 16384 samples per bin, per channel, `i16` pairs) into `.cache/waveform/<sha256>.lxpeaks`. Studio fetches it through a binary stream (01 §10.8, new stream kind `Waveform`). The cache is regenerated if missing, because it derives from content.
* Offline analysis is owned by 08 (music intelligence) and 05 (features format). The result is stored as an asset referenced by `AudioReference.analysis`, and the offline renderer (§15) uses it for audio-reactive content.

### 11.3 Audio clock model

```rust
#[derive(Copy, Clone)]
pub struct AudioClockSnapshot {
    pub valid: bool,                  // ≥ 2 callbacks observed since (re)start/seek
    pub generation: u32,              // bumps on seek / device change
    pub map: ClockMap,                // x = sample index (at DAC), y = MonoNs; 01 §4.2 ClockMap
    pub sample_rate: f64,
    pub start_song_secs: f64,         // song time of sample 0 at this generation (from AudioReference.start + seek)
    pub playing: bool,
}
```

Fit per callback: `x = samples_written_before_this_buffer`, `y = mono(callback_instant) + (playback_instant − callback_instant)`. The `StreamInstant`-to-`MonoNs` conversion is platform-specific (VERIFY: cpal `StreamInstant` epoch per host. On CoreAudio it derives from host time; on WASAPI from QPC; on ALSA from `snd_pcm_status` htstamp. If no reliable mapping exists, use `mono_now()` at callback entry plus the reported buffer latency). The `ClockMap` slews within `max_slew_ppm = 500`. A deviation greater than 5 ms re-locks, which steps only while stopped, otherwise it emits `RtEvent::TransportRelocated`.

`song_secs_at(t) = start_song_secs + map.x_at(t) / sample_rate`.

### 11.4 Latency compensation

Definitions: `P` is the frame's presentation time, `t_k + L` (01 §4.3), when Output starts sending. `light_latency` (setting, default 10 ms) estimates network, controller and LED latency after `P`. `av_offset` (project setting, default 0, positive means lights later) is the manual trim.

```text
song time for the frame presented at P:
    secs = audio.song_secs_at(P + light_latency) − av_offset
```

The audio clock already includes the device output latency, because the map is in terms of samples reaching the DAC. Lights and sound therefore coincide at the audience without a separate audio-latency term. The Studio offers a sync calibration tool (07): a click track plus a flash on a chosen prop, with `av_offset` adjusted by ear and eye, or by camera with 08.

### 11.5 Transitions between clock sources

* **Play with audio:** the transport starts as `Internal` at the requested position. The feeder seeks. Once `AudioClockSnapshot.valid`, the source becomes `AudioRef` and the residual offset is slewed (01 rule C2). Typical residual is under 5 ms, absorbed over about 200 ms.
* **Song position before `audio.start`** (pre-roll silence): `Internal` until the audio region is reached. The feeder pre-schedules the first sample to align (it writes silence for the exact number of leading samples).
* **Audio device lost or underrunning:** the snapshot goes invalid. The transport switches to `Internal` with the current position and rate (seamless). A health warning is raised, and audio resumes on device return (re-seek to the current position).
* **Locate while playing:** the feeder seeks and bumps the generation. The transport is `Internal` until valid again.

---

## 12. Timecode: chase, freewheel, jam-sync, generation

### 12.1 Types

```rust
#[derive(Copy, Clone, Eq, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
pub enum TcRate { Fps24, Fps25, Fps29_97Df, Fps29_97Ndf, Fps30 }   // Fps23_976 / 48 / 50 / 60: M6 (not representable in Art-Net/MTC)

impl TcRate {
    pub fn nominal_fps(self) -> u32 { match self { Fps24 => 24, Fps25 => 25, _ => 30 } }
    pub fn real_fps(self) -> f64 { match self { Fps29_97Df | Fps29_97Ndf => 30000.0 / 1001.0, r => r.nominal_fps() as f64 } }
}

// lux-core::time (01 declared; 06 defines semantics)
#[derive(Copy, Clone, Eq, PartialEq, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TimecodePos { pub h: u8, pub m: u8, pub s: u8, pub f: u8, pub rate: TcRate }

pub enum TcSourceKind { Ltc, Mtc, ArtNet, Fpp }
```

**Frame-count conversion (drop frame, 29.97 DF):** drop-frame numbering skips frame labels 0 and 1 at the start of every minute except minutes divisible by 10.

```text
to_frames(tc):
    if rate == Fps29_97Df:
        total_min = 60*h + m
        n = ((h*3600 + m*60 + s) * 30 + f) − 2 * (total_min − total_min / 10)
    else: n = (h*3600 + m*60 + s) * nominal + f
to_secs(tc) = n / real_fps
from_frames(n) for DF:
    d = n / 17982; r = n % 17982                 // 17982 frames per 10 minutes
    n' = n + 18*d + (r ≥ 2 ? 2 * ((r − 2) / 1798) : 0)
    then split n' with nominal 30
validity: DF labels f ∈ {0,1} at s == 0 and m % 10 != 0 are invalid → decoder flags error
```

### 12.2 Common decoder output and PLL

```rust
pub struct TcFrame { pub pos: TimecodePos, pub at: MonoNs /* instant the frame STARTED */, pub source: TcSourceKind, pub flags: TcFlags /* reverse, user bits valid, full-frame(locate) */ }

/// Published by the decoder thread via its own triple buffer (ERRATA E20): IO decoders (MTC, Art-Net, FPP) on `tc_io` (C19),
/// the LTC decoder (Audio analysis) on `tc_ltc` (C29). Render only evaluates it; the Render-side chase picks the active source (§12.6).
#[derive(Copy, Clone)]
pub struct TcSnapshot {
    pub state: ChasePhase,               // NoSignal | Acquiring | Locked | Freewheel | Lost
    pub map: ClockMap,                   // x = TC seconds (to_secs), y = MonoNs
    pub last_frame: TimecodePos,
    pub last_at: MonoNs,
    pub rate_detected: TcRate,
    pub speed: f64,                      // d(tc)/d(mono), ≈1.0
    pub error_us: f32,                   // last residual (for UI)
    pub generation: u32,                 // bumps on relocate/jump
    pub source: TcSourceKind,
}
impl TcSnapshot { pub fn tc_secs_at(&self, t: MonoNs) -> f64 { self.map.x_at(t) } }
```

**PLL** (per source, on the decoder's thread):

```text
on TcFrame fr:
    x = to_secs(fr.pos); y = fr.at
    pred = map.x_at(y)
    err = x − pred
    match state:
      NoSignal|Lost: candidate.push(fr); if 4 consecutive frames are contiguous (n, n+1, …) at plausible spacing (±20%): map = fit(candidates); state = Locked (via Acquiring); generation++
      Locked|Freewheel:
          if |err| > relock_threshold (default 2 TC frames) for 2 consecutive frames: map.step_to(x, y); generation++  // jump (TC rewound/forward)
          else: // 2nd-order loop: phase + frequency correction, bandwidth ~0.5 Hz
                map.offset += Kp·err ; map.rate += Ki·err  (rate clamped to [0.9, 1.1]; slew rule C2: offset correction ≤ max_slew_ppm while playing)
          state = Locked
    jitter estimate (EWMA of |err|) → snapshot.error_us
on timer (decoder thread loop, every 5 ms):
    if state == Locked and now − last_at > 2.5 / fps: state = Freewheel
    if state == Freewheel and frames_missing > freewheel_frames: state = Lost   (jam-sync mode: never Lost while jam_sync=true)
```

Arrival-time correction per source (the `at` field is the frame *start*):

| Source | Correction |
|---|---|
| LTC | a frame's last bit ends at the next frame's start: `at = t(end of sync word) − 1 frame duration`. The decoder's group delay (filter) is subtracted (measured constant per sample rate). |
| MTC quarter frames | the time assembled from 8 QFs refers to the frame when QF 0 was sent, and the full sequence spans 2 frames: `at = t(QF7 received) − 1.75 frame durations`, then `+2 frames` to the value (standard MTC rule). VERIFY the exact offset against the MMA spec RP-004/MTC detailed spec. A full-frame message (`F0 7F 7F 01 01 hh mm ss ff F7`) sets the position immediately (a locate, flagged `full_frame`). |
| Art-Net | `at = packet arrival − net_latency (setting, default 1 ms)`. |
| FPP | uses `secondsElapsed` (f32) as x, not the frame number. `at = arrival − net_latency`. |

### 12.3 LTC decoder (Audio thread)

* **Input:** a chosen input device and channel (05/lux-io capture ring C12). The decoder runs inside the audio analysis thread, after the FFT work and allocation-free, and publishes on `tc_ltc` (C29; ERRATA E20, so `tc_io` keeps a single producer). LTC on its own device runs as a separate cpal input stream, with its own ring feeding the same thread.
* **Algorithm** (biphase-mark):

```text
DC-block (1-pole HPF 20 Hz) → hysteresis zero-cross detector (threshold = 0.25 × running peak, envelope follower)
for each transition at sample position p (sub-sample by linear interpolation):
    interval = p − last_p
    bit_period estimate T (EWMA, initialized from 48000/(fps·80) for 30 fps, adapts ±40%: varispeed support)
    if interval ≈ T (0.75T..1.5T):           push bit 0
    elif interval ≈ T/2 (0.25T..0.75T):     if half_pending: push bit 1; half_pending=false  else half_pending = true
    else: resync (clear register)
    shift into 80-bit register (u128); check last 16 bits == 0x3FFD (forward sync) or reversed pattern 0xBFFC (reverse playback)
on sync: parse BCD fields; validate (ranges, DF validity); emit TcFrame with flags.reverse if reversed
```

* **LTC bit layout** (SMPTE ST 12-1; bit 0 is transmitted first). VERIFY the flag bits 27/43/58/59 per rate against ST 12-1:2014.

| Bits | Field | Bits | Field |
|---|---|---|---|
| 0–3 | frame units (BCD) | 32–35 | minute units |
| 4–7 | user bits 1 | 36–39 | user bits 5 |
| 8–9 | frame tens | 40–42 | minute tens |
| 10 | drop-frame flag | 43 | binary group flag (BGF; 25 fps: BGF2) |
| 11 | colour-frame flag | 44–47 | user bits 6 |
| 12–15 | user bits 2 | 48–51 | hour units |
| 16–19 | second units | 52–55 | user bits 7 |
| 20–23 | user bits 3 | 56–57 | hour tens |
| 24–26 | second tens | 58 | BGF (30 fps: BGF1; 25 fps: …) |
| 27 | polarity correction (30 fps) / BGF0 (25 fps) | 59 | BGF2 (30 fps) / polarity (25 fps) |
| 28–31 | user bits 4 | 64–79 | sync word `0011 1111 1111 1101` |

* Rate detection: the bit-period estimate gives the frame rate to ±2 %. 29.97 vs 30 is distinguished by the DF flag (bit 10) for DF. NDF 29.97 vs 30 (0.1 % period difference) is distinguished by measuring the frame period against the engine clock over ≥ 10 s (1 ms jitter resolves 0.1 % in about that time). The configured `rate` in `ChaseConfig` takes precedence; a mismatch → diagnostic `W0641 TC rate mismatch` (does not stop the chase).
* **Implementation choice:** our own Rust decoder (about 400 lines), cross-tested against libltc (LGPL; test-only dependency through a CLI in CI, not linked).

### 12.4 MTC (IO thread)

Quarter-frame message `F1 0nnn dddd`: piece `n` 0–7.

| Piece | Data |
|---|---|
| 0 / 1 | frame low nibble / high (bit 0 = frame bit 4) |
| 2 / 3 | seconds low nibble / high (bits 0–1) |
| 4 / 5 | minutes low / high (bits 0–1) |
| 6 / 7 | hours low nibble / bit 0 = hour bit 4, bits 1–2 = rate (0 = 24, 1 = 25, 2 = 29.97 DF, 3 = 30) |

The decoder assembles the value when all 8 pieces arrive in order (forward). Pieces arriving in reverse order (7 → 0) indicate reverse direction. Missing pieces reset assembly. Full frame (SysEx Universal Real Time `F0 7F <dev> 01 01 hh mm ss ff F7`, where `hh = rate<<5 | hours`) → immediate locate (`full_frame` flag). Sources: any MIDI input port selected in `ChaseConfig`.

### 12.5 Art-Net Timecode (IO thread)

OpCode `OpTimeCode = 0x9700`, UDP 6454. The IO thread receives it on its cloned handle of the Art-Net socket, shared with the 05/04 Art-Net input decoders (IO only receives; SC-04-5). The same 19-byte layout is used by the Output-side generator (§12.9):

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | `"Art-Net\0"` |
| 8 | 2 | OpCode `0x9700` (little-endian: `00 97`) |
| 10 | 1 | ProtVerHi = 0 |
| 11 | 1 | ProtVerLo = 14 |
| 12 | 1 | Filler1 = 0 |
| 13 | 1 | StreamId (Art-Net 4; was Filler2; 0 = master stream) — VERIFY name/semantics in current Art-Net 4 spec |
| 14 | 1 | Frames 0–29 |
| 15 | 1 | Seconds 0–59 |
| 16 | 1 | Minutes 0–59 |
| 17 | 1 | Hours 0–23 |
| 18 | 1 | Type: 0 = Film (24), 1 = EBU (25), 2 = DF (29.97), 3 = SMPTE (30) |

Packet length 19 bytes. Filters: source IP allowlist and StreamId selection in `ChaseConfig`.

### 12.6 Chase configuration and transport coupling

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct ChaseConfig {
    pub sources: SmallVec<[TcInput; 2]>,     // priority order; failover to next when the higher one is Lost
    pub rate: Option<TcRate>,                // expected; None = auto
    pub offset: TimecodePos,                 // = TimecodeSettings.offset: TC value at song 0 (e.g. 01:00:00:00)
    pub freewheel_frames: u32,               // default 30 (01 E15)
    pub jam_sync: bool,                      // default false; true = once locked, never stop on dropout (re-jam on return)
    pub relock_threshold_frames: f32,        // default 2.0
    pub start_on_lock: bool,                 // default true: transport Stopped → Chasing when TC appears
    pub on_loss: LossPolicy,                 // Stop (default) | Hold (freeze position, clips keep last frame) | Continue (Internal)
    pub min_lock_frames: u8,                 // default 4
    pub ignore_outside: Option<(TimecodePos, TimecodePos)>, // TC outside window → treated as no signal (e.g. other shows on the same TC feed)
    pub cue_mode: bool,                      // §12.8
}
pub enum TcInput { Ltc { device: AudioDeviceSel, channel: u16 }, Mtc { port: MidiPortSel }, ArtNet { iface: Option<IfaceSel>, from: Option<IpAddr>, stream: u8 }, Fpp { iface: Option<IfaceSel>, sequence: Option<String> } }
```

Song position while chasing: `secs = snapshot.tc_secs_at(P + light_latency) − to_secs(offset)`. Transport effects:

| TC event | Transport |
|---|---|
| Acquiring → Locked, `start_on_lock` | `Chasing{Locked}`; relocate to TC position; clips chase in |
| Locked, small error | slew (no visible jump) |
| jump (generation++) | relocate (discontinuity) |
| Freewheel | continue at the last rate (map extrapolation); UI amber |
| Lost | `on_loss` policy; `RtEvent::ChaseLost`; health warning |
| TC goes backward continuously (reverse play) | position follows backwards; clip content is evaluated at the earlier time (graph content is a function of clip time); event lanes and marker actions do **not** fire in reverse |
| TC before song 0 (pre-roll TC) | position < 0: tracks silent, transport "waiting" |

**Active-source selection (ERRATA E20):** Render reads `tc_io` (C19) and `tc_ltc` (C29) exactly once per tick (RT-06-5) and picks the active `TcSnapshot` by `ChaseConfig.sources` priority and lock state. There is no shared timecode channel with two producers.

**Failover:** if the active source is Lost and a lower-priority source is Locked, switch to it. A step occurs only if the two sources disagree by more than the relock threshold, and then a warning is raised.

### 12.7 FPP multisync

Packet (FPP `MultiSync.h`, UDP **32320**). All multi-byte fields are little-endian (VERIFY endianness: FPP structs are packed and native-endian on little-endian hosts).

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | `"FPPD"` |
| 4 | 1 | pktType: `0` CMD (deprecated), `1` SYNC, `2` EVENT (deprecated), `3` BLANK, `4` PING, `5` PLUGIN, `6` FPPCOMMAND |
| 5 | 2 | extraDataLen (u16) |
| 7 | 1 | (SYNC) action: `0` START, `1` STOP, `2` SYNC, `3` OPEN, `4` PREPARE (media only) |
| 8 | 1 | fileType: `0` SEQ, `1` MEDIA |
| 9 | 4 | frameNumber (u32) |
| 13 | 4 | secondsElapsed (f32) |
| 17 | n | filename, NUL-terminated |

Transport addressing: multicast group `239.70.80.80` and/or unicast/broadcast to configured remotes (VERIFY group address and the master send cadence. FPP masters are reported to send sync roughly every 1 s with more frequent packets right after start; confirm in `MultiSync.cpp`).

* **Remote (chase FPP):** `TcInput::Fpp { sequence }`. OPEN/START for a matching filename (`sequence` or `ProjectSettings.fpp_sequence_name`, case-insensitive, with or without `.fseq`) → Acquiring. SYNC packets feed the PLL with `x = secondsElapsed`. FPP sync cadence is sparse, so lock uses `min_lock_frames = 2` packets, and the PLL bandwidth is reduced to about 0.1 Hz. Between packets the map extrapolates (the engine clock is stable to ppm). STOP → Lost, applying `on_loss`.
* **Master (we drive FPP players):** an Output `TcGen` job of kind `FppMultisync` (04 §8.9, §10; ERRATA E12; Output is the only writer of output sockets, 01 T2) sends OPEN at Play (if the FSEQ was exported with a known name), START, SYNC every `fpp_sync_interval` (default 0.5 s; plus 4 packets in the first second after start/locate), and STOP. Values are computed from `TransportClock` (`frameNumber = floor(secs × 1000 / step_ms)`, `secondsElapsed = secs`). Remotes must have our exported FSEQ (§13.6). This turns LuxGraph into an FPP show master for FPP-driven props.
* **Discovery:** PING packets (pktType 4) list FPP instances. 04 lists them (04 discovery); ownership of multisync *behaviour* is ours (SC-04-7), while every packet we send goes through Output (SC-04-5). 06 specifies what is sent and when; the encoders live in `lux-output::tc`, pinned by golden tests shared with our decoder.

### 12.8 Timecode cue mode (theatre)

With `cue_mode = true`, markers with `tc_cue` act as a cue list. Incoming TC reaching a cue's TC (crossing forward) **relocates** the song to that marker, so the arrangement does not need to be continuous with TC: each cue is "go to this section when TC hits X". Between cues the transport free-runs from the last relocate under TC rate following. This mirrors how lighting consoles chase TC cue lists.

### 12.9 Timecode generation (master)

```rust
pub enum TcGenerator {
    Ltc { device: AudioDeviceSel, channel: u16, level_dbfs: f32 /* default −18 */, when_stopped: StillMode },
    Mtc { port: MidiPortSel, full_frame_on_locate: bool },
    ArtNet { iface: Option<IfaceSel>, dest: Destination /* broadcast | unicast list */, stream: u8 },
    Fpp { dest: Destination },               // §12.7 master
}
pub enum StillMode { Silent, RepeatFrame }
```

| Generator | Thread | Timing |
|---|---|---|
| LTC | Audio-out callback (same device as audio ref, or dedicated stream) | sample-exact from `TransportClock` + the output latency inverse: we generate so that the TC frame boundary reaches the DAC at the song time (bit cells computed per sample; rise time 25 µs ±5 per ST 12-1 via a one-pole filter) |
| MTC | IO thread, scheduled QFs every `1/(4·fps)` s via `sleep_until` | ±1 ms jitter (acceptable per common practice); full frame on locate/stop |
| Art-Net TC | **Output** thread, `TcGen` job (kind Art-Net timecode, 04 §8.9) reading `transport_clock` (C22): one packet per TC frame on the frame-rate grid, encoder in `lux-output::tc` | ±1 ms (Output `TimerQueue` precision) |
| FPP | **Output** thread, `TcGen` job (kind `FppMultisync`) | §12.7 |

TC value = `offset + song_secs` (negative → not sent). A `TransportClock.generation` change → MTC full frame plus an immediate Art-Net packet (the `TcGen` job checks the generation each run).

**Thread placement (ERRATA E12):** MTC (MIDI out, IO) and LTC (audio-out callback) stay where this table puts them. Network timecode (Art-Net Timecode, FPP multisync) is never sent from IO: Control compiles `TimecodeSettings.generate` into 04's `OutputPlan.tc_gens` (`TcGenPlan`), and Output runs them as periodic `TcGen` jobs.

---

## 13. FSEQ v2 import / export

### 13.1 Format (per FPP `docs/FSEQ_Sequence_File_Format.txt`; all integers little-endian)

**v2 fixed header (32 bytes)**

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `"PSEQ"` (readers also accept `"FSEQ"`: VERIFY whether any writer emitted it) |
| 4 | 2 | offset to channel data (u16) |
| 6 | 1 | minor version (0, 1, 2 or 3) |
| 7 | 1 | major version (2) |
| 8 | 2 | header length = offset of the first variable header (u16) |
| 10 | 4 | channels per frame (u32), the stored count (sum of sparse ranges when sparse) |
| 14 | 4 | frame count (u32) |
| 18 | 1 | step time in ms (u8; 25 = 40 fps, 50 = 20 fps) |
| 19 | 1 | flags (0) |
| 20 | 1 | bits 0–3: compression (0 none, 1 zstd, 2 zlib); bits 4–7: upper 4 bits of the block count (v2.1+) |
| 21 | 1 | lower 8 bits of the compression block count (12 bits total with v2.1) |
| 22 | 1 | number of sparse ranges (0 = none; 255 = see `SR` header in v2.3+) |
| 23 | 1 | flags (0) |
| 24 | 8 | unique id (u64; typically a creation timestamp in µs) |
| 32 | 8·B | compression block index: `{ first_frame: u32, length_bytes: u32 }` × B |
| … | 6·R | sparse ranges: `{ start_channel: u24, channel_count: u24 }` × R (0-based start) |
| … | … | variable headers until `header length` … `channel data offset` |

**Variable headers:** `{ len: u16, code: [u8; 2], data: [u8; len − 4] }`. VERIFY whether `len` includes the 4-byte prefix. FPP and xLights code suggest it does; the parser accepts both by checking which interpretation lands exactly on the data offset. Known codes:

| Code | Meaning |
|---|---|
| `mf` | media filename (NUL-terminated) |
| `sp` | sequence producer (NUL-terminated), e.g. `"xLights macOS 2024.10"` |
| `eS` | effect sequence (xLights): only its own models' channels are present; FPP suppresses missing-output warnings |
| `ED` | extended data (v2.2+): `{ code: [u8;2], offset: u64, length: u32 }` pointing past the channel data (header is capped at 65,535 bytes) |
| `SR` | full sparse range table when > 255 ranges (v2.3+), usually via `ED` |

**v1 header (28 bytes):** same first 20 bytes, with major version 1 and a fixed header length of 28. Offsets 20–21 hold the universe count, 22–23 the universe size, 24 gamma and 25 colour encoding, all ignored. There is no compression and no sparse data. Frames are uncompressed `channels × frames` bytes at the data offset.

**Compressed data:** blocks are stored consecutively from the data offset. Each block compresses independently, holds whole frames `[first_frame, next.first_frame)`, and decompresses to `frames × channels` bytes. Readers tolerate trailing zero-length index entries and a final block whose frame range ends at `frame_count` (VERIFY xLights' practice of a short first block, e.g. 10 frames, for fast start).

### 13.2 Reader

```rust
pub struct FseqFile {
    pub version: (u8, u8),
    pub channels: u32,               // stored channels per frame
    pub frames: u32,
    pub step_ms: u8,
    pub compression: Compression,    // None | Zstd | Zlib
    pub blocks: Vec<BlockIdx>,       // { first_frame, offset, len }
    pub sparse: Vec<SparseRange>,    // { start: u32, count: u32 } — empty = dense from channel 0
    pub vars: Vec<VarHeader>,        // code + bytes (preserved)
    pub unique_id: u64,
    pub media: Option<String>,       // from mf
    pub producer: Option<String>,    // from sp
}
pub trait FrameSource { fn read_frame(&mut self, n: u32, out: &mut [u8]) -> Result<(), FseqError>; }
```

* **Validation** (fuzzed): sizes overflow-checked, `channels ≤ 16 Mi` (setting), `frames × channels` uncompressed ≤ the available disk-backed budget (not RAM), block offsets inside the file and monotonic, `first_frame` strictly increasing, decompressed size == frames × channels (else `E0702` corrupt block → that block's frames read as black with a diagnostic; the rest still play).
* Random access: a block LRU cache (default 4 blocks). zstd via `zstd` crate (libzstd), zlib via `flate2`.

### 13.3 Import modes

| Mode | Use | Result in the project |
|---|---|---|
| **Pixel mode** (default) | play an xLights/FPP sequence on our stage, mixable with our content | a `Clip` whose graph is a single `lux.media.seq@1` node (asset = the `.fseq`, `channel_map` built per §13.4), placed on a new track at 0 with `Warp::Free{1.0}` and length = frames × step; the `mf` media is imported as `AudioReference` if found next to the file |
| **Raw channel mode** (M6, needs 04) | bit-exact replay (e.g. DMX fixtures, non-pixel channels, gamma already baked) | the same clip but with the node's output routed to a 04 channel overlay (`ChannelOverlay` in `EncodedBuffers`, bypassing the colour pipeline for the mapped channels) |
| **Analyse only** | extract timing only | markers at frame boundaries of significant change (scene detection), no clip |

### 13.4 Channel → pixel mapping

FSEQ data is absolute channels. The mapping uses, in order of preference:

1. **xLights layout import** (03 §14.2): `ImportOrigin` gives each imported prop its absolute xLights start channel and channel count (with `StartChannel` forms resolved). 03 provides `XlightsChannelMap { runs: Vec<(PropId, abs_start_ch0: u32, channels: u32, order: ColorOrder, channels_per_node: u8)> }` **(03 to confirm: helper next to `ModelNameMap`)**.
2. **Our own export layout**: an FSEQ we exported carries an `ED`/custom variable header `Lx` with our `SeqChannelMap` digest. When it matches the current project, the reverse of `OutputPlan::channel_map()` (04) is used.
3. **Manual**: a mapping table edited in Studio (start channel per prop).

```rust
pub struct SeqChannelMap {                     // compiled → RT table in the node's program
    pub runs: Vec<SeqRun>,
}
#[derive(Copy, Clone)]
pub struct SeqRun {
    pub seq_ch: u32,                           // first channel in the *stored* (sparse-compacted) frame
    pub pixels: u32,                           // pixel count
    pub pixel_start: u32,                      // PixelTable index (emitter order, 03)
    pub pixel_step: i32,                       // ±1 (reverse)
    pub cpp: u8,                               // channels per pixel (1 single colour, 3 RGB, 4 RGBW)
    pub order: [u8; 4],                        // byte index of R,G,B,W in the stored group
}
```

Decode transfer `SeqDecodeCurve`: `Linear` (default; bytes / 255 is linear light, which round-trips with 04's default linear output curve, Q-04-2), `Gamma(γ)` (for sequences authored for gamma-less controllers to be viewed as perceptual), or `Lut(AssetId)`. Single-colour props use the prop's colour (03 `ColorModel::Single`).

### 13.5 `lux.media.seq@1` node (02 catalogue addition; implementation in `lux-seq`)

| Port/param | Type | Notes |
|---|---|---|
| out | `Frame` | pixels outside the map are transparent (α = 0), so the sequence layers over other tracks |
| `asset` | asset (structural) | FSEQ asset |
| `map` | structural | `SeqChannelMap` id (stored in the clip's graph node params as a compact run list) |
| `curve` | enum | §13.4 |
| `frame_offset` | Int | additional offset |
| `on_lost` | enum | `Hold` (default) / `Black` |
| sync | — | always clip time: `frame = floor(clip_t × 1000 / step_ms) + frame_offset` (no interpolation; nearest-frame, crossfade optional `interp: bool` M6) |

**Runtime:** a prefetch Worker per active sequence decompresses blocks around the playhead into a ring of decoded frames (stored-channel bytes). It holds 2 s ahead and 0.5 s behind, preallocated. The RT node reads frame `n` if present. Otherwise it applies `on_lost`, increments a counter, and pushes a seek request into a latest-wins `seq_req` atomic (frame number + generation). The node never blocks. The byte → Frame gather uses a 256-entry LUT per curve. On the GPU backend the stored frame bytes are uploaded per frame (≤ the channel count; 300 KB for 100k RGB pixels) through 02's upload ring.

### 13.6 Export

```rust
pub struct FseqExportOpts {
    pub range: (f64, f64),                     // song secs
    pub step_ms: u8,                           // 25 (40 fps) default; 50; 10–100 allowed
    pub channel_space: ChannelSpace,
    pub compression: Compression,              // Zstd (default, level 3) | Zlib (level 6) | None
    pub version: FseqWriteVersion,             // V2_0 (default; ≤255 blocks, ≤255 sparse ranges) | V2_1 (≤4095 blocks) | V1 (uncompressed legacy)
    pub sparse: bool,                          // only patched channel ranges (merged when gap < 64 channels)
    pub media_name: Option<String>,            // mf header (basename of audio reference by default)
    pub deterministic_id: bool,                // unique id = first 8 bytes of sha256(settings ‖ project digest) instead of timestamp
    pub effect_sequence: bool,                 // write eS header (partial-channel sequence)
}
pub enum ChannelSpace {
    ProjectPatch,                              // absolute channels from OutputPlan::channel_map() (04), FPP config co-exported by 03 `fpp_channel_outputs`
    XlightsCompatible,                         // channel numbering of the imported xLights networks (only if the stage came from xLights and is unchanged in patching; else E0711)
    Selection(SelectionExpr),                  // only the selected props, sparse
}
```

Writer algorithm:

```text
frames = ceil((range.1 − range.0) × 1000 / step_ms)
blocks: first block = min(10, frames) frames; subsequent blocks of F frames where F = max(1, floor(1 MiB / channels)),
        increased until block_count ≤ 255 (V2_0) / 4095 (V2_1)
header written with placeholders → stream frames from the offline renderer (§15) → compress each block on a Worker pool (bounded queue, ordered reassembly)
→ append compressed blocks → seek back, write block index (exact lengths) → fsync → atomic rename *.fseq.tmp → *.fseq
```

Channel byte values are exactly what our Output would send: they come after the colour pipeline (04 `ColorPipeline::run`) with dithering forced **off** and power limiting **as configured** (default on, matching what the live show would do).

**Interop tests:** byte-compare headers against FPP's reader (`fsequtils` / FPP Docker image, VERIFY availability), and play our exports in xLights (manual QA checklist per release).

---

## 14. xLights `.xsq` import

### 14.1 Format overview (VERIFY all element and attribute names against current xLights source `xLights/sequencer/SequenceElements.cpp`, `xLightsXmlFile.cpp`, and sample files 2021–2026)

```xml
<xsequence BaseChannel="0" ChanCtrlBasic="0" ChanCtrlColor="0" FixedPointTiming="1" ModelBlending="true">
  <head>
    <version>2024.x</version><author/><song/><artist/><album/>
    <mediaFile>/path/song.mp3</mediaFile>
    <sequenceTiming>25 ms</sequenceTiming>
    <sequenceType>Media</sequenceType>          <!-- Media | Animation -->
    <sequenceDuration>215.000</sequenceDuration>
  </head>
  <ColorPalettes><ColorPalette>C_BUTTON_Palette1=#FF0000,C_CHECKBOX_Palette1=1,...</ColorPalette></ColorPalettes>
  <EffectDB><Effect>E_SLIDER_Bars_BarCount=3,E_CHOICE_Bars_Direction=up,...</Effect></EffectDB>
  <DisplayElements>
    <Element collapsed="0" type="timing" name="Beats" visible="1" active="1"/>
    <Element collapsed="0" type="model" name="Arch 1" visible="1"/>
  </DisplayElements>
  <ElementEffects>
    <Element type="timing" name="Beats">
      <EffectLayer><Effect label="1" startTime="0" endTime="500"/></EffectLayer>
    </Element>
    <Element type="model" name="Arch 1">
      <EffectLayer>
        <Effect ref="0" name="Bars" selected="0" startTime="1000" endTime="3000" palette="0"/>
      </EffectLayer>
      <SubModelEffectLayer name="Left">…</SubModelEffectLayer>   <!-- submodels; also strand/node layers -->
    </Element>
  </ElementEffects>
  <DataLayers>…</DataLayers>
</xsequence>
```

Times are in ms (`FixedPointTiming="1"`). Effect settings are comma-separated `KEY=VALUE` strings in `EffectDB`, referenced by index (`ref`), with palettes referenced likewise. Value strings may contain value curves (`Active=TRUE|Id=...|Type=Ramp|Min=...|Max=...`), all VERIFY.

### 14.2 Strategy

| Layer | M4 (baked) | M6 (partial translation) |
|---|---|---|
| Media | `mediaFile` → `AudioReference` (relinked by filename search next to the `.xsq`) | same |
| Timing tracks | each `type="timing"` element → **markers** (one `MarkerKind::Hit` per effect, labelled) for tracks with ≤ 2,000 marks; a beat-like track (regular spacing, CV of intervals < 5 %) also offers **tempo-map fitting** (§14.4) | + phoneme/lyric tracks (`label` words) → markers with `kind=Section` per phrase |
| Model effects | **bake**: import the matching `.fseq` (same basename, or the user picks; or "Render in xLights first" instruction) via §13 Pixel mode → one sequence clip on one track, or **split per model group**: one track per top-level model group with `Selection`-masked copies of the sequence (for mixing individual groups) | translate a whitelist of effects to our graphs: `On`, `Off`, `Color Wash`, `Fade` (via On with value curve), `Bars`, `Butterfly`, `Twinkle`, `Shimmer`, `Single Strand` (chase), `Spirals`, `Marquee`, `Pictures` (image asset), `Video` (video asset), `Text` (best-effort). Each becomes a timeline clip on a track per xLights model/group with a library graph from `content/library/xlights-compat/*`, with params mapped from `EffectDB` keys; untranslatable effects stay baked (hybrid: a per-model sequence clip masked to that model) |
| Model names → props | via 03 `ModelNameMap` (xLights model/group/submodel name → `PropId`/`GroupId`/`SubPropId`); unmatched → report | same |
| Layer blending (`ModelBlending`, layer mix modes) | n/a (baked) | layer → stacked clips on sub-tracks with blend modes (best-effort mapping; VERIFY xLights mix types list) |
| Value curves | n/a | → automation lanes / clip envelopes (Ramp, Ramp Up/Down, Sine, Parabolic, Saw Tooth, Square, Flat, Custom points: VERIFY list) |

**Why bake first:** xLights effects are defined by C++ render code, and their visual output depends on buffer styles, transitions, value curves, per-version quirks and render settings. Exact parity by translation is a moving target. The FSEQ is the ground truth that FPP already plays, so baking gives a bit-faithful import on day one. Translation (M6) is for editability, and the import report states which effects were translated and which were baked.

### 14.3 Import job

```text
1. parse .xsq (quick-xml streaming; limits: 256 MiB, depth 64; unknown elements preserved in ImportOrigin.raw for diagnostics only)
2. resolve media; resolve model names via ModelNameMap (requires the stage to contain the xLights layout: if missing → offer to import xlights_rgbeffects.xml first)
3. locate .fseq; validate frame step == sequenceTiming and duration ± 1 frame; channel count compatible with XlightsChannelMap (W0721 if not)
4. build ImportPlan (dry-run report: tracks/clips/markers to create, unmatched models, untranslated effects) → user confirms (07/08)
5. apply as ONE CommandEnvelope (undoable): Asset::Register (fseq, media), Session/Mixer commands (05: create track(s), clip(s)), Arrangement commands (PlaceClip, AddMarker, SetTempoPoints, SetAudioReference)
```

### 14.4 Tempo-map fitting from a timing track or analysis

Input: beat times `b_i` (from an xLights "Beats" track or 08 analysis). Output: tempo points with `Step` or `LinearBeats` ramps such that beat `i` lands at `b_i` within 5 ms.

```text
fit: iterate beats; maintain current segment bpm = 60 / median(interval over window of 8)
     start a new tempo point when the predicted position of the next beat errs > 5 ms
     optional ramp detection: if bpm changes monotonically over ≥ 8 beats, emit LinearBeats
downbeats (if provided) set meter (4/4 default; 3/4 if downbeat spacing = 3 beats consistently)
```

The result is shown as a preview and applied as `SetTempoPoints` + `SetMeters` (one undo entry).

---

## 15. Offline rendering (FSEQ, video, image sequences)

### 15.1 Job model

```rust
pub struct OfflineRenderJob {
    pub id: Ulid,
    pub doc: Document,                         // O(1) snapshot at job start (01 imbl); edits during the job do not affect it
    pub range: (f64, f64),                     // song secs
    pub fps: OfflineRate,                      // FromStep(step_ms) | Hz(f64)
    pub backend: RenderBackendKind,            // Cpu (default, deterministic) | Gpu
    pub targets: Vec<OfflineTarget>,
    pub audio_features: OfflineAudio,          // FromReferenceAnalysis (default) | Silence
    pub live_state: LiveStatePolicy,           // DocOnly (default: ignore current live overrides) | CaptureCurrent (bake current live values as constants)
    pub session: SessionPolicy,                // ArrangementOnly (default) | IncludePlayingSession (snapshot current session clips as if launched at range.0)
}
pub enum OfflineTarget {
    Fseq { path: PathBuf, opts: FseqExportOpts },
    Video { path: PathBuf, view: VideoView, size: (u32, u32), codec: VideoCodec, mux_audio: bool },
    ImageSeq { dir: PathBuf, view: VideoView, format: ImgFormat /* Png16 | Png8 | Exr */ },
    LayoutFrames { path: PathBuf },            // raw linear Frame dumps (.lxframes) for golden tests and 08 training data
}
pub enum VideoView { Surface(SurfaceId), Canvas(CanvasId), StageSplat { camera: SplatCamera } }
pub enum VideoCodec { H264Crf(u8), ProRes422Hq, Hevc, PngInMov }
```

### 15.2 Execution

```text
Worker thread (priority low; never the live Render thread):
  show = compiler.compile_offline(&job.doc, backend)      // separate CompiledShow; same compiler code; offline flags:
                                                          //   no MappingTable, no live inputs, dithering off, readback off
  rt   = RtState::new(&show); clock = VirtualClock::new(0)
  transport: source = Internal, pos = range.0, playing
  for i in 0..N:
      t = i / fps; clock.set(t)
      tick_core(&show, &mut rt, frame_time = t)           // the same `RenderCore::tick` used by the live Render thread (01 §8.1 steps 0–7, incl. 1a–1c)
      audio features: from analysis asset at song time (interpolated) → AudioFeatures
      for target: emit (FSEQ channel bytes via channel map; video frame via surface/canvas/splat; frames)
      progress every 1 %; cancellation flag checked per frame
```

* **Determinism:** the CPU backend with `deterministic = true` (02 must guarantee order-independent reductions and seeded randomness: `GraphSettings.seed` mixed with node ids, frame-indexed rather than wall-clock RNG). Two runs produce byte-identical FSEQ (test I-06-5). The GPU backend is "visually identical", not bit-identical.
* **Speed:** target ≥ 4× real time for a 100k-pixel show on desktop CPU. Rendering is pipelined: render frame `i`, compress block `j` in parallel on the Worker pool.
* **Isolation:** the job owns its own state store, so the live show is never disturbed. The job yields CPU under load: if the live Render overrun rate rises, the job pauses (Supervisor hint).
* **Video encode:** frames are piped as raw RGBA16/RGB24 to an **`ffmpeg` subprocess** (found on `PATH` or configured), with the audio reference passed as a second input for muxing. The subprocess keeps the LGPL/GPL boundary clean and avoids linking. Without ffmpeg, `ImageSeq` (PNG via the `png` crate) is always available.
* **StageSplat view:** an engine-side 2D/orthographic or simple perspective point-sprite renderer (CPU or wgpu) with Gaussian glow and tone mapping. It is for previews and social clips, not the Studio's 3D beauty render. Rendering through Studio's three.js preview is an open question (Q-06-12).

---

## 16. Project file format

### 16.1 Directory layout (refines spine §12; SC-06-5 as amended by ERRATA E18)

This section is the **single authority** for project files and their schema tags (ERRATA E18). Other specs (03 §19, 04, 05 §23) supply the content and version of their kinds and adopt the tags listed here. A tag written `@1` below is shorthand for `@1.x.y`. Files always carry the full `MAJOR.MINOR.PATCH` (F-1).

```
show.lux/
  project.json                          luxgraph/project@1        identity, metadata, settings, extensions
  stage/                                (03 §19 owns the content split; 04 owns three schemas)
    stage.json                          luxgraph/stage@1          settings, emitter_order, canvas_order, controller_order, assemblies, views
    props.json                          luxgraph/props@1
    fixtures.json                       luxgraph/fixtures@1
    groups.json                         luxgraph/groups@1
    canvases.json                       luxgraph/canvases@1
    surfaces.json                       luxgraph/surfaces@1
    controllers.json                    luxgraph/controllers@1    controllers, ports, runs, embedded output_doc ControllerOutput/PortOutput (04 field schemas)
    scenery.json                        luxgraph/scenery@1
    power.json                          luxgraph/power@1          (04 schema: PowerModel)
    color_profiles.json                 luxgraph/color-profiles@1 (04 schema)
    ic_overrides.json                   luxgraph/ic-db@1          (04 schema, merged by id over the built-in IC database)
  content/
    graphs/<GraphId>.json               luxgraph/graph@1          (02) one file per graph
    library/<LibraryGraphId>/<semver>.json   luxgraph/graph@1     (02) pinned copies of linked library graphs (portable projects)
  performance/
    mixer.json                          luxgraph/mixer@1          (05) tracks, track_order, buses, master, crossfader assignment, session settings
    clips/<ClipId>.json                 luxgraph/clip@1           (05 + 06 envelopes) one file per clip
    scenes.json                         luxgraph/scenes@1         (05)
    cues.json                           luxgraph/cues@1           (05) cue lists (SC-05-5)
    arrangement/
      arrangement.json                  luxgraph/arrangement@1    tempo, meters, markers, regions, end, timecode, record settings, audio ref
      tracks/<TrackId>.json             luxgraph/track-lane@1     TlClips + automation lanes of one track
      groups/<LaneGroupId>.json         luxgraph/lane-group@1     global automation (master, buses, macros, outputs, …)
  mappings/
    modulators.json                     luxgraph/modulators@1     (05)
    macros.json                         luxgraph/macros@1         (05)
    mappings.json                       luxgraph/mappings@1       (05) input mappings
    routes.json                         luxgraph/routes@1         (05) modulation routes (SC-05-5)
    profiles/<name>.json                luxgraph/controller-profile@1   (05) user-overridden controller profiles
  assets/
    index.json                          luxgraph/assets@1         AssetId → AssetRef (sha256, kind, name, size, storage, meta)
    blobs/sha256/<h[0..2]>/<h>.<ext>    immutable, write-once content-addressed files
    .incoming/                          transient (import staging; cleaned at open)
  .cache/                               regenerable: waveform peaks, thumbnails, decoded automation, compiled shader cache  (gitignored)
  .autosave/                            snapshots, journal, takes, runtime.json, clean marker, saving marker  (gitignored)
  .backup/                              pre-migration backups (gitignored by default)
  .user/                                OPTIONAL, never part of the Document (see below; gitignored)
  .gitignore  .gitattributes            generated on first save when `settings.vcs_files = true` (default true)
```

There is no single `luxgraph/performance` or `luxgraph/mappings` umbrella kind: every file above carries its own per-file tag.

**`.user/` (ERRATA E18, SC-07-2):** the directory is optional and is not part of the Document. The engine never loads it, never journals it, never compiles from it and excludes it from zips, templates and digests. Per-user presentation state (panel layout, viewport, camera, zoom) is client-local by default (07 SC-07-2). 07 decides whether a client stores anything in `.user/`; the engine only reserves the name and preserves the directory untouched.

**Rules**

| Rule | Statement |
|---|---|
| F-1 | Every JSON file has `"schema": "luxgraph/<kind>@<MAJOR.MINOR.PATCH>"` as its **first** key (spine §12). |
| F-2 | Cross-file references are **ULIDs only**. File paths derive from IDs (or the asset hash). Names are display-only. Renaming never renames files. |
| F-3 | One file per entity for collections that grow large or are edited independently (graphs, clips, track lanes, lane groups). Small collections live in one file (scenes, mappings). |
| F-4 | A file's name and its contained `id` must agree. On mismatch, the content id wins, the file is renamed at the next save, and `W0801` is raised. |
| F-5 | Files not listed by any kind and not in the reserved dot-directories are preserved untouched (user READMEs, notes) and reported once (`I0802`). |
| F-6 | No volatile data in versioned files: no `modified` timestamps, no `rev`, no runtime state, no view state. |
| F-7 | Orphan entity files (a clip file whose id is not referenced from `mixer.json` or any slot or lane) are loaded into the clip pool, not dropped. Orphan graph files load as unreferenced graphs. |

### 16.2 Kinds owned by 06

| Kind | File | Version at M4 |
|---|---|---|
| `luxgraph/project` | `project.json` | 1.0.0 |
| `luxgraph/arrangement` | `performance/arrangement/arrangement.json` | 1.0.0 |
| `luxgraph/track-lane` | `performance/arrangement/tracks/*.json` | 1.0.0 |
| `luxgraph/lane-group` | `performance/arrangement/groups/*.json` | 1.0.0 |
| `luxgraph/assets` | `assets/index.json` | 1.0.0 |
| `luxgraph/autosave-snapshot` | `.autosave/snap-*/snapshot.json` | 1.0.0 |
| `luxgraph/journal` | `.autosave/journal-*.ndjson` header line | 1.0.0 |
| `luxgraph/take` | `.autosave/take-*.ndjson` header line | 1.0.0 |
| `luxgraph/runtime-state` | `.autosave/runtime.json` (fields: 01 §16.7 + §19.6) | 1.0.0 |
| `luxgraph/undo-history` | `.autosave/history.ndjson` header | 1.0.0 |
| `luxgraph/template` | `template.json` (templates only) | 1.0.0 |
| `luxgraph/package` | `package.json` inside `.luxpkg` | 1.0.0 |
| `luxgraph/lxauto` (binary) | `.lxauto` assets | 1 (magic version byte) |

Other kinds (the `stage/` kinds, graph, mixer, clip, scenes, cues, modulators, macros, mappings, routes, controller-profile, power, color-profiles, ic-db) are versioned by their owning spec, use the tags of §16.1, and are migrated through our framework (§17).

### 16.3 `project.json`

```json
{
  "schema": "luxgraph/project@1.0.0",
  "id": "01JD8V7Q9H2N4K6M8P0R2T4V6X",
  "name": "Holiday 2026",
  "description": "",
  "author": "",
  "created": "2026-11-02T18:00:00Z",
  "app": { "name": "luxgraph", "min_version": "0.4.0", "saved_by": "0.4.2" },
  "kinds": {
    "luxgraph/arrangement": "1.0.0", "luxgraph/clip": "1.1.0", "luxgraph/graph": "1.2.0",
    "luxgraph/mixer": "1.0.0", "luxgraph/stage": "1.0.0", "luxgraph/track-lane": "1.0.0"
  },
  "settings": {
    "render_hz": 60,
    "timeline_mode": "Musical",
    "arrangement_stop": "StopClips",
    "av_offset_ms": 0, "light_latency_ms": 10,
    "fpp_sequence_name": "holiday2026",
    "launch_quantize": "1bar",
    "persist_undo": false,
    "vcs_files": true
  },
  "extensions": {}
}
```

* `app.saved_by` changes only when a different app version saves (git noise is limited to upgrades). `app.min_version` is the oldest app version that can open the file: the maximum over kinds of the first app version that supports that kind version. Older apps refuse with a precise message.
* `kinds` lists the kind versions written in this save. It is informational (each file carries its own tag) but lets older apps refuse early without parsing every file.
* `created` is set once. There is no `modified` field (F-6). Modification times live in the OS and VCS.

### 16.4 `arrangement.json` and `tracks/<TrackId>.json` examples

```json
{
  "schema": "luxgraph/arrangement@1.0.0",
  "tempo": {
    "points": [ { "tick": 0, "bpm": 128.0, "ramp": "Step" }, { "tick": 245760, "bpm": 132.0, "ramp": "LinearBeats" }, { "tick": 261120, "bpm": 140.0, "ramp": "Step" } ],
    "meters": [ { "bar": 0, "num": 4, "den": 4 } ]
  },
  "markers": {
    "01JD8W0000AAAAAAAAAAAAAAAA": { "name": "Intro", "pos": 0, "base": "Beats", "kind": "Section", "actions": [] },
    "01JD8W0000BBBBBBBBBBBBBBBB": { "name": "End", "pos": 368640, "base": "Beats", "kind": "Cue", "actions": [ { "LoopBackTo": { "marker": "01JD8W0000AAAAAAAAAAAAAAAA", "count": null } } ] }
  },
  "audio": { "asset": "01JD8V9AUDIO0000000000000", "start": 0, "gain_db": 0.0, "muted": false, "output": null, "clock_master": true, "analysis": null },
  "loop_region": null, "punch": null, "loop_enabled": false, "punch_enabled": false,
  "end": { "at": null, "action": "Stop" },
  "timecode": { "chase": null, "generate": [], "offset": { "h": 1, "m": 0, "s": 0, "f": 0, "rate": "Fps25" }, "rate": "Fps25" },
  "record": { "clip_mode": "Replace", "auto_mode": "Touch", "midi_auto_mode": "Latch", "thin_tolerance": 0.002, "min_point_spacing_ms": 16.667, "preroll_bars": 1, "count_in_bars": 0, "record_crossfader": true, "record_scene_markers": false }
}
```

```json
{
  "schema": "luxgraph/track-lane@1.0.0",
  "track": "01JD8V7TRACK00000000000001",
  "base": "Beats",
  "clips": {
    "01JD8X00000000000000000001": {
      "clip": "01JD8V7CLIP000000000000001", "start": 0, "length": 61440,
      "offset": { "Beats": 0 }, "looping": { "start": { "Beats": 0 }, "end": { "Beats": 15360 } },
      "warp": { "Beats": { "rate": 1.0 } }, "fade_in": null, "fade_out": { "len": 1920, "curve": "EqualPower" },
      "muted": false, "name": null, "color": null, "gain": 1.0
    }
  },
  "automation": {
    "01JD8Y00000000000000000001": {
      "target": "/tracks/01JD8V7TRACK00000000000001/mixer/opacity",
      "kind": "Scalar", "enabled": true, "base": null, "color": null, "height": null,
      "points": { "Inline": [
        { "t": 0,     "v": 0.0, "curve": { "c": "Linear" } },
        { "t": 7680,  "v": 1.0, "curve": { "c": "Bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 } },
        { "t": 15360, "v": 0.6, "curve": { "c": "Hold" } }
      ] }
    }
  },
  "lane_order": [ "01JD8Y00000000000000000001" ]
}
```

### 16.5 JSON Schemas

Each kind has a JSON Schema generated by `schemars` from the Rust types and published as `docs/schema/<kind>-<major>.json` (spine §4). The schema `$id` is `https://luxgraph.dev/schema/<kind>/<major>.json` (placeholder domain). Rust types are the source of truth. CI checks that the committed schemas equal the generated ones (`cargo xtask schema --check`).

### 16.6 Canonical serialization (`lux-model::canon`)

Deterministic output is required for git-friendliness, change detection and collaboration (K13).

| Rule | Statement |
|---|---|
| C-1 | UTF-8, no BOM, LF line endings, 2-space indent, a trailing newline at EOF. |
| C-2 | Object key order: struct fields in **declaration order** (serde). Map keys (`IdMap`, `BTreeMap`, `IndexMap`) are sorted by key. ULIDs sort by creation time, so new entities append at the end and diffs stay local. `HashMap`/`HashSet` are **forbidden** in persisted types (CI lint `clippy::disallowed_types` in persisted modules, plus a property test that serializes twice with different hash seeds and compares). |
| C-3 | 02's `IndexMap` order (insertion order for nodes and edges) is preserved as stored. It is semantically meaningful there as a stable display order. |
| C-4 | Floats: `f32` printed with `ryu` **as f32** (shortest round-trip for f32, so `0.3` stays `0.3`, not `0.30000001192092896`). `f64` printed with `ryu` f64. `-0.0` is normalized to `0`. NaN/±Inf are rejected at save with `E0803` (D4 should prevent them; this is a backstop). Integral floats print as `1.0`, never `1`, so the type is evident. |
| C-5 | Integers that may exceed 2^53 (ticks, µs, u64 ids) are written as JSON numbers. Readers must use exact integer parsing (`serde_json` with `arbitrary_precision` off is fine for i64). The JS/TS side uses `bigint`-safe parsing for these fields (specta/ts-rs annotation `#[ts(type = "bigint")]` or string). VERIFY the TS generation path. Decision: ticks stay below 2^53 for 4,000 hours at 960 PPQ/600 BPM, so plain numbers are safe in practice. µs stay below 2^53 for 285 years. Plain numbers are fine. |
| C-6 | Defaults: a field is omitted only if it carries `#[serde(default, skip_serializing_if = "is_default")]`, and only when its default is **fixed for the kind's major version**. Changing a default requires a minor-version migration that materializes the old default into files that omitted it. |
| C-7 | Arrays of scalars (points, positions, colours) print inline when ≤ 120 columns, otherwise one element per line. Arrays of objects always print one element per line. Custom pretty printer: `canon::to_writer(&T)`. |
| C-8 | Strings are written as-is (no Unicode normalization), with minimal escaping (`"`, `\`, control chars) and non-ASCII kept literal. |
| C-9 | The digest of a file is `sha256(canonical bytes)`. The digest of a project is `sha256` over the sorted `(relative_path, file_digest)` list of versioned files. It is used for change detection (skip rewriting unchanged files, preserving mtimes and keeping git quiet) and for undo-history validity (§19.7). |

Property: `canon(deserialize(canon(x))) == canon(x)` for all generated documents (P-C1), which extends 01's D5.

### 16.7 Assets (content-addressed)

```rust
// lux-model::asset
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub struct AssetRef {
    pub id: AssetId,                    // ULID handle used by references (01 §5.1)
    pub sha256: Sha256,                 // lowercase hex in JSON
    pub kind: AssetKind,                // Image | Video | Audio | Shader | Wasm | Isf | Fseq | Points | Mesh | Gdtf | Lut | AutoPoints | Font | Other
    pub name: String,                   // original file name (display, export)
    pub ext: String,                    // lowercase, no dot, used in blob path
    pub size: u64,
    pub mime: Option<String>,
    pub storage: AssetStorage,
    pub meta: AssetMeta,                // kind-specific: dimensions, duration, sample rate, frame count, codec…
    pub source: Option<AssetSource>,    // provenance: Import{path_hint}, Library{pkg, item}, Generated{by: "08:…"}
}
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub enum AssetStorage {
    Embedded,                                           // blob under assets/blobs/
    External { path_hint: String, quick_id: QuickId },  // large media referenced in place (§16.9)
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct QuickId { pub size: u64, pub head_tail_sha256: Sha256 }  // sha256(first 16 MiB ‖ last 16 MiB ‖ size_le)

pub trait AssetStore: Send + Sync {
    fn import(&self, src: &mut dyn std::io::Read, name: &str, kind: AssetKind) -> Result<AssetRef, AssetError>;  // streaming hash
    fn import_external(&self, path: &Path, kind: AssetKind) -> Result<AssetRef, AssetError>;
    fn open(&self, a: &AssetRef) -> Result<AssetReader, AssetError>;  // mmap-able when possible
    fn local_path(&self, a: &AssetRef) -> Option<PathBuf>;            // for decoders that want a path (ffmpeg, symphonia)
    fn verify(&self, a: &AssetRef, mode: VerifyMode /* Quick | Full */) -> Result<(), AssetError>;
    fn relink(&self, a: &AssetRef, search: &[PathBuf]) -> Result<Option<PathBuf>, AssetError>;
    fn gc(&self, live: &HashSet<Sha256>, policy: GcPolicy) -> Result<GcReport, AssetError>;
}
```

**Import algorithm:** stream into `assets/.incoming/<ulid>.part` while hashing (sha256, ~1.5 GB/s with SHA-NI). Then: if `blobs/sha256/ab/<hash>.<ext>` exists, delete the part (dedupe); else `fsync` + rename into place. Mark the blob read-only (best effort). The `Asset::Register` command adds the `AssetRef`. A blob written but not registered (a crash between the steps) is GC-eligible.

**Immutability:** blobs are never modified. "Edit shader" creates a new blob and a new `AssetRef` hash via `Relink` (inverse = old hash). Undo therefore works, and autosave snapshots never copy assets: they reference hashes that stay on disk.

**GC policy:** a blob is deletable only if it is not referenced by (a) the current Document, (b) any undo/redo entry (`UndoLog::referenced_hashes()`), (c) any of the retained autosave snapshots or journals, and (d) it is older than 7 days. Deletion is explicit (`project.collect_garbage`) or runs at save with `gc_on_save = true`. Deleted blobs go to the OS trash when available.

**Hash choice (SC-06-6, extended by ERRATA E17):** sha256 everywhere a content hash is persisted (01 §5.1, 03 `.lxpts`, 02 `LibraryVersion.content_hash: Sha256`). This includes **user node type names** stored in graph JSON: they are named after the asset's sha256 `AssetRef` (`user.shader:<sha256>`, 02 §5.1), not a blake3 hash. Blake3 is allowed only for non-persisted cache keys (pipeline cache, wasm module cache, in-memory caches) and for deterministically derived IDs that are never stored as content hashes (02's derived inner `NodeId`s, migration-derived entity IDs in §17.2).

### 16.8 Dense automation: `.lxauto` binary

Lanes with > 2,048 points use `PointStore::Asset`. Little-endian:

```
offset size  field
0      8     magic "LXAUTO\0\1"
8      4     u32 count
12     1     u8 dims (1..4)
13     1     u8 time_base (0 Beats-ticks, 1 Micros)
14     2     reserved 0
16     n·(8 + 4·dims + 1 + 16)  per point: i64 t; f32 v[dims]; u8 curve tag (0 Hold,1 Linear,2 Power,3 Bezier,4 Smooth); f32 params[4] (k / x1,y1,x2,y2; zero otherwise)
```

Content-addressed like any asset. A lane edit writes a new blob (old blobs are kept for undo, then GC'd). Rationale: a 2-hour recorded fader lane at 60 Hz before thinning is 432,000 points, about 15 MB of JSON. After thinning it is usually < 5,000 points, so the asset path is uncommon.

### 16.9 Large assets

| Size | Default storage | Behaviour |
|---|---|---|
| ≤ 256 MiB | `Embedded` (copied into the project) | portable |
| > 256 MiB (video, long multitrack audio) | prompt: `External` (recommended) or embed | `External`: referenced in place via `path_hint` (relative to the project if inside its parent tree, else absolute) + `QuickId`. A full sha256 is computed in the background and stored when done |

* **Collect & save** (`project.collect`) converts all External assets to Embedded (copy plus verify), for archiving and moving to an SBC.
* **Missing externals:** relink by `QuickId` search in user-chosen folders (and automatically in the project's parent directory and the last known folder). Until relinked, media nodes output black/placeholder (02 `on_lost`) with diagnostic `W0811`.
* **Git:** the generated `.gitattributes` marks `assets/blobs/**` as `binary` and, when `git lfs` is detected, offers `filter=lfs diff=lfs merge=lfs` for the blob tree. JSON files get `text eol=lf`.

### 16.10 Zip packaging (`.lux` as a file)

* A `show.lux` path may be a **directory** or a **zip file** (spine §12). Detection: `stat` (dir) or ZIP magic `PK\x03\x04`.
* **Opening a zip:** the archive is extracted into a working directory `<cache_dir>/projects/<project_id>/<ulid>/`, and the project is then handled as a directory project. Autosave lives inside the working directory. **Saving** writes the working directory, then builds a new zip at `show.lux.tmp-<ulid>` and atomically renames it over the original.
* **Zip layout:** entries are relative paths with `/` separators. JSON uses Deflate, and blobs use **Stored** (already compressed media). Zip64 is used when needed. Extended timestamps are set to a fixed epoch (1980-01-01) so identical projects produce identical zips (deterministic packaging). `.autosave/`, `.cache/`, `.backup/` and `.user/` are excluded.
* **Security** (01 §15.1 threat model): reject entries with absolute paths, `..` segments, drive letters, backslashes and symlinks/devices. Enforce a total uncompressed size ≤ `max_project_bytes` (default 64 GiB), a per-entry compression ratio ≤ 200:1 for Deflate (zip bombs), ≤ 100,000 entries, and JSON files ≤ 256 MiB and depth ≤ 128 (01).
* **Export formats:** `.lux` zip (full), `.lux` zip "lite" (assets above a size threshold left External), and directory.

---

## 17. Schema versioning and migrations

### 17.1 Versions

`luxgraph/<kind>@MAJOR.MINOR.PATCH`:

| Change | Bump | Reader behaviour |
|---|---|---|
| Field added with a default / new enum variant readers can ignore | MINOR | older readers: load, preserve unknown fields in `extra` (flatten), warn `W0821 newer minor`; on save they write the **file's** (newer) tag back unchanged, since unknown fields are preserved; semantic changes from the newer version are kept as data |
| Field removed/renamed/retyped; semantics changed | MAJOR | older readers refuse the whole project with `E0822 newer major`, listing the offending kinds and versions (no partial or read-only open) |
| Doc/annotation-only | PATCH | no effect |

Unknown enum variants inside a known minor are a decode error unless the type has `#[serde(other)] Unknown` (used for open sets: `AssetKind`, `MarkerKind`, `EndAction`). `Unknown` values round-trip their raw JSON via a companion `raw` field.

### 17.2 Framework

```rust
// lux-model::migrate
pub struct SchemaTag { pub kind: KindName /* "luxgraph/graph" */, pub version: semver::Version }
impl FromStr for SchemaTag { /* "luxgraph/graph@1.2.0" */ }

pub trait FileMigration: Sync {
    fn kind(&self) -> KindName;
    fn from(&self) -> Version;          // exact major.minor this applies to
    fn to(&self) -> Version;            // next major.minor
    fn migrate(&self, v: &mut serde_json::Value, cx: &mut MigrateCx) -> Result<(), MigrateError>;
}

pub trait ProjectMigration: Sync {
    fn id(&self) -> &'static str;       // "2027-03-move-envelopes-to-clip"
    fn applies(&self, tree: &ProjectTree) -> bool;     // based on kind versions present
    fn migrate(&self, tree: &mut ProjectTree, cx: &mut MigrateCx) -> Result<(), MigrateError>;
    fn after(&self) -> &'static [&'static str];         // ordering constraints
}

pub struct ProjectTree { pub files: BTreeMap<RelPath, FileEntry> }    // parsed JSON values + raw bytes for non-JSON
pub struct FileEntry { pub tag: Option<SchemaTag>, pub value: serde_json::Value, pub dirty: bool }

pub struct MigrateCx<'a> {
    pub report: &'a mut MigrationReport,                // human-readable notes per step (shown in Studio)
    pub id_gen: &'a mut IdGen,                          // migrations may create entities (deterministic: ids derived from blake3(old id ‖ step id) → ULID-shaped)
    pub node_registry: &'a NodeRegistry,                // for 02 node-type param migrations (02 §17.2)
}

pub struct MigrationRegistry { file: Vec<&'static dyn FileMigration>, project: Vec<&'static dyn ProjectMigration> }
```

**Algorithm:**

```text
fn migrate_project(tree):
    for each file with tag: if tag.major > current_major(kind) → E0822 (refuse)
    loop:                                                     // file migrations, one step at a time
        progressed = false
        for file in tree where tag.version < current(kind):
            m = registry.file(kind, major.minor of tag) or E0823 "no migration path"
            m.migrate(&mut file.value, cx)?; file.tag.version = m.to(); set "schema" field; file.dirty = true; progressed = true
        // interleave project migrations whose `applies` became true, respecting `after`, each at most once
        for pm in registry.project in topo order where pm.applies(tree) and not applied: pm.migrate(tree, cx)?; applied.insert(pm.id)
        if !progressed and no pm applied: break
    deserialize typed; report
```

* **Purity:** migrations are deterministic functions of input JSON (no clock, no RNG except deterministic ID derivation, no I/O). They are idempotent per version step by construction (a step runs only from its `from` version).
* **Node-type migrations** (02 §17.2) run *inside* the graph kind's latest file migration as a final pass ("normalize params via registry"). They are versioned by node `major` and not by file schema.
* **Backups:** before the first *save* of a migrated project, `ProjectStore` writes `.backup/pre-migrate-<from-app-version>-<yyyymmdd-hhmmss>.zip` containing all versioned JSON files (no assets; assets are immutable and unaffected). This refines 01 E27, which described a single `project.json.bak-vN`.
* **Downgrade:** not supported ("Save as older version" is Q-06-8). `app.min_version` prevents older apps from corrupting newer projects.

### 17.3 Migration tests

* `tests/fixtures/<kind>/<version>/*.json` → expected output at the current version (insta snapshots). Every migration ships with at least one fixture exercising each branch.
* Whole-project fixtures: `tests/fixtures/projects/<app-version>/<name>.lux/`, one per released minor app version from M1 onward. CI opens every one, migrates, asserts no diagnostics above Info, and asserts a canonical round-trip.
* Property: migrating `vN → current` equals `vN → vN+1 → … → current` (trivially true by construction; we test for no step skipping).

---

## 18. Load and save pipelines

### 18.1 `ProjectStore` API

```rust
pub struct ProjectStore { assets: Arc<dyn AssetStore>, registry: &'static MigrationRegistry, limits: LoadLimits }

impl ProjectStore {
    pub fn open(&self, path: &Path, opts: OpenOpts) -> Result<LoadedProject, LoadError>;
    pub fn save(&self, doc: &Document, target: &ProjectLocation, opts: SaveOpts) -> Result<SaveReport, SaveError>;
    pub fn save_as(&self, doc: &Document, path: &Path, opts: SaveAsOpts /* format: Dir | Zip | ZipLite; copy_assets */) -> Result<SaveReport, SaveError>;
    pub fn write_snapshot(&self, doc: &Document, dir: &Path) -> Result<(), SaveError>;           // 01 §16.6 autosave
    pub fn read_snapshot(&self, dir: &Path) -> Result<Document, LoadError>;
    pub fn recovery_candidates(&self, loc: &ProjectLocation) -> Vec<RecoveryCandidate>;      // §19.4
}

pub struct LoadedProject {
    pub doc: Document,
    pub location: ProjectLocation,              // Dir(path) | Zip { file, workdir }
    pub report: LoadReport,                     // migrations applied, repairs, missing assets, unknown files, newer-minor warnings
    pub digest: ProjectDigest,                  // C-9
    pub recovery: Option<RecoveryCandidate>,    // set when an autosave is newer than the saved project
    pub read_only: bool,                        // location not writable / locked by another engine
}
```

### 18.2 Open

```text
1. resolve container (dir / zip → extract to workdir, §16.10); acquire project lock (§18.5)
2. read project.json (≤ 1 MiB); check schema major; check app.min_version ≤ ours (else E0824 with required version)
3. enumerate files by layout; read & parse all JSON in parallel on Workers (limits: 256 MiB/file, depth 128, total ≤ 2 GiB JSON)
4. migrate (§17.2) → typed deserialize per kind (errors carry file path + JSON pointer)
5. assemble Document (01 §5.1): ids unique across kinds (D2) — on duplicate: keep first by file path order, re-id later ones (deterministic), report E0805 repair
6. reference check (D1): dangling refs → repair policy:
       timeline clip → missing Clip: remove TlClip (report); lane → missing target: keep as orphan lane (W0601);
       slot → missing clip: clear slot; graph ref missing: clip keeps a placeholder empty graph (renders black) + E0806
   repairs are applied in memory and shown in LoadReport; the files are not modified until the user saves
7. assets: index ↔ blobs: missing Embedded blob → W0810 (media nodes render placeholder); unreferenced blobs → GC candidates;
   verification: Quick (size) at open, Full (sha256) in background Worker with progress (detects bit rot → W0812)
8. recovery check (§19.4); return LoadedProject → Control installs Document, compiles (01 §7.7 project switch)
```

Open never fails because of content errors that can be repaired or rendered as black (spine principle 3). It fails only for: an unreadable container, a newer major version, a corrupt `project.json`, a JSON syntax error in an essential file (`mixer.json`, `stage.json`; non-essential corrupt files such as one clip are quarantined: the file moves to `.backup/quarantine/` at the next save, `E0807`), or limits exceeded.

### 18.3 Save

```text
Control: snapshot = doc.clone() (O(1)); send SaveJob{snapshot, target, opts} to Worker; Control continues (never blocks)
Worker:
  1. serialize every file canonically (parallel) → (path, bytes, digest)
  2. diff against last-saved digests (kept in memory from open/last save): unchanged files are skipped
  3. write marker .autosave/saving.json { save_id, started, files: [changed paths], deletes: [paths] } + fsync
  4. for each changed file: write path.tmp-<save_id> → fsync → rename over path (atomic per file on POSIX & NTFS (MoveFileEx REPLACE_EXISTING))
     fsync parent directories once per directory touched
  5. delete files of removed entities (e.g. a deleted clip's file); write .gitignore/.gitattributes if vcs_files and absent
  6. remove saving.json; fsync .autosave
  7. zip container: build zip in temp → atomic rename (§16.10)
  8. report SaveReport { save_id, files_written, bytes, duration, digest } → Control → `project.saved` notification
```

* **Torn save detection:** if `saving.json` exists at open, the previous save was interrupted. Each file is individually old or new (atomic rename), but the set may be mixed. Recovery: if an autosave snapshot newer than the save start exists, offer it. Otherwise load as-is (references are repaired per §18.2) with warning `W0830 interrupted save`.
* **Save during playback:** serialization happens on a Worker from an immutable snapshot, so there is zero impact on the RT path. Disk I/O priority is lowered (`ioprio` idle on Linux, background mode on Windows; best effort).
* **Concurrent saves:** latest-wins. A save requested while one runs is queued (at most one queued), and the queued snapshot is the newest.
* **Errors:** disk full or permission denied → `SaveError` with the file path. The existing project files are untouched (only `.tmp` files may remain; they are cleaned at the next open). The engine keeps running, the Studio shows a banner, and autosave continues elsewhere if possible (§19.3).

### 18.4 Errors

```rust
#[derive(thiserror::Error, Debug, Serialize, JsonSchema)]
#[serde(tag = "code")]
pub enum LoadError {
    #[error("not a LuxGraph project: {path}")] NotAProject { path: String },
    #[error("project requires LuxGraph ≥ {required}")] TooNew { required: String, kinds: Vec<(String, String)> },
    #[error("{kind}@{version} is newer than supported {supported}")] NewerMajor { kind: String, version: String, supported: String },
    #[error("no migration path for {kind} from {from}")] NoMigration { kind: String, from: String },
    #[error("JSON error in {file} at {pointer}: {msg}")] Json { file: String, pointer: String, msg: String },
    #[error("limit exceeded: {what}")] Limit { what: String },
    #[error("container error: {msg}")] Container { msg: String },        // zip slip, bomb, corrupt zip
    #[error("project is locked by {holder}")] Locked { holder: LockHolder },
    #[error("I/O: {msg} ({path})")] Io { path: String, msg: String },
}
```

Mapped into 01's `LuxError` (`ProjectLoad { inner }`) at the API boundary.

### 18.5 Project lock

`.autosave/lock.json` holds `{ engine_instance_id, pid, host, started, heartbeat }`, written at open and refreshed every 10 s by a Worker. Another engine opening the same project sees a fresh lock (heartbeat < 30 s) and opens **read-only** unless `--force`. A stale lock is taken over with a warning. The lock lives in `.autosave/` and is never versioned. This protects against two engines (desktop plus a headless install on a NAS share) writing the same directory.

---

## 19. Autosave, journal, crash recovery, undo persistence

01 §16.6 defines the runtime interplay (when, which thread). This section defines the formats.

### 19.1 Snapshot

```
.autosave/snap-<rev:020>/            (zero-padded so lexical order == rev order)
  snapshot.json                      { "schema": "luxgraph/autosave-snapshot@1.0.0", "project_id", "doc_rev", "base_save_id", "created", "app": "0.4.2", "digest" }
  <same relative tree as the project's versioned JSON files>   (no assets: hashes reference assets/blobs which are immutable)
```

Written to `snap-<rev>.tmp/` and then renamed atomically. Unchanged files can be **hard-linked** from the previous snapshot when the filesystem supports it (snapshots of a 2,000-file project then cost only the changed files). The fallback is a full write. `autosave.keep` (default 10) snapshots are retained, with the oldest pruned after a new one completes.

### 19.2 Journal

```
.autosave/journal-<snapshot_rev:020>.ndjson
line 1:  {"schema":"luxgraph/journal@1.0.0","project_id":"…","base_rev":1234,"app":"0.4.2","command_schema":"luxgraph/commands@1.3.0"}
line n:  {"rev":1235,"at":"2026-12-07T19:03:11.120Z","origin":{…},"undo":"record","label":"Set opacity","commands":[…canonical Command JSON…],"crc":"8f3a2c10"}
```

* `crc` is CRC-32C of the line's canonical bytes with the `crc` member omitted. A torn final line (crash mid-write) fails its CRC and replay stops there cleanly.
* `undo` ∈ `record | skip | undo | redo`. Undo and redo are journalled as the commands they applied, plus this tag, so the undo stack can be rebuilt (01 Q6).
* The command schema version is pinned in the header. A recovery by a newer app migrates command JSON through `migrate::commands` steps (commands are versioned as a pseudo-kind `luxgraph/commands`). If no path exists, replay stops at the snapshot with `W0841`.
* fsync policy: `autosave.journal_fsync_ms` (default 1,000) per 01.

### 19.3 Location

| Project | Autosave directory |
|---|---|
| Directory project, writable | `show.lux/.autosave/` |
| Zip project | `<workdir>/.autosave/` (inside the extracted working copy; survives because the workdir persists until clean close) |
| Read-only location / locked | `<data_dir>/autosave/<project_id>/` |
| Untitled (never saved) | `<data_dir>/autosave/untitled-<ulid>/` (offered at next start as "Recover untitled project") |
| Primary location fails (disk full) | fall back to `<data_dir>/autosave/<project_id>/` with a warning |

### 19.4 Recovery

```rust
pub struct RecoveryCandidate {
    pub snapshot_rev: DocRev, pub journal_lines: u32, pub last_at: SystemTime,
    pub newer_than_saved: bool,           // snapshot base_save_id == last save and has edits after it, or no save at all
    pub takes: Vec<TakeRecovery>,         // unrecovered recording checkpoints (§19.5)
    pub interrupted_save: bool,
}
```

Algorithm (01 §16.6, refined):

```text
if .autosave/clean exists → no recovery (unless takes pending)
candidates = snapshots (newest first) with journal
choose newest snapshot whose snapshot.json parses and digest matches its files (else try older)
doc = read_snapshot(); replay journal lines in order with full validation (each line = a CommandEnvelope apply with UndoPolicy per tag)
    stop at first CRC failure or apply error (W0840 with line no.)
undo log rebuilt from the last autosave.undo_restore (200) journal entries tagged record/undo/redo
present: Studio dialog "Recover unsaved changes from <time> (N edits)?" — options Recover / Open saved / Keep both (save recovered as copy)
headless: recovery.auto = true for --serve (01) → recover silently, log, keep the saved files untouched until next save
```

### 19.5 Take checkpoints

`.autosave/take-<take_id>.ndjson`: a header line `{schema: "luxgraph/take@1.0.0", take_id, project_id, doc_rev_at_start, started_secs, mode}`, followed by lines of raw records (`{k:"clip", …}` / `{k:"auto", slot_path, pts:[[secs, v…, flags], …]}`), each with a CRC. After a successful `CommitTake` the file is deleted. At recovery, takes whose commit is not found in the journal (matched by `take_id`) are offered: "Apply recovered recording". This runs the normal commit algorithm on the checkpoint data.

### 19.6 Runtime state (installs)

01 §16.7 defines `RuntimeStateFile`. 06 adds, under `luxgraph/runtime-state@1.0.0`:

```rust
pub struct ArrangementRuntimePersist {
    pub transport: TransportPersist,     // 01 field extended: state, source, pos_secs, loop_on, punch_on
    pub track_modes: Vec<(TrackId, TrackMode)>,          // session overrides (SA-1)
    pub arr_overridden: Vec<ParamPath>,                  // param overrides
    pub chase: Option<ChasePersist>,                     // was chasing; last TC; so a rebooted install re-arms chase immediately
    pub marker_loop_counts: Vec<(MarkerId, u16)>,
}
```

On boot with `runtime.restore`: if the transport was Playing under the Internal source with `transport.on_resume = continue`, it resumes at `pos + downtime`, wrapped through `LoopBackTo`/`LoopToStart` markers and the end action, so a looping install lands where it would have been. If it was chasing, it waits for TC.

### 19.7 Undo history persistence (optional)

`settings.persist_undo = false` by default (01 Q6). When true:

* On clean close and on each explicit save, a Worker writes `.autosave/history.ndjson`: a header `{schema: "luxgraph/undo-history@1.0.0", project_digest, entries: N}` followed by up to `persist_undo_entries` (default 500) newest `UndoEntry`s (forward + inverse commands, label, origin, timestamp) plus the redo stack.
* On open, the history is restored **only if** `project_digest` equals the digest of the loaded files. If the project was edited externally (git checkout, merge, hand edit) the history is discarded with `I0850`.
* Entries referencing assets keep those blobs alive for GC (§16.7 rule b).

---

## 20. Templates and library

### 20.1 Templates

* A template is a project directory (or zip) with an extra `template.json`: `{ "schema": "luxgraph/template@1.0.0", "name", "description", "category": "Blank|Holiday|Club|Install|Theatre|…", "thumbnail": AssetId?, "parameters": [ { "key": "stage_preset", … } ] }`.
* **New from template:** the tree is copied, a new `project.id` is generated, and `created` is reset. Entity IDs **are kept**: IDs are unique per project, and keeping them makes the template-to-project relationship diffable. Combining two templates into one project uses import with an ID remap (§20.3).
* **Built-in templates:** `Blank`, `Blank (Absolute time / timecode)`, `Deck A/B Jinx-style` (the 05 performance layout), `xLights migration` (empty stage plus guidance), `FPP master` (timecode out plus FPP multisync master configured). They are shipped read-only inside the app bundle.
* **User templates:** `<data_dir>/templates/`. "Save as template" strips `.autosave`, `.cache` and `.user`, and offers to strip assets larger than X.

### 20.2 Library

```
<data_dir>/library/
  index.json                      luxgraph/library-index@1 (cached listing; rebuilt by scan)
  graphs/<LibraryGraphId>/<semver>.json   + package metadata        (02 LibraryGraph versions)
  presets/node/<NodeType>/<PresetId>.json                          (02 NodePreset)
  presets/clip/<PresetId>.json                                      (Clip + graph + envelopes; 05)
  props/<PropTemplateId>.json                                       (03 Prop definition without transform/patch; `.xmodel` imports)
  fixtures/…                                                         (03 GDTF/OFL cache, M6)
  palettes/…, gradients/…                                            (02 colour data)
  blobs/sha256/…                                                     (shared asset store for library items; dedup across items)
  packages/<name>-<version>.luxpkg                                   (installed packages, kept for provenance)
```

**Packages (`.luxpkg`):** a zip with a `package.json` manifest:

```json
{ "schema": "luxgraph/package@1.0.0", "name": "acme-xmas-effects", "version": "1.2.0", "author": "…", "license": "CC-BY-4.0",
  "items": [ { "kind": "graph", "id": "01J…", "path": "graphs/01J…/1.2.0.json" }, { "kind": "prop", "id": "01J…", "path": "props/01J….json" } ],
  "assets": [ { "sha256": "…", "path": "blobs/sha256/ab/….png" } ],
  "requires": { "luxgraph": ">=0.6", "nodes": ["lux.gen.plasma@1"] } }
```

Installation validates schemas, hashes, size limits and zip security (§16.10), then copies into the library. Packages contain no executable native code. WGSL and WASM are sandboxed by 02.

### 20.3 Using library items in a project (ID remapping)

* **Insert** (drag from the browser) copies the item into the project. Projects are **self-contained**: a project never references the user library at runtime. Graphs go to `content/graphs/` (or `content/library/` for 02 `Linked` subgraphs with pinned versions). Assets are imported into the project store, deduplicated by hash.
* **ID remap:** inserted entities receive fresh ULIDs (`IdRemap: HashMap<Ulid, Ulid>` applied to all internal references of the inserted subtree). Exception: 02 linked library graphs keep their `LibraryGraphId`, because it is a cross-project identity. Inner node IDs keep their derivation (02 §4.3).
* **Import from another project** (`project.import { path, select: [entity ids], remap: true }`) uses the same remap machinery. It is the basis for "merge two shows" and for combining templates.

---

## 21. Collaboration readiness

Goal: two people (or a person plus an AI branch, 01 §13.5) can work on copies and merge with git, or with our merge tool, with minimal conflicts. Live CRDT collaboration is out of scope, but nothing here precludes it.

| Measure | Effect |
|---|---|
| ULIDs for all entities; client-generated IDs (01 rule 3) | no ID collisions across forks |
| One file per graph / clip / track lane / lane group | concurrent edits on different entities never touch the same file |
| Canonical serialization (§16.6) | no spurious diffs; identical content → identical bytes |
| Maps keyed by ULID (sorted) | inserts from two forks land in deterministic, usually non-adjacent positions; textual merges rarely conflict |
| Order lists separated from entity data (`track_order`, `lane_order`, `emitter_order`) | conflicts are small and confined |
| No volatile fields (F-6) | saving without changes produces zero diffs |
| `lux-engine project check <path>` | post-merge validation: duplicate IDs, dangling references, order lists with unknown or missing IDs, schema conformance. `--fix` repairs order lists (append missing in ULID order, drop unknown) and reports anything else |
| `lux-engine project fmt <path>` | re-canonicalizes files edited by hand or by other tools |
| Git merge driver (M6) `lux-merge` for `*.json` in `.lux` | 3-way structural merge by entity ID and field. Conflicts are written as both versions in `extensions."lux.conflicts"` plus a report, instead of text markers that would break JSON |
| Document-level 3-way merge API (M6) | same algorithm used by 08 AI branches (01 §13.5) |

---

## 22. Real-time constraints summary

### 22.1 Lock-free channels used by 06 (registered in 01 §9's single channel table; SC-06-3, ERRATA E20)

01 §9 is the single channel table for all specs; the rows below restate 06's channels with their final numbers. Every channel has exactly one producer (explicit latest-wins atomics excepted).

| # | Name | Type | Producer → Consumer | Payload | Capacity | Full policy |
|---|---|---|---|---|---|---|
| C19 | `tc_io` | `triple_buffer` | IO (MTC, Art-Net TC, FPP decoders) → Render | `TcSnapshot` (§12.2) | 3 | n/a (latest wins) |
| C22 | `transport_clock` | `triple_buffer` | Render → IO (MTC, MIDI clock out), Output (`TcGen` jobs), Audio-out, API | `TransportClock` (Copy) | 3 | n/a (latest wins) |
| C23 | `capture_ring` | `rtrb` SPSC | Render → Control (Recorder) | `AutoCapture { slot: SlotId, epoch: Epoch, secs: f64, value: [f32;4], flags: u8 /* touch/trigger bits + SourceTag */ }` (32 B) | 65,536 | drop newest + `capture_dropped` counter; lane marked lossy |
| C24 | `audio_clock` | `triple_buffer` | Audio-out callback → Render | `AudioClockSnapshot` | 3 | n/a |
| C25 | `audio_pcm` | `rtrb` SPSC | AudioFeeder (Worker) → Audio-out callback | f32 samples | 4 s @ device rate | feeder waits (non-RT); consumer underrun → silence + counter |
| C26 | `audio_seek` | atomic `u64` pair (target sample, generation) | Control or Render → AudioFeeder | seek request | 1 (latest wins) | overwrite (atomic) |
| C27 | `seq_frames` | per active sequence: fixed slot ring + atomic head/tail | SeqPrefetch (Worker) → Render | decoded stored-channel frames | 2.5 s of frames (allocated at compile/arm) | producer stops; RT `on_lost` |
| C28 | `seq_req` | atomic `u64` (frame, generation) per sequence | Render → SeqPrefetch | seek | 1 | overwrite |
| C29 | `tc_ltc` | `triple_buffer` | Audio analysis (LTC decoder) → Render | `TcSnapshot` | 3 | n/a |

Also read by the transport at step 1b (owned by 05/01): `link_state` (C18), `midi_clock` (C36) and `audio_features` (C13, AudioFollow). The Lead-policy tempo/phase publication of §7.7 goes over 05's `link_cmd_rt` (C33, Render → Link thread). Control-side Link requests use `link_cmd_ctl` (C34), so each Link ring has one producer.

### 22.2 Rules

| Rule | Statement |
|---|---|
| RT-06-1 | Render-side arrangement code (`transport_advance`, `arrangement_process`, `eval_lane`, capture) performs no allocation, locking, I/O or syscalls. Enforced by `rt_section!` and the allocation guard test (01 §19) with a 1,000-lane, 2,000-clip fixture. |
| RT-06-2 | All Render-visible arrangement data is in `ArrangementProgram` (immutable, `Arc`) or `ArrangementRt` (preallocated, swapped in with the show). |
| RT-06-3 | The audio-out callback never decodes, allocates or locks. It reads `audio_pcm`, LTC generator state (`Copy`) and `transport_clock`. |
| RT-06-4 | Decoders (LTC on Audio, MTC/Art-Net/FPP on IO) are allocation-free per sample or packet after init. PLL math uses f64 only. |
| RT-06-5 | Render reads timecode, audio clock and Link snapshots exactly once per tick (consistent view). |
| RT-06-6 | No file I/O on Control for persistence. Control only clones (O(1)) and hands snapshots and journal lines to Workers (01 §16.6). |
| RT-06-7 | The Render-side cost of the arrangement fits within the §8.5 budgets. Telemetry: `FrameStats.arr_ns` (new field). |
| RT-06-8 | No 06 code writes to an output network socket. Art-Net Timecode and FPP multisync are encoded and sent by Output `TcGen` jobs, which read `transport_clock` (Copy, no allocation) (01 T2, ERRATA E12). |

---

## 23. Live-show edge cases and failure modes

| # | Situation | Behaviour |
|---|---|---|
| X1 | TC dropout mid-show | Freewheel at the last rate for `freewheel_frames` (amber status). With `jam_sync` we never stop. Then `on_loss`. Content keeps rendering throughout. |
| X2 | TC jumps (operator rewinds the playback deck) | > relock threshold for 2 frames → relocate with discontinuity; clips chase in; event lanes do not fire in the skipped range. |
| X3 | TC jitter (Art-Net over WiFi) | PLL bandwidth smooths it; residual error is shown in UI. If jitter > 1 frame p95, suggest wired/LTC (`W0642`). |
| X4 | TC rate mismatch (25 vs 30) | Decoder detects it → `W0641`. The detected rate is used for conversion so position stays correct; the configured rate only labels. |
| X5 | Two TC sources disagree | Priority source wins; failover only on Lost; disagreement > threshold → warning. |
| X6 | Audio device unplugged during show | Transport falls back to Internal seamlessly (§11.5); lights continue; health warning; reconnect re-seeks. |
| X7 | Audio decode underrun (slow disk) | Silence for missing samples; the clock source switches to Internal while `valid=false`; lights unaffected. The feeder reads ahead 4 s. Audio from external drives is warned at load (`I0813`). |
| X8 | Reference audio missing at open | Arrangement plays on Internal; `W0810`; relink dialog. |
| X9 | FSEQ prefetch falls behind (huge sequence, slow SBC) | `on_lost` (hold last frame); counter; health warning; suggest `None` compression or a smaller block size for SBC playback. |
| X10 | Arrangement recompile while playing (edit during show) | Swap at a frame boundary; cursors rebuilt by binary search; playing clips carried by ID (no retrigger); removed lanes glide back to doc values via dezipper. |
| X11 | Automation lane target deleted (node removed) | Lane becomes orphan (inactive, `W0601`). Undo restores the node and the lane reactivates. Retarget is available. |
| X12 | Clip referenced by the timeline is deleted | Cascade removes the timeline clips in the same undo entry (§5.2). |
| X13 | Tempo map edited while playing | Beat-anchored content keeps its tick positions, so the beats↔seconds relation at the playhead changes. Rule: on tempo-map swap during playback, the transport **re-anchors by beats** for musical projects (`timeline_mode = Musical`) and **by seconds** for `Absolute` projects or when chasing TC/audio (where seconds are authoritative). Discontinuity is flagged only if the playhead moved > 1 frame. |
| X14 | Render rate changed mid-show (01 §4.3) | Transport is time-based, so the next span is simply shorter or longer. P-span guarantees identical events. |
| X15 | System sleep/resume (01 §4.6) | `on_resume = continue`: Internal transport jumps to where it would be (relocate). Chase: wait for TC. Audio: re-seek. |
| X16 | Panic during recording | Recording stops, the take is committed (never discarded), clips stop (01 §16.3). |
| X17 | Crash during recording | Take checkpoints (≤ 1 s loss) are offered at recovery (§19.5). |
| X18 | Crash during save | Atomic per-file renames plus the `saving.json` marker → torn-save detection and an autosave offer (§18.3). |
| X19 | Disk full | Save fails cleanly (old files intact); autosave falls back to `data_dir`; the show continues; banner. |
| X20 | Very long install (weeks, looping) | i64 ticks/µs and f64 seconds are fine; `LoopToStart` resets song time each loop, so values stay small. Journal and snapshot pruning bound disk use. Runtime-state restore after a power cut. |
| X21 | Loop region shorter than one frame | Clamped to ≥ 2 render periods (L3, `W0622`), to avoid multi-wrap processing per tick. |
| X22 | Event lane with points closer than one frame | All fire in the same tick with distinct sub-frame offsets (in order); RT ring capacity 1,024 per tick. |
| X23 | Very short timeline clip (< 1 frame) | Still produces exactly one frame (`launched_this_tick` with end-state weight). It is never skipped silently, and the Studio warns at edit time (`I0623`). |
| X24 | Back to Arrangement pressed during a crossfade | The session transition completes; the arrangement clip chases in with `bta_fade`. |
| X25 | FPP master stops sending | Remote → Lost after freewheel → `on_loss`. |
| X26 | Our FPP master with no remotes holding the FSEQ | FPP remotes log "missing sequence". The Studio shows the multisync status from PING replies (M4: list only; M6: push FSEQ via FPP HTTP API, VERIFY endpoint). |
| X27 | Project opened by a second engine | Read-only via the lock (§18.5). |
| X28 | Project from a newer app | Refused with the required version (§17.1); never silently degraded. |
| X29 | Corrupt clip file in the project | Clip quarantined, renders black; project opens (§18.2). |
| X30 | Malicious zip/project | §16.10 limits; loader fuzzed. |
| X31 | Recording while the mixer recompiles (slot indices change) | Captures are epoch-tagged and remapped via the swap's `slot_carry`; unknown slots are dropped with `W0632`. |
| X32 | Locate during count-in | Count-in aborts; the new position applies; recording stays armed. |
| X33 | Session clip launched with launch quantization while the arrangement chases TC | 05 quantizes on the transport bar grid derived from the TC-driven song position, so quantization stays musically consistent. |

---

## 24. Diagnostics (06 range `0600–0899`, prefixed `E`/`W`/`I` by severity)

| Code | Severity | Meaning |
|---|---|---|
| W0601 | warn | orphan automation lane (target not found) |
| E0605 | error | two enabled lanes target the same parameter (second ignored) |
| E0606 | error | automation of `/transport/bpm` not allowed (use the tempo map) |
| W0611 | warn | automation value out of parameter range (clamped) |
| W0612 | warn | clip envelope shadowed by arrangement automation |
| W0620 | warn | marker `SetBpm` ignored under tempo-map control |
| W0621 | warn | Link Follow mode with time-based content or audio (drift) |
| W0622 | warn | loop region shorter than 2 frames (clamped) |
| I0623 | info | timeline clip shorter than 1 frame |
| W0631 | warn | recording capture overflow (lossy segment) |
| W0632 | warn | captured parameter vanished during take |
| W0641 | warn | timecode rate mismatch |
| W0642 | warn | timecode jitter high |
| E0702 | error | FSEQ corrupt block (frames rendered black) |
| E0711 | error | FSEQ channel space XlightsCompatible unavailable |
| W0721 | warn | `.xsq`/FSEQ channel count mismatch with layout |
| W0801 | warn | file name/id mismatch (fixed at next save) |
| I0802 | info | unknown files preserved |
| E0803 | error | non-finite float at save |
| E0805 | error | duplicate id repaired at load |
| E0806 | error | missing graph for clip (placeholder) |
| E0807 | error | corrupt file quarantined |
| W0810 | warn | missing asset blob |
| W0811 | warn | missing external asset |
| W0812 | warn | asset hash mismatch (bit rot) |
| I0813 | info | audio on slow/removable volume |
| W0821 | warn | file has newer minor schema version |
| E0822 | error | newer major schema version (refused) |
| E0823 | error | no migration path |
| E0824 | error | project requires newer app |
| W0830 | warn | interrupted save detected |
| W0840 | warn | journal replay stopped (line n) |
| W0841 | warn | journal command schema not migratable |
| I0850 | info | persisted undo history discarded (project changed externally) |

---

## 25. Testing strategy

### 25.1 Unit tests

| Area | Cases |
|---|---|
| Tempo map | constant tempo `beats↔secs`; Step change at tick 3840; LinearBeats ramp 120→180 over 16 beats: closed-form vs numeric integration (1e-9 rel); `ln_1p` path for k = 1e-9; bar/beat display across 4/4 → 7/8 → 3/4; T-1…T-5 validation errors |
| `TlPos` resolution | Beats and Time lanes; rounding ties-to-even in `SetLaneTimeBase` |
| Transport (single struct) | `beat_at`/`set_bpm_at`/`bpm_eff` match 05 §8.1 reference semantics; per-tick re-anchoring under map following keeps `snapshot.beat_at()` within 1e-4 beat of `pos.beats` across a 120→180 ramp; invariant T1 (beat continuity) under tap, nudge and Link slew (shared with 05 §19.3); stop table rows (§7.4) for session vs arrangement tracks; `set_bpm_at` while following the map writes only `session_bpm` |
| Curves | Hold/Linear/Power(k=±2)/Bezier(ease, linear-equivalent (0,0,1,1), overshoot y=1.5)/Smooth monotonicity (Fritsch–Carlson: no overshoot on monotone data); vertical jumps (two points same t); before-first/after-last hold; colour in OkLab midpoint red→blue matches reference |
| Lane eval cursor | forward stepping, backward jump, random access → same values as stateless binary search |
| Content mapping | Warp::Beats across tempo ramp; Warp::Free; Markers; loop wrap exactly at loop.end; negative offset rejection |
| Clip placement handlers | Overwrite trims left/right/inside (split); Strict rejects; Crossfade creates fades; A-2 violation impossible after any handler (checked) ; inverses restore identical IDs |
| Recording thinning | RDP on a sine (tol 0.2 %) keeps error ≤ tol; step data kept as Hold; touch segments spliced with boundary points |
| DF timecode | 00:00:59;29 → +1 frame = 00:01:00;02; 00:09:59;29 → 00:10:00;00; round trip all frames for 24 h |
| LTC decoder | synthesized LTC (our generator and libltc-generated WAVs) at 24/25/29.97DF/30, 44.1/48/96 kHz, ±10 % varispeed, reverse, −40 dBFS, white noise SNR 10 dB, polarity inverted, DC offset → correct frames; decode latency constant |
| MTC | QF assembly forward/reverse; missing piece resets; full-frame locate; rate bits |
| Art-Net TC | parse golden bytes (19 bytes) for each Type; reject wrong ProtVer/opcode; the same goldens pin 04's `lux-output::tc` encoder used by the Output `TcGen` job |
| FPP | parse SYNC/START/STOP/OPEN golden packets (shared with 04's `TcGen` encoder tests); filename matching rules |
| PLL | step response, 50 ppm drift tracked with < 0.2 ms error, jitter σ = 2 ms → output σ < 0.5 ms; relock on jump; freewheel → Lost timing |
| TC source selection | `tc_io` and `tc_ltc` both live: priority, failover on Lost, warning on disagreement; each channel has one producer |
| FSEQ | writer→reader round trip for None/Zstd/Zlib; 1 and 300 blocks; V2_0 block cap forcing larger blocks; sparse ranges merge; variable header len interpretation both ways; v1 file read |
| Canonical JSON | f32 0.1/0.3/1e-7/-0.0; key order; HashMap lint test; pretty-print wrapping at 120 cols; trailing newline |
| Migrations | registry path resolution; refuse newer major; newer minor preserves unknown fields through load/save |
| Zip | slip/absolute/symlink/backslash entries rejected; bomb ratio; deterministic bytes for identical trees |
| Assets | streaming import hash equals `sha256sum`; dedupe; GC never deletes blobs referenced by undo/snapshots |

### 25.2 Golden / snapshot tests (`insta`)

* Project files: a reference project built by a scripted command sequence is saved and snapshotted file by file (catches serialization drift).
* FSEQ: a 10-frame, 3-universe export with `deterministic_id` gives byte-exact golden files for each compression/version. Header-only goldens are taken from real xLights/FPP files (corpus under `tests/corpus/fseq/`, licence-cleared or self-made with xLights).
* Migration fixtures (§17.3).
* Offline render: frame hashes for a 4-second arrangement on the CPU backend (with 02 deterministic mode).
* `.xsq` import plans (dry-run report JSON) for corpus files.

### 25.3 Property tests (`proptest`)

| ID | Property |
|---|---|
| P-T1 | random tempo maps (≤ 500 points, ramps): `secs_at(beats_at(s)) ≈ s` within 1 µs; both monotone increasing |
| P-span | random arrangement + random frame partitions of `[0, T]`: the set of (clip starts with content offsets, triggers, marker actions) is identical for any partition, including 20 Hz vs 240 Hz vs irregular |
| P-A2 | random sequences of clip commands keep invariants A-1…A-8 |
| P-undo | random command sequences then full undo → canonical bytes identical to start; redo all → identical to end |
| P-C1 | `canon(de(canon(doc))) == canon(doc)` for generated Documents (extends 01 D5) |
| P-J | journal replay from a snapshot produces a Document whose canonical bytes equal the live Document |
| P-eval | `eval_lane` with cursor == stateless evaluation for random query sequences |
| P-DF | `from_frames(to_frames(tc)) == tc` for all valid DF labels |
| P-fseq | random headers/blocks/sparse ranges round-trip; the reader never panics on mutated bytes |

### 25.4 Integration tests (headless engine)

| ID | Test |
|---|---|
| I-06-1 | **Record round trip:** a scripted session performance (launches, fader moves via simulated MIDI with timestamps) recorded into the arrangement, then played back: per-frame output hashes equal the live performance's hashes (modulators deterministic) within one-frame alignment, and the automation error is within thinning tolerance |
| I-06-2 | **LTC chase:** our LTC generator → loopback audio device (virtual: `VirtualAudio` test host) → decoder → chase. Lock < 0.5 s, steady error < 1 ms, 300 ms dropout freewheels without relocate, a 10 s jump relocates within 2 frames |
| I-06-3 | **MTC/Art-Net chase** via virtual MIDI port and UDP loopback, same criteria (Art-Net error < 2 ms) |
| I-06-4 | **FPP interop:** export FSEQ + run FPP (docker image, VERIFY) as remote with our multisync master; FPP's reported frame within ±2 frames; FPP-exported sync into our remote chase |
| I-06-5 | **Offline determinism:** two FSEQ renders of the same project are byte-identical; the render under live load does not cause Render overruns (`frames_skipped == 0`) |
| I-06-6 | **Crash recovery:** `kill -9` at random points during edits, save, autosave snapshot, take recording (100 iterations, CI nightly) → open always succeeds; recovered Document equals the pre-crash Document up to the last fsynced journal line |
| I-06-7 | **Audio clock:** with a virtual audio device whose clock runs at +200 ppm, the light/audio offset stays < 1 ms over 1 h of simulated time |
| I-06-8 | **xLights import:** corpus `.xsq` + `.fseq` + rgbeffects → plan matches golden; baked playback equals FSEQ bytes after the output pipeline with a Linear curve (bit-exact for 8-bit RGB props without power limiting) |
| I-06-9 | **Migration:** every historical project fixture opens, migrates, saves and re-opens with zero diffs on the second save |
| I-06-10 | **Git workflow:** two forks edit different clips/lanes → `git merge` without conflicts → `project check` clean |

### 25.5 Real-time tests

* Allocation guard (01 §19) around `transport_advance` + `arrangement_process` for 10,000 ticks with a fixture of 1,000 lanes, 2,000 clips, 50 markers with actions, loops and locates.
* Benchmarks (criterion): B-06-1 compile, B-06-2 eval, B-06-3 swap cursor rebuild, B-06-4 FSEQ decode throughput (zstd, 100k channels @ 40 fps on Pi 5 ≥ 3× real time), B-06-5 save time for a 2,000-file project (< 1 s incremental with 1 changed file).

### 25.6 Fuzzing (`cargo-fuzz`)

Targets: FSEQ reader, `.xsq` parser, project loader (directory as a tar of files), zip container, journal line parser, LTC decoder (random sample streams must never panic), MTC byte stream, Art-Net/FPP packet parsers, `.lxauto` reader.

---

## 26. Milestone breakdown

### M0 — First light (unified M0 scope, ERRATA-review-1 / E15)

Only what the unified M0 headless demo needs. 06 contributes the **transport-only** part of `lux-show` and the **read-only loader** in `lux-model`. No arrangement, recording, timecode, audio, commands, undo, save, canonical writer, migrations framework, assets or zip.

1. **Transport (single owner, `lux-show::transport`)**: the M0 subset of the §7.2 `TransportState`: `state` ∈ {Stopped, Playing}, `source = Internal` only, the beat anchor (`anchor_beat`, `anchor_mono`), a constant `bpm` (no tempo map, no nudge, no tap), `time_sig` fixed at 4/4, and the accessors `is_playing()`, `beat_at(t)`, `bpm_eff()`. Play/Stop come only from CLI flags (`lux-engine run --bpm 128 --play`). There is no `Locate`, no `TransportOp` over an API and no `transport_clock`. Render runs the transport at steps 1a–1b of 01 §8.1 and publishes a `TransportSnapshot` feeding 02 `TimeInfo` (`beat`, `bpm`, `beat_phase`). Later milestones add fields to the same struct without changing these semantics. 05 has no M0 transport item.
2. **Read-only loader (`lux-model::project`)**: a hand-written directory project subset: `project.json`, `stage/stage.json` (emitter_order and controller_order for 03), `stage/props.json`, `stage/controllers.json`, `content/graphs/*.json`, `performance/mixer.json`. Each file is deserialized **directly into the imbl `Document`** (no create commands, no undo) by the Control thread before the synchronous full compile (01). The only versioning logic is a **`SchemaTag` major-version check** per file: the tag is parsed, a newer major version is refused with `E0822` and the file kind is checked against the §16.1 layout. Used by `lux-engine run --project demo.lux`.
3. **Tests:** loading the bundled demo project (including the two-track `mixer.json` and its two graphs); `SchemaTag` parsing and refusal of a newer major version; `beat_at` continuity and `TimeInfo` beat/bpm/beat_phase values at fixed `VirtualClock` times (used by `render-frames`); the transport advance runs inside the blocking CI steady-state zero-allocation test (01).

Moved out of M0 (ERRATA E15): the canonical JSON writer and the `MigrationRegistry` skeleton (M1, with save); the `Tick`/`Micros`/`TimeBase`/`SongTime` units and `Locate` (M2, with the full transport).

### M1 — Studio

* `lux-model::canon` canonical JSON writer (§16.6) and the migration framework (`SchemaTag`, `FileMigration`, `ProjectMigration`, `MigrationRegistry`) live with the first real kinds (1.0.0 for all kinds); fixture project for the M1 release.
* Full `ProjectStore`: open/save/save-as for directory and zip, atomic per-file save, torn-save marker, project lock, load repairs and report. The loader now goes through migrations and the full §16.1 layout.
* AssetStore (Embedded only, import, dedupe, verify), `assets/index.json`.
* Autosave snapshots + journal + recovery (with 01), untitled project autosave.
* `ProjectCommand`, `AssetCommand`. Generated `.gitignore`/`.gitattributes`.
* Built-in templates `Blank`. `project check` / `project fmt` CLI.

### M2 — Live

* Transport extended to the full §7.2 `TransportState`/`TransportSnapshot`/`TransportClock` (`transport_clock`, C22) with `pos: SongTime` and the `lux-core::time` units (`Tick`, `Micros`, `TimeBase`, `SongTime`, `PPQ`). 05's tempo inputs (tap, nudge, Link via `link_state`/`link_cmd_rt`/`link_cmd_ctl`, flywheel) write 06's state through its accessors. The full `TransportOp` enum is wired (arrangement parts stubbed), and the session rows of the §7.4 stop table (`stop_stops_clips`, `launch_starts_transport`) are implemented.
* Runtime-state persistence fields for session (with 01).
* Library: node/clip presets, library graphs (02 linked), `.luxpkg` install; templates "Deck A/B".
* Optional undo history persistence (§19.7).

### M3 — Stage

* External/large assets, relink, collect & save, Full verify in the background, GC.
* Persistence of 03/04 stage kinds and their migrations; xLights layout import hooks (`ModelNameMap`, `XlightsChannelMap` contract with 03).
* FSEQ **reader** + `lux.media.seq@1` node (Pixel mode) so imported xLights sequences can be auditioned (ahead of full M4, low risk).

### M4 — Arrangement (main delivery)

* Arrangement model, commands, compile, RT playback; markers + actions; loop/punch; end actions; tempo map with ramps + meters.
* Automation lanes (all curves), clip envelopes, override/Back-to-Arrangement semantics with 05.
* Recording: clips + automation, Touch/Latch/Write, Replace/Overdub, punch, pre-roll/count-in, take checkpoints.
* Audio reference: decode, waveform, playback, clock master, latency compensation, sync calibration hooks.
* Timecode: LTC/MTC/Art-Net chase with freewheel/jam-sync/failover/cue mode (`tc_io` C19 on IO, `tc_ltc` C29 on Audio analysis, Render-side source selection); generators MTC (IO) and LTC (audio-out); Art-Net Timecode and FPP multisync master as Output `TcGen` jobs (with 04 §8.9); FPP remote chase. MIDI clock source (05) on the same transport.
* FSEQ writer + offline render (FSEQ, PNG sequence); `.xsq` import (bake + timing tracks + media + tempo fit).
* `.lxauto` dense lanes. Show mode support data (show lock interplay with 01/07).

### M5 — AI

* Commands and query surface for 08 auto-arrangement (bulk `PlaceClip`/`SetPoints`/markers in one transaction); analysis asset format integration; tempo-map fit from 08 analysis.
* Video render via ffmpeg subprocess, StageSplat view; `LayoutFrames` dumps for 08 training/evaluation.

### M6 — Scale

* `.xsq` partial effect translation (whitelist), value curves → automation.
* FSEQ raw channel passthrough (with 04 `ChannelOverlay`), FSEQ push to FPP remotes via HTTP (VERIFY API).
* Multiple audio tracks; take lanes; `prewarm_on_locate`.
* Collaboration: `lux-merge` git driver, Document 3-way merge (shared with 08 branches).
* Cluster sync (multi-engine) using TransportClock over PTP/NTP (with 01 M6). Extra TC rates (23.976/48/50/60 for LTC).

---

## 27. Interfaces with other subsystems

### 27.1 What 06 provides

| To | Item (type names) | Crate |
|---|---|---|
| **01** | `Arrangement` (Document field); `ArrangementCommand`, `ProjectCommand`, `AssetCommand` + `CommandHandler`s; `ArrDirtyDetail`; `compile_arrangement(...) -> ArrangementProgram`; `ArrangementRt` + swap carry (`arr_carry`); the single `TransportState`, `TransportSnapshot`, `TransportSource`, `TransportClock`, `TransportOp` (full enum; 01 §5.4 references it), `TransportEvent` (Copy); channels C19/C22–C29 for 01 §9's single table; `ProjectStore::{open, save, save_as, write_snapshot, read_snapshot, recovery_candidates}`, `LoadedProject`, `LoadReport`, `LoadError`, `SaveError`; journal line format + CRC (`JournalLine`), take checkpoint format; `RuntimeStateFile` arrangement extension (`ArrangementRuntimePersist`); `AssetStore`, `AssetRef`, `AssetStorage`, `Sha256`; `MigrationRegistry`, `FileMigration`, `ProjectMigration`, `SchemaTag`; `canon::to_writer`, `ProjectDigest`; `TimecodePos`, `TcRate` semantics, `TcSnapshot`, decoders (`LtcDecoder`, `MtcDecoder`, `ArtNetTcDecoder`, `FppSyncDecoder`) and generators; diagnostics `0600–0899` | lux-show, lux-model, lux-core |
| **02** | `TransportSnapshot` → `TimeInfo` (beat, bpm, phases, `discontinuity`); timeline placements as `GraphOwner::Clip { track, clip, voice }` instances (§6.3) and `NodeEvent::{ClipLaunch, ClipRetrigger}` triggers; `TimelinePlay` content-time values (`clip_t`, `clip_beat`, `progress`, `launch_offset_secs`) via 05's player; `lux.media.seq@1` node implementation (`SeqPlayerNode`, `SeqChannelMap`); `AssetStore`/`AssetRef` for shaders, WASM, ISF, media and library graphs; graph-kind migrations hosted by our framework (02 supplies the steps); `OfflineRenderJob` driving `RenderCore::tick` | lux-show, lux-seq, lux-model |
| **03** | File layout for stage kinds; migration hosting; `AssetStore` (points, meshes, GDTF); FSEQ channel export coordination (`ChannelSpace`, consumer of `fpp_channel_outputs`) | lux-model, lux-seq |
| **04** | File layout and tags for `power.json`, `color_profiles.json`, `ic_overrides.json`; migration hosting; FPP multisync semantics (discovery list consumer); `TimecodeSettings.generate` (`TcGenerator`) config compiled into `OutputPlan.tc_gens`, plus `TransportClock` (C22) for Output `TcGen` jobs (ERRATA E12); FSEQ export uses `OutputPlan::channel_map()` and `ColorPipeline::run` offline | lux-model, lux-seq, lux-show |
| **05** | The single `TransportState` with the beat-anchor fields, `TapState`/`LinkRt`/`MidiClockRt`/`SourceState` embedding and accessors (`beat_at`, `set_bpm_at`, `bpm_eff`, `time_sig`, `is_playing`), `TransportSnapshot`, `TransportSource`, the §7.4 stop table (ERRATA E1); `ArrangementOutput` / `TrackTimeline` / `TimelinePlay` per tick (what each track plays in Arrangement mode); `TrackMode` + Back-to-Arrangement semantics (§9); arrangement layer of slots (`arr_value`, `arr_active`, `arr_overridden`) written at step 1c, before 05's modulation step 3; `ClipEnvelope`, `EnvMode`, `eval_lane` evaluator (shared for clip envelopes); `cascade_remove_clip`; file layout and per-file tags for `performance/` and `mappings/` (§16.1, ERRATA E18); recording consumes `RtEvent::ClipStarted/Stopped/SceneLaunched` | lux-show |
| **07** | Query/notification payloads: `arrangement.recording` (live take overlay: ghost clips/points, non-document), transport/chase status (`ChaseStatus`), waveform binary stream (`Waveform` stream kind, `.lxpeaks`), `LoadReport`/`MigrationReport`/`RecoveryCandidate` dialogs, import plans (`XsqImportPlan`, `FseqImportPlan`), offline render progress; Back-to-Arrangement indicator (`bta_needed` in Readback) | lux-show, lux-model |
| **08** | Commands for auto-arrangement (`PlaceClip`, `SetPoints`, `AddMarker`, `SetTempoPoints`) usable in transactions; tempo-map fitting (`fit_tempo_map(beats, downbeats) -> TempoMap`); `OfflineRenderJob` (`LayoutFrames`) for evaluation; `AudioReference.analysis` slot for 08's analysis asset | lux-show, lux-seq |

### 27.2 What 06 consumes

| From | Item (type names) | Used for |
|---|---|---|
| **01** | `Id<T>`, `IdGen`, `IdMap`, `Document`, `DocPath`, `ParamPath`, `ParamMeta`, `Value`, `ParamRegistry`; `Command`, `CommandHandler`, `ApplyCx`, `Applied`, `Change`, `CommandEnvelope`, `UndoLog`/`UndoEntry` (for persistence and GC roots), `CoalesceKey`, `GroupRef`; `DirtyClass::ARRANGEMENT`, `DirtySet`; `CompiledShow.arrangement`, `ParamTable` (path → `SlotId`), `ShowSwap` (`slot_carry`), `Epoch`; `RtState`, `SlotState` (with SC-06-2 fields), `ControlEvent`, `RtEvent`, `Readback`; `SourceTag` and `ClientKind` (01 §5.3/§6.5, ERRATA E11; used for record modes); Render tick order (01 §8.1 steps 1a–1c, ERRATA E19); single channel table (01 §9); `MonoNs`, `ClockMap`, `VirtualClock`, `sleep_until`; Worker pool, Graveyard; `rt_section!`, allocation guard; `OutputOverrides` (marker blackout); journal hooks, recovery orchestration, `RuntimeStateFile`; `LuxError` | everything |
| **02** | `Graph` + JSON schema + `migrate::graph::*` steps; `NodeRegistry` (param migrations); `GraphOwner::Clip { track, clip, voice }` (02 owns the enum, ERRATA E9); `NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop}` (ERRATA E10); `TimeInfo` fields; `RenderCore`/`RenderBackend` for offline rendering with a `deterministic` flag; `OfflineEvaluator`; media node SDK for `lux.media.seq@1`; `LibraryGraph`, `LibraryVersion` | clip content, offline render, library |
| **03** | `Stage` kinds + schemas; `ModelNameMap`; **`XlightsChannelMap`** (requested); `PixelTable` (pixel indices for `SeqChannelMap`); `SelectionExpr` (export selection, xsq group masks); `fpp_channel_outputs` exporter; importers for xLights layout (prerequisite of `.xsq` import) | FSEQ/xsq mapping, persistence |
| **04** | `OutputPlan::channel_map() -> ChannelMap`; `ColorPipeline::run` (offline, `dither = off`); JSON Schemas for 04 payloads; FPP discovery listing (`DiscoveredDevice` kind FPP); `TcGen` jobs and `lux-output::tc` encoders for Art-Net Timecode/FPP multisync (04 §8.9); `ChannelOverlay` (M6, requested) | FSEQ export/raw replay, network TC generation |
| **05** | `Track`, `Clip` (fields `graph`, `ref_bpm`, `length`, `loop`, `envelopes: IdMap<EnvelopeId, ClipEnvelope>`, end behaviour; ERRATA E10), `Scene`, `TimeSig`, `MixerProgram.track_order`, track player consuming `ArrangementOutput` (05 §11 R1–R9); `SessionCommand::RemoveClip` calling `cascade_remove_clip` **(05 to confirm)**; `RtEvent::ClipStarted/ClipStopped { track, clip, at_beat, song_secs, content_offset, transition, … }`, `SceneLaunched` (05 §21.1 names); `Quantize` for Back-to-Arrangement; tempo-input semantics and sub-state types (`TapState`, `LinkRt`, `MidiClockRt`, `SourceState`; `LinkSnapshot` on C18, `MidiClockSnapshot` on C36, Link writer via `link_cmd_rt` for the Lead policy); `AudioFeatures` (AudioFollow; offline format for the reference analysis); modulation stack accepting Modulate-mode clip envelopes as sources (offsets via 02 `ModSink`) | transport inputs, playback, recording, interplay |
| **07** | Requirements: arrangement editor gestures map to our commands with coalescing keys; sync calibration UX; recovery/migration dialogs; show mode | — |
| **08** | Music analysis asset (beats, downbeats, sections, energy) referenced by `AudioReference.analysis`; generated arrangements via commands; branch merge usage (M6) | tempo fit, auto-arrangement |

---

## 28. Spine changes (resolved)

All of 06's proposed spine changes were **accepted** by `ERRATA-review-1.md`, several with mandatory amendments. They are **folded into the spine** and the affected specs, and this spec has been rewritten to the accepted form. The table is kept as history.

| ID | Spine § | Change (as accepted) | Status |
|---|---|---|---|
| SC-06-1 | §9, §13 (and 01 §25.2) | **Single transport owner: 06.** 06 §7.2 defines the one `TransportState`/`TransportSnapshot`, which absorbs 05's beat anchor (`anchor_beat`/`anchor_mono`), `time_sig`, `nudge`, `beat_at(t)`, `beat_at_wire`, `TapState`, `LinkRt`, `MidiClockRt` and `source_state` (flywheel). There is one `TransportSource` = {Internal, AudioFollow, AudioRef, Link, MidiClock, Timecode(kind)}, one `TransportOp` (§7.3) and one stop table (§7.4). 05 keeps the input semantics (tap, nudge, Link, MIDI clock, AudioFollow, arbitration, flywheel), launch quantization and the session engine. | **Folded into spine** with the mandatory merge (ERRATA E1). |
| SC-06-2 | §5.2 (01 §5.3 `SlotState`) | `arr_value`, `arr_active`, `arr_overridden`, `env_value`, `env_abs_active` in `SlotState`; Readback `arr_mask` and `bta_needed`. | **Folded into spine** (01 §5.3). Watch the SlotState size budget (≤ 128 B); 06 may move the fields into a parallel array if needed. |
| SC-06-3 | §5.1 thread table, 01 §9 | Audio-out callback context (reference playback, LTC generation); channels C22–C28; LTC decoding on the Audio analysis thread. | **Folded into spine.** Amended: 01 §9 is the single channel table, and the old C19 is split so each channel has one producer: `tc_io` (C19, IO) and `tc_ltc` (C29, Audio analysis) (ERRATA E20). |
| SC-06-4 | 01 §7.2 | `DirtySet.arrangement: ArrDirtyDetail` (tempo, lanes, groups, auto_lanes, markers). | **Folded into spine.** |
| SC-06-5 | §12 | Refined project layout (§16.1). | **Folded into spine** with amendments (ERRATA E18): §16.1 also lists 05's `performance/cues.json`, `mappings/routes.json` and `mappings/profiles/`, and is the single authority for files and per-file tags, which every spec uses. `.user/` is optional and non-Document; 07 decides whether to use it (SC-07-2). |
| SC-06-6 | §12, 02 §17.3 | sha256 for every persisted content hash. | **Folded into spine**, extended (ERRATA E17): user node type names persisted in graph JSON use the sha256 `AssetRef`. Blake3 is limited to non-persisted cache keys and derived IDs. |
| SC-06-7 | §6 / 02 §15 catalogue | Node `lux.media.seq@1`. | **Folded into spine** for the node. The proposed `GraphOwner::TimelineAlt` was **replaced** by 02's unified `GraphOwner::Clip { track, clip, voice }` (voice 1 for self-crossfades; ERRATA E9, §6.3). |
| SC-06-8 | §12 "Migrations are pure functions vN → vN+1" | Project-level migrations, semver rules (major refuses, minor preserves unknown fields), pre-migration backup zip. | **Folded into spine.** |
| SC-06-9 | 01 §5.4 `LiveOp` / §9 `ControlEvent`, 01 §8.1 | Extended `TransportOp` (single definition in §7.3); transport events drained before the transport advance. | **Folded into spine.** 01 §8.1 now defines the order explicitly (ERRATA E19): 0 swap; 1a drain transport events; 1b transport advance; 1c arrangement process; 2 remaining events + 05 launch scheduling; 3 modulation; … |
| SC-06-10 | §14 milestones | FSEQ reader + `lux.media.seq@1` node in M3. | **Folded into spine.** Export and `.xsq` stay in M4. |

Related errata applied to this spec beyond its own SCs: E6 (slot-only addressing of the arrangement layer), E10 (05's `RtEvent`/`Quantize`/`Clip` names, `NodeEvent::ClipLaunch`), E11 (`SourceTag` from 01), E12 (network timecode generation on Output `TcGen` jobs) and E15 (unified M0).

## 29. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q-06-1 | Canonical timeline unit | (a) integer ticks/µs by lane time base (this spec); (b) f64 beats everywhere; (c) f64 seconds everywhere | **(a)**: exact, deterministic serialization and merges; supports both musical and timecode shows. |
| Q-06-2 | Timeline clips reference or copy session clips | (a) reference `ClipId` with `MakeUnique` (this spec); (b) always copy on placement/record (Ableton) | **(a)**: fixing an effect once fixes it everywhere, which suits lighting. Recording creates references too; the Studio makes "linked" visible (badge) and offers Make Unique. Needs 05 agreement. |
| Q-06-3 | Clip overlap on a lane | (a) none (Ableton); (b) ≤ 2 with crossfade (this spec); (c) unlimited layering | **(b)**: crossfades between consecutive looks are common in lighting. Layering belongs to multiple tracks. |
| Q-06-4 | Tempo map vs Link while arrangement plays | Lead (arrangement drives Link) / Follow (Link drives) / disconnect | **Lead** by default; Follow available with drift warnings (§7.7). |
| Q-06-5 | Audio master clock vs engine clock | (a) audio device clock drives the transport (this spec); (b) engine clock drives, audio resampled to follow | **(a)**: no resampling artefacts and sync where it matters (at the speakers). (b) only for multi-engine clusters (M6). |
| Q-06-6 | FSEQ import playback space | (a) pixel mode (default) + raw passthrough later; (b) raw passthrough only | **(a)**: mixable with our content. Raw mode (M6) for bit-exact DMX/non-pixel channels; needs 04 `ChannelOverlay`. |
| Q-06-7 | `.xsq` effect translation scope | bake only / whitelist translation / full | **Bake in M4**, whitelist of ~12 effects in M6, never "full" (moving target). |
| Q-06-8 | "Save as older version" | support down-migrations / no | **No.** Offer "export as previous-minor" only when no newer-minor fields are in use (detectable). Otherwise users keep a backup (`.backup/` makes this easy). |
| Q-06-9 | Persist undo history by default | on / off | **Off** (01 Q6): storage and privacy; digest-gated restore when enabled. |
| Q-06-10 | Zip projects: extract to working dir vs in-place random access | extract (this spec) / VFS over the zip | **Extract**: simplest, supports autosave and mmap of stored blobs. Revisit for very large zips (> 10 GB) with an in-place read path for Stored entries. |
| Q-06-11 | Git merge driver | ship `lux-merge` / rely on per-entity files + `project check` | Rely on per-entity files + `check --fix` through M5; ship `lux-merge` in M6 with the Document 3-way merge shared with 08 branches. |
| Q-06-12 | Video renders of the 3D stage | engine StageSplat / drive Studio's three.js offline / own engine 3D renderer | **StageSplat** in M5 (good enough for previews and social media); evaluate Studio-driven capture (step the engine with `VirtualClock`, capture WebGPU canvas) for beauty renders. Do not build a second 3D renderer. |
| Q-06-13 | LTC decoder: own vs libltc FFI | own Rust / libltc (LGPL) | **Own** (≈ 400 lines, allocation-free, no LGPL linking); libltc as a CI cross-check only. |
| Q-06-14 | FSEQ default step for exports | 25 ms (40 fps) / 50 ms / match render_hz | **25 ms**: xLights/FPP convention. Warn when the project uses effects faster than 20 Hz with a 50 ms step. |
| Q-06-15 | Automation on Session (non-arrangement) clips beyond envelopes | clip envelopes only / per-clip automation lanes in song time | **Envelopes only** (Ableton model). Song-time automation lives in the arrangement. |
| Q-06-16 | Arrangement automation during a session override (SA-5) | keep playing (Ableton) / suspend for the overridden track | **Keep playing** (default) with a per-project toggle `automation_follows_override`. |
| Q-06-17 | Tempo-map edit while playing: re-anchor by beats or seconds (X13) | beats / seconds / user choice | **Beats** for Musical projects, **seconds** for Absolute projects and under TC/audio chase (the authority's axis). |
| Q-06-18 | FPP master sync cadence and multicast address | follow FPP defaults (VERIFY) / configurable | Configurable, defaulting to the values verified against FPP `MultiSync.cpp`. Pin with I-06-4. |

---

Reconciled with ERRATA-review-1 (E-items: E1, E6, E9, E10, E11, E12, E15, E17, E18, E19, E20; spine verdicts SC-06-1 to SC-06-10).
