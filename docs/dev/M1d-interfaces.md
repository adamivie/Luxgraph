# M1d interfaces: crate placement, ownership and cross-crate contracts

Wave M1d ("render + mixer runtime", `M1-plan.md` §3.4) covers the items S9, 02-7 … 02-24,
05-4 … 05-15 and 09-1. It also takes over four M1a items that `M1a-VERIFICATION.md` lists as
FAIL:

* 01-10 `node_tap`;
* 01-16 `graph.types`;
* 02-1 per-graph reuse;
* 02-4 Worker fan-out.

Three parallel builders do the work. Each is identified by an **owner key**:

* **gpu**: the wgpu device layer, the GPU executor, device loss, backend switch, and the
  allocation measurement on the GPU path;
* **graph**: the type system, converters, `Texture`, fusion, codegen, the CPU reference,
  subgraphs, feedback, presets, the catalogue, the compile cache, Worker fan-out, `graph.types`
  and `node_tap`;
* **mixer**: blend modes, the mixer runtime (groups, inserts, buses, sends, solo, scope),
  meters, the GPU mixer kernels, clip slots, tap tempo and the 09 Part D epilogue.

Every skeleton named here exists and compiles (`cargo check --workspace --all-targets`). Owner
bodies are `unimplemented!("owner: <key> agent")`, and each skeleton module carries
`#![allow(clippy::unimplemented)]` (the M0 convention). Owners may add private items freely.
A public signature listed here changes only together with this document.

Spec references use the form `02 §6.11` (document 02, section 6.11).

**Not in this wave:**

* stage models and canvases (M1e);
* Studio editors (M1c).

The interfaces below leave room for both. Canvas WGSL plugs into codegen through
`CanvasEmitter` (§6), and `StageGpu` uploads through `GpuContext` (§3.2). Both seams are
wired since the M1d/M1e merge (§11).

---

## 1. Crate map and placement decisions

```
lux-core ◄── lux-model ◄── lux-graph (compile side; caps, fusion, plan, WGSL text, naga reflection)
                               ▲
                           lux-render (CPU reference: vm/runtime/texture/blend; GPU: gpu/**, blend_gpu)
                               ▲
                           lux-mixer (program, exec CPU, gpu recorder, solo, meters, routing)
                               ▲
                           lux-engine (compiler/graph_cache, workers, gpu_backend, render, service hooks)
```

New external dependencies (`[workspace.dependencies]`, additive):

| Dependency | Version | Used by |
|---|---|---|
| `wgpu` | 31.0.1 (default features minus `webgpu`) | `lux-render` |
| `naga` | 31.0.1 (`wgsl-in`) | `lux-graph` |
| `pollster` | 1.0.3 | `lux-render` |
| `bytemuck` | 1.25.2 | `lux-render` |
| `blake3` | 1.8.9 | `lux-render` |

### Placement decisions

* **D1. No new `lux-gpu` crate.** The device layer lives in `lux_render::gpu`. A new workspace
  member would change Foundation-owned parts of the root `Cargo.toml`, and only `lux-render`,
  `lux-mixer` (through `lux-render`) and `lux-engine` touch wgpu objects.
  * If M3 GPU colour (`lux-color`) needs the device without depending on `lux-render`, the gpu
    owner extracts `lux_render::gpu::{device, scope, pipeline, readback}` into a leaf crate.
  * That extraction is mechanical: those modules depend only on `wgpu`, `blake3` and
    `lux-graph::caps`.
* **D2. `EngineCaps` / `GpuCaps` / `BackendKind` live in `lux_graph::caps`.** This is pure
  data with no wgpu. The compiler (which has no wgpu dependency) needs them for backend choice,
  storage-buffer limits, pipeline keys and the memory budget.
  * 01 §25 lists them under `lux-engine` / `lux-render`; `lux-engine` re-exports them.
  * `lux-core` is not touched.
* **D3. One fusion plan, two lowerings.** `lux_graph::fusion::FusionPlan` is computed once per
  graph. Both lowerings consume it:
  * the Pixel VM bytecode (CPU reference, `lux_render::vm`);
  * WGSL (`lux_graph::wgsl`).
* **D4. One backend-neutral schedule.** `lux_graph::plan::RenderPlan` carries the 02 §6.12
  steps and the §6.13 resources. The CPU executor (`GraphRuntime`) and the GPU executor
  (`GpuGraphRuntime`) both run it.
  * Until the graph owner migrates `GraphRuntime` onto it, the M0 `program::Step` list stays
    the CPU input.
  * Both are produced by the same compile, so the ordering and the `(level, NodeId)` tie-break
    are identical.
* **D5. WGSL is text in `lux-graph`; pipelines are in `lux-render`.**
  * Codegen and the binding ABI (`wgsl::abi`) are pure and testable without a device.
  * Pipeline creation, error scopes and the cache need a `wgpu::Device` and live in
    `lux_render::gpu`.
* **D6. WGSL shader-node reflection (naga) lives in `lux-graph::shader_node`, not in
  `lux-render` as 02 §2 says.** Reflection is compile-side and must work with no GPU. It
  produces descriptors, which are a `lux-graph` concept.
* **D7. One `CommandEncoder` per tick.** It is `lux_render::gpu::FrameEncoder`, recorded by
  implementers of `GpuRecorder` in this order and submitted once:
  1. graph instances (`GpuGraphRuntime`);
  2. the mixer (`lux_mixer::gpu::MixerGpu`);
  3. the master epilogue;
  4. the output download.
* **D8. Blend modes: one owner, two implementations.** The mixer owner owns all of these:
  * the CPU kernels (`lux_render::blend`);
  * the WGSL library (`lux_render::blend_gpu`);
  * the `BlendMode` variants in `lux_model::doc::graph`.
* **D9. Per-graph reuse and fan-out happen inside the Compiler thread's job** (ERRATA E5).
  * `lux_engine::compiler::graph_cache::GraphCache` persists across jobs.
  * `lux_engine::workers::WorkerPool` runs the cache misses and pipeline creations.
  * The Compiler thread joins them and remains the only place a `CompiledShow` is assembled.
* **D10. The device lives on the engine side.** `lux_engine::gpu_backend::BackendState`
  (Control) owns the `Arc<GpuContext>`. Render reads only `GpuContext::is_lost()`, a relaxed
  atomic, and objects already moved to it in a `ShowSwap`.

---

## 2. Ownership (by file)

Every file has exactly one owner. A builder edits only files it owns. Any change elsewhere is
**minimal, additive, and reported**.

**gpu**
* `crates/lux-render/src/gpu/**`
* `crates/lux-graph/src/caps.rs`
* `crates/lux-engine/src/gpu_backend.rs`
* the GPU path of `crates/lux-engine/src/render.rs`: building the `FrameEncoder`, ordering the
  recorders, submit, poll, readback consume and hold-on-loss
* `lux-engine doctor` GPU lines
* `.github/workflows/ci.yml`: the lavapipe install step and `LUX_REQUIRE_GPU=1`
* the GPU allocation measurement (§9)

**graph**
* `crates/lux-graph/**` except `caps.rs`
* `crates/lux-render/src/{vm.rs, runtime.rs, state_store.rs, texture.rs}`
* `crates/lux-model/src/doc/graph.rs` (graph-document extensions, §3.5), except `BlendMode`
* `crates/lux-commands`: the `GraphCommand` M1 variants and `handlers/graph.rs`
* `crates/lux-engine/src/compile.rs`, `compiler/graph_cache.rs`, `workers.rs`
* the `graph_types` impl in `service/control.rs` and `backend.rs` (`EngineHost`)
* `node_tap` on the Render and preview side of `preview_bus.rs`: the `PreviewTap` variant and
  tap fill

**mixer**
* `crates/lux-mixer/**`
* `crates/lux-render/src/{blend.rs, blend_gpu.rs}`
* `BlendMode` in `crates/lux-model/src/doc/graph.rs`
* `crates/lux-model/src/doc/mixer.rs`
* `crates/lux-commands`: the `MixerCommand` M1 variants and `handlers/mixer.rs`
* `crates/lux-show/src/tap_tempo.rs`, plus the BPM and tap accessors in `transport.rs`
  (additive)
* the master epilogue in the mixer exec

Shared files: each owner may add its own `pub mod` and `pub use` lines to these.

* `crates/*/src/lib.rs`
* `crates/lux-engine/src/compiler/mod.rs`
* `crates/lux-engine/src/show.rs`: new `ShowSwap` / `CompiledShow` fields only, each documented
  with its owner

The root `Cargo.toml` follows the Foundation rule: only `[workspace.dependencies]` entries may
be added. This pass added the M1d block.

`apps/studio/**` is off limits, except `apps/studio/src/gen/**` when a Rust test regenerates it.
That applies when the graph owner exports descriptors (02-20) and when TS types change.

---

## 3. Interface types by crate

### 3.1 `lux-graph` (`crates/lux-graph/src`)

| File | Types / functions | Spec | Owner |
|---|---|---|---|
| `caps.rs` | `BackendKind {Cpu, Gpu}`, `GpuCaps`, `EngineCaps { backend, gpu, cpu_threads, mem_budget }`, `EngineCaps::fingerprint` (implemented + tested) | 01 §25, 02 §6.13–6.14 | gpu |
| `convert.rs` | `AutoConverter` (Project, Rasterize, FieldToTex, TexAsField, Fill, Gray, VecToColor, EdgeDetect, Pulse, SelectionMask, SelectionField), `ConversionPlan`, `ConversionError`, `plan_conversion`, `lift_elem` | 02 §3.5–3.6 | graph |
| `infer.rs` | `ResolvedPort`, `ResolvedTypes { ports, edges, diagnostics }`, `infer_types(graph, registry)` (deterministic: Kahn order, ties by `NodeId`) | 02 §6.1 ph. 4, §6.3–6.5 | graph |
| `fold.rs` | `FoldReport`, `fold_constants(graph, registry)`, `fold_bypass`, `remove_dead` (bypass folding runs inside `GraphCompiler::compile`) | 02 §6.6 | graph |
| `feedback.rs` | `FEEDBACK`/`FEEDBACK_READ`/`FEEDBACK_WRITE`, `SLOT_FEEDBACK`=2, `feedback_signature`, `FeedbackPair`, `split_feedback`, `feedback_of` (the compiler splits automatically) | 02 §6.7 | graph |
| `subgraph.rs` | `SUBGRAPH` (`lux.struct.subgraph@1`, param `graph`), `MAX_DEPTH`=8, `EXPOSED_SEP`=`__`, `derived_node_id`, `expand_subgraphs(graph, resolve) -> Result<Graph, Vec<Diagnostic>>` (E0205 depth, E0206 missing/recursive) | 02 §6.1 ph. 2–3, §9 | graph |
| `fusion.rs` | `MATERIALIZE_THRESHOLD`=24, `WARP_DUP_LIMIT`=64, `MAX_KERNEL_OPS`=4096, `FusionMode {On, Off}`, `FusionConfig`, `Domain {Pixels, Texels{w,h}}`, `MaterializeReason` (M1–M6 + Stateful + FusionOff), `MatId`, `Materialized`, `FusionGroup`, `FusionPlan`, `FusionVertex`, `plan_fusion(vertices, cfg)` (`InlineCost` removed, see V10) | 02 §6.11 | graph |
| `plan.rs` | `StepIdx`, `KernelId`, `ResSlot`, `ReadbackRingId`, `FeedbackId`, `TexFmt`, `BufUsage`, `ResourceDesc`, `Lifetime`, `PlanStep` (ReadbackConsume, Control, ComposeParams, Cpu, CpuKernel, Upload, GpuPass, GpuKernel, Clear, ReadbackIssue, FeedbackSwap, Fill, FeedbackRead, FeedbackWrite, InputFrame, Sanitize), `KernelArg`/`KernelOut`/`KernelIo` (GPU bindings per kernel), `PlannedResource`, `RenderPlan`, `PlanInput`, `RenderPlan::build`, `allocate` (linear scan, invariant A1) | 02 §6.12–6.13 | graph |
| `wgsl/mod.rs` | `WgslKernel { source, entry, io, workgroup, source_map }`, `CodegenError`, `CanvasEmitter`, `EmitCx`, `emit_kernel` (`bodies[i]` = program of `plan.groups[i]`), `emit_program(prog, nodes, cx)`, `validate(source)` (naga) | 02 §7.4, §6.14 | graph |
| `wgsl/abi.rs` | `GROUP_UNIFORMS`/`GROUP_PIXELS`/`GROUP_IO`, `ENTRY_POINT`, `WORKGROUP_PIXELS`=256, `WORKGROUP_TEXELS`=16, `MAX_STORAGE_BUFFERS`=8, `FRAME_BYTES_PER_PIXEL`=12, `IoBinding` (+`Mask`, `bindings()`, `tag()`); group 0 adds `derived` (3), `ctl` (4) and `canvas_params` (`CANVAS_PARAMS_BINDING` = 5, uniform); group 1 is the M1e StageGpu set, layout v2 (`STAGE_LAYOUT_VERSION`, `StageBufferKind`; §11) | 02 §7.4 | graph |
| `wgsl/prelude.rs` | `source()`: the WGSL twins of `ir::math` | 02 §7.4–7.5 | graph |
| `shader_node.rs` | `ShaderKind {Field, Pixel, Image, Compute}`, `Directive`, `ShaderReflection`, `ShaderError`, `parse_directives`, `reflect`, `ShaderNodeType` | 02 §10 | graph |
| `preset.rs` | `NodePreset`, `PresetEffect`, `classify(graph, registry, node, preset)` | 02 §16 | graph |
| `quickfix.rs` | `QuickFix`, `quick_fixes(diag, graph, registry)` (E0101, E0104, E0201, E0301, E0401) | 02 §19 | graph |
| `introspect.rs` | `PortDir`, `PortTypeReport`, `port_types` (graph.types), `TapTarget`, `resolve_tap` (node_tap) | 01 §10 (07 R8), 02 §6.11 M1 | graph |

Changes the graph owner makes to existing `lux-graph` types (not done in the skeleton, to keep
M0 behaviour and existing tests unchanged):

* **`state.rs`**
  * Add `StateObj::Gpu(Box<dyn GpuStateObj>)`. `GpuStateObj` is a trait defined in `lux-graph`
    (`Any + Send`, `bytes()`, `migrate_into`), so `lux-graph` stays wgpu-free. `lux-render`
    implements it for buffers and textures.
  * Add `migrate_into(&self, new: &mut StateObj, remap: &PixelRemap)` for 02 §8.5. `PixelRemap`
    comes from M1e; until then the identity remap is used.
  * Fresh-state recovery follows the 02 §8.6 machine (Healthy → Faulted → Quarantined →
    Panicked, then recovery with fresh state).
* **`instance.rs`**
  * `GraphOwner::Insert { insert, owner: InsertOwner }` with `InsertOwner {Track(TrackId),
    Bus(BusId), Master}`, hash tag 3 extended.
  * `GraphOwner::Preview { session }`, hash tag 5, for editor previews.
  * Existing ids must not change: tags 1–4 keep their encoding.
* **`types.rs`**: `conversion()` becomes a thin wrapper over `convert::plan_conversion`, kept
  for M0 callers.
* **`program.rs`** (done)
  * `GraphProgram` is `Clone`; `kernels: Arc<[VmProgram]>`; added `textures`, `inputs`,
    `taps: Box<[ProgramTap]>`, `plan: Arc<RenderPlan>`, `types: Arc<ResolvedTypes>`,
    `tap()`, `with_slot_ids()`.
  * `ValueRef::Texture(u16)`; new `Step` variants `FusedKernel`, `TexelKernel`,
    `FeedbackRead { state, dst }`, `FeedbackWrite { state, src }`, `InputFrame`.
  * `Step` stays until `GraphRuntime` runs `RenderPlan`.
* **`compile.rs`** (done): `CompileCx.fusion: FusionMode`;
  `GraphCompiler::compile_with_taps(.., taps)`; `CompiledInstance { program, impls, live,
  recipes }`, `LiveParam`, `ImplRecipe`, `relink_params`, `rebuild_impls`.
* **`ir.rs`** (done): `InputBinding::{Frame, Control, ControlGray, Texture}(port)` and
  `Inline([Val; 5])`; `IrBuilder::fused()`/`begin_node`/`take_output`; ops `Ceil`, `Round`,
  `Sign`, `Tan`, `Log`, `Atan2`, `SampleTex`, `FrameLoadAt`; `VmProgram.usage: IrUsage`.
* **`registry.rs`**
  * Descriptors use `&'static str` today. Shader nodes need owned strings, so the graph owner
    either widens them to `Cow<'static, str>` or interns them once per shader hash. Interning
    gives bounded leaks, which are acceptable: one per distinct shader text.
  * Add `NodeDescriptor` TS/JSON export (02-20) as `registry::export_descriptors()`.

### 3.2 `lux-render` (`crates/lux-render/src`)

| File | Types / functions | Spec | Owner |
|---|---|---|---|
| `gpu/device.rs` | `GpuOptions { backends, allow_software, disabled }` + `with_env` (`LUX_GPU`, `LUX_GPU_BACKENDS`), `GpuInitError`, `DeviceLostEvent { epoch, reason }`, `GpuContext { adapter, device, queue, info, caps }` + `new`, `is_lost`, `take_lost_event`, `note_epoch`, `uncaptured_errors`, `last_uncaptured_error`, `simulate_loss`, `system_kernels`, `engine_caps`, `is_software`, `describe` | 01 §8.4, §25 | gpu |
| `gpu/scope.rs` | `GpuValidationError {Validation, OutOfMemory, Internal, Shader{message, line, column, node}, Layout, DeviceLost}`, `capture` (error scopes → `E0701`) | 02 §6.14 | gpu |
| `gpu/pipeline.rs` | `PipelineKey` (`blake3(wgsl ‖ io tags ‖ entry ‖ workgroup ‖ caps)`), `reflect` (naga: bind layouts derived from the WGSL and checked against the `io` ABI expansion, workgroup, entry point and storage-buffer limit; no device), `KernelReflection`, `CompiledKernel`, `PipelineCache::{get_or_create, trim, clear, stats}` | 02 §6.14 | gpu |
| `gpu/readback.rs` | `READBACK_DEPTH`=3, `ReadbackRing::{new, issue, issue_frame, issue_planes, try_consume, stats, in_flight}` (epoch-tagged, newest wins, never waits) | 01 §8.4 | gpu |
| `gpu/frame.rs` | `GpuFrame { rgbw, alpha, len }`, `upload`, `upload_view`, `download_blocking -> Result` (tests only), f16 pack/unpack helpers | 02 §7.4 | gpu |
| `gpu/arena.rs` | `GpuResource`, `TransientArena::{build, try_build, get, exported, bytes, estimate_bytes}` | 02 §6.13 | gpu |
| `gpu/encoder.rs` | `GpuRecorder` trait, `FrameEncoder { device, encoder, dispatches }` + `new`, `dispatch`, `clear_buffer`, `copy_buffer`, `submit` (non-blocking poll) | 02 §6.12 step 6, 05 §4.5 | gpu |
| `gpu/executor.rs` | `GpuGraphRuntime` (`GpuRecorder`; `program: Option<Arc<GraphProgram>>`) built from `GpuGraphDesc { plan, kernels: Vec<KernelBinding { kernel, io, refs: [IoRef] }>, exported, pixels, columns, arena, swap_pairs, inputs, passes, carried, uniform_floats, control_regs, system: &SystemKernels, epoch, .. }`; `FrameUniform`, `PixelColumns`, `SystemKernels` (built-in sanitize kernel), `take_persistent` | 02 §6.12 | gpu |
| `gpu/testenv.rs` | `REQUIRE_GPU_ENV`, `gpu_or_skip`, `fresh_gpu_or_skip` (private device for loss tests) | — | gpu |
| `gpu/rt.rs` | `DriverScope` (audited `RtUnchecked` around every wgpu call on Render), `in_driver_scope`, `driver_calls`, `driver_time`, `driver` | 01 §19 | gpu |
| `texture.rs` | `CpuImage { w, h, planes }` (`new` implemented), `sample`, `project`, `field_to_tex` | 02 §3.4, §3.6 | graph |
| `blend_gpu.rs` | `wgsl_library`, `wgsl_fn(mode)` | 05 §5.3–5.5 | mixer |

`M1e` adds `gpu/stage.rs` (`StageGpu`: PixelTable column upload into bind group 1) and owns it.
It consumes `GpuContext` and `wgsl::abi::GROUP_PIXELS`. Since the merge (§11):

| File | Types / functions | Spec | Owner |
|---|---|---|---|
| `gpu/stage.rs` | `StageGpu::{new, sync, buffers, columns_for, stats}` (implements `lux_stage::gpu::StageGpuSink` on `GpuContext`), `StageBuffers::{get, columns, generation}`, `StageGpuStats { full, geometry, writes, belt_fallbacks }` | 03 §9.5 | M1e |
| `gpu/remap.rs` | `GATHER_WGSL`, `upload_remap_table`, `StateGather::{new, record}` (GPU twin of `lux_stage::gather_rows`; built-in pipeline in `SystemKernels`) | 03 §9.4 | M1e |
| `gpu/upload.rs` | `UploadBelt::is_ready` (added) | — | gpu |
| `gpu/encoder.rs` | `FrameEncoder::dispatch_system` (added: 2-D dispatch of a built-in pipeline) | — | gpu |

### 3.3 `lux-mixer` (`crates/lux-mixer/src`)

All of these files are owned by **mixer**.

| File | Types / functions | Spec |
|---|---|---|
| `solo.rs` | `STRIP_WORDS`, `StripBits` (implemented + tested), `SoloMasks`, `resolve` | 05 §4.2 |
| `meters.rs` | `StripMeter { mean, peak, color_avg }`, `MeterBlock { strips, master_pre, master_post }` (no `LimiterMeter`, 09 D7) | 05 §6.4 |
| `routing.rs` | `SendTap {Pre, Post}`, `SendAccum {Add, Max, Over}`, `SendRt`, `InsertRt`, `RoutingTables { parent, sends, inserts, scope }` | 05 §4.3, §6.1–6.3 |
| `gpu.rs` | `MixerGpu { program, composite, epilogue }` (`GpuRecorder`) | 05 §4.5, 09 D7 |

The mixer owner then extends the existing types as follows:

* `MixOp` gets `Scope`, `Inserts`, `SendsPre` and `Meter` (05 §4.3).
* `StripKind` gets `Group` and `Bus`.
* `MixerProgram` gets `routing: RoutingTables` and `meters`.
* `MixerRt` gets a `MeterBlock` written into the Readback slot.

The master epilogue is exactly: grand master → fade-to-black → flash layer → sanitize. There is
**no** limiter stage (09 D7). `fx.flash_limit` exists only as an insert the user adds.

### 3.4 `lux-engine` (`crates/lux-engine/src`)

| File | Types / functions | Spec | Owner |
|---|---|---|---|
| `compiler/graph_cache.rs` | `GraphCacheKey { graph, instance, structure, registry, caps, taps, topology }`, `ReusableCompile { program, live, recipes }`, `CachedGraph { compiled: Arc<ReusableCompile>, types, plan, generation }`, `GraphCache` (+`entries_mut`), `structure_hash(graph, registry)`, `ReuseStats` | 02 §6.15–6.16 | graph |
| `workers.rs` | `JobError`, `JobHandle<T>::join`, `WorkerPool::{new, threads, spawn}` | 01 §25 | graph |
| `gpu_backend.rs` | `BackendState {Cpu{reason}, Gpu(Arc<GpuContext>)}`, `init`, `on_device_lost`, `poll_lost`, `retry`, `doctor_checks`; `GpuCompileCx`; `doctor_probe` (the `gpu` section of `lux-engine doctor`) | 01 §8.4 | gpu |
| `gpu_recovery.rs` | `RecoveryPolicy` (1 s / 5 s / 30 s, flap window 60 s, 2 flaps), `GpuRecovery` (`on_lost`, `retry_now`, `poll`, `state`), `RecoveryWorker` (`lux-gpu-recover` thread), `DeviceFactory`; Engine `retry_gpu`, `take_gpu_recovered`, `CompileJob::gpu` | 01 §8.4, E9 | gpu |

The following are additive `ShowSwap` / `CompiledShow` fields, added by their owners when they
wire them:

* `CompiledShow.caps: EngineCaps` (gpu);
* `CompiledShow.types: HashMap<GraphInstanceId, Arc<ResolvedTypes>>` (graph, for
  `graph.types`);
* `ShowSwap.gpu: Option<GpuSwap { arena: TransientArena, graphs: Box<[GpuGraphRuntime]>, mixer:
  MixerGpu }>` (gpu, mixer).

As integrated (V20): `CompiledShow.backend: BackendKind` and `ShowSwap.gpu: Option<Box<GpuShow>>`
(`gpu_show.rs`, integration owner). `GpuShow` holds the transient arena, one `GpuInstance` per
graph instance (`Kernels(GpuGraphRuntime)` or `Upload` = CPU evaluation + frame upload), the
`MixerGpu`, the readback ring and the held master frame. `ShowCompiler::set_gpu(ctx, Latency)`
selects the backend; `EngineOptions.gpu: GpuMode {Off, Auto, Require}` (`--gpu`) selects it
at start.

### 3.5 Documents and commands (`lux-model`, `lux-commands`)

These are not in the skeleton. Serde shapes, JSON Schema and generated TS change together and
must be round-trip tested, so each owner does it in one step.

* **graph** owns these `lux_model::doc::graph` additions:
  * `NodeInstance.dynamic_ports`, `backend_pref`, `subgraph: Option<SubgraphRef {Inline(Graph) |
    Linked(GraphId)}>`;
  * `Edge.conv: Option<ConvOverride>`;
  * `Graph.exposed: Vec<ExposedParam>`, `presets: Vec<GraphPreset>`;
  * `PortKey::Dyn`;
  * `GraphSettings.fusion: bool` (debug toggle, default true).

  The matching `GraphCommand` variants are `SetExposed`, `ApplyPreset`, `SavePreset`,
  `SetShaderSource`, `ConvertToSubgraph` and `Unsubgraph`.
* **mixer** owns:
  * `BlendMode` variants added after `Max`, keeping the M0 indices 0–4:
    `Over=5`, `Subtract`, `Difference`, `Overlay`, `Min`, `Mask`, `InverseMask`, `AlphaMask`,
    `Htp`, `Ltp`, `SoftLight`, `Lighten`, `Darken`. New indices are appended only, and
    `from_index` is total.
  * `MixerDoc.groups`, `buses`, `inserts`, `sends`, `ChannelStrip.solo_safe`, `scope`,
    `clip_slots`.
  * The matching `MixerCommand` variants (05-12).

  The live `blend` slot must never carry an index the running CPU/GPU kernels do not implement.
  The mixer owner adds the variant and both kernels in the same change.

---

## 4. CPU reference and GPU: shared node semantics

1. **One IR per kernel node.** `KernelNode::lower` builds the scalar-channel IR
   (`lux_graph::ir`). Both backends start from the same `VmProgram` instruction stream:
   * the VM interprets it;
   * `wgsl::emit_kernel` walks the same instructions and prints WGSL.

   Neither backend has its own per-node implementation. This holds for every built-in kernel
   node and every converter that is a kernel.
2. **Math helpers are written twice and pinned.** `ir::math` (Rust) and `wgsl::prelude` (WGSL)
   implement `hash`, `unit`, `hash2`, `noise3`, `hsv2rgb` and `fract`.
   * Golden test `wgsl_math_goldens` checks integer hashes bit-exactly and float helpers to
     1e-5, on CPU against stored values and on GPU against the same values.
3. **Non-kernel nodes** (CPU nodes, texture passes) implement both `CpuNode` and a GPU pass
   ("Dual" factory in `NodeImpl`). The CPU implementation is normative. GPU parity is tested
   per node at f16 tolerance (2e-3).
4. **Time precision** (02 §7.6): phases are computed in f64 on the CPU and passed to both
   backends as Derived uniforms. Kernels never accumulate time.
5. **Sanitize epilogue.** Both backends apply the same sanitize: NaN → 0, clamp to `[0,
   FRAME_MAX]`, α clamped to `[0, 1]`. On the GPU it is fused into the last kernel writing an
   output.
6. **Parity suite** (gpu owner runs it, graph owner supplies the cases). The CPU backend is the
   oracle. Every catalogue node and every converter runs on both backends from the same
   compile:
   * Frame outputs compare at 2e-3, because the GPU stores f16;
   * control and readback values compare at 1e-5.

## 5. How fusion decides boundaries

`plan_fusion(vertices, cfg)` marks a kernel-node output as **materialized** at the first rule
that applies (`MaterializeReason`). Each `FusionVertex` carries the node's producers, its
neighbour-read input mask, its per-pixel op count (`cost`), `stateful`, its domain, the
external use that forces it (`sink`: output, tap, feedback write, non-kernel consumer) and a
compiler-forced reason (`forced`, rule M4 after a failed fused lowering):

| Rule | Condition |
|---|---|
| M1 | program output, an active `node_tap`, `FeedbackWrite` input, `Readback` input |
| M2 | consumed by a CPU node or GPU pass |
| M3 | ≥ 2 consumers and `inline_cost × (consumers − 1) > MATERIALIZE_THRESHOLD` (24) |
| M4 | ≥ 2 distinct warped contexts and `inline_cost × contexts > WARP_DUP_LIMIT` (64); also when a kernel exceeds `MAX_KERNEL_OPS` (4096), materialize the largest shared subexpression and retry |
| M5 | neighbour read (different pixel index) |
| M6 | Pixels ↔ Texels domain crossing |

Each materialized value roots one `FusionGroup` (one output per kernel, deviation V10). Its
body is the transitive IR closure of non-materialized producers, stopping at materialized
loads; the compiler re-lowers the members into one `IrBuilder::fused()` program
(`InputBinding::Inline` carries a producer's values), where hash-consing does CSE and constant
folding. A per-pixel stateful node is always materialized (`Stateful`). If a fused lowering
fails, the group's members are forced (M4) and planning reruns. The result is
`Step::FusedKernel { kernel, members, prepare, inputs, output, state_node }`; `prepare` lists
the members whose `KernelNode::prepare` runs in that kernel (each node once per frame, in the
first executed kernel containing it).

* **Taps.** The tap set is part of `GraphCacheKey`, so a `node_tap` subscription recompiles
  only that graph.
* **Fusion off.** `FusionMode::Off` materializes every output (one kernel per node, the M0
  shape). It is the oracle for the fused == unfused property (CPU, 1e-6) and the
  `GraphSettings.fusion=false` debug toggle.
* **Storage-buffer limit.** If a group would exceed `GpuCaps.max_storage_buffers_per_stage`,
  codegen splits it at the materialized value with the most consumers. The split is recorded as
  M2, so the CPU plan uses the same split and backends never diverge.

## 6. `Texture` and its converters

* **Representation.**
  * GPU: `rgba16float` (`GpuResource::Texture`), allocated by exact `(w, h, fmt, mips)` from
    `RenderPlan.resources`.
  * CPU: `lux_render::texture::CpuImage` (premultiplied f32 RGBA planes).
* **Getting to and from pixels.** A texture reaches pixels only through `Project` (UV
  projection with mip LOD) or `TexAsField` (plain UV sample). It is produced from fields by
  `FieldToTex`, which runs in a Texels-domain kernel (16×16 workgroups, storage texture write).
* **Edge conversion.** `convert::plan_conversion` returns the chain from the 02 §3.5 matrix.
  * The compiler inserts the chain as hidden nodes with derived ids, so their state keys stay
    stable.
  * Fusion then treats them like any other node: `Project` fused with its consumers is one
    kernel (the 02 §6.11 table example).
* **Splat** is M2 and returns `ConversionError::NotInMilestone`.
* **M1e canvases** plug in through `wgsl::CanvasEmitter` (`slot_count`, `emit_slot`,
  `has_unproject`, `params_bytes`; implemented by `lux_stage::CanvasTables` and
  `wgsl::canvas::CanvasSlots`). `wgsl::canvas::emit_canvas_module` declares `CanvasParams`,
  `canvas_params` (group 0 binding 5) and every slot's `canvas_{k}_project`/`_unproject`;
  `emit_projection_kernel` builds point-projection kernels through the regular pipeline path.
  Pixel kernels still read the uv the stage compiler precomputed; `EmitCx.canvas` is set to the
  stage's canvases when it has any (§11).

## 7. Mixer GPU kernels in the render plan

The mixer is not a graph and has no `RenderPlan`. Per tick, Render does the following:

1. Each graph instance records its `RenderPlan` GPU steps (`GpuGraphRuntime: GpuRecorder`),
   writing its output into its **exported** slot (`Lifetime::Exported`) of the show
   `TransientArena`.
2. `MixerGpu: GpuRecorder` records the `MixOp`s in order:
   * `Clear` becomes a clear pass;
   * `EvalTrack` aliases the instance's exported slot (zero-copy, 05 §4.4);
   * `Scope` / `Inserts` copy into scratch first, because exported slots are never mutated, so
     taps can read them;
   * `Composite` is **one** fused kernel: gain, then post sends, then `blend_gpu` mode
     function, then meter partial sums;
   * `MasterOut` is the epilogue kernel.
3. The output download and `ReadbackIssue` for meters are recorded next. The encoder is
   submitted once, and the readbacks are consumed next tick.

Kernel pipelines are created on Workers in the same compile job as the graph kernels, keyed by
`(mode, has_post_sends)`, and moved in the `ShowSwap`.

## 8. `graph.types`, `node_tap`, per-graph reuse and Worker fan-out

These connect to the M1a compiler thread and `lux-api`.

* **Compile job** (Compiler thread, `ShowCompiler::compile_inner`):
  1. For each `(graph, owner)`, build a `GraphCacheKey`. A hit reuses `CachedGraph`.
  2. Misses are `WorkerPool::spawn`ed, one job per graph. Each job runs inference, fusion,
     plan and VM emission, and (on the GPU backend) WGSL emission plus
     `PipelineCache::get_or_create`.
  3. Join all jobs, assemble the `CompiledShow`, then call
     `GraphCache::retain_generation(job)` after publish. Cancellation (30 s) drops the handles
     and the jobs observe the cancel flag.
* **Implemented reuse (02-1).** Misses compile on the `WorkerPool` against a private
  `ParamTableBuilder`; hits and misses then go through the same assembly in track order:
  `compile::relink_params` re-registers the live params (`CompiledInstance.live`) with the
  current document values and rebinds slot ids (`GraphProgram::with_slot_ids`), and
  `compile::rebuild_impls` builds fresh node objects from `CompiledInstance.recipes`. The key's
  `structure` excludes live param values, so value edits never recompile a graph.
  `ShowCompiler::reuse_stats()` exposes the hit/miss counters. Subgraphs are expanded against
  `Document::graphs` before keying.
* **`graph.types`.** `EngineHost::graph_types` (`backend.rs`, free fn
  `backend::graph_types(show, params)`) reads `GraphProgram.types` of the published show. When no instance is given, it uses the first instance
  of the graph. It maps `introspect::port_types` rows to `lux_api::proto::PortTypeInfo`. The
  protocol does not change: `resolved` is the serde form of `PortType`, and `rate` is the
  lowercase `Rate`.
* **`node_tap`** (`stream.open` with `StreamKind::NodeTap`):
  1. The service records the tap in the Control-side tap set.
  2. This marks `GRAPH(g)` dirty with a tap-only reason, so the next compile re-fuses with M1
     for that port.
  3. `introspect::resolve_tap` gives the slot, and `ShowSwap.taps` carries it to Render.
  4. Render fills the tap through `preview_bus` (`PreviewTap::Node(u16)`, `NODE_SLOTS`=8,
     `preview_bus::fill_node_tap`, reading `GraphRuntime::tap_frame`). On the GPU it copies
     through the readback ring. Implemented: `ShowCompiler::set_taps`,
     `GraphCompiler::compile_with_taps`, `GraphProgram.taps`, the preview slot and fill
     helper. Not yet wired: the `stream.open` → `set_taps` call in the service and the
     per-tick `fill_node_tap` call in `render.rs` (owners of those files).
  5. Closing the stream removes the tap and recompiles.
  6. Scalar taps read control registers and need no recompile.

## 9. Test obligations per owner

**gpu**

* `gpu_or_skip` is used by every GPU test. With no adapter it prints a `GPU TEST SKIPPED`
  banner; with `LUX_REQUIRE_GPU=1` it panics instead. CI installs lavapipe
  (`mesa-vulkan-drivers`) on ubuntu and sets the variable.
* GPU/CPU parity suite.
* Readback ring: N=3, epoch tags, never waits.
* Device-loss simulation (`Device::destroy`): CPU recompile, no Render stall.
* Edit-storm on GPU: 50 structural edits/s for 30 s at 60 Hz, zero missed frames.
* Install swap: 1000 swaps, no RT allocation, under 200 µs.
* **GPU allocation measurement.** Steady-state tick with `RtSection` around the parts of our
  code (recorders, arena indexing). Calls into wgpu go through `FrameEncoder` inside an
  `RtUnchecked` scope whose allocations are counted separately. Pass criteria:
  * zero allocations in our code;
  * the driver/wgpu count per frame is bounded and does not grow over 10 000 frames.
  * Implemented in `crates/lux-render/tests/gpu_alloc.rs` (CI job `gpu (lavapipe)`); the edit
    storm and install swap are `tests/gpu_rt.rs`. On software adapters (lavapipe) queue
    submission serialises with pipeline compilation on other threads; the edit storm then
    separates driver time (`rt::driver_time`) from our own and holds only our own time to
    zero misses, reporting driver stalls loudly. Hardware adapters are held to zero for both.

**graph**

* Fused == unfused proptest (CPU, 1e-6).
* Allocation invariant A1 proptest.
* Conversion matrix table test.
* Inference goldens.
* WGSL emission snapshot tests (`insta`).
* Naga validation of every emitted kernel with no device.
* `wgsl_math_goldens`.
* Shader-node reflection tests: directives, parse errors with line/col, loop guard.
* Subgraph id stability.
* Feedback one-tick delay.
* `migrate_into` and fresh-state recovery.
* Preset classify.
* Quick-fix coverage.
* Descriptor TS export regenerates `apps/studio/src/gen`.
* `graph.types` and `node_tap` end-to-end over the API.
* Per-graph reuse: an edit to graph A does not recompile graph B (counter).
* `zero_alloc` stays green.

**mixer**

* Solo matrix (≥ 40 cases).
* Mixer-vs-reference proptest (≤ 4 levels, ≤ 16 strips, 1e-5).
* §5.5 golden values for every blend mode on CPU (1e-5) and GPU (f16 2e-3).
* Meters.
* Inserts bypass and dry/wet.
* Sends pre/post.
* Scope.
* Clip slots: immediate launch, Cut.
* Tap tempo.
* **09 Part D.** Assert the master epilogue has no limiter op. A 20 Hz full-rig strobe at 40 fps
  output alternates exactly as authored.
* Serialization round-trip of the new document fields.

## 10. Deviations from the spec text (decided here)

| # | Spec | Deviation | Why |
|---|---|---|---|
| V1 | 01 §25 lists `EngineCaps` in lux-engine/lux-render | Defined in `lux_graph::caps`, re-exported by the engine | Compiler needs it without wgpu (D2) |
| V2 | 02 §2 puts naga glue in `lux-render` | `lux_graph::shader_node` | Reflection is compile-side and GPU-free (D6) |
| V3 | M1d plan implied a GPU crate | `lux_render::gpu` module | Root manifest members are Foundation-owned; extraction path documented (D1) |
| V4 | 02 §10 shader nodes on every backend | No CPU interpreter for user WGSL in M1. **Since M1c-B1:** shader node types declare `backends() = GPU`; on the CPU backend the build gate reports `E0501` at the node (black), the show adds `W0503` per instance (spec F25), and `graph.diagnostics` reports `E0501` for graphs nothing plays. `W0702` is no longer emitted | A WGSL interpreter is out of scope; engine stays functional without GPU |
| V5 | 05 §6.4 `MeterBlock.limiter` | Removed | 09 D7 removes the strobe limiter |
| V6 | 05 §4.3 `MasterOut` "strobe limiter" | Epilogue is grand master → fade-to-black → flash → sanitize | 09 D7 |
| V7 | 05 §6.4 `color_avg: [f16; 3]` | `[f32; 3]` in Rust; f16 only on the wire | No `f16` type on stable MSRV 1.88 |
| V8 | 02 §6.14 on-disk wgpu `PipelineCache` | In-memory cache only in M1 | Backend-dependent (Vulkan-only); optional later |
| V9 | Document/command extensions (§3.5) | Not in the skeleton | Serde, schema and TS must change atomically with round-trip tests; owners do it |
| V10 | 02 §6.11 multi-output fusion groups | One materialized output per `FusionGroup`; shared cheap producers are duplicated into each consumer kernel (bounded by M3/M4) | Simpler codegen and one CPU/GPU kernel shape; equivalence is proptested |
| V11 | 02 §9 exposed params as separate slots | Exposed params are host-node params named `{child}__{param}`; inner nodes get derived ids | Keeps param paths and state keys stable across re-expansion without a new document field |
| V12 | 02 §7.4 `Params` as a uniform struct | Read-only storage `array<f32>` (group 0, binding 0) | Binds the instance param block without re-layout to 16-byte strides |
| V13 | 02 §6.7 `FeedbackSwap` ping-pong | Single persistent buffer: `FeedbackRead` at frame start copies out, `FeedbackWrite` is scheduled last | One buffer suffices because every read precedes the write in the same tick |
| V14 | §3.5 `BlendMode` index layout (`Over=5 … Darken=17`) | 17 variants, append-only indices 0–16: `Normal, Add, Multiply, Screen, Max` (M0) then `Min, Subtract, Difference, Overlay, SoftLight, HardLight, Exclusion, Mask, InverseMask, AlphaMask, Htp, Ltp`. `Over`/`Lighten`/`Darken` are serde + `from_name` aliases of `Normal`/`Max`/`Min` | Duplicate variants would give one formula two live indices; aliases keep old names loading |
| V15 | §3.3 separate `MixOp::Meter` | Meters are fused into `Composite` (per strip, measured on the pre-gain source × o·i, exact because luminance is linear) and `MasterOut` (pre/post) | One pass over the source; no extra op ordering rules |
| V16 | §7 composite pipelines keyed by `(mode, has_post_sends)` | One composite pipeline; the mode is a uniform (`lux_blend` switch, uniform control flow); post sends are separate dispatches of the same kernel | 17× fewer pipelines; identical math |
| V17 | §7 GPU inserts / meters | `MixerGpu` passes `Inserts` through and does not meter in M1d; the CPU executor is the reference for both | Insert effect graphs need `GpuGraphRuntime` insert instances (engine wiring) |
| V18 | 05 §4.2 `SoloMasks { audible }` | `SoloMasks { audible, active, contributes }`: `active` = evaluated (feeders of a soloed bus stay active), `contributes` = composited into the parent | Solo-in-place with buses needs all three (see `lux_mixer::solo`) |
| V19 | Clip launch quantize source | `MixerRt::run_with(&MixCx { dt_s, transport })`; launches adopt immediately on the first frame of an epoch; `run` (no transport) launches immediately | Render passes the frame's transport snapshot; recompiles never delay what plays |
| V20 | §3.4 `GpuSwap` | `GpuShow` (`lux_engine::gpu_show`): hybrid per instance; the control part of every graph (Control/ComposeParams, `GraphRuntime::eval_controls`) runs on the CPU each tick and is uploaded; kernel steps, `Fill`, `Clear`, `Sanitize` and `Rasterize` (new `PlanStep::Copy`) run on the GPU. Instances with CPU nodes, built-in blend, feedback or textures run on the CPU and are uploaded (`I01-GPU-FALLBACK`). Mixer inserts keep the whole show on the CPU | Kernel parity first; every unsupported construct still renders, reported, never silent |
| V21 | 02 §7.4 `FrameU` | `{ t, dt, beat, frame_idx, n, pad: vec3<u32> }` (48 bytes), matching the executor's `FrameUniform`; group 0 adds `derived` (b3, storage) and per-kernel `ctl` (b4, storage `vec4` per control port) | Codegen and executor disagreed; one layout now |
| V23 | 02 §7.4 group 1 = `px_pos`/`px_norm`/`px_topo`/`px_lens` | Group 1 is the M1e StageGpu set (layout v2, §11): header uniform (b0), `px_pos` (b1), `px_topo` (b2), emitter/strand ranges (b3–b5), derived `px_lens` (b6) and `px_u` (b7). `PosNorm` is `lx_norm(p, bounds_min, inv_extent)` in the kernel, not a column | A geometry edit then rewrites three buffers in place and keeps every bind group; no quotient is evaluated per pixel on the GPU |
| V22 | 01 §8.4 GPU latency | Live Render uses pipelined readback (LED frame one tick behind the submit, never waits); offline / tests use `Latency::Synchronous` | Render must never block on the GPU |

## 11. M1e seams as wired (M1d/M1e merge)

**Bind group 1, StageGpu layout v2** (`lux_stage::gpu`, `STAGE_GPU_LAYOUT_VERSION` = 2, emitted as
the WGSL constant `STAGE_LAYOUT_VERSION`):

| binding | buffer | WGSL | written by a geometry edit |
|---|---|---|---|
| 0 | header (96 B) | `var<uniform> stage: StageHeader` (counts, versions, bounds, `inv_extent`) | yes |
| 1 | positions | `px_pos: array<vec4<f32>>` (w = per-pixel random) | yes |
| 2 | topology | `px_topo: array<vec4<u32>>` | – |
| 3 | emitter ranges (96 B) | `stage_emitters: array<EmitterRange>` | yes |
| 4 | strand ranges (32 B) | `stage_strands: array<StrandRange>` | – |
| 5 | strand list | `stage_strand_list: array<u32>` | – |
| 6 | derived lengths | `px_lens: array<vec4<f32>>` (prop len, prop u, strand len, strand u) | – |
| 7 | derived pixel u | `px_u: array<f32>` | – |

* Kernels declare only the group-1 bindings they read (`wgsl::pixel_buffers`); `reflect` checks
  binding 0 is a uniform and 1–7 read-only storage (`StageBufferKind::from_binding`).
* `PosNorm*` = `lx_norm(px_pos[i].c, stage.bounds_min.c, stage.inv_extent.c)` (prelude): one
  subtraction and one multiplication, bit-identical to the CPU VM, which uses the same
  `PixelTable::norm_span` constants. `PixelU`/lengths are quotients computed once on the CPU
  (`lux_stage::unit_coord`), so no per-pixel quotient runs on the GPU (Precision contract).

**`StageGpu`** (`lux_render::gpu::stage`) lives in the compiler's GPU state
(`lux_engine::compile::GpuCompile.stage`) and runs on the Compiler thread only:

* `sync(table)` packs with `lux_stage::gpu::pack_upload` against the resident versions and applies
  the plan. All copies of one upload go through one `UploadBelt` slot into one command buffer and
  one submit, so a frame sees either the old or the new geometry. If every slot is in flight it
  waits (bounded, Compiler thread) instead of falling back to `write_buffer`. No Render work, no
  per-frame allocation.
* `GeometryOnly`: header, positions and emitter ranges rewritten **in place** (size-checked,
  `SizeChanged`; `NoBase` before a first upload). `Full`: a new set; the previous one and replaced
  belts go to `GpuContext::retire`. Running epochs keep their own handles in their bind groups.
* `build_gpu` syncs before building and binds `columns_for(table)` (never a stale set). The
  geometry fast path keeps the GPU half only after an in-place sync succeeded; otherwise, or
  after a device loss, it does a full compile.

**PixelRemap on the GPU.** `GpuRemap` (from the swap's `PixelRemapSwap`, keyed by `StateKey`):
remapped per-pixel states get a **fresh** zeroed buffer (the pool no longer reuses a buffer whose
rows sit at old pixel indices) and a `StateGather` from the previous epoch's buffer. The gathers
are recorded once at the start of the new `GpuShow`'s first tick, the same tick in which the CPU
gathers its own state. Rows without a source, or old buffers of another length, stay fresh, as on
the CPU.

**Tests:** `lux-render/tests/gpu_stage.rs` (device bytes == `CpuStageMirror` after full, geometry
and topology uploads; in-place identity; contract errors; naga-reflected struct offsets == packer;
layout version), `lux-render/tests/gpu_canvas.rs` (project/unproject parity for the five kinds
under the Precision contract), `lux-engine/tests/gpu_e2e.rs`
(`geometry_edit_on_gpu_keeps_the_gpu_half_and_matches_cpu`,
`emitter_reorder_on_gpu_remaps_per_pixel_state_like_cpu`), and the lux-graph unit tests that
validate the canvas module and projection kernels with naga.

## Completion (mixer: 05-6, 05-9, 05-11, 05-12, 05-14, tempo, backend status)

Appended by the mixer agent. This section supersedes V17, and the "mixer inserts keep the
whole show on the CPU" clause of V20.

### `lux-mixer`

* `scope::StageScopes` is now a trait: `fn mask(&self, &TrackScope) -> Result<Arc<[f32]>, ScopeError>`.
  * `ScopeError` has two variants: `Unresolved(String)` and `Length { got, want }`.
  * `StageScopesProvider: Send + Sync + Debug` has `fn scopes(&self, &Stage, &CompiledStage) -> Box<dyn StageScopes>`.
  * `DefaultScopes` is the default provider. `SelectionScopes { stage, table }` is the default resolver (formerly the `StageScopes` struct).
  * `ScopeResolver` is removed.
* `MixerCompileCx { instances, scopes: Option<&dyn StageScopes>, pixels: Option<usize> }`.
  * A mask whose length differs from `pixels` silences the strip, with an `E05-SCOPE` diagnostic.
  * The executor also silences a strip whose mask has the wrong length; it never leaves the strip unmasked.
* `MixerProgram::insert_io(instance) -> Option<FrameSlot>` returns the io frame of the chain that holds an insert instance.
* `gpu`:
  * `MixerFrames` holds the mixer's intermediate frames. Create it before the instances, because inserts read their strip frame from it. Then call `MixerGpu::with_frames(device, program, pixels, sources, frames)`. `MixerGpu::new` still works.
  * `trait InsertRecorder { fn record_insert(&mut self, instance, &mut FrameEncoder) -> bool }`, with the no-op `NoInserts`.
  * `MixerGpu::record_with(enc, &mut dyn InsertRecorder)` records each running insert at its chain position, followed by a dry/wet lerp (`t >= 1` copies). `GpuRecorder::record` equals `record_with(NoInserts)`.
  * Supporting accessors: `running_inserts()`, `is_insert_instance(i)`, `frame(slot)`.
  * Meters:
    * `METER_MAIN` is a single 256-thread workgroup reduction per metered strip and per master pre/post.
    * `meter_buffer()` / `meter_bytes()` hold `(strips + 2) × METER_FLOATS` f32.
    * `decode_meters(bytes, &mut MeterBlock)` divides the sums by the pixel count in f64.
  * `MixerGpuError` gains `Frames { got, want }` and `ScopeLength { scope, got, want }`.

### `lux-graph` / `lux-render` (additive, for Effect graphs)

* Effect graphs (`GraphKind::Effect`) compile. A `struct.graph_input` with key `in` lowers to
  `Step::InputFrame { index, dst }`, and `GraphProgram.inputs` lists the interface keys.
* `GraphRuntime::eval_with_inputs(fx, store, pool, inputs: &[FrameRef])`. `eval` is
  `eval_with_inputs(.., &[])`. An input that is missing or the wrong length reads as transparent black.

### `lux-engine`

* `ProgramInstance.track: Option<TrackId>` is `None` for bus and master inserts.
* Instances, in order:
  * for each track: every playable clip (`Track::playable`: clip slots, or the M0 fixed clip), then its inserts;
  * then the inserts of each bus (in bus order);
  * then the master inserts.
  * An owner listed twice gets one instance.
* Param prefixes:
  * clips: `/tracks/{t}/clips/{c}/graph`;
  * inserts: `{/tracks/{t} | /buses/{b} | /master}/inserts/{i}/graph`.
* The mixer compiles with `compile_mixer_with`, using an `InstanceLookup` over those owners and `ShowCompiler::set_scopes(Arc<dyn StageScopesProvider>)` (default `DefaultScopes`).
* CPU: `TrackSource::eval_insert` runs the effect via `eval_with_inputs` and copies the result into the mixer scratch.
* GPU (`gpu_show`):
  * Insert instances get `GpuGraphDesc::inputs = [strip frame]`.
  * The mixer records them through `InsertRecorder`; they are never recorded or cleared on their own.
  * An insert whose graph needs the CPU makes the whole show build for the CPU, with a `W01-GPU-BUILD` warning that names the insert.
  * `GpuShow::meters() -> Option<&MeterBlock>` returns the newest meter download, which lags like the master does.
* Readback:
  * `Readback { meters, have_meters, strip_paths }`, `Readback::for_show(slots, strip_paths)`, `fill_meters(Option<&MeterBlock>)` (RT-safe).
  * `readback_buffer_for(slots, strip_paths)` and `readback::strip_paths(&MixerProgram)`.
  * The buffer is replaced whenever the slot count or the strip paths change.
* `backend::render_backend_info(&BackendState, Option<&CompiledShow>)` fills `EngineStatus.backend`.
* Tempo:
  * `transport.set_bpm` / `transport.tap_tempo` write `/project/settings/bpm` as one undoable `project.set_settings`. The tap estimate runs on Control (`ControlService::tap`).
  * `Backend::on_batch` sends `SetBpm` to Render whenever the document tempo changes (set_bpm, taps, undo/redo, `cmd.apply`).

### `lux-api` (protocol, TS regenerated)

* `Topic::Meters` (`"meters"`) is latest-wins. Its payload is `MetersMsg { epoch, strips: [StripMeterMsg { path, levels }], master_pre, master_post }`, with `MeterLevels { mean, peak, color }`.
* It is published from `ReadbackSnapshot.meters: Option<Arc<MetersMsg>>` on the live tick, and only when the snapshot changed (`Hub::publish_meters`).
* `EngineStatus.backend: Option<RenderBackendInfo { kind: cpu|gpu, adapter, reason }>`.

### `lux-commands`

* New `MixerCommand`s, each with an exact inverse:
  * `SetScope { track, scope }`;
  * `AddClipSlot { track, slot, index }`, which shifts an `autoplay` at or after `index`;
  * `RemoveClipSlot { track, slot }`, which clears or shifts `autoplay` (the inverse restores it);
  * `SetSlotClip { track, slot, clip }`: the graph must exist, and a clip id appears in one slot per track.
* `has_stop`, `autoplay` and `launch_quantize` remain generic `Set`s.

## Completion (catalogue: 02-8, 02-13, 02-14, 02-23)

### `lux-graph` nodes (`crates/lux-graph/src/nodes`)

* **New modules.** All are registered by `NodeRegistry::builtin()`, in the order
  `… ctl, math, conv, fields, strands, utility, texture, fire`.
  * `math`: `lux.ctl.math` (24 ops), `map_range`, `clamp`, `mix`, `curve`, `compare`,
    `select` and `quantize`. These are lifted: they run at control rate on control inputs and
    become a pointwise kernel when any input is per-pixel. The module also has `logic`,
    `color_compose` (hsv / oklch / rgbw / kelvin), `color_split`, `palette`, `vec_compose`
    and `vec_split`, plus the stateful `slew`, `random`, `noise1d` and `edge` (Schmitt).
    Public helpers: `kelvin_rgb`, `oklch_rgb`, `rgb_oklch`, `rgb_hsv`, `slew_step`, `schmitt`.
  * `conv`: `lux.conv.fill`, `rasterize`, `gray`, `vec_to_color`, `edge` (Schmitt at 0.5 with
    hysteresis 0.1), `pulse`, `selection_mask` and `selection_field`. There is one registered
    node per `AutoConverter`, which `tests/compiler.rs` asserts.
  * `fields`:
    * generators `lux.gen.plasma`, `bars`, `strobe_gen` and `color_wash`;
    * fields `lux.field.sphere`, `plane_wave`, `radial`, `noise3d`, `box`, `cylinder`, `cone`,
      `sdf_op`, `sweep`, `distance`, `coords` and `transform`.

    Every field takes an optional `pos: Field<Vec3>` input. That input is the coordinate form
    of 02 `WithCtx`: a domain transform is a field feeding `pos`.
  * `strands`:
    * topology nodes `lux.topo.strand_gradient`, `per_prop`, `prop_index_fx`,
      `single_strand`, `comet`, `twinkle` and `bars_buffer`;
    * effects `lux.fx.strobe`, `trails`, `mirror`, `pixelate`, `blur`, `shift_strand`,
      `vignette`, `rotate`, `zoom`, `translate` and `kaleidoscope`.

    Line effects use build-time per-pixel line tables (`stride`, `len`, `k`) over strand or
    prop scope; the line start `i − k·stride` is derived from `PixelIndex`. Neighbours are read
    through exact-integer `FrameLoadAt`, and every line kernel fits 16 storage buffers even
    when fused. Strobes run at exactly the
    requested rate, with no limiter: `rate` is in Hz over [0, 60], or synced at 1/64..64 beats.
  * `utility`: `lux.struct.reroute`, `lux.debug.probe_view`, `index_view` and `timer`.
  * `texture`: `lux.conv.field_to_tex` (params `width` / `height`), `lux.conv.project`
    (`filter`: bilinear | mip, `lod`) and `lux.field.tex_as_field`.
  * `fire`: `lux.gen.fire`, a CPU node implementing Fire2012 per strand. It is preallocated at
    build and runs at most 8 steps per frame. Wind couples neighbouring strands, and the
    palette is `color_1..4` with stops. (Later: it has a GPU lowering, `GpuLowering::Fire`,
    `lux-render/src/gpu/fire_pass.rs`; both arms use a counter-based hash RNG keyed by seed,
    step counter and the strand's emitter, and its heat is per-pixel state.)
* **`registry::Category`** gains `Field`, `Conversion` and `Debug`.
* **Ramp defaults.** `fx.posterize` `smoothness` and `fx.threshold` `softness` now default
  to 0.2 instead of 0.05. The ramp slope is 1.5 / width, and it multiplies a one-ULP f16
  input difference; at 0.2 that stays inside the parity budget.

### `lux-graph` compiler (shared files, additive)

* **`autoconv::insert_converters(&mut Graph, &NodeRegistry) -> bool`** runs as a pre-pass on
  the compiler's private copy, inside `prepare_graph`.
  * Every edge whose `plan_conversion(src, expected)` chain needs a converter node is
    rewritten. The chain is recomputed from the inferred port types, not read from the
    accepted-edge plans.
  * `Rasterize` and control-rate `Gray` / `VecToColor` stay register bindings.
  * Hidden node and edge ids are `derive(edge, (tag << 8) | k)`.
  * A graph output takes its interface type (default `Frame`).
* **`classify`** is driven by `plan_conversion`. An empty chain, or a control-source `Gray`
  or `VecToColor`, is a binding; `[Rasterize]` rasterizes. Any other chain still present at
  classification time is `E0201`.
* **`infer::resolve_vars`** is now `pub(crate)`. A `Selection` source lifts a lifted input to
  per-pixel `Scalar`, through `conv.selection_field`.
* **Textures.**
  * `Value::Texture(u16)` and the step `VStep::Texel`.
  * A kernel whose first output is `Texture` (`conv.field_to_tex`) is re-lowered together
    with its upstream field kernels into one `Step::TexelKernel`. That kernel runs over a
    texel `PixelTable`: a planar inverse projection of the stage bounds, built by
    `texel_table`.
  * `GraphProgram.texel_tables: Box<[Arc<PixelTable>]>` holds those tables.
  * A texel kernel that reads per-pixel-bound inputs (for example `gen.sparkle`) is `E0202`.

### `lux-render`

* **`vm::KernelEnv.textures: [Option<&CpuImage>; MAX_INPUTS]`.**
  * `Op::SampleTex` samples `sample_level(u, v, lod)`.
  * The channel `imm & 0xff` maps 0, 1, 2 to RGB, `A` to plane 3 and `W` to 0.
* **`GraphRuntime`** owns `textures: Box<[CpuImage]>` (with mips when declared) and
  `texel_frames`.
  * `Step::TexelKernel` runs the texel program, then copies RGBA into the image and rebuilds
    its mips.
  * The steady state does not allocate (`zero_alloc` stays green).
* **GPU.** Programs with texture steps report `I01-GPU-FALLBACK` and run on the CPU.

### Tests

* `lux-render/tests/catalogue.rs` holds analytic goldens: colour fx, `comp.over`, lifted
  math, converter insertion, texture round trip, implicit `tex_as_field`, and `E0202`.
* The catalogue parity harness (`lux-engine/tests/gpu_parity`) enumerates every node whose
  first output is per-pixel or `Texture`. Each input is fed a source of its own type, found
  in the registry.

### Known gaps

* **`gen.image`** is not registered: it needs the M2 asset pipeline.
* **Texture programs on GPU** use the CPU fallback.
* **`WithCtx`** is expressed as `pos` inputs and the coordinate-transform nodes.
* **Frame `mirror` and `kaleidoscope`** are line-based or coordinate-based.
* **List strands:** pixels on strands stored as index lists are unchanged by line effects.
* **`fx.strobe` trigger input** flashes for the trigger frame only.
* **Stateful nodes reset on recompile:** ~~`gen.fire` state~~ (fixed: its heat is per-pixel
  state carried across recompiles and remapped with its pixels, on the CPU and the GPU), and
  the `single_strand` step counter (which wraps at 2²⁰).
* **Control-rate only:** `ctl.color_compose`, `color_split` and `palette`.

## Completion (graph: 02-7, 02-12, 02-15, 02-16, 02-18, 02-19, 02-20, 02-21, 02-22)

### Inference and folding (02-12, 02-7)

* **One inference.** `lux_graph::infer::infer_types` is now `compile::analyze_types`: the
  compiler's own `Analysis` phases (resolve → validate edges → break cycles → schedule → infer).
  The M0 pass is gone; `infer.rs` keeps only `ResolvedTypes`, the per-node rule
  (`pub(crate) node_types`, `edge_plan`) and the variable/element joins. `GraphProgram.types` is
  the result of the compile that produced the program, so `graph.types` and codegen agree by
  construction. Duplicate edges into one input are resolved deterministically: the smallest
  `EdgeId` wins, the others get the diagnostic.
* **Fold in the compile.** `fold::fold_constants` runs in `prepare_graph` (bypass folding). Compile-
  rate selection folding and DCE stay in the builder/analysis. `GraphProgram.fold: FoldReport
  { bypassed, selections, luts, dead }` reports what the compile removed (`removed()`).
  `fold::remove_dead` is a tool utility: dead nodes stay typed for `graph.types`.
* `compile::check(graph, registry)`: stage-free analysis diagnostics (used by
  `graph.diagnostics`).

### Subgraphs, exposed params, presets (02-15, 02-22)

* `lux-model` `doc::graph`: `NodeInstance.subgraph: Option<SubgraphRef { Inline(Box<Graph>),
  Linked { library } }>` (a host without it falls back to its legacy `graph` param);
  `Graph.exposed: IndexMap<ExposedKey, ExposedParam { key, label, targets: [ExposedTarget { node,
  param, map: MapCurve }], default, group }>`; `MapCurve { Identity, Linear, Exp, Table }` with
  `apply`; `Graph.presets: IndexMap<PresetId, GraphPreset { id, name, scope: PresetScope
  { Exposed, AllParams, Nodes }, values: [PresetValue { addr: ParamAddr, value }], color }>`.
  Empty maps are omitted, so existing files are unchanged. `derive_u128`, `derived_node_id`,
  `derived_edge_id`, `SUBGRAPH_NODE` moved here so commands and compiler derive the same ids.
* `lux-model` `doc::subgraph` (expansion moved from lux-graph, which re-exports it):
  `expand` never fails as a whole (a broken host renders black: `E0205`/`E0206`, warnings
  `W0207`/`W0208`); overrides are applied to the inner graph before recursive expansion; exposed
  values go through their curves; a Linked instance can only override exposed params.
  `inline_subgraph(graph, host, resolve)` inlines one level with the compiler's derived ids (so
  exploded nodes keep their runtime state).
* Commands (`GraphCommand`, every one with an exact inverse, P1 patch round-trip tested in
  `lux-commands/src/tests/subgraphs.rs`): `SetSubgraph` (rejects links that recurse),
  `ExposeParam` / `UnexposeParam`, `SetParam` on a host (validated against the inner targets),
  `GroupIntoSubgraph` / `ExplodeSubgraph` (undo through `ReplaceGraph`), `SavePreset` (captures
  the scope when `values` is empty; no compile dirt) / `DeletePreset`, `RecallPreset` /
  `ApplyNodePreset` (one undo step of param writes; vanished targets skipped with `W0209`),
  `SetShaderSource`. `RemoveGraph` refuses a graph still linked by a subgraph node.
* `ReplaceGraph` gained `order: Option<GraphOrder { nodes, edges }>`: inverses carry it, so undo
  restores node and edge order exactly (JSON objects keep none). New groups store their inner
  graph in id order for the same reason.
* `/graphs/{g}/exposed` and `/graphs/{g}/presets` resolve in the document view (read-only to
  generic `set`).

### Shader nodes and hot reload (02-21)

* Type ref `user.shader:<sha256 hex of the source>` (`shader_node::shader_type_ref`); the source
  is the node's `source` param, an optional `file` param names a WGSL file
  (`SHADER_TYPE_PREFIX`, `SHADER_SOURCE_PARAM`, `SHADER_FILE_PARAM` in `lux-model`).
* `ShaderNodeType` implements `NodeType` (ports and params from `reflect`, plus `source` and
  `file` text params). `shader_node::prepare(src)` reflects and caches by type ref (bounded by the
  distinct sources, like the interned strings); `cached(ty)`.
  `NodeRegistry::with_shader_nodes(graph)` returns the registry plus the graph's shader types
  (borrowed when there are none) and `E0701` for sources that do not reflect or do not match
  their type. The compiler, `validate`, `check` and `infer_types` use it.
* `NodeCatalog::prepare_shader` (default: unsupported); `RegistryCatalog` implements it and knows
  prepared types in `has_type` / params. `AddNode` of a shader type and `SetShaderSource` validate
  the source first, so an invalid edit is rejected and the last good source keeps rendering.
* CPU behaviour (V4): build reports `W0702` and the node is disabled (transparent black). GPU
  execution of user WGSL is not lowered yet, so this holds on both backends (see gaps).
  **Superseded by "Completion (shader: M1c-B1)" below** (GPU execution; `E0501` + `W0503` on the
  CPU backend).
* Hot reload: `lux_engine::shader_watch::ShaderWatch`, a `lux-shader-watch` thread (no RT
  thread) that polls the files named by shader nodes (mtime + length, 250 ms, blocking waits on
  a channel, no sleep) and reports changed text. The Control service syncs the watch set when the
  document rev changes and applies each change as a `SetShaderSource` command (`Origin::system`,
  recorded in history).

### Quick-fixes over the API (02-19)

* `lux_graph::quickfix::diagnose(graph, registry, resolve) -> Vec<FixedDiagnostic { diagnostic,
  fixes }>` and `QuickFix::label`.
* API `graph.diagnostics { graph } -> GraphDiagnosticsResult { diagnostics: [GraphDiagnosticInfo
  { diagnostic, fixes: [GraphQuickFix { label, commands }] }] }` (`lux-api` proto/schema/session,
  `RequestBody::GraphDiagnostics`). Answered by the Control service from the document
  (`lux_engine::graph_fixes`), so it works for graphs that are not playing. Each fix is a ready
  `doc.apply` batch: `InsertNode` → `add_node` (id derived from edge and type) + two `connect`s;
  `ReplaceNode` → `remove_node` + `add_node` (same id, params, position, index) + `connect` of its
  edges with their ids; `SetParam` (interface key) → `set_param` to the first declared key.

### Node descriptors in TypeScript (02-20)

* `registry::descriptors_ts(registry)` writes `apps/studio/src/gen/nodes.ts`: `NodeCategory`,
  `PortDescriptor`, `ParamSpec` (discriminated by `kind`), `ParamDescriptor`, `NodeDescriptor`,
  `BuiltinNodeType` (union of type refs) and `NODE_DESCRIPTORS`. Staleness-checked in
  `lux-api/tests/generated.rs` (`LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`
  regenerates it together with `proto.ts`).

### State migration and fresh-state recovery (02-18)

* `NodeState::migrate_into(&mut self, fresh: &mut dyn NodeState) -> bool` (default `false`;
  `PhaseState` keeps its phase). `state::migrate_state(old, fresh)`: per-pixel buffers copy the
  overlapping prefix (identity remap), custom states call `migrate_into`. RT-safe.
* `StatePlan.migrate: [(old, new)]` for same identity / new signature; `plan_states_with(prev,
  new, forced)` skips carry and migration for forced keys. `StateStore::install` runs the
  migrations after the carries; the old objects are retired as before. `ShowSwap.migrations`
  mirrors the pairs.
* Fresh-state panic recovery (02 §8.6): `ShowCompiler::force_fresh(instance, node)`;
  `CompileJob.fresh`; `Engine` turns each `RtEvent::NodeFault` into a request (in-process
  compiler: immediate recompile; external compiler: `Engine::take_fresh_requests`, which the
  backend puts into the next job). The new epoch rebuilds that node's state and clears the
  quarantine.

### Feedback on the GPU (02-16)

* `RenderPlan` lowers `FeedbackRead` / `FeedbackWrite` to `Copy` steps from / into the pair's
  persistent buffer (resource `nf + textures + fb`, keyed `Lifetime::Persistent`; no
  `FeedbackSwap`). `gpu_show::gpu_ineligible` no longer sends feedback programs to the CPU.
  Parity: `gpu_e2e::feedback_runs_on_the_gpu_identically_to_the_cpu`.

### Known gaps (graph)

* User WGSL shader nodes have no GPU lowering yet (no prelude / `params` relocation into the
  kernel ABI): they render black with `W0702` on both backends.
* GPU feedback buffers are not carried across recompiles (`GpuGraphRuntime::take_persistent`
  is not yet wired into `gpu_show`): after a recompile the GPU feedback history restarts black,
  whereas the CPU carries it.
* Migration of per-pixel buffers uses an identity pixel remap (no `PixelRemap` from stage
  topology changes yet).
* `GroupIntoSubgraph` emits no `StateRename` carries: grouped stateful nodes get derived runtime
  ids and restart fresh. (`ExplodeSubgraph` gives the exploded nodes the derived ids they already
  ran under, so exploding keeps their state.) Exposed params are structural (a value edit
  recompiles) rather than live slots.
* `graph.diagnostics` offers fixes only for nodes of the graph itself (not for nodes inside
  subgraphs, whose ids are derived).

## Completion (tap: 01-10)

`node_tap` streams (07 R14, 01-10) are served end to end: Control validates the target and
allocates a tap slot, the next compile materializes the tapped outputs (fusion rule M1), Render
copies them into the preview bus without allocating, and the Preview thread encodes kind-3 LXB1
thumbnails.

### Protocol

* `stream.open {kind: "node_tap"}` now replies **after** Control validated the target (unknown
  graph / node / output port → `NotFound`, bad params → `InvalidParams`, all 8 slots in use →
  `Busy`); the stream is removed again on failure or timeout (`request_timeout_ms`). Resume
  re-opens are still fire-and-forget. No proto type changed (no TS regeneration).
* Payload (kind 3): `lux_api::stream::image` — `ImageHeader { w: u16, h: u16, codec:
  ImageCodec, quality: u8 }` (`IMAGE_HEADER_LEN = 6`, `encode`, `split`, `raw_len`), then the
  image. `ImageCodec { Rgba8 = 1, Jpeg = 2, Webp = 3, H264 = 4, RgbaF32 = 16 }`; the engine
  sends `Rgba8` thumbnails and, for `preview: "scalar"`, one `RgbaF32` texel (the control
  value). Every frame is a keyframe; `FROZEN` mirrors the render state.
* Thumbnail: front view (X right, Y up, 03 K1), stage bounds aspect-fitted and centred; each
  texel is the mean of the pixels falling in it (white folded into RGB), sRGB8, alpha 255 where
  a pixel falls else 0.

### lux-engine `node_tap` (new module, owner key **tap**)

* `NodeTapRequest { slot, generation, session, graph, node, port, instance: TapInstance }`,
  `TapInstance { Auto, Owner(GraphOwner), Every }` (`Every`: legacy `ShowCompiler::set_taps`).
* `ParsedTap::parse(&Value)` / `validate(&Document, Option<&NodeRegistry>)`; `NodeTapView {
  Thumb { w, h }, Scalar }`; `MAX_THUMB_EDGE = 2048`; `codes::NODE_TAP = "W01-NODE-TAP"`
  (compile warning for untappable values, e.g. textures, or ports unknown to the program).
* `NodeTapRegistry` (Control): `open / close / close_client / get / len / requests`; slots
  `< preview_bus::NODE_SLOTS`, a generation per binding (wraps, never 0).
* `TapPlan` (compile): one `GraphOwner::Preview` instance per (session, graph) of `Auto` /
  `Owner` requests, per-instance tap sets for `compile_with_taps` (part of `GraphCacheKey`), and
  `bindings(..) -> (Arc<[NodeTapBinding]>, diagnostics)`.
* `NodeTapBinding { slot, generation, node, port, value: TapValue, primary, preview }`,
  `binding_bit`, `primary_marks`; `fill_node_taps(bindings, evaluated, TapTick)` (Render, RT
  safe: copies a tap from its primary instance when that ran on the CPU this tick, else
  evaluates the preview instance once per tick).
* `ThumbGeometry::new(epoch, &PixelTable)` / `bins(w, h)`, `Thumbnailer::rasterize`,
  `encode_node_payload`, `encode_node_frame`, `geometry_for`; `preview_prefix(session, graph)`
  (`/previews/{session}/graphs/{g}`), `preview_param_path`; `TAP_DEBOUNCE = 150 ms` (02 §8.9).

### Changed interfaces

* `lux_graph::instance::GraphOwner::Preview { session: u64, graph: GraphId }` (identity hash
  tag 5; never shared with a performance instance). The spec text names only `session`; the
  graph is part of the owner so one session can preview several graphs.
* `CompiledShow.node_taps: Arc<[NodeTapBinding]>`; `CompileJob.taps: Option<Arc<[NodeTapRequest]>>`
  (`None` keeps the compiler's current set); `ShowCompiler::set_node_taps / node_taps`
  (`set_taps` now maps to `TapInstance::Every`; `taps()` removed).
* `ControlHost::check_node_tap(&Document, &ParsedTap)` and `set_node_taps(Arc<[NodeTapRequest]>)`
  (default: validate without a registry / `Unavailable`); `ControlService` handles
  `StreamOpen/Update/Close` of `node_tap` and frees a client's taps on disconnect.
* `preview_bus`: `PreviewCmd::{OpenNodeTap, RetargetNodeTap, Geometry}`; `PreviewFrame.{
  node_generation, node_scalar }`. `Engine` sends a `ThumbGeometry` per stage change
  (`geom_version`, pixel count).
* Backend: tap changes are debounced 150 ms, then compiled with `CompileReason::Edit`; value
  edits of a graph's node params are mirrored to the preview instances' param paths.
* GPU: a tapped non-insert instance falls back to the CPU (`I01-GPU-FALLBACK`, "a node_tap
  preview of it is open"); `GpuShow::cpu_evaluated(i)`.

### Tests

* `tests/node_tap_ws.rs` (CPU and GPU-auto): open taps over the WS API, thumbnails equal the
  CPU reference (`ThumbGeometry` + `Thumbnailer` of the analytic node output) texel for texel,
  edits follow, close stops the stream, a reopened tap reuses the slot; bad node / port rejected.
* `tests/zero_alloc.rs`: `serving_engine_with_node_taps_open_is_allocation_free`,
  `edit_storm_with_node_taps_open_is_allocation_free`.
* Unit / property tests in `node_tap.rs` (bins, rasterization, registry, parse, plan, LXB1
  round trip) and `lux_api::stream::image`.

### Known gaps (tap)

* A tap whose primary instance is not evaluated on the CPU this tick (GPU insert, inactive
  clip) is served by the session's preview instance, evaluated on Render ticks only when needed;
  for a tapped insert the preview instance's input frame is transparent black.
* Value-only edits reach preview instances only through the mirrored node-param paths; other
  live slots of the graph keep their compiled value in the preview instance until a recompile.
* Texture-valued outputs are not previewable (`W01-NODE-TAP`); no JPEG / WebP / H.264 encoder
  (only `Rgba8` / `RgbaF32` are sent).

## Completion (integration)

Appended by the integration agent. It records how the four completions above meet in the running
engine, and the seams fixed on the way.

### Showcase project and end-to-end test

* `examples/neon-garden` (RUNNING §11) is First Light's stage with these graphs:
  * a field, texture, strand and fire catalogue graph;
  * a linked Library subgraph with an exposed param;
  * graph presets;
  * two clip slots (Texture projector / exact-rate strobe);
  * insert effects on a track and on a return bus;
  * feathered track scopes and a post-fader send;
  * a WGSL shader node hot-reloaded from `shaders/pulse.wgsl`.
* `crates/lux-engine/tests/showcase.rs`:
  * `showcase_renders_identically_on_cpu_and_gpu` (offline):
    * one instance per played graph;
    * plasma, strobe and both inserts run as GPU kernels;
    * Texture and fire graphs fall back to the CPU, reported;
    * CPU == GPU within the parity budget across a slot launch.
  * `showcase_runs_over_the_api_on_the_{cpu,gpu}`: the whole feature set over a real WebSocket
    (list in RUNNING §11). The test client gained `Client::value_until` (a `values` stream
    reader).

### Seams fixed

* **Library graphs in `graph.diagnostics`.** `compile::check` reported `E0501` for every
  Library graph, because it used the playability check of `compile`. It now analyses a Library
  graph as the content a subgraph node expands it into (`Playable::OrLibrary`). Playing a
  Library graph directly is still `E0501`.
  * Test: `lux-graph/tests/completion.rs::library_graphs_are_checked_but_not_played`.
* **Shader `file` paths** resolved against the engine's working directory, so a project's
  shaders broke when it was opened from elsewhere. Relative paths now resolve against the
  project directory:
  * `ShaderWatch::sync(doc, base)` and `watched_of(doc, base)` take the base directory.
  * `ControlHost::project_root()` is a new default method (`None`); `EngineHost` returns the
    open project's root.
  * The watch set is re-resolved after every `project.*` request (open / save-as move the
    root).
* **f32 param values in the document.** `RegistryCatalog` canonicalized float components by
  widening them (`f64::from(f32)`). A typed `0.4` was stored, saved and served as
  `0.4000000059604645`. Stored and live values now use the shortest decimal that round-trips the
  `f32` (`service::f32_json`), so `0.4` stays `0.4` and an unchanged value compares equal to its
  request.
* `nodes::strands::prepare_translate`: newest-stable clippy (`needless_range_loop`) fixed.

### Known gaps (integration)

* User WGSL shader nodes still have no GPU lowering (02-21 stays PARTIAL): the showcase keeps
  its shader node off the tracks. It exercises hot reload and validation only.
* `examples/neon-garden/shaders/` is not a project directory the loader owns, so `validate`
  prints the informational `I0802` for it.

## Completion (texture: M1c-B1 §4, GPU texture path and per-step mixing)

Appended by the M1c-B1 texture agent. Texture graphs, graphs with a CPU node and graphs with
`comp.blend` now run on the GPU backend instead of the per-graph `I01-GPU-FALLBACK`. The
integration section's "Texture and fire graphs fall back to the CPU" no longer holds:
`showcase.rs` now requires every played graph on the GPU.

### What runs where

* **Texel kernels** (`Step::TexelKernel`: `field_to_tex` with its fused upstream field) are
  emitted in the plan's `Domain::Texels { w, h }` (`EmitDomain::Texels`): one invocation per
  texel, 16×16 workgroups, positions from the texture's texel table (`gpu::texture::TexelSet`,
  bound as group 1 through `KernelBinding.columns`).
  * Adapters with `rgba16float` storage: `textureStore` into the texture
    (`IoBinding::TextureOut`).
  * Without (`GpuCaps.storage_rgba16f = false`): packed f16 texels into a row-padded buffer
    (`IoBinding::TexelBuf`, rows of `abi::texel_row_texels(w)`), then `copy_buffer_to_texture`.
    **Deviation:** §4.1 named a fragment-pass fallback; the buffer + copy keeps one emitter and
    one arithmetic path for both targets. Forced in tests by `GpuOptions::no_storage_textures`
    (env `LUX_GPU_NO_STORAGE_TEXTURES=1`).
  * A disabled texel kernel (fault) clears every level of its texture (`TextureClear`, load-clear
    render passes: `CLEAR_TEXTURE` is not a required feature).
* **Mips:** `RenderPlan::build` adds `PlanStep::GenerateMips` after a GPU texel kernel into a
  mipped texture; `gpu::texture::MipChain` renders each level from the previous one with a 2×2
  box (`SystemKernels.mip`), matching `CpuImage::downsample_into` (edge clamp, odd sizes).
* **Sampling:** `SampleTex` lowers to the prelude's `lx_tex_sample_level` (manual bilinear /
  trilinear with `textureLoad`, clamp-to-edge, non-finite UV → 0, non-finite LOD → level 0;
  identical arithmetic to `CpuImage::sample_level`). One sample is shared by the channels of the
  same (texture, UV, LOD); W reads 0 and alpha is `.w` (`wgsl::tex_channel`).
* **`comp.blend`** (`Step::Builtin`) is a `gpu::blend_pass::BlendPass`: copy `a`, composite `b`
  with the node's `mode` / `opacity` read from the composed param block every frame, with the
  CPU arm's edge rules (NaN/negative mode → `Normal`, ≥ `BlendMode::ALL.len()` →
  `BlendMode::default()`, opacity NaN → 0, clamped).
* **Per-step CPU/GPU mixing (§4.6):** `RenderPlan.cpu_steps` marks program steps that run on
  the CPU (the GPU backend: `Step::Cpu` without a GPU lowering; `gen.fire` has one since and
  is a node pass). `gpu_show::partition_instance` runs
  `GraphRuntime::eval_partition` (control parts + those steps) and stages each `Upload` source;
  the upload lands in the same tick (no latency). Upload destinations are pinned (queue writes
  land before the tick's commands, so they must not alias). Each CPU node is reported with a
  node-targeted `I01-GPU-FALLBACK`.
  * GPU → CPU edges get `ReadbackIssue` at the end of the plan and `ReadbackFrameConsume` at the
    start (consumed by `GpuGraphRuntime::consume_frame_readbacks` into the CPU frame register),
    the source pinned, the node listed in `RenderPlan.latent` and reported with `W0502`
    (`gpu_show::codes::GPU_CPU_LATENCY`). No built-in node creates such an edge today (the only
    CPU node has no inputs); the plan side is unit-tested.
* **Node passes** are built against the runtime through `executor::GpuPassBuilder` /
  `PassBuildCx` (params, frame and derived buffers, sampler, dummy texture, resource
  resolution); `GpuGraphDesc.pass_builders`. `raster::ImagePass::new(ImagePassDesc)` is the
  Image-shader seam (render pass into level 0, `GenerateMips` follows); its ABI is documented in
  `gpu/raster.rs`. `gpu_show` calls `gpu_shader::build_shader_passes` at `// SEAM: shader
  passes`; a `ShaderImage` node without a builder sends its graph to the CPU fallback.

### Tests

* `lux-graph`: `plan::tests::{cpu_to_gpu_edge_uploads_same_tick,
  gpu_to_cpu_edge_reads_back_with_latency, gpu_texel_kernel_regenerates_mips}`;
  `tests/wgsl.rs::texture_kernels_emit_in_their_domain_and_validate` (both texel targets,
  channel mapping, one shared sample).
* `lux-render/tests/gpu_texture.rs` (lavapipe, `tex_tol`):
  `mip_chain_matches_cpu_downsample_per_level` (8², 7×5, 13×1, 1×9, 64×33, 3², 1²),
  `sampling_helpers_match_cpu_bilinear_and_trilinear` (in / out of range, non-finite UV and LOD,
  LOD past the last level), `blend_pass_matches_cpu_blend_for_every_mode` (17 modes, edge
  modes and opacities), `tex_tol_stages_follow_the_contract`.
* `lux-engine/tests/gpu_texture_e2e.rs`: `project` bilinear and mip at LOD 0 / 1.5 / 3 / 12,
  unfused and fused, on both texel targets; `tex_as_field` fused == unfused == CPU;
  `gen.fire` → kernel without latency (node-level I01, no W0502). (Later:
  `fire_node_is_a_gpu_pass_without_fallback`; `gen.fire` is a GPU node pass, no I01.)
* `gpu_e2e.rs`: the catalogue sweep runs its texture nodes on the GPU; the demo's blend graph
  is required on the GPU. `zero_alloc.rs::gpu_texture_blend_and_fire_pass_steady_state_is_allocation_free` (formerly
  `…_cpu_partition_…`).

### Known gaps (texture)

* ~~`node_tap` previews still send the tapped graph to the CPU fallback~~ Fixed: taps are read
  back from the device (Completion: 02-21 shaders + GPU textures).
* A faulted `comp.blend` node (CPU: output cleared) is not mirrored on the GPU blend pass,
  which keeps blending; built-in blend has no fault source today.
* Hardware `textureSample` filtering (user Image shaders) has no table bound; see M1c-B1 §4.4.

## Completion (shader: M1c-B1, row 02-21)

Plan: `docs/dev/M1c-B1-shaders.md` (§1–§3, §5–§9; the texture half is "Completion (texture)").
Row 02-21 is PASS in M1d-VERIFICATION.

### Grammar, reflection, rewrite (`lux-graph/src/shader/`)

* `directives.rs`: the 02 §10.3 `//! lux.*` grammar (`lux.node name=… loop_limit=… loop_budget=…`,
  `lux.param NAME : TYPE = DEFAULT range(a,b) curve(…) label(…) unit(…) doc(…)`, `lux.input`,
  `lux.output … size(w,h)`). Other `//!` lines are documentation. Legacy `//! @param` / `@kind`
  is **E0701** "legacy directive '@param' — use '//! lux.param NAME : TYPE = DEFAULT range(a,b)'
  (see docs/spec/02-node-graph.md §10.3)" at the line; unknown kinds / attributes are **W0703**.
  `loop_limit` default 4096 (1..=65536), `loop_budget` default 2^20 (1..=2^24); no other caps.
  `semantic_hash` = sha256 of the source with every `//!` line blanked.
* `source_map.rs`: naga spans → user line and UTF-16 column (`SourceSpan` on `Diagnostic`, also
  `wire::Diagnostic.span`). Errors inside the prelude are reported at line 1 "(inside prelude
  helper `fn`)", errors in the generated wrapper "(in the generated call wrapper)".
* `prelude.wgsl` / `prelude.rs`: `LuxCtx` (02 §10.2), `LuxFrame`, helpers (`lux_hash11/21/31/33`,
  `lux_hashf11/31`, `lux_noise3` = `Op::Noise3`, `lux_fbm3`, `lux_worley3`, `lux_hsv2rgb`,
  `lux_rgb2hsv`, `lux_rotate2`, `lux_palette`), with Rust twins in `prelude_ref.rs` (hashes bit
  exact). The generated header declares `lux_load(frame, index)` and the frame-input constants;
  the wrapper `lux_call(ctx, i, n, params, own, mode)` (Field / Pixel) or
  `lux_image_call(uv, px, params, frame)` (Image) fills the params, the loop budget and the
  own-pixel values and calls `field` / `pixel` / `image`.
* `reflect.rs`: flavour detection (`field` / `pixel` / `image`; `@compute` is **E0706**),
  signatures, the param type table (f32, i32, u32, bool, enum, color, vec2..4; reserved member
  names `source`, `file`, `width`, `height`), resources (one uniform params struct,
  `texture_2d<f32>`, sampler; anything else E0701), the `LuxCtx` field mask (fields read decide
  the IR attrs computed; `normal` reads zero with **I0705**), frame inputs (Pixel only; unused
  inputs W0703) and the own-pixel / neighbour classification of every `lux_load`.
* `loop_guard.rs`: per `Statement::Loop` a counter reset before the loop and checked at the head
  of each pass (`> loop_limit` breaks), plus the shared per-invocation `lux_budget` (checked
  before the decrement, never wraps). A `for` loop's condition test is part of its body, so a
  loop of `n` iterations makes `n + 1` passes (documented values in `gpu_shaders.rs`).
* `rewrite.rs`: builds the `ShaderTemplate` (module = prelude + header + user + wrapper,
  compacted; probe-emitted once so emission cannot fail later). The template cache is keyed by
  the semantic hash, so a directive-only edit reuses the module and emits identical WGSL.
* `emit.rs`: per-instance emission with the prefix `u<h8>_n<slot>_` on every module-scope name
  and the resources rebound in group 2 (textures + sampler slots; for opaque Pixel shaders each
  frame input's `rgbw` + `a` buffers). Declarations the compacted module dropped (an unsampled
  texture, a sampler slot without a user sampler, a frame's α buffer) are re-added so the
  kernel's binding layout matches its io list exactly.
* `lower.rs`: `ShaderKernelNode` (Field / Pixel → `ShaderCall` / `CallArg` / `ShaderOut` IR ops
  fused into kernels; `grid`, `grid_size`, `prop_rand` from compile-time per-pixel masks; `time`,
  `beat`, `dt` from three derived slots computed in f64), `ShaderClock` and `image_module` for the
  Image flavour's `ImagePass` (texture agent ABI).

### Deviations (recorded here)

* **Per-instance prefix** instead of 02 §10.3's `user_<hash>_field`: two instances of one shader
  can share a kernel with different param offsets and bindings.
* **Params store** instead of threading a params pointer through user functions: every
  `params.member` access is redirected to a module-private `lux_pstore` filled by the wrapper
  per invocation (equivalent per invocation; no signature rewriting of user helpers).
* **Pixel α = 1**: a Pixel shader returns RGBW; the node's α is 1 (Field `vec4` likewise; Field
  `f32` is `[v, 0, 0, 0]` with α 1). Image shaders write premultiplied RGBA into a texture.
* `lux.input NAME : texture canvas(id)` is parsed and reported **W0703** "not supported in M1".

### Engine, commands, API

* `CompileCx.backend`; the build gate reports `E0501` for GPU-only types on the CPU;
  `lux_engine::compile` adds `W0503` per instance (code `codes::GPU_ONLY_IN_CPU_SHOW`). The
  per-graph cache key folds in `lux_graph::shader::suspect_generation()`.
* `lux_graph::compile::check_on(graph, registry, backend)` and
  `lux_graph::quickfix::diagnose_on(…, backend)`: `graph.diagnostics` now passes the installed
  epoch's backend (`graph_fixes::graph_diagnostics(doc, p, backend)`), reporting `E0501` and every
  `NodeType::check` output for graphs that are not playing.
* `lux_engine::shader_guard` (new): armed → trusted (after 2 s on a live GPU epoch) → suspect
  (device lost while armed, or armed at startup), persisted with fsync in
  `state_dir()/shader_guard.json` before an epoch with new shaders is installed (served engine;
  `BackendOptions.shader_guard`, `None` = in memory). Suspects build black with **W0704**.
* `GraphCommand::SetShaderSource` gains `params: Option<Map>` (`None` reconciles: same name with
  a value valid for the new declaration is kept, everything else reads its default; `Some` sets
  the params exactly). The inverse records the full previous `(source, params)`.
* `GraphCommand::AddShaderNode { graph, id?, source?, file?, pos, params?, label?, index? }`:
  the engine computes the type ref; the Control service reads a project-relative `file` into
  `source` before applying (`shader_watch::resolve_shader_files`; `..` / absolute paths refused).
* API (`lux-api` proto + `apps/studio/src/gen/proto.ts`): `graph.node_types { graph? }` →
  `{ types }` (descriptor JSON, now with `backends` and `ui.curve`), `shader.reflect { source }`
  → `{ ty?, descriptor?, diagnostics }` (spans), `shader.enable { ty }` → `{ was_suspect }`
  (permission `doc.edit`; `ControlHost::shader_enable`).
* `gpu_show` maps user shader io (`TextureIn` / `FrameIn`) like the kernel's own; Image shaders
  are `ImagePass` steps built by `lux_engine::gpu_shader::build_shader_passes` (E0707 for an
  output above `max_texture_dimension_2d`).

### Example

* `examples/neon-garden/shaders/pulse.wgsl` migrated to the new grammar (Pixel flavour, same
  visual); GR0008 embeds it with the sha256 type ref (`lux-graph/tests/neon_garden_shader.rs`,
  regenerated with `LUX_UPDATE_GEN=1`) and plays on the new track "Pulse shader" (TR0004, Add).
  `showcase.rs` checks CPU/GPU parity without that track and the track separately.

### Tests

* `lux-graph`: shader unit tests (`shader/tests.rs`, `directives`, `source_map`, `loop_guard`,
  `prelude`, `prelude_ref`), the corpus round trip (`tests/shader_corpus/*.wgsl`),
  `tests/completion.rs` (E0501 / E0706 / legacy E0701), `tests/neon_garden_shader.rs`.
* `lux-engine`: `tests/gpu_shaders.rs` (lavapipe), `tests/shader_commands.rs`,
  `tests/shader_api.rs`, `showcase.rs::pulse_shader_track`, `shader_guard` unit test.

### Known gaps (shader)

* ~~A shader rejected by the GPU build replaces the previous program~~ Fixed 2026-12-08
  (M1c-B1 §14 item 3): the instance keeps the node's last good version and the node reports
  the rejection (`E0707` / `E0701` "GPU pipeline rejected shader"). Without a last good
  version (project reopened with the rejected source) the node is black with the error.
* ~~No GPU re-init worker after a device loss~~ Done 2026-12-08 (`gpu_recovery.rs`, M1c-B1
  §14 item 4): 1 s / 5 s / 30 s re-creation on a non-RT thread, flap guard, `engine.gpu_retry`.
* Disarming is time based (2 s on a live GPU epoch without a loss), not counted from
  downloaded frames.
* The device-loss → suspect → `shader.enable` path is tested at the compiler / guard level
  (`gpu_shaders.rs`) and, since 2026-12-08, through a served engine with device re-creation
  (`gpu_recovery.rs`).
* The Naga "original vs emitted produce identical outputs on hardware" corpus check is covered
  by the CPU-side round trip plus the per-flavour GPU twins, not by a separate GPU corpus run.

## Completion (02-21 shaders + GPU textures)

Integration of the two M1c-B1 halves (branch `claude/m1c-shaders`): WGSL shader nodes and the
GPU texture path now work together, in played and unplayed graphs, live over the API.

### What works together

* **Shaders in texture graphs**: a Field shader feeds `conv.field_to_tex` (evaluated per texel
  inside the texel kernel), a Field or Pixel shader samples a texture input (`lux_sample`,
  same arithmetic as `field.tex_as_field`), and an Image shader is a render pass in a texture
  chain (`conv.field_to_tex` → Image → `conv.project`); the mip chain is regenerated after the
  pass. Fused and unfused builds are identical bit for bit; the Image results match the CPU
  texture chain within `tex_tolerance`.
* **Hot reload while playing on the GPU**: `set_shader_source` from the file watcher recompiles
  the played instance; master and tap follow, directive-only edits keep the pipeline, invalid
  edits are rejected and the last good source keeps rendering.

### Seams fixed

1. **`node_tap` on a GPU instance** used to move the whole instance to the CPU fallback (a
   shader track went black as soon as its node was previewed, and previews of shader nodes
   were black). Now `lux-graph::plan` gives every pinned (tapped) frame register that a GPU
   step writes a readback ring (`ReadbackIssue` at the end of the tick, `ReadbackFrameConsume`
   at the start of the next: one frame of latency); the instance stays on the GPU.
   `GpuTick` carries `taps: &[NodeTapBinding]` and `taps_wanted: u32`; `GpuShow::render`
   marks, per wanted binding, the primary instance if a track evaluates it, otherwise runs the
   graph's preview instance on the GPU (it is not inserted in the mix);
   `GpuShow::tap_marks() -> (primary, preview)` feeds
   `node_tap::fill_node_taps(bindings, evaluated, preview_ran, tick)`, which reads the preview
   instance's registers for the bits in `preview_ran`.
2. **Rejected GPU builds** were reported only as a graph-level fallback. `GpuShow` now adds an
   error at every shader node of an instance whose GPU build failed: `E0707` (Image output
   above `max_texture_dimension_2d`) or `E0701` "GPU pipeline rejected shader: {reason}"
   (`codes::SHADER_GPU_REJECTED`).
3. `graph.diagnostics` of graphs nothing plays includes the backend-dependent checks (`E0501`
   at shader nodes on the CPU backend) and node types' static notes; `graph.node_types`
   returns shader descriptors (params from directives); the type ref is computed by the
   server (`add_shader_node`, `set_shader_source`). TypeScript bindings regenerated.

### neon-garden

* Track 4 `Pulse shader` (Pixel shader) unchanged; new track 5 `Kaleido shader`: graph
  `Shader projector` (`01JNG000000000000000GR0009`): radial → gray → gradient map →
  `field_to_tex` 64×32 → Image shader `shaders/kaleido.wgsl` (segments / twist / speed) →
  `project` mip LOD 0.5; Add 70 %, scoped to `matrix`.
* On the GPU every instance of the project runs on the GPU (`I01` only at node level for
  `gen.fire`). On the CPU both shader tracks are black with `E0501` + `W0503`
  (`validate`: 2 errors, 2 warnings).

### Tests

* `lux-engine/tests/gpu_shader_textures.rs` (new): `field_shader_renders_into_a_texture`,
  `field_shader_samples_a_texture_input`, `image_shader_in_a_texture_chain` (manual and
  hardware sampling), `image_shader_matches_its_uv_twin` (LOD 0 / 2.5); both texel targets.
* `lux-engine/tests/shader_gpu_live.rs` (new): served GPU engine; played shader lit, tap lit
  with the master still lit, unplayed graph's preview lit, hot reload (master + tap), directive
  edit, rejected edit; no RT-thread allocation.
* `gpu_shaders.rs::rejected_gpu_build_is_an_error_at_the_shader_node`.
* `lux-graph` unit test `plan::tests::gpu_taps_read_back_with_latency`;
  `lux-graph/tests/neon_garden_shader.rs` (both shaders embed their files).
* `showcase.rs::shader_tracks` (replaces `pulse_shader_track`): CPU black with `E0501` +
  `W0503` at both nodes; GPU all kernels, pulse matches its twin, kaleido with `twist = 0`
  matches the chain without the Image node on the CPU (`tex_tolerance`), default twist lit and
  moving; the API session checks the shader strips' meters and GPU taps on both shader graphs.
* `zero_alloc.rs::gpu_shader_and_tap_steady_state_is_allocation_free` (Field → texture → Image
  → project → Pixel neighbour shader, two taps open).

### Known gaps (02-21 integration)

* Taps on a graph without an output node are not previewable (`W0105`), on both backends.
* A GPU→CPU frame edge's latency is checked by the plan unit tests, not by a device test of a
  CPU node downstream of a shader.
* ~~No GPU re-init worker after a device loss~~ Done 2026-12-08 (see Known gaps (shader)).
* Only lavapipe is verified.
