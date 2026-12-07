# Errata — Review 1 (NORMATIVE)

> This file **overrides** the subsystem specs (01–08) and the spine wherever they conflict. It records the consistency review's resolutions, the accepted/rejected spine changes, and the unified M0 scope.
> When the specs have been reconciled, this file is kept as history.

## Unified M0 scope (authoritative)

- Workspace and CI on Linux/macOS/Windows. M0 crates: lux-core, lux-model, lux-stage, lux-graph, lux-render (CPU only), lux-mixer, lux-show (transport only), lux-ic, lux-color, lux-output, lux-engine, tools/lux-recv. Not in M0: lux-api, lux-io, lux-ai, apps/studio.
- lux-core: Id<T>/IdGen, MonoNs/FrameIndex/Beats, SystemClock and VirtualClock, hybrid sleep_until, ThreadClass with Linux SCHED_FIFO promotion and nice fallback (no-op plus warning on macOS/Windows), rt_log!, FixedRing, allocation-guard global allocator.
- Threads: Control (load plus synchronous full compile), Render, rayon render pool, Output, Supervisor (heartbeat logging only). No Compiler, IO, API, Audio, Link or Preview threads.
- Loader: read-only directory project subset (project.json, stage/stage.json, stage/props.json, stage/controllers.json, content/graphs/*.json, performance/mixer.json), deserialized directly into the imbl Document, with a SchemaTag major-version check. No commands, undo, save, migrations framework or assets.
- Stage (03): Line and Matrix models (orientation, start corner, zigzag, strings x nodes x strands); full CPU PixelTable compile (pos, topo, emitters, strands, wire layouts, topo_version); selections all/prop:/tag: with | & ! resolved to PixelSet::Ranges; PatchTable for Art-Net/sACN/DDP controllers (Sequential/Absolute/PortNative, null_pixels_start, reverse, Gap); layout_json exporter for the receiver. No canvases, buffer sets, remap or kNN.
- Graph (02): PortType subset (Frame, Field/PixelSignal Color, Scalar, Color, Selection), JSON schema luxgraph/graph@1.0.0, NodeRegistry, minimal compiler (resolve, validate, infer, rate check, cycle error, DCE, schedule, linear-scan allocation, keep/fresh state plan), Rasterize as the only auto-converter, CPU Pixel VM with fusion off, ParamBlock reading 01 slots, StateStore initial install via ShowSwap, catch_unwind with Black policy.
- Built-in nodes (about 15): gen.solid, gen.gradient, gen.rainbow, gen.chase, gen.sparkle, gen.noise, gen.test_pattern, topo.chase_strand, fx.brightness, comp.blend (Normal/Add/Multiply/Screen/Max via lux-render::blend), comp.selection_mask + sel.by_tag, ctl.lfo, ctl.time, struct.graph_input/output, struct.constant_*. Graphs are hand-written JSON.
- Mixer (05): two content tracks, each with one fixed graph from mixer.json; ChannelStrip opacity/intensity/mute/blend (5 modes); master linear intensity; MixerProgram Clear/EvalTrack/Composite/MasterOut on CPU, zero-alloc.
- Transport (single owner, 06 lux-show::transport): Internal source, constant BPM, Play/Stop via CLI flags, TransportSnapshot feeding TimeInfo (beat, bpm, beat_phase).
- Compile and swap (01): full non-incremental compile to CompiledShow (CompiledStage, 2 graph programs, mixer program, output plan), published through ArcSwap plus swap ring plus epoch ack; slots plus ControlEvent::SetSlot ring.
- Colour (04): CPU pass into FrameOut.encoded: output brightness → Native calibration → Preserve gamut → explicit-W merge and greedy W extraction (RGBW) → Linear/ReceiverGamma encode → 8-bit quantize and pack, with colour order.
- Output (04): Art-Net ArtDmx+ArtSync, sACN data (+sync, stream-terminated x3 on shutdown), DDP with push; plan compile for ws2811/ws2812b/sk6812_rgbw/generic_rgb8/generic_rgbw8 (170/128, no split, reverse, nulls, E0401–E0403, E0410); Output thread TimerQueue, FreeRun and FrameLocked fixed offset, Burst pacing, armed/blackout atomics, Linux sendmmsg with send_to fallback; static interface by IP; IC database schema, loader, 5 entries and max_hz calculator.
- CLI: `lux-engine run --project --hz --arm --set path=value --bpm --play` (--set goes to ControlEvent::SetSlot via Control); `render-frames` (offline VirtualClock); SIGINT/SIGTERM graceful (black plus sACN terminate); SIGUSR1 blackout toggle. FrameStats and output counters logged every 5 s.
- tools/lux-recv virtual receiver: Art-Net, sACN with multicast join, DDP using lux-output::decode; terminal and spatial PNG output via layout_json.
- Tests: golden packets (Art-Net/sACN/DDP, tshark-checked); decoder round-trips; matrix wiring bijection and PixelTable invariant proptests; patch unit tests; §5.5 blend golden values; two-track golden frame end-to-end through lux-recv; node panic fault injection; compiler-never-panics proptest; demo project load; blocking CI steady-state zero-allocation test covering render, mixer, colour and output.

## Issues and resolutions

### E1 [blocker] — 05-mixer-performance.md, 06-arrangement-persistence.md, 01-engine-runtime-api.md

**Problem.** There are two incompatible `TransportState` structs, both said to live in `RtState` and both in `lux-show::transport`. 05 §8.1 defines a beat-anchor model: playing, anchor_beat, bpm, nudge, time_sig, tap, link, midi_clock, beat_at(). 06 §7.2 defines a song-time model: PlayState, SongTime pos, rate, bar, loop/punch, recording, session_bpm. 05's launch scheduler (§9.3) calls `tp.playing`, `tp.beat_at()` and `tp.time_sig`, and none of these exist in 06's struct. The source enums also disagree. 05 `TempoSource` has {Internal, Link, MidiClock, AudioFollow, Timecode}; 06 `TransportSource` has {Internal, AudioRef, Timecode(kind), Link, MidiClock} and no AudioFollow. `TransportOp` differs between 01 §5.4, 05 §8.3 (Locate(Beats|Tc)) and 06 §7.3 (Play{from}, LocateTarget, SetLoop…). Stop semantics conflict as well: 05 keeps session clips running in show time, while 06 has a double-stop return to start and `arrangement_stop` policies. Both the 05 and the 06 M0 sections also define their own M0 transport.

**Resolution (normative).** Accept SC-06-1 and have a single owner. 06 §7.2 defines the one `TransportState` and `TransportSnapshot`. It must absorb 05's fields: beat anchor (anchor_beat/anchor_mono), time_sig, nudge, beat_at(t), beat_at_wire, TapState, LinkRt, MidiClockRt and source_state (Flywheel). Use one enum `TransportSource` = {Internal, AudioFollow, AudioRef, Link, MidiClock, Timecode(kind)}. 05 §8 is rewritten to own only the input semantics (tap, nudge, Link, MIDI clock, AudioFollow arbitration and flywheel) and to call 06's accessors. 05 §9.3 uses `snapshot.beat_at()` and `snapshot.time_sig`. 01 §5.4 replaces its `TransportOp` list with a reference to 06 §7.3. Write one stop-semantics table in 06 §7.4 that covers session tracks (05 rule: keep running unless `stop_stops_clips`) and arrangement tracks (06 `arrangement_stop`). Remove the transport item from 05 §21 M0; it is covered by 06 M0.

### E2 [blocker] — 02-node-graph.md, 01-engine-runtime-api.md

**Problem.** The node-state carry-over protocol is specified twice, and the two versions contradict each other. 01 §7.6: `StateKey{instance: InstanceKey, node, slot: u16, signature: u64}`. Fresh state is pre-built on the Compiler thread and moved through the `ShowSwap` ring as an indexed `new_states` array with `carry` index pairs. A key that disappears is retired at once to the Graveyard thread. 02 §8.5: `StateKey{instance: GraphInstanceId, node, slot: u32}` with no signature (a fingerprint lives in StateDesc instead). Fresh state is built on the Control thread. The `InstallPackage` is published inside the immutable, Arc-shared `CompiledShow`, so Render cannot move out of it. That contradicts both 02's own 'never inside CompiledShow' rule and 01 S1. Render holds a `HashMap` store, sends retired entries to a graveyard ring 'to Control thread', and keeps orphans for a 60 s STATE_GRACE that 01 does not have. Implementers cannot satisfy both specs.

**Resolution (normative).** 01 §7.6 is normative for transport and ownership: ShowSwap ring, Compiler-built fresh objects, Graveyard thread, epoch ack. Rewrite 02 §8.5 to plug into it. (a) Use 01's `StateKey` with `signature` = 02's fingerprint, and `InstanceKey` = 02's `GraphInstanceId` (one name only; 02 owns the hash definition). (b) `InstallPackage` becomes 01's `StatePlan` plus `new_states` inside `ShowSwap`; delete 'published inside the new CompiledShow'. (c) Keep migrate_into on Render. (d) Implement STATE_GRACE off-RT: retired orphans go to the Graveyard, which keeps them for 60 s in a keyed pool. When the Compiler's next StatePlan references a pooled key, the object is re-injected as a 'fresh' entry through ShowSwap. Render never retains orphans. (e) Render's store is the indexed array from 01, not a HashMap. Add the grace pool to 01 §7.6 as a Graveyard responsibility.

### E3 [blocker] — 03-stage-mapping.md, 04-output-protocols.md, 00-architecture.md

**Problem.** There is a crate cycle and the controller/port document model is duplicated. 03 §12.1 `Controller.protocol: ProtocolConfig` embeds a 04-specified type. 04 §3 defines those payloads (ControllerOutput, ProtocolSettings, ColorProfile…) in `lux-output::doc` and `lux-color`, so lux-stage would depend on lux-output. SC-03-6 adds lux-output → lux-stage, and 04 §2.1 lists lux-output's dependencies without lux-stage even though `compile_output_plan` takes `&Stage` and `&PixelTable`. The result is a cycle. Fields are also duplicated with different shapes. `enabled` appears on both Controller and ControllerOutput. `transport.iface` (03) overlaps `InterfaceSel` (04). `rate_hz` (03) overlaps `DeviceTiming::FreeRun{hz}` (04). `universe_size` (03) overlaps `UniverseLayout.channels_per_universe` (04). `PortAddressing::Absolute{universe}` (03) overlaps `UniverseLayout.start_universe` (04). `Port.brightness/gamma/max_current_ma` (03) overlap 04's ColorProfile, EncodeCurve and PowerModel; 'gamma' contradicts SC-04-1's look/encode split. The type is named `ProtocolConfig` in 03 and `ProtocolSettings` in 04.

**Resolution (normative).** Put the data-only output document types (ControllerOutput, PortOutput, ProtocolSettings, UniverseLayout, ColorProfile, Calibration, LookCurve, EncodeCurve, PowerModel, Psu, InjectionZone, SafetyCaps) in a module that has no runtime dependencies. Use `lux-stage::output_doc`, with field specs owned by 04, or a tiny `lux-output-doc` crate that depends only on lux-core and lux-ic. Then lux-stage → output_doc, and lux-output/lux-color → lux-stage. Update spine §13 accordingly. Merge the fields. 03's `Controller` keeps identity, transport endpoint, ports and runs, enabled, tags and discovery. Everything protocol-, timing-, colour- and power-related comes from 04's embedded `ControllerOutput`/`PortOutput`. Remove 03's `rate_hz`, `universe_size`, `Port.gamma`, `Port.brightness` and `Port.max_current_ma`, or turn them into thin references to 04's fields. Keep a single addressing description: 03 `PortAddressing` with universe/start_channel, and 04 `UniverseLayout` covering only packing conventions (170/128, split, pad). Use one name, `ProtocolSettings`.

### E4 [major] — 04-output-protocols.md, 03-stage-mapping.md, 01-engine-runtime-api.md

**Problem.** The stage → output compile interface does not match. 04 §4.1 `compile_output_plan` consumes `PortPixelMap {port → [IndexRun], version}` and `FixtureChannelMaps`. 03 provides neither; it provides `PatchTable` (§12.3, with Dark segments, DmxSlot layouts and wire_nodes) and `ChannelTable`. 01 §7 and §25 consume `compile_pixel_table(&Stage) -> PixelTable`, while 03 provides `StageCompiler::compile(...) -> CompiledStage` (SC-03-1). 01's `CompiledShow` has separate pixel_table and canvases fields but no patch, channels or buffers. The port param path also differs: 03 SC-03-5 uses `/outputs/{controllerId}/ports/{i}/…` and 04 uses `/outputs/{id}/ports/{portId}/brightness`, but 03's Port has only `index`, no id.

**Resolution (normative).** Rewrite 04 §4.1 and §4.8 to consume `&PatchTable` (incremental versioning per PatchController) and `&ChannelTable`. Map PatchSegment::Pixels, Dark and Dmx to 04 Segments, and delete PortPixelMap and FixtureChannelMaps. Update 01 §7.4: `CompiledShow.stage: Arc<CompiledStage>` (pixel_table, canvases, buffers, patch, channels, surfaces). Update 01 §25 to name `StageCompiler::compile`. Fix the port path as `/outputs/{controllerId}/ports/{portIndex}/{param}`, using the physical port number, which is stable by definition, in 03 SC-03-5, 04 §3 and 04's param list.

### E5 [major] — 02-node-graph.md, 01-engine-runtime-api.md

**Problem.** 02 and 01 disagree on compile threading and on the value fast path. 02 §6.16 compiles each graph instance on Workers with per-graph generations, and Control installs results itself. 01 §7.1/§7.5 (SC-2) has one serial Compiler thread doing latest-wins whole-show compiles. 02 §4.7 publishes value edits through `ParamDefaultsUpdate`, an `ArcSwap` defaults array read by Render. 01 §7.3 uses `ControlEvent::SetDocValue` into `SlotState.doc_value`. The ArcSwap path is also an RT-safety problem: if Render's load guard holds the last reference after Control stores a new array, the drop happens on Render, which violates 01 S3.

**Resolution (normative).** 02 §6.16: per-graph generation coalescing runs inside the Compiler thread's job. The Compiler fans out per-graph codegen and shader compiles to Workers and gathers the results. Only the Compiler assembles the `CompiledShow`; Control only publishes. Delete `ParamDefaultsUpdate` from 02 §4.7 and §8.3. Doc-value edits go through 01's `SetDocValue` to `SlotState.doc_value`, and ParamBlock composition reads slots.

### E6 [major] — 02-node-graph.md, 05-mixer-performance.md, 01-engine-runtime-api.md, 06-arrangement-persistence.md

**Problem.** No spec owns live parameter storage. 02 §3.7/§8.3 reads `LiveParamTable` (LiveBindingId + ParamSlotId) and says its owner is '05/01'. 05 §2/§23 lists `LiveParamTable` as consumed from 02. 01 §5.3 already defines the live-value store as `RtState.slots: [SlotState]` addressed by `SlotId`. 06 writes the arrangement layer into SlotState, while 02 §23 says automation writes `LiveParamTable`. That leaves three addressing schemes for one value.

**Resolution (normative).** Remove `LiveParamTable` and `LiveBindingId` from 02. `ParamLayout` holds, per param slot, the 01 `SlotId` allocated by the Compiler from `ParamTable`. ParamBlock composition becomes base = `slots[id].smoothed`, then in-graph wiring, then the `ModBlock` offset, then clamp. 02 keeps ownership of `ModSink`/`ModBlock` (offset buffer). 05 writes offsets through `ModSink`. 06's arrangement layer and 02's live recall/morph write SlotState fields only. Update 05 §23 and 02 §23 consume tables.

### E7 [major] — 04-output-protocols.md, 01-engine-runtime-api.md

**Problem.** Output-side plan swap and frame/plan consistency are underspecified. 01 S2 has Output use the plan from `FrameOut.show` (Arc carried in the frame). 04 §10.7 pushes a prebuilt `OutputRtPackage` via `OutputCmd::InstallPlan` before the ShowSwap and activates it at the 'matching epoch'. Two mechanisms are described without a single rule. Worse, 04 §5.10's GPU colour path reads back the encoded arena with +1–2 frames latency. A published `FrameOut` could then carry the new epoch's show and plan but bytes encoded with the old epoch's layout, which breaks S2 right at swaps. It also adds 1–2 frames to input-to-photon, which conflicts with SC-11.

**Resolution (normative).** 01 §8.2: `FrameOut.epoch` and `.show` must identify the epoch that produced `encoded`. On GPU, Render tracks in-flight readbacks tagged with their epoch and Arc, and publishes a FrameOut only when its bytes are ready, with that epoch's Arc. 04 §10.7: `pending_pkg` is activated exactly when `FrameOut.epoch == pkg.epoch`; `FrameOut.show` is used only for plan lookups, and runtime mutable state comes from the package. State the GPU-path latency in 01 SC-11, for example 'GPU colour path adds the readback latency; CPU colour path below the 200k threshold does not'.

### E8 [major] — 04-output-protocols.md, 05-mixer-performance.md

**Problem.** The master level and limiter inputs do not match. 04 §3, §5.11 and §23 consume a `/master/brightness` slot and an 'output-safe limiter multiplier slot' from 05, and stage 1 computes `master · output · port · prop`. 05 drops `/master/brightness` (SC-05-2, SC-05-9). It applies `/master/intensity` linearly in the mixer and applies the strobe limiter directly to the master Frame before the colour pipeline, with no multiplier slot. As written, master is either applied twice or not at all.

**Resolution (normative).** Edit 04 §3, §5.1 stage 1, §5.11 and §23. Stage 1 = `output · port · prop_brightness` only. Remove the `/master/brightness` and limiter-multiplier inputs: 05's master Frame arrives already intensity-scaled and strobe-limited. Keep 04's per-output brightness and power limiting. Fix the 02 §ctl.param_in example path to `/master/intensity`.

### E9 [major] — 02-node-graph.md, 05-mixer-performance.md, 06-arrangement-persistence.md, 01-engine-runtime-api.md

**Problem.** Graph-instance identity cannot express two instances of the same clip on one track. `GraphOwner::Clip{track, clip}` (02 §4.2) hashes to one `GraphInstanceId`. 05 needs up to two instances per track, including retrigger/crossfade of the same clip, plus a transition instance (`Transition{track}`, SC-05-6). 06 shares one instance across a session slot and all timeline placements, and needs `TimelineAlt{track, clip}` for self-crossfades (SC-06-7). Each spec patches the enum differently, and state keys would collide on A→A crossfades.

**Resolution (normative).** 02 owns the enum. Define it as `GraphOwner::Clip{track, clip, voice: u8}` (voice 0 is shared by the slot and timeline placements per 06 §6.3; voice 1 is used for overlaps or self-crossfades from either 05 or 06), plus `Transition{track}`, `Insert`, `Modulator` and `Preview`. Drop `TimelineAlt`. Update 05 §10.5, 06 §6.3 and 01 `InstanceKey` docs.

### E10 [major] — 05-mixer-performance.md, 06-arrangement-persistence.md, 02-node-graph.md, 01-engine-runtime-api.md

**Problem.** 05 and 06 have shape and name mismatches. (a) `RtEvent::ClipStarted`: 05 §24 has `{track: u16, clip: u32, at_beat, frame}`; 06 §10.1 needs `{track_idx, clip_idx, song_secs, content_offset, transition}`. (b) 06 consumes `Quant`, but 05 defines `Quantize`. (c) 06 needs `Clip.envelopes: IdMap<EnvelopeId, ClipEnvelope>` and `ref_bpm`, but 05 §3.3's `Clip` has neither. (d) `ClipEvent` means three things: the 01 ControlEvent payload, 05 §9.2's struct with ClipEventKind {Press, Release, …}, and 02's lifecycle `ClipEvent{Launch, Retrigger, Stop}` delivered as NodeEvents.

**Resolution (normative).** 05 §24: add `song_secs`, `content_offset` and `transition` to `ClipStarted`/`ClipStopped`; 06 §10 then uses 05's names. 06 uses `Quantize`. 05 §3.3 `Clip` adds `envelopes` (type from 06) and `ref_bpm`. Rename 02's lifecycle event to `NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop}` and keep `ClipEvent` as the 05 control payload. Update 01 §9's comment on `ControlEvent::Clip`.

### E11 [major] — 01-engine-runtime-api.md, 05-mixer-performance.md, 08-ai.md, 06-arrangement-persistence.md

**Problem.** `SourceTag` is used everywhere and defined nowhere. 01's `ControlEvent::SetSlot{source}` uses it, 05 uses `SourceTag::AutoPilot`, 08 requests `SourceTag::CoPilot`, and 06 needs touch-vs-MIDI for record modes; each spec assumes another one owns it. The client kind lists also diverge: 01 Origin has Studio/Remote/Agent/OSC/Script, 07 has 'studio'|'studio-web'|'studio-show', and 08 adds CoPilot.

**Resolution (normative).** 01 §5.3 defines `SourceTag` in lux-core::rt (Copy, u8): {Ui, Midi, Osc, Hid, Key, Api, Agent, CoPilot, AutoPilot, Cue, Automation, Script}. 01 §6.5 Origin defines `ClientKind` = {Studio, StudioWeb, StudioShow, Remote, Agent, CoPilot, Osc, Script}. 05, 06, 07 and 08 reference these definitions instead of re-declaring them.

### E12 [major] — 06-arrangement-persistence.md, 04-output-protocols.md, 01-engine-runtime-api.md

**Problem.** Output socket ownership is violated. 06 §2 and §12 generate Art-Net Timecode (UDP 6454) and act as FPP multisync master by sending from the IO thread. That contradicts 01 Invariant T2 and SC-04-5, under which Output is the only writer of output sockets and IO only receives on cloned handles. 04 SC-04-7 also hands FPP multisync to 06 without saying which thread sends.

**Resolution (normative).** 06 §12 timecode generators become Output periodic jobs (04 §10 TimerQueue job kind `TcGen`). Output reads `TransportClock` (06 C22) and the frame-rate grid, keeping packet encoders in lux-output. MTC (MIDI) and LTC (audio callback) stay where they are. Add the job kind to 04 §10 and note it in 01 T2.

### E13 [major] — 08-ai.md, 04-output-protocols.md, 07-studio-ux.md

**Problem.** The camera-scan test pattern interface does not match. 04 defines `OutputCmd::TestPattern{dev, pattern, frame_exact}` per device on encoded bytes. 08 §3.2 and §13.3 install a `ScanPatternProgram` with `Arc<[SlotSpec]>` where 'Output does bit tests per pixel'. Output has only wire bytes after colour order, W extraction and encode curve; it has no pixel identity. 08 needs an exclusive takeover across devices, which 04 does not define. A dropped Arc on Output also risks a last-reference free on an RT thread. 07 R10 adds an `output.test_pattern` API with yet another shape.

**Resolution (normative).** Generate scan and test patterns on Render as a master-Frame override, so bits map to PixelTable indices. The override passes through a 'scan' ColorProgram (calibration and dither off, fixed W policy). Output only records `pattern_sent{id, mono_ns}` per device. 04 defines `ScanMode{program, devices}` (exclusive, refused under show lock, cleared by blackout/panic, per SC-08-5) and the `TestPattern` enum shared with 07 R10. 08 §13.3 targets that interface. Programs are retired via the Graveyard.

### E14 [major] — 02-node-graph.md

**Problem.** There is a real-time ownership violation in 02 §8.5 step 3. On the CPU backend, per-pixel state remap 'happens on the Control thread before publication from a snapshot'. That reads Render-owned buffers from another thread (Invariant T2), which is a data race, and no channel exists to produce such a snapshot.

**Resolution (normative).** Do the CPU per-pixel remap on Render at swap time. Use a gather into a pre-allocated new buffer supplied fresh in `ShowSwap`, split across the render pool and bounded by pixel count. The alternative is for Render to publish a copy on request, but the in-place gather is simpler. The old buffer is retired.

### E15 [major] — 01-engine-runtime-api.md, 02-node-graph.md, 03-stage-mapping.md, 05-mixer-performance.md, 06-arrangement-persistence.md, 07-studio-ux.md, 08-ai.md, 00-architecture.md

**Problem.** The M0 sections are inconsistent and not minimal. 02 M0 has 'live param writes through the API', but 01 SC-10 has no network API in M0. 07 M0 builds the Studio and an LXB1 parser, although the spine puts Studio in M1 and no streams exist. 08 M0 adds lux-ai, LGX v0 'used to author the M0 fixture graphs' (which puts AI on the M0 critical path) and scan codes, while 02 says graphs are hand-written JSON. The loader is defined twice: 01 has a 'JSON fixture' loaded via create commands, and 06 has a read-only directory subset. 06's subset omits `stage/stage.json`, which 03 needs for emitter_order and controller_order. 02 M0 has about 25 nodes against the spine's 'at least 5 generators'. Transport is duplicated in 05 and 06. The receiver is placed as both `lux-engine receiver` (01) and `tools/lux-recv` (04). 03's default buffer set and 06's canonical writer and migration registry serve no M0 consumer, since there is no save.

**Resolution (normative).** Adopt the unified M0 list in this review. Edit each spec's milestone section. 01: no Command/undo in M0; the loader deserializes directly; `--set` goes through `ControlEvent::SetSlot`. 02: about 15 nodes, live writes via CLI. 03: no buffer set 0. 05: drop transport. 06: loader subset includes stage/stage.json; drop the canon writer and migration skeleton; keep the SchemaTag major check. 07: move the M0 content to M1. 08: move LGX v0 and scan codes to M2/M5, with no M0 items. Receiver: `tools/lux-recv` only.

### E16 [minor] — 04-output-protocols.md

**Problem.** 04 contradicts itself on stage order. In §2.3 the pass A order is brightness → explicit-W merge → calibration → gamut → extraction. The normative §5.1 order (SC-04-1) is brightness → look curve → calibration → gamut → W merge+extraction.

**Resolution (normative).** Fix §2.3 to match §5.1 (and add the look curve).

### E17 [minor] — 02-node-graph.md, 06-arrangement-persistence.md

**Problem.** Persisted hash algorithms are inconsistent beyond what SC-06-6 covers. 02 §5.1 names user node types after an asset's blake3 content hash (`user.shader/<blake3>`), and those names are persisted in graph JSON. 06's AssetRef is sha256.

**Resolution (normative).** Extend SC-06-6: user node type names use the sha256 AssetRef. Blake3 stays only for non-persisted cache keys (pipeline cache, wasm cache) and for derived inner NodeIds, which are deterministic and never stored as content hashes. Edit 02 §5.1 and §17.

### E18 [minor] — 06-arrangement-persistence.md, 05-mixer-performance.md, 07-studio-ux.md, 03-stage-mapping.md

**Problem.** The project layout has gaps and conflicts. 06 §16.1 lacks 05's `performance/cues.json`, `mappings/routes.json` and controller profiles. Schema tags differ: 05 uses `luxgraph/performance@1.0.0` and `mappings@1.0.0`, while 06 uses `mixer@1`, `clip@1` and `scenes@1`. 06 places per-user UI state in the project `.user/`, but 07 SC-07-2 keeps it client-local.

**Resolution (normative).** 06 §16.1 is the single authority for files and tags. Add cues.json, routes.json and `mappings/profiles/` there, and have 05 §23 adopt 06's per-file tags. Either drop `.user/` or define it as optional and non-Document, with 07 deciding whether to use it.

### E19 [minor] — 01-engine-runtime-api.md, 06-arrangement-persistence.md, 05-mixer-performance.md

**Problem.** The Render tick order is ambiguous. 01 §8.1 advances the transport at step 1 before draining control rings at step 2. 06 SC-06-9 needs transport events applied before the advance so a locate lands in the same tick, and 06 adds step 1b (arrangement). 05 executes launches at step 2 using that frame's beat.

**Resolution (normative).** 01 §8.1 defines the order explicitly: 0 swap; 1a drain transport events; 1b transport advance; 1c arrangement process (06); 2 drain the remaining events plus launch scheduling (05); 3 modulation; and so on.

### E20 [minor] — 01-engine-runtime-api.md, 06-arrangement-persistence.md, 05-mixer-performance.md

**Problem.** Some channels have more than one producer. C19 `timecode` (a triple buffer with one producer, IO) would also be written by the Audio analysis thread for LTC (06 §12.3). 05 §8.5 `link_cmd` is described as SPSC but has two producers, Render and Control.

**Resolution (normative).** Split C19 into `tc_io` (MTC, Art-Net, FPP) and `tc_ltc` (Audio analysis); the Render-side chase picks the active source. Split `link_cmd` into `link_cmd_rt` (Render) and `link_cmd_ctl` (Control). 01 §9 renumbers and absorbs the 04 and 06 channel additions in one table.

### E21 [minor] — 01-engine-runtime-api.md, 02-node-graph.md, 03-stage-mapping.md

**Problem.** 02 consumes several symbols nobody provides or that have other names. From 01: WorkerPool, JobHandle, EngineCaps, GpuContext, DeviceLostEvent, Watchdog, PreviewChannel, and CommandCtx (01 calls it ApplyCx). From 03: TopoColumns, where 03 provides a view over BufferColumns; `PixelTable.version`, where 03 has TopologyVersion and GeometryVersion; and remap identity '(prop_id, prop_index)', where 03 uses (emitter, wire node).

**Resolution (normative).** 01 §25 adds the engine-service types (WorkerPool/JobHandle, EngineCaps, GpuContext, DeviceLostEvent, PreviewChannel) to its provides list. 02 renames CommandCtx → ApplyCx, uses TopologyVersion for state remap and GeometryVersion for uniform-only updates, and cites 03 §8.5 for remap identity.

### E22 [minor] — 01-engine-runtime-api.md

**Problem.** 01's API, thread and permission catalogues are missing items that later specs depend on. Missing are 07 R1–R16 (PatchOrigin.seq, LXPG endpoint, output_light tap, transport at_ns…), the 05 methods (mapping.learn.*, cue.*, perf.flash, autopilot.set, input.key), the Link thread and Audio-out callback, Serial writer threads (01 still says '+1 IO per serial device'), the `safety.config` and `scan.run` permissions, and Command::Cue. As written, agents with doc.edit could turn off the strobe limiter or SafetyCaps.

**Resolution (normative).** Do one consolidation pass on 01 §3.1, §9, §10.3/10.4, §15.2 and §6.1 that applies the accepted SCs from 04, 05, 06, 07 and 08 and the R-requests.

## Spine change verdicts

| Change | Verdict | Reason |
|---|---|---|
| SC-1 Supervisor thread | ACCEPT | A dedicated watchdog is needed for principle 3. The cost is low and it is independent of Render/Control hangs. |
| SC-2 Dedicated serial Compiler thread; Graveyard and Preview threads | ACCEPT | Keeps Control responsive and gives one place to coalesce compiles. 02 §6.16 must align: per-graph Worker fan-out inside the Compiler job. |
| SC-3 ControlState single-writer (Render) via epoch-tagged ControlEvents; Readback snapshot | ACCEPT | Removes lock-free multi-writer complexity. Epoch tagging solves slot races with recompiles. |
| SC-4 ArcSwap + ShowSwap ring + epoch ack; FrameOut carries producing show | ACCEPT | A sound drop discipline. It must become the only state-install protocol (02 §8.5 rewritten), and FrameOut.epoch must mean the epoch of the encoded bytes, including the GPU readback path. |
| SC-5 Commands vs LiveOps distinction | ACCEPT | Matches spine §5.2 (live moves are not undoable), and every other spec already relies on it. |
| SC-6 imbl persistent collections for the Document | ACCEPT | O(1) snapshots for compile jobs, branches, autosave and dry-run are used by 06 and 08. |
| SC-7 JSON-RPC 2.0 over WS + binary streams; MCP at /mcp + stdio bridge | ACCEPT | Concrete framing that the spine leaves open, and 07 is built on it. |
| SC-8 Default ports 7700/tcp, 7701/udp OSC | ACCEPT | Consistent with spine §3's 7700. |
| SC-9 Frame step 0 apply ShowSwap; explicit presentation time | ACCEPT | Correct. Amend together with 06 SC-06-9 so transport events are drained before transport advance. |
| SC-10 M0 has no network API | ACCEPT | Keeps M0 minimal. It requires the 02 M0 'via API' and 07 M0 LXB1 items to be removed or moved. |
| SC-11 Input-to-photon target clarification | ACCEPT | Realistic. It must also state the extra readback latency of 04's GPU colour path. |
| 02: insert paths use stable insertId; add track/master insert paths | ACCEPT | Indices break mappings and automation on reorder. 05 SC-05-1 agrees. |
| 02: additive nested-graph/edge-conv/bypass/morph paths | ACCEPT | Additive. Subgraph exposure needs addressable params for modulation and mapping. |
| 02: Frame precision 'f16 or better' (GPU f16, CPU f32) | ACCEPT | CPU SIMD on f32 is cheaper than f16 on SBCs. The semantics are unchanged. |
| 02: Int/Bool control refinements; element-typed Field/PixelSignal | ACCEPT | Needed for enums and counters and for scalar fields. Additive to spine §6. |
| 02: GPU→CPU dependencies delivered one frame late | ACCEPT | Follows from the never-block principle. 05 SC-05-4 is consistent with it. |
| 02: Zero-alloc strict on CPU; bounded driver allocations on GPU | ACCEPT | An honest restatement of spine §15 for wgpu internals that we cannot control. CI measures it. |
| 02: BlendMode and kernels in lux-render::blend shared with lux-mixer | ACCEPT | Avoids duplicate maths. It matches the crate direction render ← mixer. |
| 02: premultiplied alpha everywhere | ACCEPT | Confirmed by 04 SC-04-6 and 05 SC-05-3. |
| SC-03-1 PixelTable geometry/topology only; CanvasTables/BufferTables/PatchTable/ChannelTable; CompiledStage | ACCEPT | Separates hot geometry from lazily compiled tables. Adopt the single `CompiledStage` field in 01 CompiledShow. |
| SC-03-2 Emitter-then-wire order; TopologyVersion/GeometryVersion | ACCEPT | Re-patching must not reset effect state, and a geometry-only fast path is valuable. |
| SC-03-3 World coordinates RH, Y-up, metres, +Z to audience | ACCEPT | A required convention. 07 already consumes it. |
| SC-03-4 (M6) Frame attribute plane for fixture attributes | ACCEPT | Deferred to M6 with an interim ControlState param path. No impact on M0–M5. |
| SC-03-5 OutputId definition and port/stage param paths | ACCEPT | Accepted with an amendment: ports are addressed by physical port number, and 04 must drop `{portId}`. |
| SC-03-6 Crate edges lux-stage→lux-ic, lux-output→lux-stage; ProtocolConfig data-only | REJECT | Rejected as written: it creates a cycle, because Stage embeds 04 types from lux-output/lux-color. Replace with data-only output document types in lux-stage::output_doc (or lux-output-doc), and allow lux-output/lux-color → lux-stage. |
| SC-03-7 StageDirtyDetail in DirtySet | ACCEPT | Required to detect the geometry fast path. |
| SC-04-1 Reorder colour pipeline; split gamma into look and encode curves | ACCEPT | Brightness and power limiting must act on linear duty, and the receiver curve belongs last. The reasoning is sound. |
| SC-04-2 Colour pipeline runs in Render as two-pass kernel | ACCEPT | Matches spine §5.4 step 7 and closes 01 Q14. It must define how the GPU path stays consistent with FrameOut epochs. |
| SC-04-3 Serial writer threads fed by latest-wins SPSC | ACCEPT | Blocking TTY writes isolated per device are better than overloading IO. |
| SC-04-4 Channel additions and OutputCmd variants incl. InstallPlan; output_epoch_ack | ACCEPT | Needed for Output ownership transfer. Reconcile with S2 so the package activates on the first FrameOut of its epoch. |
| SC-04-5 Output sends all packets incl. discovery; IO only receives | ACCEPT | Keeps T2 meaningful. It also forces 06's Art-Net TC and FPP generation onto Output jobs. |
| SC-04-6 Confirm 02 W contract; alpha ignored at output | ACCEPT | Consistent across 02 and 05. |
| SC-04-7 Clarify sACN/DDP discovery; FPP multisync owned by 06 | ACCEPT | Clear ownership. Sending still goes through Output per SC-04-5. |
| SC-05-1 Stable InsertIds and track/bus/master insert paths | ACCEPT | Same as 02's change. |
| SC-05-2 Mixer and performance param paths; drop 'volume' for opacity and intensity | ACCEPT | The terms are better defined for light. 04 must follow (`/master/intensity`, no `/master/brightness`). |
| SC-05-3 Premultiplied frames; opacity vs intensity semantics normative | ACCEPT | Consistent with 02 and 04. |
| SC-05-4 Graph-produced mod sources one frame late; flash and strobe limiter in step 6 | ACCEPT | Follows from the tick order and the never-block principle. |
| SC-05-5 Document gains mod_routes, cue_lists, session settings; Command::Cue; new files | ACCEPT | Accept. 06 §16.1 must list cues.json and routes.json. |
| SC-05-6 GraphOwner::Transition{track}; transition graph interface | ACCEPT | Accept within the unified GraphOwner redesign (Clip{voice} plus Transition), owned by 02. |
| SC-05-7 LiveOp Perf/Cue; ControlEvent SetRelNorm and Cue | ACCEPT | Additive. It must keep ControlEvent ≤ 48 B and Copy. |
| SC-05-8 Layer order track_order[0] = bottom; buses above tracks; default blend Add | ACCEPT | Defines what the spine left open. Add as the default suits LEDs and gives constant-light crossfades. |
| SC-05-9 Split output-safe limiter into 05 strobe limiter and 04 brightness/power | ACCEPT | Clear ownership. 04 must remove its limiter-multiplier input. |
| SC-05-10 Link thread and Audio analysis thread separate from cpal callback | ACCEPT | 01 already uses both (C12, C18) but does not list them in the inventory. |
| SC-06-1 Transport ownership moves to 06 | ACCEPT | Accepted with a mandatory merge: the single TransportState must absorb 05's beat-anchor, tap, nudge, Link and MIDI-clock fields, and 05 keeps the input semantics. A single position authority is needed. |
| SC-06-2 arr_value/arr_active/arr_overridden (+env) in SlotState; Readback arr_mask, bta_needed | ACCEPT | Fits 01's base-value resolution, which already anticipates an arrangement value. Watch the SlotState size. |
| SC-06-3 Audio-out callback context; channels C22–C28; LTC on Audio analysis | ACCEPT | Needed for audio reference and LTC. 01 must renumber channels and split C19 so each channel has one producer. |
| SC-06-4 ArrDirtyDetail in DirtySet | ACCEPT | Per-lane incremental compile, consistent with SC-03-7. |
| SC-06-5 Refined project layout | ACCEPT | Accept with amendments: add 05's files and use 06's schema tags everywhere. Make `.user/` optional and non-Document per 07 SC-07-2. |
| SC-06-6 sha256 for every persisted content hash | ACCEPT | One persisted hash. It must also cover 02's user node type names (currently blake3 asset hashes). |
| SC-06-7 lux.media.seq@1 node; GraphOwner::TimelineAlt | ACCEPT | Accept the node. Replace TimelineAlt with the unified `GraphOwner::Clip{voice}`. |
| SC-06-8 Project-level migrations, semver rules, pre-migration backup | ACCEPT | Necessary for open formats and safe upgrades. |
| SC-06-9 Extended TransportOp; transport events drained at start of step 1 | ACCEPT | A locate must land in the same tick. 01 §8.1 must reorder steps. |
| SC-06-10 FSEQ reader and seq node move to M3 | ACCEPT | It is a small reader plus one node, and it pairs naturally with M3's xLights import. Export and .xsq stay in M4. |
| SC-07-1 UI performance targets | ACCEPT | Measurable targets that complement spine §15/§16. |
| SC-07-2 'Nothing is UI-only' covers engine state; per-user presentation state is client-local | ACCEPT | A sensible clarification. 06 `.user/` must align. |
| SC-07-3 Basic Show mode and tablet operator build in M2 | ACCEPT | M2 is 'Live', and operators need safe big-target controls there. The full show-layout editor stays in M4. |
| SC-07-4 Record Studio-internal tech choices | ACCEPT | Additive. It does not conflict with spine §4 (React Flow, three.js, Zustand are kept). |
| SC-07-5 Pre-blurred viewport copy for glass; automatic low-FX | ACCEPT | Meets the §16 look within the performance budget. |
| SC-07-6 Each window is an independent API client; route-split web bundles and PWA | ACCEPT | Gives failure isolation and consistent remote UI behaviour. |
| SC-08-1 safety.config permission never grantable to agents; scan.run permission | ACCEPT | Closes a real hole: agents currently hold doc.edit and could disable the limiter or SafetyCaps. |
| SC-08-2 Bounded AI Workers sub-pool with governor | ACCEPT | Protects the render budget, per principle 8. |
| SC-08-3 Model weights downloaded on consent, hash-pinned with licence record; DSP fallback | ACCEPT | Licensing and offline use require it. |
| SC-08-4 CoPilot client kind and SourceTag::CoPilot | ACCEPT | Accept. 01 must define SourceTag and ClientKind centrally. |
| SC-08-5 Camera mapping in exclusive engine scan mode via TestPattern | ACCEPT | Accept the mode semantics. The pattern must be generated on Render (pixel identity), not by per-pixel bit tests on Output. |
