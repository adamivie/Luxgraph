# M1d verification (render + mixer runtime)

Three independent audits, and the GPU real-time evidence of §C. **§C (2026-12-09)** records
what the GPU benchmarks measured on the CI runners (branch `claude/gpu-60fps-evidence`).
**§B (2026-12-08, later)** audits M1c-B1 (row 02-21, WGSL shader
nodes and the GPU texture path) on branch `claude/m1c-shaders`. **§A (2026-12-08)** re-audits the M1d completion on branch
`claude/m1d-complete` (after M1d PR #7), row by row. **§1–§7** are the original 2026-12-07 audit
of branch `claude/m1d-render`, kept as history (its rows were later annotated by the completion
agents; §A supersedes them). Neither verifier wrote the code it audits. Every claim comes from a
command that was run or from code that was read; where only one of those applies, the row says
so.

Status key: **PASS** = done and tested; **PARTIAL** = the core is in place and tested, but part of
the item is missing or not reachable from the running engine; **FAIL** = missing.

## C. GPU real-time evidence on the CI runners (2026-12-09)

Branch `claude/gpu-60fps-evidence` (PR #20), commit `988309a`, workflow
`.github/workflows/gpu-perf.yml` run 48251292563, artifacts `engine-bench-macos-15`,
`engine-bench-windows-latest` and `studio-gpu-perf-macos-15`. Method, budgets and report
fields: docs/dev/PERF.md. Release build, 20 s measured per scenario after 3 s of warm-up,
node timing on. The 3D-preview half of this evidence is in M1c-C1-VERIFICATION §7.

### C.1 Adapters

| Runner | Adapter | Class | Measured |
|---|---|---|---|
| `macos-15` (arm64, 3 CPUs) | **Apple Paravirtual device**: Metal, `IntegratedGpu`, vendor/device `0x0000`, no driver string, **no timestamp queries** | `Virtual` | yes (budgets of the virtual column) |
| `windows-latest` (4 CPUs, Hyper-V video) | **Microsoft Basic Render Driver** (WARP): DX12, type `Cpu` | `Software` | probe only (2 s first-light, passes); the full bench is skipped by design |
| Linux | none | — | not used |

**No dedicated GPU hardware was available.** The hardware budget column has never run.

### C.2 Engine bench, macOS (Apple Paravirtual device)

| Scenario | Pixels | Deadlines | Missed | Held | GPU behind | Fresh fps | Tick p50 / p95 / p99 / max (ms) | Result |
|---|---:|---:|---:|---:|---:|---:|---|---|
| first-light | 812 | 1198 | 1 | 9 (0.8 %) | 3 | 59.5 | 0.59 / 1.05 / 1.51 / **17.97** | FAIL (tick max only) |
| neon-garden | 812 | 1203 | 4 | **222 (18.5 %)** | 85 | 48.9 | 1.71 / 5.16 / **10.48** / **22.65** | FAIL |
| rig 100 k | 100 000 | 1199 | 17 | **79 (6.6 %)** | 32 | 56.0 | 6.41 / 11.92 / **16.53** / **34.57** | FAIL |
| rig 250 k | 250 000 | 1198 | **1049** | 42 | 11 | 49.4 | **18.30** / 27.58 / 31.79 / 40.40 | FAIL |
| rig 1 M | 1 000 000 | 1196 | **1196** | 0 | 0 | 16.7 | **57.08** / 78.18 / 87.96 / 117.87 | FAIL |

Budgets (virtual): missed ≤ 2 %, held ≤ 2 %, tick p99 ≤ 8.33 ms, tick max ≤ 16.67 ms. GPU
frame time: n/a (the adapter has no timestamp queries).

Where the tick goes (p50 / p99 ms) and when the GPU finished each frame:

| Scenario | Dispatches / passes | Done after 1 / 2 / 3 / ≥ 4 ticks | controls | record | submit | colour |
|---|---|---|---|---|---|---|
| first-light | 14 / 6 | 1170 / 15 / 3 / 5 | 0.02 / 0.06 | 0.04 / 0.12 | 0.38 / 1.10 | 0.04 / 0.10 |
| neon-garden | 61 / 16 | 558 / 203 / 63 / 160 | 0.07 / 0.63 | 0.28 / 3.35 | 1.02 / 6.89 | 0.02 / 0.15 |
| rig 100 k | 61 / 16 | 835 / 198 / 29 / 46 | 0.87 / 2.96 | 1.35 / 6.83 | 0.71 / 3.58 | 2.46 / 5.75 |
| rig 250 k | 61 / 16 | 112 / 796 / 29 / 21 | 3.00 / 8.33 | 4.28 / 12.54 | 1.11 / 3.92 | 7.17 / 13.28 |
| rig 1 M | 61 / 16 | 129 / 203 / 0 / 0 | 16.82 / 34.09 | 10.75 / 27.33 | 1.39 / 3.56 | 21.35 / 34.00 |

What the numbers say:

1. **first-light runs at 60 Hz on a real Metal GPU.** 59.5 fresh frames/s, 1 missed deadline
   in 1198, 0.8 % held, tick p99 1.51 ms. It fails one check: one tick of 17.97 ms. Earlier
   runs of this branch passed outright (held 0 at `dc7f9b1`), and this run's 2 s probe passed.
2. **neon-garden and rig 100 k hold frames because the GPU finishes late.** The readback
   latency stayed at 2 frames for every tick (`gpu_latency_2` = 1203 of 1203), so it did not
   relax too early. Yet 160 of neon-garden's downloads completed only 4 or more ticks after
   their submit, and 63 after 3. A frame that is not done after 2 ticks cannot be presented,
   whatever the engine does. GPU-behind ticks (85) submit nothing and are held by
   construction. The submit itself took up to 6.9 ms at p99: the driver blocks while its
   queue is full. On this adapter the cause cannot be split further: without timestamp
   queries the GPU time per frame is not observable.
3. **rig 250 k and rig 1 M are CPU-bound on the Render thread**, not GPU-bound: the median
   tick (18.3 and 57.1 ms) is longer than the 16.7 ms period, and it is spent in CPU
   sections. `controls` includes neon-garden's `gen.fire`, which has no GPU lowering on this
   branch and runs on the CPU (`I01-GPU-FALLBACK`). With `record` (host-side encoding) and
   the CPU colour pass plus output encode (21.4 ms p50 at 1 M), that is where the tick goes. PR #22 (fire kernel on the GPU) and
   PR #21 (GPU colour path) move this work. They are not merged into this branch, so the
   rigs have not been re-measured with them.

### C.3 What is proven and what is not

Proven on the macOS runner's virtualised Metal GPU:

* The live engine (real Render thread, pacer, pipelined readback with backpressure) renders
  a small project entirely on the GPU at 60 Hz with fresh frames (C.2 item 1).
* The Studio 3D preview meets every per-frame app budget with a 1 M-pixel engine stream
  (M1c-C1-VERIFICATION §7).

Not proven:

* **Anything on dedicated GPU hardware.** No runner has one and the reference laptop was not
  available. The hardware budgets (0 missed, 0 held) have never run.
* **Show scale at 60 Hz.** It fails on this runner: the 100 k rig holds 6.6 % of frames and
  the 250 k and 1 M rigs are CPU-bound (C.2 items 2 and 3).
* **GPU frame time on Metal.** The paravirtual device exposes no timestamp queries.
* **Windows on a GPU.** The runner offers WARP only.

## B. Audit of M1c-B1: WGSL shader nodes and the GPU texture path (2026-12-08)

Adversarial re-audit of row 02-21 on branch `claude/m1c-shaders`, against spec 02 §10.1–§10.5
line by line, plus the GPU texture path. Linux, lavapipe (Mesa 25.2.8 llvmpipe, Vulkan),
toolchain 1.97 plus latest stable clippy, `CARGO_TARGET_DIR=/home/user/luxgraph/target`. The
auditor did not write the M1c-B1 code. **Row 02-21 moves from PASS to PARTIAL** (B.2, item
§10.4; §A.4 and its tally are updated). **Update 2026-12-08 (later):** both §B.6 gaps (items 1
and 2) were closed on the same branch and row 02-21 is back to **PASS**; see §B.7 for the
evidence.

### B.1 Gates

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` (1.97) | clean |
| `cargo +stable clippy --workspace --all-targets -- -D warnings` | clean |
| `LUX_REQUIRE_GPU=1 cargo test --workspace --all-targets --locked --no-fail-fast` | 86 binaries, **1092 passed**, 0 failed, 1 ignored (the `process` helper, by design); before this audit 85 binaries, 1081 passed |
| `cargo test --workspace --doc --locked` | 4 passed, 0 failed, 1 ignored |
| `cargo test --release -p lux-engine --test zero_alloc --locked` | 11 passed |
| `apps/studio`: `pnpm lint && pnpm typecheck && pnpm test` | clean, clean, 49 files / 1059 tests passed |

### B.2 Spec 02 §10 item by item

| § | Item | Status | Evidence |
|---|---|---|---|
| 10.1 | Flavours Field / Pixel / Image | **PASS** | Field and Pixel lower into fused kernels, Image is an `ImagePass` step: `gpu_shaders.rs` (twins, fused == unfused bit for bit, two instances in one kernel), `gpu_shader_textures.rs`, `showcase.rs::shader_tracks`; live (B.4) both neon-garden shaders lit on the GPU. Compute is `E0706` (not M1: the 02 M1 roadmap row names Field/Pixel/Image only) |
| 10.2 | `LuxCtx` fields and helpers | **PASS** | New `gpu_shaders.rs::every_ctx_field_matches_its_twin`: one shader reads every `LuxCtx` field (selector 0–4), fused and unfused under `f16_bound`, against a Rust twin; the ctx mask is complete; `normal` is 0 with `I0705`; `time` advances by `dt`. Neighbour loads at strand ends read 0 (`empty_single_pixel_and_large_stages`, single-pixel strand) |
| 10.3 | `//! lux.*` grammar, reflection steps 1–7, spans | **PASS** (2 defects fixed) | 30 malformed directives all `E0701` at the directive's line (`lux-graph shader::tests::malformed_directives_are_errors_with_spans`); missing/extra/mistyped `Params` members point at their lines (`params_mismatches_point_at_lines`, fix B.3-2); duplicate enum options rejected (`duplicate_enum_options_are_rejected`, fix B.3-1); open constructs at the end of a source are reported in the user's text (`open_constructs_at_the_end_are_reported_in_the_user_source`, fix B.3-3); 50 000 mutated sources in release never panic (`mutated_sources_never_panic`, 600 rounds by default, `LUX_SHADER_FUZZ_ROUNDS`) |
| 10.4 | Hot reload: last good version on errors, spans, directive-only edits keep the pipeline | **PASS** (gap closed 2026-12-08, §B.7) | Done: a naga-level error keeps the last good source and is now *reported* while the bad file stays on disk (fix B.3-4; `shader_gpu_live.rs`: exactly one `E0701` at the node, span 1:45, cleared on revert; live B.4); a 40-save mixed valid/invalid edit storm settles on the last save (`shader_gpu_live.rs`, live 30-save storm); a same-size save within one second is seen (fix B.3-5, `shader_watch::tests::a_changed_file_is_read_again`); directive-only edits hit the pipeline cache (`directive_only_edit_hits_the_pipeline_cache`, `directive_only_edit_keeps_emitted_text`). **Gap closed (§B.7):** a source that naga accepts but the GPU build rejects (`E0707`, Image output wider than `max_texture_dimension_2d`) now keeps the previous program running in that instance with the rejection reported at the node (`gpu_shaders.rs::rejected_gpu_build_keeps_the_last_good_version_running`, served `shader_gpu_live.rs::gpu_rejected_hot_reload_keeps_the_last_good_program_live`); without a last good version (project reopened with the rejected source) the node is black with the error (`rejected_gpu_build_is_an_error_at_the_shader_node`) |
| 10.5 | Loop guards, suspects on device loss | **PASS** | IR guards with per-node `loop_limit`/`loop_budget` (`loop_guards_terminate`); suspects `W0704` + `shader.enable` (`gpu_shaders.rs` guard tests). Device *re-creation* after a loss is engine-level (01 §8.4, E9), not part of this row; since 2026-12-08 the engine re-creates the device and returns to the GPU, with suspects left out of that build (§B.7, `gpu_recovery.rs`) |
| — | CPU backend: `E0501` at the node, `W0503` per instance, black | **PASS** | `validate` on neon-garden: 2 × `E0501`, 2 × `W0503`; live `--gpu off` (B.4): `graph.diagnostics` E0501 at both nodes, W0503 in the log, taps and receiver black for the shader tracks |
| — | GPU texture path (sampling, LOD, out-of-range UV) | **PASS** (1 defect fixed) | New `gpu_shader_textures.rs::field_shader_samples_at_varying_lod_and_out_of_range_uv` (uv·3−1, lod = 7·x, both texel targets, fused and unfused, `tex_tolerance` from the WGSL table) failed on lavapipe before fix B.3-6; `texel_evaluation_of_a_pixel_table_shader_is_a_node_error` (`E0202` at the node) |
| — | Degenerate and large stages | **PASS** | `empty_single_pixel_and_large_stages`: an empty stage builds for the CPU with one `W01-GPU-BUILD` "no pixels" note (by design, `gpu_show.rs`); a single-pixel strand; a 614 400-pixel matrix equal to its twin |

### B.3 Defects found and fixed (each with a regression test that failed before the fix)

1. **Duplicate enum options accepted** (`shader/directives.rs`): `enum(a, b, A)` made an
   unreachable option (the decoder matches names case-insensitively). Now `E0701` at the
   repeat. Test: `duplicate_enum_options_are_rejected`.
2. **Unsupported `Params` member types had no span** (`shader/reflect.rs`): now located at
   the member. Test: `params_mismatches_point_at_lines`.
3. **Open constructs at the end of a source were reported "in the generated call wrapper" at
   1:1** (`shader/reflect.rs`, `source_map.rs`): `fn f(`, an open block or block comment
   swallowed the generated suffix. Found by the live edit storm. On a parse error located in
   the wrapper, `prefix ++ user` is parsed alone (it never refers to the suffix) and its error
   is reported. Test: `open_constructs_at_the_end_are_reported_in_the_user_source` (9 cases).
4. **A rejected shader file edit was invisible after the fact** (`service/control.rs`,
   `graph_fixes.rs`): the log had a warning, but `graph.diagnostics` showed nothing while the
   node silently ran the old version. `ControlService::shader_rejects` keeps the rejected
   edit's diagnostics (prefixed "shader file edit rejected, last good version running") while
   the node still runs the last good source; cleared on revert, on success and on project
   replace. Tests: `shader_gpu_live.rs`, `showcase.rs::shader_tracks`.
5. **The file watcher missed same-size saves within the timestamp resolution**
   (`shader_watch.rs`): changes were detected by (mtime, len). The watcher now compares
   content; an unreadable file keeps its last content. Test:
   `a_changed_file_is_read_again` (same-length edit with mtime forced back).
6. **`lx_tex_level` returned 0 at lane-varying LOD on lavapipe** (`shader/prelude.wgsl`):
   `textureDimensions(t, k)` with a non-uniform `k` is wrong there. The level size now comes
   from level 0 (`max(d0 >> k, 1)`, integer shifts, no quotient). Test:
   `field_shader_samples_at_varying_lod_and_out_of_range_uv` (pixel 43: gpu 0, cpu 0.0157
   before).
7. **Prepared shader types were cached forever** (`shader/mod.rs`, `service/control.rs`):
   about 40 KB per distinct source, so an editor reflecting per keystroke or a long edit
   session grew memory without bound. New `cached_len` / `shader_type_refs` /
   `retain_types`, and `ControlService::trim_shader_cache` after every applied batch and every
   `shader.reflect` keeps at most 64 types beyond the document's (templates whose hash no kept
   type uses are dropped too); trimmed types are prepared again from source. Tests:
   `trimmed_types_are_prepared_again`, `shader_cache_bound.rs` (300 reflects, 200 edits, 150
   undos; peak 300 without the reflect-path trim).

### B.4 The release engine live (`lux-engine studio`, copy of `examples/neon-garden`)

Release binaries, isolated `XDG_*`/`HOME`, `--arm --play`, a Node 22 WebSocket client
(`session.hello`, `sys.status`, `graph.types`, `graph.node_types`, `graph.diagnostics`,
`doc.get`, `stream.open node_tap` 32×16 Rgba8 thumbnails), output received by `tools/lux-recv`
(sACN + Art-Net + DDP, PNG per frame).

* **`--gpu require`** (llvmpipe): backend `gpu`; no diagnostics on either shader graph; the
  Pulse (Pixel) tap lit (102/512 texels) and animating; the Kaleido (Image) shader checked
  through the `conv.project` tap that samples its texture (104 lit), and a hot reload of
  `kaleido.wgsl` to solid red turned that tap entirely red, the restore brought it back.
  Hot reload of `pulse.wgsl`: valid edit applied; invalid edit rejected with exactly one
  `E0701` at the node (span 7:15) while the previous source kept running; restore cleared it;
  30-save storm (every third save broken) settled on the final save, tap lit. 218 binary
  WebSocket frames, 0 malformed. Shutdown: `frames=3201 late=1 node_faults=0 packets=19524
  errors=0 rt_violations=0`; lux-recv `frames 3253 packets 19524 ignored 0 malformed 0`; PNGs
  lit (1162 of 16 384 texels). The one late frame is the first frame (pipeline compile on
  llvmpipe, 1.3 s render stall at start).
* **Shader-only output at the receiver**: tracks TR0001–TR0003 at opacity 0. GPU: every PNG
  lit (1110 texels, max 255), `rt_violations=0`, 2814 packets, 0 malformed. Same project
  `--gpu off`: every PNG black (0 lit). The light at the receiver is the shaders'.
* **`--gpu off`**: backend `cpu` ("GPU disabled by configuration"); `graph.diagnostics`
  `E0501` at both shader nodes, `W0503` per instance in the log; both taps 0 lit; hot reload
  and the rejected-edit report work as on the GPU; `rt_violations=0`, 0 malformed packets.

### B.5 RT-safety and precision review

* Render thread: none of the B.3 fixes touch it. Watcher, reject tracking and cache trimming
  are Control/compiler-side (the watcher waits on a channel timeout, no `sleep`). Read again:
  `gpu_shader.rs`, the `ShaderImage` arm of `runtime.rs`, the shader guard (bounded, no
  allocation on Render). Measured: `zero_alloc` (release) and the live runs report 0 RT
  violations.
* Precision: the prelude change uses integer shifts. User shaders are outside the contract
  by nature; the twins' tolerances come from the WGSL accuracy table (`f16_bound`,
  `tex_tolerance`), none fitted. The kaleido fold is a triangle wave (continuous).

### B.6 Remaining issues (not fixed by the audit; items 1 and 2 closed later, §B.7)

1. ~~**§10.4 GPU-build rejection**~~ Closed 2026-12-08 (§B.7 item 1): the compiler falls back
   to the node's last good version per instance while the document holds the new one.
2. ~~**No device re-creation after a GPU loss**~~ Closed 2026-12-08 (§B.7 item 2): automatic
   re-creation with backoff and a flap guard, operator retry `engine.gpu_retry`.
3. **`node_tap` cannot preview texture ports** (`node_tap.rs` docs, `W01-NODE-TAP`): an Image
   shader's own output is checked through a downstream projection. Affects `conv.field_to_tex`
   too. 01-10 scope.
4. Above about 4.19 M pixels the 1-D dispatch (65 535 × 64) and the storage-binding limit
   (about 8.4 M pixels) cap a single GPU stage. Engine-wide, not shader-specific.
5. The suspect timeout is time-based (trusted after a period without loss), not per frame
   count.

### B.7 Gaps closed (2026-12-08, later): row 02-21 back to PASS

Follow-up on branch `claude/m1c-shaders` (not by the §B auditor) for §B.6 items 1 and 2. Same
machine and lavapipe.

1. **02 §10.4, a GPU-rejected build keeps the previous program.**
   * Image pipelines are now created when the show is built (`ImagePass::prepare`), not lazily
     on first use. Every driver rejection is therefore seen by the compiler as a per-instance
     error.
   * When an instance's GPU build is rejected, `ShowCompiler::shader_fallback`
     (`compile.rs`, `compiler/shader_fallback.rs`) substitutes the smallest set of shader
     nodes with their last good version. A last good version is the type, params and incident
     edges recorded when that version last built on the GPU. The compiler probes the result on
     the device (`gpu_show::probe`, memoised per graph cache key) and installs it.
   * The node gets `E0707` / `E0701` "GPU pipeline rejected shader: …; the last good version
     keeps running until the new one builds". The installed show carries this diagnostic, and
     `graph.diagnostics` lists it too (`ControlHost::show_node_diagnostics`).
   * The document holds the new source, so undo, redo and save are ordinary document
     operations.
   * Last good versions live in memory, per process. A reopened project with a rejected source
     has none, so the node is black with "… the node renders black until the source is fixed"
     (documented in RUNNING §13 and M1c-B1 §14 item 3).
   * Tests:
     * `gpu_shaders.rs::rejected_gpu_build_keeps_the_last_good_version_running` (compiler +
       Offline render on lavapipe) covers good, rejected, undo, redo, a valid edit, a rejected
       `width` param and a fresh compiler (black + error, `Upload` instance). At each step it
       checks the rendered colour and the node diagnostics. It failed with the fallback
       disabled.
     * The served `shader_gpu_live.rs::gpu_rejected_hot_reload_keeps_the_last_good_program_live`
       checks a hot reload of an Image shader to `size(max+1, 1)`. It expects one `E0707` at
       the node in `graph.diagnostics`, the document holding the new type, the backend still
       `gpu`, and every master frame after the report still lit. Reverting clears the error
       and a valid edit replaces the program. RT violations: 0.
2. **01 §8.4 / E9, device re-creation after a loss.**
   * `gpu_recovery.rs` runs a `lux-gpu-recover` worker, never on an RT thread. It waits on a
     Condvar with a timeout, not `sleep`, and creates a device after 1 s, 5 s and 30 s.
   * The first device that initialises becomes the backend and the show is rebuilt for it. An
     engine that owns its compiler does this directly. The served engine hands the device to
     the Compiler thread with the next job (`CompileJob::gpu`).
   * A flap guard applies: two losses within 60 s of a re-creation, in a row, stop the
     automatic attempts.
   * `engine.gpu_retry` is the operator retry: one immediate attempt, also after the attempts
     are exhausted or stopped by flapping. It is new in `lux-api`, and `proto.ts` was
     regenerated.
   * Suspect handling is unchanged: shaders armed on the lost device stay out of the new
     device's build (`W0704`) until `shader.enable`.
   * Tests in `gpu_recovery.rs`, on lavapipe with `LUX_REQUIRE_GPU=1`. Device creation goes
     through an injected, test-gated factory, so every intermediate state is observed:
     * `engine_recreates_the_device_and_returns_to_the_gpu` (engine-owned compiler) checks:
       * a simulated loss (device destroyed) gives a CPU epoch with the reason "re-creating
         the GPU device";
       * the GPU epoch then runs on a new device;
       * after a failed attempt the state is `Exhausted` and the reason names
         `engine.gpu_retry`;
       * `retry_gpu` brings the engine back to the GPU;
       * `rt_violations = 0`.
     * `served_engine_returns_to_the_gpu_after_a_device_loss` (WebSocket API) checks:
       * `sys.status` goes `gpu` → `cpu` → `gpu`;
       * the master goes red → black (the GPU-only shader on the CPU) → red, on a new device;
       * a failed attempt keeps `cpu` with the reason, and `engine.gpu_retry` returns to the
         GPU (`started: false` once on the GPU);
       * a shader hot-reloaded just before a loss is black with `W0704` at its node after the
         re-creation and lit again after `shader.enable`;
       * `rt_violations = 0`.
     * Six `gpu_recovery` unit tests cover the retries, exhaustion, the flap guard, the
       operator retry and prompt shutdown of a waiting worker.
3. **Gates** on the follow-up commit:

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` (1.97) | clean |
| `cargo +stable clippy --workspace --all-targets -- -D warnings` | clean |
| `LUX_REQUIRE_GPU=1 cargo test --workspace --all-targets --locked` | 89 binaries, **1135 passed**, 0 failed, 1 ignored (the `process` helper), no GPU test skipped (before: 86 binaries, 1092 passed) |
| `cargo test --release -p lux-engine --test zero_alloc --locked` | 11 passed |
| `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`; `apps/studio`: `pnpm typecheck && pnpm test` | regenerated (`proto.ts` +`GpuRetryResult`), 3 passed; clean; 64 files / 1257 tests passed |

Not done: no live run of the release engine binary for these two items. The evidence is the
served in-process tests above, which use the real `Backend`, Compiler thread and WebSocket API.

## A. Re-audit of the M1d completion (2026-12-08)

Linux, lavapipe (Mesa 25.2.8 llvmpipe, Vulkan) as the GPU adapter, toolchain 1.97 (CI pin) plus
latest stable clippy. All cargo commands ran with `CARGO_TARGET_DIR=/home/user/luxgraph/target`.

### A.1 Gates

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean (before and after the fixes in A.5) |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` (1.97) | clean |
| `cargo +stable clippy -p lux-graph -p lux-render -p lux-engine -p lux-api --all-targets -- -D warnings` | clean (crates touched by this audit) |
| `LUX_REQUIRE_GPU=1 cargo test --workspace --all-targets --locked --no-fail-fast` | 855 passed, 0 failed, 1 ignored (before the fixes) |
| `LUX_REQUIRE_GPU=1 cargo test -p lux-graph -p lux-render -p lux-engine -p lux-api --locked` (after the fixes) | 398 passed, 0 failed (incl. `gpu_division_conformance` with the new quantize cases, `showcase` with the allocation guard, `catalogue` 12) |
| `LUX_REQUIRE_GPU=1 cargo test --release -p lux-engine --test zero_alloc --test showcase` (after the fixes) | 8/8 and 3/3 pass |
| `todo!` / `unimplemented!` / `FIXME` / `XXX` in `crates/`, `apps/studio/src` | none |
| `.unwrap()` / `.expect(` / `panic!` / `unreachable!` outside test code | none (scripted scan skipping `#[cfg(test)]` modules and `tests/`; the only `panic!` hits are in the GPU test-support module `lux_render::gpu::testenv`) |
| `std::thread::sleep` in RT crates | none on Render/Output: the six hits are in `lux-engine` non-RT threads (supervisor, workers' idle loop, signals, engine shutdown waits), as in the 12-07 audit |
| Studio `pnpm typecheck` (after regenerating `proto.ts`) | clean |
| `lux-api` generated-bindings staleness test | passes after `LUX_UPDATE_GEN=1` (doc-comment change, A.5 item 2) |

### A.2 The real engine on `examples/neon-garden`

Release `lux-engine studio --project <copy> --arm --play`, once with `--gpu require` and once
with `--gpu off`, driven over `ws://…/ws` (`luxgraph.v1`, owner token from the runtime file) by
a standalone Node 22 WebSocket client (not the repo's test client), with `tools/lux-recv
--layout` (layout from `validate --export-layout`) receiving the Art-Net/sACN/DDP output.

| Check | `--gpu require` | `--gpu off` |
|---|---|---|
| `sys.status.backend` | `{kind: gpu, adapter: llvmpipe …}`; log: plasma/strobe/inserts on GPU, `I01-GPU-FALLBACK` for the projector (texture) and fire (CPU node) graphs | `{kind: cpu, reason: "GPU disabled by configuration"}` |
| `graph.types` GR0001–GR0004 | epoch 1; 18 / 20 / 2 / 5 ports; resolved `Field(Color)`, `Field(Vec3)`, `Field(Scalar)`, `Texture`, `Trigger`, `PixelSignal(Color)`, `Frame`, `Scalar` | identical |
| `graph.diagnostics` on all 8 graphs (incl. the Library subgraph and the shader graph) | no diagnostics | identical |
| `meters` topic | every track and the bus lit (e.g. TR0001 peak 0.684, TR0003 0.986, BS0001 0.284), `master_post` lit. **Found:** a bogus `/master` strip that always read 0 (fixed, A.5 item 2) | same values to ~1e-5 |
| `node_tap` on the plasma node, 64×32 thumb | reply `{stream_id}`, then kind-3 frames: codec 1 (RGBA8), 8192 bytes, 352 texels with alpha and colour (= the stage's occupied texels), ~30 Hz; unknown node → `-32004 … not found`; after `stream.close` no further frames (242 → 242) | identical (40 frames in the first 1.5 s) |
| Clip launch (`live.set /tracks/TR0002/session/slot` = 2, then 0) | projector peaks ~0.64 → strobe bars alternating 0.699 / 0 at ~4.3 Hz (3 on / 4 off meter samples at ~30 Hz) → 0 after stop | identical pattern |
| Preset `Hot` recall + undo | `speed` 0.06 → 0.4, `color_2` → `[1, 0.15, 0, 0]`; `undo` restores both exactly | identical |
| `transport.set_bpm 128` | `/project/settings/bpm` = 128 | identical |
| Shader hot reload (edit `shaders/pulse.wgsl`) | node `source` follows within 250 ms polls, type ref becomes the new sha256; an invalid file is rejected (log `W… E0701 WGSL parse error at 2:11`), last good source kept | identical |
| Engine report at shutdown | 382 frames, 0 late, 0 node faults, 2304 packets, 0 errors, **0 RT violations** (the release binary installs `RtGuardAlloc`) | 376 frames, 0 late, 0 faults, 2268 packets, 0 errors, 0 RT violations |
| `lux-recv` | 383 frames, 2304 packets, 0 ignored, 0 malformed; PNGs show the plasma roofline and the ring matrix | 377 frames, 2268 packets, 0 malformed |

One 84 ms `render stalled` at the first GPU frames (lavapipe JIT on first dispatch; same as the
12-07 audit). None on the CPU backend.

> **Fixed 2026-12-09 (task #60).** Measured with a fresh shader cache (as in the Studio e2e
> fixture and CI): Render's second GPU submit of the boot epoch took 290–345 ms (First Light),
> blocked in `vkQueueSubmit` while lavapipe JIT-compiled the epoch's shaders; neon-garden kept a
> further 54–67 ms of texture-function JIT. Every pipeline is now executed once on the build side
> before the show reaches Render (02 §6.14 "Warm-up", `lux_render::gpu::warm`): all first
> submits are ≤ 2.5 ms on both projects and the boot log has no `render stalled` line.
> Regression test: `lux-engine/tests/gpu_first_frames.rs` (fresh device, Mesa shader cache
> disabled; fails with the warm-up disabled: first tick 275 ms vs the 75 ms stall threshold).

### A.3 Exit criteria (M1-plan §3.4)

| # | Criterion | Status | Evidence (2026-12-08) |
|---|---|---|---|
| E1 | GPU/CPU parity suite | **PASS** | `gpu_e2e::catalogue_nodes_render_identically_on_cpu_and_gpu_fused_and_unfused` enumerates every registered node whose first output is per-pixel, Texture or lifted (83 types per the catalogue agent; not recounted here), fused and unfused; texture nodes, `gen.fire` and `comp.blend` use the reported CPU fallback. `showcase_renders_identically_on_cpu_and_gpu`; `feedback_runs_on_the_gpu_identically_to_the_cpu`; mixer inserts/meters (`lux-mixer gpu_parity`) |
| E2 | fused == unfused | **PASS** | `lux-render/tests/fusion_equiv.rs` (proptest) + the catalogue test on the GPU |
| E3 | install swap tests | **PASS** | `gpu_rt::install_swap_is_bounded_and_allocation_free`, `compile_swap` (8, incl. `forced_fresh_state_is_rebuilt_and_the_rest_carried`), `hot_swap::swaps_never_skip_device_frames` |
| E4 | WGSL reflection tests | **PASS** | `gpu_backend` reflection tests; `lux-graph/tests/wgsl.rs` naga-validates every catalogue kernel; user-shader reflection/`E0701` in `lux-graph/tests/completion.rs` |
| E5 | edit-storm test on GPU | **PASS** | `gpu_rt::edit_storm_never_misses_a_frame`, `zero_alloc::edit_storm_structural_and_value_edits_are_allocation_free`, `zero_alloc::edit_storm_with_node_taps_open_is_allocation_free` |
| E6 | solo matrix | **PASS** | `lux-mixer/tests/solo_matrix.rs` |
| E7 | mixer-vs-reference property | **PASS** | `lux-mixer/tests/reference.rs` |
| E8 | GPU/CPU goldens, every blend mode | **PASS** | `lux-mixer gpu_parity::golden_blends_match_on_the_gpu` |
| E9 | zero-alloc | **PASS** | engine `zero_alloc` (8), render/mixer `zero_alloc`, `gpu_alloc`; the live neon-garden runs (A.2) report 0 RT violations with inserts, clip launches, texture and fire graphs, node taps and meters active; `showcase.rs` now measures this too (A.5 item 3) |
| E10 | no limiter stage | **PASS** | `MASTER_EPILOGUE`, `epilogue_has_no_limiter_stage`, `no_limiter_full_rig_strobe_passes_unchanged`; `fx.strobe` at 60 Hz alternates every frame (`catalogue.rs::strobe_runs_at_the_exact_rate_without_a_limiter`); the live 4 Hz strobe passes full on/full off |

### A.4 Every M1d-mapped row (M1-plan §2)

| Row | Item | Status | Evidence / gap |
|---|---|---|---|
| S9 / 02-9 | wgpu backend | **PASS** | `--gpu require/off` live (A.2), per-instance `I01-GPU-FALLBACK`, `EngineStatus.backend`, device-loss test |
| 02-7 | Constant folding | **PASS** | `fold_constants` in `prepare_graph`, `GraphProgram.fold` (`completion.rs::fold_runs_in_the_compile_and_is_reported`). No LUT-producing node exists yet, so the LUT count is always 0 |
| 02-8 | Remaining port types in use | **PASS** | `Int`, `Bool`, `Vec2–4`, `Texture`, `Trigger`, `Selection` in catalogue nodes; `Texture` and `Trigger` ports served live by `graph.types` (A.2) |
| 02-10 | WGSL codegen | **PASS** | naga-validated for every kernel; runs on lavapipe |
| 02-11 | Fusion (GPU and CPU) | **PASS** | E2; the fused `prop_index_fx` kernel stays within 16 storage buffers (line starts computed exactly from the index) |
| 02-12 | Full type inference (Lifted/Spatial) | **PASS** | one inference shared by `graph.types` and codegen (`program_types_are_the_one_inference`); lifted `ctl.*` nodes run per pixel and at control rate (`catalogue.rs`) |
| 02-13 | All auto-converters except Splat | **PASS** | 11 `AutoConverter`s (`ALL`), one `lux.conv.*` node each, inserted by `autoconv::insert_converters` from the inferred port types; `inserted_converters_fill_gray_and_selection`, implicit `field.tex_as_field` golden, live in the showcase projector graph |
| 02-14 | `Texture` + `conv.project` (mip LOD) + `conv.field_to_tex` | **PASS** (GPU via the reported CPU fallback) | `Value::Texture`, `Step::TexelKernel`, `Op::SampleTex` with mips; `texture_round_trip_through_texels`, `texel_kernels_reject_pixel_bound_fields`; live projector clip on both backends (on GPU: `I01-GPU-FALLBACK`, as designed for M1d) |
| 02-15 | Subgraphs (Inline + Linked), exposed params | **PASS** | doc fields + commands with exact inverses (`lux-commands` subgraph tests); exposed `size` reaches the expanded node through its curve (`showcase.rs`). Gap: an exposed-param edit is structural (recompiles); grouping does not carry state (fresh state) |
| 02-16 | Feedback pairs | **PASS** | CPU `feedback.rs`; GPU `feedback_runs_on_the_gpu_identically_to_the_cpu`. Gap: GPU feedback history restarts black after a recompile |
| 02-17 | Compile caches | **PASS** | pipeline cache test; per-graph reuse (`graph_reuse.rs`); shader types cached by source hash |
| 02-18 | `migrate_into`, fresh-state panic recovery | **PASS** | `StatePlan.migrate` applied by `StateStore::install` (lux-render migrate tests); NodeFault → forced-fresh recompile (`compile_swap`). Gap: pixel state uses an identity remap |
| 02-19 | Diagnostics with quick-fixes | **PASS** | `graph.diagnostics` live on all 8 graphs (A.2); quick-fixes as `cmd.apply` batches (`graph_fixes` tests). Gap: no quick-fixes inside subgraphs; since M1c-B1 `graph.diagnostics` adds the backend-dependent checks (`E0501`) and node types' static notes (shader `W0703`/`I0705`, `W0704`) for graphs nothing plays |
| 02-20 | Node descriptors exported to TS | **PASS** | `apps/studio/src/gen/nodes.ts`, staleness test in `lux-api/tests/generated.rs` |
| 02-21 | WGSL shader nodes, directive reflection, hot reload | **PASS** (PARTIAL in §B, back to PASS 2026-12-08, §B.7) | §B.2: everything below holds and 7 defects were fixed (§B.3); the §B gap (a naga-valid source whose GPU build is rejected replaced the previous program, 02 §10.4) is closed: the last good version keeps running with the error at the node (§B.7 item 1), and the GPU device is re-created after a loss (§B.7 item 2). Done in M1c-B1 (`docs/dev/M1c-B1-shaders.md`): the 02 §10.3 `//! lux.*` grammar (legacy `@param`/`@kind` is `E0701` with a migration hint), the `LuxCtx` prelude and helpers, reflection with UTF-16 source spans, Field (fused and unfused), Pixel (own-pixel loads fuse; neighbour loads make the shader opaque) and Image (texture pass) flavours executed on the GPU, IR loop guards (`loop_limit` / `loop_budget`), hot reload that keeps the last good source (directive-only edits hit the pipeline cache), device-loss suspects (`W0704`, `shader.enable`), `E0501` at the node plus `W0503` per instance on the CPU backend (also from `graph.diagnostics` for graphs nothing plays), `add_shader_node` / `set_shader_source.params`, `graph.node_types`, `shader.reflect`. Criteria, green on lavapipe with `LUX_REQUIRE_GPU=1`: `lux-engine/tests/gpu_shaders.rs` (Rust twins under derived bounds, fused == unfused bit for bit, two instances in one kernel, loop guards, pipeline cache hit/miss, suspects), `showcase.rs::shader_tracks` (neon-garden pulse (Pixel) and kaleido (Image shader in a texture graph) lit on the GPU, pulse matching its twin, kaleido with `twist = 0` matching the CPU texture chain within `tex_tolerance`; black with `E0501` + `W0503` at both nodes on the CPU; GPU taps on both shader graphs), `gpu_shader_textures.rs` (Field shader → texture, texture input sampling, Image shader in a chain and against its UV twin, fused == unfused), `shader_gpu_live.rs` (served GPU engine: played shader, tap, unplayed preview, hot reload while playing), `gpu_shaders.rs::rejected_gpu_build_is_an_error_at_the_shader_node`, `zero_alloc.rs::gpu_shader_and_tap_steady_state_is_allocation_free`, `shader_api.rs`, `shader_commands.rs`, the `lux-graph` shader unit tests and corpus round trip. Integration (taps read back on the GPU, previews of unplayed graphs on the GPU, rejected builds as node errors): M1d-interfaces "Completion (02-21 shaders + GPU textures)". |
| 02-22 | NodePresets and graph Presets | **PASS** | commands with inverses; live recall + undo restore exact values (A.2) |
| 02-23 | M1 catalogue (§15) | **PASS** (one documented gap) | 115 node types in `nodes.ts`, incl. every named addition; catalogue parity + division conformance over all pixel nodes. Gap: `gen.image` needs the M2 asset pipeline. **Found and fixed:** `ctl.quantize` broke the precision contract (A.5 item 1) |
| 02-24 | Exit tests | **PASS** | E1–E5 |
| 01-10 | `node_tap` streams | **PASS** | live on both backends (A.2): validation errors, RGBA8 thumbnails, close frees the stream; `node_tap_ws.rs` texel-exact vs the CPU reference; two `zero_alloc` tap tests. Gaps: texture outputs cannot be tapped (`W01-NODE-TAP`); a tapped insert's preview instance sees a black input |
| 01-16 | `graph.types` | **PASS** | live on both backends (A.2) |
| 05-4 | All blend modes | **PASS** | E8 |
| 05-5 | Groups | **PASS** | `features.rs`, group commands with undo |
| 05-6 | Inserts with bypass and dry/wet | **PASS** | inserts are Effect-graph instances on CPU (`eval_with_inputs`) and GPU (recorded in the chain); `inserts_and_meters_match_the_cpu_mixer`, `mixer_e2e`; live: both inserts on GPU kernels, bypass in `showcase.rs`. Gap: an insert needing the CPU moves the whole show to the CPU (`W01-GPU-BUILD`) |
| 05-7 | Buses + sends | **PASS** | live: bus lit through the fire track's post-fader send (A.2) |
| 05-8 | Solo-in-place, `solo_safe` | **PASS** | E6 |
| 05-9 | Track scope (selection, feather, canvas) | **PASS** (canvas M1e) | `StageScopes` trait + `StageScopesProvider`, `DefaultScopes`; scoped+feathered tracks live (projector on `matrix`, fire on the roofline). Canvases plug in as an M1e provider through `ShowCompiler::set_scopes` |
| 05-10 | GPU mixer kernels | **PASS** | E8; live GPU run |
| 05-11 | Meters + `MeterBlock` in Readback | **PASS** (after fix) | GPU reduction + meter `ReadbackRing` (`try_consume`, never waits) / CPU reduction → `meters` topic; live on both backends with matching values. Fixed: phantom `/master` strip (A.5 item 2) |
| 05-12 | Commands with undo | **PASS** | incl. `SetScope`, `AddClipSlot`, `RemoveClipSlot`, `SetSlotClip` (`scope_and_clip_slot_edits_undo_exactly`, `invalid_scope_and_slot_edits_are_rejected`) |
| 05-13 | Tap tempo, BPM edit | **PASS** | `transport.set_bpm` writes `/project/settings/bpm` live (A.2); tap tempo in `mixer_ws`. Gap: each tap estimate is its own undo entry |
| 05-14 | Simple clip slots | **PASS** | live launch/stop on both backends (A.2); `mixer_e2e` CPU == GPU |
| 05-15 | Exit tests | **PASS** | E6–E8 |
| 09-1 | No limiter, 20 Hz strobe test | **PASS** | E10 |

**Tally: 35 PASS, 0 PARTIAL, 0 FAIL** (02-21 moved to PASS by M1c-B1, to PARTIAL by the §B audit, and back to PASS on 2026-12-08 after the §B.7 fixes) over the 35 rows of this table; E1–E10 all PASS.

### A.5 Fixes made by this audit

1. **`ctl.quantize` broke the precision contract** (`lux-graph/src/nodes/math.rs`). The lifted
   (per-pixel) node snapped with `floor/ceil/round(v · (1 / step))`: a quotient feeding a
   discontinuity. Reproduced on lavapipe with the conformance hook: a solid colour of exact
   `[1, 0.5, 0.25]` through `quantize ceil 0.25` gave `cpu 1, gpu 1.25` at a +2 ULP quotient.
   The snap now comes from the exact `Mod` (canonical remainder, independent of the quotient):
   floor `v − (v mod s)`, ceil `v + (−v mod s)`, round half away from zero
   `sign(v) · floor_s(|v| + s/2)`; `s = 0` still passes through. New coverage:
   `gpu_division_conformance` gains quantize presets plus a solid → quantize chain with values
   exactly on multiples and on ties (floor/ceil 0.25, round 0.5, ceil 0.0625) at ±2 ULP;
   `lux-render/tests/catalogue.rs::quantize_snaps_exactly_per_pixel_and_at_control_rate`
   (per pixel and control rate, incl. a negative tie). Non-dyadic steps (0.1) have no exactly
   representable multiples; a value within ½ ULP of one is ambiguous in f32 on any backend
   (documented in the test).
2. **Phantom `/master` meter strip** (`lux-engine/src/readback.rs`). The master's own strip
   slot is never filled (the master is metered as `master_pre` / `master_post`), but it was
   listed as a strip `/master` that always read 0, so a Studio meter bridge would show a dead
   master. It now has no path and is not listed; `meters_are_copied_and_named` asserts it. The
   `StripMeterMsg.path` doc comment says so; `apps/studio/src/gen/proto.ts` regenerated
   (comment only, no type change).
3. **`showcase.rs` asserted 0 RT violations without measuring them.** The test binary had no
   `RtGuardAlloc` global allocator, so `render_rt_violations` was always 0. It now installs one;
   the CPU and GPU API runs still report 0.

### A.6 RT-safety and precision review of the new code

* **Render steady state.** Read: `fill_node_taps` (bounded loop over ≤ 32 bindings, preview
  instance evaluated at most once per tick, copy into the preallocated triple-buffer slot),
  `PreviewInput::write` (no allocation, no lock), GPU meters (`ReadbackRing::try_consume`, never
  waits), insert recording and `eval_with_inputs`, the texel kernel and `gen.fire`. Measured: the
  live runs (release binary with `RtGuardAlloc`) with all of these active report 0 RT violations
  on both backends; `zero_alloc` (8) and the now-measuring `showcase.rs` agree. Drops of
  retired programs still go through the Graveyard.
* **Non-RT threads.** `lux-shader-watch` polls with channel timeouts (no sleep), off the RT
  threads; shader reflection and the type cache (a `Mutex`) are compile/command-side only.
* **Precision contract.** Scanned every `Div`/`Floor`/`Round`/`Step`/`Lt` in the new node
  modules. `topo.single_strand` group index (`floor(g · 1/p + ½)` on an exact multiple), the
  bars/chase pulses (`aa_pulse`), `fx.posterize`/`fx.threshold` (continuous ramps), `fx.mirror`
  and the default (mirrored) `fx.kaleidoscope` are conditioned. `ctl.quantize` was not (fixed,
  A.5 item 1). Residual, by design: `fx.kaleidoscope` with `mirror: false` is a sawtooth in
  angle fed by `atan2` (WGSL bounds `atan2` loosely); a pixel exactly on a segment boundary may
  land in either segment. No preset puts a pixel there, and it is not the default.

### A.7 Open items

1. ~~**02-21: execute user WGSL on the GPU**~~ Done (M1c-B1). Remaining shader
   items are listed under "Known gaps (shader)" in M1d-interfaces (Completion: shader) and in
   §B.6 (row 02-21 PARTIAL after the §B audit, PASS again after §B.7).
2. ~~Texture graphs and CPU nodes (`gen.fire`) run through the per-instance CPU fallback~~
   Done in M1c-B1: texel kernels on the GPU, `gen.fire` in a CPU partition, node taps read back.
3. Hardware validation (Metal, WARP, discrete GPUs) is still not done here; confidence for those
   rests on the division-conformance test (now covering quantize).
   **2026-12-09:** the engine and the Studio preview have now run on Metal, but only on the
   macOS runner's virtualised "Apple Paravirtual device" (§C). Windows offered WARP only.
   Dedicated GPU hardware is still not measured.

---

# 2026-12-07 audit (history)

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
| `stream.open {kind:"node_tap"}` | returns a `stream_id`, then a `client.error` notification: `MethodNotFound: NodeTap streams (not available in this engine build)`. No kind-3 frames. **FAIL** at verification; **fixed by the completion**, see 01-10 below |

One cold-start run on the GPU logged a single 84 ms `render stalled` at the first frames
(lavapipe JIT on first dispatch). The other four GPU runs had none. (Fixed 2026-12-09 by the pipeline warm-up, see §A.2.)

## 3. M1d exit criteria (M1-plan §3.4)

| # | Criterion | Status | Evidence |
|---|---|---|---|
| E1 | GPU/CPU parity suite | **PASS** | `lux-render/tests/gpu_backend.rs` (12): executor kernels, sanitize, fill, feedback, state and readback match the CPU. `lux-engine/tests/gpu_e2e.rs`: kernel project, demo project, golden project and live values render identically on both backends through the real Render tick (f16 tolerance, with a not-all-black check). **Added by the verifier:** `catalogue_nodes_render_identically_on_cpu_and_gpu_fused_and_unfused` covers all 11 pixel-output catalogue nodes × {unfused, fused alone, fused in `rainbow → T → brightness`}. 30 cases ran GPU kernels and 3 (`comp.blend`) used the reported CPU fallback; worst \|Δ\| was 4.2e-4. The golden test now also asserts that the GPU backend and GPU kernels are actually used |
| E2 | fused == unfused property | **PASS** | `lux-render/tests/fusion_equiv.rs`: proptest, 96 random chains, on the CPU reference. On the GPU, the catalogue test above compares fused and unfused against the CPU |
| E3 | install swap tests | **PASS** | `lux-render/tests/gpu_rt.rs::install_swap_is_bounded_and_allocation_free`: 1000 swaps, 0 render allocations, p99 < 200 µs. `lux-engine/tests/compile_swap.rs` (7). Output package swap: see the fix in §5 and the new `lux-output/tests/hot_swap.rs::swaps_never_skip_device_frames` |
| E4 | WGSL reflection tests | **PASS** | `lux-render/tests/gpu_backend.rs`: `reflection_derives_layouts_from_wgsl`, `reflection_rejects_abi_mismatch`, `reflection_reports_wgsl_errors_with_position_and_node`. `lux-graph/tests/wgsl.rs`: every catalogue kernel, fused and unfused, validates with naga; snapshot of a fused kernel |
| E5 | edit-storm test on GPU | **PASS** | `gpu_rt.rs::edit_storm_never_misses_a_frame` (50 edits/s for 30 s, 60 Hz, paced like Render; every deadline accounted for; 0 missed frames in our code; driver stalls: 0 on hardware, ≤ 2 % on virtualised adapters, reported on software adapters; §5 item 6). `lux-engine/tests/zero_alloc.rs::edit_storm_structural_and_value_edits_are_allocation_free` (serving engine, `GpuMode::Auto` → lavapipe). It now also asserts 0 leaked output retirements. Live run over WS: §2 |
| E6 | solo matrix | **PASS** | `lux-mixer/tests/solo_matrix.rs` (4 tests, 46-case matrix: solo-in-place, `solo_safe`, buses, groups) |
| E7 | mixer-vs-reference property | **PASS** | `lux-mixer/tests/reference.rs`: 256 proptest cases against an independent reference mixer |
| E8 | GPU/CPU parity goldens for every blend mode | **PASS** | `lux-mixer/tests/gpu_parity.rs::golden_blends_match_on_the_gpu` checks all 17 `GOLDEN_CASES` (05 §5.5 values, plus SoftLight/HardLight/Exclusion/Mask/InverseMask/AlphaMask/HTP/LTP) on `MixerGpu` against `MixerRt`, plus a routed show (groups, pre/post sends, Max bus, scope, solo, flash, fade to black). The CPU goldens are in `lux-render::blend::tests::golden_values_all_modes` |
| E9 | zero-alloc on CPU; GPU "no per-frame allocation in our code" measurement | **PASS** | Release `zero_alloc` suites green (engine 6, render, mixer, pool workers). `lux-render/tests/gpu_alloc.rs`: 10,000 frames, 0 allocations in our code; wgpu's own allocations are counted separately inside `DriverScope` (about 117 per frame, constant, no growth) |
| E10 | no limiter stage in the master epilogue (09 Part D test) | **PASS** | `lux_mixer::MASTER_EPILOGUE = [GrandMaster, FadeToBlack, Flash, Sanitize]` drives the CPU executor (`exec.rs` iterates it). `program.rs::epilogue_has_no_limiter_stage`. `features.rs::no_limiter_full_rig_strobe_passes_unchanged`: 20 Hz full-rig strobe at 40 fps for 400 frames, every frame exactly full on / full off. The GPU epilogue kernel (`mixer/src/gpu.rs`) has the same stages and no limiter |

## 4. M1d-mapped plan rows

| Row | Item | Status | Evidence / gap |
|---|---|---|---|
| S9 / 02-9 | wgpu backend | **PASS** | `lux_render::gpu` (device, pipeline cache, arena, encoder, executor, readback ring, device-loss), `lux_engine::gpu_show`, `--gpu off\|auto\|require`, CPU fallback per instance (`I01-GPU-FALLBACK`) and per show; device loss holds the last frame and recompiles for the CPU (`gpu_e2e::device_loss_…`) |
| 02-7 | Constant folding | **PASS** (completion) | `fold::fold_constants` runs in the compile (`prepare_graph`); `GraphProgram.fold: FoldReport { bypassed, selections, luts, dead }`. Test: `lux-graph/tests/completion.rs::fold_runs_in_the_compile_and_is_reported`. No LUT-producing node is in the catalogue yet (the report counts 0) |
| 02-8 | Remaining port types in use | **PASS** (completion) | Catalogue nodes use `Int`, `Bool`, `Vec2–4` (`ctl.vec_compose/split`, field `pos: Field<Vec3>` inputs), `Texture` (`conv.field_to_tex`, `conv.project`, `field.tex_as_field`), `Trigger` (`fx.strobe`, `ctl.edge`) and `Selection`. `examples/neon-garden` plays a Texture graph; `showcase.rs` reads the `Texture` port types over `graph.types` |
| 02-10 | WGSL codegen | **PASS** | `lux_graph::wgsl` (prelude, ABI, emitter); naga-validated for every catalogue kernel; runs on the GPU in E1 |
| 02-11 | Fusion (GPU and CPU) | **PASS** | `FusionMode::On` by default. CPU: `fusion_equiv`. GPU: the catalogue test |
| 02-12 | Full type inference (Lifted/Spatial) | **PASS** (completion) | One inference: `infer::infer_types` is the compiler's own Analysis (`compile::analyze_types`), so `graph.types` and codegen agree by construction (`completion.rs::program_types_are_the_one_inference`) |
| 02-13 | All auto-converters except Splat | **PASS** (completion) | `autoconv::insert_converters` rewrites every edge whose `plan_conversion` chain needs a converter node; one `lux.conv.*` node per `AutoConverter` (`tests/compiler.rs`). Goldens: `lux-render/tests/catalogue.rs`; the showcase relies on an implicit `field.tex_as_field` and `Gray` |
| 02-14 | `Texture` + `conv.project` + `conv.field_to_tex` | **PASS** (completion; GPU via CPU fallback) | `Value::Texture`, `Step::TexelKernel` over a texel `PixelTable`, `Op::SampleTex` (mip/trilinear) on the CPU VM. Goldens in `catalogue.rs` (round trip, implicit `tex_as_field`, `E0202`). On the GPU backend Texture graphs use the reported per-instance CPU fallback (`I01-GPU-FALLBACK`; `showcase.rs` asserts it) |
| 02-15 | Subgraphs (Inline + Linked), exposed params | **PASS** (completion) | `NodeInstance.subgraph: SubgraphRef { Inline, Linked }`, `Graph.exposed` with `MapCurve`; commands with exact inverses (`lux-commands/src/tests/subgraphs.rs`). Expanded in the engine compile; `showcase.rs` checks the exposed `size` reaching the expanded inner node through its curve over the API (0.35 → 0.69, edit → 1.6). `graph.diagnostics` checks Library graphs (no `E0501`; `completion.rs::library_graphs_are_checked_but_not_played`) |
| 02-16 | Feedback pairs | **PASS** (completion) | CPU: `lux-render/tests/feedback.rs`. GPU: feedback reads/writes lower to copies into a persistent buffer (`gpu_e2e::feedback_runs_on_the_gpu_identically_to_the_cpu`). Gap: GPU feedback history restarts black after a recompile |
| 02-17 | Compile caches | **PASS** | Pipeline cache (`gpu_backend::pipeline_cache_hits_misses_and_trims`); per-graph compile reuse keyed by structure hash (`lux-engine/tests/graph_reuse.rs`) |
| 02-18 | `migrate_into`, fresh-state panic recovery | **PASS** (completion) | `NodeState::migrate_into`, `StatePlan.migrate` applied by `StateStore::install` (`lux-render` migrate tests); a `NodeFault` requests fresh state for that node and recompiles (`compile_swap::forced_fresh_state_is_rebuilt_and_the_rest_carried`). Gap: identity pixel remap |
| 02-19 | Diagnostics with quick-fixes | **PASS** (completion) | API `graph.diagnostics` (`lux_engine::graph_fixes`): diagnostics from the document with quick-fixes as ready `cmd.apply` batches; used by `showcase.rs` for every graph |
| 02-20 | Node descriptors exported to TS | **PASS** (completion) | `registry::descriptors_ts` → `apps/studio/src/gen/nodes.ts`; staleness-checked in `lux-api/tests/generated.rs` (`LUX_UPDATE_GEN=1` regenerates) |
| 02-21 | WGSL shader nodes, directive reflection, hot reload | **PARTIAL** | Registered node types (`user.shader:<sha256>`), reflection and `E0701`, loop guard, `set_shader_source`, and file hot reload (`lux-shader-watch`; relative `file` paths resolve against the project). `showcase.rs` hot-reloads a shader file over the running engine and checks that an invalid edit is rejected. **Gap:** user WGSL is not lowered to GPU kernels yet; both backends output black with `W0702` (V4 covers the CPU only) |
| 02-22 | NodePresets and graph Presets | **PASS** (completion) | `Graph.presets`; `save_preset`, `delete_preset`, `recall_preset` (one undoable edit, `W0209` for vanished targets), `apply_node_preset`. `showcase.rs` recalls a preset over the API and checks the live slot (`values` stream) and undo |
| 02-23 | M1 catalogue (§15) | **PASS** (completion) | 115 node types (`apps/studio/src/gen/nodes.ts`), all M1 additions incl. `gen.plasma`, `fx.hue_shift`, `fx.fade`, `comp.over`, `ctl.math`, `ctl.map_range`, `debug.index_view`, converters, field/topo/fx families, `gen.fire`. Catalogue parity (`gpu_e2e`) and division conformance cover every pixel node. Gap: `gen.image` needs the M2 asset pipeline |
| 02-24 | Exit tests | **PASS** | E1–E5 above |
| 01-10 | `node_tap` streams (deferred from M1a "GPU taps follow in M1d") | **PASS** (completion) | Control validates and allocates slots (`NodeTapRegistry`), the compile materializes tapped outputs (`TapPlan`, `GraphOwner::Preview`), Render fills the preview bus allocation-free, the Preview thread encodes kind-3 thumbnails. Tests: `node_tap_ws.rs` (texel-exact against the CPU reference, CPU and GPU), `zero_alloc.rs` (two tap tests), `showcase.rs` |
| 01-16 | `graph.types` over the M1 type system | **PASS** | Served from the compiled show's inferred types; verified live over WS on both backends |
| 05-4 | All blend modes (§5.3, Mask/HTP/LTP) | **PASS** | 17 modes at stable indices, aliases Lighten/Darken/Over; CPU and GPU goldens (E8). Hue/Sat/Color/Luminosity are M3 per §5.3 |
| 05-5 | Groups | **PASS** | `features.rs` group tests; commands `GroupTracks`/`Ungroup` with undo |
| 05-6 | Inserts with bypass and dry/wet | **PASS** (completion) | Every insert (track, bus, master) is an Effect-graph instance (`GraphOwner::Insert`, compiled by `ShowCompiler`, `compile_mixer_with`). CPU: `TrackSource::eval_insert` → `GraphRuntime::eval_with_inputs`. GPU: the insert's kernels are recorded by `MixerGpu::record_with` at the chain position (`InsertRecorder`), reading the strip frame via `InputFrame`, then a dry/wet lerp. Tests: `lux-mixer gpu_parity::inserts_and_meters_match_the_cpu_mixer`, `lux-engine mixer_e2e` (CPU bypass/wet, CPU == GPU) |
| 05-7 | Buses + sends (pre/post) | **PASS** | `features.rs`, `gpu_parity.rs` routed show; `AddBus`/`RemoveBus`/`SetSend` commands with undo; invariants (buses only send forward) |
| 05-8 | Solo-in-place, `solo_safe` | **PASS** | E6 |
| 05-9 | Track scope (selection, feather, canvas) | **PASS** (completion; canvas M1e) | `StageScopes` trait + `StageScopesProvider` (`DefaultScopes` = selections with spatial feather); the engine resolves scopes through `ShowCompiler::set_scopes` (default provider). Tested in `mixer_e2e` (scoped, feathered track on CPU and GPU). Canvases plug in as another provider (M1e) |
| 05-10 | GPU mixer kernels | **PASS** | `MixerGpu` (composite, mask, epilogue; bind groups prebuilt); E8; runs in the engine (`gpu_show`) |
| 05-11 | Meters + `MeterBlock` in Readback | **PASS** (completion) | CPU reduction or GPU reduction (`METER_MAIN`, meter `ReadbackRing`) → `Readback.meters` → `ReadbackSnapshot.meters` → latest-wins `meters` topic (`MetersMsg`, strips named by document path). Tests: GPU meter parity (`gpu_parity.rs`), `readback::meters_are_copied_and_named`, `mixer_ws` over WS |
| 05-12 | Commands for groups/inserts/buses/sends/scope with undo | **PASS** (completion) | Plus `SetScope`, `AddClipSlot`, `RemoveClipSlot`, `SetSlotClip` (validated; exact inverses incl. `autoplay` bookkeeping): `scope_and_clip_slot_edits_undo_exactly`, `invalid_scope_and_slot_edits_are_rejected` |
| 05-13 | Tap tempo, BPM edit | **PASS** (after fix) | `lux_show::TapTempo` (median, outlier rejection, restart rules, proptest). **Fixed by the verifier:** `transport.set_bpm` / `transport.tap_tempo` reached Render but `TransportState::apply` returned `Unsupported`; now applied (§5). Taps are timestamped at the frame's presentation time (±½ frame of jitter) | **Completion:** `transport.set_bpm` / `tap_tempo` now write `/project/settings/bpm` (one undoable command; taps estimated on Control), and every document tempo change drives the transport (`mixer_ws` over WS) |
| 05-14 | Simple clip slots | **PASS** (completion) | Every playable clip of every slot is a graph instance (`GraphOwner::Clip`); launch/stop/quantize run in the engine's mixer (`/tracks/{t}/session/slot`). `mixer_e2e` launches a second slot and checks CPU == GPU |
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

5. **macOS: `lux.topo.chase_strand` parity failure** (`frame 11 pixel 75 plane 0: cpu 1 gpu 0`).
   *Root cause.* The node computed `u = x / len` and drew a hard step `fract(u·count − ph) <
   width`. On the first-light roofline (300 px, 40 Hz, defaults), frame 11 has `ph = 0.15`, and
   pixel 75 has `u = 0.25`. So the CPU value `0.099999994` sits 1 ULP below the `0.1` edge. WGSL
   only bounds `x / y` to 2.5 ULP, and Metal compiles with fast-math division (wgpu-hal does not
   turn it off). A quotient of `0.25000003` puts that pixel on the other side of the step. A
   second latent case: the WGSL `lx_mod` (`a − b·floor(a/b)`) was wrong by `b` whenever an
   inexact quotient straddled an integer. That breaks `test_pattern` `color_bars` and noise
   lattice wrapping.
   *Fix (root).* There are two rules, documented on `ir::Op::Div` / `Op::Mod`:
   (a) `Mod` is exact on both backends for integer operands. CPU `math::modulo` and WGSL
   `lx_mod` correct `r = a − b·floor(q)` into the canonical range, so a quotient that is off by
   ULPs no longer matters.
   (b) No quotient may feed a discontinuity, and hard edges are anti-aliased over at least one
   pixel (`nodes::common::aa_pulse`). A pulse whose edges are already whole pixels renders
   exactly as before (crisp), and is continuous everywhere else.
   `chase_strand` now has no `Div` or `Fma` at all (`pos = x·count − phase·len`,
   `m = Mod(pos, len)`). `gen.chase` with softness 0 uses `aa_pulse` too.
   *Audit of the other nodes:*
   * `test_pattern`: `walk` and `rgbw` are exact; `color_bars` is fixed by (a).
   * `sparkle`: compares a bit-identical hash with a parameter. Safe.
   * `gradient` `repeat`: exact ops on identical inputs. The remaining risk is FMA contraction.
   * `noise`: `lx_wrap` now uses `lx_mod`.
   * `brightness`: its `Step` is on parameters only.
   *Tests:*
   * WGSL `prelude::set_division_perturbation_ulps` is a hidden test hook. It makes every GPU
     quotient deviate by ±2 ULP, inside the WGSL accuracy budget.
   * `lux-engine/tests/gpu_division_conformance.rs` runs the whole catalogue plus edge presets
     under +2 and −2 ULP. With the old node it reproduces the macOS failure *exactly* on
     lavapipe. With the old `lx_mod` it fails `color_bars`.
   * `lux-render/tests/nodes.rs::strand_chase_is_continuous_at_a_head_on_a_pixel` and
     `hard_edged_chase_is_continuous_at_an_edge_on_a_pixel` check the boundary case on the CPU
     by perturbing the phase / dt by 1–8 ULP. Both fail on the old code.
   * `ir::modulo_is_exact_under_an_inexact_quotient`.
6. **macOS: `edit_storm_never_misses_a_frame` (`driver stalls 2`, worst 108 ms, `missed 0`).**
   *What Render did inside wgpu.* There is no pipeline creation, no `poll(Wait)` and no mapping
   wait on Render. But two things we caused did run there:
   (i) `Queue::submit` runs `Device::maintain`. That destroys every resource whose last handle
   was dropped since the last maintain, under the device's life-tracker lock. So programs
   retired on the compiler thread were freed *inside Render's submit*.
   (ii) Every `queue.write_buffer` creates and later frees a staging buffer. That is a driver
   allocation per uniform block per frame.
   *Fixes:*
   (i) `GpuContext::retire` waits for the GPU (bounded, `RETIRE_WAIT` = 2 s) on the dropping
   thread, so the resources are destroyed there. The graveyard / `bury_now` use it for every
   retired GPU program, and so does the storm test's compiler thread.
   (ii) `gpu::UploadBelt` is a ring of 4 persistently mapped staging buffers. They are re-mapped
   with `map_buffer_on_submit` and never waited on. The executor (params, frame, derived,
   control blocks) and the mixer uniforms use it. If no slot is mapped it falls back to
   `write_buffer`, and that fallback is counted (`UploadStats`).
   *The `missed 0` inconsistency.* `missed` counted only ticks where our own time exceeded the
   period, and ticks slow in the driver counted as "stalls". The test also paced itself with
   `thread::sleep` and resynced with `next = now`, with no RT setup. On the macOS VM the sleeps
   overshot (318 edits in 30 s instead of 1500; 720 render ticks for 1800 deadlines), and the
   ~1080 lost deadlines were never counted anywhere.
   The test now paces like the engine: `process_rt_setup`, an RT-promoted thread, `GridPacer`
   on `SystemClock` with the hybrid sleep. It accounts for *every* deadline as ticked or skipped,
   and classifies each missed frame by cause: **own** (our code > period), **driver** (wgpu
   calls > period, with encoder/record/submit phase times) or **wake** (OS woke late).
   *Assertion policy:*
   * own misses = 0 and allocations = 0 on every adapter;
   * dedicated hardware: driver misses = 0;
   * virtualised adapters (`GpuContext::is_virtual`: `VirtualGpu` type, or a
     paravirtual/virgl/virtio/vmware/parallels name): at most 2 % of ticks;
   * software adapters: reported only. lavapipe executes the command buffers *inside*
     `vkQueueSubmit` on the calling thread, so submit time is the frame's GPU time on the CPU,
     competing with LLVM pipeline JIT. Measured on 4 cores over 30 s: 0, 36 and 89 stalled ticks
     in three runs, and 1 with `MESA_VK_ENABLE_SUBMIT_THREAD=1`. Our own code was ≤ 0.2 ms
     throughout.
   * Late wake-ups and resync skips are reported (host scheduler).
7. **Windows WARP: `executor_kernels_sanitize_and_readback_match_cpu` (`gain 100: max abs diff
   0.0742` vs `f16_tol(64)` = 0.064).**
   The fixture kernel used `sin` on arguments up to 7.5, outside `[-π, π]`, the only range where
   WGSL bounds it (abs error ≤ 2^-11). Its f16-stored output was then amplified ×100.
   `f16_tol(64)` modelled neither the `sin` error nor the intermediate f16 quantisation × gain.
   *Fix.*
   * The fixture range-reduces the argument by a multiply (`a − 2π·floor(a/2π + ½)`), and the
     CPU reference does the same.
   * The parity bound is derived per element (`gpu_support::chain_tol`), propagated through
     `pre (± kernel error) → f16 store (≤ 1 ULP: WGSL lets the conversion round either way) →
     · gain → clamp (non-expansive) → f16 store (≤ 1 ULP at the output)`.
   * At gain 100 this is ≈ 0.105 in `[32, 64)`. The test also asserts that the clamp really
     saturates. `gpu_rt::check_output` and `frame_upload_download_roundtrip` use the same
     machinery.
   *Other parity tests:*
   * `lux-engine/tests/gpu_parity` (e2e and conformance) uses a documented budget of three f16
     materialisations plus a relative term, so gains carry relative error.
   * `lux-mixer/tests/gpu_parity` is relative (`4e-3·(1+|c|)` ≈ 8 f16 ULP). Its kernels use no
     transcendental under amplification and no discontinuity fed by a quotient (the `x/max(a, ε)`
     unpremultiply is continuous).
   * `executor_fill_feedback_and_state_follow_cpu_semantics` works on values ≤ 1 with gain ≤ 1.
   None of these has the gap.

### Precision contract of the GPU backend (summary)

Results must agree with the CPU reference within the WGSL accuracy table (§17.7). That means
correctly rounded `+ − *`, `x/y` within 2.5 ULP, `sin`/`cos` with abs error ≤ 2^-11 on
`[-π, π]`, an f32→f16 store within 1 ULP, and FMA contraction allowed. So a node may not let
a few ULP change a result by more than a pixel's anti-aliasing step:

* quotients never feed a discontinuity;
* `Mod` on integer operands is exact;
* hard edges are anti-aliased over ≥ 1 pixel.

Parity bounds in tests are derived from that table, never fitted to an observed difference.
**Not verifiable here:** Metal and WARP. Confidence for Metal comes from the conformance test
perturbing every quotient by the WGSL bound. It covers anything Metal's fast division can do,
assuming fast division stays within 2.5 ULP (the Metal Shading Language fast-math accuracy table gives `x / y` 2.5 ULP for |y| in [2^-126, 2^126]).
FMA contraction is not perturbed. It can only move intended sawtooth wraps (`gradient` repeat)
by ULPs at the pixel where the wrap lands.

Deliberate step nodes (`ctl.quantize`, and `fx.posterize` / `fx.threshold` with zero
smoothness) are exact in their own arithmetic. A value exactly on a multiple or a tie snaps the
same way on every backend, because the snap uses the exact `Mod`, never a quotient. Their
*input*, though, is whatever upstream produced, and the parity budget lets that differ between
backends. Two things cause it: f16 intermediates between unfused kernels (about 1e-4 near
0.4), and FMA contraction. An input within that budget of a step boundary can therefore snap to
the neighbouring step on a conforming device. This is inherent to a hard step, not a node
defect.

The tests encode it as follows:
* `gpu_parity::chain_project` feeds step nodes an exact solid source (`STEP_SOURCE_COLOR`:
  f16- and f32-exact, off every dyadic boundary). The catalogue sweep therefore compares their
  kernels exactly.
* `gpu_parity::step_parity_case` covers computed inputs (gradient → quantize, floor / ceil /
  round, ±2 ULP quotients). It renders the step's input on the CPU and requires every
  mismatch to meet two conditions:
  * it is exactly one step;
  * the CPU's input lies within the parity tolerance of the boundary between the two
    results.

  The off-grid gradient cases hit that path on lavapipe (2–3 pixels per case).

The rule was found by a WARP CI run on PR #9. There, a gradient → `quantize ceil 0.125` preset
gave CPU 0.75 and GPU 0.625 at a pixel whose input sits on the boundary 0.625.

**Textures (`tex_tol`, M1c-B1 §4.4).** The GPU texture path is bounded per element by
`tex_tol` (`crates/lux-engine/tests/gpu_parity/tex_tol.rs`, shared with the lux-render device
tests through `#[path]`). Every stage's bound is derived from the same table:

| stage | bound | why |
|---|---|---|
| level-0 texel store | `tol0 = e_field + ulp16(v)` | f32 → f16 may round to either neighbour |
| mip level k (2×2 box) | `tol_k = max tap tol_{k−1} + ulp16(M) + 3·ulp32(4M)`, M = max \|tap\| | three f32 adds, exact `× 0.25`, one f16 store |
| bilinear sample | `max tap tol + Δx·ulp32(x) + Δy·ulp32(y) + 3·ulp32(2M)` | `fx = x − floor(x)` with `x = u·w − 0.5` may be FMA-contracted on one side (one ulp32 of x); each of the three lerps may contract (one ulp32 of the max tap); a lerp is convex, so tap errors pass through |
| trilinear | `max(tol_a, tol_b) + ulp32(2M)` | `t = l − floor(l)` is exact; one lerp |
| f16 output store | `+ ulp16(out)` | |

Non-finite UV components read as 0 and non-finite LODs as level 0 on both backends, exactly.
Engine-level texture chains use `gpu_parity::tex_tolerance`, the frame budget plus the
texture stages for the chain's texel magnitude, texture size and LOD. Tests:
`lux-render/tests/gpu_texture.rs` (mips per level incl. odd sizes, sampling helpers, blend
pass), `lux-engine/tests/gpu_texture_e2e.rs` (project bilinear / mip, `tex_as_field` fused and
unfused, both texel targets).

The level size inside the WGSL sampler is computed from level 0 (`max(1, size >> k)`, the mip
chain's definition) rather than queried with `textureDimensions(t, k)`: lavapipe returned wrong
sizes for a size query at a lane-varying level, which `sampling_helpers_match_cpu_bilinear_and_trilinear`
caught (zeros and other lanes' texels at `lod = 1`).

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
  * On software adapters the queue submit executes the frame on the CPU (lavapipe, inline in
    `vkQueueSubmit`), so it competes with shader compilation for cores. The `gpu_rt` storm
    measured submit stalls of up to about 50 ms on lavapipe, while Render's own code stayed
    under 0.2 ms (§5 item 6). Real GPUs need hardware validation, which has not been done
    (only lavapipe here). The macOS adapter name is matched as "paravirtual"
    (`GpuContext::looks_virtual`); that is unverified, and if wrong the Mac VM is held to the
    hardware rule (zero driver stalls).
    **2026-12-09: verified.** The `macos-15` runner reports "Apple Paravirtual device"
    (`IntegratedGpu`, vendor 0), and the bench classes it `Virtual` (§C.1).
  * CPU-fallback instance frames (`GpuFrame::upload`) and `Fill` steps still use
    `Queue::write_buffer` (one driver staging buffer per call). The interpreted pure-GPU path
    does not.
  * A cold-start stall of 84 ms was seen once at the first GPU frames.
  * The engine API (`engine.status`) does not report which backend is active; only `doctor` and
    the log do.
    **Completion:** fixed: `EngineStatus.backend` (`RenderBackendInfo { kind, adapter, reason }`).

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
