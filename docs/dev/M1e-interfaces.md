# M1e interfaces: stage completion and 09 patching

Planning and foundation for wave M1e (`docs/dev/M1-plan.md` §3.5). This document covers:

- items 03-4 … 03-15, 04-4, 04-5, 04-7, 04-9, 04-10, 09-2, 09-3, 09-6 and 09-8;
- which owner fills which file;
- the contracts between owners.

The format follows `M1a-interfaces.md`.

Owner keys:

- **`stage`**: the stage agent, spec 03.
- **`patch`**: the patching/output agent, spec 04 and 09 Part C.

Skeleton bodies use the M1a convention: `unimplemented!("owner: <key> agent")`, with `#![allow(clippy::unimplemented)]` at the top of the skeleton module. Some pieces are pinned here as **working code with tests**, so the owners and M1d cannot drift:

- the remap
- the GPU upload contract
- the canvas projection seam
- the colour-order wizard
- the Render overlay apply

## 1. Decisions at a glance

| # | Decision |
|---|---|
| D1 | Pixel identity is `(EmitterId, wire node)`. Positions are not part of identity. Topology = identity set or order; geometry = positions only. |
| D2 | Geometry-only edits do not recompile graphs, remap state or rebuild the output plan. StageGpu receives a `GeometryOnly` upload: header, positions and emitter ranges. |
| D3 | A topology edit builds a `PixelRemap` on the Compiler thread (`CompiledStage.remap`). Render gathers rows at swap into buffers the compiler pre-allocated (E14). Render never allocates for this. |
| D4 | `lux-stage` never touches a GPU. It emits byte images plus a plan (`gpu.rs`), and M1d's `GpuContext` implements `StageGpuSink`. The CPU mirror is the reference implementation. |
| D5 | Canvas projection math lives in `lux-stage::canvas_wgsl`: CPU reference, a uniform block and WGSL text per slot. M1d's codegen inserts the text and validates it with naga. |
| D6 | Fixes for 09 C.5 are data (`FixEdit`). `lux-output` stays independent of `lux-commands`; the engine converts fixes to commands. |
| D7 | The M0 duplicate-port code `S0806` is renumbered to **`S0810`**, because 09 C.5 owns S0806–S0809. |
| D8 | Test patterns and identify overlays are generated on Render as a master-frame override (E13). Panic and blackout clear them. Emergency identify stays on Output (`OutputCmd::Identify`). **No output cap or limiter is added anywhere** (user decision). |
| D9 | All new document fields use `serde(default, skip_serializing_if = …)`. Existing project files keep their exact bytes. The JSON schemas were re-blessed. |

## 2. Ownership by file

| File | Owner | State |
|---|---|---|
| `crates/lux-model/src/doc/stage.rs` (new `PropModel` variants, `SelectionExpr` atoms, `OrdF32`, `SliceItem`, new `Stage`/`StageSettings`/`Prop`/`Controller`/`PortRun` fields) | stage (`PortRun.start` and `Controller.vendor`: patch) | done (data) |
| `crates/lux-model/src/doc/stage_models.rs` | stage | done (data) |
| `crates/lux-model/src/doc/stage_org.rs` | stage | done (data) |
| `crates/lux-model/src/doc/canvas.rs` | stage | done (data) |
| `crates/lux-model/src/doc/patch.rs` (`StartAddress`, `ControllerModelRef`) | patch | done (data) |
| `crates/lux-model/src/doc/output.rs` (`PortAlignment`, `UniverseLayout.port_alignment`) | patch | done (data) |
| `crates/lux-model/src/dirty.rs` (`StageDirtyDetail.canvases`) | stage | done |
| `crates/lux-model/src/json_schema.rs` (`SelectionExprSchema`) and `docs/schema/*.json` | stage | done, re-blessed |
| `crates/lux-stage/src/models.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/transform.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/remap.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/gpu.rs` | stage (sink implementation: M1d) | **implemented + tests** |
| `crates/lux-stage/src/canvas_wgsl.rs` | stage (codegen insertion and naga validation: M1d) | **implemented + tests** |
| `crates/lux-stage/src/canvas.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/buffer.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/knn.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/selection_cache.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/incremental.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/points.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/mesh.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/compile.rs` (`CompiledStage.remap`) | stage | done |
| `crates/lux-stage/src/selection.rs` (full M1 language, canonical render, proptests), `geometry.rs` dispatch, `org.rs`, `nn2d.rs` | stage | **implemented + tests** |
| `crates/lux-stage/src/patch.rs` (S0810, auto addresses in the PatchTable) | stage + patch | S0810 done |
| `crates/lux-commands/src/command.rs` (`StageCommand` M1e variants + labels) | stage (`SetStartAddress`, `MoveRun`: patch) | done (types) |
| `crates/lux-commands/src/stage_ops.rs` | stage | done |
| `crates/lux-commands/src/handlers/stage_m1e.rs` (dispatch) + `handlers/stage_org.rs` | stage / patch | **implemented + scenarios + P-undo proptest** (`src/tests/stage_m1e.rs`) |
| `crates/lux-commands/src/schema.rs`, `view.rs` anchors, `handlers/invariants.rs` (M1e references) | stage | done |
| `crates/lux-persist/src/codec.rs` (`groups.json` gains groups/subprops/assemblies; new `canvases.json`; scenery/views in `scenery.json`) | stage | done + round-trip test |
| `crates/lux-output/src/address.rs` | patch | skeleton (`lookup` done) |
| `crates/lux-output/src/guardrails.rs` | patch | skeleton (types done) |
| `crates/lux-output/src/controller_db.rs` | patch | lookup done, table empty |
| `crates/lux-output/src/color_order.rs` | patch | **implemented + truth table** |
| `crates/lux-output/src/render_overlay.rs` | patch | `apply` and state done; `coverage` skeleton |
| `crates/lux-output/src/plan.rs` (auto resolution, `PortAlignment`) | patch | to extend |
| `crates/lux-color` (Gains, Gamma look, `white_amount` live) | patch | to do |
| `crates/lux-engine/src/remap.rs` | stage | **implemented**: `plan_pixel_remap` (ShowCompiler) + `run_jobs` (render.rs), tests in `tests/stage_m1e.rs` |
| `crates/lux-engine/src/show.rs` (`ShowSwap.pixel_remap`) | stage | done (set on topology changes) |
| `crates/lux-engine` render.rs overlay hook, patch service, `ControlHost` patch hooks | patch | to do |
| `crates/lux-api` `patch.rs` (R18 wire types + dispatch) | patch | to do (regen TS, §7) |

## 3. Interface types

| File | Types | Spec |
|---|---|---|
| `lux-model/doc/stage_models.rs` | `ArcParams`, `CircleParams`, `Winding`, `MatrixWiring`, `PanelTiling`, `TreeParams`, `TreeKind`, `VerticalStart`, `StarParams`, `SpinnerParams`, `IciclesParams`, `DropPath`, `WindowFrameParams`, `CandyCaneParams`, `PolylineParams`, `PolyVertex`, `NodeAssignment`, `CornerMode`, `CustomGridParams`, `GridCells`, `GridCell`, `CubeParams`, `CubeWiring`, `Axis`, `Corner3`, `SphereParams`, `RingNodes`, `PointCloudParams`, `PointData`, `PointNative`, `PointProvenance`, `MeshPropParams`, `MeshPixelMode`, `VertexOrder` | 03 §5.4–§5.17 |
| `lux-model/doc/stage.rs` | `PropModel::{Arches, Circle, Tree, Star, Spinner, Icicles, Wreath, WindowFrame, CandyCane, Polyline, CustomGrid, Cube, Sphere, PointCloud, Mesh}`, `PropModel::type_name`, `MatrixParams.panels`, `SelectionExpr::{Group, SubProp, Assembly, ModelType, Canvas, Saved, ControllerPort, Region, Strand, Slice, Diff}`, `OrdF32`, `SliceItem`, `Prop.{locked, buffer_style}`, `Controller.vendor`, `PortRun::String.start`, `StageSettings.{display_units, default_canvas, default_projection_filter, knn_k}`, `Stage.{assemblies, groups, subprops, canvases, canvas_order, scenery, views}` | 03 §4–§7, 09 C.2/C.4 |
| `lux-model/doc/stage_org.rs` | `Assembly`, `Group`, `GroupMember`, `GroupBufferStyle`, `SubProp`, `SubPropNodes`, `SubPropBuffer`, `Scenery`, `SceneryKindSpec`, `View`, `CameraSpec`, `DisplayUnits`, `StageOrg`, `SubPropId`/`SceneryId`/`ViewId` (local id kinds) | 03 §6 |
| `lux-model/doc/canvas.rs` | `BufferStyle`, `BufferBase`, `BufferTransform`, `CellSize`, `Canvas`, `CanvasProjection`, `ViewBasis`, `SphereMapping`, `CustomUvSource`, `CanvasBounds`, `CanvasResolution`, `AspectPolicy`, `ProjFilter` (default `Area{taps: 3}`), `FootprintMode`, `EdgeMode` | 03 §8, §10 |
| `lux-model/doc/patch.rs` | `StartAddress {Auto, Pin{universe, channel}}`, `ControllerModelRef` | 09 C.2, C.4 |
| `lux-model/doc/output.rs` | `PortAlignment {NewUniverse, Continue}` | 09 C.2 |
| `lux-model/dirty.rs` | `StageDirtyDetail.canvases` | 01 §5.4, 03 §17.2 |
| `lux-stage/remap.rs` | `PixelRemap`, `NO_SOURCE`, `build_remap`, `gather_rows` | 03 §9.4, E14 |
| `lux-stage/gpu.rs` | `STAGE_GPU_LAYOUT_VERSION`, `StageBufferKind`, `StageUploadPlan`, `StageGpuHeader`, `PackedBuffer`, `StageUpload`, `pack_upload`, `pack_buffer`, `StageGpuSink`, `StageGpuError`, `CpuStageMirror` | 03 §9.5 |
| `lux-stage/canvas_wgsl.rs` | `WGSL_PRELUDE`, `ProjKind`, `CanvasParams`, `CanvasSamplingDesc`, `raw_cpu`, `project_cpu`, `unproject_cpu`, `wgsl_for`, `CanvasWgslError` | 03 §10.2–§10.6 |
| `lux-stage/canvas.rs` | `CanvasSlot`, `CanvasSlotData`, `CanvasTables`, `compile_canvases` | 03 §10 |
| `lux-stage/buffer.rs` | `BufferTarget`, `BufferKey`, `BufferColumns`, `TopoColumns`, `BufferTables`, `build_buffers` | 03 §8 |
| `lux-stage/knn.rs` | `KnnTable`, `GridMaps`, `build_knn`, `build_grid` | 03 §9.3 |
| `lux-stage/selection_cache.rs` | `SelectionKey`, `SelDeps`, `SelectionCache`, `normalize` | 03 §7.5 |
| `lux-stage/incremental.rs` | `StageChange`, `StageCompileCx`, `StageCompiler::compile_incremental` | 03 §17.2 |
| `lux-stage/transform.rs` | `Affine3`, `AssemblyError`, `AssemblyWorld`, `resolve_assemblies`, `world_of`, `props_under`, `MAX_ASSEMBLY_DEPTH` | 03 §6.1 |
| `lux-stage/models.rs` | one generator per new model, plus `panel_matrix` | 03 §5 |
| `lux-stage/points.rs`, `mesh.rs` | `parse_points`, `decode_lxpts`, `csv_points`, `PixelAddressSource`, `PointImportError`, `load_vertices`, `MeshError` | 03 §5.16–§5.17, §14.4 |
| `lux-commands/command.rs` + `stage_ops.rs` | new `StageCommand` variants (§4); `TransformTarget`, `TaggableId`, `Plane`, `AlignMode`, `ImportFormat`, `RunRef` | 03 §16.1, 09 C.5 |
| `lux-output/address.rs` | `AddrPart`, `PixelAddr`, `Span`, `UniverseSpans`, `ControllerSummary`, `AddressMap::{build, lookup, find, summary}` | 09 C.2, R18 |
| `lux-output/guardrails.rs` | `S0806`…`S0809`, `RunAt`, `FixEdit`, `PatchFix`, `Guardrail`, `check` | 09 C.5 |
| `lux-output/controller_db.rs` | `ControllerCaps`, `ControllerModelEntry`, `MODELS`, `caps_of` | 09 C.4 |
| `lux-output/color_order.rs` | `SeenColor`, `WizardError`, `order_from_answers` | 09 C.3 (09-6) |
| `lux-output/render_overlay.rs` | `OverlaySpan`, `OverlayCoverage`, `OverlayTarget`, `RenderOverlay`, `RenderOverlayState`, `coverage`, `apply` | E13, 04 §10.5 |
| `lux-engine/remap.rs` | `PixelRemapJob`, `PixelRemapSwap`, `run_jobs` | E14, M1a VERIFICATION 01-24 |

## 4. StageCommand set and inverses

The M0 variants are unchanged: `AddProp`, `RemoveProp`, `SetModel`, `SetTransform`, `AddController`, `RemoveController`, `SetPorts`, `PatchRun` and `UnpatchRun`. `stage::apply_stage` handles them. Every other variant falls through to `handlers/stage_m1e.rs`, which routes `SetStartAddress`/`MoveRun` to `patch_m1e` and everything else to `handlers/stage_org.rs` (**implemented**). `RemoveProp` additionally removes the prop's subprops and strips group/canvas members and strand/slice/subprop selection atoms naming it (restored by its inverse).

Removals strip references (selection atoms → `None`, group members dropped, canvas members, `default_canvas`) and the inverse re-adds the entity first, then restores each referrer. The post-batch reference check (`handlers/invariants.rs`) covers the M1e entities.

| Command | Inverse | Dirt |
|---|---|---|
| `NudgeTransform{props, delta}` | `SetTransform` with the old transforms (exact; `f32` `+d−d` does not round-trip) | geometry(props) |
| `SetPixelPositions{prop, positions}` | old positions | geometry if count unchanged, else topology |
| `SetHiddenNodes{prop, hidden}` | old set | topology + OUTPUT_PLAN (patching controllers) |
| `ReorderEmitters{order}` | old order | topology (state follows via remap; output plan unchanged, because the patch addresses by emitter) |
| `DuplicateEmitters{props, offset, ids}` | `RemoveProp` per copy | topology |
| `Mirror{props, plane}` / `Align{props, mode}` | `SetTransform` with old transforms | geometry(props) |
| `ConvertToPointCloud{prop}` | `SetModel` with the old model | topology (conservative; wire order and count are preserved by construction) |
| `AddAssembly` / `RemoveAssembly` | each other (remove captures children and re-parents them keeping world) | geometry(descendants) |
| `SetParent{target, parent, keep_world}` | `SetParent` with the old parent (+ old local transform) | geometry(descendants) |
| `AddGroup` / `RemoveGroup` / `SetGroupMembers` | each other / old members | membership |
| `AddSubProp` / `RemoveSubProp` | each other | membership |
| `SetTags{target, tags}` | old tags | membership |
| `SaveSelection` / `RemoveSelection` | each other | membership |
| `AddCanvas` / `RemoveCanvas` | each other (at the old `canvas_order` index) | canvases(id) |
| `FitCanvasToMembers{canvas}` | `Set` of the old bounds | canvases(id) |
| `AddScenery` / `RemoveScenery` / `AddView` / `RemoveView` | each other | none (preview only; Studio refresh via the patch stream) |
| `Import{format, data}` | the inverses of the commands it expanded to, in reverse (`Points` → one `AddProp`, journaled as that `AddProp`) | union of those |
| `SetStartAddress{run, start}` | old start | OUTPUT_PLAN(controller) only |
| `MoveRun{from, to}` | `MoveRun{to, from}` | OUTPUT_PLAN(both controllers) |

For `Set` on parameter paths, `schema::classify` extends the M0 rules:

- **Geometry-only paths:** `model/*/{length_m, size_m, pitch_m, width_m, height_m, diameter_m, outer_diameter_m, inner_ratio, top_ratio, gap_m, arc_deg, degrees, rotation_deg, spiral_turns, start_angle_deg, hollow, max_drop_m, drop_spacing_m, hook_ratio, cell_size_m, unit_scale}`, `transform`, `parent`, and the assembly `transform`.
- **Topology paths:** every other model path (counts, wiring, strings, start corners, winding, zigzag, `panels`, `cells`, `points` length), plus `hidden_nodes`, `reverse` and `enabled`.

## 5. StageDirtyDetail: how each class reaches the compiler and the output plan

| Detail | `StageCompiler` | Graph compiler | `PixelRemap` | Output plan | StageGpu |
|---|---|---|---|---|---|
| `geometry` only | regenerate the listed emitters' geometry, rewrite `pos` and emitter bounds, rebuild kNN/grid, re-project canvases (uv, `Fit` bounds) | **not run** (`topo_version` unchanged → `StageChange::is_geometry_only`) | **none** | **not rebuilt** (no `OUTPUT_PLAN` bit; the patch addresses wire nodes, not positions) | `GeometryOnly`: header + pos + emitters, in place |
| `topology` | full table compile; `CompiledStage.remap` built when `topo_version` changed | recompiled (pixel counts, selections) | gather at swap through `ShowSwap.pixel_remap` | rebuilt for controllers in `DirtySet.controllers` (the classifier adds the patching controllers) | `Full` (bind group 1 recreated) |
| `membership` | `SelectionCache` invalidation via `SelDeps`, buffer tables | graphs reading affected selections | none | not rebuilt | none |
| `canvases` | `compile_canvases` for those ids | only if the slot count changed (WGSL changes) | none | not rebuilt | canvas uniform block + uv column (M1d) |

The exit criterion "geometry-only fast path: no state remap, no output-plan rebuild" is tested in three places:

- `lux-stage::gpu::tests::geometry_only_edit_uploads_three_buffers_in_place`, which checks that `topo_version` is unchanged and three buffers are written.
- `CompiledStage.remap == None` when topology is unchanged (`compile.rs`).
- `lux-engine/tests/stage_m1e.rs::geometry_edit_takes_the_fast_path`: a transform edit leaves `topo_version`, `pixel_remap == None`, `output_stats().compiled == 0`, the patch `Arc` and every per-pixel state carry unchanged.
- `lux-stage::incremental::tests::geometry_fast_path` (and the `incremental_equals_full` proptest).

## 6. PixelRemap identity rules

A pixel keeps its state across a compile **iff** its `(EmitterId, wire node)` exists in both tables. The rule is implemented in `lux_stage::remap::build_remap`. Doc comments on the module give the details, and proptests cover:

- Reordering emitters keeps every pixel.
- Hiding nodes drops only those nodes.
- Growing a string keeps the prefix and starts the tail fresh (`NO_SOURCE`).
- A removed emitter drops its pixels; an added emitter starts fresh.
- A model change keeps every surviving wire index ("same node number" semantics).

`remap.from` must equal the live table's `topo_version`. If a compile was discarded in between, the engine rebuilds the remap.

**Engine wiring (implemented):**

1. `lux_engine::remap::plan_pixel_remap` runs in `ShowCompiler` after the state plan and the grace-pool revive. When the live table's `topo_version` differs from the new one it takes `CompiledStage.remap` (or rebuilds it if `from`/`to` do not match the tables) and, for every `SLOT_PIXELS` state: a *carried* state (same key: count-preserving edits such as a reorder) is converted into a fresh buffer + job; a *fresh* state is paired with the previous state of the same `(instance, node, slot)`. Jobs carry `old_len = old pixels × elems`. `ShowSwap.pixel_remap` is set.
2. `render.rs` `apply_swap` calls `remap::run_jobs(&swap, &leftovers, &mut store)` right after `StateStore::install` (no allocation; a leftover of an unexpected length is skipped).
3. The `lux-graph` signature still mixes in the pixel count (`mix64(mix64(fp, elems), pixels)`); dropping that term is **flagged to M1d** but no longer required: the `(instance, node, slot)` pairing covers count changes. Tests: `lux-engine/tests/stage_m1e.rs` (reorder, hide nodes).

## 7. StageGpu upload contract and the canvas WGSL seam (for M1d)

### StageGpu

The full table is in the docs of `crates/lux-stage/src/gpu.rs`. Bind group 1 (layout v2, the
kernel ABI since the M1d merge; it replaces M1d's `px_pos`/`px_norm`/`px_topo`/`px_lens`
columns):

| binding | content |
|---|---|
| 0 | header uniform (96 B: counts, versions, bounds, `inv_extent`) |
| 1 | `array<vec4<f32>>` positions (`px_pos`, w = per-pixel random) |
| 2 | `array<vec4<u32>>` topology (`px_topo`) |
| 3 | `array<EmitterRange>` (96 B stride) |
| 4 | `array<StrandRange>` (32 B stride) |
| 5 | `array<u32>` strand list |
| 6 | `array<vec4<f32>>` derived lengths (`px_lens`: prop len, prop u, strand len, strand u) |
| 7 | `array<f32>` derived pixel u (`px_u`) |

The WGSL struct texts are `WGSL_STAGE_HEADER`, `WGSL_EMITTER_RANGE` and `WGSL_STRAND_RANGE`.
Bindings 6–7 depend on topology only and are computed on the CPU with the VM's own
`unit_coord`, so no per-pixel quotient runs on the GPU. `PosNorm` is evaluated in the kernel as
`lx_norm(p, bounds_min, inv_extent)` (a subtraction and a multiplication, bit-identical to the VM,
which uses the same `PixelTable::norm_span`).

Further rules:

- Per-pixel arrays are `padded_len` rows long (a multiple of 64).
- Empty arrays upload one zero element.
- Data is little-endian std430.
- The versioning constant is `STAGE_GPU_LAYOUT_VERSION = 2`. Codegen emits it as the WGSL constant `STAGE_LAYOUT_VERSION`, and `lux-render/tests/gpu_stage.rs` asserts that the two agree.

| Change | Plan | Buffers | Bind group |
|---|---|---|---|
| first upload / `topo_version` changed | `Full` | all eight | recreated (sizes may change) |
| `geom_version` changed only | `GeometryOnly` | header, pos, emitters | kept (sizes asserted equal; `StageGpuError::SizeChanged` otherwise) |
| neither | `Unchanged` | none | kept |

`lux_render::gpu::StageGpu` implements `StageGpuSink` on `GpuContext` (M1d-interfaces §11). The compiler owns it and calls it on the Compiler thread only, never on Render or Output. Uploads are all-or-nothing: one belt slot, one command buffer, one submit. Replaced sets and belts are retired through `GpuContext::retire`. The CPU path is `CpuStageMirror`. Tests check:

- byte offsets (`lux-stage` unit tests, and naga-reflected WGSL struct offsets against the packer in `gpu_stage.rs`);
- the three-write fast path, in place on the device (same buffers, same generation);
- a full upload with a new set on a topology change;
- rejection of a geometry upload with no base (`NoBase`) or the wrong size (`SizeChanged`);
- device bytes equal to `CpuStageMirror` after each step, read back from a real device (lavapipe in CI).

No GPU result is simulated anywhere.

### Canvas WGSL

For canvas slot `k`, `CanvasSamplingDesc` carries:

- `params: CanvasParams` (std140, 112 B: `m: mat4x4`, `a`, `b`, `bounds`)
- `size`
- `filter`
- `footprint`
- `edge`
- `wgsl`

`wgsl` defines:

- `canvas_{k}_project(p: vec3<f32>) -> vec3<f32>`, where `xy` = uv and `z` = 1 if valid.
- `canvas_{k}_unproject(uv: vec2<f32>) -> vec3<f32>`, for planar and polar projections only.

M1d's codegen (`lux_graph::wgsl::canvas`, wired at the merge) does three things:

1. Declares `@group(0) @binding(5) var<uniform> canvas_params: array<CanvasParams, N>` after `WGSL_PRELUDE` (`emit_canvas_module`; `CanvasTables` implements `CanvasEmitter`).
2. Concatenates each slot's text.
3. Validates the result with naga in its codegen tests (every kind, plus the projection kernels). `lux-stage` has no naga dependency.

The constants are embedded as exact bit patterns (`bitcast<f32>(…u)`) and multiplied (`INV_TAU`, `INV_PI`) rather than divided, and the polar inverse range-reduces its angle with `turn_angle` before `sin`/`cos` (WGSL bounds them only on `[−π, π]`). The CPU reference does the same. `lux-render/tests/gpu_canvas.rs` runs `emit_projection_kernel` on the device for all five kinds and checks project and unproject against the exact value, within bounds derived from the Precision contract.

Pixel kernels read the precomputed uv column (`CanvasSlotData.uv`, built with `project_cpu`) rather than calling `project`. The function exists for point-projecting effects. CPU and WGSL formulas are listed side by side in the module docs. Tests cover planar, perspective (behind-eye invalid), cylindrical wrap, error cases and a planar `unproject ∘ project` proptest.

Wired at the M1d/M1e merge (M1-plan §1.1).

## 8. AddressMap / R18 data flow

```
OutputPlan (CompiledShow.output, epoch e)
  └─ Control thread, first R18 request after swap e ──► AddressMap::build(plan, patch, len)  (cached by epoch)
        ├─ patch.lookup {pixel}                 → PixelAddr {controller, port, node, parts[1..2]}
        ├─ patch.find {controller, universe, ch} → pixel | null
        └─ patch.summary                         → [ControllerSummary]
```

Rules:

- Auto addresses are resolved in `compile_output_plan` (patch owner):
  - Pins are placed first.
  - `Auto` runs pack after the previous run, honouring `PortAlignment`, and skip universes claimed by pins.
- R18 wire types go in `crates/lux-api/src/patch.rs`. Add them to `for_each_type!` and regenerate with `LUX_UPDATE_GEN=1 cargo test -p lux-api --test generated`. Keep `apps/studio` typecheck and tests green.
- Proptests (patch owner):
  - `find(lookup(p)) == p` for every patched pixel part.
  - "auto never overlaps": random pins plus auto runs never produce two spans on the same universe/channel unless S0806 is raised for a pin/pin conflict.
  - C.2 golden address tables for the 09 examples.

## 9. Guardrail codes and fixes

| Code | Severity | Raised when | Fix buttons → `FixEdit`s → commands |
|---|---|---|---|
| S0806 | error | two runs write the same universe/channel (same or different controllers sending to the same receiver IP) | "Set all to Auto" → `SetStart{Auto}` for every pinned run involved → `StageCommand::SetStartAddress`; "Move later run to next free universe" → `SetStart{Pin{next free, 1}}` |
| S0807 | warn | a `Pin` leaves a gap of more than 8 universes after the previous run | "Set to Auto" → `SetStart{Auto}` |
| S0808 | error | `split_pixels` on a controller whose `controller_db` caps cannot reassemble split pixels | "Turn off split" → `Set{/stage/controllers/{c}/output/protocol/layout/split_pixels, false}` → `Command::Set` |
| S0809 | warn | a run pushes the port past 90 % of `max_pixels_per_port` | "Move to next free port" → `MoveRun{from, to: first port with room}` → `StageCommand::MoveRun` |
| S0810 | error | duplicate physical port index (was S0806 in M0) | none (the later port is dropped) |

The engine patch service submits a fix's edits as **one** undoable batch. The test obligation is that each fix, applied to its fixture, makes the code disappear on recompile.

## 10. Overlay path (identify and test pattern)

```
API output.test_pattern / output.identify (Control)
  → render_overlay::coverage(patch, target) → Arc<RenderOverlay>
  → ControlEvent / swap side-channel to Render (Arc handover; old → Graveyard)
Render tick: mixer → master frame → render_overlay::apply(overlay, now, frame)  (alloc-free)
  → colour pass / encode → Output
Panic (ControlEvent::Panic) or OutputOp::Blackout → RenderOverlayState::clear() on Render
```

- `apply` reuses `test_pattern::TestPatternOverlay::color`. Per-node patterns count from each span's start, so `coverage` emits one span per port run.
- The emergency identify path (`OutputCmd::Identify` on the Output thread) is independent and keeps working when Render is stalled.
- No limiter is added. `RenderOverlay.level` is a user-set multiplier.

`SafetyCaps.identify_max` defaults to 1.0 (100 %) by the user's decision: no brightness caps, though the value stays adjustable in `[0, 1]`, and `TestPatternOverlay.max` takes it. Do not add new caps.

Test obligation: an engine test where a test pattern is visible in the encoded frame on the next Render tick, and is gone on the tick after `Panic`, and also after `Blackout`.

## 11. Test obligations per owner

**stage**

- Per-model goldens: node 0, string/strand partition, native buffer for every new model.
- Bijection proptests: native cells are unique; strands partition the visible nodes.
- Panel tiling goldens.
- Canvas goldens: uv of fixtures for each projection.
- Buffer goldens: per-target `(x, y)` for the native, front and single bases and the transforms.
- Selection proptests:
  - `parse ∘ render` is the identity.
  - `resolve` agrees with a brute-force evaluator.
  - The cache gives the same results as no cache.
- Incremental equals full compile, bit for bit (proptest over random edit sequences).
- Remap proptests: already present for reorder, hide and grow; extend to model changes.
- Engine geometry-fast-path test (§5).
- Engine topology test: the gathered state survives an emitter reorder end to end.
- StageGpu layout tests: present. Device tests (`gpu_stage.rs`, `gpu_canvas.rs`) and engine GPU tests (`gpu_e2e.rs`: geometry edit and emitter reorder on the GPU backend): present.
- Import round-trip tests for xLights `.xmodel` and points.
- `zero_alloc` stays green with the remap gather enabled.

**patch**

- C.2 golden address tables.
- `find(lookup(p)) == p` and "auto never overlaps" proptests.
- `PortAlignment::Continue` goldens.
- Colour-order truth table (6 RGB + 24 RGBW orders): present.
- S0806–S0809 fixtures plus fix-applies-and-clears tests.
- `controller_db` entries, each with a VERIFY source.
- Overlay Render/panic/blackout engine test (§10).
- Colour: `Calibration::Gains`, `LookCurve::Gamma` and live `white_amount` goldens in `lux-color`.
- R18 dispatch tests and regenerated TS.

## 12. Deliberate deviations

| Spec | Says | Decision | Why |
|---|---|---|---|
| 09 C.5 vs M0 `patch.rs` | S0806 = address overlap | M0 duplicate-port code moved to S0810 | code collision; 09 is normative for S0806–S0809 |
| 03 §9.3 | kNN distances f16 | f32 | exact CPU/GPU agreement, simpler; ≤ 24 B per pixel extra |
| 03 §14 | imports run as jobs | `StageCommand::Import` is synchronous for inline data ≤ 1 MiB; larger data goes through an asset with the same handler | M1 file sizes; keeps undo atomic |
| 03 §16.1 | typed entity payloads | `Add*` payloads stay `serde_json::Value` | same rule as M1a (client-supplied ids, no parallel DTOs) |
| E13 / 04 §10.5 | test pattern as overlay | overlay applied on Render through `TestPatternOverlay::color`; emergency identify on Output | one pattern implementation, both paths |
| 09 C.5 | fixes are commands | fixes are `FixEdit` data in `lux-output`, converted by the engine | keeps `lux-output` free of `lux-commands` |
| 03 §17.1 | remap built by the stage compiler from the previous epoch | built against the compiler's previous result and re-validated against the live table by the engine | discarded compiles |
| 03 §6.3 | `SubPropId` in lux-core id kinds | local marker kinds in `lux-model::doc::stage_org` | avoids touching `lux-core` (cross-crate rule); move later if other crates need them |
| 03 §19.1 | `groups.json` / `canvases.json` | `groups.json` gains `groups`, `subprops`, `assemblies`; `stage/canvases.json` (`canvas_order`, `canvases`) and `stage/scenery.json` (`scenery`, `views`) are now Managed files (written when non-empty) | 03 §19 layout; scenery and views live with each other, not in `stage.json` |
| 03 §16.1 `NudgeTransform` | inverse `NudgeTransform{−delta}` | inverse `SetTransform` with the old transforms | undo must restore the document bit-exactly |
| 03 §16.1 `Mirror` | plane through the selection centre | centre = centre of the union of the props' world bounding boxes (visible nodes; origin for asset-backed models); result decomposed back into the parent frame (`x` scale sign flip for reflections) | geometry without assets is available on the Control thread |
| 03 §16.1 `FitCanvasToMembers` | freeze the current fit | freezes the step-3 (pre-aspect, pre-periodic) bounds, published as `CanvasSlotData.fit_bounds`, so the compiled canvas is unchanged | aspect/periodic handling re-applies identically |
| 03 §14 xLights imports | `Import{XlightsXmodel, XlightsRgbEffects, XlightsNetworks}` | rejected with a validation error; `Points` (CSV/JSON) is implemented | no xLights importer exists in this build |
| 01 §10.5 view | stage entity maps | new anchors `/stage/{assemblies,groups,subprops,canvases,scenery,views}/{id}` and `/stage/canvas_order` (generic `Set` with entity validation; `subprop.prop` is read-only) | `Set` restores and patches address them |
| §6 `run_jobs` | `run_jobs(&swap, &leftovers, &mut [StateObj])` | `run_jobs(&swap, &leftovers, &mut StateStore)`; `PixelRemapJob.old_len` added | the store holds `Option<StateObj>`; length guard |
| 09 C.2 vs M0 `Sequential` | (M0) a Sequential port continued in the previous port's universe | `PortAlignment::NewUniverse` (default) starts each Sequential port on a fresh universe after the highest used one; `Continue` packs at the next free pixel boundary | 09 C.2 is normative; the M0 golden `sequential_ports_start_on_fresh_universes` still holds |
| 09 C.2 | Auto never overlaps | Auto runs skip every claimed channel interval (pins and earlier runs); a pinned run, or the first run of an `Absolute` port, that overlaps is dropped (`RunStatus::Overlaps`) and raises S0806 | explicit addresses are the user's; Auto is ours to move |
| 09 C.5 S0806 across controllers | overlap is an error | cross-controller overlaps (same protocol + destination IP, or the same sACN multicast universe) raise S0806 but both devices keep sending | units are compiled per device; dropping would make the result depend on compile order |
| 04 §8 vs M0 E0401 | E0401 for overlapping Absolute ports | replaced by S0806 with fixes (`Set …/addressing "Sequential"` for Absolute ports, Pin → Auto for pins) | one code for one condition |
| 04 split pixels | split allowed anywhere | split only when every universe carries whole channels (Art-Net cpu even, no full-universe padding below 512); otherwise W0425 and no split | the receiver reassembles contiguous payloads only |
| 03 `PatchPort` | segments only | `PatchPort.runs: Box<[PatchRun]>` (run index, wire node, nodes, `StartAddress`) added by the patch owner | 04 needs run boundaries for `StartAddress` and per-run overlays |
| §10 overlay handover | `ControlEvent` side channel | dedicated Control → Render ring `RenderIo.overlays` (`RenderOverlayCmd`), `Retired::Overlay` back through the Graveyard; Render reads `OutputOverrides::blackout()` and clears on blackout; master planes are copied into a Control-preallocated scratch (`OverlayPlanes`) so the colour pass encodes the overridden frame | `ControlEvent` is `Copy`; nothing is allocated or dropped on Render |

## 13. Wave E integration (engine, API)

### Geometry fast path seam

* The compiler entry is `ShowCompiler::compile_dirty(doc, hz, epoch, Some(&dirty), cancel)`.
  `compile_with` is the same call with no dirt, so it is always a full compile.
* `compiler::run_job` passes the job's accumulated `DirtySet` only for `CompileReason::Edit`.
  `Full`, `ProjectSwitch` and `Reset` always compile in full.
* The fast path is taken when all of these hold:
  * `compile::is_geometry_only(dirty)`: the structural classes are exactly `STAGE`, and `stage.is_geometry_only()`;
  * no dirty graphs, controllers or arrangement;
  * a previous show exists, with the same render rate;
  * the stage compile kept `topo_version` and the patch `Arc`.
* On the fast path `ShowCompiler::geometry_swap` builds a `CompiledShow`:
  * with the previous epoch;
  * reusing the previous `graphs`, `instances`, `mixer`, `params` and `output_plan` `Arc`s;
  * with the new stage and a re-resolved layout.

  Diagnostics are the new stage diagnostics plus the stored non-stage diagnostics of the last full compile.
* `ShowSwap.geometry_only = true` marks such a swap.
  * `Engine::install` skips the output package, since the plan `Arc` is unchanged.
  * Render's `apply_swap` exchanges only the show `Arc` and the observation taps. It keeps the state store, slots, runtimes and mixer, and the epoch is unchanged.
* **Contract for M1d / graph nodes:** a node must not bake position-derived data (`pos`, kNN, canvas uv, bounds) at build time. It must read it from `RenderCtx.stage` each frame, because a geometry swap does not rebuild runtimes. A node that needs a derived cache must key it on `PixelTable.geom_version`.

### API (lux-api `patch.rs`, regenerated `apps/studio/src/gen/proto.ts`)

| Method | Permission | Request → result |
|---|---|---|
| `patch.lookup` | read | `PatchLookupParams{pixel}` → `PatchLookupResult{epoch, addr: PixelAddrInfo?}` |
| `patch.find` | read | `PatchFindParams{universe+channel` or `controller+byte}` → `PatchFindResult` |
| `patch.summary` | read | `PatchSummaryParams{controller?}` → `PatchSummaryResult` |
| `patch.guardrails` | read | → `PatchGuardrailsResult{epoch, guardrails: [{diagnostic, fixes: [{label, commands}]}]}` |
| `patch.fix` | doc.edit | `PatchFixParams{code, target?, fix, seq}` → `ApplyResult` (one undoable batch) |
| `output.test_pattern` | live.output | `TestPatternParams` → null |
| `output.identify` | live.output | `IdentifyParams` → null |

* `EngineStatus.overlays: ActiveOverlay[]` is optional in TypeScript and absent when empty.
* The engine side is `lux_engine::patch_service::PatchService`, which belongs to `backend::Core`. It:
  * caches the `AddressMap` per epoch;
  * rebuilds the prop-identify coverage when the patch or topology changes;
  * auto-stops identify at its deadline;
  * clears everything on the rising edge of blackout and on panic (`ControlHost::overlays_cleared`).

### Wave E deviations

| Spec | Says | Decision | Why |
|---|---|---|---|
| 03 K6 / 01 §7 | geometry fast path is a uniform update | a geometry swap keeps the epoch and every `Arc` except the stage | graph runtimes cannot be rebuilt without a graph compile, and Output activates packages only on a matching epoch |
| 09 C.6 prop identify | chase, then blink | `SolidW` on the prop's patched pixels at level 1, auto-off after `duration_s` | one Render overlay. The chase pattern is available through `output.test_pattern` |
| 04 §6 `identify_max` | 0.25 cap | default changed to 1.0 (100 %), still adjustable; saved values load unchanged. No new caps were added, and the Render overlay has no cap | the user's no-caps decision (M1d merge) |
