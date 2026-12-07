# M1d verification (render + mixer runtime)

Independent check of M1 wave D (M1-plan §3.4) against the code on branch `claude/m1d-render`,
run on 2026-12-07 on Linux with lavapipe (Mesa 25.2.8 llvmpipe, Vulkan) as the GPU adapter.
The verifier did not write the M1d code. Every claim below comes from a command that was run or
from code that was read; where only one of those applies, the row says so.

Status key: **PASS** = done and tested; **PARTIAL** = the core is in place and tested, but part of
the item is missing or not reachable from the running engine; **FAIL** = missing.

## 1. Gates

All commands ran with `CARGO_TARGET_DIR=/home/user/luxgraph/target`.

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `LUX_REQUIRE_GPU=1 cargo test --workspace --no-fail-fast` | 76 test binaries, 742 passed, 0 failed, 1 ignored (after the fixes; 739 passed before the added tests) |
| `cargo test --release -p lux-engine --test zero_alloc` | 6/6 pass (includes the structural + value edit storm on the GPU backend) |
| `cargo test --release -p lux-render --test zero_alloc`, `-p lux-mixer --test zero_alloc` | pass |
| `todo!` / `unimplemented!` / `FIXME` / `XXX` in `crates/`, `apps/studio/src` | none |
| `.unwrap()` / `.expect(` outside test code | none (the remaining hits are in `#[cfg(test)]` modules: `lux-engine/src/signals.rs`, `lux-stage/src/test_util.rs`) |

`LUX_REQUIRE_GPU=1` makes every GPU test fail instead of skip, so the GPU suites below really ran
on lavapipe. Without an adapter they print a `GPU TEST SKIPPED` banner, which is verified by the
`LUX_GPU=0` path in `lux_render::gpu::testenv`.

## 2. Running the engine (examples/first-light)

Release binaries built from this tree. The receiver layout came from
`lux-engine validate --export-layout`. `lux-recv --png` captured the output.

| Run | Result |
|---|---|
| `doctor` | `gpu:` section lists the llvmpipe adapter `[software]`, limits, `shader-f16 true`, 0 uncaptured errors |
| `run --arm --play --gpu require --duration 4` + `lux-recv --frames 60` | log `render backend: GPU`; 161 frames, 978 packets, 0 errors, 0 RT violations; lux-recv: 60 frames, 360 packets, 0 malformed. The PNGs show the rainbow roofline and the sparkle matrix |
| same with `--gpu off` | log `CPU backend`; same counts; the PNGs match the GPU run (the same number of lit pixels within the sparkle randomness) |
| serving (`--port 0 --sidecar`), WS client (`luxgraph.v1`), both backends | `session.hello` ok. `graph.types` on both graphs: epoch 1, 6 ports with resolved types (e.g. `{"node":"…ND0001","port":"out","dir":"out","resolved":{"Field":"Color"},"rate":"render"}`). `pixels` stream delivers LXB1 kind-1 frames (~165 in 12 s at 30 Hz) |
| edit storm over WS (~50 edits/s for 5 s: `graph.set_bypass` (structural) alternating with `graph.set_param`) | ~100 edits acknowledged, epoch 1 → ~51, 483 frames, 0 late, 0 node faults, 0 RT violations, 0 render stalls. **Before the fixes in §5:** "retirement slots full; leaking one package" errors, and 1 frame per device lost at every swap (2561 instead of 2910 packets). **After:** 2910 packets on both backends, no leaks |
| `stream.open {kind:"node_tap"}` | returns a `stream_id`, then a `client.error` notification: `MethodNotFound: NodeTap streams (not available in this engine build)`. No kind-3 frames. **FAIL**, see 01-10 below |

One cold-start run on the GPU logged a single 84 ms `render stalled` at the first frames
(lavapipe JIT on first dispatch). The other four GPU runs had none.

## 3. M1d exit criteria (M1-plan §3.4)

| # | Criterion | Status | Evidence |
|---|---|---|---|
| E1 | GPU/CPU parity suite | **PASS** | `lux-render/tests/gpu_backend.rs` (12): executor kernels, sanitize, fill, feedback, state and readback match the CPU. `lux-engine/tests/gpu_e2e.rs`: kernel project, demo project, golden project and live values render identically on both backends through the real Render tick (f16 tolerance, with a not-all-black check). **Added by the verifier:** `catalogue_nodes_render_identically_on_cpu_and_gpu_fused_and_unfused` covers all 11 pixel-output catalogue nodes × {unfused, fused alone, fused in `rainbow → T → brightness`}. 30 cases ran GPU kernels and 3 (`comp.blend`) used the reported CPU fallback; worst \|Δ\| was 4.2e-4. The golden test now also asserts that the GPU backend and GPU kernels are actually used |
| E2 | fused == unfused property | **PASS** | `lux-render/tests/fusion_equiv.rs`: proptest, 96 random chains, on the CPU reference. On the GPU, the catalogue test above compares fused and unfused against the CPU |
| E3 | install swap tests | **PASS** | `lux-render/tests/gpu_rt.rs::install_swap_is_bounded_and_allocation_free`: 1000 swaps, 0 render allocations, p99 < 200 µs. `lux-engine/tests/compile_swap.rs` (7). Output package swap: see the fix in §5 and the new `lux-output/tests/hot_swap.rs::swaps_never_skip_device_frames` |
| E4 | WGSL reflection tests | **PASS** | `lux-render/tests/gpu_backend.rs`: `reflection_derives_layouts_from_wgsl`, `reflection_rejects_abi_mismatch`, `reflection_reports_wgsl_errors_with_position_and_node`. `lux-graph/tests/wgsl.rs`: every catalogue kernel, fused and unfused, validates with naga; snapshot of a fused kernel |
| E5 | edit-storm test on GPU | **PASS** | `gpu_rt.rs::edit_storm_never_misses_a_frame` (50 edits/s for 30 s, 60 Hz, 0 missed frames in our code; on software adapters, driver stalls are reported separately). `lux-engine/tests/zero_alloc.rs::edit_storm_structural_and_value_edits_are_allocation_free` (serving engine, `GpuMode::Auto` → lavapipe). It now also asserts 0 leaked output retirements. Live run over WS: §2 |
| E6 | solo matrix | **PASS** | `lux-mixer/tests/solo_matrix.rs` (4 tests, 46-case matrix: solo-in-place, `solo_safe`, buses, groups) |
| E7 | mixer-vs-reference property | **PASS** | `lux-mixer/tests/reference.rs`: 256 proptest cases against an independent reference mixer |
| E8 | GPU/CPU parity goldens for every blend mode | **PASS** | `lux-mixer/tests/gpu_parity.rs::golden_blends_match_on_the_gpu` checks all 17 `GOLDEN_CASES` (05 §5.5 values, plus SoftLight/HardLight/Exclusion/Mask/InverseMask/AlphaMask/HTP/LTP) on `MixerGpu` against `MixerRt`, plus a routed show (groups, pre/post sends, Max bus, scope, solo, flash, fade to black). The CPU goldens are in `lux-render::blend::tests::golden_values_all_modes` |
| E9 | zero-alloc on CPU; GPU "no per-frame allocation in our code" measurement | **PASS** | Release `zero_alloc` suites green (engine 6, render, mixer, pool workers). `lux-render/tests/gpu_alloc.rs`: 10,000 frames, 0 allocations in our code; wgpu's own allocations are counted separately inside `DriverScope` (about 117 per frame, constant, no growth) |
| E10 | no limiter stage in the master epilogue (09 Part D test) | **PASS** | `lux_mixer::MASTER_EPILOGUE = [GrandMaster, FadeToBlack, Flash, Sanitize]` drives the CPU executor (`exec.rs` iterates it). `program.rs::epilogue_has_no_limiter_stage`. `features.rs::no_limiter_full_rig_strobe_passes_unchanged`: 20 Hz full-rig strobe at 40 fps for 400 frames, every frame exactly full on / full off. The GPU epilogue kernel (`mixer/src/gpu.rs`) has the same stages and no limiter |

## 4. M1d-mapped plan rows

| Row | Item | Status | Evidence / gap |
|---|---|---|---|
| S9 / 02-9 | wgpu backend | **PASS** | `lux_render::gpu` (device, pipeline cache, arena, encoder, executor, readback ring, device-loss), `lux_engine::gpu_show`, `--gpu off\|auto\|require`, CPU fallback per instance (`I01-GPU-FALLBACK`) and per show; device loss holds the last frame and recompiles for the CPU (`gpu_e2e::device_loss_…`) |
| 02-7 | Constant folding | **PARTIAL** | Bypass folding and dead-node removal run in the compile. Selections are evaluated at compile rate. `fold::fold_constants` (report + LUT count) exists but is not called by the compiler. No LUT-producing nodes are in the catalogue yet |
| 02-8 | Remaining port types in use | **PARTIAL** | `PortType` has Int, Bool, Vec2–4, Texture, Trigger, etc. and inference handles them. No catalogue node uses Texture or Vec* yet (catalogue gap, 02-23) |
| 02-10 | WGSL codegen | **PASS** | `lux_graph::wgsl` (prelude, ABI, emitter); naga-validated for every catalogue kernel; runs on the GPU in E1 |
| 02-11 | Fusion (GPU and CPU) | **PASS** | `FusionMode::On` by default. CPU: `fusion_equiv`. GPU: the catalogue test |
| 02-12 | Full type inference (Lifted/Spatial) | **PARTIAL** | `infer::infer_types` fills `program.types` (served by `graph.types`). Codegen still uses the M0 analysis inference (graph-owner gap) |
| 02-13 | All auto-converters except Splat | **PARTIAL** | `convert::plan_conversion` plans converter chains and inference reports them. The compiler does not insert converter steps, and there are no `lux.conv.*` nodes |
| 02-14 | `Texture` + `conv.project` + `conv.field_to_tex` | **FAIL** | `lux_render::texture` (mip/trilinear, `downsample_into`) exists, but no Texture nodes or converters, and the compiler emits no TexelKernel/InputFrame steps. `SampleTex` returns 0 on the CPU VM |
| 02-15 | Subgraphs (Inline + Linked), exposed params | **PARTIAL** | `expand_subgraphs` (depth limit, E0205/E0206, `child__param` exposure) is wired in the engine compile; `lux-render/tests/subgraph.rs`. The document model has no subgraph/exposed-param fields (lux-model says "no subgraphs, presets, exposed" in M0) and no Inline/Linked distinction |
| 02-16 | Feedback pairs | **PASS** (CPU) / PARTIAL (GPU) | `feedback::split_feedback`, `lux-render/tests/feedback.rs`. On the GPU backend, feedback instances use the reported CPU fallback |
| 02-17 | Compile caches | **PASS** | Pipeline cache (`gpu_backend::pipeline_cache_hits_misses_and_trims`); per-graph compile reuse keyed by structure hash (`lux-engine/tests/graph_reuse.rs`) |
| 02-18 | `migrate_into`, fresh-state panic recovery | **FAIL** (migrate) / PASS (panic isolation) | No `migrate_into` (`show.rs`: "always empty"). Node panics are isolated with `catch_unwind` → black + fault report (`lux-render/tests/fault.rs`) |
| 02-19 | Diagnostics with quick-fixes | **PARTIAL** | `quickfix::quick_fixes` for E0101/E0104/E0401/E0301/E0201 with unit tests. Not exposed through the API |
| 02-20 | Node descriptors exported to TS | **PARTIAL** | `registry::export_descriptors` (JSON). No TypeScript generation under `apps/studio/src/gen` |
| 02-21 | WGSL shader nodes, directive reflection, hot reload | **PARTIAL** | `shader_node` parses directives, validates with naga, checks the signature, injects the loop guard (unit tests). Shader nodes are not registered as graph node types, and there is no hot reload |
| 02-22 | NodePresets and graph Presets | **PARTIAL** | `preset::classify` exists. No preset fields in the document and no commands |
| 02-23 | M1 catalogue (§15) | **FAIL** | 18 node types in total (the M0 set plus structure nodes). None of the M1 additions (`gen.plasma`, `fx.hue_shift`, `fx.fade`, `comp.over`, `ctl.math`, `ctl.map_range`, `debug.index_view`, converters, field/topo/fx families) |
| 02-24 | Exit tests | **PASS** | E1–E5 above |
| 01-10 | `node_tap` streams (deferred from M1a "GPU taps follow in M1d") | **FAIL** | The compiler side exists (`ShowCompiler::set_taps`, taps in the cache key, `compile_with_taps`, `GraphRuntime::tap_frame`, `preview_bus::fill_node_tap`, `PreviewTap::Node`). Not wired: `service/control.rs::stream_open` rejects `NodeTap`; no slot allocation; `CompileJob` carries no taps; Render never calls `fill_node_tap`; the Preview thread has no node_tap (kind 3, `w,h,codec`) encoder; no `GraphOwner::Preview` instances. Verified live (§2) |
| 01-16 | `graph.types` over the M1 type system | **PASS** | Served from the compiled show's inferred types; verified live over WS on both backends |
| 05-4 | All blend modes (§5.3, Mask/HTP/LTP) | **PASS** | 17 modes at stable indices, aliases Lighten/Darken/Over; CPU and GPU goldens (E8). Hue/Sat/Color/Luminosity are M3 per §5.3 |
| 05-5 | Groups | **PASS** | `features.rs` group tests; commands `GroupTracks`/`Ungroup` with undo |
| 05-6 | Inserts with bypass and dry/wet | **PARTIAL** | Mixer runtime and tests (`features.rs` inserts dry/wet, bypass, bus and master inserts). Not reachable in the running engine: the engine compiles with `compile_mixer` (no insert instances), and a show with inserts stays on the CPU. `MixerGpu` passes inserts through (V17) |
| 05-7 | Buses + sends (pre/post) | **PASS** | `features.rs`, `gpu_parity.rs` routed show; `AddBus`/`RemoveBus`/`SetSend` commands with undo; invariants (buses only send forward) |
| 05-8 | Solo-in-place, `solo_safe` | **PASS** | E6 |
| 05-9 | Track scope (selection, feather, canvas) | **PARTIAL** | Runtime and tests (`features.rs` scope pre/post, feather; GPU routed show). The engine compile passes no `StageScopes` resolver, so scopes have no effect in the running engine. Canvas is M1e |
| 05-10 | GPU mixer kernels | **PASS** | `MixerGpu` (composite, mask, epilogue; bind groups prebuilt); E8; runs in the engine (`gpu_show`) |
| 05-11 | Meters + `MeterBlock` in Readback | **PARTIAL** | CPU meters for every strip and master pre/post (`features.rs`). Not copied into the Readback/API, and not computed on the GPU (V17) |
| 05-12 | Commands for groups/inserts/buses/sends/scope with undo | **PARTIAL** | 7 new `MixerCommand`s with exact inverses (lux-commands tests). Scope and clip slots are edited only through generic `Set`/`ListOp` |
| 05-13 | Tap tempo, BPM edit | **PASS** (after fix) | `lux_show::TapTempo` (median, outlier rejection, restart rules, proptest). **Fixed by the verifier:** `transport.set_bpm` / `transport.tap_tempo` reached Render but `TransportState::apply` returned `Unsupported`; now applied (§5). Taps are timestamped at the frame's presentation time (±½ frame of jitter) |
| 05-14 | Simple clip slots | **PARTIAL** | Launch/stop/quantize in the mixer runtime (`features.rs`). The engine compile gives each track only its single clip instance, so other slots have no graph instance |
| 05-15 | Exit tests: solo matrix, reference property, GPU/CPU goldens | **PASS** | E6–E8 |
| 09-1 | Part D: no limiter, 20 Hz strobe test | **PASS** | E10 |

## 5. Fixes made during verification

1. **Output package retirement leak under edit storms** (`lux-engine/src/output_thread.rs`). The
   Output thread handed retired packages back only every 64 loops. The scheduler has 4 retirement
   slots, and every epoch retires up to 2 packages, so at about 25 structural edits/s the slots
   overflowed and packages were leaked (`mem::forget`, 01 §7.6 overflow policy). Retirements are
   now handed back on every loop (wait-free, allocation-free). `OutputCountersSnapshot` gained
   `leaked_retirements` (additive), and the engine edit-storm test asserts it is 0. The live
   storm had 0 leaks afterwards.
2. **A device frame dropped at every package swap** (`lux-output/src/scheduler.rs`). At
   activation the old queue, holding each device's next frame job, was discarded. The carried
   grid index pointed *past* that frame, so every swap skipped one frame on every device. A
   pending ArtSync/sACN sync job was lost the same way. Carried devices now resume at the queued
   frame (`resume_frame_time`; it catches up only if more than one period late), and the
   pending sync state (`done`, `queued`) carries over and is requeued. New regression test
   `hot_swap.rs::swaps_never_skip_device_frames` (45 swaps in 4 s: 58 vs 80 device frames/s
   before the fix, equal after). Live storm: 2910/2910 packets on both backends (2561–2862
   before).
3. **`transport.set_bpm` / `transport.tap_tempo` were no-ops in the running engine**
   (`lux-show/src/transport.rs`). `apply` now handles `SetBpm` (non-finite values are rejected)
   and `TapTempo` (state in the new `TransportState::tap: TapTempo` field; `TapTempo` is now
   `Copy`). New test `set_bpm_and_tap_tempo_events_apply`; the `outcomes` test was updated.
4. **Tests strengthened** (`lux-engine/tests/gpu_e2e.rs`): the new catalogue GPU/CPU parity test
   (fused and unfused); the golden-project parity test now asserts that the GPU backend and GPU
   kernels are really used (it could otherwise have passed through an unreported CPU fallback).

## 6. RT-safety and GPU resource lifetime review

* **Render steady state.** `GpuShow::render` does no allocation in our code. Per-instance control
  evaluation writes into preallocated staging, the encoder is recorded and submitted once, and the
  readback ring never waits in live mode (`Latency::Pipelined`). The only waits
  (`PollType::wait_indefinitely` plus a bounded `yield_now` retry loop) are in
  `Latency::Synchronous`, which is used only by offline rendering and tests. All wgpu calls on
  Render are inside `DriverScope`, which suspends the `RtSection` counter and accounts driver
  time separately. `gpu_alloc` shows wgpu's own allocations are constant (about 117 per frame,
  no growth). They are wgpu internals and cannot be removed from our side.
* **Swaps.** `apply_swap` swaps the GPU half with `mem::swap` and copies the held master into the
  new epoch (`inherit_master`, no allocation). The old `GpuShow` (buffers, pipelines, bind
  groups) goes back to Control in the box and is dropped on the Graveyard, never on Render.
  Pipelines and buffers are built on the Compiler thread (`gpu_show::build`) inside error scopes.
  GPU state buffers are carried across recompiles through a keyed pool.
* **Device loss.** One-way. Render checks `is_lost()` first and holds the last good frame with no
  GPU calls. Control polls `BackendState::poll_lost` and recompiles for the CPU
  (`gpu_e2e::device_loss_holds_the_last_frame_and_recompiles_for_the_cpu`,
  `gpu_backend::device_loss_is_reported_and_never_blocks_render`).
* **Output thread.** It previously leaked under swap storms and dropped frames at swaps. Both are
  fixed (§5). Retired packages still never drop on Output.
* **Residual risks.**
  * On software adapters, a queue submit can wait while another thread compiles a shader. The
    `gpu_rt` storm measured driver stalls of up to about 200 ms on lavapipe; Render's own code
    stayed under about 4 ms. On a real GPU this needs hardware validation, which has not been
    done (only lavapipe here).
  * A cold-start stall of 84 ms was seen once at the first GPU frames.
  * The engine API (`engine.status`) does not report which backend is active; only `doctor` and
    the log do.

## 7. Open items (not fixed here)

In priority order for M1 closure:

1. `node_tap` end to end (01-10). The wiring plan:
   * Control allocates a `Node(i)` slot per stream.
   * `CompileJob` carries `(graph, node, port, slot)` into `ShowCompiler::set_taps`.
   * `CompiledShow` lists the tap bindings.
   * Render calls `fill_node_tap` after evaluation. A tapped GPU instance falls back to `Upload`,
     or reads back the tapped buffer.
   * The Preview thread encodes the kind-3 thumbnail (`w,h,codec=1 rgba8`) from the stage's
     normalized pixel positions.
   * `GraphOwner::Preview` instances are created for graphs that are not playing.
2. Engine mixer compile through `compile_mixer_with`: clip-slot instances, insert instances, a
   `StageScopes` resolver, and meters into the Readback/`meters` stream.
3. The M1 node catalogue, the converter nodes, and Texture nodes/steps (02-13, 02-14, 02-23).
4. `migrate_into`, presets and subgraph/exposed-param document fields with commands, TS
   descriptor generation, shader nodes as registered types with hot reload.
