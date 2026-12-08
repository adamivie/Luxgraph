# M1e (stage + patch/output backend): independent verification

This is an independent review of wave M1e on branch `claude/m1e-stage`. Scope: items 03-4 … 03-15,
04-4, 04-5, 04-7, 04-9, 04-10, 09-2, 09-3, 09-6 and 09-8 (`docs/dev/M1-plan.md` §3.5). The
reviewer did not write the code under review. The fixes listed below were made during the review.
No git write commands were run.

Checked against: specs 01, 03, 04, 09 Part C and ERRATA-review-1; `docs/dev/M1e-interfaces.md`;
`docs/dev/RUNNING.md` §10.

## Verdict

**Every M1e exit criterion passes.** StageGpu (03-10), complete only at CPU level before M1d,
now runs on M1d's `GpuContext` after the M1d/M1e merge and passes on a device (see "Merge with
M1d" below). The backend works in the real
app. On a project with Tree, Arches, Circle and Star props patched over three ports (RGB, BRG,
GRBW), `lux-engine studio` sent the expected universes and channels. The review checked this
with a raw sACN sniffer and with `lux-recv`. The project raised the guardrails on its own, and
`patch.fix` cleared them over the API. Pins moved the bytes on the wire. Test patterns and
identify overlays appeared on the wire and were cleared by panic and by blackout.

Six **spec bullets mapped to M1e are only partly done** (table below):

- prop locks (`locked` + `force`) are not enforced;
- auto canvas resolution has no 25 % hysteresis;
- there is no `StageRequests` type;
- `CustomUv` from mesh UVs is missing;
- `csv_points` has no caller;
- W0424 has no test.

None of them affects the exit criteria. Each is listed under "Open items" with what it would
take.

**M1c update (backend, `claude/m1c-editors`):** all six are now implemented and tested; their
rows below are marked DONE (M1c) and the open items 1–6 are struck through.

## Gates (after the review's changes)

| Gate | Result |
|---|---|
| `cargo fmt --all --check` | clean |
| `cargo clippy --workspace --all-targets --locked -- -D warnings` | clean. Re-run on `lux-stage` and `lux-engine` after the review's edits: clean |
| `cargo test --workspace --locked` | 781 passed, 0 failed, 2 ignored before the review. 789 passed, 0 failed, 2 ignored after it (8 new tests) |
| `cargo test --release -p lux-engine --test zero_alloc` | 6/6 passed, including the extended stage-edit storm (now with overlays and panic) |
| `cargo test -p lux-api --test generated` | 3/3 passed; the TS bindings show no drift |
| `pnpm -C apps/studio lint` / `typecheck` / `test` | clean / clean / 49 files, 1059 tests passed |
| `grep todo!/unimplemented!/FIXME/XXX` in `crates/` | none |
| `unwrap`/`expect` outside tests | none. Every `allow(clippy::unwrap_used)` is inside `#[cfg(test)] mod tests`, and clippy (`unwrap_used`, `expect_used`, `panic` at warn, `-D warnings`) is clean |

## Fixes and additions made during the review

1. **Guardrail fixes are now tested through the real command path.** New test:
   `crates/lux-engine/tests/guardrail_fixes.rs`, 6 tests.
   - Before, `lux-output/tests/patching.rs` proved the fixes with a JSON-pointer oracle. Only S0806 went through `patch.fix` end to end (`m1e_api.rs`).
   - The new tests cover every fix of S0806 (pin collision, Absolute ports, two controllers), S0807, S0808 and S0809. Each fix is converted by `patch_service::fix_commands`, the code behind `patch.fix`.
   - The fix is applied by `CommandProcessor` in strict mode as one undoable batch, then the stage is recompiled.
   - Each test checks four things: the guardrail is cleared, no S0806 is created, undo restores the stage bit for bit, and undo brings the guardrail back.
   - All pass. This confirms that the `Set` paths the guardrails emit (`/stage/controllers/{id}/ports/{pos}/addressing`, `…/output/protocol/layout/split_pixels`) are accepted by `lux-commands` and mean what the oracle assumed.
2. **Per-pixel state follows its identity end to end.** New test:
   `stage_m1e.rs::per_pixel_state_rows_follow_their_identity_through_install_and_gather`.
   - Before, the remap was covered by job planning and by a two-element `run_jobs` unit test. Nothing checked that real sparkle state lands on the right pixels.
   - The test writes a distinct value into every per-pixel state element. It then reverses the emitter order and hides three nodes. Finally it does exactly what Render's `apply_swap` does: `StateStore::install`, then `remap::run_jobs`.
   - It asserts that every new pixel's row equals the old row of the same `(EmitterId, wire node)` identity.
   - This closes the exit criterion "topology edits remap CPU per-pixel state through `PixelRemap`" at data level.
3. **The `zero_alloc` stage-edit storm now covers overlays.**
   - The 90-edit storm (`serving_engine_stage_edit_storm_is_allocation_free`) now also switches the Render test pattern and the prop identify on and off.
   - It ends with an active test pattern cleared by `panic`, so installing an overlay, following recompiles and retiring through the Graveyard are all measured.
   - Render and Output allocate nothing.
4. **The `csv_points` exporter is corrected and tested.**
   - 03 §20 lists a `strand` column; the exporter lacked it. It now writes `name,node,x,y,z,strand,controller,port,universe,channel`, where `strand` is the index within the emitter.
   - The new golden test `points::tests::csv_points_golden` covers RFC 4180 quoting, empty address columns and strand indices.
   - The doc comment wrongly said `lux_output::address` implements `PixelAddressSource`; it now says the caller supplies it.

Files touched by the review:

- `crates/lux-engine/tests/guardrail_fixes.rs` (new)
- `crates/lux-engine/tests/stage_m1e.rs`
- `crates/lux-engine/tests/zero_alloc.rs`
- `crates/lux-stage/src/points.rs`
- this document

## Real app run (wire-level)

The review copied `examples/first-light` and added four M1 props and one controller:

- props: Tree (4×50, 4 strings), Arches (3×30), Circle (rings 40/24/12) and Star (5 points, 100 nodes);
- controller "Yard sACN" (unicast 127.0.0.1) with three ports:
  - port 0, ws2811 `Rgb`: Tree strings 0–3, all Auto;
  - port 1, ws2811 `Brg`: Arches run pinned at U20.1, then Circle on Auto;
  - port 2, `sk6812_rgbw` (default order GRBW): Star.

It ran `lux-engine studio --project … --port 0 --arm --play` against `apps/studio/dist`, with the runtime, data and config directories isolated. It read raw sACN data with a Python E1.31 parser bound to 127.0.0.1:5568, then used `lux-recv --png` for Art-Net and DDP.

| Check | Observed |
|---|---|
| Guardrails raised by the project itself | S0806 ×4: the Yard port 0 runs overlap Roofline sACN U1/U2 on the same receiver, cross-controller. S0807: the pin at U20 leaves 17 empty universes after U2. Both are listed by `patch.guardrails` with the spec's button labels |
| `patch.summary` | Yard: port 0 U1.1–U2.88; port 1 U20.1–U20.316; port 2 U21.1–U21.397, 4 bytes per pixel. The Sequential port starts on a fresh universe after the highest one used |
| Colour orders on the wire (`solid_r` test pattern on Yard) | U2 port 0 `Rgb` gives `255,0,0`. U20 port 1 `Brg` gives `0,255,0`. U21 port 2 GRBW gives `0,255,0,0` |
| Pin a run (`set_start_address` Tree run 0 → U30.4) | U30 channels 1–3 are 0, the pattern starts at channel 4, and the remaining Tree runs follow into U31. Port 2 moves to a fresh U32. `patch.find {U30, ch5}` returns pixel 812, component G (the first Tree pixel is 300 + 512). The test pattern follows the move |
| Undo, then `patch.fix S0806 … fix 0` ("Move later run to next free universe") | Tree moves to U22–U23 and RGBW to U24. `patch.guardrails` is empty, Roofline owns U1/U2 alone again (U2 = 390 channels), and the fix is one undo entry |
| Render test pattern, then `panic` | The overlay is listed in `engine.status.overlays`. Panic gives blackout, `overlays` becomes empty, and after `output.unblackout` content returns without the pattern |
| Prop identify (Star, Render) | Star pixels become `0,0,0,255` (SolidW at level 1, no cap). Arches are unaffected |
| Prop identify, then `output.blackout on`/`off` | Cleared by blackout and does not come back after release |
| Controller identify, port 2 (Output) | U21 blinks at code 64 (`SafetyCaps.identify_max` = 0.25, the default at the time of that run) while U20 keeps content. Panic clears it. With the new default 1.0 the blink is code 255 (covered by `lux-output/tests/stall_policy.rs`; the real-app run was not repeated) |
| `lux-recv --protocol artnet,ddp --png` | 5 frames reassembled, 0 malformed |
| Shutdown (SIGINT) | `rt_violations=0`, `errors=0`, `late=0` |

## Exit criteria (M1-plan §3.5)

| Criterion | Status | Evidence |
|---|---|---|
| 03 model goldens for every M1 model | PASS | `lux-stage/tests/golden/models.txt`: bit digests of 15 models (Wreath and Circle share a digest because both use the same `CircleParams` defaults). `models_tests.rs` has goldens per model, including `panel_tiling_golden` and `mesh_golden`. Line and Matrix goldens are from M0. Trigonometry goes through `libm`, so the digests are the same on every OS |
| Bijection proptests for every M1 model | PASS | `models_tests.rs::every_model_satisfies_the_generator_invariants`: 400 cases over all parametric variants, with random hidden nodes and reverse. It checks G1–G6, native-cell uniqueness, coverage of the visible nodes, and bit-identity on a rerun. Mesh is outside the generator proptest because it needs an asset. It has a golden test and `mesh.rs` never-panic proptests |
| Geometry-only edits take the uniform fast path (no state remap, no output plan rebuild) | PASS | Four tests: `stage_m1e.rs::geometry_edit_takes_the_fast_path` (same topology, no remap, `output_stats().compiled == 0`, shared patch `Arc`); `geometry_dirt_produces_a_geometry_swap` (same epoch; shared graphs, params and output plan `Arc`s; no runtimes or states); `m1e_api.rs::stage_edits_while_outputting` (over WS: epoch and `topo_version` unchanged, sACN continues); and the zero_alloc storm |
| Topology edits remap CPU per-pixel state through PixelRemap (identity = (emitter, wire node)) | PASS | `lux-stage` `remap.rs` tests and proptest (reorder, hide, grow); `stage_m1e.rs` job planning for reorder and hide; **new** `per_pixel_state_rows_follow_their_identity_through_install_and_gather` (data-level, through install and gather) |
| Canvas and buffer goldens | PASS | `canvas.rs::planar_fit_golden`, `cylindrical_and_spherical_goldens` and `custom_native_and_slot_order`; `canvas_wgsl.rs` projection tests and the planar round-trip proptest; `buffer.rs::{transforms,rasterize,emitter_bases,group_styles,subprop_styles}_golden` |
| Selection-language proptests | PASS | `selection.rs`: three `proptest!` blocks covering parse∘render identity, resolve against a per-pixel oracle, and Bitset/Ranges equivalence. `selection_cache.rs`: a proptest that cached and uncached results agree |
| 09 C.2 golden address tables (170/128, split on/off, `port_alignment` both ways, pins, DDP offsets) | PASS | `lux-output/tests/patching.rs`: `golden_rgb_170_per_universe`, `golden_rgbw_128_per_universe`, `golden_split_off_and_on`, `golden_port_alignment_both_ways`, `golden_continue_alignment_respects_pixel_boundaries`, `golden_pins_move_the_cursor`, `golden_ddp_byte_offsets`, `golden_nulls_and_reverse` |
| `find(lookup(p)) == p` and "auto never overlaps" proptests | PASS | `patching.rs::find_lookup_roundtrip` and `auto_never_overlaps`, 64 cases each over random rigs with pins, split, `Continue` and two controllers. The committed `patching.proptest-regressions` seeds are replayed |
| Colour-order truth table (6 RGB + 24 RGBW) | PASS | `color_order.rs::truth_table_6_rgb_and_24_rgbw` and `non_permutations_write_nothing`. On the wire: RGB, BRG and GRBW (real-app run) |
| S0806–S0809 raised, with working one-click fixes | PASS | `patching.rs` has a fixture per code, and each fix applied clears it. **New** `guardrail_fixes.rs` covers every fix through `fix_commands` and `CommandProcessor`, plus undo. `m1e_api.rs::guardrail_fix_over_the_api` covers the API. In the real app, S0806 and S0807 were raised by the project and `patch.fix` cleared S0806 |
| Identify and test-pattern overlays generated on Render, cleared by blackout and panic | PASS | `tests/render_overlay.rs` (engine loopback: pattern on the wire; gone after stop, panic and blackout; does not return after blackout release); `m1e_api.rs::identify_and_test_pattern_are_cleared_by_panic`; the real-app run; the zero_alloc storm |

## Spec items mapped to M1e

| Item | Status | Evidence / gap |
|---|---|---|
| 03-4 All 2D/3D parametric models, panel tiling | PASS | `lux-stage/src/models.rs` covers 15 new variants plus Mesh, with goldens and proptests (see above) |
| 03-5 Point cloud + CSV/JSON import, `csv_points` exporter | DONE (M1c) | Import: `points.rs` (CSV with header, index and units; headerless; JSON forms; `.lxpts`), with never-panic and round-trip proptests. `StageCommand::Import{Points}`. Exporter callers (M1c): API `stage.export_points` (WS, read) and `GET /api/v1/stage/points.csv`, and `lux-engine export-points <project> [-o file]`. The `AddressMap` adapter is `lux_output::address::CsvAddresses`: universe protocols give the first part's universe/channel, byte streams (DDP) leave `universe` empty and write the 1-based stream byte in `channel` (`PixelAddressSource::address` returns a `PixelAddress`). Tests: `points.rs` golden (DDP row), `lux-output/tests/patching.rs::csv_points_from_the_address_map`, `lux-engine/tests/m1c_api.rs::stage_queries`. The xLights imports are still rejected with a validation error (documented deviation) |
| 03-6 Hidden nodes, assemblies, locks, scenery/views | DONE (M1c) | Hidden nodes, assemblies (`SetParent keep_world`), scenery and views: commands, persistence (`groups.json`, `stage/canvases.json`, `stage/scenery.json`, round-trip test) and selection atoms. Locks (M1c): `CommandEnvelope.force` (03 §18); `lux-commands/src/handlers/locks.rs` refuses geometry commands on a `locked` prop with `ValidationReason::Locked{prop}` unless `force`, the state is read command by command, undo of a forced edit applies, non-geometry edits apply (`lux-commands/src/tests/locks.rs`). Only props carry `locked` in the model, so only props are enforced |
| 03-7 Full command set with inverses and gesture coalescing | PASS | 29 new `StageCommand` variants plus `SetStartAddress`/`MoveRun`, each with an exact inverse. `tests/stage_m1e.rs` (lux-commands): 5 scenario tests and a 64-case P-undo proptest over 33 command shapes. Gestures coalesce through the generic envelope `group` |
| 03-8 Geometry fast path, `GeometryVersion` | PASS | `PixelTable.geom_version`; `ShowCompiler::compile_dirty`, which produces a geometry swap. See the exit criteria |
| 03-9 PixelRemap | PASS | See the exit criteria |
| 03-10 GPU upload (StageGpu) | PASS | `lux-stage/src/gpu.rs`: layout v2 (eight buffers; header with `inv_extent`; derived `px_lens`/`px_u`), Full / GeometryOnly / Unchanged plan, `CpuStageMirror` reference. `lux_render::gpu::StageGpu` implements `StageGpuSink` on `GpuContext`: one `UploadBelt` slot and one submit per upload, geometry edits rewrite header/positions/emitter ranges **in place**, topology edits upload a new set and retire the old one through `GpuContext::retire`, Compiler thread only. Every generated kernel reads its pixel attributes from this group. Evidence on lavapipe (`LUX_REQUIRE_GPU=1`): `lux-render/tests/gpu_stage.rs` (4 tests: device bytes == `CpuStageMirror` after full → geometry → topology, same buffers and generation after a geometry edit, `NoBase`/`SizeChanged` leave residency untouched, naga-reflected WGSL struct offsets == packer, layout version agreement); `lux-engine/tests/gpu_e2e.rs` `geometry_edit_on_gpu_keeps_the_gpu_half_and_matches_cpu` (geometry swap keeps the GPU half; GPU == CPU over 48 frames, worst \|Δ\| 4.6e-4) and `emitter_reorder_on_gpu_remaps_per_pixel_state_like_cpu` (per-pixel GPU state gathered through the `PixelRemap`; worst \|Δ\| 4.7e-4). Mutation check: skipping the in-place write or the state gather makes these tests fail |
| 03-11 kNN, grid maps | PASS | `knn.rs` `build_knn`/`build_grid`, with a brute-force proptest. f32 distances instead of f16 (documented deviation) |
| 03-12 Full selection language and `PixelSet::Bitset` | PASS | `selection.rs`: 11 new atoms (Region, Strand, Slice, Diff, Group, SubProp, Assembly, ModelType, Canvas, Saved, ControllerPort), Bitset, canonical render, plus proptests. `selection_cache.rs` provides `SelDeps` and fingerprints |
| 03-13 Canvases (five kinds; auto bounds/resolution with hysteresis; footprints; filters; WGSL) | DONE (M1c) | PlanarOrtho, PlanarPerspective, Cylindrical, Spherical, Polar and Custom/PropNative are implemented. Fit/Fixed bounds, Auto resolution (`2·extent/spacing`), Fit/Fill/Stretch aspect, kNN/Fixed footprints, and the filter in `CanvasSamplingDesc` are covered with goldens. WGSL text (`canvas_{k}_project`/`unproject`) is consumed by M1d codegen (`lux_graph::wgsl::canvas`), validated with naga, and run on a device: `lux-render/tests/gpu_canvas.rs` checks project (5 kinds) and unproject (planar, polar) on 4096 points each against the exact value, within bounds derived from the Precision contract (worst GPU error 0.61 of its bound). Hysteresis (M1c): `compile_canvases` takes the previous canvas history and adopts a recomputed Auto size only above `AUTO_HYSTERESIS` = 25 % (or on `FitCanvasToMembers` / a definition change); `canvas.rs::auto_resolution_hysteresis`, and the incremental proptest is restated as "incremental equals full compile up to the hysteresis band" (`incremental.rs::within_hysteresis`). `CustomUv` gained `MeshUv` (03-15) |
| 03-14 Buffer styles; `StageRequests` from 02 | DONE (M1c) | `buffer.rs` covers default set 0, every per-emitter and group/subprop style, transforms and the on-demand `buffer_for(key)`, with goldens. `StageRequests` (M1c, `lux-stage/src/requests.rs`): extra buffer sets (`buffer_style_override`), canvases and the kNN table travel with the compile job (`StageCompiler::compile_with`, `ensure` for mid-compile discovery), with S0140/S0141/S0142 diagnostics. The graph side that emits requests is M1d. `stage.buffer_map` (B5) previews any style as LXBM |
| 03-15 Mesh props (Vertices) and `CustomUv` from mesh UVs | DONE (M1c) | `mesh.rs` reads vertices from OBJ, PLY, glb and glTF, with a never-panic proptest, and now texture coordinates too: OBJ `vt` per face corner, PLY `u/v` (`s/t`, `texture_u/v`), glTF `TEXCOORD_0` flipped to bottom-left origin (`obj_texture_coordinates_follow_face_corners`, `ply_texture_coordinates`, `gltf_texcoord_0_is_flipped_to_bottom_left`). Vertices carry `uv` in node order (`PropGeometry.uv`, `models_tests::mesh_vertices_carry_uv_in_node_order`). `CustomUvSource::MeshUv` maps a mesh prop through its vertex UVs (`canvas.rs::custom_mesh_uv_takes_vertex_coordinates`; reversed props follow; vertices without UVs are invalid / NaN) |
| 04-4 Emergency identify (`OutputCmd::Identify`) | PASS | Output-thread blink, `output.identify {controller, port}`; seen on the wire in the real-app run; `stall_policy.rs` |
| 04-5 Render-side TestPattern overlays (`output.test_pattern`) | PASS | `render_overlay.rs` (lux-output) and `tests/render_overlay.rs` (engine); `m1e_api.rs`; the real-app run. No cap is applied (`level` defaults to 1). `full_white` needs a confirm token, which is a confirmation and not a limiter |
| 04-7 Colour profile editing with live params | PASS | `Calibration::Gains` and `LookCurve::Gamma` compile, with lux-color goldens. `EncodeCurve` covers Linear and ReceiverGamma; LUT is M2. Live `/outputs/*/brightness` and `/outputs/*/ports/{i}/brightness` (M1a) are joined by `/outputs/*/white_amount`, a value-only live slot (`white_amount_is_a_live_slot_of_rgbw_ports` plus a lux-commands scenario). Editing Gains or Gamma rebuilds only that device's plan |
| 04-9 Adaptive FrameLocked offset | PASS | Control feeds Render CPU times into `OffsetEstimator` (`overlay.rs`, with unit tests for p99 + 1 ms, slew and clamp). The shared `AdaptiveOffset` is read in `scheduler.rs::next_frame_time` for `adaptive` devices. There is no scheduler-level timing test |
| 04-10 `SO_SNDBUF` read-back and W0424 | DONE (M1c) | `OutputRtPackage::check_send_buffers` reads `send_buffer_size()` back after the OS caps the request. It compares that with the per-socket burst: all FrameLocked devices plus the largest FreeRun device. `lux-engine doctor` reports the limit. Test (M1c): the check is `check_send_buffers_with(read_back)`, so `lux-output/tests/stall_policy.rs::send_buffer_smaller_than_the_burst_raises_w0424` raises W0424 with a 1-byte read-back and none with a large or unreadable one, the same on every OS |
| 09-2 C.2 StartAddress, `port_alignment`, auto resolution | PASS | `plan.rs` covers Pin, Auto, NewUniverse and Continue, and split only when universes carry whole channels (W0425 otherwise). Goldens, proptests and the real-app pin move |
| 09-3 C.3 AddressMap + R18 API | PASS | `address.rs` provides lookup, find, find_component, find_byte and summary. `PatchService` caches one map per epoch. `patch.lookup`, `patch.find` and `patch.summary` are in lux-api with regenerated TS, exercised by `m1e_api.rs` and the real-app run |
| 09-6 C.4 colour-order wizard backend | PASS | `TestPattern::ColorOrder` and `SolidR/G/B/W` single-channel patterns; `color_order::order_from_answers` with its permutation check and truth table. It has no API method; the wizard UI is 09-7 (M1c) |
| 09-8 C.5 guardrails S0806–S0809 with one-click fixes | PASS | See the exit criteria. S0806 across controllers is a diagnostic only, and both devices keep sending (documented deviation; in the real-app run the receiver saw both streams on U1/U2 until the fix) |

## RT-safety review (Render / Output)

| Path | Finding |
|---|---|
| `render.rs::apply_swap`, geometry swap | Swaps the show `Arc` and tap buffers. The old show goes into `Retired::Swap`, so nothing is dropped on Render |
| `render.rs::apply_swap`, topology swap | `StateStore::install` moves objects. `remap::run_jobs` → `gather_rows` uses `chunks_exact_mut` + `copy_from_slice` over buffers the compiler pre-allocated, with length guards. It does not allocate. Leftovers ride back in the swap box |
| `render.rs` overlays | The rtrb ring is drained with `pop`. `RenderOverlayState::apply_cmd` returns the replaced `Box<OverlayInstall>`, which goes to `Retired::Overlay` and then to the Graveyard (`Tomb::Render`). `apply_planes` copies the master planes into scratch that Control pre-allocated; it passes content through on a size mismatch and never resizes. Panic and blackout clear through `retire` |
| `color_pass` `white_amount` | Reads a slot (`resolve_white`) and calls `encode_segment_live`. Plain arithmetic, no allocation |
| Output `next_frame_time` | `AdaptiveOffset::get` is an atomic load |
| Output identify | `scheduler_fx` (M0/M1a) is unchanged |
| Measured | `zero_alloc` 6/6 in release, including the stage storm with topology edits, patch rebuilds, overlays and panic. Real-app shutdown reported `rt_violations=0` |

One risk for M1d is noted here and not fixed, because no current node is affected. A geometry
swap reuses the previous graph programs. Selection masks are resolved when the graph compiles
(`comp.selection_mask` takes a `PixelSet` built at build time). A future selection node whose
expression has geometry deps (`Region`, canvas uv) would therefore keep a stale mask after a
geometry-only edit. Today the only selection source node is `select_by_tag`, which depends on
topology only. `M1e-interfaces.md` §13 gives the contract ("must not bake position-derived
data"). M1d should check that contract with `selection_cache::deps_of`, for example by refusing
the geometry swap when a compiled program holds a geometry-dependent selection.

## Cross-platform review

- **Golden stability:** the model digests are bit-exact, and trigonometry uses `libm`, so they hold on every OS. Canvas goldens compare with a tolerance (`close`). `.gitattributes` forces LF, so the `models.txt` and schema goldens compare correctly on Windows.
- **OS-specific code:** none in the M1e files. The engine tests use 127.0.0.1 only; `retarget` rewrites the example's 127.0.0.2 interface. The new tests open no sockets.
- **File paths:** lux-persist joins `stage/canvases.json` and `stage/scenery.json` with `Path::join`.
- **Not run:** only Linux was run in this review. macOS and Windows rely on CI.

## Open items (honest)

1. ~~**Locks (03-6).**~~ Done in M1c (see the row). Original note: Implementing them needs three changes:
   - a `force` option on `CommandEnvelope`, which touches every envelope literal plus `lux-api` and the TS bindings;
   - a check in the geometry and model handlers (`SetTransform`, `NudgeTransform`, `Mirror`, `Align`, `SetModel`, `SetPixelPositions`, `ConvertToPointCloud`, and generic `Set` under `/stage/props/{id}/transform|model`);
   - a refusal code.

   This was not done here because the envelope is shared, cross-crate API that other agents are editing at the same time.
2. ~~**Canvas hysteresis (03-13).**~~ Done in M1c (see the row). Original note: It needs the previous `CanvasTables` and the previous `Canvas` definition in `compile_canvases`. The property "incremental equals full compile" (`incremental.rs` proptest) must also be restated: with hysteresis the auto size depends on history. That design decision belongs to the stage owner.
3. ~~**`StageRequests` (03-14).**~~ Done in M1c (see the row). Original note: This is an on-demand request type from graph programs. It is only useful once M1d's `buffer_style_override` exists.
4. ~~**Mesh UVs, `CustomUv` from mesh (03-15).**~~ Done in M1c (see the row). Original note: The mesh readers would also need to read texture coordinates, and `CustomUvSource` needs a `MeshUv` variant.
5. ~~**`csv_points` (03-5).**~~ Done in M1c (see the row). Original note: It needs a caller, an API method or a `lux-engine` CLI export, and an `AddressMap` → `PixelAddressSource` adapter that also covers byte-stream (DDP) devices.
6. ~~**W0424 test (04-10).**~~ Done in M1c (see the row). Original note: It needs a way to request a small `SO_SNDBUF`, for example a `SocketConfig` override, so the warning can be raised the same way on every OS.
7. **Decided by the user (merge with M1d):** `SafetyCaps.identify_max` now defaults to 1.0 (100 %), because the user does not want brightness caps. It stays adjustable in `[0, 1]` and is always serialized, so projects that saved 0.25 keep 0.25 (`lux-model` test `identify_max_defaults_to_full_and_keeps_saved_values`). The `FullWhite` hold-to-confirm with estimated amps is a power check and is unchanged.
8. **Inherited, out of scope:** the xLights importers are rejected with a validation error. A geometry swap reuses `CompiledShow.params` defaults until the next full compile; the live values are correct.

## Merge with M1d (wgpu backend)

`origin/main` (M1d) was merged into this branch. Conflicts were resolved keeping both sides
(Output scheduler swap/sync fixes with the adaptive offset; GPU backend with the geometry fast
path, PixelRemap and overlays; both zero-alloc storms). The M1e GPU seams are now wired
(M1d-interfaces §11, M1e-interfaces §7):

- **StageGpu** on `GpuContext`, with group 1 layout v2 as the kernel ABI (row 03-10).
- **Geometry fast path on the GPU.** Before the merge a geometry swap kept a GPU half with stale
  positions. StageGpu now updates them in place before the swap is published. If that is not
  possible, or after a device loss, the compiler does a full compile.
- **PixelRemap on the GPU.** The pool reused a remapped state's buffer with rows at old pixel
  indices. Remapped states now get fresh buffers and a `StateGather` on the first tick.
- **Canvas WGSL** in codegen (`emit_canvas_module`, `emit_projection_kernel`). Constants are exact
  bit patterns, multiplied rather than divided, and the polar inverse is range-reduced before
  `sin`/`cos`. This is checked on a device under the Precision contract (row 03-13).
- **`SafetyCaps.identify_max` default is now 1.0** (the user's decision; open item 7). The
  Output emergency identify blinks at code 255 on a linear encode.

Not verified here: Metal (macOS) and WARP (Windows) runs of the new GPU tests (CI covers them).
The CPU `atan2f`/`acosf`/`sinf` accuracy (≤ 4 ULP) is an assumption of the canvas bounds and is
documented in the test.
