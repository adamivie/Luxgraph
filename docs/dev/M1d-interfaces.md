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
`CanvasEmitter` (§5), and `StageGpu` uploads through `GpuContext` (§3.2).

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
| `wgsl/abi.rs` | `GROUP_UNIFORMS`/`GROUP_PIXELS`/`GROUP_IO`, `ENTRY_POINT`, `WORKGROUP_PIXELS`=256, `WORKGROUP_TEXELS`=16, `MAX_STORAGE_BUFFERS`=8, `FRAME_BYTES_PER_PIXEL`=12, `IoBinding` (+`Mask`, `bindings()`, `tag()`); group 0 adds `derived` (3) and `ctl` (4), group 1 is `px_pos`/`px_norm`/`px_topo`/`px_lens` | 02 §7.4 | graph |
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
It consumes `GpuContext` and `wgsl::abi::GROUP_PIXELS`.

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
* **M1e canvases** plug in through `wgsl::CanvasEmitter::emit_uv_fn`. Codegen calls it when
  lowering `Project` against a canvas. Before M1e, `EmitCx.canvas` is `None` and only the
  stage UV column is used.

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
| V4 | 02 §10 shader nodes on every backend | No CPU interpreter for user WGSL in M1: CPU backend outputs transparent black + `W0702` | A WGSL interpreter is out of scope; engine stays functional without GPU |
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
| V22 | 01 §8.4 GPU latency | Live Render uses pipelined readback (LED frame one tick behind the submit, never waits); offline / tests use `Latency::Synchronous` | Render must never block on the GPU |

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
    palette is `color_1..4` with stops.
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
* **Stateful nodes reset on recompile:** `gen.fire` state, and the `single_strand` step
  counter (which wraps at 2²⁰).
* **Control-rate only:** `ctl.color_compose`, `color_split` and `palette`.
