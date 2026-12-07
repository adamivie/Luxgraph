# M0 interfaces: crate map, ownership and cross-crate contracts

Status: Foundation skeleton (M0). This page describes **how the specs map onto code** for the
unified M0 scope (`docs/spec/ERRATA-review-1.md`, which overrides `docs/spec/00..08`). It lists
every cross-crate interface type with its file, the per-frame data flow and the conventions all
agents follow. Where code and this page disagree, fix one of them in the same change.

Bodies that a subsystem owner still has to write are `unimplemented!("owner: <crate> agent")`.
Each skeleton crate has `#![allow(clippy::unimplemented)]` at the top of its `lib.rs` (or
`main.rs`). The owner removes that line once every body is filled in. With the line in place,
`cargo clippy --workspace -- -D warnings` already passes on the skeletons.

---

## 1. Crate map and dependency direction

```
lux-core ─┬─ lux-ic ─┬─ lux-model ─┬─ lux-stage ─┬─ lux-graph ─┬─ lux-render ── lux-mixer ─┐
          │          │             │             │             └─ lux-show ───────────────┤
          │          │             └─ lux-color ─┴─ lux-output ─────────────────────────────┤
          │          │                                                                     └─ lux-engine (bin+lib)
          └──────────┴──── tools/lux-recv  (lux-output, lux-stage, lux-model, lux-core)
```

| Crate | Depends on (internal) | External (workspace-pinned) |
|---|---|---|
| `lux-core` | none | serde, thiserror, tracing, ulid, imbl, getrandom, crossbeam-queue, bitflags, libc (unix) |
| `lux-ic` | core | serde, serde_json, smallvec, thiserror |
| `lux-model` | core, ic | serde, serde_json, imbl, indexmap, smallvec, smol_str, compact_str, uuid, thiserror |
| `lux-stage` | core, ic, model | serde, serde_json, smallvec, thiserror |
| `lux-graph` | core, model, stage | serde, serde_json, smallvec, smol_str, thiserror |
| `lux-render` | core, model, stage, graph | rayon, thiserror |
| `lux-mixer` | core, model, graph, render | none |
| `lux-show` | core, model, graph | serde |
| `lux-color` | core, ic, model | thiserror |
| `lux-output` | core, ic, color, model, stage | serde, smallvec, socket2, thiserror, triple_buffer, uuid, libc (unix) |
| `lux-engine` | all of the above | arc-swap, clap, crossbeam-channel, rayon, rtrb, serde_json, signal-hook, thiserror, tracing, tracing-subscriber |
| `tools/lux-recv` | core, model, output, stage | clap, png, serde_json, socket2, thiserror |

RT crates (`lux-render`, `lux-mixer`, `lux-color`, `lux-output`) never depend on tokio,
`lux-api` or `lux-ai`. `lux-stage` never depends on `lux-color` or `lux-output` (errata E3).

### 1.1 Where the document types live (design decision A)

The spine orders the crates `core ← model ← stage ← graph ← render ← mixer ← show ← engine` and
puts `Document` in `lux-model`. 03 and 05 put their document types in `lux-stage` and
`lux-mixer`. Both cannot hold at once: `Document` contains a `Stage` and `Track`s, and
`lux-model` cannot import those from crates that depend on it.

**Resolution:** every **data-only document type** is defined in `lux-model/src/doc/*.rs` and
re-exported by its subsystem crate under the name the specs use:

| Defined in | Re-exported as | Spec | File owner |
|---|---|---|---|
| `lux_model::doc::stage` | `lux_stage::doc` | 03 | stage agent |
| `lux_model::doc::output` | `lux_stage::output_doc` | 04 §3 (errata E3) | output agent |
| `lux_model::doc::graph` | `lux_graph::model` (+ `lux_graph::types`, `lux_render::blend::BlendMode`) | 02 §3–4 | graph agent |
| `lux_model::doc::mixer` | `lux_mixer::model` | 05 §3 | mixer agent |

Ownership follows the **file**, not the crate. This keeps the spine direction and keeps
`lux-model` as the only dependency of a future `lux-api`. **E3 resolution:** the output doc types
(`ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, …) use
only `lux-core` and `lux-ic`. That satisfies the "module without runtime deps" option without
adding a `lux-output-doc` crate. `lux-color`/`lux-output` read them through `lux-model`, or
through `lux-stage::output_doc`, which is the same thing.

### 1.2 Where runtime aggregates live (design decision B)

| Type | Location | Why |
|---|---|---|
| `CompiledShow`, `ShowSwap`, `ProgramInstance` | `lux-engine/src/show.rs` | They reference types from every crate. |
| `RtState`, `RenderIo` | `lux-engine/src/render.rs` | Same reason. |
| `FrameOut`, `EncodedBuffers`, `frame_bus` | `lux-output/src/frame.rs` | `FrameOut` carries `plan: Option<Arc<OutputPlan>>` rather than `Arc<CompiledShow>` (which would be a cycle). The S2/E7 semantics are unchanged: `epoch` + `plan` identify the producer of `encoded`. |
| `OutputOverrides`, `FrameFlags`, `SlotId`, `SlotState`, `SlotTable`, `ControlEvent`, `TransportEvent`, `RtEvent`, `SourceTag`, `ClientKind`, `Heartbeat`, `FrameStats` | `lux-core/src/rt/*` | RT-safe and shared by every thread. |
| `ParamTable`, `ParamPathHash`, `ParamMetaRt`, `ParamTableBuilder`, `ParamPath` | `lux-model/src/{param,path}.rs` | 01 calls the hash `ParamKey`. It is renamed `ParamPathHash` here to avoid clashing with 02's string `ParamKey`. |
| `Emitter`, `ColorOrder`, `BitDepth`, `ChannelLayout` | `lux-ic/src/layout.rs` | Wire vocabulary shared by doc, colour and output. |
| `StateKey`, `StatePlan`, `StateObj`, `NodeState`, `StateDesc` | `lux-graph/src/state.rs` | 02 fills them; 01 §7.6 transports them. CPU variants only in M0. |
| `StateStore` (indexed array), `GraphRuntime` | `lux-render` | Execution side (errata E2: never a HashMap). |
| `Frame` (SoA f32 planes) | `lux-render/src/blend.rs` | Per the task. Nodes see it as `lux_graph::{FrameRef, FrameMut}` views, so `lux-graph` stays below `lux-render`. |
| `LinearPlanes` | `lux-color/src/kernel.rs` | Lets colour kernels take a borrowed RGBW view, not the render `Frame`. |
| Colour-pass orchestration over the plan | `lux-output/src/color_pass.rs` | Only output knows segments. It runs on the Render thread (SC-04-2). |

### 1.3 Other modelling choices (design decision C)

* **M0 tracks** carry `fixed_clip: Option<FixedClip { clip, graph }>` (05 §21 M0: "one clip per
  track ... owner `GraphOwner::Clip { track, clip, voice: 0 }`"). M0 does not load
  `performance/clips/*.json`, so the clip id lives in `mixer.json`. M1 replaces this with
  slots/clips. No extra `GraphOwner` variant was needed.
* **Graph JSON:** `nodes: IndexMap<NodeId, NodeInstance>`, and each `NodeInstance` repeats its
  `id` (02 §4.1; the validator checks key == id). `ParamValue` is a newtype over
  `serde_json::Value`, interpreted against the node's `ParamDescriptor`. `PortRef { node, port:
  PortKey }` with `PortKey::{Out, In, Param}`.
* **Controller** is merged per E3: `Controller { id, name, transport: Transport::Udp { ip,
  port } | Virtual, output: ControllerOutput, ports, enabled, tags }`. `ControllerOutput` has no
  `enabled`. NIC selection is `ControllerOutput.interface`. `UniverseLayout` has no start
  universe. A `Sequential` first port starts at the protocol's first universe, channel 1.
* **`Diagnostic.target`** is the path *text* (`/stage/props/01J…`), because `lux-core` sits below
  `lux-model`.
* **`OutputPlan` compile** returns the plan with diagnostics inside instead of
  `Result<_, Vec<Diagnostic>>`. Spine principle 3: a broken device is dropped and reported, and
  the rest keeps running.
* **Live parameter paths (M0):** `/master/intensity`, `/tracks/{t}/mixer/{opacity|intensity|blend|mute}`
  (blend = `BlendMode::index()`), `/tracks/{t}/clips/{c}/graph/nodes/{n}/params/{key}`,
  `/outputs/{c}/brightness`, `/outputs/{c}/ports/{portIndex}/brightness`. Helpers are in
  `lux_model::path::ParamPath`.

---

## 2. Ownership

| Path | Owner |
|---|---|
| `Cargo.toml` (root), `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml`, `.cargo/config.toml`, `.gitignore`, `.github/workflows/ci.yml` | Foundation. Others may only **add** entries to `[workspace.dependencies]`. |
| `crates/lux-core/**` | Foundation |
| `crates/lux-ic/**` | output agent (IC database is 04 §15) |
| `crates/lux-model/src/{lib,document,schema,path,param,load}.rs` | model agent (06 loader) |
| `crates/lux-model/src/doc/stage.rs` | stage agent |
| `crates/lux-model/src/doc/output.rs` | output agent |
| `crates/lux-model/src/doc/graph.rs` | graph agent |
| `crates/lux-model/src/doc/mixer.rs` | mixer agent |
| `crates/lux-stage/**` | stage agent |
| `crates/lux-graph/**` | graph agent |
| `crates/lux-render/**` | render agent (blend kernels are shared with the mixer agent) |
| `crates/lux-mixer/**` | mixer agent |
| `crates/lux-show/**` | show agent |
| `crates/lux-color/**` | output agent (colour) |
| `crates/lux-output/**` | output agent |
| `crates/lux-engine/**` (except `tests/zero_alloc.rs`) | engine agent |
| `crates/lux-engine/tests/zero_alloc.rs` | Integrate agent |
| `tools/lux-recv/**` | output agent (receiver) |
| `docs/spec/**` | spec team (read-only for implementers) |

"Owner" names are the `unimplemented!("owner: …")` labels. A change to a type you do not own must
be **additive** (new field with `#[serde(default)]`, new `#[non_exhaustive]` variant) and must be
reported to the owner.

---

## 3. Interface types by crate (file paths)

### lux-core (`crates/lux-core/src`)
* `id.rs`: `Id<T>` (typed ULID, 26-char Crockford text, allocation-free `encode_to`). Aliases
  `PropId … AssemblyId`. `IdGen` (monotonic, `deterministic(seed, ms)` for tests).
  `IdMap<K,V> = imbl::OrdMap`.
* `time.rs`: `MonoNs`, `DeltaNs`, `FrameIndex`, `Beats`, `Epoch`, `DocRev`, `Tick` (PPQ 960),
  `SongTime`.
* `clock.rs`: the `Clock` trait (`now`, `wait_until`). `SystemClock` (Linux: raw
  `CLOCK_MONOTONIC` + absolute `clock_nanosleep`). `VirtualClock` (manual / auto-advance).
  `sleep_until` (hybrid sleep + spin, 300 µs window). `FrameGrid` (exact integer deadlines,
  `deadline(k) = origin + k·10¹²/mHz`). `GridPacer` (late-frame resync, rate change at a
  boundary).
* `rt/thread.rs`: `ThreadClass`, `RtParams`, `PromotionResult`, `promote_current_thread`. Linux
  uses `SCHED_FIFO` 80/70/65 with a nice −10 → 0 fallback, and nice −5/0/10 for the normal
  classes. Other OSes: no-op plus warning. Promotion never fails.
* `rt/alloc.rs`: `RtGuardAlloc<A = System>` (global allocator), `RtSection` (RAII, nestable,
  `violations()`), `RtUnchecked`, `rt_section!`, `rt_unchecked!`, `ViolationPolicy`
  (`LUX_RT_ABORT=1` → abort), `guard_is_installed`, `total_violations`, `thread_violations`.
* `rt/log.rs`: `rt_log!(Level, "fmt {}", args…)`. Static `RtFmt` per call site, ≤ 4 POD args, a
  lock-free `ArrayQueue` (`init`, `push`, `drain`, `drain_to_tracing`, `spawn_drainer`,
  `dropped`).
* `rt/ring.rs`: `FixedRing<T, N>`.
* `rt/slot.rs`: `SlotId`, `SlotState` (01 §5.3 plus `smoothing_ms`, ≤ 128 B checked at compile
  time), `Smoothing`, `SlotTable`.
* `rt/event.rs`: `SourceTag` (E11), `ClientKind` + `default_source`, `ControlEvent` (M0 variants,
  `#[non_exhaustive]`, ≤ 48 B checked at compile time), `TransportEvent { op: TransportOpTag,
  value, arg, source }`, `RtEvent`.
* `rt/overrides.rs`: `OutputOverrides` (atomics, `repr(align(64))`, async-signal-safe
  `toggle_blackout`), `OverrideSnapshot`, `FrameFlags`.
* `rt/heartbeat.rs`: `Heartbeat`. `rt/stats.rs`: `FrameStats`, `NodeTiming`, `Phase`.
* `mem.rs`: `AlignedBuf<T: Copy>` (64-byte aligned, fixed length).
* `color.rs`: `LinColor`. `diag.rs`: `Diagnostic`, `Severity`, `has_errors`.

### lux-ic (`crates/lux-ic/src`)
`spec.rs`: `IcSpec`, `IcId`, `IcInterface`, `RefreshModel::max_hz`, `WhiteSemantics`.
`layout.rs`: `Emitter`, `ColorOrder::wire_order`, `BitDepth`, `ChannelLayout`.
`db.rs`: `IcDb` (`builtin`, `from_json`, `merge`, `get`), `IcDbFile`, `IcDbError`. The embedded
data file is `data/ics.json` (schema `luxgraph/ic-db@1.0.0`). Its 5 M0 entries are the owner's
work.

### lux-model (`crates/lux-model/src`)
`document.rs`: `Document { rev, project, stage, graphs: IdMap<GraphId, Arc<Graph>>, mixer }`,
`ProjectMeta`, `ProjectSettings { render_hz, bpm, other }`.
`schema.rs`: `SchemaTag` (parse/display/serde, `check(kind, major)`), `kinds::*`.
`path.rs`: `ParamPath`, `MixerField`. `param.rs`: `ParamTable`, `ParamTableBuilder`,
`ParamMetaRt` (`clamp`, `encode_json` for `--set`), `ParamValueKind`, `ParamPathHash` (FNV-1a).
`load.rs`: `load_project(&Path) -> Result<LoadedProject, LoadError>`.
`doc/*`: see §1.1.

### lux-stage (`crates/lux-stage/src`)
`geometry.rs`: `PropGeometry`, `StringSpan`, `StrandSpan`, `NativeBuffer`, `generate`,
`prop_geometry`.
`pixel_table.rs`: `PixelTable` (SoA `AlignedBuf` columns, `emitters`, `strands`, `wire`,
`topo_version`), `EmitterRange`, `StrandRange`, `WireLayout`, `WireRun`, `compile_pixel_table`.
`selection.rs`: `PixelSet` (`from_ranges`, `len`, `contains`, `iter_ranges` are implemented),
`Range32`, `parse_selection`, `resolve`.
`patch.rs`: `PatchTable`, `PatchController`, `PatchPort`, `PortParams`, `PatchSegment::{Pixels,
Dark}`, `compile_patch`.
`compile.rs`: `CompiledStage { rt: Arc<StageRt>, patch, diagnostics }`, `StageRt { table }`,
`StageCompiler::compile`.
`export.rs`: `LayoutJson`, `LayoutEmitter`, `LayoutWire`, `WireAddress`, `export_layout`. The stage
fills pixel ranges; lux-output fills `protocol`, `order`, `bytes_per_px` and `address`.

### lux-graph (`crates/lux-graph/src`)
`types.rs`: `PortType` and friends, `conversion` (Rasterize is the only auto-converter).
`instance.rs`: `GraphOwner` (`Clip{track, clip, voice}`, …), `GraphInstanceId` (`instance_id()`
is a stable FNV hash).
`context.rs`: `TimeInfo`, `FrameCtx { time, stage, slots }`, `EvalCtx`, `ParamView`, `FrameRef`,
`FrameMut`.
`node.rs`: `CpuNode`, `ControlNode`, `CpuIo`, `ControlIo`, `ControlValue = [f32; 4]`,
`NodeError`, `NodeEvent` (E10).
`registry.rs`: `NodeDescriptor`, `PortDescriptor`, `ParamDescriptor`, `ParamKind::slot_len`,
`NodeType`, `BuildRequest`, `BuiltNode`, `NodeRegistry` (`builtin`, `register`, `get`).
`state.rs`: `StateKey`, `StatePlan`, `StateObj`, `NodeState`, `StateDesc`.
`program.rs`: `GraphProgram`, `Step`, `ValueRef`, `NodeSpec`, `ParamLayout { slot_ids:
[Option<SlotId>] }` (E6). The step encoding is a contract between the graph and render owners,
and they may refine it together.
`compile.rs`: `GraphCompiler::compile(graph, owner, param_prefix, &mut ParamTableBuilder, &CompileCx)
-> CompiledInstance { program, impls }`, `NodeImpl`.
`nodes/mod.rs`: `register_builtin`.

### lux-render (`crates/lux-render/src`)
`blend.rs`: `Frame` (implemented: SoA planes padded to 64 px), `BlendMode`, `blend(mode, dst, src,
opacity, gain)`, `scale`. `runtime.rs`: `GraphRuntime::{new, eval}`.
`state_store.rs`: `StateStore::install`. `pool.rs`: `build_render_pool` (implemented).

### lux-mixer (`crates/lux-mixer/src`)
`program.rs`: `MixerProgram { strips, ops, frames }`, `StripRt` (slot ids),
`MixOp::{Clear, EvalTrack, Composite, MasterOut}`, `FrameSlot`.
`compile.rs`: `compile_mixer(doc, &mut ParamTableBuilder, instance_of) -> MixerCompileOutput`.
`exec.rs`: `MixerRt::{new, run}`.

### lux-show (`crates/lux-show/src/transport.rs`)
`TransportState` (`new`, `apply`, `advance`, `snapshot`), `TransportSnapshot` (`playing`,
`time_info`), `TransportSource` (E1 enum), `PlayState`, `BarPos`.

### lux-color (`crates/lux-color/src`)
`program.rs`: `ColorProgram { m, gamut, extract: ExtractPlan::{Rgb, Greedy}, encode:
EncodeRt::{Identity, Pow}, depth, layout }`, `compile_color_program`.
`kernel.rs`: `LinearPlanes`, `encode_segment`.

### lux-output (`crates/lux-output/src`)
`plan.rs`: `OutputPlan`, `DevicePlan`, `PacketPlan`, `Segment`, `BrightnessRt`, `DeviceTimingRt`,
`PlanCx`, `compile_output_plan(stage, patch, pixels, &mut ParamTableBuilder, cx)`.
`frame.rs` (implemented): `FrameOut`, `EncodedBuffers`, `frame_bus`, `FrameBusWriter::{back,
publish}`, `FrameBusReader::{latest, has_new}`.
`color_pass.rs`: `run_color_pass`, `install_black`.
`encode.rs`: `EncoderKind::{ArtNet, Sacn, Ddp}`, `SeqState`, `SendCtx`, ports,
`sacn_multicast_addr`.
`decode.rs`: `Protocol`, `Decoded`, `DecodeError`, `decode`.
`net.rs`: `UdpSender::{bind, send_batch}`, `Datagram`.
`scheduler.rs`: `OutputScheduler::{new, run_once, shutdown}`, `OutputCounters`.

### lux-engine (`crates/lux-engine/src`)
`show.rs`: `CompiledShow`, `ShowSwap`, `ProgramInstance`. `compile.rs`: `ShowCompiler`.
`render.rs`: `RtState`, `RenderIo`, `render_main`. `output_thread.rs`, `supervisor.rs`,
`signals.rs`, `control.rs` (`run`, `render_frames`, `EngineError`). `cli.rs` is implemented
(clap: `run` / `render-frames`, `--project --hz --arm --set PATH=VALUE --bpm --play`). `main.rs`
installs `RtGuardAlloc` as the global allocator.

### tools/lux-recv
`main.rs` (CLI), `assemble.rs` (`Assembler`), `render.rs` (`write_png`).

---

## 4. Threads and channels (M0)

| Thread | Class | Owns | Talks via |
|---|---|---|---|
| Control | Normal | `Document`, `ShowCompiler`, previous shows | swap ring C1 (`rtrb<Box<ShowSwap>>`) →; retired ring C2 ←; C3 `rtrb<ControlEvent>` →; C6 `rtrb<RtEvent>` ←; C10 `rtrb<FrameStats>` ←; `epoch_ack: AtomicU64` ← |
| Render | Rt | `RtState`, render pool | `FrameBusWriter` (C7) → |
| Render pool | RtPool | none | (rayon) |
| Output | RtHighest | `OutputScheduler`, sockets | `FrameBusReader` ←; `OutputOverrides` atomics ←; `OutputCounters` → |
| Supervisor | RtHighest | none | `Heartbeat` atomics ← |
| rt-log drainer | Low | none | `rt_log` queue ← |

Retired shows and states are dropped on Control after the epoch ack (S3). Render never drops the
last `Arc` of a show.

## 5. Per-frame data flow (Render tick, errata E19 order)

```
0  swap:        if swap ring has Box<ShowSwap>: move slots/runtimes/mixer/state in
                (StateStore::install), carry slots by slot_carry, epoch = show.epoch,
                retire old parts via C2, epoch_ack.store(epoch)
1a transport:   drain ControlEvent::Transport → TransportState::apply
1b advance:     TransportState::advance(frame_time); snap = snapshot(frame_time)
2  events:      drain other ControlEvents (stale epoch → discard, RtEvent::EventsDiscarded)
                → SlotState fields; then per slot step_smoothing(dt)
3  modulation:  (none in M0) resolved = clamp(smoothed)
4  graphs+mix:  time = snap.time_info(...); fx = FrameCtx{time, stage, slots}
                MixerRt::run(slots, |i| runtimes[i].eval(&fx, &mut store, &pool))
                  → master Frame (opacity·intensity per strip, blend, × /master/intensity)
5  colour:      lux_output::color_pass::run_color_pass(plan, LinearPlanes(master), slots,
                &mut bus.back().encoded)  (brightness → Native → Preserve → W merge/extract
                → Linear|ReceiverGamma → 8-bit pack in colour order)
6  publish:     back.{frame, frame_time, epoch, plan = show.output_plan.clone(), flags};
                bus.publish(); stats ring; heartbeat.beat()
Output thread:  sleep_until(next job) → overrides.load() → bus.latest() (unless freeze)
                → switch plan exactly when frame.epoch changes → per device: header patch
                (seq) + payload from arena (or black template / nothing if disarmed) → send_batch
                → sync packets (ArtSync / sACN sync) → counters
```

## 6. Conventions

### Errors and diagnostics
* Library errors use `thiserror` enums, one per failure domain (`LoadError`, `IcDbError`,
  `SchemaError`, `DecodeError`, …). No `unwrap()`/`expect()`/`panic!` outside tests. The clippy
  lints `unwrap_used`, `expect_used` and `panic` are on workspace-wide and allowed in tests by
  `clippy.toml`.
* Content problems are `lux_core::Diagnostic { severity, code, message, target, related, epoch }`,
  not errors. Codes follow their spec (`S08xx` stage, `E04xx` output, `graph.*`, `E05-*`,
  `E08xx` persistence). A broken part renders black and the rest runs (spine principle 3).
* `catch_unwind` exists only around node evaluation (Black policy) and the compile job.
  `panic = "unwind"` is set in every profile.

### Real-time rules
* No allocation, locks, blocking I/O or syscalls (except non-blocking socket sends) in the Render
  tick, the mixer, the colour pass or the Output loop after warm-up. Preallocate on the compile
  side and move it in through `ShowSwap`.
* Guard RT code in tests with `RtSection::enter()` and assert `violations() == 0`. Install
  `#[global_allocator] static A: RtGuardAlloc = RtGuardAlloc::system();` in the test binary (see
  `crates/lux-core/tests/alloc_guard.rs`). The blocking CI job is
  `cargo test -p lux-engine --test zero_alloc`.
* Log from RT code only with `rt_log!`. Sleep only with `lux_core::sleep_until`, `GridPacer`, or a
  `Clock`'s `wait_until`. Time comes from a `Clock`, never `Instant::now()` directly in
  animation code (01 rule C1).
* Cross-thread data is SPSC rings (`rtrb`), the triple buffer, `ArcSwap` or atomics. Never use a
  `Mutex` on an RT path.

### Testing
* Unit tests sit next to the code. Use proptest for invariants (ring vs `VecDeque`, grid inverses,
  PixelSet membership, …). Golden tests apply wherever byte layouts matter (packets, layout JSON,
  blend values). Look values up in the standards/specs; never guess them.
* Determinism: use `IdGen::deterministic` and `VirtualClock` in tests.
* Before finishing a change: `cargo fmt --all`,
  `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo test -p <crate>`. The workspace
  must keep passing `cargo check --workspace`.

### Style
* Edition 2024, stable toolchain, MSRV 1.88 (`rust-version` in the workspace).
* `missing_docs` is on: every public item gets a doc comment, and specs are cited as `(02 §5.5)`
  or `(errata E3)`.
* Add dependencies only through `[workspace.dependencies]`, pinned, with the fewest features that
  work.
* Module files use `mod.rs` (the `self_named_module_files` lint is on).
* Serde: enums are externally tagged unless noted (`PropModel` and `ProtocolSettings` use
  `#[serde(tag = "type")]`). Optional fields use `#[serde(default)]`. Unknown fields are ignored,
  which keeps newer-minor files loadable.
