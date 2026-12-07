# 03 — Stage & Mapping

> **Status:** v0.1 draft. **Crate:** `lux-stage` (plus `lux-stage-import` as a feature-gated sub-crate for heavy parsers).
> **Agrees with:** `00-architecture.md` (spine) §2.4, §5.3, §6, §8, §12, §13, §14. Builds on `01-engine-runtime-api.md` (Document, Commands, DirtySet, CompiledShow, swap protocol) and `02-node-graph.md` (Pixel IR attributes, `PixelSet`, `SelectionKey`, `CanvasSlot`, `TopoColumns`, `PixelRemap`, `CanvasProjection::emit_wgsl`).
> Deviations from the spine are listed in §23 **Spine changes proposed** (now resolved: see `ERRATA-review-1.md`; accepted items are folded into the spine, SC-03-6 was rejected and replaced by `lux-stage::output_doc`).

This spec defines the **physical model of the show**: what pixels exist, where they are in space, how they are wired, how they are grouped and selected, how 2D content lands on them, how DMX fixtures and video surfaces fit in, and how all of this is imported from xLights/WLED/CSV/scans and exported again. It also defines the compiled, immutable, RT-readable products (`PixelTable`, `CanvasTables`, `BufferTables`, `PatchTable`, `ChannelTable`, `SurfacePlan`), bundled per epoch as one `CompiledStage` (published as `CompiledShow.stage`, 01 §7.4), and the algorithms that build them. It also hosts, in the module `lux-stage::output_doc`, the data-only output document types whose fields are specified by `04` (ERRATA E3).

---

## Table of contents

0. Summary of key decisions
1. Goals, non-goals, terminology
2. Crate and module map
3. Coordinate system and units
4. Document model (`Stage`)
5. Prop model catalogue and geometry generation
6. Node order, strings, strands, null nodes, wire layout
7. Groups, tags, sub-props, assemblies, selections (query language)
8. PixelTable: layout, compile algorithm, versions, remap
9. Render buffers (buffer styles) and topology columns
10. Canvases, projections and texture sampling
11. DMX fixtures (GDTF / OFL), cells and the ChannelTable
12. Controllers, ports and the PatchTable (with 04)
13. Surfaces (projectors / video / LED processors)
14. Importers
15. Exporters
16. Stage commands
17. Compile pipeline, incrementality, threads and real-time constraints
18. Diagnostics, error handling, live-show edge cases
19. Persistence (stage files)
20. Testing strategy
21. Milestone breakdown
22. Interfaces with other subsystems
23. Spine changes proposed
24. Open questions

---

## 0. Summary of key decisions

| # | Decision |
|---|---|
| K1 | **World space is right-handed, Y-up, metres**, +Z toward the audience ("front"). Every prop is generated in its own local frame (XY plane, facing +Z, centred) and placed with a `Transform3`. |
| K2 | A **node** is the addressable unit (one IC). A prop's **node order is its wire order**. Spatial position is a separate attribute of each node. Identity of a pixel across edits is `(EmitterId, node_index)`. |
| K3 | **PixelTable order = stage emitter order, then node order.** It is *not* sorted by controller/port. Within a prop, wire order makes nearly every port run a contiguous pixel range, so the output plan is a short list of `memcpy`-like runs anyway. Re-patching ports never changes the PixelTable (so it never resets effect state). |
| K4 | **Null/hidden nodes** exist at two levels: inside a prop (`hidden_nodes`: present on the wire, no position, always black, *not* in the PixelTable) and on a port (`null_pixels` before/after runs; 04 territory, declared here). |
| K5 | PixelTable is **SoA**, 16-byte-aligned columns, uploaded once per version to GPU storage buffers shared by all graph programs (02 bind group 1). Per-canvas UVs and per-buffer-style grid coordinates live in separate, lazily compiled tables keyed by the same index space. |
| K6 | Two versions: `TopologyVersion` (pixel count/identity/order changed → Frame size and per-pixel state remap) and `GeometryVersion` (positions/normals only → re-upload positions, recompute UVs and spatial selections; **no** graph recompile, **no** state remap). Dragging a prop in 3D is a geometry-only change. |
| K7 | **Selections are compile-rate**, expressed in a small query language, stored as an AST over IDs (rename-safe), resolved to a `PixelSet` (range list or bitset). |
| K8 | **Texture → pixel sampling** uses a per-pixel, per-canvas footprint computed from neighbour spacing in UV space. Filters: `Nearest`, `Bilinear`, `Mip` (trilinear by footprint), `Area` (footprint box via k×k taps on a pre-filtered mip). `Area` is the default for sparse props. |
| K9 | **xLights buffer styles** are reproduced as generic `BufferStyle`s over props *and* groups; each requested style compiles into a `BufferColumns` set (GridXY/GridSize per pixel). From M1 the default style per prop is always compiled (column set 0); M0 compiles no buffer sets (ERRATA E15). |
| K10 | **DMX fixtures:** colour-emitting cells (pixel bars, RGBW pars, LED heads) **join the PixelTable** as pixels with an `EmitterClass`. Non-colour attributes (dimmer, strobe, pan/tilt, zoom, gobo…) go into a separate **ChannelTable**. In M3–M5 their values are addressable parameters; an attribute plane on `Frame` is proposed for M6 (SC-03-4). |
| K11 | 03 owns the **Document shape** of controllers/ports (identity, transport endpoint, ports, addressing, runs, `enabled`, tags, discovery) and the **patch** (which pixel ranges feed which port, in which order, with nulls/reverse/grouping) → `PatchTable`. Everything protocol-, timing-, colour- and power-related is carried by 04's **embedded** `ControllerOutput`/`PortOutput` payloads. These are data-only types that live in `lux-stage::output_doc` with field specs owned by 04, so `lux-stage` never depends on `lux-output`/`lux-color` (ERRATA E3). 04 owns protocols, universes→bytes, IC encoding, colour pipeline and pacing. |
| K12 | **Surfaces** are video outputs with a source region (slice) from a surface canvas texture, mesh/bezier/corner-pin warp, masks and soft-edge blend; or **pixel-raster** outputs (LED processors / pixel-exact NDI) that place PixelTable pixels at exact output-raster coordinates. 03 compiles geometry (`SurfacePlan`); 04 owns sinks (display, NDI, Spout, Syphon). |
| K13 | **Importers are commands** (`StageCommand::Import`) that run their parse on a Worker, produce a deterministic `ImportPlan` (a list of ordinary stage commands), and apply it as one undoable batch. Partial failures yield per-entity diagnostics, never a half-applied import. |

---

## 1. Goals, non-goals, terminology

### 1.1 Goals

* Model every common pixel prop type (xLights parity for the "stock" models) with exact, deterministic node→position and node→buffer mappings.
* Compile stages up to **1,000,000 pixels** into RT-ready tables within the spine's edit latency budget (§17.5 targets).
* Make 2D content (textures, video, shaders) look correct on sparse, irregular, 3D pixel layouts (area sampling, seams, perspective).
* Treat DMX pixel fixtures as first-class pixels early (M3), leaving the door open for movers (M6).
* Projector/video outputs with production-grade warping, masking and edge-blending.
* Lossless-enough import from xLights and WLED so existing users can bring their shows over.
* Every stage edit is a `Command` (undoable, API/MCP accessible); no UI-only state.

### 1.2 Non-goals (for this spec)

* Protocol byte layouts, universes→packets, IC chip database contents, colour pipeline maths, power limiting (→ `04`). 03 *hosts* the data-only output payload types in `lux-stage::output_doc` and embeds them in controllers and ports; 04 specifies their fields and interprets them.
* Node graph semantics and evaluation (→ `02`). We provide attributes and tables.
* Studio UI layouts and interaction details for the prop editor (→ `07`); we define the commands and query surface it uses.
* Camera auto-mapping capture/solve algorithms (→ `08`); we define the import of results.
* FSEQ/xsq sequence import (→ `06`); we provide model-name mapping helpers.

### 1.3 Terminology

| Term | Meaning |
|---|---|
| **Emitter** | Anything that contributes pixels to the PixelTable: a `Prop` or a `Fixture`. `EmitterId = PropId \| FixtureId`. |
| **Node** | Smallest addressable unit (one pixel IC, one fixture cell). Has a wire index `n ∈ [0, node_count)`. |
| **Light / bulb** | A physical LED of a node. `lights_per_node ≥ 1` (e.g. 12 V strings with 3 LEDs per IC). Preview-only detail. |
| **Pixel** | A node that has a position and therefore an entry in the PixelTable. Hidden nodes are nodes but not pixels. |
| **String** | An electrically continuous chain fed from one data input. A prop has ≥ 1 strings; each string is patched to (part of) a controller port. |
| **Strand** | A *visual* line within a prop (a matrix row, a tree strand, a spinner arm, a polyline segment). A string may fold into several strands (`strands_per_string`). `StrandId` in Pixel IR refers to strands. |
| **Segment** | A polyline section between two vertices. Segments are strands unless merged. |
| **Render buffer / buffer style** | A 2D integer grid (`W × H`) onto which an emitter's (or group's) pixels are mapped for topology effects. |
| **Canvas** | A named 2D projection space (UV in [0,1]²) covering a selection of pixels; textures are sampled through it. |
| **Surface** | A video output region (display, NDI/Spout/Syphon sender, LED processor feed). |
| **Controller / Port** | A network or serial device and one of its outputs (pixel port or DMX universe). |
| **Patch** | The assignment of strings (node ranges) to ports, in order. |
| **Stage item order** | `Stage.emitter_order`: the order that defines PixelTable order and default listing order. |

---

## 2. Crate and module map

```
crates/lux-stage/
  src/
    lib.rs
    units.rs           // Length, Angle, unit parsing/formatting (m, cm, mm, ft, in, deg, rad)
    transform.rs       // Transform3, Euler/quaternion, matrix utils (glam)
    stage.rs           // Stage (Document part), StageSettings
    prop/
      mod.rs           // Prop, PropModel, ColorModel, PreviewStyle
      line.rs arc.rs circle.rs matrix.rs tree.rs star.rs spinner.rs icicles.rs
      window.rs wreath.rs candy_cane.rs polyline.rs custom_grid.rs cube.rs sphere.rs
      point_cloud.rs mesh.rs
      geometry.rs      // PropGeometry (generated), cache
    wiring.rs          // WireLayout, NodeRangeSet, matrix wiring maths
    group.rs           // Group, SubProp, Assembly, tags
    selection/         // query language: lexer, parser, AST, resolver, PixelSet
    pixel_table/       // PixelTable, compile, remap, kNN, adjacency
    buffer/            // BufferStyle, BufferColumns compile
    canvas/            // Canvas, CanvasProjection, CanvasTables, footprint, WGSL emit
    fixture/           // FixtureType (normalized), GDTF + OFL loaders, ChannelTable
    controller/        // Controller, Port, PortRun, PortAddressing, PatchTable compile
    output_doc/        // data-only output document types, field specs owned by 04 (ERRATA E3):
                       //   ControllerOutput, PortOutput, ProtocolSettings, UniverseLayout, ColorProfile, Calibration,
                       //   LookCurve, EncodeCurve, PowerModel, Psu, InjectionZone, SafetyCaps (+ IcRef, IcOverride, Grouping…)
                       //   depends only on lux-core and lux-ic; may be split into a tiny `lux-output-doc` crate
    surface/           // Surface, warp, masks, blend, raster maps, SurfacePlan
    command.rs         // StageCommand + handler
    compile.rs         // CompiledStage orchestration, incremental cache
    diag.rs            // StageDiag codes
crates/lux-stage-import/      // feature "import": quick-xml, csv, zip, gltf, tobj
    xlights/ wled/ csv_json/ scan/ gdtf/ ofl/ mesh/ export/
```

Dependencies: `lux-stage → lux-core, lux-model, lux-ic` (for `IcId`/`IcRef`), `glam`, `smallvec`, `imbl`, `rayon` (compile only, on the Worker pool), `wgpu` *only* behind feature `gpu` (GPU buffer creation for `StageRt`, done on the Compiler thread). No tokio. The `output_doc` module depends only on `lux-core` and `lux-ic`. Reverse edges: `lux-color → lux-stage` and `lux-output → lux-stage` (for `output_doc`, `PatchTable`, `ChannelTable`, `PixelTable`); **`lux-stage` never depends on `lux-color` or `lux-output`**, so there is no cycle (spine §13; replaces the rejected SC-03-6, ERRATA E3).

---

## 3. Coordinate system and units

| Aspect | Convention |
|---|---|
| Handedness / axes | Right-handed. **+X** = stage right as seen from the audience (audience left-to-right), **+Y** = up, **+Z** = toward the audience. Matches three.js defaults used by Studio (07). |
| Unit | **Metre** (`f32`) everywhere in the engine. UI displays m/cm/mm/ft/in per `StageSettings.display_units`. |
| Origin | User-defined; by convention the centre front of the stage floor (or house front door at ground level for residential displays). |
| Rotations | Stored as unit quaternion `[x,y,z,w]`. Commands accept Euler XYZ degrees (intrinsic, applied X then Y then Z) for convenience; conversion is in `transform.rs`. |
| Prop local frame | Generated geometry lies in the local XY plane, facing **+Z**, centred on the bounding-box centre of the nominal model (or at a documented anchor, see §5), sized in metres from model parameters. 3D models (tree 360, cube, sphere, point cloud, mesh) use local Y as their vertical axis. |
| Canvas UV | `u` right, `v` **up**, both in [0,1]. Texture texel lookup uses `tex_y = 1 − v` (wgpu texture origin is top-left). This flip happens in exactly one place (`canvas_sample_uv()` in the WGSL prelude and its CPU twin). |
| Render buffer grid | Integer `(x, y)`, origin **bottom-left**, `y` up (xLights convention). |
| Angles in models | Radians internally; params in degrees. 0° = +X, counter-clockwise when viewed from +Z. |

`Transform3`:

```rust
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, specta::Type, PartialEq)]
pub struct Transform3 {
    pub translation: [f32; 3],   // metres
    pub rotation: [f32; 4],      // unit quaternion (x, y, z, w)
    pub scale: [f32; 3],         // dimensionless, default [1,1,1]; non-uniform allowed; 0 rejected (|s| ≥ 1e-6)
}
impl Transform3 { pub fn matrix(&self) -> glam::Affine3A; pub fn normal_matrix(&self) -> glam::Mat3A; }
```

Invariant **U1:** every position written into the PixelTable is finite. Non-finite inputs (import, API) are rejected at command validation (L2) or, for generated geometry, turn the offending node into a hidden node with diagnostic `S0110`.

---

## 4. Document model (`Stage`)

```rust
// lux-stage::stage — part of lux-model::Document (01 §5.1: `pub stage: Stage`)
#[derive(Clone, DocNode)]
pub struct Stage {
    pub settings: StageSettings,
    pub props: IdMap<PropId, Prop>,
    pub fixtures: IdMap<FixtureId, Fixture>,
    pub fixture_types: IdMap<FixtureTypeId, FixtureTypeEntry>,   // parsed GDTF/OFL, referenced by asset
    pub emitter_order: imbl::Vector<EmitterId>,                  // defines PixelTable order (K3)
    pub assemblies: IdMap<AssemblyId, Assembly>,                 // transform hierarchy nodes
    pub groups: IdMap<GroupId, Group>,
    pub subprops: IdMap<SubPropId, SubProp>,
    pub selections: IdMap<SelectionId, NamedSelection>,          // saved queries
    pub canvases: IdMap<CanvasId, Canvas>,
    pub canvas_order: imbl::Vector<CanvasId>,
    pub surfaces: IdMap<SurfaceId, Surface>,
    pub controllers: IdMap<ControllerId, Controller>,
    pub controller_order: imbl::Vector<ControllerId>,
    pub color_profiles: IdMap<ColorProfileId, ColorProfile>,     // output_doc type, fields owned by 04 (§5); referenced by ControllerOutput/PortOutput
    pub power: PowerModel,                                       // output_doc type, fields owned by 04 (§6): PSUs, injection zones, caps
    pub scenery: IdMap<SceneryId, Scenery>,                      // non-emitting previs objects (house mesh, photo backdrop)
    pub views: IdMap<ViewId, View>,                              // camera bookmarks (07 uses; engine uses for "per preview" canvases)
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub enum EmitterId { Prop(PropId), Fixture(FixtureId) }

pub struct StageSettings {
    pub display_units: DisplayUnits,              // Metric | Imperial
    pub default_canvas: Option<CanvasId>,         // graph default when neither graph nor track names one (02 §4.1)
    pub default_projection_filter: ProjFilter,    // Area
    pub knn_k: u8,                                // 0..=8, default 6; 0 disables kNN table
    pub floor_y: f32,                             // metres, preview only
    pub max_pixels: u32,                          // soft limit, default 2_000_000 (validation warning above, error above 2× )
}
```

### 4.1 Prop

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type, DocNode)]
pub struct Prop {
    pub id: PropId,
    pub name: String,                     // unique among props (case-insensitive), ≤ 128 chars
    pub model: PropModel,                 // §5
    pub transform: Transform3,
    pub parent: Option<AssemblyId>,
    pub color_model: ColorModel,          // what the pixels physically emit
    pub lights_per_node: u16,             // ≥ 1, preview + power estimate (04)
    pub reverse: bool,                    // flips wire order: node n ↔ node (count-1-n) (see §6.4)
    pub hidden_nodes: NodeRangeSet,       // nodes on the wire without a position (K4)
    pub buffer_style: BufferStyle,        // default render buffer (§9)
    pub tags: SmallVec<[Tag; 4]>,
    pub enabled: bool,                    // false → pixels removed from PixelTable (topology change) — see §18 for live use
    pub locked: bool,                     // editor lock (rejects transform/model commands unless `force`)
    pub preview: PreviewStyle,            // bulb size (m), shape, render-as-light, label
    pub origin: Option<ImportOrigin>,     // e.g. xLights model name + raw attrs (round trip), WLED segment
    pub notes: String,
}

#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
pub enum ColorModel {
    Rgb,                                  // default; channel order lives on the port/IC (04)
    Rgbw { white: WhiteSpec },            // white CCT/xy for extraction (04)
    Rgbww { warm: WhiteSpec, cool: WhiteSpec },
    Single { color: [f32; 3] },           // single-colour channel (mono strip, "dumb" coloured string): 1 ch/node
    Custom(EmitterClassId),               // fixture-like emitter sets (amber, UV, lime…)
}
pub struct WhiteSpec { pub cct_k: Option<f32>, pub xy: Option<[f32; 2]> }

pub struct NodeRangeSet(pub SmallVec<[Range<u32>; 2]>);   // sorted, non-overlapping, merged
pub struct Tag(pub CompactString);                          // lowercase, [a-z0-9_\-/.]+, '/' = hierarchy
```

### 4.2 Assemblies

An `Assembly` is a transform node grouping emitters that move together ("garage", "mega-tree + topper"). It contributes only a transform; it does **not** define a selection (use groups for that) — but `assembly:` is available in queries.

```rust
pub struct Assembly { pub id: AssemblyId, pub name: String, pub transform: Transform3, pub parent: Option<AssemblyId> }
```
World matrix of a prop = `assembly_chain(parent) * prop.transform`. Cycles rejected at L2. Max depth 16.

### 4.3 Scenery and views

```rust
pub struct Scenery { pub id: SceneryId, pub name: String, pub kind: SceneryKind, pub transform: Transform3, pub opacity: f32 }
pub enum SceneryKind { Mesh { asset: AssetId }, Image { asset: AssetId, size_m: [f32; 2] }, Floor { size_m: [f32; 2] } }
pub struct View { pub id: ViewId, pub name: String, pub camera: CameraSpec }
pub enum CameraSpec {
    Ortho { eye: [f32;3], target: [f32;3], up: [f32;3], height_m: f32 },
    Perspective { eye: [f32;3], target: [f32;3], up: [f32;3], fov_y_deg: f32 },
}
```

Scenery never produces pixels. It is used by Studio previs and as a target for mesh-sampled props (§5.17).

---

## 5. Prop model catalogue and geometry generation

### 5.1 Common output: `PropGeometry`

Every model generator is a **pure function** `generate(&ModelParams) -> Result<PropGeometry, ModelError>`; it never reads the Document. Results are cached by `hash(model params, hidden_nodes, reverse)` in a `GeometryCache` (LRU, 512 MB cap) owned by the Compiler.

```rust
pub struct PropGeometry {
    pub node_count: u32,                       // wire nodes (including hidden)
    pub strings: SmallVec<[StringSpan; 4]>,    // wire ranges per string, in wire order, cover [0,node_count)
    pub local_pos: Box<[[f32; 3]]>,            // len = node_count; NaN for hidden nodes (generator- or user-hidden)
    pub local_normal: Option<Box<[[f32; 3]]>>, // facing direction (default +Z for planar models)
    pub strands: Box<[StrandSpan]>,            // visual strands; each node belongs to exactly one strand
    pub native: NativeBuffer,                  // default buffer: W, H and node → (x,y)
    pub light_offsets: Option<Box<[[f32;3]]>>, // per-light offsets for lights_per_node > 1 (preview only)
    pub anchor: [f32; 3],                      // local anchor used by Studio gizmos
    pub nominal_bounds: Aabb,                  // local
}
pub struct StringSpan { pub first_node: u32, pub len: u32 }
pub struct StrandSpan { pub nodes: StrandNodes, pub closed: bool /* ring: neighbour wraps */ }
pub enum StrandNodes { Range { first: u32, len: u32, step: i8 /* +1 or -1 */ }, List(Box<[u32]>) }
pub struct NativeBuffer { pub w: u32, pub h: u32, pub xy: Box<[[u32; 2]]> /* per node; u32::MAX for hidden */ }
```

Invariants for every generator (property-tested, §20.3):

| ID | Invariant |
|---|---|
| G1 | `local_pos.len() == node_count == native.xy.len()` |
| G2 | `strings` partition `[0, node_count)` in order |
| G3 | every non-hidden node belongs to exactly one strand; strand node lists are in visual order |
| G4 | native buffer coords are within `[0,w)×[0,h)`; for "stock" grids (matrix, tree, spinner) the map node→(x,y) is injective |
| G5 | all non-hidden positions finite; bounds contain them |
| G6 | deterministic: same params → bit-identical output on all platforms (no fast-math; trig via `libm` for cross-platform determinism) |

### 5.2 Model enum

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
#[serde(tag = "type")]
pub enum PropModel {
    Line(LineParams), Arc(ArcParams), Circle(CircleParams), Matrix(MatrixParams),
    Tree(TreeParams), Star(StarParams), Spinner(SpinnerParams), Icicles(IciclesParams),
    WindowFrame(WindowFrameParams), Wreath(WreathParams), CandyCane(CandyCaneParams),
    Polyline(PolylineParams), CustomGrid(CustomGridParams), Cube(CubeParams), Sphere(SphereParams),
    PointCloud(PointCloudParams), Mesh(MeshPropParams),
}
```

Common sub-structures:

```rust
pub struct StringLayout {                 // shared by "N strings × nodes per string" models
    pub strings: u32,                     // ≥ 1
    pub nodes_per_string: u32,            // ≥ 1
    pub strands_per_string: u32,          // ≥ 1, must divide nodes_per_string (else S0102)
}
pub enum Corner { BottomLeft, BottomRight, TopLeft, TopRight }
pub enum Spacing { Centers, Endpoints }   // Centers: first node at s/2 (physical strips); Endpoints: first/last node at ends
pub enum Winding { Ccw, Cw }
```

### 5.3 Line

| Param | Type | Default | Notes |
|---|---|---|---|
| `nodes` | u32 | 50 | total nodes |
| `strings` | u32 | 1 | equal split (remainder on last string) |
| `length_m` | f32 | 1.0 | |
| `spacing` | Spacing | Centers | |

Local: from `(-L/2, 0, 0)` to `(+L/2, 0, 0)`. `x_i = -L/2 + L·(i+0.5)/N` (Centers) or `-L/2 + L·i/(N-1)` (Endpoints, N=1 → 0). One strand per string. Native buffer `W=N, H=1`, `xy = (i, 0)`.

### 5.4 Arc ("Arches")

| Param | Default | Notes |
|---|---|---|
| `arches` | 1 | count of identical arches placed side by side |
| `nodes_per_arch` | 50 | |
| `arc_deg` | 180 | 1..=360 |
| `width_m`, `height_m` | 2.0, 1.0 | each arch is an elliptical arc scaled to this box (circle when `height = width/2` and `arc = 180`) |
| `gap_m` | 0.2 | between arches |
| `spacing` | Centers | |
| `layers` | 1 | concentric arcs per arch (xLights "layered arches"; VERIFY xLights semantics) |

Node `i` of arch `a`: `t = (i+0.5)/N` (Centers), `θ = π/2 + arc/2 − t·arc` (starts at left foot for a 180° arc and runs clockwise over the top), `p = (cx_a + (w/2)cosθ, (h)·sinθ' , 0)` where for arcs ≤ 180° the ellipse is vertically scaled so the arc's apex reaches `height_m` and the feet are at y = 0. Each arch is one strand and one string. Native buffer `W = nodes_per_arch, H = arches`.

### 5.5 Circle / Ring

| Param | Default | Notes |
|---|---|---|
| `rings` | `[50]` | node counts from outermost to innermost |
| `outer_diameter_m` | 1.0 | |
| `inner_ratio` | 0.3 | innermost ring radius / outer radius (rings evenly spaced in radius) |
| `start_angle_deg` | 90 | 90 = top |
| `winding` | Cw | |
| `inside_out` | false | wire starts at the innermost ring |
| `spacing` | Centers | Endpoints means the last node sits at `start + 360°·(N-1)/N` anyway (closed ring); Centers offsets by half a step |

Ring `r` is a closed strand (`closed = true`, neighbours wrap). Native buffer `W = max(rings)`, `H = rings.len()`; for rings shorter than W, `x = round(i · W / N_r)` (xLights-like distribution, collisions impossible because `N_r ≤ W`). Wreath (§5.11) is a Circle preset.

### 5.6 Matrix (with wiring patterns)

| Param | Type | Default | Notes |
|---|---|---|---|
| `layout` | StringLayout | 16 × 50 × 1 | xLights: parm1 = strings, parm2 = nodes/string, parm3 = strands/string |
| `orientation` | `Horizontal \| Vertical` | Horizontal | strands are rows (Horizontal) or columns (Vertical) |
| `start` | Corner | BottomLeft | corner where node 0 is |
| `zigzag` | bool | true | serpentine: every other strand reverses |
| `size_m` | [f32;2] | derived | default: `W·pitch, H·pitch` with `pitch_m = 0.0333` |
| `pitch_m` | Option<[f32;2]> | None | if set, overrides size |
| `panels` | Option<PanelTiling> | None | tiled matrices built from identical panels (see below) |
| `flat` | bool | true | (reserved) |

Derived grid: `S = strings · strands_per_string` strands, `L = nodes_per_string / strands_per_string` nodes per strand. Horizontal: `W = L, H = S`; Vertical: `W = S, H = L`.

```text
fn matrix_xy(n, p) -> (x, y):                // n = wire node index
    s = n / L ; k = n % L                    // strand index, index along strand
    if p.zigzag and s % 2 == 1: k = L - 1 - k
    (x, y) = if p.orientation == Horizontal { (k, s) } else { (s, k) }
    // base case above = start BottomLeft, first strand runs +x (horizontal) or +y (vertical)
    if p.start in {BottomRight, TopRight}: x = W - 1 - x
    if p.start in {TopLeft, TopRight}:     y = H - 1 - y
    return (x, y)
pos(n) = ( (x + 0.5)/W − 0.5) · size.x,  ((y + 0.5)/H − 0.5) · size.y,  0 )
```

Strand `s` = nodes `[s·L, (s+1)·L)` with step +1 (wire order); its *visual* order is wire order. Native buffer = `(x, y)` above. The map is a bijection (property test).

**Panel tiling** (P10/P5 panels, WLED multi-panel matrices):

```rust
pub struct PanelTiling {
    pub panels_x: u32, pub panels_y: u32,          // panel grid
    pub panel: MatrixWiring,                       // per-panel wiring (orientation/start/zigzag, panel W×H)
    pub chain: MatrixWiring,                       // panel chain order over the panel grid (same maths, units = panels)
    pub per_panel_rotation: Option<Box<[u8]>>,     // 0..3 quarter turns per panel in chain order (irregular installs)
}
```
`node n → panel index q = n / (pw·ph), local m = n % (pw·ph)`; `(px,py) = matrix_xy(q, chain)`, `(lx,ly) = rotate(matrix_xy(m, panel), rot[q])`; global `(px·pw + lx, py·ph + ly)`. Strands = panel rows (or columns) within each panel.

### 5.7 Tree (360 / flat / ribbon)

| Param | Default | Notes |
|---|---|---|
| `layout` | 16 × 50 × 1 | strings × nodes/string × strands/string (xLights parm1/2/3) |
| `kind` | `Round360` | `Round360 \| Flat \| Ribbon` (Ribbon: VERIFY xLights geometry) |
| `height_m` | 3.0 | |
| `base_diameter_m` | 2.0 | |
| `top_ratio` | 0.0 | top radius / base radius (0 = cone apex) — xLights "bottom/top ratio" is the inverse quantity; importer converts (VERIFY) |
| `degrees` | 360 | angular coverage (e.g. 180 for a half tree against a wall) |
| `rotation_deg` | 0 | rotates first strand |
| `spiral_turns` | 0.0 | each strand twists this many full turns bottom → top |
| `start` | Bottom | `Bottom \| Top`: where strand 0's first node is |
| `zigzag` | true | alternating strand direction |
| `winding` | Ccw | strand order around the tree viewed from above |

```text
S = strings·strands_per_string, L = nodes_per_string / strands_per_string
for node n: s = n / L, k = n % L
  up = (start == Bottom) XOR (zigzag and s odd)        // does this strand run upward?
  t  = (k + 0.5)/L ; if !up: t = 1 − t                  // 0 at bottom, 1 at top
  φ0 = rotation + dir · degrees · (s + 0.5)/S           // dir = +1 CCW / −1 CW (around +Y, seen from above)
       (for degrees == 360 use s/S so strands are evenly spaced around)
  φ  = φ0 + dir · 2π · spiral_turns · t
  r  = lerp(R_base, R_base·top_ratio, t)
  Round360: pos = ( r·sin φ, t·H − H/2, r·cos φ )       // φ = 0 faces +Z (audience)
  Flat:     pos = ( r·sin(φ_flat), t·H − H/2, 0 ) with φ_flat mapped linearly from [-90°, +90°]
native: x = s, y = round(t·L − 0.5) → strands are columns; W = S, H = L
```
Each strand is a strand; `normal = normalize(sin φ, 0, cos φ)` for Round360.

### 5.8 Star

| Param | Default | Notes |
|---|---|---|
| `points` | 5 | ≥ 2 |
| `nodes` | 100 | per layer, along the outline |
| `layers` | `[1.0]` | relative sizes of concentric stars, outer first; nodes per layer: `layer_nodes: Option<Vec<u32>>` |
| `outer_diameter_m` | 1.0 | |
| `inner_ratio` | 0.382 | inner vertex radius / outer radius (≈ regular pentagram) |
| `start` | `TopOuter` | `TopOuter \| BottomOuter \| TopInnerLeft …` (xLights "Starting Location", VERIFY list); expressed internally as a start vertex index + `winding` |
| `winding` | Cw | |

Outline = closed polygon of `2·points` vertices alternating outer/inner radius. Nodes are spaced by **arc length** along the outline starting at the start vertex (Centers spacing). Each layer is one closed strand. Native buffer: positions rasterized per "Per Preview" rules (§9.3) at `W = H = ceil(sqrt(nodes)·2)`; xLights' star buffer is VERIFY — we only guarantee our own stable mapping.

### 5.9 Spinner

| Param | Default | Notes |
|---|---|---|
| `layout` | 1 × 60 × 6 | strings × nodes/string × arms per string |
| `diameter_m` | 1.0 | |
| `hollow` | 0.2 | inner radius fraction (arms start here) |
| `arc_deg` | 360 | angular coverage of all arms |
| `start_angle_deg` | 90 | |
| `zigzag` | false | alternate arms run inward |
| `winding` | Cw | |

Arm `a` of all arms `A = strings·arms`: angle `θ_a = start − dir·arc·a/A` (for 360°) ; node along arm `t = (k+0.5)/L`, `r = lerp(hollow·R, R, t)` (reversed on odd arms with zigzag). Native: `W = A` (columns = arms), `H = L`.

### 5.10 Icicles

| Param | Default | Notes |
|---|---|---|
| `strings` | 1 | |
| `nodes_per_string` | 100 | |
| `drop_pattern` | `[3,4,5,4]` | node counts per drop, cycled |
| `width_m` | 3.0 | horizontal span of one string |
| `max_drop_m` | 0.4 | length of the longest drop |
| `drop_path` | `DownUp` | `DownUp`: each drop is wired down and back up (2·d nodes); `DownOnly`: wired down, data jumps back to the top (d nodes) — VERIFY which xLights uses (believed `DownOnly` semantics where pattern counts nodes per drop) |
| `drop_spacing_m` | derived | horizontal distance between drops |

Each drop is a strand. Native buffer: `W = number of drops`, `H = max(drop_pattern)`; `y = H − 1 − depth` (top row = top of drops), so buffer "falling" effects run downward.

### 5.11 Window frame, wreath, candy cane

* **WindowFrame**: `top`, `sides`, `bottom` node counts, `width_m`, `height_m`, `start: Corner`, `winding`. Path: rectangle perimeter starting at `start`, `winding` direction; four strands (top, right, bottom, left) in path order. Native buffer: perimeter laid into a `W = top.max(bottom)` × `H = sides` grid along its border (like xLights; VERIFY).
* **Wreath**: alias for `Circle` with one ring, `start_angle = 90`, stored as `Wreath(CircleParams)` so the importer/exporter round trips the model type.
* **CandyCane**: `canes`, `nodes_per_cane`, `height_m`, `hook_ratio` (hook width / height), `reverse_hook`, `gap_m`. Shaft is a line, hook a half-circle; nodes spaced by arc length along the path; one strand per cane; native `W = nodes_per_cane, H = canes`.

### 5.12 Polyline

```rust
pub struct PolylineParams {
    pub vertices: Vec<PolyVertex>,            // local coordinates, metres (z allowed: 3D polylines)
    pub node_assignment: NodeAssignment,
    pub corner_nodes: CornerMode,             // Shared (one node exactly at corner) | None | Both
    pub strings: Vec<u32>,                    // optional string split (node counts); default one string
}
pub struct PolyVertex { pub p: [f32; 3], pub handle_in: Option<[f32;3]>, pub handle_out: Option<[f32;3]>, pub break_after: bool /* segment after this vertex has no nodes (data jumps) */ }
pub enum NodeAssignment {
    Total { nodes: u32 },                     // spaced uniformly by arc length over all lit segments
    PerSegment { nodes: Vec<u32> },           // exact count per segment (xLights "individual segments")
    Pitch { pitch_m: f32 },                   // count derived from length
}
```
Algorithm: flatten Bézier segments to polylines with an adaptive tolerance of 0.5 mm (de Casteljau subdivision until flatness < tol), compute cumulative arc length, place nodes at `s_i = (i+0.5)·L/N` per segment (or per whole line), interpolate. Each lit segment is a strand. Native buffer: `W = node_count, H = 1` (polylines are linear props).

### 5.13 Custom grid (xLights-style numbered grid)

```rust
pub struct CustomGridParams {
    pub width: u32, pub height: u32, pub depth: u32,      // depth ≥ 1 (layers)
    pub cells: GridCells,                                 // node number (1-based) per cell, 0 = empty
    pub cell_size_m: [f32; 3],                            // physical cell pitch (x, y, layer z)
    pub node_count: Option<u32>,                          // default: max number in grid
    pub strings: Vec<u32>,                                // optional string split
    pub strand_hint: Option<Vec<u32>>,                    // optional strand lengths in node order; default: one strand
}
pub enum GridCells { Dense(Box<[u32]>) /* depth×height×width, row 0 = TOP (xLights text order) */, Sparse(Box<[(u32 /*x*/, u32 /*y*/, u32 /*z*/, u32 /*node*/)]>) }
```

Rules:
* Grid row 0 is the **top** row (matches xLights `CustomModel` text order); the generator converts to bottom-left buffer coordinates `y_buf = height − 1 − row`.
* A node number that appears in **multiple cells**: primary cell = first in (layer, row, column) order. Position = centroid of all its cells; native buffer coord = primary cell; other cells are recorded in `PropGeometry.light_offsets` for preview. (Decision; xLights renders duplicates as additional bulbs of the same node — VERIFY.)
* Numbers in `1..=node_count` absent from the grid become **hidden nodes** (on the wire, no position).
* Numbers > `node_count` → `S0104` error for the prop (prop renders nothing, other props unaffected).
* Native buffer = the grid itself (W = width, H = height; layers flattened with `x += layer·width` — documented choice).
* Memory: `Dense` up to 4 M cells; larger grids must be `Sparse`.

### 5.14 Cube (3D matrix)

`width × height × depth` nodes, `strings`, wiring `{ strand_axis: X|Y|Z, layer_axis: X|Y|Z, start: Corner3, zigzag_strands, zigzag_layers }`, pitch per axis. Same algorithm as matrix with a third coordinate. Native buffer: layers side by side horizontally (`W = w·d`, `H = h`), mirroring the "layers as columns" convention of custom grids.

### 5.15 Sphere

`rings` (latitude bands) each with `nodes` (list or constant), `diameter_m`, `start: Top|Bottom`, `winding`, `zigzag`. Ring `j` latitude `λ_j = π/2 − π·(j+0.5)/R`; nodes evenly in longitude. Normal = position direction. Native buffer: `W = max ring nodes`, `H = R` (like Circle).

### 5.16 Point cloud

```rust
pub struct PointCloudParams {
    pub points: PointData,                    // per node (wire order): position or None (unknown → hidden)
    pub normals: Option<PointNormals>,
    pub strands: Option<Vec<u32>>,            // strand lengths in node order; default: auto (§5.16.1)
    pub strings: Vec<u32>,
    pub native: PointNative,                  // ProjectFront { cell_m } | Index (W=N,H=1) | Explicit(Box<[[u32;2]]>)
    pub provenance: PointProvenance,          // Manual | Csv | Scan { scan_id, per-point confidence } | Interpolated mask
}
pub enum PointData { Inline(Box<[Option<[f32; 3]>]>) /* ≤ 4096 points */, Asset(AssetId) /* .lxpts binary, §19 */ }
```

**5.16.1 Auto strands:** consecutive nodes whose spacing jumps by more than `3 × median spacing` start a new strand (detects separate runs of a single string). Users can override.

### 5.17 Imported mesh props

```rust
pub struct MeshPropParams {
    pub asset: AssetId,                       // glTF 2.0 (.glb/.gltf), OBJ, PLY
    pub mesh_index: u32,                      // for multi-mesh files
    pub mode: MeshPixelMode,
    pub unit_scale: f32,                      // file units → metres (glTF is metres by definition; OBJ/PLY unitless)
}
pub enum MeshPixelMode {
    /// Each vertex (deduplicated by position within 0.1 mm) is a node.
    Vertices { order: VertexOrder },          // FileOrder | Path(Vec<u32> vertex indices) | NearestNeighbourChain{ start: u32 }
    /// Pixels are sampled on the surface at a pitch (e.g. LED-tape-wrapped sculpture, LED mesh skin).
    SurfaceSampled { pitch_m: f32, order: SampledOrder /* UvScanlines{zigzag} | AxisScanlines{axis, zigzag} */ },
    /// Polyline extracted from mesh edges marked as "wire" (glTF extras / OBJ `l` elements).
    Lines,
}
```
Mesh UVs (if present) are exported as a per-prop **custom UV** usable by `CustomUv` canvases (§10.2.6). Mesh parsing runs on a Worker; the result (`PropGeometry`) is cached by `(asset hash, params)`.

### 5.18 Model parameter validation (L2/L3)

| Check | Policy |
|---|---|
| Counts (`nodes`, `strings`, …) | `1 ..= 1_048_576` per prop; total stage ≤ `max_pixels·2` (hard) |
| `strands_per_string` divides `nodes_per_string` | reject (`S0102`) — UI offers nearest valid value |
| Dimensions | `> 0`, finite, ≤ 10 km |
| Angles | clamped to valid range (L3 clamp + warning) |
| Duplicate prop name | reject (`S0101`); importers auto-suffix ` (2)` |

---

## 6. Node order, strings, strands, null nodes, wire layout

### 6.1 Wire layout

The **wire layout** of an emitter is the mapping from wire node index to "pixel or gap":

```rust
pub struct WireLayout {
    pub node_count: u32,
    pub runs: SmallVec<[WireRun; 4]>,   // sorted by wire_first; gaps between runs are hidden nodes
}
pub struct WireRun { pub wire_first: u32, pub len: u32, pub pixel_first: u32 /* global PixelTable index */ }
```

Produced during PixelTable compile (§8.3) per emitter; consumed by `PatchTable` compile (§12.4) to turn "string `k` of prop P → port" into pixel ranges plus zero-filled gaps.

### 6.2 Strings vs strands — worked example

A 16-string, 100-nodes-per-string matrix with 2 strands per string (each string folds once) has 32 strands of 50 nodes. Strings drive the patch (16 port runs); strands drive topology effects (32 rows). `strands_per_string` therefore changes geometry *and* strands but never the patch.

### 6.3 Null / hidden nodes

| Level | Where declared | In PixelTable? | On wire? | Owner |
|---|---|---|---|---|
| Prop hidden node | `Prop.hidden_nodes`, custom-grid holes, unknown scan points | no | yes (bytes are 0) | 03 |
| Port start/end nulls | `Port.null_pixels_start/end` (sacrificial "null pixel" boosters at the start of long cable runs) | no | yes (bytes are 0) | declared 03, encoded 04 |
| Inter-prop gap | `PortRun::Gap { nodes }` | no | yes | 03 |

All three are zero bytes on the wire after the colour pipeline (04 must not apply e.g. a "minimum brightness" offset to gaps; VERIFY with 04's dithering — dithering must also skip gaps).

### 6.4 `reverse`

`Prop.reverse = true` reverses the wire order *only*: wire node `n` drives what was geometrically node `count-1-n`. Implementation: geometry is generated unreversed; the PixelTable compile emits pixels in reversed generated order so that PixelTable order remains wire order (K3); `prop_local` = **wire** index after reversal. Strand visual order is preserved (strands still run in their geometric direction; their `step` becomes −1 if needed). Pixel identity for remap uses the wire index, so toggling `reverse` is a topology change that remaps by identity — the effect visually "flips" (intended: the physical pixels now carry different content).

### 6.5 Lights per node

`lights_per_node` affects preview (draw L bulbs at `light_offsets`, default: spaced along strand direction at `pitch/L`) and power estimation (04: current per node × L). It never changes the PixelTable.

---

## 7. Groups, tags, sub-props, assemblies, selections

### 7.1 Groups

```rust
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub members: Vec<GroupMember>,        // ordered (order matters for group buffer styles)
    pub buffer_style: GroupBufferStyle,   // §9.4
    pub tags: SmallVec<[Tag; 4]>,
    pub origin: Option<ImportOrigin>,
}
pub enum GroupMember { Prop(PropId), Fixture(FixtureId), SubProp(SubPropId), Group(GroupId) }
```
* Nested groups allowed; cycles rejected at L2 (`S0201`). Max nesting depth 16.
* A pixel may be in many groups. Groups never change the PixelTable.
* Deleting a prop removes it from groups; the inverse restores membership at the same indices.

### 7.2 Sub-props (xLights "submodels")

```rust
pub struct SubProp {
    pub id: SubPropId, pub name: String, pub parent: EmitterId,
    pub nodes: SubPropNodes,
    pub buffer: SubPropBuffer,            // Ranges: each line is a buffer row | Grid: keep parent native coords cropped
}
pub enum SubPropNodes {
    Lines(Vec<NodeRangeSet>),             // xLights "ranges" submodel: each line = one row of the sub-buffer (VERIFY)
    Subbuffer { x0: f32, y0: f32, x1: f32, y1: f32 },  // fractional rectangle of parent native buffer
}
```
Sub-props are selections with their own buffer; they never own pixels.

### 7.3 Tags

Free-form, hierarchical with `/` (`roof/front`, `color/warm`). Query `tag:roof` matches `roof` and `roof/*`. Tags live on props, fixtures, groups (a group tag applies to its members transitively for queries), canvases and surfaces (for organisation only).

### 7.4 Selection query language

Selections appear as `Selection` ports and params (02 §5.2, structural) and as track scopes (05). Grammar (EBNF):

```
expr      = union ;
union     = diff { "|" diff } ;
diff      = inter { "-" inter } ;
inter     = unary { "&" unary } ;
unary     = "!" unary | primary ;
primary   = "(" expr ")" | atom [ slice ] ;
atom      = "all" | "none"
          | "prop:" name | "fixture:" name | "group:" name | "sub:" name | "tag:" tagpat
          | "assembly:" name | "type:" modeltype | "canvas:" name | "sel:" name
          | "controller:" name [ "/" portnum ] | "strand:" int
          | "region:" region | "id:" ulid ;
slice     = "[" sliceitem { "," sliceitem } "]" ;        (* applies to node index within each emitter *)
sliceitem = int | int ".." int | "every(" int "," int ")" | "strand(" int [ ".." int ] ")" ;
region    = "box(" num "," num "," num "," num "," num "," num ")"     (* min xyz, max xyz, metres *)
          | "sphere(" num "," num "," num "," num ")"                  (* centre, radius *)
          | "halfspace(" num "," num "," num "," num ")"               (* n·p ≥ d *)
          | "uvrect(" name "," num "," num "," num "," num ")"         (* canvas, u0 v0 u1 v1 *)
          | "uvpoly(" name ";" num "," num { ";" num "," num } ")" ;
name      = ident | quoted ;   (* glob * and ? allowed in names and tag patterns *)
```

Precedence: `!` > `&` > `-` > `|`. Examples: `tag:roof - prop:"Gutter West"`, `group:Arches[every(2,0)]`, `type:matrix & region:box(-5,0,-1, 5,3,1)`, `controller:"F16v4 Garage"/3`.

**Storage.** The parser resolves names to IDs immediately; the Document stores the **AST with IDs** (`SelectionExpr`), so renames do not break selections. The canonical text form is re-rendered from the AST with current names for display/API. Globs are stored as globs (they re-match on each compile and are *intentionally* dynamic: `prop:"Arch*"` includes arches added later).

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type, Hash, PartialEq, Eq)]
pub enum SelectionExpr {
    All, None,
    Emitter(EmitterId), Group(GroupId), SubProp(SubPropId), Tag(TagPattern), Assembly(AssemblyId),
    ModelType(ModelTypeTag), Canvas(CanvasId), Saved(SelectionId),
    ControllerPort { controller: ControllerId, port: Option<u16> },
    NameGlob { kind: EmitterKindFilter, glob: CompactString },
    Region(Region), Strand(u32),
    Slice(Box<SelectionExpr>, SmallVec<[SliceItem; 2]>),
    Not(Box<SelectionExpr>), And(Vec<SelectionExpr>), Or(Vec<SelectionExpr>), Diff(Box<SelectionExpr>, Box<SelectionExpr>),
}
pub struct NamedSelection { pub id: SelectionId, pub name: String, pub expr: SelectionExpr }
/// 64-bit hash of the *normalized* expression (02 uses it as Frame domain key).
#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct SelectionKey(pub u64);
```

**Normalization** (before hashing): flatten nested And/Or, sort operands by canonical encoding, dedupe, constant-fold `All`/`None`, `Not(Not(x)) → x`. Two equal sets written differently may still hash differently; that only costs a duplicate cache entry.

**Dependency classes.** Each normalized expression reports `deps: SelDeps { topology: bool, geometry: bool, patch: bool, canvases: SmallVec<CanvasId> }`. `Region`/`uv*` depend on geometry; `ControllerPort` on patch; the rest on topology only. This drives incremental re-resolution (§17.3).

### 7.5 PixelSet

```rust
/// A resolved set of global pixel indices (02's `PixelSet`).
pub enum PixelSet {
    Empty,
    All { n: u32 },
    Ranges(Arc<[Range32]>),               // sorted, disjoint, merged; used when ranges ≤ n/64
    Bitset { n: u32, words: Arc<[u64]> }, // otherwise
}
pub struct Range32 { pub start: u32, pub len: u32 }
impl PixelSet {
    pub fn len(&self) -> u32;
    pub fn contains(&self, i: u32) -> bool;               // O(log r) / O(1)
    pub fn iter_ranges(&self) -> impl Iterator<Item = Range32> + '_;
    pub fn to_index_buffer(&self) -> Box<[u32]>;          // for GPU domain binding (02 §6.10)
}
```

Resolution algorithm: evaluate the AST bottom-up over `Ranges` (emitters, groups, slices produce ranges in O(#emitters)), switching to `Bitset` when an operand is a `Region` (per-pixel test, parallel with rayon over chunks of 64 pixels → one `u64` word each, no contention). Results are cached in `SelectionCache: HashMap<(SelectionKey, VersionKey), PixelSet>` where `VersionKey` includes only the versions named in `deps`.

Performance target: tag/group selections on a 1M-pixel stage < 1 ms; region selections < 10 ms (desktop, 8 threads).

Errors: a selection referring to a deleted ID is impossible in a valid Document (D1); deleting a group referenced by a saved selection or graph param is **allowed** — the handler rewrites references to `None` *in the same batch* and records the rewrite in the inverse (diagnostic `S0203` "selection lost group X" is emitted so users notice).

---

## 8. PixelTable

### 8.1 Content and memory layout

```rust
/// Immutable, published inside CompiledShow as `CompiledShow.stage.rt.table` (01 §7.4: `stage: Arc<CompiledStage>`, SC-03-1, ERRATA E4).
pub struct PixelTable {
    pub topo_version: TopologyVersion,          // u64; changes when N, order or identity changes
    pub geom_version: GeometryVersion,          // u64; changes when any position/normal changes
    pub len: u32,                                // N
    pub padded_len: u32,                         // N rounded up to 64 (CPU SIMD lanes, GPU workgroups)

    // ---- per-pixel columns (SoA), each `padded_len` long, 16-byte aligned (AlignedBuf from lux-core) ----
    pub pos: AlignedBuf<[f32; 4]>,              // xyz world metres, w = PixelRand seed component (hash(i) as f32 bits) — keeps vec4 alignment useful
    pub normal_oct: AlignedBuf<u32>,            // octahedral-encoded unit normal (2×snorm16); 0 = "no normal"
    pub topo: AlignedBuf<[u32; 4]>,             // [emitter_idx, prop_local (wire index), strand_global, strand_index]
    pub emitter_class: AlignedBuf<u16>,         // index into `emitter_classes`
    pub flags: AlignedBuf<u8>,                  // PixelFlags: INTERPOLATED, FIXTURE_CELL, LOW_CONFIDENCE, DUPLICATE_POS

    // ---- per-emitter / per-strand tables ----
    pub emitters: Box<[EmitterRange]>,          // dense, in emitter_order
    pub strands: Box<[StrandRange]>,            // global strand table
    pub emitter_classes: Box<[EmitterClass]>,   // usually ≤ 16 entries
    pub bounds: Aabb,                            // all pixels
    pub wire: Box<[WireLayout]>,                // per emitter (§6.1)

    // ---- lookup ----
    pub by_emitter: HashMap<EmitterId, u32>,    // emitter → dense idx (Control/Compiler only; never RT)
    pub identity: Box<[PixelIdentity]>,          // per pixel (emitter_idx, wire node) — for remap/debug; CPU only
}

#[repr(C)] #[derive(Copy, Clone, Pod, Zeroable)]
pub struct EmitterRange {
    pub first: u32, pub len: u32,               // pixel range (contiguous: an emitter's pixels are contiguous)
    pub node_count: u32,                        // wire nodes incl. hidden (02 PropLen)
    pub strand_first: u32, pub strand_count: u32,
    pub native_w: u32, pub native_h: u32,       // default buffer size
    pub kind: u32,                              // 0 prop, 1 fixture
    pub bounds_min: [f32; 4], pub bounds_max: [f32; 4],
    pub centroid: [f32; 4],
    pub id_lo: u32, pub id_hi: u32,             // hash of EmitterId for PropRand
    pub _pad: [u32; 2],
}
#[repr(C)] #[derive(Copy, Clone, Pod, Zeroable)]
pub struct StrandRange {
    pub emitter: u32,
    pub first: u32,          // first pixel index in global space, in *visual* order start
    pub len: u32,            // pixels (hidden nodes excluded)
    pub stride: i32,         // +1 / −1 when the strand is a contiguous run in PixelTable; 0 = use `strand_list`
    pub list_offset: u32,    // into strand_list when stride == 0
    pub closed: u32,         // 1 = ring (neighbour wrap)
    pub _pad: [u32; 2],
}
pub struct EmitterClass { pub emitters: EmitterSet, pub single_color: Option<[f32;3]> } // RGB / RGBW / RGBWW / RGBAW+UV / Single
```

Per-pixel memory: 16 (pos) + 4 (normal) + 16 (topo) + 2 + 1 ≈ **39 B/pixel** → 39 MB for 1 M pixels (plus `identity` 8 B CPU-only). Canvas UV and buffer columns are separate (§9, §10).

Topology attributes required by 02 (§7.1) are derived as follows:

| 02 `PixelAttr` | Source |
|---|---|
| `Pos` | `pos.xyz` |
| `PosNorm` | `(pos − domain.bounds_min) / extent` (bounds from `GeometryView`) |
| `Normal` | decode `normal_oct` |
| `PropIndex` | `topo[0]` |
| `PropLocalIndex` | `topo[1]` (wire index) |
| `PropLen` | `emitters[topo[0]].node_count` |
| `StrandId`, `StrandIndex`, `StrandLen`, `StrandU` | `topo[2]`, `topo[3]`, `strands[topo[2]].len`, derived |
| `GridXY`, `GridSize` | `BufferColumns` set for the active buffer style (§9) |
| `PolarProp` | derived from `GridXY/GridSize` (centre = (W−1)/2,(H−1)/2; radius normalized by half-diagonal) |
| `Uv(k)`, `UvFootprint(k)` | `CanvasTables` (§10.5) |
| `PixelIndex` | `i` |
| `PixelRand`, `PropRand` | `hash(i, seed)`, `hash(emitter id_lo/hi, seed)` |

### 8.2 GPU layout (`StageRt`)

Uploaded on the Compiler thread (wgpu `Device` is `Send + Sync`, 01 §7.6) when `topo_version` or `geom_version` changes; bound as **02 bind group 1** for every pixel kernel:

| Binding | WGSL | Content |
|---|---|---|
| 0 | `var<storage, read> px_pos: array<vec4<f32>>` | `pos` |
| 1 | `var<storage, read> px_topo: array<vec4<u32>>` | `topo` |
| 2 | `var<storage, read> px_emitters: array<EmitterRange>` | per emitter |
| 3 | `var<storage, read> px_strands: array<StrandRange>` + strand lists appended | per strand |

Normals, emitter classes and flags are packed into a 5th optional buffer `px_aux: array<u32>` (normal_oct, (class:16|flags:8)) bound only by kernels that read them (to stay under `max_storage_buffers_per_shader_stage = 8`, 02 §7.4 VERIFY note). Canvas UVs and grid columns are bound per kernel in group 2 by 02.

```rust
pub struct StageRt {                              // inside CompiledStage; immutable; RT reads only
    pub table: Arc<PixelTable>,
    pub gpu: Option<StageGpu>,                    // buffers + bind group (layout fixed by 02)
    pub knn: Option<Arc<KnnTable>>,               // §8.6
    pub grid_maps: Arc<GridMaps>,                 // per emitter grid → pixel index (−1 hole), for GridOffset neighbours
}
```

### 8.3 Compile algorithm

```text
// internal step of StageCompiler::compile (not a public entry point)
fn build_pixel_table(stage, prev: Option<&PixelTable>, cache: &mut GeometryCache) -> PixelTableBuild:
    // 1. Resolve emitters in emitter_order, skipping disabled.
    emitters = [e for e in stage.emitter_order if enabled(e)]

    // 2. Geometry per emitter (parallel on Worker pool; cached by param hash).
    geoms = emitters.par_iter().map(|e| match e {
        Prop(p)    => cache.get_or_generate(p.model, p.hidden_nodes),     // Arc<PropGeometry>
        Fixture(f) => fixture_geometry(f, stage.fixture_types),           // cells as nodes (§11.3)
    }).collect()

    // 3. Counting pass: per emitter, pixel count = node_count − hidden; prefix sum → first index.
    //    Emitter-level failure (generator error) → count 0 + diagnostic; never aborts the compile.
    firsts = exclusive_scan(geoms.map(|g| g.visible_count()))
    N = firsts.last + last.count;  if N > hard_limit → Err(S0001)  (previous show keeps running)

    // 4. Allocate columns once (padded_len = round_up(N, 64)); zero padding.
    // 5. Fill pass (parallel per emitter, disjoint slices — no synchronization):
    for (e, g, first) in zip(...) par:
        M = world_matrix(e)             // assembly chain × transform
        Nm = normal_matrix(M)
        order = wire_order(g, e.reverse)                // 0..n or reversed
        k = first
        for n in order:
            if g.hidden(n) or e.hidden_nodes.contains(n): continue
            pos[k] = M * g.local_pos[n]; normal[k] = oct(Nm * g.normal(n))
            topo[k] = [e_idx, n_wire, strand_global(g, n), strand_index(g, n)]
            identity[k] = (e_idx, n_wire); k += 1
        wire[e_idx] = runs of consecutive visible nodes → WireRun{wire_first, len, pixel_first}
        strands for e: if strand pixels are contiguous in table → stride ±1 else append list
    // 6. Bounds (parallel reduce), emitter centroids.
    // 7. Versions:
    topo_hash = hash(N, for each emitter: (EmitterId, node_count, hidden set, reverse, strand layout hash))
    geom_hash = hash(topo_hash, all world matrices, geometry hashes)
    // 8. Remap (only if topo changed and prev exists): §8.5
    // 9. Native grid maps, default BufferColumns (set 0) (§9), kNN (lazy, §8.6). (M1+; M0 builds none of these.)
    return PixelTableBuild { table, remap, diagnostics }
```

**Geometry-only fast path.** When the dirty set contains only transform changes (`StageDirty::Transform(emitters)`), the compiler clones the previous columns (`memcpy` ≈ 39 MB worst case, ~4 ms) and rewrites only `pos`/`normal` for the dirty emitters' ranges; `topo_version` unchanged, `geom_version` bumped. Canvas UVs and geometry-dependent selections are recomputed for affected pixels only where the canvas is not auto-bounded (auto-bounded canvases may shift every pixel's UV → full recompute of that canvas, still O(N) simple math).

### 8.4 Versions and what depends on them

| Change | topo_version | geom_version | Consequences |
|---|---|---|---|
| Move/rotate/scale a prop or assembly | = | new | Re-upload pos/normal; recompute canvas UVs (auto-bounds may change), region selections, kNN (lazy), per-preview buffers; **no** graph recompile; **no** state remap |
| Change model params that keep node count & strands (e.g. tree spiral turns, matrix size_m) | = | new | as above |
| Change node count / hidden nodes / reverse / strands / add/remove/enable/disable emitter / reorder emitters | new | new | Frame size may change; all graph programs re-resolve domains; per-pixel state remap (§8.5); OutputPlan recompiles (04) |
| Change tags/groups | = | = | selections re-resolve (topology-only deps) |
| Re-patch ports | = | = | PatchTable/OutputPlan only (K3) |

### 8.5 PixelRemap

```rust
/// Consumed by 02 §8.5 (per-pixel state migration). Built from PixelIdentity (emitter id, wire node) equality.
pub struct PixelRemap { pub old_to_new: Box<[u32]> /* u32::MAX = gone */, pub new_to_old: Box<[u32]> }
```
Algorithm: build `HashMap<EmitterId, (old_first, old node→pixel map)>` from `prev`, then for each new pixel look up `(emitter, wire)`; O(N) with per-emitter dense maps (wire index → old pixel, built from old `wire` runs, no hashing per pixel). Remap is skipped (and `None` sent) when topo is unchanged.

**Pixel identity** for remap is `(emitter, wire node)` — this is the identity 02 cites (ERRATA E21); it is not `(prop_id, prop_index)`. Remap is keyed on `TopologyVersion`; a `GeometryVersion`-only change never produces a remap.

**Where the remap executes (ERRATA E2, E14).** 03 only builds the map, on the Compiler thread, and publishes it as `CompiledStage.remap` (consumed by 01's `PixelRemapJob`). The per-pixel state migration itself runs **on Render at swap time** (01 §7.6 `ShowSwap`, 02 §8.5) on both backends: a **gather** through `new_to_old` into a pre-allocated new state buffer that arrives fresh in the `ShowSwap`, split across the render pool and bounded by pixel count (GPU: a compute gather pass). The old buffer is retired to the Graveyard. No other thread ever reads Render-owned state buffers, which is why `new_to_old` (gather) is the primary direction.

### 8.6 kNN and adjacency

* **Grid maps** (`GridMaps`): per emitter, `native_w × native_h` array of `i32` pixel index (−1 hole). Built eagerly (needed by `GridOffset` neighbours and buffer styles). Memory = Σ W·H·4 B; for emitters whose `W·H > 4·len` (very sparse native buffers) a hash map is used instead and GPU kernels use a sorted (cell → idx) table with binary search.
* **kNN table** (`KnnTable { k: u8, idx: AlignedBuf<u32> /* N×k */, dist: AlignedBuf<f16> }`): built lazily on a Worker on first request (02 §7.3) or eagerly when `settings.knn_k > 0` and any canvas uses `Area` sampling with auto footprint. Algorithm: uniform grid hash with cell size = 2 × median nearest-neighbour estimate (sampled from 1 024 random pixels), search 27 neighbouring cells, expand if fewer than k found. O(N·k) expected; 1 M pixels × k=6 ≈ 300 ms single-threaded, parallel per chunk.

### 8.7 Invariants

| ID | Invariant |
|---|---|
| P1 | `emitters` are contiguous, in `emitter_order` (enabled only), covering `[0, N)` exactly |
| P2 | within an emitter, pixels are in strictly increasing wire index |
| P3 | `identity` is injective |
| P4 | `pos` finite for all `i < N`; padding entries are zero and flagged out of domain (never in any PixelSet) |
| P5 | `topo_version` equal ⇒ `identity` arrays equal (checked in debug builds) |
| P6 | PixelTable is never mutated after publication (it is behind `Arc`; fast path builds a new one) |

---

## 9. Render buffers (buffer styles) and topology columns

### 9.1 Purpose

Topology effects (02 §15.3, `topo.*`) operate on a 2D integer grid per target. The **buffer style** decides that grid. 03 compiles, per requested `(target, style)`, a **BufferColumns** set:

```rust
pub struct BufferColumns {
    pub key: BufferKey,                         // (BufferTarget, BufferStyle) hash
    pub grid: AlignedBuf<[u32; 2]>,             // per pixel; [u32::MAX; 2] = not in this buffer
    pub size: Box<[[u32; 2]]>,                  // per *target instance*: W,H (per emitter for per-prop styles, one entry for group styles)
    pub instance: AlignedBuf<u16>,              // per pixel: which size entry (0xFFFF none) — omitted (implicit = emitter idx) for per-emitter targets
}
pub enum BufferTarget { EachEmitter(SelectionKey) /* per-prop buffers within selection */, Group(GroupId), SubProp(SubPropId), Selection(SelectionKey) /* one buffer over the whole selection */ }
pub struct BufferTables { pub sets: Box<[Arc<BufferColumns>]> }   // set 0 = default per-emitter styles over All (M1+; empty in M0)
```

**`TopoColumns` (the name 02 consumes, ERRATA E21)** is not a separate table: it is a borrowed view `TopoColumns<'a> { topo: &'a AlignedBuf<[u32;4]>, strands: &'a [StrandRange], emitters: &'a [EmitterRange], buffers: Option<&'a BufferColumns> }` over `PixelTable.topo` plus the active `BufferColumns` set. Its version is the PixelTable's `TopologyVersion` (there is no `PixelTable.version`); positions, normals and UVs follow `GeometryVersion`.

02 requests extra sets via `buffer_style_override` (02 §15.3); the request travels as part of the graph program's dependency set (`StageRequests { buffers: SmallVec<[BufferKey; 2]>, canvases: …, knn: bool }`) and is compiled before the graph program is finalized (§17.2).

### 9.2 Per-emitter styles

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type, Hash, PartialEq, Eq)]
pub struct BufferStyle { pub base: BufferBase, pub transform: BufferTransform }
pub enum BufferBase {
    Default,              // model native (§5)
    PerPreview { canvas: Option<CanvasId>, cell: CellSize },   // rasterize projected positions (§9.3)
    HorizontalPerStrand,  // row = strand, x = index along strand; W = max strand len, H = strand count
    VerticalPerStrand,    // column = strand
    SingleLine,           // W = node_count, H = 1, x = wire index (hidden nodes leave gaps)
    AsPixel,              // W = H = 1, all pixels at (0,0)
}
pub enum BufferTransform { None, RotateCw90, RotateCcw90, Rotate180, FlipH, FlipV }
pub enum CellSize { Auto, Metres(f32), Fixed { w: u32, h: u32 } }
```

Mapping to xLights "Render Style" names (importer, VERIFY exact strings): `Default` → Default; `Per Preview` → PerPreview; `Horizontal Per Strand`/`Vertical Per Strand` → *PerStrand; `Single Line` → SingleLine; `As Pixel` → AsPixel; `Rotate CC 90`/`Rotate CW 90`/`Rotate 180`/`Flip Horizontal`/`Flip Vertical` → transforms on Default. Unknown styles → Default + diagnostic `S0501`.

### 9.3 Per-preview rasterization

```text
fn per_preview(pixels P, canvas C, cell):
    uv_i = project_C(pos_i)                                      // §10 (default: front ortho of P's bounds)
    if cell == Auto:
        d = median over i of nearest-neighbour distance in uv (kNN in 2D, k=1, sample ≤ 4096 pixels)
        cell_uv = max(d · 0.9, 1/4096)
    W = clamp(ceil(extent_u / cell_uv), 1, 4096); H likewise
    grid_i = (floor((u_i − u_min)/cell_uv), floor((v_i − v_min)/cell_uv))  clamped
    collisions are allowed (two pixels same cell); flagged DUPLICATE_POS if positions equal (S0502 info)
```

### 9.4 Group buffer styles

```rust
pub enum GroupBufferStyle {
    PerEmitterDefault,        // each member uses its own default buffer (xLights "Per Model Default")
    PerEmitter(BufferStyle),  // each member with this style ("Per Model Per Preview" etc.)
    MinimalGrid { canvas: Option<CanvasId>, cell: CellSize },  // one buffer: per-preview over the union (xLights "Minimal Grid")
    HorizontalPerEmitter,     // row = member (in member order), x = index within member ("Horizontal Per Model")
    VerticalPerEmitter,
    SingleLine,               // concatenate members in member order
    OverlayCentered,          // every member's default buffer centred in a buffer of max(W) × max(H)
    OverlayScaled,            // every member's default buffer scaled to max(W) × max(H)
    Default,                  // = MinimalGrid with the stage default canvas ("Default"/"Per Preview" for groups)
}
```
Members appearing twice (via nested groups) are used once, at their first occurrence.

---

## 10. Canvases, projections and texture sampling

### 10.1 Canvas document

```rust
pub struct Canvas {
    pub id: CanvasId,
    pub name: String,
    pub members: SelectionExpr,             // pixels that receive UVs (others: outside canvas)
    pub projection: CanvasProjection,
    pub bounds: CanvasBounds,               // Auto { margin: f32 } | Manual { uv_from_projection: [f32;4] }
    pub resolution: CanvasResolution,       // Auto { oversample: f32 /* 2.0 */, max: u32 /* 2048 */ } | Fixed { w, h }
    pub aspect: AspectPolicy,               // Preserve (letterbox in UV) | Stretch
    pub filter: Option<ProjFilter>,         // default for conv.project on this canvas
    pub footprint: FootprintMode,           // Auto (kNN-based) | Fixed(f32 uv) | Analytic (from native grid; matrices)
    pub edge: EdgeMode,                     // Clamp | Repeat (cylindrical/spherical u: Repeat forced) | Transparent
    pub tags: SmallVec<[Tag; 2]>,
}
```

Stage starts with an implicit **"Front"** canvas (`PlanarOrtho` looking down −Z over `All`, Auto bounds) created by the new-project template — it is a normal canvas (deletable), referenced by `StageSettings.default_canvas`.

### 10.2 Projections

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type, Hash)]
pub enum CanvasProjection {
    PlanarOrtho { view: ViewBasis },                        // §10.2.1
    PlanarPerspective { eye: [f32;3], target: [f32;3], up: [f32;3], fov_y_deg: f32 },
    Cylindrical { origin: [f32;3], axis: [f32;3], ref_dir: [f32;3], seam_deg: f32, angle_range_deg: f32, height_range: Option<[f32;2]> },
    Spherical { center: [f32;3], up: [f32;3], ref_dir: [f32;3], mapping: SphereMapping /* Equirect | AzimuthalEquidistant (dome master) */ },
    PropNative { emitter: EmitterId, style: BufferStyle },  // UV from buffer coords
    CustomUv { source: CustomUvSource },
}
pub struct ViewBasis { pub origin: [f32;3], pub right: [f32;3], pub up: [f32;3] }  // orthonormalized at compile
pub enum CustomUvSource {
    PerPixel(AssetId),                    // .lxuv: (EmitterId, wire node) → uv, from import/paint/scan
    MeshUv { emitter: EmitterId },        // mesh prop UVs (§5.17)
    FromCanvas { canvas: CanvasId, warp: Box<[[f32;2]]> /* mesh warp grid over the source canvas */ },
}
```

Forward projection `project(p) → (u', v', valid)` in *projection space*, then bounds map to UV:

| Kind | Forward | Inverse (`canvas_unproject`, needed by `conv.field_to_tex`, 02 §6.4 note 4) |
|---|---|---|
| PlanarOrtho | `u' = dot(p−o, r)`, `v' = dot(p−o, up)` | `p = o + u'·r + v'·up` (on the plane through `o`) |
| PlanarPerspective | `q = VP·p`; `valid = q.w > ε`; `(u',v') = q.xy/q.w` | ray from eye through (u',v') intersected with the focus plane through `target` |
| Cylindrical | `d = p−o`; `h = dot(d,a)`; `ρ = d − h·a`; `θ = atan2(dot(ρ, a×r), dot(ρ, r)) − seam`; `u' = wrap(θ)/range`, `v' = h`; `valid = |ρ| > ε` | point on the cylinder of radius = median member radius |
| Spherical (equirect) | `u' = azimuth/2π`, `v' = elevation/π + 0.5`; `valid = |d| > ε` | point on sphere of median member radius |
| Spherical (azimuthal equidistant) | `r = polar/π_max`; `(u',v') = 0.5 + 0.5·r·(cos az, sin az)` | inverse of same |
| PropNative | `(u,v) = ((x+0.5)/W, (y+0.5)/H)` from BufferColumns | none (E0204) |
| CustomUv | table lookup | none (E0204) |

Pixels with `valid = false` (on the axis, behind the camera) or outside `members` get `uv = NaN` and are **outside the canvas**: `conv.project` writes nothing for them (α = 0), so they show whatever is below in the mix. Count reported as diagnostic `S0601` (info) when > 0.

**Bounds (Auto):** `[u'_min, u'_max] × [v'_min, v'_max]` over valid members, expanded by `margin` (default: half the median pixel spacing, so edge pixels sample texel centres rather than the border), then `AspectPolicy::Preserve` grows the shorter axis so texture aspect = canvas aspect. Degenerate extents (single pixel, line of pixels) expand to at least `max(extent, 1 cm)` on each axis (`S0602` info). For Cylindrical, `u'` bounds are fixed `[0,1]` with Repeat edge; `angle_range_deg < 360` (half-cylinder) maps that range to `[0,1]` with Clamp.

**Resolution (Auto):** `w = clamp(ceil(extent_u / spacing_u · oversample), 8, max)`, likewise `h`, where `spacing` = median nearest-neighbour distance in projection space (from the per-preview estimate). E.g. a 64×32 matrix with oversample 2 → 128×64.

### 10.3 Seams and wrapping

* Cylindrical/spherical `u` uses Repeat addressing; the footprint estimator measures neighbour distance with wrap (`du = min(|Δu|, 1 − |Δu|)`).
* The seam angle defaults to the back of the object (`seam_deg = 180` relative to `ref_dir` facing the audience), so seams fall where nobody looks.
* Texture producers that are not seamless (an image) will show a discontinuity; Studio shows the seam line in the canvas editor.

### 10.4 Sampling a Texture at pixels (`conv.project`, `TexAsField`)

Sparse LED layouts undersample textures badly: a 1080p video on a 32×16 matrix with point sampling aliases and shimmers. Each pixel represents an **area** of the canvas (its footprint); correct sampling averages the texture over that area.

```rust
pub enum ProjFilter { Nearest, Bilinear, Mip, Area { max_taps: u8 /* 1..=4 per axis, default 3 */ } }
```

**Footprint.** Per pixel and canvas, `footprint = [fu, fv]` in UV units (02 `UvFootprint` exposes `max(fu, fv)` as f32; the full vec2 is available as `UvFootprint2`, see §22):

```text
FootprintMode::Auto:
    nbrs = 2D kNN in UV (k = 4) among canvas members (grid hash in UV space, wrap-aware)
    fu = clamp(median(|Δu| of nbrs with |Δu| ≥ |Δv|), 1/w, 0.25)   // spacing along u
    fv = clamp(median(|Δv| of nbrs with |Δv| > |Δu|), 1/h, 0.25)
    if one axis has no neighbours (a line of pixels): f_other = f_this (isotropic)
FootprintMode::Analytic: from native grid: fu = 1/W_u_span, fv = 1/H_v_span for matrix-like props projected without rotation
FootprintMode::Fixed(f): fu = fv = f
```

**Filters.**

| Filter | Operation | Cost | Use |
|---|---|---|---|
| Nearest | 1 texel at `uv` | 1 tap | pixel-exact native canvases (PropNative with texture = W×H) |
| Bilinear | bilinear at `uv` | 1 tap | dense pixels (footprint ≤ 1.5 texel) |
| Mip | trilinear at LOD `λ = log2(max(fu·w, fv·h))` | 2 taps + mip gen | general, isotropic |
| Area | k×k bilinear taps on mip level `λ' = max(0, log2(max(fu·w, fv·h)/k))`, taps at `uv + ((a+0.5)/k − 0.5)·(fu,fv)` for `a,b ∈ [0,k)`, equal weights | k² taps (+ mip gen when λ' > 0) | **default**; anisotropic footprints (long thin spacing), sparse props |

`Area` with `k = 3` approximates a box filter over the footprint rectangle with error < 2 % of the box integral for smooth content (golden-tested, §20.2). Mip chains are generated by 02's resource system only for textures consumed by `Mip`/`Area` projections (02 §6.13 "mipmapped on demand").

**Linear light.** Textures are linear (spine §2.5), so averaging is physically correct (no gamma-space averaging artefacts).

**CPU backend.** The same math in the Pixel VM (`SampleTex` with LOD); mip generation on CPU is a 2×2 box reduction per level, run once per frame per consumed texture on the render pool. For SBC budgets, `Area` with `k = 2` is the CPU default (`settings`-tunable).

### 10.5 CanvasTables

```rust
pub struct CanvasTables {
    pub slots: Box<[CanvasSlotData]>,          // indexed by CanvasSlot (u8), compiled only for referenced canvases
    pub by_id: HashMap<CanvasId, CanvasSlot>,  // Compiler only
}
pub struct CanvasSlotData {
    pub id: CanvasId,
    pub tex_size: [u32; 2],                    // resolved resolution (02 TexSize::Canvas)
    pub uv: AlignedBuf<[f32; 2]>,              // per pixel (padded_len); NaN = outside
    pub footprint: AlignedBuf<[f16; 2]>,       // per pixel
    pub members: PixelSet,
    pub projection_rt: ProjectionRt,           // matrices/params for WGSL & CPU inverse projection
    pub geom_version: GeometryVersion,         // which geometry it was built from
    pub gpu: Option<CanvasGpu>,                // storage buffers uv + footprint
}
#[derive(Copy, Clone, Eq, PartialEq, Hash)] pub struct CanvasSlot(pub u8);   // ≤ 64 compiled canvases per show
```

Memory: 12 B/pixel/canvas → 1 M pixels × 4 canvases = 48 MB. Only canvases referenced by a compiled program, a buffer style or a surface are compiled (others listed in the Document only).

### 10.6 WGSL emission

`CanvasProjection::emit_wgsl(&self, slot) -> WgslSnippet` provides two functions for 02's codegen:

```wgsl
fn canvas_{k}_project(p: vec3<f32>) -> vec3<f32>   // (u, v, valid) in canvas UV (bounds applied)
fn canvas_{k}_unproject(uv: vec2<f32>) -> vec3<f32> // world position (Texels domain); absent for PropNative/CustomUv
```
Parameters are passed in a uniform block `CanvasParams { m: mat4x4<f32>, a: vec4<f32>, b: vec4<f32>, bounds: vec4<f32> }` so changing a canvas's projection parameters (not its kind) is a **uniform update**, not a shader recompile. Pixel-domain kernels never call `project` for compiled canvases — they read the precomputed `uv` buffer (cheaper, and it is exactly the value the CPU path uses).

---

## 11. DMX fixtures (GDTF / OFL), cells and the ChannelTable

### 11.1 Document types

```rust
pub struct Fixture {
    pub id: FixtureId,
    pub name: String,
    pub fixture_type: FixtureTypeId,
    pub mode: CompactString,                  // DMX mode name (must exist in the type)
    pub transform: Transform3,
    pub parent: Option<AssemblyId>,
    pub patch: Option<DmxPatch>,              // None = unpatched (renders in preview only)
    pub tags: SmallVec<[Tag; 4]>,
    pub enabled: bool,
    pub overrides: FixtureOverrides,          // invert pan/tilt, dimmer curve, per-attr default values, cell reverse
    pub buffer_style: BufferStyle,            // over its cell grid
}
pub struct DmxPatch { pub controller: ControllerId, pub universe_port: u16 /* physical port number (`Port.index`) */, pub address: u16 /* 1..=512 */ }

pub struct FixtureTypeEntry {
    pub id: FixtureTypeId,
    pub source: FixtureSource,                // Gdtf { asset } | Ofl { asset } | Builtin(&'static str) | Manual
    pub def: Arc<FixtureTypeDef>,             // normalized; re-derived from source on load (cached)
}
```

### 11.2 Normalized fixture model

Both GDTF and OFL are normalized into one internal model:

```rust
pub struct FixtureTypeDef {
    pub manufacturer: String, pub name: String, pub revision: Option<String>,
    pub physical: PhysicalSize,                         // metres
    pub emitter_classes: SmallVec<[EmitterSet; 2]>,     // e.g. RGBW
    pub modes: Vec<FixtureModeDef>,
}
pub struct FixtureModeDef {
    pub name: CompactString,
    pub footprint: u16,                                 // channels
    pub cells: Vec<CellDef>,                            // colour-emitting cells in *cell order* (becomes node order)
    pub cell_grid: Option<[u32; 3]>,                    // native buffer for the cells (OFL matrix pixelCount / GDTF geometry grid)
    pub globals: Vec<AttrChannel>,                      // non-cell attributes (dimmer, strobe, pan…)
}
pub struct CellDef {
    pub key: CompactString,                             // "1", "A1", GDTF geometry name
    pub local_pos: [f32; 3],                            // metres, fixture local frame
    pub grid: Option<[u32; 3]>,
    pub emitters: EmitterSet,
    pub color_channels: SmallVec<[(Emitter, ChanRef); 6]>,  // e.g. (Red, offset 3), (White, offset 6)
    pub cell_dimmer: Option<ChanRef>,                   // per-cell intensity channel if present
}
pub struct ChanRef { pub offsets: SmallVec<[u16; 2]> /* 0-based within footprint; coarse, fine, ultra */, pub default: u32, pub invert: bool }
pub struct AttrChannel { pub attr: Attribute, pub chan: ChanRef, pub physical: Option<(f32, f32)>, pub sets: Vec<ChannelSet> /* named ranges: "Open", "Strobe slow…" */ }

#[derive(Copy, Clone, Eq, PartialEq, Hash, Serialize, Deserialize, JsonSchema, specta::Type)]
pub enum Attribute { Dimmer, Shutter, Strobe, Pan, Tilt, PanSpeed, TiltSpeed, Zoom, Focus, Iris, Gobo1, Gobo1Rot, Gobo2, ColorWheel1, Cto, Prism, Frost, Control, Effect, Fan, Haze, Other(u16) }
pub enum Emitter { Red, Green, Blue, White, WarmWhite, CoolWhite, Amber, Lime, Uv, Cyan, Magenta, Yellow, Indigo }
```

**GDTF normalization** (VERIFY details against DIN SPEC 15800 / GDTF 1.2):
* Read `description.xml` from the `.gdtf` zip. `FixtureType/DMXModes/DMXMode[@Name]/DMXChannels/DMXChannel`: `Offset` (comma list, 1-based, coarse first; empty = virtual channel), `Geometry` (which geometry the channel controls), `LogicalChannel[@Attribute]`.
* Attribute name mapping: `ColorAdd_R/G/B/W/WW/CW/A/UV/L…` → cell colour emitters; `ColorRGB_*` (older) likewise; `Dimmer` → cell dimmer if its Geometry is a cell, else global; `Pan`, `Tilt`, `Zoom`, `Focus1`, `Iris`, `Shutter1`/`Shutter1Strobe…`, `Gobo1`, `Color1` (wheel), `CTO`, `Prism1`, `Frost1` → `Attribute`. Unknown → `Other(n)`.
* Cells: geometries referenced by colour channels. Repeated pixels typically use `GeometryReference` with `Break` elements (DMX offset per instance); positions from the composed 4×4 `Position` matrices of the geometry tree (units: metres in GDTF 1.1+ — VERIFY; older files used mm).
* `DMXBreak` > 1 (multi-break fixtures) supported: each break maps to a separate `DmxPatch` (M3: single break only; multi-break → `S0703` unsupported).

**OFL normalization** (Open Fixture Library JSON schema; VERIFY field names against the current `fixture.json` schema):
* `availableChannels[name].capability(ies)` with `type: "ColorIntensity"` + `color` → emitter; `"Intensity"` → dimmer; `"Pan"`, `"Tilt"`, `"ShutterStrobe"`, `"Zoom"`, `"Focus"`, `"Iris"`, `"WheelSlot"`, `"Prism"`, … → `Attribute`.
* `fineChannelAliases` → fine offsets.
* `matrix.pixelCount: [x,y,z]` or `matrix.pixelKeys` → cell grid; `templateChannels` with `$pixelKey` expanded per mode via `{"insert": "matrixChannels", "repeatFor": …, "channelOrder": "perPixel"|"perChannel", "templateChannels": […]}`.
* Positions: `physical.matrixPixels.dimensions`/`spacing` (mm) → cell positions centred on the fixture; absent → spaced evenly over `physical.dimensions`.
* `null` entries in mode channel lists → unused channels.

### 11.3 Fixtures in the PixelTable

* Each enabled fixture is an emitter. Its **cells** (in `cells` order, the fixture's node order) become pixels: `pos = world(fixture) · cell.local_pos`, `emitter_class` from the cell's `EmitterSet`, flag `FIXTURE_CELL`, native buffer from `cell_grid` (default `W = cells, H = 1`).
* A fixture with **no colour cells** (pure dimmer, mover with colour wheel only) contributes **one** pixel at its beam origin with `EmitterClass::Virtual`: its colour drives a virtual intensity (luma) and, in M6, colour-wheel slot matching. This keeps "paint the stage" workflows working for conventionals.
* Fixture cells participate in canvases, selections, buffers exactly like prop pixels.

### 11.4 ChannelTable

```rust
/// Non-pixel DMX attributes. Published in CompiledStage; Render evaluates values, 04 packs them.
pub struct ChannelTable {
    pub entries: Box<[ChannelEntry]>,
    pub by_fixture: Box<[Range32]>,            // per fixture dense idx
}
#[repr(C)] pub struct ChannelEntry {
    pub fixture: u32,                          // dense fixture idx
    pub attr: Attribute,
    pub width: u8,                             // 1..=3 bytes
    pub source: AttrSource,                    // how the value is produced each frame
    pub default: u32,                          // raw DMX value (width bytes)
    pub slot: Option<SlotId>,                  // 01 SlotId (allocated by the Compiler from ParamTable) for `/stage/fixtures/{id}/attrs/{attr}`
}
pub enum AttrSource {
    Constant,                                  // always `default`
    Param,                                     // slot value (automatable/modulatable, 01 param system)
    DerivedFromCells(DeriveRule),              // e.g. master dimmer = max(cell intensities) ("intensity split", §11.5)
    Attr,                                      // M6: attribute plane of the Frame (SC-03-4)
}
```

Values are evaluated in Render step 7 (alongside 04's colour pipeline) into a preallocated `ChannelValues: AlignedBuf<u32>` that travels in `FrameOut` next to the encoded pixel bytes (01 §8.2 owns `FrameOut`; 04 owns the packing of these values into DMX slots; see §22). `FrameOut.epoch`/`.show` identify the epoch whose ChannelTable produced them (ERRATA E7). No allocation; ChannelTable is fixed per epoch.

### 11.5 Intensity handling for fixtures with a master dimmer

Fixtures with both RGB cells and a master dimmer need a rule:

| `DeriveRule` | Master dimmer | Cell colour values |
|---|---|---|
| `FullOn` (default) | 255 (full) | linear colour directly (04 pipeline) |
| `IntensitySplit` | `m = max_cells(max(r,g,b,w))` | cells normalized by `m` (`c / m`) → higher bit-depth effective resolution at low levels for 8-bit cells |
| `Param` | from slot | colour directly |

`IntensitySplit` happens *before* 04 quantization; it is invisible to the mixer.

---

## 12. Controllers, ports and the PatchTable (with 04)

### 12.1 Document types (03 owns shape; 04 owns the embedded output payloads)

Field ownership is split without duplication (ERRATA E3). 03's `Controller` keeps identity, transport endpoint, ports and runs, `enabled`, tags and discovery. Everything protocol-, timing-, colour- and power-related comes from 04's embedded `ControllerOutput`/`PortOutput`, whose types live in `lux-stage::output_doc` (fields specified by 04 §3). There is exactly one name for protocol configuration, `ProtocolSettings`, and one addressing description, 03's `PortAddressing`.

```rust
pub struct Controller {
    pub id: ControllerId,
    pub name: String,
    pub vendor: Option<ControllerModelRef>,   // vendor/model/variant from 04's controller database (port counts, limits)
    pub transport: Transport,                 // endpoint only: Udp { ip: IpAddr, port: Option<u16> } | Serial { path, baud } | Usb { serial_number } | Virtual
                                              // (NIC selection is ControllerOutput.interface: InterfaceSel, 04 §11)
    pub output: ControllerOutput,             // output_doc, fields owned by 04: protocol: ProtocolSettings, interface, timing: DeviceTiming
                                              // (FreeRun{hz} | FrameLocked), pacing, sync, color_default, black_template, passthrough, health
    pub ports: Vec<Port>,
    pub enabled: bool,                        // the only enable flag for a controller (ControllerOutput carries none);
                                              // live toggle at `/outputs/{controllerId}/enabled` (04)
    pub tags: SmallVec<[Tag; 2]>,
    pub origin: Option<ImportOrigin>,
    pub discovered: Option<DiscoveryBinding>, // link to a discovered device identity (04: MAC, serial, mDNS name)
}

pub struct Port {
    pub index: u16,                           // physical port number (1-based display; stored 0-based); stable by definition,
                                              // used in param paths `/outputs/{controllerId}/ports/{portIndex}/{param}` (SC-03-5, ERRATA E4)
    pub kind: PortKind,                       // Pixel | Dmx | Virtual (protocol-level channel space, e.g. plain sACN universes)
    pub addressing: PortAddressing,           // §12.2 — the single addressing description (universe / start channel)
    pub ic: Option<IcRef>,                    // lux-ic chip ("ws2811", "sk6812_rgbw", …), resolved in IcDb; None for DMX
    pub color_order: Option<ColorOrder>,      // override of IC default (RGB, GRB, …, RGBW orders)
    pub null_pixels_start: u16,
    pub null_pixels_end: u16,
    pub reverse: bool,                        // reverse the whole port's pixel sequence (after runs are concatenated)
    pub grouping: Grouping,                   // output_doc (04 §4.6): None | ControllerGroups(n) | ReplicateInStream(n)
    pub output: PortOutput,                   // output_doc, fields owned by 04: brightness (linear 0..1), color: Option<ColorProfileRef>
                                              // (calibration, look/encode curves, SafetyCaps), ic_override, max_current_a, zone, priority_class
    pub max_pixels: Option<u32>,              // from controller model; patch over → S0803
    pub runs: Vec<PortRun>,                   // ordered: daisy chain along the port
    pub smart_receiver: Option<SmartReceiverRef>, // differential receivers (Falcon/Kulp smart remotes; VERIFY naming)
}

pub enum PortAddressing {
    Sequential,                                             // continues after previous port (universe-based controllers);
                                                            // on the first port: the protocol's first universe, channel 1
    Absolute { universe: u16, start_channel: u16 },        // 1-based channel in universe
    PortNative,                                             // DDP/pixel-port controllers: protocol addresses port directly (04)
}

pub enum PortRun {
    String { emitter: EmitterId, string: u16, nodes: Option<Range<u32>>, mirror: bool },   // a string of a prop (or node sub-range); mirror = deliberate copy
    Fixture { fixture: FixtureId },                                          // DMX ports
    Gap { nodes: u32 },                                                      // dark nodes on the wire between props
}
```

Removed from the earlier draft (ERRATA E3), with their replacements:

| Former 03 field | Replacement |
|---|---|
| `Controller.protocol: ProtocolConfig` | `Controller.output.protocol: ProtocolSettings` (04) |
| `Controller.rate_hz` | `ControllerOutput.timing: DeviceTiming::FreeRun { hz }` / `FrameLocked` (04) |
| `Controller.universe_size` | `UniverseLayout` packing conventions inside the universe-based `ProtocolSettings` (04): `channels_per_universe`, 170 RGB / 128 RGBW pixels per universe, split, pad. `UniverseLayout` does **not** carry a start universe; that is `PortAddressing` |
| `Transport::Udp.iface` | `ControllerOutput.interface: InterfaceSel` (04) |
| `Port.brightness` | `PortOutput.brightness` (04), live at `/outputs/{controllerId}/ports/{portIndex}/brightness` |
| `Port.gamma` | no per-port gamma: the look curve (`LookCurve`) and receiver curve (`EncodeCurve`) live in the port's `ColorProfile` (SC-04-1 look/encode split) |
| `Port.max_current_ma` | `PortOutput.max_current_a` + `PowerModel` (04 §6) |
| `ControllerOutput.enabled` | `Controller.enabled` (single flag) |
| `PortOutput.ic`, `.color_order`, `.start`, `.null_pixels`, `.end_null_pixels`, `.grouping`, `.reverse` | the 03 `Port` fields above (`start` ≡ `PortAddressing`); 04 reads them from `Port`/`PatchPort` |

Edits to safety-relevant embedded fields (`SafetyCaps` in colour profiles, power limits, brightness ceilings) require the `safety.config` permission, which is never grantable to agents (01 §15.2, SC-08-1).

Rules:
* A prop string may be patched at most once (`S0801` if twice; both patches are kept in the document but the second is reported and **not** output — first in controller order wins). Mirroring the same content to two places is done with a *copy* run: `PortRun::String` with `mirror: true` (explicit; allowed, no diagnostic).
* An unpatched string renders in previews and simply is not output (`S0802` info in the patch view).
* Fixtures: `Fixture.patch` is the source of truth for DMX addresses; `PortRun::Fixture` entries are **derived** (kept in sync by the patch commands) to keep a single wire-order list per port.

### 12.2 Universe-based vs port-based addressing

| Controller style | Example | Modelling |
|---|---|---|
| Port-native pixel controllers | DDP to WLED, Falcon/Kulp with "port" config | `PortAddressing::PortNative`; 04's encoder decides offsets (DDP: byte offset = running sum) |
| Universe-based pixel controllers | E1.31 / Art-Net receivers where each port has a start universe | `Absolute { universe, start_channel }` or `Sequential` |
| DMX universes | Art-Net node / USB DMX | `PortKind::Dmx`, each port = one universe; runs are fixtures at absolute addresses |

Where a universe starts is always `PortAddressing` (03). How many channels/pixels fit in a universe, whether pixels may split across universes and whether universes are padded to 512 are packing conventions in 04's `UniverseLayout` (170 RGB / 128 RGBW per universe by default, no split). 04 computes the universe/channel of every byte from both.

### 12.3 `PatchTable`

```rust
/// Compiled patch: what 04's `compile_output_plan` consumes (with `&ChannelTable`) to build the OutputPlan
/// (ERRATA E4: replaces 04's former `PortPixelMap`/`FixtureChannelMaps`). Pure topology; no protocol bytes.
pub struct PatchTable {
    pub controllers: Box<[Arc<PatchController>]>,   // in controller_order (enabled only); unchanged entries shared by Arc across epochs
}
pub struct PatchController {
    pub id: ControllerId,
    pub version: PatchVersion,              // u64 hash of everything below; changes only when this controller's patch result changes
                                            // (its runs, or PixelTable ranges of the emitters it carries) → 04 recompiles only that device
    pub ports: Box<[PatchPort]>,
}
pub struct PatchPort {
    pub index: u16,                         // physical port number (Port.index)
    pub kind: PortKind,
    pub addressing: PortAddressing,
    pub segments: Box<[PatchSegment]>,      // in wire order along the port, after `reverse` and nulls applied
    pub wire_nodes: u32,                    // total logical nodes incl. nulls/gaps (before grouping)
    pub params: PortParams,                 // copied from Port: ic, color_order, grouping, output: PortOutput (brightness, colour profile ref, power)
}
pub enum PatchSegment {
    Pixels { first: u32, len: u32, step: i8 /* +1/−1 */, emitter: u32 },   // PixelTable range
    Dark { nodes: u32 },                                                   // nulls, gaps, hidden nodes
    Dmx { fixture: u32, address: u16, footprint: u16, layout: Arc<[DmxSlot]> },
}
pub enum DmxSlot { Cell { pixel: u32, emitter: Emitter, byte: u8 /* 0 coarse, 1 fine */ }, Attr { entry: u32, byte: u8 }, Const(u8), Unused }
```

04 maps each `PatchSegment` to its OutputPlan `Segment`s (04 §4.1, §4.8): `Pixels` → pixel range → byte range through the port's IC layout; `Dark` → zero bytes (never touched by dithering or minimum-level offsets, §6.3); `Dmx` → per-slot copies from encoded cell pixels and from `ChannelValues` (`Attr { entry }` indexes the `ChannelTable`). The `compile_output_plan` inputs from 03 are `&Stage` (for the embedded `ControllerOutput`/`PortOutput`, colour profiles and power model), `&PixelTable`, `&PatchTable` and `&ChannelTable`.

### 12.4 Patch compile algorithm

```text
fn compile_patch(stage, table) -> (PatchTable, diags):
    seen = HashSet<(EmitterId, string)>
    for c in controller_order where c.enabled:
      for port in c.ports:
        segs = []
        if port.null_pixels_start > 0: segs.push(Dark(n))
        for run in port.runs:
          match run:
            Gap{n}       => segs.push(Dark(n))
            String{e, s, nodes, mirror} =>
               if !mirror and !seen.insert((e,s)): diag S0801; continue
               if e disabled or missing: diag S0804; segs.push(Dark(string_len)) ; continue   // keep downstream props aligned!
               span = geometry(e).strings[s] ∩ nodes
               // walk wire layout runs of e over span, emitting Pixels{first,len,+1} and Dark{hidden}
               segs.extend(wire_segments(table.wire[e_idx], span))
            Fixture{f}   => segs.push(Dmx{...layout from mode...})
        if port.null_pixels_end > 0: segs.push(Dark(n))
        if port.reverse: reverse segs and flip each Pixels.step
        merge adjacent Pixels with contiguous ranges; merge adjacent Dark
        check wire_nodes·group_factor(port.grouping) ≤ max_pixels else diag S0803 (truncate at limit; never overflow buffers)
        check DMX overlaps (two fixtures' footprints overlap in a universe) → S0805 (error, later one dropped)
      version = hash(c.ports' segments, kinds, addressing, params)   // equal to previous → reuse prev Arc<PatchController>
```

**Key live-safety rule:** a disabled/missing prop inside a daisy chain is replaced by `Dark` nodes of its length so that props *after* it on the same port keep their addresses. Disabling a prop never shifts other props' data.

### 12.5 Auto-patch helpers

`StageCommand::AutoPatch { controller, emitters, policy }`: fills ports in order with the given emitters' strings, respecting `max_pixels` per port (`policy: FillPorts | OnePropPerPort | BalanceCurrent`). Produces ordinary `PortRun` edits (undoable). Universe-based controllers get `Sequential` addressing; how many pixels fit per universe comes from the controller's `UniverseLayout` (04; default 170 RGB pixels = 510 channels, 128 RGBW pixels = 512 channels).

---

## 13. Surfaces (projectors / video / LED processors)

### 13.1 Document types

```rust
pub struct Surface {
    pub id: SurfaceId,
    pub name: String,
    pub sink: SurfaceSink,                    // where the image goes (04 implements)
    pub size: [u32; 2],                       // output raster size (pixels); default from sink mode
    pub content: SurfaceContent,
    pub enabled: bool,
    pub color: SurfaceColor,                  // brightness, contrast, gamma, black level lift, colour matrix (applied after warp/blend)
    pub tags: SmallVec<[Tag; 2]>,
}
pub enum SurfaceSink {
    Display { match_by: DisplayMatch, mode: Option<DisplayMode>, fullscreen: bool },  // winit window on a monitor
    Window { title: String },                                                         // for testing/previs
    Ndi { name: String, groups: Option<String> },
    Spout { name: String },                  // Windows
    Syphon { name: String },                 // macOS
    None,                                    // render only (preview / recording)
}
pub enum DisplayMatch { Edid { manufacturer: String, product: String, serial: Option<String> }, Name(String), Index(u8) }  // prefer EDID (stable across reboots)

pub enum SurfaceContent {
    /// Video-style: slices from a composition texture, each warped onto the output.
    Composite { composition: CompositionRef, slices: Vec<Slice>, masks: Vec<Mask>, blend: EdgeBlend },
    /// Pixel-raster: PixelTable pixels placed at exact raster coordinates (LED processors, pixel-exact NDI).
    PixelRaster { placements: Vec<RasterPlacement>, background: [f32; 4] },
}
pub enum CompositionRef { Canvas(CanvasId) /* "surface canvas": a texture space shared by several surfaces */, SurfaceOwn { size: [u32; 2] } }
```

How content gets there: spine §6 — a `Frame` carries named surface textures. A track renders a `Texture` and routes it to a **composition** (`SurfaceId`/canvas) via 02's frame surfaces; the mixer blends surfaces with the same ids (02 §3.8). Surfaces with `CompositionRef::Canvas(c)` share one composition texture (e.g. a 3-projector blended panorama over one 5760×1080 canvas).

### 13.2 Slices and warping

```rust
pub struct Slice {
    pub id: SliceId, pub name: String,
    pub input_rect: [f32; 4],                 // in composition UV (x0, y0, x1, y1), v up
    pub warp: Warp,
    pub opacity: f32,
}
pub enum Warp {
    None { output_rect: [f32; 4] },                                  // output UV rect
    CornerPin { corners: [[f32; 2]; 4] },                            // output UV, order BL, BR, TR, TL; homography
    Mesh { cols: u16, rows: u16, points: Vec<[f32; 2]>, interp: MeshInterp /* Linear | CatmullRom */ },
    Bezier { patches_x: u16, patches_y: u16, ctrl: Vec<[f32; 2]> /* (3·px+1)×(3·py+1) bicubic Bézier control net */ },
}
```

Compile (Worker): every warp becomes a **dense triangle mesh** (`subdiv` = 16 per cell for Mesh/Bezier, max 256×256 quads) with input UVs at vertices; `CornerPin` keeps a 3×3 homography and is rendered with per-fragment projective division (a 2-triangle affine mesh would show a diagonal seam). Mesh vertices: `WarpMesh { verts: Box<[[f32;4]]> /* out.xy, in.uv */, indices: Box<[u32]> }`.

Validation: `points.len() == (cols+1)·(rows+1)`, `2 ≤ cols,rows ≤ 64`; self-intersecting meshes are allowed (artistic folds) with an info diagnostic.

### 13.3 Masks

```rust
pub struct Mask { pub id: MaskId, pub shape: MaskShape, pub feather_px: f32, pub invert: bool, pub space: MaskSpace /* Output | Input */, pub mode: MaskMode /* Multiply | Subtract */ }
pub enum MaskShape { Polygon(Vec<[f32;2]>), Bezier(Vec<BezierVertex>), Ellipse { c: [f32;2], r: [f32;2], rot_deg: f32 }, Image(AssetId) }
```
Masks are rasterized on a Worker into an `R8Unorm` texture at output (or input) resolution with an analytic signed-distance feather (exact for polygons: distance to nearest edge, smoothstep over `feather_px`). Rasterization runs only when the mask changes; the RT pass multiplies by one texture sample.

### 13.4 Soft-edge blending

```rust
pub struct EdgeBlend { pub left: BlendEdge, pub right: BlendEdge, pub top: BlendEdge, pub bottom: BlendEdge, pub black_level: BlackLevel }
pub struct BlendEdge { pub width: f32 /* output UV, 0 = off */, pub curve: f32 /* p, default 2 */, pub center: f32 /* a, default 0.5 */, pub gamma: f32 /* default 2.2 */ }
pub struct BlackLevel { pub lift: [f32; 3], pub regions: Vec<[f32; 4]> }   // raise non-overlap black to match overlap (projector black floor)
```
Ramp for normalized position `x ∈ [0,1]` across the overlap (Bourke's formulation):

```text
f(x) = a·(2x)^p                 for x < 0.5
f(x) = 1 − (1−a)·(2(1−x))^p     for x ≥ 0.5
out_gain = f(x)^(1/γ)            // compensate projector gamma so overlapping light sums to 1 in linear output
```
Because our pipeline is linear until the end, the γ term applies only if the sink output is gamma-encoded by us (04 decides transfer per sink). The blend ramp is baked into a 1D LUT (1024 entries) per edge; the RT pass multiplies.

### 13.5 Pixel-raster outputs (LED processors)

LED walls driven by an LED processor (receiving cards mapping HDMI pixels to LEDs) need **pixel-exact** placement, not warping.

```rust
pub struct RasterPlacement {
    pub target: SelectionExpr,                // usually one matrix prop per cabinet/panel
    pub origin_px: [u32; 2],                  // top-left in output raster (raster y down, as in the processor UI)
    pub rotation: QuarterTurn,                // 0/90/180/270
    pub flip: Option<Axis2>,
    pub mapping: RasterMapping,               // NativeGrid (prop native buffer → 1 raster px per pixel) | Scaled { px_per_pixel: u16 }
}
```
Compile: a `RasterMap` = `R32Uint` index texture of `size` with pixel index or `u32::MAX`. RT pass: one gather per output texel (`out = idx == MAX ? bg : frame[idx]`), no scatter races. Overlapping placements: later placement wins (info diagnostic). This also implements "pixel map to NDI" for media servers that expect a pixel-mapped video stream.

### 13.6 SurfacePlan

```rust
/// `CompiledStage.surfaces` (published as `CompiledShow.stage.surfaces`, 01 §7.4). 03 builds; Render executes passes; 04 owns sinks.
pub struct SurfacePlan {
    pub surfaces: Box<[SurfaceRt]>,
}
pub struct SurfaceRt {
    pub id: SurfaceId,
    pub size: [u32; 2],
    pub passes: SmallVec<[SurfacePass; 4]>,
    pub sink: SinkHandleKey,               // 04 sink identity (stable across epochs → sink not re-opened)
    pub target: SurfaceTargetDesc,         // texture format/size the sink expects (Rgba8UnormSrgb / Bgra8 / Rgba16Float)
}
pub enum SurfacePass {
    Warp { source: CompositionSlot, mesh: GpuMeshHandle, homography: Option<[f32; 9]>, opacity_slot: SlotId },
    Mask { tex: GpuTexHandle, mode: MaskMode },
    Blend { luts: GpuTexHandle /* 4×1024 */, edges: [f32; 4] },
    Raster { index_tex: GpuTexHandle, background: [f32; 4] },
    Color { params_slot: SlotId },          // brightness/contrast/gamma/lift as live params
}
```

**Thread placement.** All `SurfacePass`es run on the Render thread inside the frame's GPU submission (after mixing, before the colour pipeline's surface stage), using pre-created pipelines and bind groups (created on the Compiler thread). The finished texture is handed to 04's sink via the `FrameOut` surface slots. Display presentation (winit swapchain) and NDI/Spout/Syphon sending are 04's responsibility and never block Render (04: last-frame-wins mailbox).

**CPU backend.** Surfaces are GPU features. On CPU-only engines (SBC), only `PixelRaster` and `Warp::None` with integer scaling are supported (CPU gather/blit on the render pool, ≤ 1280×720 at 30 Hz budget); other passes produce diagnostic `S0901` and the surface outputs black. Rationale: SBC installs are pixel-centric.

### 13.7 Projection-mapping previs (onto props)

A `PlanarPerspective` canvas whose eye/target/fov match a physical projector's pose lets content be authored "as the projector sees the stage". Full projector calibration (intrinsics/extrinsics solve from camera) is M6 / 08 (Open question Q7).

---

## 14. Importers

### 14.1 Framework

```rust
pub trait Importer: Send + Sync {
    fn id(&self) -> &'static str;                               // "xlights", "wled", "csv", "scan", "gdtf", "ofl", "mesh"
    fn sniff(&self, input: &ImportInput) -> Confidence;
    /// Runs on a Worker. Pure: reads the input + a snapshot of the stage (for merge decisions).
    fn plan(&self, input: &ImportInput, stage: &Stage, opts: &ImportOptions, cx: &mut ImportCx) -> Result<ImportPlan, ImportError>;
}
pub struct ImportPlan {
    pub commands: Vec<Command>,          // ordinary StageCommands (client-side IDs pre-generated, deterministic from input hash)
    pub assets: Vec<PendingAsset>,       // e.g. point data blobs, fixture files
    pub report: ImportReport,            // per-entity: imported | merged | skipped(reason) | approximated(reason)
}
pub struct ImportOptions {
    pub mode: ImportMode,                // Merge { on_name_conflict: Rename | Replace | Skip } | ReplaceStage
    pub units: UnitHint,                 // e.g. xLights world units → metres
    pub include: ImportSelectors,        // models / groups / controllers / fixtures toggles, name filters
    pub place: Option<Transform3>,       // offset everything
}
```

Flow: `StageCommand::Import { importer, input: AssetId | Inline, opts }` → Control validates, posts the job to a Worker → Worker returns `ImportPlan` → Control applies `plan.commands` as **one envelope** with label "Import xLights layout (312 models)" → one undo entry. A dry-run variant (`dry_run: true`) returns the report and a preview stage diff for Studio/agents (08) without mutating.

Determinism: ULIDs for imported entities are derived from `hash(input bytes, entity path)` so re-importing the same file in `Replace` mode yields the same IDs (graphs referencing them keep working).

### 14.2 xLights

Sources: `xlights_rgbeffects.xml` (models, groups, submodels, layout), `xlights_networks.xml` (controllers), `*.xmodel` (single custom models shared by vendors). Parser: `quick-xml` streaming; unknown attributes preserved verbatim in `ImportOrigin.raw` for round trip.

> **VERIFY (all of §14.2):** xLights' XML schema is defined by its source code, not a published spec, and evolves between versions. Every attribute below must be checked against current xLights source (`xLights/models/*.cpp`, `ModelManager.cpp`, `OutputManager.cpp`) and against sample files from several versions (2021–2026). Golden tests (§20.4) pin behaviour.

**rgbeffects structure (expected):**

```xml
<xrgb>
  <models>
    <model name="Arch 1" DisplayAs="Arches" parm1="1" parm2="50" parm3="1"
           StringType="RGB Nodes" StartSide="B" Dir="L" StartChannel="!F16:1"
           WorldPosX="..." WorldPosY="..." WorldPosZ="..." ScaleX="..." ScaleY="..." ScaleZ="..."
           RotateX="..." RotateY="..." RotateZ="..." X2="..." Y2="..." Z2="..." Height="..."
           LayoutGroup="Default" Controller="F16" versionNumber="...">
      <ControllerConnection Port="1" Protocol="ws2811" ... />
      <subModel name="..." layout="horizontal" type="ranges" line0="1-25" line1="26-50"/>
    </model>
  </models>
  <modelGroups>
    <modelGroup name="All Arches" models="Arch 1,Arch 2" layout="Minimal Grid" GridSize="400" LayoutGroup="Default"/>
  </modelGroups>
  <layoutGroups> ... </layoutGroups>
  <view_objects> ... </view_objects>   <!-- houses/meshes/images: → Scenery -->
</xrgb>
```

**DisplayAs mapping:**

| xLights `DisplayAs` | Our model | parm1 / parm2 / parm3 (expected meaning, VERIFY) | Notes |
|---|---|---|---|
| `Single Line` | Line | strings / nodes per string / lights per node | two-point placement (WorldPos + X2/Y2/Z2) |
| `Poly Line` | Polyline | strings / nodes / lights per node | `PointData` (normalized x,y,z triplets), `cPointData` (curve control points), `PolyLineSegN` / `IndivSegs` for per-segment counts |
| `Arches` | Arc | arches / nodes per arch / lights per node | `Arc` (degrees) attribute, three-point height |
| `Circle` | Circle | strings / nodes per string / lights per node | `circleSizes` list for multi-ring; `InsideOut` |
| `Wreath` | Wreath | strings / nodes / lights per node | |
| `Candy Canes` | CandyCane | canes / nodes per cane / lights per node | `CandyCaneHeight`, `CandyCaneReverse`, `CandyCaneSticks` |
| `Horiz Matrix` / `Vert Matrix` / `Matrix` | Matrix | strings / nodes per string / strands per string | `StartSide` (T/B) + `Dir` (L/R) → start corner; `AlternateNodes`/zigzag VERIFY |
| `Tree 360` / `Tree Flat` / `Tree Ribbon` | Tree | strings / nodes per string / strands per string | `TreeBottomTopRatio`, `TreeRotation`, `TreeSpiralRotations`, `TreePerspective` |
| `Star` | Star | strings / nodes per string / points | `StarStartLocation`, `starSizes` (layers), `starRatio` |
| `Spinner` | Spinner | strings / nodes per arm / arms per string | `Hollow`, `StartAngle`, `Arc`, `ZigZag`, `Alternate` |
| `Icicles` | Icicles | strings / lights per string / — | `DropPattern` |
| `Window Frame` | WindowFrame | top / sides / bottom | `Rotation` (CW/CCW) |
| `Custom` | CustomGrid | width / height / — | `CustomModel` (cells: `,` columns, `;` rows, `\|` layers), compressed form `CustomModelCompressed` in newer versions (VERIFY) |
| `Cube` | Cube | width / height / depth | `Start`, `Style`, `StrandPerLine` |
| `Sphere` | Sphere | strings / nodes / strands | |
| `Channel Block`, `Image`, `DmxMovingHead*`, `DmxFloodlight`, `DmxGeneral`, `DmxServo*`, `DmxSkull`, faces/states | — | — | `Channel Block`/`DmxFloodlight`/`DmxGeneral` → Fixture with a generated `Manual` fixture type when channels are colour; movers → skipped with report (M6) |

**Placement.** xLights uses several "screen location" kinds: boxed (centre + scale over the model's natural extent), two-point (start/end), three-point (two-point + height/shear), poly-point (vertex list). We implement each:
* Boxed → our transform: translation = `WorldPos·unit_scale`, rotation from `RotateX/Y/Z` (degrees; order VERIFY), and model size = xLights natural extent × `Scale`. The natural extent of each xLights model (in xLights units) must be replicated per model type — VERIFY per type with golden coordinates.
* Two-/three-point → derive our `length_m`/`width_m`/`height_m` and a rotation aligning local +X with `(X2,Y2,Z2)`.
* **Units:** xLights world units are not physical. `UnitHint::XlightsScale { metres_per_unit }` default `0.01` (VERIFY sanity on typical layouts), or `FitLargest { metres }`.

**Node positions — the exactness strategy.** Our generators reproduce xLights' *topology* (node order, strands, buffer) exactly (golden-tested), and geometry closely. Where the user needs exact xLights positions, the importer can bake: `ImportOptions.bake_positions = true` converts any model into a `PointCloud` with xLights-identical coordinates exported from xLights (VERIFY availability of a node-coordinate export, e.g. via the "Export Models" CSV or `.xmodel` export) — keeps exact geometry at the cost of parametric editing.

**Colour/string type.** `StringType`: `RGB Nodes`, `RBG Nodes`, `GBR Nodes`, `GRB Nodes`, `BRG Nodes`, `BGR Nodes` → `ColorModel::Rgb` + port colour order hint (order belongs on the port, so the importer sets `Port.color_order` when consistent across the port; else per-port diagnostic); `RGBW Nodes` → Rgbw; `Single Color`/`Single Color Intensity` + colour → `Single`; `Strobes`, `3 Channel RGB`, `4 Channel RGBW` → fixtures/manual types (VERIFY list).

**Start channels → patch.** `StartChannel` forms (VERIFY): absolute `"1234"`; `"#univ:chan"` and `"#ip:univ:chan"`; `"!Controller:chan"` (controller-relative); `"@Model:chan"` (relative to another model's start); `">Model:chan"` (after another model's end). The importer resolves all forms to absolute `(controller, channel)` using `xlights_networks.xml` universe sizes, then **infers port runs**: models on the same controller sorted by start channel; `ControllerConnection Port` (when present) is authoritative for the port; gaps between models become `PortRun::Gap`; overlaps become `S0801` diagnostics. Smart-receiver ports, null nodes (`nullNodes`/`StartNulls`/`EndNulls`), `reverse`, `groupCount` and `colorOrder` attributes on `ControllerConnection` map to `Port` fields; `brightness` maps to `PortOutput.brightness`; `gamma` maps to the `LookCurve` of a generated per-port `ColorProfile` (there is no per-port gamma field; reported as `approximated`) (VERIFY attribute names).

**Groups.** `modelGroup.models` (comma list; may reference submodels as `Model/SubModel`) → `Group` members; `layout` → `GroupBufferStyle` (`Minimal Grid`, `Horizontal Per Model`, `Vertical Per Model`, `Single Line`, `Overlay - Centered`, `Overlay - Scaled`, `Per Model Default`, `Per Model Per Preview`, `Default`, … VERIFY list). `GridSize` informs MinimalGrid cell size.

**Layout groups.** Each xLights layout group becomes a tag `layout/<name>` plus a `PlanarOrtho` canvas over that tag (mirrors xLights' separate previews).

**networks.xml structure (expected; VERIFY):**

```xml
<Networks computer="...">
  <Controller Name="F16" Type="Ethernet" IP="192.168.1.50" Protocol="E131" Vendor="Falcon" Model="F16V4" Variant=""
              Id="..." ActiveState="Active" AutoLayout="1" AutoSize="1" Priority="100" Description="">
    <network NetworkType="E131" ComPort="192.168.1.50" BaudRate="1" MaxChannels="510" NumUniverses="..." .../>
  </Controller>
</Networks>
```
(Historically `BaudRate` carried the universe number and `ComPort` the IP for E1.31 networks — VERIFY current semantics.) Mapping (into `Controller.output.protocol: ProtocolSettings`; `MaxChannels` → `UniverseLayout.channels_per_universe`; per-universe start → `PortAddressing`): `Protocol` `E131`→Sacn, `ArtNet`→ArtNet, `DDP`→Ddp, `KiNet`→KinetV1/V2, `ZCPP`→unsupported (report), serial (`DMX`, `Pixelnet`, `Renard`, `LOR`…) → Serial only for DMX/TPM2-like, else skipped with report. `Vendor`/`Model` → `ControllerModelRef` lookup in 04's database (unknown → generic).

**`.xmodel`:** root `<custommodel name=... parm1=W parm2=H CustomModel="...">` with optional `<subModel>` / faces / states (VERIFY). Imported as a CustomGrid prop (faces/states → report, not imported).

### 14.3 WLED

Inputs: device JSON via HTTP (API side, not Worker: the fetch is done by the API layer's tokio runtime, then handed to the importer as bytes) or files.

| Source (VERIFY endpoints/fields against WLED 0.14/0.15 docs) | Content | Mapping |
|---|---|---|
| `GET /json/cfg` → `hw.led.ins[]` | outputs: `start`, `len`, `pin[]`, `order` (colour order code: 0 GRB, 1 RGB, 2 BRG, 3 RBG, 4 BGR, 5 GBR), `type` (LED type code: e.g. 22 WS281x, 30 SK6812 RGBW, … VERIFY table), `rev`, `skip` (skip first N LEDs) | one `Controller` (`output.protocol`: `ProtocolSettings::Ddp` default, or `WledUdp`/`Sacn` per option; built with 04's `SuggestedController` builder), one `Port` per bus output with IC from type code, `null_pixels_start = skip`, `reverse = rev` |
| `GET /json/cfg` → `hw.led.matrix` | 2D panel config: `mpc` (panel count), `panels[]`: `b` (bottom start), `r` (right start), `v` (vertical), `s` (serpentine), `x`, `y`, `w`, `h` | one `Matrix` prop with `PanelTiling` (per-panel position from x,y) |
| `GET /json/state` → `seg[]` | segments: `start`, `stop` (exclusive), `len`, `grp` (grouping), `spc` (spacing), `of` (offset), `rev`, `mi` (mirror); 2D: `startY`, `stopY`, `rY`, `mY`, `tp` (transpose) | default: one prop per segment (Line, or Matrix region for 2D) + group "WLED <name>"; alternatively one prop per bus output (option) |
| `ledmap.json` (and `ledmap1..9.json`) | `{"map":[...], "width": W, "height": H, "n": name}` — `map[i]` = physical LED index for logical position i, `-1` = no LED (gap) (VERIFY width/height keys, version ≥ 0.14) | Custom grid: cell at logical `(i % W, i / W)` gets node `map[i]+1`; `-1` → empty cell |

WLED's realtime protocols treat the device as one linear pixel space; the importer therefore patches all props on one `PortNative` virtual port in LED index order (DDP offset = LED index × channels) unless the user selects per-output ports for E1.31 universes.

### 14.4 CSV / JSON point lists

CSV: header row required; recognized columns (case-insensitive): `x,y,z` (required), `index` | `node` (wire index; default row order), `prop` | `model` (group rows into props), `string`, `strand`, `nx,ny,nz`, `u,v` (custom UV), `confidence`. Units via option or a `# units: mm` comment line. Missing indices → hidden nodes; duplicate indices → `S1003` (first wins).

JSON (`luxgraph/points@1`):
```json
{ "schema": "luxgraph/points@1", "units": "m",
  "props": [ { "name": "Sculpture", "points": [[0,0,0],[0.03,0,0], null], "strands": [2], "uv": null } ] }
```
`null` entries = hidden nodes. Large files → binary `.lxpts` asset (§19.3).

### 14.5 Camera scan results (from 08)

```rust
/// Produced by 08's camera auto-mapping; consumed here.
pub struct ScanResult {
    pub scan_id: Ulid,
    pub target: ScanTarget,                         // Existing { emitter: EmitterId } | NewProp { name, node_count }
    pub frame: ScanFrame,                           // coordinate frame of points: Stage (already registered) | Camera { pose, scale_hint }
    pub points: Box<[ScanPoint]>,                   // indexed by wire node
    pub views: u16,
}
pub struct ScanPoint { pub pos: Option<[f32; 3]>, pub confidence: f32 /* 0..1 */, pub views_seen: u16, pub reproj_err_px: f32 }
```

**Pixel identity during a scan (ERRATA E13).** Scan and test patterns are generated on **Render** as a master-Frame override (04 `ScanMode`, exclusive, through a 'scan' `ColorProgram`), so each bit pattern addresses a **PixelTable index**. 08 converts detected indices back to `(emitter, wire node)` through `PixelTable.identity` of the epoch the scan ran on, which yields `ScanPoint`s indexed by wire node. Output never sees pixel identity; it only records `pattern_sent` timestamps.

Import algorithm (`StageCommand::ApplyScan`):
1. Register frame: `Camera` frames need a similarity transform to stage space — use ≥ 3 user-picked correspondences or, for an existing prop, Umeyama alignment of scan points to the prop's current positions (robust: RANSAC over 3-point samples, inlier threshold 5 cm).
2. Points with `confidence < min_conf` (default 0.5) are treated as unknown.
3. Unknown nodes that lie between known nodes **on the same strand** (wire-consecutive) are linearly interpolated along the wire and flagged `INTERPOLATED`; unknown runs at strand ends are extrapolated only if ≤ 3 nodes, else hidden.
4. Outlier pass: a node whose distance to both wire neighbours exceeds `5 × median neighbour spacing` is flagged `LOW_CONFIDENCE` (kept; Studio highlights).
5. Result: existing prop's model replaced by `PointCloud` (keeping `strings`, `hidden_nodes`, tags, buffer style, patch) — an ordinary `SetModel` command, undoable; or a new PointCloud prop.

### 14.6 GDTF / OFL / meshes

`gdtf` and `ofl` importers create `FixtureTypeEntry` (asset stored content-addressed) and optionally fixtures. OFL also supports the bulk library (import by `manufacturer/fixture` key from a bundled snapshot of the OFL repository; licence: OFL data is MIT — VERIFY). Meshes: glTF via `gltf` crate, OBJ via `tobj`, PLY via a small parser (ASCII + binary little endian).

### 14.7 Importer robustness

* Input size limits: XML ≤ 256 MB, JSON ≤ 256 MB, CSV ≤ 10 M rows; XML entity expansion disabled (quick-xml does not expand external entities; internal DTD entities rejected).
* Every importer is fuzzed (§20.6) and must return `ImportError`/report entries, never panic (`catch_unwind` around `plan` as a backstop → `ImportError::Internal`).
* Unknown model types or attributes never abort the import: they are reported (`skipped`/`approximated`).

---

## 15. Exporters

| Exporter | Format | Content | M |
|---|---|---|---|
| `layout_json` | `luxgraph/layout@1` JSON | PixelTable dump: emitters (name, id, range), per-pixel pos + wire index, patch (controller/port → pixel ranges, universes) | **M0** (used by the virtual receiver `tools/lux-recv` to render PNGs in spatial layout) |
| `csv_points` | CSV | per pixel: emitter, wire index, x,y,z, strand, controller, port, universe, channel | M1 |
| `wled_ledmap` | `ledmap.json` | for a matrix-like or custom-grid prop patched to a WLED: logical → physical map, width/height | M3 |
| `wled_segments` | JSON state fragment | segments per prop on a WLED (for users who also run WLED effects standalone) | M3 |
| `wiring_report` | CSV + HTML | per controller/port: runs, pixel counts, universes, est. current per port (via 04) | M3 |
| `gltf_stage` | glTF 2.0 | pixels as points (`POINTS` primitive) + scenery, metres, Y-up (glTF is Y-up, metres: compatible) | M3 |
| `xlights_rgbeffects` / `xlights_networks` | XML | models (parametric where an xLights equivalent exists, else `Custom` grid at a chosen resolution), groups, controllers | M4 |
| `fpp_channel_outputs` | FPP JSON (VERIFY schema, coordinate with 06 FSEQ export) | universe/output config for FPP playback of our FSEQ exports | M4 |

Round-trip principle: anything imported from xLights keeps `ImportOrigin.raw`; the xLights exporter re-emits raw attributes it does not understand.

---

## 16. Stage commands

### 16.1 Command enum

```rust
#[derive(Clone, Serialize, Deserialize, JsonSchema, specta::Type)]
#[serde(tag = "op", content = "args")]
pub enum StageCommand {
    // ---- props ----
    AddProp { prop: Prop, index: Option<u32> /* position in emitter_order */ },
    RemoveProp { id: PropId },                                  // inverse captures prop, order index, group memberships, port runs, selection rewrites
    SetModel { id: PropId, model: PropModel },                  // full replace (params edits use Set on paths)
    SetTransform { ids: Vec<EmitterOrAssembly>, transforms: Vec<Transform3> },   // gesture-coalescable
    NudgeTransform { ids: Vec<EmitterOrAssembly>, delta: Transform3, space: Space /* World|Local */ },
    SetPixelPositions { id: PropId, positions: PointDataPatch },// point-cloud edits: replace all or sparse (node → pos)
    SetHiddenNodes { id: PropId, set: NodeRangeSet },
    ReorderEmitters { order: Vec<EmitterId> },                  // topology change (PixelTable order)
    DuplicateEmitters { ids: Vec<EmitterId>, offset: Transform3, count: u32, new_ids: Vec<EmitterId> },  // array/duplicate
    Mirror { ids: Vec<EmitterId>, plane: Plane, copy: bool },
    Align { ids: Vec<EmitterId>, mode: AlignMode /* left/right/top/bottom/centre/distribute X/Y/Z */ },
    ConvertToPointCloud { id: PropId },                         // "bake" parametric model
    // ---- assemblies, groups, subprops, tags, selections ----
    AddAssembly { a: Assembly }, RemoveAssembly { id: AssemblyId, keep_world: bool }, SetParent { ids: Vec<EmitterOrAssembly>, parent: Option<AssemblyId>, keep_world: bool },
    AddGroup { g: Group }, RemoveGroup { id: GroupId }, SetGroupMembers { id: GroupId, members: Vec<GroupMember> },
    AddSubProp { s: SubProp }, RemoveSubProp { id: SubPropId },
    SetTags { ids: Vec<TaggableId>, add: Vec<Tag>, remove: Vec<Tag> },
    SaveSelection { s: NamedSelection }, RemoveSelection { id: SelectionId },
    // ---- canvases ----
    AddCanvas { c: Canvas }, RemoveCanvas { id: CanvasId },      // removal rewrites references (graphs' default_canvas, conv params) to None + S0603
    FitCanvasToMembers { id: CanvasId },                         // Auto → Manual snapshot of current bounds
    // ---- fixtures ----
    AddFixtureType { entry: FixtureTypeEntry }, RemoveFixtureType { id: FixtureTypeId },  // rejected while fixtures use it
    AddFixture { f: Fixture, index: Option<u32> }, RemoveFixture { id: FixtureId },
    PatchFixture { id: FixtureId, patch: Option<DmxPatch> },    // keeps derived PortRun::Fixture in sync
    SetFixtureMode { id: FixtureId, mode: CompactString },
    // ---- controllers & patch ----
    AddController { c: Controller, index: Option<u32> }, RemoveController { id: ControllerId },
    SetPorts { controller: ControllerId, ports: Vec<Port> },
    PatchRun { controller: ControllerId, port: u16, index: u32, run: PortRun },
    UnpatchRun { controller: ControllerId, port: u16, index: u32 },
    MoveRun { from: (ControllerId, u16, u32), to: (ControllerId, u16, u32) },
    AutoPatch { controller: ControllerId, emitters: Vec<EmitterId>, policy: AutoPatchPolicy },
    BindDiscovered { controller: ControllerId, binding: Option<DiscoveryBinding> },
    // ---- surfaces ----
    AddSurface { s: Surface }, RemoveSurface { id: SurfaceId },
    SetWarpPoints { surface: SurfaceId, slice: SliceId, points: WarpPointsPatch },   // gesture-coalescable
    AddMask { surface: SurfaceId, mask: Mask }, RemoveMask { surface: SurfaceId, id: MaskId },
    // ---- scenery/views ----
    AddScenery { s: Scenery }, RemoveScenery { id: SceneryId }, AddView { v: View }, RemoveView { id: ViewId },
    // ---- import / scan ----
    Import { importer: CompactString, input: ImportInputRef, opts: ImportOptions },  // async plan → batch (§14.1)
    ApplyScan { result: AssetId /* serialized ScanResult */, opts: ScanApplyOptions },
}
```

Simple field edits (names, model parameters, port brightness, canvas filter, blend widths…) use the generic `Command::Set { path: /stage/props/{id}/model/nodes, … }` via `#[derive(DocNode)]` accessors (01 §6.2). Paths for stage parameters that are **live-modulatable** (e.g. surface opacity, surface colour, fixture attributes, port brightness) are also `ParamPath`s:

```
/stage/surfaces/{surfaceId}/{opacity|brightness|contrast|gamma}
/stage/surfaces/{surfaceId}/slices/{sliceId}/opacity
/stage/fixtures/{fixtureId}/attrs/{attribute}
/outputs/{controllerId}/ports/{portIndex}/brightness   (spine §7; OutputId ≡ ControllerId; portIndex = physical port number `Port.index` — SC-03-5 as amended, ERRATA E4)
```

The `/outputs/...` paths are registered by 04 (the parameters are fields of the embedded `ControllerOutput`/`PortOutput`); 03 guarantees the path keys (`ControllerId`, physical `Port.index`) are stable. There is no `/master/brightness`: the grand master is 05's `/master/intensity`.

### 16.2 Dirty classes per command

| Command(s) | DirtyClass (01 §7.2) | Notes |
|---|---|---|
| SetTransform, NudgeTransform, Align, SetParent, model params that keep topology | `STAGE` with `StageDirty::Geometry(ids)` | geometry fast path (§8.3) |
| AddProp/RemoveProp/SetModel (topology)/SetHiddenNodes/ReorderEmitters/Duplicate/enabled toggle/Fixture add/remove/mode | `STAGE` with `StageDirty::Topology` | PixelTable + remap + all dependents |
| Groups/tags/subprops/selections | `STAGE` with `StageDirty::Membership` | selection caches; graph domains (resource patch only, 02 §6.10) |
| Canvas edits | `CANVAS` | per canvas id |
| Controllers/ports/patch/fixture patch | `OUTPUT_PLAN` (controller ids) | PatchTable for those controllers only |
| Surfaces | `SURFACES` | SurfacePlan only; warp point drags rebuild one mesh |
| Surface/fixture live params | `VALUE_ONLY` | slot fast path |

`StageDirty` refines `DirtySet.props` (01): `DirtySet { classes, props, controllers, .. }` plus an extension field `stage: StageDirtyDetail` (SC-03-7).

### 16.3 Gestures and coalescing

Dragging props/warp points sends `SetTransform`/`SetWarpPoints` with a `GroupRef::Gesture` (01 §6.6); the undo log coalesces into one entry; the compiler debounces at `gesture_compile_interval` (33 ms). Geometry-only compiles are cheap (§17.5), so a 100 k-pixel prop drags at ≥ 30 Hz.

### 16.4 Validation highlights (L2)

* IDs exist; names unique per kind; transforms finite; assembly/group acyclic.
* `PatchRun` string index < prop string count; port index exists; DMX address + footprint ≤ 513.
* Locked props reject geometry commands unless `force: true` (field on the envelope's command options).
* Show lock (01 §14.4): in show mode, `StageDirty::Topology` commands require the `editor` role with explicit `allow_topology_in_show` flag (see §18.2).

---

## 17. Compile pipeline, incrementality, threads and real-time constraints

### 17.1 Products

```rust
/// Everything 03 publishes per epoch, as the single field `CompiledShow.stage: Arc<CompiledStage>` (01 §7.4, SC-03-1, ERRATA E4).
pub struct CompiledStage {
    pub rt: Arc<StageRt>,                     // PixelTable (+GPU), kNN, grid maps
    pub buffers: Arc<BufferTables>,
    pub canvases: Arc<CanvasTables>,
    pub patch: Arc<PatchTable>,
    pub channels: Arc<ChannelTable>,
    pub surfaces: Arc<SurfacePlan>,
    pub selections: Arc<SelectionCache>,      // read by 02's compiler (not RT)
    pub remap: Option<Arc<PixelRemap>>,       // present only on the epoch where topo changed
    pub diagnostics: Arc<[Diagnostic]>,
}
```

### 17.2 Ordering within a compile job

```text
stage compile (Compiler thread; heavy steps fan out to the Worker pool):
 1. PixelTable (fast path or full)                       — needs: Stage
 2. kNN (lazy unless required), grid maps, buffer set 0  — needs: 1
 3. Selections referenced by: canvases, buffer requests, graph params, track scopes (05), raster placements
 4. Canvases referenced (UVs, footprints)                — needs: 1, 3 (+kNN for Auto footprint)
 5. Extra buffer sets requested by graph programs (02 StageRequests from the previous graph compile + current graph edits)
 6. PatchTable (dirty controllers or topo change)        — needs: 1
 7. ChannelTable                                         — needs: 1 (+fixture types)
 8. SurfacePlan (meshes, masks, raster maps)             — needs: 1, 3
 9. GPU uploads (StageGpu, canvas buffers, raster index textures) — Compiler thread
then: 02 graph programs (consume StageView), 04 OutputPlan (consumes PatchTable + ChannelTable)
```

Graph programs that request a new canvas/buffer set not yet compiled: 02's compiler calls `StageCompiler::ensure(request)` synchronously within the same compile job (step 5 runs on demand), so a single job produces a consistent show.

### 17.3 Incremental cache

```rust
pub struct StageCompileCache {
    geometry: GeometryCache,                                   // by model param hash
    last: Option<CompiledStage>,
    canvas_inputs: HashMap<CanvasId, u64>,                     // hash(canvas doc, member set key, geom_version if dependent)
    buffer_inputs: HashMap<BufferKey, u64>,
    selection_inputs: HashMap<SelectionKey, VersionKey>,
    mesh_cache: HashMap<(SurfaceId, SliceId), (u64, Arc<WarpMesh>)>,
    mask_cache: HashMap<MaskId, (u64, GpuTexHandle)>,
}
```
Each product is rebuilt only when its input hash changes; unchanged products are re-published by `Arc` clone (pointer equality lets 02 and 04 skip work too).

### 17.4 Thread placement summary

| Work | Thread | May allocate/block? |
|---|---|---|
| Command validation/apply (StageCommand handlers) | Control | yes (bounded; heavy work deferred) |
| Import parsing, mesh parsing, GDTF/OFL parsing, geometry generation, kNN, mask rasterization, warp meshing | Workers (rayon pool, low priority) | yes |
| PixelTable/canvas/buffer/patch/surface compile orchestration, GPU buffer creation & upload | Compiler | yes |
| Reading PixelTable/Canvas/Buffer columns in kernels; surface warp/mask/blend/raster passes; ChannelTable evaluation | **Render** | **no** — all buffers, pipelines, bind groups preallocated per epoch |
| PatchTable → packets | Output (04) | no |
| WLED HTTP fetch for import | API (tokio runtime) | yes |
| Device discovery (for `BindDiscovered`, importer suggestions) | Output sends probes (SC-04-5); IO receives replies on cloned handles | Output: no; IO: yes |

**M0 placement.** M0 has no Compiler, Worker, IO or API threads (unified M0 scope). The whole stage compile (CPU PixelTable, selections, PatchTable) runs serially on **Control** as part of the synchronous full compile at load; Render reads the result; Output consumes the OutputPlan built from it. The Compiler/Worker placement above applies from M1.

RT invariants specific to 03:
* **R1:** No `HashMap` lookups on RT threads: all RT-visible tables are dense arrays indexed by `u32`/`u16` slots.
* **R2:** `StageRt`, `CanvasTables`, `BufferTables`, `SurfacePlan`, `ChannelTable` contain no interior mutability.
* **R3:** GPU resources referenced by an epoch are kept alive by that epoch's `Arc`s and dropped by the Graveyard (01 S3).
* **R4:** Surface sinks keyed by `SinkHandleKey` survive epochs; changing a surface's warp never re-opens a display or NDI sender.

### 17.5 Performance targets (desktop: 8-core, mid GPU; SBC: Raspberry Pi 5)

| Operation | 100 k px desktop | 1 M px desktop | 100 k px Pi 5 |
|---|---|---|---|
| Full PixelTable compile (geometry cached) | ≤ 10 ms | ≤ 80 ms | ≤ 60 ms |
| Full compile incl. geometry generation (parametric) | ≤ 30 ms | ≤ 250 ms | ≤ 200 ms |
| Geometry fast path (move 1 prop of 10 k px) | ≤ 2 ms | ≤ 8 ms | ≤ 10 ms |
| Canvas UV + Auto footprint (one canvas, kNN cached) | ≤ 5 ms | ≤ 40 ms | ≤ 40 ms |
| kNN build (k=6) | ≤ 40 ms | ≤ 400 ms (async, lazy) | ≤ 300 ms |
| PatchTable | ≤ 1 ms | ≤ 5 ms | ≤ 3 ms |
| GPU upload (pos+topo, 32 B/px) | ≤ 1 ms | ≤ 6 ms | n/a |

Edit → visible within 2 frames (spine §15) holds for value-only and geometry-fast-path edits on stages ≤ 300 k px; for larger stages and topology edits the old show keeps rendering until the new one is ready (no dropped frames).

---

## 18. Diagnostics, error handling, live-show edge cases

### 18.1 Diagnostic codes (03 range `S0001–S1999`)

| Code | Severity | Meaning | Effect |
|---|---|---|---|
| S0001 | error | Stage exceeds hard pixel limit | compile rejected; previous show keeps running |
| S0101 | error (L2) | duplicate name | command rejected |
| S0102 | error (L2) | strands_per_string does not divide nodes_per_string | command rejected |
| S0104 | error | custom grid node number > node_count | prop contributes 0 pixels |
| S0110 | warning | non-finite generated position | node hidden |
| S0201 | error (L2) | group cycle | rejected |
| S0203 | warning | selection lost a deleted reference | reference set to none |
| S0501 | warning | unknown buffer style on import | Default used |
| S0502 | info | duplicate positions in buffer | — |
| S0601 | info | pixels outside canvas (invalid projection) | α = 0 for those pixels |
| S0602 | info | degenerate canvas extent expanded | — |
| S0603 | warning | canvas deleted while referenced | references → stage default canvas |
| S0703 | warning | unsupported fixture feature (multi-break, mover attribute) | ignored |
| S0801 | error | string patched twice | later patch not output |
| S0802 | info | unpatched string | not output |
| S0803 | error | port over capacity | truncated at limit |
| S0804 | warning | patched emitter missing/disabled | dark placeholder keeps chain aligned |
| S0805 | error | DMX footprint overlap | later fixture dropped |
| S0901 | warning | surface feature unsupported on CPU backend | surface black |
| S1001–S1099 | various | importer report entries | per entity |

Diagnostics carry `DocPath` targets so Studio (07) and agents (08) can jump to the entity.

### 18.2 Live-show edge cases and failure modes

| # | Situation | Behaviour |
|---|---|---|
| L1 | Operator edits a prop's transform during a show | Geometry fast path: pixels move next frame(s); running effects keep state; canvas UVs update (texture content "slides" with the prop as expected). |
| L2 | Prop added/removed during a show | Topology change: new show compiled off-thread; per-pixel state remapped by identity (effects on other props continue seamlessly); the new prop starts black/unstated. In show mode this requires `allow_topology_in_show` (default **true** for desktop, **false** for `--serve` installs with show lock). |
| L3 | Prop disabled while patched in the middle of a daisy chain | Dark placeholder of the same length keeps downstream props aligned (§12.4). |
| L4 | Import of a 300-model xLights layout mid-show | Parse on Worker; one batch; the compile may take > 1 frame — previous show continues; swap is atomic. Undo returns to the pre-import stage in one step. |
| L5 | Importer crashes on malformed file | `catch_unwind` → `ImportError::Internal`; Document untouched. |
| L6 | Display for a surface unplugged | 04 sink reports health; SurfacePlan unchanged; when the display returns (matched by EDID), 04 re-opens; Render keeps producing the texture (cheap) so the image is instant on reconnect. |
| L7 | Display enumeration order changes after reboot | `DisplayMatch::Edid` re-binds to the right projector; `Index` matching produces a warning suggesting EDID. |
| L8 | NDI/Spout name collision | 04 appends ` (2)`; surface reports actual name in status. |
| L9 | GPU device lost | 01/04 recovery; on CPU fallback, unsupported surfaces go black (S0901) but pixels keep flowing. |
| L10 | Canvas members change so auto resolution changes | Texture size change is structural for programs using `TexSize::Canvas` (02): programs recompile; feedback textures migrate via `StateMigrate` (resample). To avoid surprise churn, Auto resolution has **hysteresis**: recomputed size is adopted only if it differs by > 25 % on an axis (or on explicit `FitCanvasToMembers`). |
| L11 | Scan result with many missing points | Interpolation/hiding rules (§14.5); report lists counts; nothing applied until the user confirms (the command is only issued after preview). |
| L12 | Stage with 0 pixels | Valid: Frame size 0, programs compile to no-ops, surfaces still work. |
| L13 | Pixel positions all identical (unmapped CSV) | Canvas extent degenerate → expanded; all pixels sample the same texel; info diagnostic. |
| L14 | Two engines (M6) with overlapping patches | out of scope; M6 partitioning by controller. |
| L15 | Perspective canvas with pixels behind the camera | `valid=false` → outside canvas (S0601). |
| L16 | Port `max_pixels` reduced below current patch | truncation + S0803; never buffer overflow (04 buffers sized from PatchTable). |
| L17 | Huge custom grid pasted via API (e.g. 10k×10k dense) | L2 rejects Dense > 4 M cells with hint to use Sparse. |
| L18 | Fixture type file updated (new GDTF revision) | New `FixtureTypeEntry` (content-addressed asset); fixtures stay on the old one until `SetFixtureType` (explicit), so patches don't silently change mid-tour. |

---

## 19. Persistence (stage files)

06 §16.1 is the **single authority** for project files and schema tags (ERRATA E18); this section is 03's input to it (which stage data goes in which `stage/` file). Every file's first key is `"schema": "luxgraph/<kind>@<MAJOR.MINOR.PATCH>"` (06 F-1); the `stage/` kinds are versioned by 03 and migrated through 06's framework.

```
show.lux/stage/
  stage.json          # "luxgraph/stage@1.0.0"       settings, emitter_order, canvas_order, controller_order, assemblies, views
  props.json          # "luxgraph/props@1.0.0"       array in emitter order (props only)
  fixtures.json       # "luxgraph/fixtures@1.0.0"    fixtures + fixture type entries (types reference assets)
  groups.json         # "luxgraph/groups@1.0.0"      groups, subprops, saved selections, tags
  canvases.json       # "luxgraph/canvases@1.0.0"
  surfaces.json       # "luxgraph/surfaces@1.0.0"
  controllers.json    # "luxgraph/controllers@1.0.0" controllers, ports, runs, with embedded ControllerOutput/PortOutput (04 field schemas)
  scenery.json        # "luxgraph/scenery@1.0.0"
  power.json  color_profiles.json  ic_overrides.json   # 04 schemas (PowerModel, ColorProfiles, project IC-database entries)
```

`stage.json` must be present in any project that has props: it carries `emitter_order` (PixelTable order) and `controller_order` (patch precedence). It is part of 06's M0 read-only loader subset (`stage/stage.json`, `stage/props.json`, `stage/controllers.json`), which checks only the SchemaTag major version (ERRATA E15).

### 19.1 Serialization rules

* Floats serialized with shortest round-trip representation (`ryu`); positions rounded to 0.01 mm on save (diff stability) — **only** for user-authored coordinates, never for imported point clouds stored as assets.
* Selections serialize as `{ "expr": <AST>, "text": "tag:roof - prop:\"Gutter\"" }` — the text is informational (regenerated on save), the AST is authoritative.
* Enums use `"type"` tags; unknown fields preserved via `#[serde(flatten)] extra: Map` on top-level entity structs for forward compatibility within a major version.

### 19.2 Example prop

```json
{ "id": "01JA0P3K8M2V6X4Q9R7T5W1Y3Z", "name": "Matrix Garage",
  "model": { "type": "Matrix", "layout": { "strings": 16, "nodes_per_string": 100, "strands_per_string": 2 },
             "orientation": "Horizontal", "start": "BottomLeft", "zigzag": true, "size_m": [1.65, 1.06] },
  "transform": { "translation": [2.0, 1.2, 0.0], "rotation": [0,0,0,1], "scale": [1,1,1] },
  "color_model": { "type": "Rgb" }, "lights_per_node": 1, "reverse": false, "hidden_nodes": [],
  "buffer_style": { "base": "Default", "transform": "None" }, "tags": ["garage", "matrix"],
  "enabled": true, "locked": false }
```

### 19.3 `.lxpts` binary point asset

```
offset size  field
0      8     magic "LXPTS\0\0\1"
8      4     u32 count (LE)
12     4     u32 flags (bit0: has_normals, bit1: has_confidence, bit2: has_uv)
16     12·n  f32 x,y,z (LE, metres; NaN = unknown/hidden)
...    12·n  normals (if flag)    ...  4·n confidence f32 (if flag)   ... 8·n uv (if flag)
```
Content-addressed by sha256 (06 AssetStore).

---

## 20. Testing strategy

### 20.1 Unit tests

| Area | Cases |
|---|---|
| Matrix wiring | All 2 orientations × 4 corners × zigzag on/off × strands_per_string ∈ {1,2,4}: explicit expected `(x,y)` tables for 4×3 grids (hand-written), e.g. Horizontal/BottomLeft/zigzag: nodes 0..3 → (0,0)…(3,0), node 4 → (3,1), node 7 → (0,1). |
| Panel tiling | 2×2 panels of 8×8, chain serpentine, per-panel rotation; check corners of each panel. |
| Tree | 16 strands × 50, top_ratio 0, degrees 360: first node position, apex convergence, zigzag direction of strand 1; spiral_turns = 1 rotates strand angle by 2π from bottom to top. |
| Star/polyline arc-length spacing | equal spacing within 1e-5 relative; first node at half spacing. |
| Custom grid | holes → hidden nodes; duplicate node numbers → centroid + primary cell; row 0 = top; > node_count → S0104. |
| Reverse | `prop_local` order, strand step flips, remap identity. |
| Selection parser | precedence (`a | b & c` = `a | (b & c)`), quoting, globs, slices `[every(3,1)]`, errors with spans; AST normalization idempotence. |
| PixelSet | Ranges ↔ Bitset conversion threshold; set ops vs a `BTreeSet<u32>` oracle. |
| Projections | each kind: forward ∘ inverse ≈ identity on member surface (planar exact; cylindrical within 1e-4 m); perspective behind-camera invalid; cylindrical axis invalid; seam wrap. |
| Footprint | regular grid → footprint = spacing (±1 %); line of pixels → isotropic. |
| Patch | daisy chain with gap, nulls, reverse port, disabled middle prop (dark placeholder), over-capacity truncation, double patch → S0801. |
| Edge blend | f(0)=0, f(1)=1, f(0.5)=a, monotonic; two overlapping ramps sum to 1 in linear light after γ pre-compensation (`f(x)^(1/γ)` then `^γ` → `f(x) + f(1−x) = 1` for `a=0.5`). |
| GDTF/OFL normalization | sample fixtures (RGBW 16-cell pixel bar, 7-channel RGBW par with dimmer/strobe, a mover): cell count, channel offsets, fine channels, attribute mapping. |

### 20.2 Golden tests (`insta` snapshots + numeric goldens)

* **Geometry goldens:** for every model type, a set of parameter presets → serialized `PropGeometry` (positions rounded to 1e-6 m, native buffer, strands). Changing a generator requires a reviewed snapshot update (it changes users' shows!).
* **xLights topology goldens:** for a corpus of xLights layouts (synthetic files authored per model type + community samples with permission), compare our node → native buffer coordinates with xLights reference output (exported from xLights; VERIFY tooling: e.g. render a "node number" effect to FSEQ in xLights and decode per-node channel values to recover buffer order). Required pass: 100 % node-order agreement for Matrix, Tree, Arches, Circle, Spinner, Icicles, Custom, Single Line, Poly Line; geometry within 2 % of model extent.
* **Projection sampling goldens:** CPU render of `conv.project` on the canonical test stage (02 §20.2) for each filter with three textures: constant colour (must be exact), linear gradient (exact at pixel centres within 1e-3), checkerboard at 4× pixel frequency (Area result must be ≈ 50 % grey ± 3 %; Bilinear expected to alias — documented in the snapshot).
* **Surface goldens (GPU, headless):** warp a test card through CornerPin (compare to analytic homography, max error < 0.5 px), Mesh (identity mesh = identity image), mask feather profile, blend ramps; raster map with rotated placements.

### 20.3 Property tests (`proptest`)

* Generator invariants G1–G6 for random valid params of every model type.
* Matrix/cube/panel wiring: node → (x,y) is a bijection onto the grid.
* PixelTable invariants P1–P5 for random stages (random props, hidden ranges, reverse flags, enabled flags, order).
* Remap: for random edit sequences (add/remove/reorder/hide), `remap(old→new)` maps every surviving identity correctly and `new_to_old ∘ old_to_new = id` on survivors.
* Selection algebra laws on resolved sets: De Morgan, `a - b = a & !b`, idempotence, commutativity (resolved sets equal even if keys differ).
* Patch: total wire nodes = Σ runs + nulls; every Pixels segment lies within one emitter range; no pixel appears in two non-mirror segments.
* Command inverses: `apply(cmd); apply(inverse)` restores the Stage exactly (structural equality) for random StageCommands (01 §23 framework).

### 20.4 Integration tests

* **Importer corpus:** xLights (several versions), WLED cfg/state/ledmap from 0.13–0.15 devices, CSV variations (units comments, missing columns), GDTF and OFL fixtures. Snapshot the `ImportReport` and resulting stage JSON.
* **Round trips:** stage → JSON → stage (D5); xLights import → export → import yields an equal stage (modulo approximations listed in the report); WLED ledmap export → import.
* **End-to-end M0:** demo directory project (2 matrices + 3 lines, Art-Net/sACN/DDP controllers, two content tracks) loaded read-only → `lux-engine run` → `tools/lux-recv`; the receiver decodes with `lux-output::decode` and uses the `layout_json` export to render a spatial PNG; compare against the two-track golden frame (patterns from `gen.test_pattern`/`gen.gradient`, 02 M0 catalogue).
* **Live edit:** while rendering at 60 Hz with a stateful effect (sparkle), drag a prop (100 Hz SetTransform gesture for 5 s) → zero dropped frames, state not reset (per-pixel energy continuity check), allocation guard green.
* **Topology edit under load:** add/remove props in a loop on a 500 k pixel stage → no frame > budget on Render; old show until swap.

### 20.5 Performance benchmarks (`criterion`, CI-tracked, regressions > 10 % fail)

Synthetic stages of 10 k / 100 k / 1 M pixels (mix of matrices, trees, point clouds): full compile, geometry fast path, canvas UV + footprint, kNN, selection resolution (tag, region), patch compile, GPU upload.

### 20.6 Fuzzing (`cargo-fuzz`)

Targets: selection query parser; xLights rgbeffects/networks/xmodel parsers; WLED JSON; CSV; `.lxpts`; GDTF zip + XML; OFL JSON; glTF/OBJ/PLY loaders. Property: never panic, bounded memory (limits enforced), bounded time (per-input timeout 2 s).

### 20.7 RT safety

The allocation guard (01 §19) wraps Render execution of surface passes and ChannelTable evaluation; a test renders 10 000 frames with 2 surfaces (mesh warp + blend + mask) and a 20-fixture ChannelTable with zero allocations.

---

## 21. Milestone breakdown

### M0 — First light (minimal, concrete)

Matches the unified M0 scope in `ERRATA-review-1.md` ("Stage (03)" plus the loader, threads and test items that concern this spec). M0 is CPU-only and has no Compiler, Worker, IO or API threads: the stage compile runs on Control as part of the synchronous full compile (§17.4).

| Item | In M0 | Not in M0 |
|---|---|---|
| Models | **Line** and **Matrix** (orientation, start corner, zigzag, strings × nodes × strands) | all others, panel tiling |
| Prop fields | name, model, transform (translation + rotation + scale), tags, enabled, reverse, color_model Rgb/Rgbw | assemblies, hidden nodes, locks, preview style, buffer styles |
| PixelTable | full CPU compile (no fast path): SoA columns `pos`, `topo`, emitters, strands, bounds, wire layouts, `topo_version` | GPU upload, geometry fast path, `GeometryVersion`-driven updates, kNN, grid maps, remap (M0 has no live stage edits; state install is the initial `ShowSwap` only) |
| Buffers | **none** (no buffer sets, not even set 0; M0 nodes use `Pos`/`PosNorm`/strand topology, e.g. `topo.chase_strand`) | all of §9 (M1) |
| Selections | `all`, `prop:`, `tag:` combined with `|`, `&`, `!`, resolved to `PixelSet::Ranges` (enough for 02's `comp.selection_mask` + `sel.by_tag`) | regions, slices, saved selections, groups, `PixelSet::Bitset` |
| Canvases | none | everything in §10 |
| Controllers & patch | `Controller` with UDP transport (static interface by IP via `ControllerOutput.interface`) and an embedded `ControllerOutput` whose `ProtocolSettings` is Art-Net, sACN or DDP (04's M0 subset: timing FreeRun/FrameLocked, Burst pacing); ports with `Sequential`/`Absolute`/`PortNative` addressing, `ic` (ws2811, ws2812b, sk6812_rgbw, generic_rgb8, generic_rgbw8), colour order, `null_pixels_start`, `reverse`, runs of `String` and `Gap`; embedded `PortOutput` with 04's M0 defaults; full `PatchTable` compile | grouping, `null_pixels_end`, per-port colour profiles/power limits (04), fixtures/DMX/`ChannelTable`, auto-patch, discovery binding, smart receivers |
| Document / commands | none: the loader deserializes `stage/stage.json`, `stage/props.json` and `stage/controllers.json` directly into the imbl `Document` (06 M0 read-only loader, SchemaTag major check) | `StageCommand`s, undo inverses, save, migrations, assets (M1) |
| Exporter | `layout_json` (consumed by `tools/lux-recv` for the spatial PNG) | others |
| Tests | matrix wiring unit tests + bijection proptest; PixelTable invariants (P1–P5) proptest; patch unit tests; demo project load; contribution to the two-track golden frame end-to-end through `tools/lux-recv` (§20.4) | importer corpus, GPU goldens, live-edit tests |

### M1 — Studio

* All 2D/3D parametric models (§5.3–§5.15), panel tiling, point cloud + CSV/JSON import, `csv_points` exporter, hidden nodes, assemblies, locks, scenery/views.
* Full command set for props/groups/subprops/tags/selections/canvases with inverses and gesture coalescing.
* `StageCommand` handlers with inverses for the M0 entities first (`AddProp`, `AddController`, `SetPorts`, `PatchRun`, generic `Set`), saving of the `stage/` files through 06; the stage compile moves to the Compiler thread with Worker fan-out.
* Geometry fast path, `GeometryVersion`, PixelRemap, GPU upload (`StageGpu`), kNN, grid maps.
* Full selection language and `PixelSet::Bitset`.
* Canvases: PlanarOrtho, PlanarPerspective, Cylindrical, Spherical, PropNative; Auto bounds/resolution with hysteresis; footprints; filters Nearest/Bilinear/Mip/Area; WGSL emission.
* Buffer styles: default buffer set 0 (Line: N×1, Matrix: native grid → `GridXY/GridSize`), all per-emitter and group styles; `StageRequests` from 02.
* Mesh props (Vertices mode) and `CustomUv` from mesh UVs.

### M2 — Live

* Stage queries and commands exposed through MCP with good descriptions (with 08): `lux_stage_query` (selection text → counts/bounds), import dry-run reports.
* Show-mode topology policy (`allow_topology_in_show`), surface/fixture live params as slots.
* Performance hardening for 1 M pixel stages (targets in §17.5).

### M3 — Stage

* Importers: xLights rgbeffects/networks/.xmodel, WLED cfg/state/ledmap (files + live fetch), GDTF and OFL; exporters: WLED ledmap/segments, wiring report, glTF stage.
* Fixtures with colour cells in the PixelTable; ChannelTable with Constant/Param/DerivedFromCells; DMX ports and `PatchSegment::Dmx`.
* Ports: grouping, `null_pixels_end`, max_pixels, smart receivers; embedded `PortOutput` brightness, colour profiles and power fields as 04 brings them up; auto-patch; discovery binding (with 04).
* Surfaces: displays/windows, NDI/Spout/Syphon sinks (04), slices, CornerPin/Mesh/Bezier warps, masks, edge blend, black level, PixelRaster (LED processors); CPU subset.
* Mesh props SurfaceSampled/Lines modes; `CustomUv` per-pixel assets.

### M4 — Arrangement

* xLights exporter (models/groups/networks); FPP output config export (with 06).
* Model-name mapping helpers for `.xsq` import (06): xLights model/group/submodel name → our EmitterId/GroupId/SubPropId with fuzzy matching report.
* Submodel import completeness (ranges + subbuffers), faces/states as tagged sub-props (data only).

### M5 — AI

* `ApplyScan` (camera auto-mapping from 08) incl. registration, interpolation, outlier flags.
* AI-assisted stage authoring through commands (08): "create a 16-strand mega tree 4 m tall at…", auto-tagging, auto-grouping by spatial clustering (DBSCAN) — produces normal commands with preview.

### M6 — Scale

* Movers: pan/tilt/gobo/zoom attributes, `AttrSource::Attr` + Frame attribute plane (SC-03-4), beam previs, GDTF multi-break.
* Projector calibration (intrinsics/extrinsics) and projection mapping onto 3D props (Q7).
* Multi-engine stage partitioning by controller (with 01 clustering).

---

## 22. Interfaces with other subsystems

### 22.1 What 03 provides

| Item | Crate | Consumer(s) | Notes |
|---|---|---|---|
| `Stage` (Document part) and all entity types (`Prop`, `PropModel`, `Fixture`, `Group`, `SubProp`, `Assembly`, `Canvas`, `Surface`, `Controller`, `Port`, `PortRun`, `Scenery`, `View`) | lux-stage | 01 (Document), 06 (serialization), 07 (editor), 08 (agents) | `#[derive(DocNode, JsonSchema, specta::Type)]` |
| `StageCommand` + `StageCommandHandler: CommandHandler` | lux-stage | 01 dispatch; 07/08 build envelopes | §16 |
| `StageDirtyDetail` (Geometry/Topology/Membership + ids) | lux-stage | 01 dirty propagation | SC-03-7 |
| `StageCompiler::compile(&Stage, &StageRequests, &mut StageCompileCache) -> CompiledStage` and `ensure(StageRequest)` | lux-stage | 01 (Compiler thread orchestration from M1; Control in M0; published as `CompiledShow.stage`), 02 (on-demand canvases/buffers) | the only stage compile entry point (01 §25 names it; 01's former `compile_pixel_table(&Stage)` entry point is retired, ERRATA E4) |
| `output_doc` types: `ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, `Calibration`, `LookCurve`, `EncodeCurve`, `PowerModel`, `Psu`, `InjectionZone`, `SafetyCaps` (+ `IcRef`, `IcOverride`, `Grouping`, `DeviceTiming`, `InterfaceSel`…) | lux-stage::output_doc (or `lux-output-doc`) | 04 (specifies fields, validates, compiles), lux-color, 06 (serialization), 07 (output editors) | hosted here to keep crate edges acyclic (ERRATA E3) |
| `PixelTable`, `TopologyVersion`, `GeometryVersion`, `EmitterRange`, `StrandRange`, `EmitterClass`, `WireLayout`, `PixelIdentity` | lux-stage | 02 (pixel attrs), 04 (patch→bytes, emitter classes for colour pipeline, Render-side scan override by pixel index), 05 (track scope sizes), 01 (preview pixel streams), 07 (preview), 08 (scan index → identity) | |
| `StageRt` (+ `StageGpu` bind group 1 layout §8.2), `GridMaps`, `KnnTable` | lux-stage | 02 (`FrameCtx.stage`, neighbour access) | |
| `PixelRemap` (identity `(emitter, wire node)`, §8.5) | lux-stage | 01 `PixelRemapJob` / 02 (per-pixel state migration, executed on Render at swap) | keyed on `TopologyVersion` |
| `TopoColumns` view = (`PixelTable.topo` + `BufferColumns`), §9.1 — no separate table ; `BufferKey`, `BufferStyle`, `BufferTables` | lux-stage | 02 (`GridXY/GridSize/PolarProp`, strand attributes) | versioned by `TopologyVersion` |
| `SelectionExpr`, `SelectionKey`, `PixelSet`, `SelectionCache`, query parser/printer (`parse_selection(&str, &Stage) -> Result<SelectionExpr, ParseError>`) | lux-stage | 02 (`sel.*` nodes, domains), 05 (track scopes, masks), 07 (selection UI), 08 (MCP stage tools) | |
| `GeometryView { bounds, centroid, emitters, normals_present }` | lux-stage | 02 (`Geometry` type, `GeoInfo`) | |
| `CanvasTables`, `CanvasSlot`, `CanvasSlotData`, `CanvasProjection::emit_wgsl`, `ProjectionRt`, `ProjFilter`, footprint (`UvFootprint` f32 and `UvFootprint2` vec2) | lux-stage | 02 (projection, `TexAsField`, `FieldToTex`, Texels domain) | `UvFootprint2` is an additive attribute request to 02 |
| `PatchTable` (per-controller `PatchVersion`), `PatchSegment`, `DmxSlot`, `PortParams` | lux-stage | 04 (`compile_output_plan` consumes `&PatchTable` + `&ChannelTable`) | replaces 04's former `PortPixelMap`/`FixtureChannelMaps` (ERRATA E4) |
| `ChannelTable`, `ChannelEntry`, `AttrSource` | lux-stage | 04 (DMX packing), 01/Render (evaluation step; `SlotId`s from 01's `ParamTable`) | |
| `SurfacePlan`, `SurfaceRt`, `SurfacePass`, `SinkHandleKey`, `SurfaceSink` config | lux-stage | Render (02/01 executes passes), 04 (sinks) | |
| `ScanResult` import (`ApplyScan`) | lux-stage | 08 produces `ScanResult` | type defined here |
| Importers (`Importer` trait, `ImportPlan`, `ImportReport`) and exporters (`layout_json`, …) | lux-stage-import | 01 (Import command jobs), 06 (xsq model mapping helper `ModelNameMap`), 07 (import UI), 08 (dry-run reports) | |
| Diagnostics `S0001–S1999` | lux-stage | 07, 08 | |

### 22.2 What 03 consumes

| From | Item | Used for |
|---|---|---|
| **01** | `Id<T>`, `IdGen`, `Document`, `IdMap`, `DocPath`, `ParamPath`, `Command`, `CommandHandler`, `ApplyCx`, `Applied`, `Change`, `DirtyClass`, `DirtySet`, `CompiledShow.stage`, `ShowSwap`/`PixelRemapJob` (Render-side remap at swap), Graveyard, `ParamTable` → `SlotId`, `Diagnostic`, `AlignedBuf`, Worker pool & Compiler thread (M1+), `GroupRef` (gestures), show lock/roles, `safety.config` permission | command handling, compile orchestration, RT publication |
| **02** | `StageRequests` (canvas, buffer-style and kNN requests from graph programs; dependency sets per program), `CanvasSlot` binding conventions (bind groups 1/2), `ProjFilter` usage in `conv.project`, `StateMigrate` for canvas resolution changes, `PixelAttr` list (§7.1) | on-demand compile, WGSL emission contract |
| **04** | Field specifications and validation (`validate_controller_output`) of the `output_doc` types (`ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, colour/power types — defined in `lux-stage::output_doc`, ERRATA E3), `ControllerModelRef` + controller database (port counts, `max_pixels`), `IcRef` / `IcDb` lookups (via lux-ic), `ColorOrder`, `SuggestedController` builder (WLED/xLights import), `SinkHandleKey` semantics, `DiscoveryBinding`/`DeviceEvent` identity (MAC/serial/mDNS), `compile_output_plan(&Stage, &PixelTable, &PatchTable, &ChannelTable, &IcDb, …)` (ERRATA E4), `ScanMode`/`TestPattern` (Render-side override, E13), current estimates for wiring report | patch semantics, surfaces sinks, reports |
| **05** | `TrackScope` uses `SelectionExpr`; Frame surface routing (which tracks feed which composition) | selection consumers |
| **06** | `AssetStore` (sha256 content-addressed assets for point data, fixtures, meshes, masks), project file layout (06 §16.1, single authority for files and tags) & migrations for `luxgraph/stage@1.0.0` etc., M0 read-only loader subset including `stage/stage.json`, FSEQ export coordination (`fpp_channel_outputs`), `.xsq` import needs `ModelNameMap` from us | persistence |
| **07** | Requirements: prop editor operations (gizmos → `SetTransform` gestures), canvas editor, warp editor (`SetWarpPoints`), patch view, import dialogs with dry-run report | command/query design |
| **08** | `ScanResult` production; agent tool usage of `parse_selection`, `Import{dry_run}`, stage commands | camera mapping, AI stage authoring |

---

## 23. Spine changes proposed

All of 03's proposals were decided in `ERRATA-review-1.md` (Spine change verdicts). Accepted items are folded into the spine (`00-architecture.md`) and 01, and are no longer open proposals.

| ID | Verdict | Status in this spec |
|---|---|---|
| SC-03-1 | ACCEPT | **Folded into spine.** `PixelTable` holds geometry/topology only; UVs in `CanvasTables`, grid coordinates in `BufferTables`, plus `PatchTable`, `ChannelTable`, `SurfacePlan`, bundled as `CompiledStage` and published as the single field `CompiledShow.stage: Arc<CompiledStage>` (01 §7.4, ERRATA E4). §8, §17.1. |
| SC-03-2 | ACCEPT | **Folded into spine.** PixelTable order = emitter order, then wire order; `TopologyVersion`/`GeometryVersion`. §8.3–§8.4. |
| SC-03-3 | ACCEPT | **Folded into spine.** World coordinates right-handed, Y-up, metres, +Z toward the audience. §3. |
| SC-03-4 | ACCEPT (M6) | **Folded into spine.** Optional Frame attribute plane for fixture attributes in M6; until then attributes are slots at `/stage/fixtures/{id}/attrs/{attr}`. §11.4, §21 M6. |
| SC-03-5 | ACCEPT with amendment | **Folded into spine.** `OutputId ≡ ControllerId` (pixel/DMX) or `SurfaceId` (video); ports addressed by **physical port number**: `/outputs/{controllerId}/ports/{portIndex}/{param}` (no `{portId}`); stage live params at `/stage/...`. §12.1, §16.1. |
| SC-03-6 | **REJECT** | Rewritten per ERRATA E3: the data-only output document types (`ControllerOutput`, `PortOutput`, `ProtocolSettings`, `UniverseLayout`, `ColorProfile`, `Calibration`, `LookCurve`, `EncodeCurve`, `PowerModel`, `Psu`, `InjectionZone`, `SafetyCaps`) live in `lux-stage::output_doc` (or a tiny `lux-output-doc` crate depending only on lux-core and lux-ic), with field specs owned by 04. Edges: `lux-stage → output_doc`; `lux-output`/`lux-color → lux-stage`; never the reverse. One name, `ProtocolSettings` (no `ProtocolConfig`). Duplicated controller/port fields merged (§12.1 table). Spine §13 updated accordingly. |
| SC-03-7 | ACCEPT | **Folded into spine** (01 §7.2). `DirtySet.stage: StageDirtyDetail { geometry: SmallSet<EmitterId>, topology: bool, membership: bool }`. §16.2. |

No new spine changes are proposed by this revision.

---

## 24. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | Exact xLights geometry parity vs. clean parametric models | (a) replicate xLights' screen-location math exactly per model; (b) exact topology + approximate geometry, with "bake positions" option | **(b)** first (M3), adding exact replication per model type as golden data accumulates; topology (node order/buffers) must be exact from day one because effects depend on it. |
| Q2 | Default PixelTable order | (a) emitter order (K3); (b) controller/port order for contiguous output | **(a)**. Output gather cost is negligible; state stability on re-patch matters more. Revisit only if profiling shows Output packing > 10 % of budget at 1 M px. |
| Q3 | Default projection filter | Bilinear vs Area(k=3) vs Mip | **Area(k=3)** on GPU, **Area(k=2)** on CPU. Bilinear is visibly wrong on sparse props with detailed video. |
| Q4 | Duplicate node numbers in custom grids | (a) centroid + extra preview bulbs; (b) reject; (c) duplicate pixels sharing data | **(a)**; (c) would break "one pixel = one node" and per-pixel state. Re-check against xLights behaviour (VERIFY). |
| Q5 | Where fixture master-dimmer derivation (IntensitySplit) runs | Render (before 04 pipeline) vs Output (04) | **Render**, right before 04's colour pipeline stage, because it changes the per-cell values the pipeline quantizes. Needs 04 sign-off. |
| Q6 | Surfaces on CPU-only engines | (a) unsupported; (b) limited CPU subset; (c) software rasterizer | **(b)** (raster maps and unwarped scaled output). Full warping on SBCs is not a target use case. |
| Q7 | Projector calibration / projection mapping onto 3D props | (a) manual perspective canvas only; (b) camera-based calibration (08) solving projector intrinsics/extrinsics and rendering per-projector views of a 3D scene | **(a)** in M3, **(b)** in M6 together with 08's camera pipeline. |
| Q8 | Store large point clouds inline JSON vs assets | inline always vs threshold | **Threshold 4096 points**: inline below (diffable), `.lxpts` asset above (fast, compact). |
| Q9 | Auto canvas resolution hysteresis threshold | none vs 25 % vs manual-only after first fit | **25 %** with explicit `FitCanvasToMembers` to force; avoids state churn from small edits. |
| Q10 | Should groups have transforms (act as assemblies)? | merge groups & assemblies vs keep separate | **Separate**: groups are many-to-many selection sets; assemblies are a tree for transforms. xLights groups map to groups; users wanting rigid motion create an assembly. |
| Q11 | Fixture cell colour for colour-wheel-only fixtures | ignore colour vs nearest wheel slot | **Nearest slot in CIE Lab (M6)**, intensity-only before that. |
| Q12 | Selection globs: dynamic vs frozen at creation | dynamic (re-match each compile) vs resolve to IDs | **Dynamic** for `NameGlob`/`Tag` (users expect "all arches" to include new arches); explicit `prop:` with an exact name resolves to an ID. Studio displays the live match count. |
| Q13 | Pixel identity when a parametric model's node count changes | identity by wire index (current) vs by spatial proximity | **Wire index** (simple, deterministic). Spatial re-identification is a later optional "smart remap" for point-cloud rescans (M5). |
| Q14 | `allow_topology_in_show` default for desktop | true vs false | **true** on desktop (users fix props during rehearsals), **false** for `--serve` installs with show lock. |

---

Reconciled with ERRATA-review-1 (E-items: E2, E3, E4, E7, E8, E13, E14, E15, E18, E21, E22; spine-change verdicts SC-03-1 to SC-03-7, SC-04-5, SC-08-1/5).
