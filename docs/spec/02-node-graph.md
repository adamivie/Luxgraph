# 02 — Node Graph System

> **Status:** v0.1 draft. **Crates:** `lux-graph` (types, data model, registry, compiler, Pixel IR, SDK traits) and `lux-render` (wgpu + CPU backends, built-in nodes, shader/ISF/Shadertoy/WASM nodes, media sources).
> **Agrees with:** `00-architecture.md` v0.1 and `ERRATA-review-1.md` (normative; it overrides this file wherever they conflict). The spine changes this spec originally proposed were all accepted and are recorded in §23 as folded into the spine.
> **Conventions:** `VERIFY:` marks external facts that must be checked before implementation. "RT thread" means the Render thread (spine §5.1). "Must not allocate" means no heap allocation or deallocation and no blocking syscalls in steady state.

---

## 0. Summary

A LuxGraph *graph* is a typed dataflow document. The Compiler thread (01 §7, SC-2; in M0 the Control thread, synchronously at load) compiles it into an immutable `GraphProgram`. The Render thread executes that program every tick with no allocation. Its central features are:

1. **A rate-aware type system.** Every value has a type (`Frame`, `Texture`, `Field`, …) and a rate (`Compile < Control < Render`, plus `Event`). Lower rates flow into higher ones for free. Going from a higher rate to a lower one requires an explicit reduction node.
2. **Implicit conversions.** When the user wires compatible but different types, the compiler inserts converter nodes automatically, ComfyUI-style. Converters get deterministic IDs so their state survives recompiles.
3. **One per-pixel IR for everything pointwise.** `Field`, `PixelSignal`, pointwise `Frame` filters and `Texture → Frame` projection all lower to a single **Pixel IR**. The compiler fuses chains of these into one GPU compute kernel (WGSL codegen) or one CPU SIMD VM program. A node author writes a pointwise node once and gets both backends.
4. **Changing a parameter value never recompiles.** Each param has a `SlotId` in 01's `RtState.slots`; values are composed from those slots into a flat `ParamBlock` (a uniform buffer on the GPU). Only *structural* edits recompile, and the old program keeps running until the new one is ready.
5. **The Render thread owns node state, not the program.** State is keyed by 01's stable `StateKey` and is carried across recompiles through 01's `ShowSwap` protocol (§8.5), including remapping per-pixel state when the PixelTable's `TopologyVersion` changes.
6. **Faults are isolated per node.** On an error a node outputs Black, LastGood or Bypass. A fault state machine retries and quarantines the node, and the rest of the graph keeps running.
7. **Extension points:** Rust built-ins via the SDK, WGSL shader nodes (Field, Image and Compute flavours, with params reflected from directive comments), ISF and Shadertoy importers, and sandboxed WASM CPU nodes with fuel and memory limits.

---

## 1. Goals and non-goals

### Goals
| # | Goal | Measure |
|---|---|---|
| G1 | Edit → visible ≤ 2 frames for param edits; structural edits never drop frames | Spine §15 |
| G2 | 1M pixels @ 60 Hz GPU; 100k @ 40 Hz CPU on a Pi 5 | Fusion keeps typical clip graphs to ≤ 6 GPU dispatches and ≤ 2 CPU passes over pixels |
| G3 | Zero allocations per frame on the RT thread (CPU backend strictly; GPU backend: no growth, see §23.6) | Counting allocator in CI |
| G4 | Identical graph semantics on GPU and CPU | Parity tests within tolerance (§20) |
| G5 | Live edits do not reset running effects | State migration by `StateKey` |
| G6 | One bad node never blacks out the show | Fault isolation (§8.6) |
| G7 | Graph documents are diffable JSON and forward-migratable | §4.6, §17 |

### Non-goals (for this spec)
* Mixer semantics, blend-mode *policy*, clip launching and the modulation graph belong to `05`. We share the blend-mode *kernels* (§15.6, §22).
* PixelTable construction, canvas definitions and buffer styles belong to `03`. We consume them.
* The output colour pipeline (gamma, white extraction, dithering) belongs to `04`. Graphs work in linear light only.
* Native dynamic-library plugins are out of scope. Extensions are WGSL or WASM only (see §24 Q11).

---

## 2. Crate placement and module map

```
lux-graph/                       (no wgpu dependency; pure data + compiler; builds for wasm32 for UI-side validation)
  types/        PortType, Rate, Elem, TypeAttrs, conversion table
  model/        Graph, NodeInstance, Edge, Subgraph refs, ExposedParam, Preset, GraphCommand
  registry/     NodeTypeId, NodeDescriptor, ParamDescriptor, NodeRegistry
  ir/           Pixel IR (SSA), builder, CSE, constant folding, inliner, WGSL emitter, VM bytecode emitter
  compile/      resolve, validate, infer, convert, rate, cycles, dce, backend select, fuse, schedule, alloc, state plan
  program/      GraphProgram (backend-agnostic description), ParamLayout, ResourcePlan, StatePlan
  sdk/          traits: CpuNode, GpuNode, KernelNode, ControlNode; derive macros re-exported from lux-graph-macros
  diag/         Diagnostic, error codes

lux-render/
  backend/gpu/  wgpu device mgmt, pipeline cache, pass encoding, readback ring, transient arena
  backend/cpu/  aligned planes, Pixel VM (wide::f32x8), rayon pool integration, CPU texture ops
  exec/         GraphRuntime (per-instance), StateStore, fault tracker, frame eval loop
  nodes/        built-in catalogue (§15)
  shader/       WGSL shader node, ISF importer, Shadertoy importer, naga glue
  wasm/         wasmtime host, ABI, fuel/memory policy
  media/        MediaSource trait, image/video/camera/NDI/text sources (decode on Workers)
  blend/        BlendMode kernels (WGSL + CPU) shared with lux-mixer
```

Dependency direction follows spine §13: `lux-graph` depends on `lux-core` and `lux-model` (for IDs, `Command` plumbing and param metadata) and on the stage *view* types from `lux-stage` (PixelTable view, Selection, Canvas, TopoCoord). `lux-render` depends on `lux-graph`. `lux-graph` must not depend on wgpu, tokio or wasmtime. The UI's WASM build of `lux-graph` can then type-check graphs locally for instant port-colour feedback (optional, see §22.7).

---

## 3. Type system

### 3.1 Port types

| Type | Rate | Meaning | GPU representation | CPU representation |
|---|---|---|---|---|
| `Frame` | Render | Pixel buffer over the PixelTable (N pixels), linear RGBW plus optional coverage alpha, plus named surfaces | `rgbw: array<vec2<u32>>` (4×f16 packed with `pack2x16float`), `alpha: array<f32>` (optional), surfaces: texture handles | SoA planes `r,g,b,w: AlignedBuf<f32>` (+`a`), padded to a multiple of 8 lanes; surfaces: CPU images |
| `Texture` | Render | 2D image (RGBA linear), any size, carrying a canvas binding attribute | `texture_2d<f32>` (`Rgba16Float`, optionally `Rgba32Float`), mipmapped on demand | `CpuImage { w, h, data: AlignedBuf<[f32;4]> }` |
| `Field<E>` | Render (lazy) | Function `f(PixelCtx) → E` over 3D position and time; resolution-independent | Not stored; a Pixel IR function, fused into consumers. Materialized as a `FieldBuffer` only at fusion barriers | Same (VM function); materialized as SoA planes |
| `PixelSignal<E>` | Render (lazy) | Function over topology `f(TopoCoord) → E` (strand index, grid x/y, prop index…) | As Field (Pixel IR reading topo attributes) | As Field |
| `Scalar` | Control | `f32` | uniform | `f32` |
| `Vec2/Vec3/Vec4` | Control | `[f32; n]` | uniform | `[f32; n]` |
| `Color` | Control | Linear RGBW + A (`[f32;5]`, W defaults to 0, A to 1) | uniform `vec4 + f32` | `LinColor` |
| `Int` | Control | `i32` (counters, indices, enum selectors) | uniform `i32` | `i32` |
| `Bool` | Control | Gate state | uniform `u32` | `bool` |
| `Trigger` | Event | Zero or more edge events per frame | not on GPU; consumers see `count` and `last_offset` uniforms | `TriggerBurst` (fixed capacity, §3.9) |
| `AudioFeatures` | Control | Bands, RMS, onset, beat phase, BPM, optional stems (from `05`/`lux-io`) | uniform block subset on demand; `AudioTex` for ISF | `&AudioFeatures` |
| `Selection` | Compile | Set of props/pixels | index buffer / range list (`PixelSet`) | `PixelSet` |
| `Geometry` | Compile | Bounds, normals, topology of a selection | storage buffers shared from the PixelTable | `&GeometryView` |

`E` (the element type) ranges over `Elem = { Scalar, Vec2, Vec3, Color }`. The UI shows `Field` ports as `Field·Color` or `Field·Scalar`. When `E` is omitted it means `Color`.

`Int` and `Bool` are additions to spine §6. They are control-rate refinements of `Scalar` and implicitly convertible to and from it. This clarification was accepted and folded into the spine (§23.4).

### 3.2 Rates

```rust
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Serialize, Deserialize)]
pub enum Rate {
    Compile = 0, // fixed for the life of a GraphProgram (Selection, Geometry, structural params)
    Control = 1, // once per render tick (Scalar, Vec, Color, AudioFeatures)
    Render  = 2, // per pixel / per texel (Frame, Texture, Field, PixelSignal)
}
// Trigger is "Event": delivered at Control rate as a burst; it is not part of the ordering lattice.
```

**Rate rules:**
* R1. A value of rate `a` may feed a port expecting rate `b` if `a ≤ b`. A control value becomes a uniform in a render kernel, and a compile value becomes a constant.
* R2. A value may go `Render → Control` only through a **reduction node** (`SampleColor`, `Average`, `Peak`, `PixelProbe`). On the GPU backend these read back asynchronously and their output is **one frame late** (§8.2). The compiler marks them `latency = 1` and the UI shows a clock badge.
* R3. A node's effective rate is the max of its declared rate and its input rates, for nodes declaring `RateBehaviour::Propagate` (e.g. `Math` on a control input is control-rate; `Math` with a Field input becomes a Field op, §3.4).
* R4. Compile-rate subgraphs (all inputs constant, no time dependence) are **constant-folded** at compile time (§6.6).

### 3.3 Type attributes

Types carry compile-time attributes. They do not affect compatibility, but the compiler propagates them:

```rust
pub struct TypeAttrs {
    /// Canvas a Texture lives in; decides the projection for Texture→Frame. None = graph default canvas.
    pub canvas: Option<CanvasId>,
    /// Pixels a Frame/Field/PixelSignal is defined over (∩ of upstream scopes). None = graph scope.
    pub domain: Option<SelectionKey>,
    /// Frames: whether a coverage alpha plane exists.
    pub has_alpha: bool,
    /// Textures: size policy resolved at compile time.
    pub tex_size: Option<TexSize>,
    /// Field/PixelSignal: does it read time? (enables constant folding / caching across frames)
    pub time_varying: bool,
    /// Field: does the expression depend only on topo attrs (then it is really a PixelSignal)?
    pub reads: AttrMask, // POS | UV(k) | TOPO | NORMAL | PIXEL_RAND | TIME | FRAME_LOAD | TEX_SAMPLE
}
```

### 3.4 Type terms and polymorphism

Node ports can be polymorphic. The compiler solves the type variables by unification (§6.3).

```rust
pub enum PortType {
    Frame, Texture,
    Field(Elem), PixelSignal(Elem),
    Scalar, Int, Bool, Vec2, Vec3, Vec4, Color,
    Trigger, AudioFeatures, Selection, Geometry,
}

/// What a descriptor declares. Resolved to PortType by inference.
pub enum PortTypeSpec {
    Exact(PortType),
    /// A type variable, constrained to a class. Same VarId on several ports = same type.
    Var { id: VarId, class: TypeClass },
    /// Same as Var but elementwise-lifted: e.g. Math(a,b) over Scalar, or over Field<Scalar>, Frame…
    Lifted { id: VarId, elem_class: TypeClass },
}

pub enum TypeClass {
    Numeric,     // Scalar | Int | Vec2..4 | Color
    Elem,        // Scalar | Vec2 | Vec3 | Color
    Spatial,     // Frame | Texture | Field(Color) | PixelSignal(Color)
    Pointwise,   // Frame | Field(_) | PixelSignal(_)      (things the Pixel IR can process)
    ControlAny,  // any Control-rate type
    Any,
}
```

**Lifting.** A node declared over `Numeric` with `Lifted` ports (all `Math`, `Clamp`, `Mix`, `Curve`, `Compare` nodes) can be used at three levels:
* **Control level.** Inputs are Scalar or Vec, and the node runs as a `ControlNode`.
* **Pixel level.** At least one input is a `Field<E>`, `PixelSignal<E>` or `Frame`, and the node becomes a Pixel IR op. The result type follows the domain join below.
* **Texture level.** Not lifted automatically. Texture math needs explicit `TexMath` nodes (GPU pass), to avoid accidental per-texel work.

**Domain join** for lifted pixel-level nodes (commutative, associative):

| ⊔ | Control | Field<E> | PixelSignal<E> | Frame |
|---|---|---|---|---|
| **Control** | Control | Field | PixelSignal | Frame |
| **Field** | Field | Field | Field¹ | Frame |
| **PixelSignal** | PixelSignal | Field¹ | PixelSignal | Frame |
| **Frame** | Frame | Frame | Frame | Frame |

¹ A Field combined with a PixelSignal is a function of both position and topology. We type it `Field` (it is still lazy and fusible) and set `reads ⊇ POS|TOPO`, so it cannot be rasterized to a texture (§3.6).

**Spatial-polymorphic nodes.** Filters such as `Kaleidoscope`, `Mirror`, `Rotate` and `Pixelate` declare `input: Var{T, Spatial}` and `output: Var{T}`, with **one implementation per resolved T**:

| Resolved T | Implementation strategy |
|---|---|
| `Field` | Domain warp: re-evaluate upstream at transformed `pos` (inlined, fused) |
| `PixelSignal` | Topology warp: re-evaluate upstream at transformed `TopoCoord` |
| `Texture` | UV remap GPU pass (or CPU image op) |
| `Frame` | Not natively possible (pixels are irregular). The compiler inserts `Frame→Texture (splat)` → texture impl → `Texture→Frame`, and emits warning `W0203 lossy spatial op on Frame` |

### 3.5 Compatibility and implicit conversion matrix

Rows give the source type, columns the destination port type. Legend:
* `=` identical
* `↑` free promotion (rate lift, uniform/constant, no node)
* `A:Name` auto-inserted converter node
* `E:Name` explicit only: the UI offers it on wire drop but does not insert it silently
* `✗` incompatible

| src \ dst | Frame | Texture | Field·C | PixelSig·C | Scalar | Vec* | Color | Trigger | Selection |
|---|---|---|---|---|---|---|---|---|---|
| **Frame** | = | A:Splat | ✗ | ✗ | E:Average¹ | ✗ | E:Average¹ | ✗ | E:Threshold→Sel² |
| **Texture** | A:Project | = | A:TexAsField³ | ✗ | E:Average¹ | ✗ | E:Average¹ | ✗ | ✗ |
| **Field·C** | A:Rasterize | A:FieldToTex⁴ | = | ✗ | E:Probe¹ | ✗ | E:Probe¹ | ✗ | ✗ |
| **PixelSig·C** | A:Rasterize | ✗ (via Frame) | A:↑⁵ | = | E:Probe¹ | ✗ | E:Probe¹ | ✗ | ✗ |
| **Field·Scalar** | A:Rasterize(gray) | A:FieldToTex | A:Gray | ✗ | E:Probe¹ | ✗ | ✗ | ✗ | ✗ |
| **Scalar** | A:Fill(gray) | ✗ | ↑ const field | ↑ | = | ↑ broadcast | A:Gray | A:EdgeDetect⁶ | ✗ |
| **Int / Bool** | ✗ | ✗ | ✗ | ✗ | ↑ | ↑ | ✗ | A:EdgeDetect⁶ | ✗ |
| **Vec3** | ✗ | ✗ | ↑ const | ↑ | ✗ (E:Component) | ↑ (pad/trunc ✗) | A:VecToColor | ✗ | ✗ |
| **Color** | A:Fill | ✗ | ↑ const field | ↑ | E:Luma | E:Components | = | ✗ | ✗ |
| **Trigger** | ✗ | ✗ | ✗ | ✗ | A:Pulse⁷ | ✗ | ✗ | = | ✗ |
| **AudioFeatures** | ✗ | ✗ | ✗ | ✗ | E:AudioBand | E:AudioBand | ✗ | E:Onset/Beat | ✗ |
| **Selection** | A:SelectionMask | ✗ | A:SelectionField⁸ | ↑ | ✗ | ✗ | ✗ | ✗ | = |
| **Geometry** | ✗ | ✗ | ✗ | ✗ | E:GeoInfo | E:GeoInfo | ✗ | ✗ | ✗ |

Footnotes:
1. A reduction (R2). On the GPU it is one frame late. Never auto-inserted, because it adds latency and the user must see that.
2. `Threshold→Selection` produces a *dynamic* selection, which is not compile-rate. That needs a different type (`Mask` = `Field·Scalar`), so the converter actually produces a `Field·Scalar` mask, not a `Selection`. Selections stay compile-rate (see §24 Q8).
3. `TexAsField` samples the texture at `project(canvas, ctx.pos)`. It keeps the value lazy so it can be domain-warped.
4. `FieldToTex` needs the target canvas to have an inverse projection (planar, cylindrical, spherical). It fails with `E0204` for per-prop UV canvases or when `reads ∋ TOPO`.
5. PixelSignal → Field promotion is free: same IR, different UI category.
6. `EdgeDetect`: rising edge when crossing ≥ 0.5 (hysteresis 0.45/0.55). It carries a 1-bit state, keyed to the converter's deterministic ID.
7. `Pulse`: 1.0 on frames with ≥ 1 event, otherwise 0.0. Variant `PulseHold(ms)` is explicit.
8. `SelectionField`: 1 inside, 0 outside (Field·Scalar). Optional edge feather in the explicit variant.

`Vec2 ↔ Vec3 ↔ Vec4` are never implicit, because silent padding hides bugs. `Scalar → VecN` broadcast is implicit.

### 3.6 Auto-inserted converters

```rust
pub struct AutoConverter {
    /// Deterministic: hash(edge_id, converter_kind). Stable across recompiles → stable StateKey.
    pub node_id: NodeId,
    pub kind: ConverterKind,
    pub edge: EdgeId,
    /// Converter params live on the *edge* in the document (EdgeConversionParams) so users
    /// can tweak e.g. projection filter without materializing a node.
    pub params_from_edge: bool,
}

pub enum ConverterKind {
    Project      { canvas: Option<CanvasId>, filter: ProjFilter /* Bilinear | Mip | Area */ },
    Rasterize    { gray: bool },
    Splat        { canvas: Option<CanvasId>, radius_px: f32, fill_holes: bool },
    FieldToTex   { canvas: Option<CanvasId> },
    TexAsField   { canvas: Option<CanvasId> },
    Fill, Gray, VecToColor, EdgeDetect, Pulse, SelectionMask, SelectionField,
}
```

* The UI draws auto-converters as a small glyph on the wire (`07`). The user can **materialize** one into a real node with `GraphCommand::MaterializeConverter`, which keeps the same `NodeId` and therefore the same state.
* `EdgeConversionParams` are stored on `Edge` (§4.1) and are addressable: `/…/graph/edges/{edgeId}/conv/{param}`. Projection filter and splat radius are uniform params. `canvas` is structural.

### 3.7 Parameters are ports

Every modulatable param of a node is also a **param input port**: `PortKey::Param(ParamKey)`. Its type comes from `ParamKind` (§5.2), and it is shown collapsed in the UI until wired.

**Live parameter storage is 01's** (ERRATA E6). Every param slot of a graph instance has one 01 `SlotId`, allocated by the Compiler from the show's `ParamTable` and recorded in `ParamLayout.slot_ids` (§8.1). The value store is `RtState.slots: [SlotState]` (01 §5.3). Its base-value resolution (live value, then arrangement value, then clip-envelope value, then document value, then dezipper) is owned by 01/05/06 and produces `SlotState.smoothed`. 02 has no live-parameter table of its own.

Value resolution for a param slot, each frame (normative composition per ERRATA E6 and 01 §5.3):
```
base   = slots[ParamLayout.slot_ids[p]].smoothed        // 01 SlotState: doc value, live, arrangement and envelope layers already resolved
base   = in-graph connection value if the param port is wired (replaces base; UI shows "driven")
value  = base + ModBlock[p]                              // modulation offset written by 05 through ModSink (depth, polarity, curve applied by 05)
value  = clamp(value, range) unless descriptor.allow_overrange
ParamBlock[p] = value
```
* 02 owns `ModSink`/`ModBlock` (the per-instance offset buffer). `05` writes offsets through `ModSink::add(slot, value)`. 06's arrangement layer and 02's live recall/morph (§16.2) write `SlotState` fields only, never the `ParamBlock` or `ModBlock` directly.
* The ordering is fixed by 01 §8.1 (ERRATA E19): `05` writes modulation offsets into `ModBlock` during tick step 3. In-graph control steps run in step 4, and the final `ParamBlock` is composed just before the graph's render steps (§8.2). The result is that 05 modulation and in-graph wiring compose without either knowing about the other.
* A param port can also take a **Render-rate** input (e.g. a `Field·Scalar` into `Brightness.amount`) if the param is declared `pixel_varying: true`. The param then becomes a per-pixel IR input. Only kernel nodes allow this.

### 3.8 Frame semantics

| Aspect | Rule |
|---|---|
| Index space | `i ∈ [0, N)` where N = `PixelTable.len()` (from `03`). One `Frame` always spans all N pixels |
| Colour | Linear light, scene-referred, `≥ 0`. Values > 1 are allowed (HDR headroom) up to `FRAME_MAX = 64.0` |
| W channel | **Explicit additive white request**, in the same linear units, relative to the output's calibrated white (see §22.4). Generators write `W = 0` unless they have a white param. `04` merges explicit W with RGB→W extraction |
| Alpha | Optional coverage plane. Absent means opaque (α = 1) for all pixels in the domain and α = 0 outside it. Kernels write only domain pixels. Non-domain pixels are cleared to `(0,0,0,0, α=0)` once per materialization |
| Premultiplication | Colour is **premultiplied** by α in storage. All blend kernels assume premultiplied input |
| Surfaces | `SmallVec<[(SurfaceId, TextureSlot); 2]>` attached at compile time. Blend nodes blend matching surfaces with the same mode; unmatched surfaces pass through |
| Sanitization | Every **program output** Frame passes through a fused `sanitize` epilogue: `NaN→0`, `±Inf→0/FRAME_MAX`, `<0→0`, `>FRAME_MAX→FRAME_MAX`, α clamped to `[0,1]`. Counted per node in debug builds (§8.6) |

### 3.9 Triggers

```rust
#[derive(Copy, Clone)]
pub struct TriggerEvent {
    pub offset: f32,     // 0..1 position within the current frame interval (sub-frame timing)
    pub value: f32,      // velocity / intensity (MIDI velocity/127, 1.0 default)
    pub source: u32,     // opaque tag (note number, beat index) for nodes that care
}
pub struct TriggerBurst { len: u8, overflow: u8, ev: [TriggerEvent; 8] } // fixed capacity, no alloc
```
Overflow beyond 8 events per frame drops the extra events and increments `overflow`. That is acceptable: more than 8 events in one 16 ms frame is noise for lighting.

---

## 4. Graph data model

### 4.1 Core document types (`lux-graph::model`)

```rust
pub type GraphId = Ulid; pub type NodeId = Ulid; pub type EdgeId = Ulid; pub type PresetId = Ulid;

#[derive(Serialize, Deserialize, Clone)]
pub struct Graph {
    pub schema: SchemaTag,                 // "luxgraph/graph@1.0.0"
    pub id: GraphId,
    pub kind: GraphKind,
    pub name: String,
    pub nodes: IndexMap<NodeId, NodeInstance>,   // IndexMap: stable order for diffs
    pub edges: IndexMap<EdgeId, Edge>,
    pub interface: GraphInterface,         // ports when used as subgraph / effect / content
    pub exposed: IndexMap<ExposedKey, ExposedParam>,
    pub presets: IndexMap<PresetId, Preset>,
    pub settings: GraphSettings,
    pub meta: GraphMeta,                   // author, description, tags, thumbnails, created/modified, origin
    pub ui: serde_json::Value,             // opaque UI data (groups/comments/frames/viewport) owned by 07
}

#[derive(Serialize, Deserialize, Clone)]
pub struct NodeInstance {
    pub id: NodeId,
    pub ty: NodeTypeRef,                   // "lux.gen.plasma@1", "lux.subgraph", "user.shader:<sha256 AssetRef>"
    pub label: Option<String>,
    pub params: BTreeMap<ParamKey, ParamValue>,  // only non-default values are stored
    pub dynamic_ports: Vec<DynPort>,       // variadic inputs (LayerStack N inputs), stable PortKeys
    pub bypass: bool,                      // default bypass (live bypass is a live slot in 01 RtState.slots)
    pub on_error: Option<ErrorPolicy>,     // None = descriptor default
    pub backend_pref: BackendPref,         // Auto | PreferCpu | PreferGpu
    pub subgraph: Option<SubgraphRef>,     // for lux.subgraph nodes
    pub pos: [f32; 2],                     // UI position (in doc so remote UIs agree)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Edge {
    pub id: EdgeId,
    pub from: PortRef,                     // (node, output PortKey)
    pub to: PortRef,                       // (node, input PortKey) — at most one edge per input
    pub conv: Option<EdgeConversionParams>,
}

pub struct PortRef { pub node: NodeId, pub port: PortKey }
pub enum PortKey { Out(SmolStr), In(SmolStr), Param(ParamKey), Dyn(Ulid) }

pub enum GraphKind {
    Content,     // clip content: no required Frame input; output "out": Frame
    Effect,      // insert effect: input "in": Frame → output "out": Frame
    Library,     // reusable subgraph with arbitrary interface
    Control,     // control-only graph: outputs Scalars/Triggers (e.g. reusable modulator built from nodes; consumed by 05)
}

pub struct GraphInterface {
    pub inputs: Vec<InterfacePort>,   // realised inside the graph as GraphInput nodes
    pub outputs: Vec<InterfacePort>,  // realised as GraphOutput nodes
}
pub struct InterfacePort { pub key: SmolStr, pub ty: PortTypeSpec, pub label: String, pub required: bool }

pub struct GraphSettings {
    pub default_canvas: Option<CanvasId>,     // None = canvas of track scope (from 05) or stage default
    pub default_tex_size: TexSize,            // Canvas | Fixed(w,h) | Scale(f32)
    pub seed: u64,                            // graph-level random seed (mixed with node ids)
    pub time_mode: TimeMode,                  // ClipTime | ShowTime | Beat (what generators' "t" means)
    pub prefer_backend: BackendPref,
}
```

**Invariants** (checked by `validate`, and by the command layer before applying an edit):
* I1. Every `Edge.to` input port has at most one edge. (`Out` ports fan out freely.)
* I2. Edges reference existing nodes and existing ports (after dynamic-port expansion). Commands that delete nodes delete incident edges in the same undo step.
* I3. `GraphInput` and `GraphOutput` nodes correspond 1:1 with `interface` ports (keys match).
* I4. A `Content` graph has exactly one output `out: Frame`, optionally with extra `Control` outputs (exported to 05 as clip signals). An `Effect` graph has `in: Frame` and `out: Frame`.
* I5. Node and edge IDs are unique within the graph. Expanded subgraph IDs are namespaced (§4.3) and never collide.
* I6. `params` only contains keys present in the node type's descriptor for the *declared version* (migrations fix this up, §17).

### 4.2 Graph instances

A graph *document* can be used in several places (clips, inserts). Each use is a **graph instance**, and instances never share runtime state. 02 is the single owner of this enum (ERRATA E9); 05, 06 and 01 reference it and never extend it themselves:

```rust
pub enum GraphOwner {
    /// Clip content. `voice` distinguishes concurrent instances of the same clip on one track:
    ///   voice 0 = the shared instance, used by the session slot and by every timeline placement
    ///             of that clip on the track (06 §6.3);
    ///   voice 1 = the second instance, used for overlaps: retrigger/crossfade of the same clip (05)
    ///             or overlapping placements of the same clip, i.e. self-crossfades (06).
    Clip   { track: TrackId, clip: ClipId, voice: u8 },
    Transition { track: TrackId },                      // clip/scene transition graph instance (05 SC-05-6)
    Insert { owner: InsertOwner, insert: InsertId },   // InsertOwner = Track(TrackId) | Bus(BusId) | Master; stable InsertId
    Modulator { id: ModulatorId },                      // Control graphs used by 05
    Preview  { session: Ulid },                         // UI-only preview instance (§8.9)
}
/// = hash(GraphOwner); stable across renames and recompiles. This is the `instance` field of 01's
/// `StateKey` (01 §7.6). One name only: 01's former `InstanceKey` is this type, and 02 owns the hash definition.
pub struct GraphInstanceId(pub u64);
```

There is no `TimelineAlt` variant (ERRATA E9 replaces it with `Clip { voice: 1 }`). Because the voice is part of the hash, an A→A crossfade never makes two live instances collide on the same `StateKey`s.

### 4.3 Subgraphs

```rust
pub enum SubgraphRef {
    /// Embedded copy, edited in place. Inner node params addressable by path (§4.4).
    Inline(Box<Graph>),
    /// Reference to a library graph asset. Instance can override exposed params only.
    Linked { library: LibraryGraphId, version: GraphVersion, follow: FollowPolicy /* Pinned | LatestMinor | Latest */ },
}
```

* **Expansion.** At compile time, subgraph nodes are expanded (inlined) recursively. Inner node IDs become `NodeId::derive(outer_id, inner_id)` = ULID-shaped `blake3(outer‖inner)[..16]`. This is deterministic, so inner state keys are stable. (Derived inner IDs are recomputed on every load and never stored as content hashes, so blake3 is allowed here; every *persisted* content hash is sha256, per SC-06-6 and ERRATA E17.)
* **Recursion guard.** Depth ≤ 16, and a linked graph may not (transitively) contain itself → `E0102 recursive subgraph`.
* **Exposed params.** `ExposedParam` maps one outer param to one or more inner targets:

```rust
pub struct ExposedParam {
    pub key: ExposedKey,               // e.g. "speed"
    pub label: String,
    pub targets: SmallVec<[(NodeId, ParamKey, MapCurve); 2]>, // one knob → many inner params (macro-like)
    pub descriptor: ParamDescriptor,   // range/unit/default may be narrower than the inner param's
    pub group: Option<String>,         // UI grouping
}
pub enum MapCurve { Linear { lo: f32, hi: f32 }, Exp { lo: f32, hi: f32, k: f32 }, Table(SmallVec<[(f32,f32);8]>) }
```

* An exposed param becomes a normal param on the subgraph node, so it can be modulated, mapped and given a slot. At compile time, an exposed param writes to *its own* slot, and each inner target slot is computed by a fused `ParamMap` control step (cheap affine or table op), or folded away when the map is identity.
* Inner params that are **not exposed** in a `Linked` subgraph are frozen to the library values. In `Inline` they are addressable directly.
* **Group into subgraph** and **explode subgraph** are commands (§4.7). Both preserve node IDs where possible, so state survives: grouping keeps inner IDs and re-derives runtime IDs. A one-time `StateRename` map is emitted so state migrates (§8.5).

### 4.4 Parameter paths (extends spine §7)

| What | Path |
|---|---|
| Node param in a clip graph | `/tracks/{trackId}/clips/{clipId}/graph/nodes/{nodeId}/params/{param}` (spine) |
| Exposed param of a subgraph node | `/…/graph/nodes/{subgraphNodeId}/params/{exposedKey}` |
| Inner param of an *inline* subgraph | `/…/graph/nodes/{subgraphNodeId}/graph/nodes/{innerId}/params/{param}` (recursive) |
| Edge conversion param | `/…/graph/edges/{edgeId}/conv/{param}` |
| Insert effect graph (exposed params) | `/tracks/{trackId}/inserts/{insertId}/params/{exposedKey}`, `/buses/{busId}/inserts/{insertId}/params/{…}`, `/master/inserts/{insertId}/params/{…}` — stable `insertId`, see §23.1 (accepted with SC-05-1) |
| Node live bypass | `/…/graph/nodes/{nodeId}/bypass` (Bool, live slot in 01 `RtState.slots`) |
| Graph-level preset morph | `/…/graph/presets/morph` (Scalar 0..1 between `morph_a` and `morph_b`) |

Paths are resolved at compile time by the Compiler: each path gets a 01 `SlotId` from the show's `ParamTable` (01 §7.4), and `ParamLayout` records, per graph param slot (`ParamSlotId`, the index into the instance's `ParamBlock`), that `SlotId`. `ParamLayout.by_path` is a Compiler/Control-side convenience. The RT thread never parses paths.

### 4.5 Presets (summary; full detail in §16)
* `NodePreset`: values for one node type (library-level, shared across graphs).
* `Preset` (graph-level): a snapshot of exposed params, or optionally all params, of a graph instance.
* Clip *param snapshots* are graph-level presets stored in the clip's graph, recallable with morph.

### 4.6 Serialization example

```json
{
  "schema": "luxgraph/graph@1.0.0",
  "id": "01J9Z6Q4W8K3M2N5P7R9T1V3X5",
  "kind": "Content",
  "name": "Plasma over trees",
  "settings": { "default_canvas": null, "default_tex_size": "Canvas", "seed": 7, "time_mode": "ClipTime", "prefer_backend": "Auto" },
  "interface": { "inputs": [], "outputs": [ { "key": "out", "ty": "Frame", "label": "Out", "required": true } ] },
  "nodes": {
    "01J9Z6R0A1": { "ty": "lux.field.plasma@1", "params": { "scale": 2.5, "speed": 0.3 }, "pos": [0, 0] },
    "01J9Z6R0A2": { "ty": "lux.ctl.lfo@1",      "params": { "shape": "Sine", "rate": { "beats": 4.0 } }, "pos": [-220, 120] },
    "01J9Z6R0A3": { "ty": "lux.fx.hue_shift@1", "params": {}, "pos": [220, 0] },
    "01J9Z6R0A4": { "ty": "lux.struct.graph_output@1", "params": { "key": "out" }, "pos": [440, 0] }
  },
  "edges": {
    "01J9Z6S001": { "from": ["01J9Z6R0A2", {"Out": "value"}], "to": ["01J9Z6R0A3", {"Param": "amount"}] },
    "01J9Z6S002": { "from": ["01J9Z6R0A1", {"Out": "field"}], "to": ["01J9Z6R0A3", {"In": "in"}] },
    "01J9Z6S003": { "from": ["01J9Z6R0A3", {"Out": "out"}],  "to": ["01J9Z6R0A4", {"In": "in"}],
                    "conv": { "Rasterize": { "gray": false } } }
  },
  "exposed": { "speed": { "label": "Speed", "targets": [["01J9Z6R0A1", "speed", {"Linear": {"lo": 0, "hi": 2}}]] } },
  "presets": {}
}
```

(`hue_shift` on a Field input resolves to its Field implementation. The edge into `graph_output` gets an auto `Rasterize`, and its params are recorded only once the user tweaks them.)

### 4.7 Graph edit commands

These are `Command` variants owned by `lux-model` and applied on the Control thread with undo (`01`; handlers receive 01's `ApplyCx`). They are not part of M0: the M0 loader deserializes hand-written graph JSON directly into the Document and there are no commands or undo (ERRATA E15, §21). Each produces a `GraphPatch` for clients and marks the graph dirty with a `DirtyKind`:

| Command | Fields | DirtyKind |
|---|---|---|
| `AddNode` | graph, NodeInstance | Structural |
| `RemoveNodes` | graph, [NodeId] (incident edges removed) | Structural |
| `Connect` | graph, Edge (replaces any existing edge into `to`) | Structural |
| `Disconnect` | graph, EdgeId | Structural |
| `SetParam` | graph, node, ParamKey, ParamValue | `Value` if uniform param; `Structural` if structural param (enum flagged `structural`, asset, selection, text) |
| `SetParams` (batch) | graph, [(node, key, value)] | max of above |
| `SetEdgeConv` | graph, edge, params | Value / Structural |
| `MoveNodes` | graph, [(NodeId, pos)] | `UiOnly` (no compile) |
| `SetBypass` (committed) | node, bool | Value (bypass is runtime-selectable, §8.6) |
| `SetErrorPolicy`, `SetBackendPref` | node, … | Structural |
| `GroupIntoSubgraph` | graph, [NodeId], name | Structural + StateRename |
| `ExplodeSubgraph` | graph, NodeId | Structural + StateRename |
| `ExposeParam` / `UnexposeParam` | graph, ExposedParam | Structural (new slot) |
| `MaterializeConverter` | graph, EdgeId | Structural (same NodeId) |
| `SetGraphSettings` | graph, GraphSettings | Structural |
| `SavePreset` / `DeletePreset` / `RecallPreset` | graph, PresetId, … | Value (recall), none (save) |
| `LinkSubgraph` / `UnlinkSubgraph` / `UpdateLinkedVersion` | node, … | Structural + StateRename |
| `ReplaceNodeType` | node, new NodeTypeRef (with param carry-over by key/type) | Structural |
| `PasteGraphFragment` | graph, fragment (IDs re-minted, map returned) | Structural |

`Value` edits do not recompile. They use 01's value-only fast path (01 §7.3, ERRATA E5): after apply, Control pushes `ControlEvent::SetDocValue { slot, value, epoch }` for each changed param path that exists in the current `ParamTable`, and Render writes it into `SlotState.doc_value`. ParamBlock composition reads slots (§3.7), so the edit is visible on the next tick. There is no 02-side defaults array and no `ArcSwap` read by Render. Live performance tweaks never go through `SetParam`. They are LiveOps that reach Render as `ControlEvent::SetSlot { slot, value, source: SourceTag, … }` and write the slot's live layer (`SlotState.live_value`, 01 §5.3). In M0 the only live writes come from the CLI (`lux-engine run --set path=value`), which Control turns into `ControlEvent::SetSlot`.

---

## 5. Node registry and descriptors

### 5.1 Node type identity

```rust
pub struct NodeTypeRef { pub ns: SmolStr, pub name: SmolStr, pub major: u16 }  // "lux.gen.plasma@1"
// User nodes: ns = "user.shader" | "user.wasm" | "user.isf" | "user.shadertoy", name = the asset's sha256 AssetRef (hex 64)
```
* User node type names are persisted in graph JSON, so they use the sha256 `AssetRef` of 06 (SC-06-6, extended by ERRATA E17). blake3 is used only for non-persisted cache keys (pipeline cache §6.14, wasm module cache §13.1) and for derived inner NodeIds (§4.3).
* The major version changes when ports or params change incompatibly. The registry keeps every major version a project might reference (old versions stay available, or are kept as migration shims, §17.2).
* Minor changes (new optional param with default, new output) do not bump the major version.

### 5.2 Descriptors

```rust
pub struct NodeDescriptor {
    pub ty: NodeTypeRef,
    pub minor: u16,
    pub category: Category,              // Generator | Field | Topology | Filter | Composite | Control | Audio | Media | Convert | Structure | Debug
    pub label: &'static str,
    pub doc: &'static str,               // markdown; also served to 08 for LLM grounding
    pub keywords: &'static [&'static str],
    pub inputs: Cow<'static, [PortDescriptor]>,
    pub outputs: Cow<'static, [PortDescriptor]>,
    pub params: Cow<'static, [ParamDescriptor]>,
    pub variadic: Option<VariadicSpec>,  // e.g. LayerStack: input template + min/max count
    pub backends: BackendSet,            // KERNEL | GPU | CPU | CONTROL (bitflags)
    pub rate: RateBehaviour,             // Fixed(Rate) | Propagate
    pub stateful: Statefulness,          // Stateless | PerNode | PerPixel | PerProp
    pub default_on_error: ErrorPolicy,
    pub bypass_route: Option<(SmolStr, SmolStr)>,
    pub latency_frames: u8,              // reductions/readbacks = 1 on GPU
    pub cost_hint: CostHint,             // per-pixel ALU estimate, used for fusion duplication decisions
    pub deterministic: bool,             // false for camera/NDI/video wall-clock nodes
}

pub struct PortDescriptor { pub key: &'static str, pub label: &'static str, pub ty: PortTypeSpec, pub required: bool, pub doc: &'static str }

pub struct ParamDescriptor {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: ParamKind,
    pub modulatable: bool,
    pub structural: bool,          // changing it recompiles (implied for Asset/Selection/Text/Enum{structural})
    pub pixel_varying: bool,       // may accept Field·Scalar input (kernel nodes only)
    pub allow_overrange: bool,
    pub group: Option<&'static str>,
    pub doc: &'static str,
}

pub enum ParamKind {
    Float { min: f32, max: f32, default: f32, curve: Curve /* Lin|Log|Exp(k)|Sq */, unit: Unit, step: Option<f32> },
    Int   { min: i32, max: i32, default: i32 },
    Bool  { default: bool },
    Enum  { options: &'static [(&'static str, &'static str)], default: u32 },   // (key, label)
    Color { default: LinColor, alpha: bool, white: bool },
    Vec   { n: u8, min: [f32;4], max: [f32;4], default: [f32;4], unit: Unit },  // positions use Unit::StageMeters
    Angle { default_deg: f32 },
    Rate  { default: RateValue },          // Hz | Beats(f32) | Bars(f32) — tempo-syncable speed
    Gradient { default: GradientDef },     // stops in linear light; compiled to a 256-entry LUT texture/array
    Palette  { default: PaletteRef },      // project palette by id or inline list
    Curve    { default: CurveDef },        // transfer curve; 256-entry LUT
    Seed,                                  // u32; "reroll" UI
    Trigger,                               // momentary button → TriggerBurst; mappable to MIDI notes
    Text  { default: &'static str, multiline: bool },          // structural
    Asset { kind: AssetKind },                                 // Image | Video | Font | Shader | Wasm | Lut3D; structural (rebind fast-path §6.10)
    Selection,                                                 // structural (compile-rate)
    Canvas,                                                    // structural
}

pub enum Unit { None, Percent, Seconds, Beats, Hz, Degrees, StageMeters, Pixels, Db, Kelvin }
```

`ParamKind` determines its slot footprint in the `ParamBlock`: Float, Int, Bool, Enum, Angle, Seed → 1 slot; Rate → 2 (value and mode); Color → 5; Vec n → n. Gradient, Palette and Curve → a LUT resource plus 1 slot (LUT id). Edits to the LUT stops count as `Value`-dirty and re-upload the LUT, without a recompile.

### 5.3 Registry

```rust
pub struct NodeRegistry { types: HashMap<NodeTypeRef, Arc<dyn NodeType>>, by_category: …, user: UserNodeCache }

pub trait NodeType: Send + Sync + 'static {
    fn descriptor(&self) -> &NodeDescriptor;
    /// Called by the compiler when the node needs a concrete descriptor for its resolved types
    /// (e.g. variadic count, shader-reflected params). Default: static descriptor.
    fn resolve_descriptor(&self, inst: &NodeInstance, ctx: &ResolveCtx) -> Result<Cow<NodeDescriptor>, Diagnostic> { Ok(Cow::Borrowed(self.descriptor())) }
    /// Build backend implementation(s) for the resolved types. Called on the Compiler thread or Workers
    /// (on Control in M0, where Control runs the one synchronous compile); may allocate.
    fn build(&self, req: &BuildRequest) -> Result<BuiltNode, Diagnostic>;
    /// Param migration from older minor/major (pure).
    fn migrate_params(&self, from: (u16, u16), params: &mut BTreeMap<ParamKey, ParamValue>) -> Result<(), Diagnostic> { Ok(()) }
}

pub enum BuiltNode {
    Kernel(Box<dyn KernelNode>),            // contributes Pixel IR; fusible; may also have a control part
    Gpu(Box<dyn GpuNodeFactory>),           // explicit GPU passes (texture ops, particles, ISF)
    Cpu(Box<dyn CpuNodeFactory>),           // explicit CPU step (WASM, CPU texture ops, text layout)
    Control(Box<dyn ControlNodeFactory>),   // control-rate only
    Dual { gpu: Box<dyn GpuNodeFactory>, cpu: Box<dyn CpuNodeFactory> }, // non-kernel nodes with both impls
    Expand(Graph),                           // macro node: replaced by a graph fragment (e.g. xLights-style composite effects)
}
```

User nodes (WGSL, ISF, Shadertoy, WASM) register lazily: the registry looks up `UserNodeCache` by sha256 `AssetRef`, and reflection or compilation runs on a Worker. Until a user node is ready, the compiler treats it as `Pending`: the old program stays live (§6.12).

---
## 6. Compiler

### 6.1 Pipeline

```
Graph (Document) + Registry + StageView(PixelTable, Selections, Canvases) + EngineCaps
   │
   ├─ 1 resolve        : node types, descriptors, migrate params, expand subgraphs & macro nodes
   ├─ 2 validate       : invariants I1–I6, required inputs, dangling refs
   ├─ 3 infer          : type variables via unification; domain join; attributes
   ├─ 4 convert        : insert AutoConverters on mismatched edges
   ├─ 5 rate           : effective rates; latency marks
   ├─ 6 fold           : constant-fold Compile-rate, time-invariant subgraphs
   ├─ 7 cycles         : SCC; legal only through Feedback pairs
   ├─ 8 dce            : keep nodes reachable from outputs / taps / side-effect sinks
   ├─ 9 backend        : per node GPU / CPU / Kernel / Control; transfer insertion
   ├─10 lower          : Kernel nodes → Pixel IR functions
   ├─11 fuse           : maximal fusible regions → kernels (one per region × domain)
   ├─12 schedule       : Control steps → CPU steps → GPU passes; deterministic topo order
   ├─13 allocate       : liveness → transient slot assignment; pinned/persistent resources
   ├─14 codegen        : WGSL modules / VM bytecode; pipeline creation (Workers, cached)
   ├─15 state plan     : StateKeys (01 §7.6), signatures, migrations; contribution to 01 StatePlan + fresh objects
   └─16 emit           : GraphProgram + Diagnostics
```

Phases 1–13 and 15 are pure functions of their inputs (deterministic, and testable without a GPU), apart from the construction of fresh state objects at the end of phase 15. Phase 14 is the only phase that touches the device. The whole pipeline runs inside the Compiler thread's job (01 §7.1). The Compiler fans out per-graph work and phase 14 (codegen, shader and pipeline compiles) to Workers and gathers the results, and phase 14 is cached. In M0 there is no Compiler thread: Control runs one synchronous full compile at load, with fusion off and CPU VM bytecode only (§21).

### 6.2 Resolve and validate

```
fn resolve(graph, registry, depth=0) -> FlatGraph:
    if depth > 16: error E0102
    for node in graph.nodes (IndexMap order):
        ty = registry.get(node.ty) or { emit E0101 missing type; replace with MissingNode(outputs per last-known ports → Black/Zero) }
        params = node.params; ty.migrate_params(stored_version, &mut params)?
        desc = ty.resolve_descriptor(node, ctx)?
        match ty.build-kind-hint:
            Subgraph(ref) => inner = load(ref); flat_inner = resolve(inner, depth+1)
                             namespace ids: derive(node.id, inner_id); wire GraphInput/Output to outer edges
                             map exposed params → ParamMap control nodes
            Expand(fragment) => same as Subgraph with fragment
            _ => push FlatNode{ id, desc, params, … }
    return FlatGraph
```

`MissingNode` exists so that loading a project from a newer version (or one missing a plugin) never fails. The graph still runs, the missing node outputs Black or zero, and the diagnostic is shown on the node.

### 6.3 Type inference

Types are terms. Type variables have classes. Inference is Hindley–Milner-lite: there is no let-polymorphism, and the constraints are equalities plus subtyping-by-conversion.

```
fn infer(fg: &FlatGraph) -> Result<Types, Diags>:
    // 1. fresh variables for every Var/Lifted port (scoped per node instance)
    // 2. edge constraints: for edge (u.out → v.in): add Flow(type(u.out), type(v.in))
    // 3. worklist solve:
    loop until no change:
        for Flow(a, b):
            if a, b both concrete:
                if a == b or promotes(a,b): ok
                elif converter(a,b) exists: mark edge NeedsConversion(kind)        // decided in phase 4
                else: E0201 type mismatch (a → b) at edge
            elif a concrete, b var with class C:
                if a ∈ C: bind b := a
                elif exists c ∈ C with converter(a,c) of kind Auto: bind b := preferred(a,C) // table below
            elif a var, b concrete: symmetric (bind a := b if b ∈ class(a))
            else: defer
        for Lifted groups: result := join(domain of each input) (§3.4 table), elem := unify elems
    // 4. defaulting: remaining vars → class default (Numeric→Scalar, Elem→Color, Spatial→Field·Color, Pointwise→Field·Color)
    // 5. attributes: forward dataflow pass in topo order (canvas, domain ∩, has_alpha, time_varying, reads)
```

**Preferred binding when a variable could be satisfied via conversion** (keeps graphs lazy as long as possible):

| Source | Var class | Bind var to |
|---|---|---|
| Texture | Pointwise | Field·Color (via `TexAsField`) |
| Texture | Spatial | Texture (no conversion) |
| Frame | Spatial | Frame (Frame impl, possibly lossy warning) |
| Scalar | Elem | Scalar |
| Color | Pointwise | Field·Color (constant) |

Determinism: worklist order is edge order in the IndexMap, so the same document always infers the same types. Ambiguities that defaulting cannot resolve produce `E0202 ambiguous type` with the involved ports listed.

### 6.4 Conversion insertion

For each edge marked `NeedsConversion(kind)`: create a `FlatNode` of the converter type with `id = derive(edge.id, kind)`, split the edge in two, and copy `edge.conv` params into the converter. If an `E`-class (explicit-only) conversion was needed, emit `E0203 needs explicit conversion: insert {Name}` with a quick-fix payload for the UI (`07`) and the MCP agent (`08`).

### 6.5 Rate analysis

A forward pass assigns `node.rate = max(declared, inputs)` for `Propagate` nodes. A Render→Control edge that is not through a reduction node is error `E0301`. Every reduction node gets `latency = 1` on the GPU backend (and `0` on the CPU backend, where the reduction can run synchronously after the pixel pass, §8.2).

### 6.6 Constant folding

A node is foldable if it is deterministic, not time-varying, all its inputs are Compile-rate or folded constants, and all its params are non-modulatable or currently unmapped. Remark: a *modulatable* param that has no modulation and no mapping is still treated as non-foldable, because a mapping can be added live without a recompile (it writes `ModBlock`). Folding therefore applies only to:
* LUT construction (gradients, curves, palettes)
* Selection algebra (`SelectionUnion`, etc.)
* geometry queries (`GeoInfo` → bounds)
* pure-structure expressions (e.g. `GraphInput` defaults in library graphs)

This keeps the param-edit-without-recompile guarantee intact.

### 6.7 Cycles and feedback

Graphs are DAGs except where a cycle goes through a **`Feedback`** node. Each `Feedback` node is split into `FeedbackRead` (a source that outputs the value written in the previous frame) and `FeedbackWrite` (a sink).

```
fn check_cycles(fg):
    split every Feedback node F into F.read (no inputs) and F.write (no outputs), sharing persistent resource R_F
    sccs = tarjan(fg)
    for scc in sccs where |scc| > 1 or has self-loop:
        E0401 "cycle without Feedback node": report one concrete cycle path (DFS within scc) for UI highlight
    // after split the graph must be a DAG
```

Feedback semantics:
| Aspect | Rule |
|---|---|
| Delay | Exactly one render tick. `FeedbackRead` at frame k returns what `FeedbackWrite` received at frame k−1 |
| Types | Frame, Texture, Scalar/Vec/Color (control feedback), Field is **not** allowed (lazy; it must be materialized: the compiler inserts `Rasterize` before `FeedbackWrite` and the read side yields Frame) |
| Initial value | Param `init`: Black/Zero (default), or "copy first input" |
| Reset | On clip launch (if `reset_on_launch`), on time discontinuity, on PixelTable size change without remap, and by `reset` trigger input |
| Stage topology change | A Frame feedback buffer is per-pixel state (§8.5) and follows its pixels through 03's `PixelRemap`, on both backends, at the swap: a pixel that survives (same `(emitter, wire node)` identity) keeps its history at its new index, an added pixel starts at the initial value, a removed pixel's history is dropped. This holds for count-preserving edits (emitter reorder, `reverse`) and count changes alike. The buffer is never migrated by prefix copy (its planes would mix); without a remap it resets. A geometry-only change keeps the history untouched |
| Texture-space history | Today a `Feedback` node carries Frames only: a Texture wired into it is projected onto the pixels first (`Texture → Frame` conversion), so its history is per-pixel and remaps as above. Persistent texture or canvas-space history (a texture feedback node, trails on a canvas) is not per-pixel: a pixel remap never touches it, and a topology change that keeps the canvas resolution keeps it as is (texels do not move; only the UVs that sample them may). Its resolution is part of its signature, so a canvas resolution change (a structural change, §6.13) gives it a fresh texture that its `migrate_into` fills by resampling the old one (§8.5, Render side, step 2), or starts at the initial value when the node declares no migration |
| Safety | `FeedbackWrite` sanitizes and clamps its input to `[0, FRAME_MAX]`, so runaway feedback saturates instead of producing Inf/NaN. No energy-conservation limit is enforced. Feedback-style FX nodes default their `decay` param to < 1 |
| Resource | Persistent double buffer (ping-pong) keyed by `StateKey(F.id, "fb")`. Not pooled |
| Multiple Feedback nodes | Independent; evaluation order of writes is irrelevant because reads all see previous-frame values |

### 6.8 Dead-code elimination

Roots are: `GraphOutput` nodes, *active* preview taps (§8.9), and side-effect sinks (`TriggerOut`, `ClipSignalOut`, `FeedbackWrite` whose `FeedbackRead` is live). Nodes not reachable backwards from the roots are dropped from the schedule. They are *still type-checked* so the UI shows errors, but they cost nothing at runtime. When a stateful node is temporarily disconnected, its state keys drop out of the `StatePlan`. The objects are retired to the Graveyard's state grace pool and kept for `STATE_GRACE = 60 s` (01 §7.6, §8.5 here), so reconnecting during a show re-injects them and does not reset the effect. Render never keeps orphans.

### 6.9 Backend selection

Inputs: `EngineCaps { gpu: Option<GpuCaps>, cpu_threads, f16_storage: bool, timestamp_query: bool }`, node `BackendSet`, and `backend_pref`.

```
fn select_backend(node, caps, pref) -> Backend:
    if node.rate == Control: return Control
    if caps.gpu.is_none(): return node.backends ∋ CPU|KERNEL ? Cpu : Unsupported   // Unsupported → E0501 + Black output
    match (node.backends, pref):
        (has KERNEL, _)       => KernelGpu (unless pref == PreferCpu → KernelCpu)
        (has GPU, Auto)        => Gpu
        (has CPU only, _)      => Cpu
        (has both, PreferCpu)  => Cpu
```

**Transfer insertion** (GPU engine with CPU nodes):
* `GPU → CPU` edge: insert `Readback` (async map, ring of 3 staging buffers). The **consumer sees frame k−1 data** → latency mark plus warning `W0502 CPU node behind GPU node adds 1 frame latency`.
* `CPU → GPU` edge: insert `Upload` (`queue.write_buffer` from a pinned CPU buffer). This happens in the same frame, with no latency.
* Heuristic: if a CPU node sits between two GPU regions, the compiler checks whether a CPU implementation of the downstream kernel region is cheaper than the round trip (`cost_hint × N` vs readback latency). By default it keeps the GPU and accepts the latency. (`PreferCpu` on the downstream nodes changes this.)

A CPU-only engine (Pi, CI) compiles every Kernel node to the CPU VM. Nodes with only a GPU implementation (most WGSL shader nodes, ISF, Shadertoy) become `Unsupported` → Black plus `E0501`. §24 Q4 covers the planned naga→VM translation that removes most of these cases.

### 6.10 Structural param fast paths ("rebind")

Some structural changes do not need a full recompile:
| Change | Fast path |
|---|---|
| Asset swap (image/video file) of the same kind | `RebindAsset` message to the node's runtime: new `MediaSource` built on a Worker, swapped via the node's command ring. The program is unchanged |
| Text param change | Re-layout and re-raster on a Worker → swap glyph atlas |
| Gradient/curve/palette stops | LUT re-upload (Value-dirty) |
| Selection change with the same pixel count class | Recompile *only* the index buffers and domain uniforms (phase 13 resource patch), with no shader recompile because kernels take the domain as a buffer binding |
| Enum flagged `structural: false` | Branch on a uniform inside the kernel (`switch`). Used for low-cost variants (wave shape, blend mode) |

### 6.11 Pixel IR lowering and fusion (overview; IR detail in §7)

Every `KernelNode` implements `fn lower(&self, b: &mut IrBuilder, inputs: &[IrValue], params: &ParamRefs) -> Result<SmallVec<[IrValue; 2]>, Diagnostic>`.

`IrValue`s are typed SSA values that are **functions of an implicit pixel context** (`PixelCtx`, §7.1). Lowering simply builds the expression DAG. Fusion decides which values are *materialized* (written to a buffer) and which are *inlined* into their consumers.

**Fusion rules**

A value `v` produced by a kernel node is **materialized** iff any of:
* M1. It is a program output, a preview tap, a `FeedbackWrite` input, or a `Readback` input.
* M2. It is consumed by a non-kernel node (GPU pass, CPU node), e.g. a Frame into a Texture blur after splat.
* M3. It has ≥ 2 consumers *and* `inline_cost(v) × (consumers − 1) > MATERIALIZE_THRESHOLD` (default: 24 ALU-op equivalents per pixel). Cheap values (constants, `pos`, simple arithmetic) are duplicated.
* M4. It is consumed under ≥ 2 *different* warped contexts (domain warps) and `inline_cost(v) × contexts > WARP_DUP_LIMIT` (default 64). Exponential blow-up protection: if the inlined size of any kernel exceeds `MAX_KERNEL_OPS` (default 4096 IR ops), the compiler materializes the largest shared subexpression and retries.
* M5. It reads a `Frame` that is produced in the same region under a *different* pixel index (a neighbour access: blur along strand, topo shift). Neighbour reads require the producer to be materialized first (a barrier).
* M6. It crosses a domain boundary (Pixels domain ↔ Texels domain).

A **kernel** is then the set of IR values needed to compute one or more materialized values that share a domain and have no barrier between them. All materialized outputs of the same domain whose dependencies are satisfied at the same schedule point are grouped into **one kernel with multiple outputs**.

```
fn fuse(ir: &IrGraph, mats: &Set<IrValue>) -> Vec<Kernel>:
    // levels: barrier depth = longest path counting only materialized→consumer edges that are barriers (M2,M5,M6)
    for v in mats: level[v] = 1 + max(level[m] for m in materialized deps of v reachable without passing another mat) ; 0 if none
    group mats by (domain, level) → one Kernel each
    for each kernel: body = transitive IR deps of its outputs, stopping at materialized values (become loads)
                     CSE + constant fold + dead-op elimination
    return kernels sorted by level
```

Typical results:
| Graph | Kernels |
|---|---|
| `Plasma(Field) → HueShift → Brightness(LFO) → out` | 1 kernel (+ sanitize epilogue fused) |
| `Video(Texture) → Project → Blend(Multiply) ← SphereField → out` | 1 GPU texture upload/decode pass + 1 kernel (projection, sphere, blend fused) |
| `Chase(PixelSignal) → Trails → Blur(strand) → out` | kernel 1 (chase + trails, state load/store inline) → kernel 2 (strand blur reads materialized) |
| `ISF(Texture) → Kaleidoscope(Texture) → Project → out` | ISF render pass → kaleido render pass → 1 kernel |

### 6.12 Scheduling

```rust
pub enum Step {
    Control(ControlStepId),                  // control-rate node eval (incl. ParamMap, Lfo, Math…)
    ComposeParams,                           // base+wired+mod → ParamBlock; upload uniforms (GPU)
    Cpu { node: NodeSlot },                  // CPU node process()
    CpuKernel { kernel: KernelId },          // VM run over domain (rayon-parallel chunks)
    Upload { src: CpuRes, dst: GpuRes },
    GpuPass { node: NodeSlot },              // node encodes its own passes
    GpuKernel { kernel: KernelId },          // compute dispatch
    Clear { res: ResSlot, domain_complement: bool },
    ReadbackIssue { src: GpuRes, ring: ReadbackRingId },   // copy_buffer_to_buffer + map_async after submit
    ReadbackConsume { ring: ReadbackRingId, dst: ControlSlot }, // at start of next frame (try_map; never wait)
    FeedbackSwap { fb: FeedbackId },
}
```

**Order within one graph program**
1. `ReadbackConsume` for all rings: polled without blocking. If a map is not yet complete, the previous value is kept and `stale_readbacks` is incremented.
2. Control steps, in topological order of the control-rate subgraph. (Control nodes only depend on control or compile values, or on readback values from the previous frame.)
3. `ComposeParams`.
4. CPU steps and CPU kernels, in topological order. (On the GPU engine, these only consume control values, CPU-produced data, or readbacks.)
5. Uploads.
6. GPU passes and kernels, in topological order, encoded into the frame's shared `CommandEncoder` (owned by the render loop in `01`/`05` so mixer passes go in the same submit).
7. `ReadbackIssue`, registered to run after submit.
8. `FeedbackSwap` (pointer swap; no copy).

Ties in topological order are broken by `(level, NodeId)` so schedules are deterministic (golden tests depend on this).

### 6.13 Resource allocation

```rust
pub enum ResourceDesc {
    FrameBuf { alpha: bool },                         // N pixels; size implied by PixelTable
    FieldBuf { elem: Elem },                          // N × elem, for materialized Field/PixelSignal
    Texture { w: u32, h: u32, fmt: TexFmt, mips: bool },
    Buffer { bytes: u64, usage: BufUsage },           // node-specific scratch (e.g. particle sort keys)
}
pub enum Lifetime {
    Transient { first: StepIdx, last: StepIdx },      // pooled
    Exported,                                          // program outputs: live until mixer consumed them this frame
    Pinned,                                            // never aliased (LastGood policy, taps)
    Persistent(StateKey),                              // survives frames and recompiles (feedback, trails, particles)
}
```

**Allocation algorithm** (linear scan, per `ResourceDesc` equivalence class):
```
intervals = all Transient values sorted by first
free: HashMap<ResourceDesc, Vec<VSlot>>; active: BinaryHeap by last (min)
for iv in intervals:
    while active.peek().last < iv.first: s = active.pop(); free[s.desc].push(s)
    slot = free[iv.desc].pop() or new VSlot(iv.desc)
    assign iv → slot; active.push(slot with last = iv.last)
```
* **Virtual slots → arena.** A `GraphProgram` lists its `TransientRequirements` (a count per `ResourceDesc`). The show-level `TransientArena` (owned by `lux-render`, sized by the Compiler when it assembles the `CompiledShow`, 01 §7.4) holds `max` over all graphs that are evaluated *sequentially* (all graphs, because the RT thread evaluates graph instances one after another). Exported slots are separate: one per evaluated instance (`05` tells us the maximum concurrent clip instances, including transitions).
* **Textures.** Pooling is keyed by exact `(w,h,fmt,mips)`. Sizes from `TexSize::Canvas` are resolved at compile time from `03` canvases. Changing a canvas resolution is a structural change.
* **Memory budget.** If `arena + persistent` exceeds `EngineCaps.mem_budget`, compilation fails for the *new* program only (`E0601 memory budget`). The old program keeps running.
* **Invariant A1:** two values assigned the same slot have disjoint `[first,last]` intervals. This is property-tested (§20.3).

### 6.14 Codegen and pipeline creation

* WGSL text is generated per kernel (§7.4). Its key is `blake3(wgsl_text ‖ bind_layout ‖ caps)`, looked up in a `PipelineCache` (an in-memory LRU plus an on-disk wgpu `PipelineCache` where the backend supports it — VERIFY: wgpu `PipelineCache` availability is backend-dependent, Vulkan only at time of writing).
* Pipelines are created on Worker threads, fanned out by the Compiler job. `wgpu::Device` is `Send + Sync`, and `create_compute_pipeline` blocks only the calling Worker. Validation errors are captured with `device.push_error_scope(ErrorFilter::Validation)` / `pop_error_scope()` around creation, and surfaced as `E0701 shader compile error` mapped back to node IDs through a WGSL source map (kernel line ranges → node ID).
* **Warm-up (no first use on Render).** A pipeline is not finished when `create_*_pipeline` returns: drivers may defer part of the backend compile to the first dispatch or draw (lavapipe JIT-compiles every shader with LLVM on first use, and its texture functions per texture/sampler state). Every pipeline is therefore executed once on the thread that created it, before a plan that records it can reach Render (`lux_render::gpu::warm`): the `PipelineCache` warms each pipeline it creates with a `1 × 1 × 1` dispatch on scratch bindings sized from reflection; device-wide fixed pipelines (system kernels, mixer kernels, `comp.blend`) are created and warmed once per device; and the GPU half's build repeats the first use of each texture-reading pipeline with the very textures and sampler it reads (live **read-only** bindings only — buffers and storage targets are always scratch, so no running epoch's state is touched). Render only records and submits. On a software adapter the warm-up of a *live* recompile still shares the one queue with Render (01 §8.4 timing guarantees hold for hardware adapters only).
* CPU VM bytecode is generated synchronously (fast, a few µs per kernel).

### 6.15 Incremental compilation

| Cache | Key | Invalidated by |
|---|---|---|
| Resolved node (descriptor, migrated params structure) | `(NodeTypeRef, minor, structural param values hash)` | registry change, structural param edit |
| Inferred types | whole flat graph structural hash | any structural edit (cheap: < 1 ms for 500 nodes) |
| Pixel IR per kernel node | `(node id, resolved types, structural params)` | node edit |
| Kernel WGSL + pipeline | WGSL text hash | IR change in that kernel only |
| VM bytecode | IR hash | same |
| Resource plan | schedule hash | any schedule change |

A structural edit to a single node typically recompiles one kernel (≈ 1–30 ms of shader compile on a desktop) and reuses everything else.

### 6.16 Compile coalescing and swap policy

Normative per ERRATA E5 and SC-2: there is one serial Compiler thread doing latest-wins whole-show compiles (01 §7.1, §7.5). Per-graph generation coalescing runs **inside** the Compiler thread's job. Only the Compiler assembles the `CompiledShow`; Control only publishes it.

```
Control thread:
  on apply: DirtySet (GRAPH(g) for structural edits) → CompileJob { doc snapshot, dirty, prev, prev_plan } to the Compiler
            (latest-wins: newer dirt accumulates while a job runs; intermediate snapshots are never compiled)
Compiler thread (one job at a time):
  for each dirty graph instance G: gen[G] = latest generation in this snapshot   // coalesces slider drags on structural params
  fan out per-graph phases (§6.1) and phase 14 codegen / shader / pipeline compiles to Workers; gather results
  if newer dirt for G has already arrived (pending gen > gen[G]), G's Worker jobs may be abandoned early; G keeps its
    previous program in this outcome and is compiled in the next job. Superseded results are dropped on the Compiler.
  reuse unchanged GraphPrograms from prev by Arc; assemble CompiledShow + StatePlan + new_states → CompileOutcome
Control thread:
  publish only: ArcSwap::store(show); swap_ring.push(ShowSwap); retire the previous show after the epoch ack (01 §7.6)
```
* While a compile is pending, the old program keeps rendering, and the UI shows a "compiling" badge (patch event `GraphCompileState::Pending`).
* On compile **failure**, the old program keeps running and diagnostics are published. If there is no previous program (a new clip), the instance renders Black and is marked `Failed`.
* Target latency for structural edits that hit caches: ≤ 2 frames from command to visible. Shader compiles on a cold cache are allowed to exceed this; the swap is still glitch-free.

### 6.17 Diagnostics

```rust
pub struct Diagnostic {
    pub code: DiagCode,            // E0101…, W0203…
    pub severity: Severity,        // Error | Warning | Info
    pub at: DiagLocation,          // Node(NodeId) | Edge(EdgeId) | Port(PortRef) | Param(NodeId, ParamKey) | Graph | ShaderSpan{node, line, col}
    pub message: String,
    pub fix: Option<QuickFix>,     // InsertConverter{edge, kind} | SetParam{…} | ReplaceNode{…} | InsertFeedback{cycle}
}
```

| Code | Meaning |
|---|---|
| E0101 | Unknown node type (MissingNode substituted) |
| E0102 | Recursive / too-deep subgraph |
| E0103 | Missing required input |
| E0104 | Dangling edge / unknown port |
| E0201 | Type mismatch |
| E0202 | Ambiguous type |
| E0203 | Needs explicit conversion |
| E0204 | Conversion impossible for this canvas (no inverse projection / topology-dependent) |
| W0203 | Lossy spatial op on Frame (auto splat/project round trip) |
| E0301 | Render→Control without reduction |
| E0401 | Cycle without Feedback |
| E0501 | No backend available for node on this engine |
| W0502 | Readback latency introduced |
| E0601 | Memory budget exceeded |
| E0701 | Shader compile/validation error |
| E0702 | ISF/Shadertoy translation error |
| E0801 | WASM module invalid / ABI mismatch |
| W0901 | Node exceeded time budget in last N frames (runtime-reported) |

---

## 7. Pixel IR

### 7.1 Pixel context

```rust
/// Attributes available to Pixel IR. Pixel domain: from PixelTable (03). Texel domain: synthesized.
pub enum PixelAttr {
    Pos,                  // vec3 stage meters (world)
    PosNorm,              // vec3 normalized to graph-domain bounds [0,1]^3 (bounds from Geometry)
    Normal,               // vec3 (if prop provides; else 0)
    Uv(CanvasSlot),       // vec2 canvas UV in [0,1]^2 for canvas k (precomputed per pixel by 03)
    UvFootprint(CanvasSlot), // f32 approximate pixel footprint in UV units (for mip LOD)
    PropIndex,            // u32 dense index of prop in PixelTable
    PropLocalIndex,       // u32 index of the pixel within its prop (node order)
    PropLen,              // u32 pixel count of prop
    StrandId, StrandIndex, StrandLen, // strand/segment topology (03)
    StrandU,              // f32 = StrandIndex / max(StrandLen-1,1)
    GridXY, GridSize,     // vec2/uvec2 prop native 2D buffer coords (buffer style, 03)
    PolarProp,            // vec2 (angle 0..1, radius 0..1) around prop's buffer center
    PixelIndex,           // u32 global index i
    PixelRand,            // f32 stable hash(i, graph seed) in [0,1)
    PropRand,             // f32 stable hash(prop_id, seed)
}
```

Topology attributes come from `03`'s `TopoColumns`, which is 03's view over `PixelTable.topo` plus the active `BufferColumns` set (03 §8–§9; there is no separate `TopoColumns` table). Topology columns are uploaded once per `TopologyVersion`, and positions, normals and UVs once per `GeometryVersion` (a geometry-only change is a uniform/buffer update, never a recompile). Both are storage buffers shared by all programs. A Pixel IR function that reads an attribute the domain cannot provide (e.g. `StrandIndex` in the Texels domain) fails with `E0204`.

### 7.2 IR

```rust
pub struct IrGraph { ops: Vec<IrOp>, types: Vec<IrTy> }   // SSA: value id = op index
pub enum IrTy { F32, Vec2, Vec3, Vec4, U32, Bool }        // Color = Vec4 (rgb, w) + separate alpha F32 where needed
pub enum IrOp {
    Const(ConstVal),
    Attr(PixelAttr),                       // reads current context (possibly warped, see Ctx)
    Param { slot: ParamSlotId, ty: IrTy }, // uniform read from ParamBlock
    Derived { slot: DerivedSlotId, ty: IrTy }, // uniform computed by a KernelNode's control part (phase accumulators)
    Time(TimeField),                        // t_phase-safe fields only (§7.6)
    Unary(UnOp, Val), Binary(BinOp, Val, Val), Ternary(TriOp, Val, Val, Val), // add mul mix clamp smoothstep fma…
    Builtin(Builtin, SmallVec<[Val; 4]>),   // sin cos atan2 pow exp fract floor length dot cross normalize …
    Noise(NoiseKind, SmallVec<[Val; 3]>),   // Simplex2/3/4, Perlin3, Worley3(F1/F2), Value3, Fbm{oct,lac,gain} (oct is const)
    Color(ColorOp, SmallVec<[Val; 3]>),     // hsv2rgb rgb2hsv oklab↔lin luma kelvin2rgb
    Lut { lut: LutId, x: Val },             // gradient/curve/palette lookup (1D, linear filtered)
    LoadFrame { res: ResSlot, idx: IdxExpr }, // idx = Current | Neighbor(TopoNeighbor) | Absolute(Val)
    LoadField { res: ResSlot, idx: IdxExpr },
    SampleTex { res: TexSlot, uv: Val, lod: LodExpr },
    StateLoad { res: PersistentSlot }, StateStore { res: PersistentSlot, v: Val }, // per-pixel state at current idx
    WithCtx { overrides: CtxOverride, body: SubgraphRef },  // only before inlining; eliminated by inliner
    Select(Val /*bool*/, Val, Val),
    Output { port: u8, v: Val },
}
pub enum CtxOverride { Pos(Val), Uv(CanvasSlot, Val), Topo { strand_u: Option<Val>, grid_xy: Option<Val>, prop_local: Option<Val> } }
```

* Control flow is limited to `Select` (branchless) inside generated kernels. Loops appear only as const-count unrolled `Fbm` octaves or `Builtin` helpers in the prelude. *User* WGSL Field shaders can contain loops; they are opaque `Call`s into the user's function (§10), which forbids inlining warps through them unless the user function takes the context as a parameter (it does, by convention).
* **Inliner.** `WithCtx` is eliminated by re-emitting the referenced subgraph with `Attr` reads substituted by the override values (memoized by `(value, ctx-hash)`). That is how domain warps (`Kaleidoscope`, `Twist`, `Mirror` on Fields) fuse.
* **Passes.** inline → constant-fold → algebraic simplify (x*1, x+0, mix(a,a,t)) → CSE (hash-consing) → dead-op elimination → schedule ops (topological; neighbour loads first).

### 7.3 Neighbour access (topology-aware filters)

`IdxExpr::Neighbor(TopoNeighbor)` resolves through adjacency tables provided by `03`:
```rust
pub enum TopoNeighbor { StrandPrev(u8), StrandNext(u8), GridOffset(i8, i8), SpatialKnn(u8 /*k index*/) }
```
* Strand prev/next are computed arithmetically within a strand range (with clamp, wrap or zero at ends, per filter param).
* Grid offsets use a per-prop `grid → pixel index` map (`-1` for holes).
* `SpatialKnn` uses a precomputed k-nearest-neighbour table (k ≤ 8, built by `03` or lazily by us on a Worker on the first request, keyed by `GeometryVersion`; not in M0).

Neighbour loads force materialization of the producer (fusion rule M5).

### 7.4 WGSL codegen

Kernel template (Pixels domain):

```wgsl
// ---- generated: kernel K12 (nodes: 01J9Z6R0A1 plasma, 01J9Z6R0A3 hue_shift, sanitize) ----
struct Params { v: array<vec4<f32>, PARAM_VEC4S> };          // ParamBlock as vec4 array (std140-friendly)
struct Frame { t: f32, dt: f32, beat: f32, frame_idx: u32, n_domain: u32, _pad: vec3<u32> };
@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<uniform> F: Frame;
@group(0) @binding(2) var<storage, read> domain_idx: array<u32>;      // compact pixel indices (or identity flag)
@group(1) @binding(0) var<storage, read> px_pos: array<vec4<f32>>;     // shared PixelTable columns (03)
@group(1) @binding(1) var<storage, read> px_uv0: array<vec2<f32>>;
@group(2) @binding(0) var<storage, read_write> out0_rgbw: array<vec2<u32>>;
@group(2) @binding(1) var<storage, read_write> out0_a: array<f32>;

#include_prelude   // lux noise/color/hash helpers (textually injected; WGSL has no includes)

@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= F.n_domain) { return; }
    let i = domain_idx[gid.x];
    let pos = px_pos[i].xyz;
    // plasma
    let v0 = P.v[0].x;                         // scale
    let v1 = P.v[0].y;                         // derived: phase (accumulated on CPU)
    let p  = pos * v0;
    let s  = sin(p.x + v1) + sin(p.y * 1.3 - v1) + sin(length(p.xy) + v1 * 0.7);
    var c  = lux_hsv2rgb(vec3<f32>(fract(s * 0.25), 1.0, 1.0));
    // hue_shift
    c = lux_hue_rotate(c, P.v[0].z);
    // sanitize epilogue
    c = clamp(select(c, vec3<f32>(0.0), c != c), vec3<f32>(0.0), vec3<f32>(64.0));
    out0_rgbw[i] = vec2<u32>(pack2x16float(c.rg), pack2x16float(vec2<f32>(c.b, 0.0)));
    out0_a[i] = 1.0;
}
```

* **Bind group layout.** Group 0 holds per-program uniforms and the domain, group 1 the shared PixelTable columns (bound once per frame for all kernels), group 2 per-kernel I/O. This gives at most 4 bind groups (wgpu's default `max_bind_groups` = 4; VERIFY on target adapters, notably GL/WebGPU limits).
* **Storage buffer count.** The default `max_storage_buffers_per_shader_stage` = 8 (VERIFY per adapter). Kernels that would exceed it are split by the fuser, which materializes an intermediate.
* **f16.** If `Features::SHADER_F16` is available, an alternative codegen path uses `array<vec4<f16>>` storage. Otherwise (the default) it uses `pack2x16float`/`unpack2x16float`, which are core WGSL builtins. GPU packs saturate finite |x| > 65504 to ±65504 before packing (WGSL leaves `pack2x16float` indeterminate there, and adapters disagree); NaN and ±inf pass through for the sanitize to zero. Every hand-written pack goes through the one shared helper, `lux_pack2`/`lux_pack4` in `lux-graph/src/wgsl/pack.rs`, and the CPU twin `pack_f16x2` saturates the same way; a lint test in `lux-render` fails on any other call of `pack2x16float`.
* **Identity domain.** If the domain is all N pixels, a specialization constant (WGSL `override`) skips the `domain_idx` indirection.
* **Texels domain.** A 2D dispatch over `(w,h)` with workgroup `16×16`, `pos = canvas_unproject(uv)` emitted from `03`'s `CanvasProjection::emit_wgsl()`, writing to a storage texture `texture_storage_2d<rgba16float, write>` (rgba16float storage support: VERIFY it is in the WebGPU core storage format list; fall back to rgba32float or a render pass if not).

### 7.5 CPU Pixel VM

```rust
pub struct VmProgram { code: Box<[VmInsn]>, n_regs: u16, consts: Box<[f32]>, outputs: Box<[VmOut]> }
#[repr(u8)] pub enum VmOpcode { LdAttr, LdParam, LdConst, Add, Sub, Mul, Div, Fma, Min, Max, Clamp, Mix, Sin, Cos, …, Noise3, Hsv2Rgb, Lut, LdFrame, LdNeighbor, SampleTex, StLoad, StStore, Select, Out }
pub struct VmInsn { op: VmOpcode, dst: u16, a: u16, b: u16, c: u16, imm: u32 }
```

* **SoA lanes.** Registers are `wide::f32x8` (vec3 values take 3 registers). The VM processes **chunks of 8 domain pixels** and loops over the program for each chunk. To amortize dispatch overhead, it processes *blocks* of 256 pixels per instruction (32 chunks in an inner loop), so `match op` costs roughly once per 256 pixels per instruction.
* **Register file.** `n_regs × 32 chunks × 8 lanes × 4 B` per worker, preallocated per rayon worker thread by the Compiler (Control in M0) when it builds the program, moved to Render through `ShowSwap`, and stored in the `GraphRuntime`.
* **Parallelism.** Blocks are distributed via rayon on the dedicated render pool (spine §4). On a Pi 5 (4 cores), use 3 workers plus the RT thread.
* **Transcendentals.** Polynomial approximations (sin/cos/exp/log with ≤ 2 ulp in [−π, π] after range reduction) are shared with the WGSL prelude. GPU builtins are not bit-identical to these, so parity tests use tolerances.
* **Noise.** One reference implementation (simplex/perlin/worley with a fixed permutation-free hash, e.g. PCG-hash based) is written twice, in WGSL and Rust. Golden tests pin outputs.

### 7.6 Time precision

`f32` time loses sub-millisecond precision after about 2.3 hours (ulp of 8192 s ≈ 1 ms; ulp at 10 days ≈ 62 ms). Rules:
* T1. Time is kept as `f64` on the CPU.
* T2. Kernels **never** receive absolute time directly. They receive **phases**: `Derived` uniforms computed by the node's control part in `f64` and wrapped to a node-appropriate period, e.g. `phase = (phase + speed·dt) mod 1` (free mode), or `phase = fract(beat · rate)` (sync mode). `IrOp::Time` exposes only `dt`, `beat_fract` and `clip_t_wrapped` (clip time mod 3600 s).
* T3. Integrating speed (rather than computing `t·speed`) means a modulated speed never makes the pattern jump. This is a live-show requirement.
* T4. Noise "time" axes use a wrapped `f64` offset re-centred every 2^12 s with a 16 s crossfade (in the node's control part). That avoids visible jumps in long-running installs.

---
## 8. Runtime evaluation

### 8.1 Program and runtime split

```rust
/// Immutable, produced by the Compiler (with Workers), shared via Arc inside CompiledShow. No interior mutability.
pub struct GraphProgram {
    pub instance: GraphInstanceId,
    pub generation: u64,
    pub backend: BackendKind,                 // Gpu | Cpu
    pub steps: Box<[Step]>,
    pub control_nodes: Box<[ControlNodeSpec]>,
    pub kernels: Box<[KernelSpec]>,           // pipeline handle (GPU) or VmProgram (CPU) + bindings
    pub nodes: Box<[NodeSpec]>,               // non-kernel nodes: factory-built impl templates
    pub params: ParamLayout,
    pub resources: ResourcePlan,              // virtual slots, persistent descs, transient requirements
    pub state_plan: StatePlan,
    pub outputs: Box<[ProgramOutput]>,        // "out" → Exported slot; control outputs → ClipSignal ids
    pub taps: Box<[PreviewTap]>,
    pub diagnostics: Arc<[Diagnostic]>,
    pub source_map: Arc<SourceMap>,           // kernel/step → node ids (for faults & profiling)
}

/// Mutable, owned exclusively by the Render thread. One per live graph instance.
pub struct GraphRuntime {
    program: Arc<GraphProgram>,
    param_block: AlignedBuf<f32>,             // composed values (§3.7)
    mod_block: AlignedBuf<f32>,               // ModBlock: offsets written by 05 through ModSink (tick step 3); owned by 02
    derived: AlignedBuf<f32>,                 // kernel control parts' derived uniforms
    node_impls: Box<[NodeImplBox]>,           // CPU/GPU/Control impl objects (built by the Compiler, moved in through ShowSwap)
    faults: Box<[FaultState]>,                // per NodeSlot
    readbacks: Box<[ReadbackRing]>,
    vm_scratch: Box<[VmScratch]>,             // per worker (CPU backend)
    timing: Box<[NodeTiming]>,                // EMA of cpu µs / gpu µs per node
    trigger_bufs: Box<[TriggerBurst]>,        // control-rate trigger values per output port
}
```

`ParamLayout`:
```rust
pub struct ParamLayout {
    pub n_slots: u32,
    pub slots: Box<[ParamSlotInfo]>,          // per slot: node, key, kind, range, offset, len, wired_from: Option<ControlValueId>
    pub slot_ids: Box<[SlotId]>,              // per ParamSlotId: the 01 SlotId in RtState.slots, allocated by the Compiler from ParamTable
    pub by_path: HashMap<ParamPathHash, ParamSlotId>, // used by Compiler/Control/05 only, never by RT
}
```
Per ERRATA E5/E6 there is no `defaults` array, `ParamDefaultsUpdate`, `LiveParamTable` or `LiveBindingId`: document values live in `SlotState.doc_value` (written by `ControlEvent::SetDocValue`) and live values in the other `SlotState` layers (01 §5.3).

### 8.2 Per-frame evaluation (RT thread)

```
fn eval_instance(rt: &mut GraphRuntime, fx: &FrameCtx, enc: Option<&mut wgpu::CommandEncoder>, arena: &mut TransientArena)
    -> InstanceResult /* exported Frame slot + control outputs + status */ {

    let p = &*rt.program;
    // (1) readbacks from previous frame (non-blocking)
    for rb in rt.readbacks: rb.try_consume()            // keeps last value if not ready

    // (2) control steps
    for step in p.control_steps():
        guard(rt, step.node, || rt.node_impls[step.node].control().eval(&ControlCtx{fx, params:&rt.param_block, …}))

    // (3) compose params
    compose(&mut rt.param_block, fx.slots /* 01 RtState.slots, .smoothed */, &p.params.slot_ids, wired values, &rt.mod_block)  // §3.7
    for k in kernel nodes with control part: guard(rt, k, || k.prepare(&PrepareCtx{fx, params, derived:&mut rt.derived}))
    if gpu: queue.write_buffer(uniform_buf(p), 0, bytes(param_block ‖ derived ‖ frame_uniforms))

    // (4)-(6) CPU steps, uploads, GPU passes in schedule order
    for step in p.render_steps():
        match step {
            Cpu{node}        => guard(rt, node, || impl.process(&mut CpuIo::bind(arena, step), &EvalCtx{…})),
            CpuKernel{k}     => vm::run(&p.kernels[k], arena, &rt.param_block, &rt.derived, &mut rt.vm_scratch, fx.pool),
            GpuPass{node}    => guard(rt, node, || impl.encode(enc, &GpuIo::bind(arena, step), &GpuEvalCtx{…})),
            GpuKernel{k}     => encode_dispatch(enc, &p.kernels[k], arena),
            Clear{…}         => …,
            Upload{…}        => queue.write_buffer(…),
            ReadbackIssue{…} => rt.readbacks[r].issue(enc, …),   // copy now; map_async registered post-submit by render loop
            FeedbackSwap{f}  => persistent(f).swap(),
        }
    apply_fault_outputs(rt, arena)    // faulted nodes: Black / LastGood / Bypass substitution (§8.6)
    InstanceResult { out: p.outputs.exported_slot, signals: …, status }
}
```

* **CPU backend reductions.** The pixel pass is synchronous, so reductions (`Average`, `Probe`) run in the same frame, after their producer (latency 0).
* **GPU errors inside a pass** (e.g. out-of-memory on a lazily created resource) are impossible by construction, because all resources are created at install. Device loss is handled by `01` (§18).
* **Time per instance** is measured with `Instant` around the whole function (CPU) and, when `TIMESTAMP_QUERY` is available, with GPU timestamps per kernel. Results go to `NodeTiming` and are published to Control at 4 Hz through a ring (§8.7).

### 8.3 Contexts

```rust
pub struct TimeInfo {
    pub show_t: f64,          // seconds since engine start (monotonic)
    pub dt: f32,              // seconds since previous tick, clamped to [0, 0.1] for state integration
    pub raw_dt: f32,          // unclamped (for diagnostics)
    pub frame: u64,
    pub beat: f64,            // transport beat position, from 06's TransportSnapshot (single transport owner, ERRATA E1)
    pub bpm: f32,
    pub beat_phase: f32,      // fract(beat)
    pub bar_phase: f32,
    pub clip_t: f64,          // seconds since this clip instance launched (or arrangement-relative content time; 05/06 players)
    pub clip_beat: f64,
    pub clip_progress: Option<f32>, // 0..1 for finite-length clips
    pub playing: bool,        // transport running
    pub discontinuity: bool,  // seek/scrub/loop jump/time-mode change this frame → nodes reset accumulators if needed
}

pub struct FrameCtx<'a> {
    pub time: TimeInfo,
    pub audio: &'a AudioFeatures,                 // from 05/lux-io (lock-free snapshot)
    pub stage: &'a StageRt,                       // from CompiledShow.stage (03 CompiledStage): PixelTable GPU/CPU views, TopoColumns, TopologyVersion/GeometryVersion
    pub slots: &'a [SlotState],                   // 01 RtState.slots: the single live-parameter store (ERRATA E6)
    pub triggers_in: &'a ExternalTriggers,        // triggers routed into graph Trigger params this frame
    pub pool: &'a rayon::ThreadPool,              // dedicated render pool
    pub gpu: Option<&'a GpuFrame>,                // device, queue, shared bind groups, uniform ring
}

pub struct EvalCtx<'a> { pub fx: &'a FrameCtx<'a>, pub params: ParamView<'a>, pub seed: u64, pub domain: &'a PixelSet, pub geometry: &'a GeometryView<'a> }
```

### 8.4 Node traits (SDK surface)

```rust
/// Pointwise node: contributes Pixel IR. Optionally a control part computing derived uniforms.
pub trait KernelNode: Send + 'static {
    fn lower(&self, b: &mut IrBuilder, inputs: &[IrValue], p: &ParamRefs) -> Result<SmallVec<[IrValue; 2]>, Diagnostic>;
    /// Declares derived uniform slots (phase accumulators etc.). Called at compile time.
    fn derived_slots(&self) -> &'static [DerivedDecl] { &[] }
    /// Per-frame control part. RT thread: MUST NOT allocate/block. Operates on node state.
    fn prepare(&mut self, _cx: &PrepareCtx, _state: &mut dyn NodeState) -> Result<(), NodeError> { Ok(()) }
    fn state_desc(&self) -> Option<StateDesc> { None }   // per-node control state and/or per-pixel persistent buffers
}

/// Explicit GPU node (texture ops, particles, ISF passes).
pub trait GpuNodeFactory: Send + Sync {
    /// Compiler/Worker thread: create pipelines, bind group layouts, persistent resource descs. May allocate.
    fn create(&self, cx: &GpuCreateCtx) -> Result<Box<dyn GpuNode>, Diagnostic>;
    fn resources(&self) -> SmallVec<[ResourceRequest; 4]>;
}
pub trait GpuNode: Send + 'static {
    /// RT thread. Encode passes. MUST NOT allocate (bind groups are prebuilt per slot assignment at install;
    /// arena slot → bind group lookup is a table index).
    fn encode(&mut self, enc: &mut wgpu::CommandEncoder, io: &GpuIo, cx: &GpuEvalCtx, state: &mut dyn NodeState) -> Result<(), NodeError>;
    fn on_event(&mut self, ev: &NodeEvent, state: &mut dyn NodeState) {}  // launch/stop/discontinuity/rebind
}

/// Explicit CPU node.
pub trait CpuNodeFactory: Send + Sync {
    fn create(&self, cx: &CpuCreateCtx) -> Result<Box<dyn CpuNode>, Diagnostic>;
    fn resources(&self) -> SmallVec<[ResourceRequest; 4]>;
}
pub trait CpuNode: Send + 'static {
    fn process(&mut self, io: &mut CpuIo, cx: &EvalCtx, state: &mut dyn NodeState) -> Result<(), NodeError>;
    fn on_event(&mut self, ev: &NodeEvent, state: &mut dyn NodeState) {}
}

/// Control-rate node (LFO, Math on scalars, sequencer…).
pub trait ControlNodeFactory: Send + Sync { fn create(&self, cx: &CpuCreateCtx) -> Result<Box<dyn ControlNode>, Diagnostic>; }
pub trait ControlNode: Send + 'static {
    fn eval(&mut self, io: &mut ControlIo, cx: &ControlCtx, state: &mut dyn NodeState) -> Result<(), NodeError>;
    fn on_event(&mut self, ev: &NodeEvent, state: &mut dyn NodeState) {}
}

/// Clip lifecycle variants are named ClipLaunch/ClipRetrigger/ClipStop (ERRATA E10); `ClipEvent` is 05's control payload, not a NodeEvent.
pub enum NodeEvent { ClipLaunch, ClipRetrigger, ClipStop, Discontinuity, PixelTableChanged, Rebind(RebindPayloadId) }

#[derive(Debug, Clone, Copy)]
pub enum NodeError {
    BadInput(&'static str),        // static strings only: no allocation on RT thread
    ResourceUnavailable,           // e.g. media frame missing
    Timeout, Trap(TrapCode), Internal(u32),
}
```

**Contract** (enforced by review, tests and a debug-build allocator guard around every RT call):
| Rule | Detail |
|---|---|
| C1 | `process`/`encode`/`eval`/`prepare` must not allocate, free, lock a contended mutex, perform I/O or syscalls other than wgpu encoding |
| C2 | Must write *all* domain pixels of every output, or declare `partial_write` (the compiler then inserts a `Clear`) |
| C3 | Must be deterministic given `(inputs, params, state, time, seed)` unless the descriptor says `deterministic: false` |
| C4 | Must use `cx.time.dt` (clamped) for integration and honour `discontinuity` |
| C5 | Must tolerate `N = 0` and empty domains (no dispatch with zero workgroups) |
| C6 | Must not hold references across frames to arena resources (slot assignment may differ per program) |
| C7 | Long work (decode, layout, font raster) must go to Workers via the node's `WorkerChannel` (§14) |

### 8.5 State: keys, store, migration

Normative per ERRATA E2, E14 and E21. **01 §7.6 owns the transport and ownership of node state**: the `ShowSwap` ring, fresh objects built by the Compiler, the Graveyard (and its state grace pool) and the epoch ack. This section only says how 02 plugs into that protocol: which keys a graph declares, what a signature means, how fresh objects are built and how `migrate_into` and the per-pixel remap run. There is no second install path. In particular there is no `InstallPackage` published inside the immutable, Arc-shared `CompiledShow`, no Render-side `HashMap`, and Render never retains orphans.

```rust
/// 01's StateKey (01 §7.6), restated for reference. 02 fills the fields:
pub struct StateKey {
    pub instance: GraphInstanceId, // hash(GraphOwner), §4.2 (01's former `InstanceKey` is this type)
    pub node: NodeId,              // derived NodeId for subgraph-inner and converter nodes (§3.6, §4.3)
    pub slot: u16,                 // node-declared state slot index
    pub signature: u64,            // = StateDesc::fingerprint below
}

pub struct StateDesc {
    /// Becomes StateKey.signature: hash(type id, major, state layout version, resolved types, capacity, resolution, format).
    pub fingerprint: u64,
    pub cpu: Option<fn() -> Box<dyn NodeState>>,   // fresh-state constructor (called by the Compiler; Control in M0)
    pub per_pixel: SmallVec<[PerPixelState; 2]>,   // persistent buffers sized N × elem (GPU or CPU)
    pub per_prop: Option<PerPropState>,      // e.g. meteors per prop: capacity per prop
    /// Optional migration when the signature changed. Runs on Render, must not allocate: it writes into the
    /// fresh object that the Compiler pre-built and shipped in ShowSwap.new_states (01 `StateMigrate`).
    pub migrate_into: Option<fn(old: &mut dyn NodeState, old_fp: u64, fresh: &mut dyn NodeState)>,
    pub reset_on_launch: bool,
}
pub trait NodeState: Any + Send { fn reset(&mut self); fn as_any_mut(&mut self) -> &mut dyn Any; }
```

Concrete state objects are 01 `StateObj` variants (`GpuTexture`, `GpuBuffer`, `CpuBuf`, `Wasm`, `Custom(Box<dyn NodeState>)`). 02 defines which variant each `StateDesc` produces.

**Store.** Render's `StateStore` is the indexed array of 01 §7.6 (`Box<[Option<StateObj>]>`, index = position in the epoch's `StatePlan.keys`), not a `HashMap`. A `GraphProgram` refers to its state by index (an instance's state base, from `CompiledShow.instances`, plus a per-program offset), so lookups on the RT thread are array indexing.

**Compile side (Compiler thread; Control in M0).** Phase 15 (§6.1) produces, for every instance in the new show, its list of `StateKey`s. The Compiler merges them into the show-wide `StatePlan` and compares it with its mirror of the previous epoch's plan:
* Same key (instance, node, slot, signature): `carry` entry (old index → new index). Nothing is built.
* Same identity, different signature: a fresh object is pre-built. If the node declares `migrate_into`, a `migrations` entry is added, otherwise the old object is simply retired.
* New key: fresh object pre-built (GPU resources are created on the Compiler thread; `wgpu::Device` is `Send + Sync`). If the key is in the Graveyard's grace pool, the pooled object is re-injected instead, as a "fresh" entry.
* Key disappeared: the old object is retired to the Graveyard.

The result travels in 01's `ShowSwap { show, state_plan, new_states, migrations, pixel_remap, … }`, never inside `CompiledShow`. (02's former `InstallPackage { program, fresh, plan, store_reserve }` maps onto `StatePlan` plus `new_states`, and is deleted.)

**Render side** (tick step 0, `apply_swap` in 01 §7.6; bounded and allocation-free):
1. Carried objects are moved from the old array to their new index. Fresh objects are taken from `new_states` (a pointer move).
2. `migrations` are queued in a fixed-capacity list. `migrate_into(old, old_fp, &mut fresh)` runs on Render as a one-shot GPU or CPU step at step 4 of the first tick of the epoch (for example, resampling an old feedback texture into a new resolution). The old object is retired after that step.
3. The old array, with everything not carried, goes to the Graveyard through the retired ring. Drops happen on the Graveyard thread, never on Render (01 S3).

**STATE_GRACE (60 s), off the RT thread.** Orphans (keys that disappeared, for example a deleted or disconnected node) are retired to the Graveyard, which keeps them for `STATE_GRACE = 60 s` in a pool keyed by `StateKey`. When the Compiler's next `StatePlan` references a pooled key (an undo of a deletion, a reconnect, a quick A→B→A edit), the Graveyard moves the object into that compile's `new_states` and it is re-injected through `ShowSwap` as a fresh entry. Expired entries are dropped by the Graveyard. This pool is a Graveyard responsibility defined in 01 §7.6. Render keeps nothing.

**Per-pixel state and stage changes** (ERRATA E14, E21):
* A `GeometryVersion`-only change (positions, normals) needs no state remap. Positions and UVs are re-uploaded and programs keep running (uniform/buffer update only).
* A `TopologyVersion` change (pixel count, identity or order) comes with 03's `PixelRemap { old_to_new, new_to_old }`, built from pixel identity `(emitter, wire node)` as defined in 03 §8.5.
* **CPU backend:** the remap happens **on Render at swap time**. The Compiler pre-allocates fresh destination buffers and ships them in `ShowSwap.new_states`, together with a `PixelRemapJob` (01 §7.6) that names the source and target state indices. Render gathers `new[i] = old[new_to_old[i]]` (zero where there is no old pixel) into the fresh buffers, split across the render pool and bounded by pixel count. The old buffers are then retired to the Graveyard. No other thread ever reads Render-owned buffers (Invariant T2).
* **GPU backend:** the fresh buffers are likewise pre-built by the Compiler. Render encodes one gather compute pass per per-pixel state (`new[i] = old[new_to_old[i]]`, or zero where absent) in the first frame of the epoch. The old buffers are retired after the submit that reads them.
* **Feedback buffers** (§6.7) are per-pixel state under the same rules. The CPU buffer is planar (one plane per channel, `r, g, b, w, a`), so its `PixelRemapJob` gathers each plane through `new_to_old`. The GPU feedback frame (packed RGBW plane and α plane) gets a fresh frame gathered plane by plane through the same table. The gather copies 32-bit words, so it is exact for every payload. The gather pipeline is created and executed once on the Compiler side with the other built-in kernels, never first on Render.

**StateRename.** For `GroupIntoSubgraph`, `ExplodeSubgraph`, `Link`/`Unlink`, the Compiler emits `carry` entries from the old key to the new key, so state follows the node.

**Clip lifecycle** (driven by `05`'s session player and `06`'s arrangement player, delivered as `NodeEvent`s; ERRATA E10):
| Event | Effect |
|---|---|
| `ClipLaunch` | `reset()` on states with `reset_on_launch`; `clip_t = 0`; phase accumulators reset to the param's `phase_offset` |
| `ClipRetrigger` (launch while playing) | Same as `ClipLaunch`, unless the node param `retrigger: Continue` |
| `ClipStop` | Instance no longer evaluated. State kept (for fast relaunch) until clip unload or memory pressure |
| `Discontinuity` (seek, locate, loop wrap) | Nodes with time-integrated state (particles, trails, feedback) reset or fast-forward according to `seek_policy` param: `Reset` (default) or `Simulate(max 2 s at 30 Hz)` (M4; the warm-up mechanism must respect Invariant T2: no thread other than Render reads Render-owned state) |


### 8.6 Error isolation

```rust
pub enum ErrorPolicy { Black, LastGood, Bypass }   // Bypass requires bypass_route (FX nodes)
pub enum FaultState {
    Healthy,
    Faulted { since_frame: u64, count: u16 },            // still retried every frame
    Quarantined { until_frame: u64, backoff_s: u16 },    // not executed; outputs substituted
    Panicked { awaiting_fresh_state: bool },             // state may be corrupt; needs a Compiler-built fresh object via ShowSwap
}
```

**State machine** (per `NodeSlot`, RT thread):
```
Healthy --err--> Faulted{count=1}
Faulted --err--> Faulted{count+1}; if count >= 3 within 60 frames: --> Quarantined{until = now + backoff(1s)}
Faulted --ok for 60 frames--> Healthy
Quarantined --until reached--> Faulted{count=0} (one probe execution); ok → Healthy after 60 frames; err → Quarantined{backoff*2, max 30 s}
any --panic caught--> Panicked{awaiting_fresh_state=true}; push FaultEvent::Panic; Control asks the Compiler for a recompile with that
                      key forced fresh; the fresh object arrives through ShowSwap (old one retired to the Graveyard) → Faulted{0}
any --user ResetNode command--> Healthy (with fresh state, same ShowSwap path)
WASM trap: as panic, but the fresh object is a re-instantiated WASM Store, built by the Compiler on a Worker (§13)
M0: no fresh-state recovery. A panicking node stays on its Black substitution for the rest of the epoch (01 §8.1)
```

**Output substitution** on a faulted or quarantined node:
| Policy | Frame / FieldBuf output | Texture output | Control output |
|---|---|---|---|
| Black | `Clear` to transparent black (α = 0) | clear to transparent | default value (0 / param default) |
| LastGood | output slot is **Pinned** (never aliased), so not writing it leaves last-good content | Pinned texture | last value (always cheap) |
| Bypass | copy primary input slot → output slot (one copy dispatch) | copy | pass input |

Defaults: generators and media → `LastGood` for media (hold the last video frame) and `Black` for procedural generators. Filters → `Bypass`. Control → `LastGood`. Compositing → `Bypass` (first input).

**Faults inside fused kernels.** A fused kernel contains only built-in or WGSL-validated pointwise code, which has no runtime error path. The NaN/Inf case is handled by sanitize (§3.8), and debug builds count sanitized pixels per kernel and attribute them to the kernel's node list. A *user* WGSL Field shader in a kernel cannot "fail" at runtime. It can only hang the GPU (an infinite loop). Mitigation: loop guards (§10.5), and the device-loss path in §18.

**Panics.** The engine is built with `panic = "unwind"`. Every RT-thread call into node code is wrapped in `std::panic::catch_unwind(AssertUnwindSafe(..))`. The panic hook used on the RT thread is a non-allocating hook that writes `(node slot, frame)` into a preallocated buffer. The default hook allocates for the message, which is acceptable as an exceptional path but is flagged in metrics.

**Fault reporting.** The RT thread pushes `FaultEvent { instance, node, kind: NodeError, frame }` (surfaced by 01 as `RtEvent::NodeFault`) into the Render→Control event ring (capacity 256). If the ring is full, `dropped_faults` is incremented. Control converts events into `Diagnostic`s and client patches, rate-limited per node at 2 Hz.

### 8.7 Real-time constraints summary

| Activity | Thread | Allocation | Blocking |
|---|---|---|---|
| Compile phases 1–13, 15; `CompiledShow` assembly | Compiler (Control in M0, synchronous at load) / Workers | yes | yes |
| Pipeline creation, WGSL/ISF/WASM compile | Workers (fanned out by the Compiler) | yes | yes |
| Fresh state objects, remap destination buffers | Compiler (Control in M0) | yes | yes |
| Publication (`ArcSwap::store`, `swap_ring.push`) | Control | yes | no |
| Install (`apply_swap`: state moves, CPU per-pixel remap gather) | RT + render pool, tick step 0 | **no** | **no** |
| `eval_instance` | RT | **no** (CPU backend: strictly; GPU backend: no Rust-side allocation in our code, see §23.6) | **no** |
| VM blocks | RT + render rayon pool | no | no (pool is dedicated; no `install` from other pools) |
| Readback map polling | RT (`device.poll(Maintain::Poll)`, non-blocking) | no | no |
| Media decode, text raster, font load | Workers | yes | yes |
| Deallocation of old programs/state; state grace pool | Graveyard thread (01 §7.6) | yes | yes |
| Timing/metrics publication | RT → ring → Control | no | no |

Per-node time budget: `node_budget = frame_budget × 0.5` by default. Exceeding it for 30 consecutive frames emits `W0901`. Only WASM nodes are forcibly limited (fuel); built-in and GPU nodes are not interrupted.

### 8.8 Bypass at runtime

Live bypass is a Bool live slot per node in 01's `RtState.slots` (`/…/nodes/{id}/bypass`). It does not recompile:
* Explicit CPU/GPU nodes: the step is skipped and a `Bypass` copy runs instead (the same mechanism as fault substitution).
* Kernel nodes: the compiler emits `select(bypass_uniform, input, node_result)` at the node's output inside the fused kernel. The cost is a uniform branch, which is coherent across the dispatch.
* Nodes without a `bypass_route`: bypass outputs Black/default.

### 8.9 Preview taps

The UI (`07`) can request a preview of any output port: `SetPreviewTaps { instance, taps: [(PortRef, PreviewKind)] }`.
* `PreviewKind::Thumb(w,h)` renders to a small texture (for Texture/Field via `FieldToTex`, for Frame via splat on the default canvas).
* `PreviewKind::Frame` exports the pixel buffer.
* `PreviewKind::Scalar` reports a control value history.

Adding or removing taps is a *structural* change, but a cheap one: taps are materialization roots (§6.8), so they can split a fused kernel. To avoid churning shader compiles while the user hovers around, taps are **debounced by 150 ms**. Up to 8 active taps are allowed per instance. Tap data streams to the UI through `01`'s `PreviewChannel` (readback ring → Preview thread, SC-2 → API), at ≤ 15 Hz. Not in M0 (no Preview or API threads).

---

## 9. Node SDK (built-in Rust nodes)

### 9.1 Declaring a node

```rust
use lux_graph::sdk::*;

/// Moving bands along a direction in stage space.
#[derive(NodeParams)]
pub struct PlaneWaveParams {
    #[param(label = "Direction", kind = vec3, default = [1.0, 0.0, 0.0], unit = "none")]
    dir: Vec3P,
    #[param(label = "Wavelength", min = 0.01, max = 50.0, default = 2.0, curve = "log", unit = "m")]
    wavelength: FloatP,
    #[param(label = "Speed", kind = rate, default = "1 beat")]
    speed: RateP,
    #[param(label = "Profile", options = ["sine", "triangle", "square", "saw"], structural = false)]
    profile: EnumP,
    #[param(label = "Gradient")]
    gradient: GradientP,
}

#[derive(NodeState, Default)]
pub struct PhaseState { phase: f64 }

pub struct PlaneWave;

impl KernelNode for PlaneWave {
    fn lower(&self, b: &mut IrBuilder, _in: &[IrValue], p: &ParamRefs) -> Result<SmallVec<[IrValue;2]>, Diagnostic> {
        let p: PlaneWaveParamRefs = p.typed();
        let pos   = b.attr(PixelAttr::Pos);
        let dir   = b.normalize(b.param(p.dir));
        let d     = b.dot(pos, dir);
        let ph    = b.derived(DERIVED_PHASE);
        let x     = b.fract(b.sub(b.div(d, b.param(p.wavelength)), ph));
        let v     = b.wave_profile(b.param(p.profile), x);      // switch on uniform enum
        let c     = b.lut(p.gradient, v);
        Ok(smallvec![b.field_color(c)])
    }
    fn derived_slots(&self) -> &'static [DerivedDecl] { &[DerivedDecl { id: DERIVED_PHASE, ty: IrTy::F32 }] }
    fn prepare(&mut self, cx: &PrepareCtx, st: &mut dyn NodeState) -> Result<(), NodeError> {
        let st = st.downcast_mut::<PhaseState>();
        st.phase = cx.rate_phase(cx.params.rate("speed"), st.phase);   // free: integrate; sync: beat-locked
        cx.set_derived(DERIVED_PHASE, st.phase.fract() as f32);
        Ok(())
    }
    fn state_desc(&self) -> Option<StateDesc> { Some(StateDesc::cpu::<PhaseState>().reset_on_launch(true)) }
}

register_node! {
    ty: "lux.field.plane_wave@1", category: Field, label: "Plane Wave",
    outputs: [ field: Field(Color) ], params: PlaneWaveParams, backends: KERNEL,
    on_error: Black, cost: 12, doc: include_str!("docs/plane_wave.md"),
    imp: PlaneWave,
}
```

* `#[derive(NodeParams)]` generates the `ParamDescriptor` array, a typed `…ParamRefs` view (slot offsets), and JSON (de)serialization with defaults.
* `register_node!` registers the type in a link-time collected registry (`inventory`/`linkme`).

### 9.2 SDK helper library
| Helper | Purpose |
|---|---|
| `PrepareCtx::rate_phase(rate, phase)` | Free-running (Hz, integrated in f64) or beat-synced phase |
| `IrBuilder::{noise3, fbm, hsv2rgb, lut, wave_profile, polar, rotate3, smooth_pulse, hash11/hash31}` | Shared IR ops with paired WGSL/CPU implementations |
| `CpuIo::frame_mut(port) -> FramePlanesMut` | SoA plane slices restricted to the domain (`for_each_domain_chunk`) |
| `GpuIo::bind_group(slot)` | Prebuilt bind group for the current slot assignment |
| `WorkerChannel<Req, Resp>` | Bounded SPSC pair to a Worker task (requests from RT dropped if full) |
| `Seeded::rng(seed, frame, salt)` | Counter-based RNG (PCG/Philox): deterministic, stateless |
| `test_harness::render_node(desc, params, stage, t) -> FrameCpu` | Golden-test helper (CPU) |

### 9.3 Node authoring checklist (CI-enforced where possible)
1. The descriptor `doc` exists, and each param has a doc (lint).
2. A golden test exists for each node at three times on the canonical test stage (§20.2).
3. A GPU/CPU parity test exists if both backends exist.
4. The allocation test passes (1000 frames under the counting allocator).
5. Fuzzed params (proptest over ranges) produce finite outputs (no NaN after sanitize counting).

---

## 10. WGSL shader nodes

### 10.1 Flavours
| Flavour | Signature the user writes | Type | Fusible | Backends |
|---|---|---|---|---|
| **Field** | `fn field(ctx: LuxCtx) -> vec4<f32>` (or `-> f32` for Field·Scalar) | `Field·Color/Scalar` | Yes (inlined as a WGSL function into the kernel) | GPU; CPU via naga→VM (subset, M6, §24 Q4) |
| **Pixel** | `fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32>` with access to input Frames via `lux_load(in0, i)` / neighbours | `Frame → Frame` | Yes, unless it uses neighbour loads (barrier) | GPU |
| **Image** | `fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32>` with texture inputs `lux_sample(tex0, uv)` | `Texture` | No (render pass) | GPU |
| **Compute** | Full `@compute` entry point with declared bindings following the `lux` binding convention | any | No | GPU |

### 10.2 Prelude and context

```wgsl
struct LuxCtx {
    pos: vec3<f32>, pos_norm: vec3<f32>, normal: vec3<f32>,
    uv: vec2<f32>,                     // uv on the node's canvas
    strand_u: f32, strand_index: u32, strand_len: u32,
    grid: vec2<f32>, grid_size: vec2<f32>,
    prop_index: u32, prop_rand: f32, pixel_rand: f32,
    time: f32,                         // wrapped node phase-time (seconds mod 3600), see §7.6
    beat: f32,                         // fract-safe beat (mod 1024)
    dt: f32,
};
// helpers: lux_noise3, lux_fbm3, lux_worley3, lux_hsv2rgb, lux_rgb2hsv, lux_oklab_to_lin, lux_hash*, lux_rotate2, lux_palette(t), lux_audio_band(i)
```

The compiler fills only the `LuxCtx` fields that the shader actually reads (detected by naga reflection of field accesses; unread fields are const-folded away).

### 10.3 Param reflection

WGSL has no user attributes. Params are declared by **directive comments**, and their types are cross-checked against a `Params` struct via naga reflection:

```wgsl
//! lux.node name="Liquid Rings" category="Field"
//! lux.param speed   : f32   = 1.0  range(0, 10) curve(log) label("Speed")
//! lux.param rings   : i32   = 6    range(1, 32)
//! lux.param tint    : color = (1.0, 0.4, 0.1)
//! lux.param center  : vec3  = (0,0,0) unit(m)
//! lux.param mode    : enum(soft, hard) = soft
//! lux.input tex0    : texture canvas(default)
struct Params { speed: f32, rings: i32, tint: vec4<f32>, center: vec3<f32>, mode: u32 };
@group(0) @binding(0) var<uniform> params: Params;   // the binding is relocated by the compiler

fn field(ctx: LuxCtx) -> vec4<f32> {
    let d = distance(ctx.pos, params.center);
    let r = fract(d * f32(params.rings) - ctx.time * params.speed);
    return vec4<f32>(params.tint.rgb * smoothstep(0.5, 0.0, abs(r - 0.5)), 0.0);
}
```

**Reflection algorithm**
1. Parse the directives with a small grammar (each line starts with `//! lux.`). Unknown directives → warning.
2. Parse the module with `naga::front::wgsl` against the prelude, which is prepended. Line offsets are recorded so error lines map back to user lines.
3. Find the global with `var<uniform>` whose type is named `Params`. For each member, require a matching `lux.param` with a compatible type (`f32 ↔ f32`, `i32 ↔ i32`, `u32 ↔ enum/bool`, `vec4<f32> ↔ color`, `vecN ↔ vecN`). A mismatch is `E0701` pointing at the line.
4. Members without directives get a default descriptor (`range(0,1)`, default 0). Directives without members are an error.
5. Texture globals (`texture_2d<f32>`) become `Texture` input ports. Their sampler is provided by the host (the user declares no sampler, or exactly one, which the host binds as linear-clamp).
6. Validate with `naga::valid::Validator` using the engine's capabilities.
7. Rewrite the bindings into the kernel's layout. For Field and Pixel flavours, the user function is renamed `user_<hash>_field` and `params.x` accesses are rewritten to `P.v[...]` slot reads. To avoid a fragile text rewrite, the module is emitted *through naga* (`naga::back::wgsl`) after modifying the IR globals. VERIFY: round-tripping through naga's WGSL backend preserves semantics, but formatting and identifier names may change. The source map is kept via spans. *(Resolved in M1c-B1: `crates/lux-graph/src/shader/tests.rs::corpus_round_trip` parses, rewrites, re-emits and re-validates the corpus `crates/lux-graph/tests/shader_corpus/`; the GPU twins in `crates/lux-engine/tests/gpu_shaders.rs` check the emitted modules' outputs. Per-instance names `u<h8>_n<slot>_…` replace `user_<hash>_field`, see M1d-interfaces, Completion (shader).)*

### 10.4 Hot reload
Shader assets are content-addressed. Editing the source creates a new asset hash, which counts as a structural change for nodes that reference it. The previous pipeline stays live until the new one validates. Compile errors are reported with line and column (`DiagLocation::ShaderSpan`), and the node keeps rendering the last good version (§6.16). Directive-only changes that keep the same `Params` layout (labels, ranges) do not recompile the pipeline.

### 10.5 Loop guards (GPU hang protection)
User shaders may loop. Mitigation, applied at the naga IR level before emitting:
* Every `Statement::Loop` gets an injected counter local, incremented each iteration, with `if counter > LOOP_LIMIT { break; }` (default 4096; per-node override up to 65536).
* VERIFY: this needs naga IR mutation (adding a `LocalVariable`, `Statement::If` + `Break` into the loop body). naga's IR is a public data structure, so this is believed feasible, but it must be prototyped. The fallback is a WGSL-source-level transform on `loop`/`for`/`while` tokens. *(Resolved in M1c-B1: the IR transform works, `crates/lux-graph/src/shader/loop_guard.rs` and `crates/lux-engine/tests/gpu_shaders.rs::loop_guards_terminate`.)*
* Recursion is impossible in WGSL, so loops are the only hang vector apart from very expensive straight-line code.
* A per-dispatch time ceiling is not available on wgpu. On device loss, §18 applies: the most recently installed user shader is auto-disabled ("suspect"), so a crash loop cannot form.

---

## 11. ISF import

### 11.1 Format recap (ISF v2)
An ISF file is a GLSL fragment shader whose first comment block `/*{ … }*/` is a JSON object. It may be paired with a `.vs` vertex shader of the same name. VERIFY all details below against the ISF specification (docs.isf.video) before implementation.

| JSON key | Meaning | Our mapping |
|---|---|---|
| `ISFVSN` | spec version ("2") | accepted: 2.x; v1 files (no ISFVSN) via compatibility path (VERIFY v1 differences: `PERSISTENT_BUFFERS` top-level key) |
| `DESCRIPTION`, `CREDIT`, `CATEGORIES` | metadata | `GraphMeta`/node doc; CREDIT stored and shown (attribution) |
| `INPUTS[]` | `{NAME, TYPE, DEFAULT, MIN, MAX, IDENTITY, LABEL, VALUES, LABELS}` | params/ports (table below) |
| `PASSES[]` | `{TARGET, PERSISTENT, FLOAT, WIDTH, HEIGHT}` | multipass render steps; persistent → node persistent textures |
| `IMPORTED` | named images loaded from files | asset references (must be in project assets) |

| ISF input TYPE | LuxGraph param/port |
|---|---|
| `event` | `Trigger` param (bool uniform true for one frame) |
| `bool` | `Bool` param |
| `long` | `Enum` param when `VALUES`/`LABELS` are present, else `Int` |
| `float` | `Float` param (MIN/MAX/DEFAULT) |
| `point2D` | `Vec{n:2}` param (MIN/MAX as vec2) |
| `color` | `Color` param (ISF colours are sRGB-ish RGBA 0..1. Convert our linear values → sRGB-encoded when passing to the uniform, to preserve the author's intent; flagged per node, default on) |
| `image` | `Texture` input port |
| `audio` | `AudioFeatures` input → waveform texture (`MAX` = sample count; VERIFY layout: width = samples, height = channels) |
| `audioFFT` | `AudioFeatures` input → FFT magnitude texture (VERIFY layout) |

### 11.2 Built-in uniforms and functions
| ISF symbol | Implementation |
|---|---|
| `TIME`, `TIMEDELTA`, `FRAMEINDEX` | wrapped node time (§7.6), dt, frame counter |
| `RENDERSIZE` | target pass size (vec2) |
| `PASSINDEX` | int uniform per pass |
| `DATE` | vec4 (year, month, day, seconds of day). Host local time, captured per frame on the Control side (non-deterministic → descriptor `deterministic: false` if referenced) |
| `isf_FragNormCoord` | varying from our fullscreen vertex stage |
| `IMG_PIXEL(img, coord)`, `IMG_NORM_PIXEL(img, norm)`, `IMG_THIS_PIXEL(img)`, `IMG_THIS_NORM_PIXEL(img)`, `IMG_SIZE(img)` | preprocessor macros expanding to `texture(sampler2D(...), …)`/`textureSize` calls in Vulkan-GLSL form. VERIFY exact semantics of `IMG_PIXEL` coordinates (pixel units, origin bottom-left) |
| `gl_FragColor` | rewritten to `layout(location=0) out vec4 lux_FragColor` |
| `gl_FragCoord` | supported; Y orientation: ISF assumes a GL bottom-left origin, while wgpu framebuffer coordinates are top-left → inject `vec4 lux_FragCoord = vec4(gl_FragCoord.x, RENDERSIZE.y - gl_FragCoord.y, …)` and rewrite. VERIFY |

### 11.3 Translation pipeline

```
isf_import(src_fs, src_vs?, assets) -> Result<IsfNodeDef, Vec<Diagnostic>>:
  1. extract the first /*{...}*/ JSON; parse with serde (lenient: trailing commas tolerated via json5 parser)
  2. build descriptor: params (§11.1), texture inputs, passes, persistent targets
  3. preprocess GLSL body:
       - strip any #version; prepend "#version 450" + generated block:
           layout(set=0, binding=0) uniform IsfParams { float TIME; float TIMEDELTA; vec2 RENDERSIZE; int PASSINDEX; int FRAMEINDEX; vec4 DATE; <user inputs…> };
           layout(set=1, binding=N) uniform texture2D <img>; layout(set=1, binding=M) uniform sampler lux_samp;
       - macro-expand IMG_* functions; map texture2D(x, uv) → texture(sampler2D(x, lux_samp), uv)
       - `varying` → `layout(location=0) in`; gl_FragColor → out var; ES precision qualifiers removed
       - GLSL ES 1.0-isms that GLSL 450 rejects: implicit int→float in some constructs (VERIFY which naga rejects); `texture2DLod` → `textureLod`
  4. naga::front::glsl::Frontend::parse(ShaderStage::Fragment) → Module   (VERIFY: naga glsl-in supports only Vulkan-flavoured GLSL 440/450/460 core;
                                                                            gaps exist, e.g. some builtins and storage qualifiers)
  5. validate; emit WGSL via naga::back::wgsl (for caching/debug) and build render pipelines (one per pass)
  6. default vertex shader: fullscreen triangle with isf_FragNormCoord; custom .vs → translate likewise (M5; VERIFY vv_ varyings convention)
  7. on failure: optional fallback path via shaderc/glslang (feature "glslang", desktop only) GLSL → SPIR-V → naga spv-in (§24 Q2)
```

**Multipass:**
* Each pass renders to its `TARGET` texture, sized from `WIDTH`/`HEIGHT` expressions. These are simple expression strings using `$WIDTH`, `$HEIGHT` and input names, evaluated by our small expression evaluator per frame (VERIFY the expression syntax supported by ISF hosts).
* `PERSISTENT` targets are persistent state textures (`StateKey(node, target_name)`), ping-ponged.
* `FLOAT: true` → `Rgba32Float`, otherwise `Rgba16Float`. ISF's default is 8-bit, which we upgrade; this is harmless.
* The final pass (no TARGET) is the node's `Texture` output.

**Known limitations** (to be confirmed by the corpus test, §20.6):
* Shaders using GLSL features unsupported by naga glsl-in.
* `#extension` directives.
* Arrays of samplers.
* Non-constant loop bounds in very old GLSL dialects (fine in 450).
* Integer/float implicit mixing.
* Vertex-shader-dependent effects.

Imported nodes display an "ISF" badge and their translation warnings.

**Generators vs filters.** ISF "filters" take an `inputImage` input, which becomes the node's primary `Texture` input with `bypass_route`. Generators have no image input. "Transitions" (`startImage`, `endImage`, `progress`) are recognized and registered as Composite nodes usable by `05`'s clip transitions (`TransitionNode` capability, §22.5).

---

## 12. Shadertoy-style import

| Shadertoy symbol | Mapping |
|---|---|
| `void mainImage(out vec4 fragColor, in vec2 fragCoord)` | wrapped by the generated `main()` (Vulkan GLSL 450) calling `mainImage(lux_FragColor, lux_FragCoord.xy)` |
| `iResolution` (vec3) | (w, h, 1) of the pass |
| `iTime`, `iTimeDelta`, `iFrame`, `iFrameRate` | wrapped time, dt, frame index, render rate |
| `iMouse` (vec4) | `Vec4` param `mouse` (modulatable; xy = position in pixels, zw = click). Exposed as a param so MIDI/XY pads can drive it |
| `iDate` (vec4) | host date (non-deterministic flag) |
| `iChannel0..3` | `Texture` input ports (or bound to Buffer A–D passes, or a keyboard/noise texture provided by built-in assets) |
| `iChannelResolution[4]` (vec3), `iChannelTime[4]` (float) | uniforms derived from the bound inputs |
| `iSampleRate` | audio sample rate from `05`/`lux-io` |
| "Common" tab | prepended to every pass |
| Buffers A–D | passes with persistent self-feedback textures (each buffer may read its own previous frame) |
| Sound tab | not supported (warning) |
| Cubemap pass, VR entry points (`mainVR`), keyboard texture | not supported in M3; keyboard → 256×3 zero texture; VERIFY layout |

**Input methods:**
1. Paste a single-pass code block → one Image-flavour node.
2. Import a JSON export (the Shadertoy API "Shader" object, with `renderpass[]`, `inputs[]` `channel`/`ctype`/`src`) → a multipass node. VERIFY the JSON schema and the API availability/terms. Network fetch is *not* done by the engine (no network on the RT path, and avoid ToS issues). The user pastes the JSON exported from their browser.

**Licensing.** Shadertoy content is licensed per shader. The site default is CC BY-NC-SA 3.0 (VERIFY). The importer records author, URL and licence fields in `GraphMeta.origin`. The UI shows a licence badge and warns when a project containing NC-licensed shaders is exported for commercial use. ISF CREDIT is recorded the same way.

**Mapping to LEDs.** An imported shader outputs a `Texture` on a canvas. The default resolution is the canvas native size, capped at 1024² for imported shaders, with a per-node override. Note: many Shadertoy shaders are heavy and designed for 1080p. LED canvases are usually small, so the cost is usually fine. The resolution param lets the user trade off further.

---

## 13. WASM CPU nodes

### 13.1 Runtime choice and isolation
* `wasmtime` with the Cranelift compiler. Modules are compiled on Workers and cached on disk with `Module::serialize`, keyed by `(blake3(wasm), wasmtime version, target triple, config hash)`. A cached artifact is loaded with `Module::deserialize`, which is `unsafe`: we only deserialize artifacts our own cache wrote, verified by a keyed hash stored alongside.
* **One `Store` per node instance.** No state is shared between instances.
* **No WASI by default.** Imports are restricted to the `lux` host module (§13.4). A module importing anything else fails to link (`E0801`).
* Config: `consume_fuel(true)`, `epoch_interruption(true)`, `wasm_threads(false)`, `wasm_simd(true)` (128-bit SIMD lets guest code vectorize), `wasm_multi_memory(false)`, `memory_reservation` sized to the memory limit (VERIFY current wasmtime config method names: they have changed across versions, e.g. `static_memory_maximum_size` → `memory_reservation`).

### 13.2 ABI (`lux-wasm-abi` v1)

Guest exports:
| Export | Signature | When |
|---|---|---|
| `lux_abi_version` | `() -> i32` (must return 1) | load |
| `lux_describe` | `() -> i64` (packed `ptr<<32 \| len`) → UTF-8 JSON `NodeDescriptor` subset (ports, params) | load (Worker) |
| `lux_init` | `(cfg_ptr: i32, cfg_len: i32) -> i32` (0 = ok) | instantiate (Worker, fanned out by the Compiler); guest may allocate here |
| `lux_io_layout` | `() -> i32` → ptr to `IoLayout` struct in guest memory | after init |
| `lux_process` | `() -> i32` (0 = ok, else error code) | every frame (RT) |
| `lux_event` | `(kind: i32) -> ()` | launch/stop/discontinuity |
| `memory` | exported linear memory | — |

`IoLayout` is a guest-owned, fixed C-layout struct telling the host where to write inputs and read outputs:
```c
struct LuxIoLayout {                       // all offsets are guest linear-memory addresses
    uint32_t abi;                          // 1
    uint32_t ctx_ptr;                      // LuxFrameCtx written by host every frame
    uint32_t params_ptr;  uint32_t params_len;   // f32 array, slot order = descriptor order
    uint32_t n_inputs;    LuxPortBuf inputs[16];
    uint32_t n_outputs;   LuxPortBuf outputs[16];
};
struct LuxPortBuf { uint32_t kind; uint32_t ptr; uint32_t cap_bytes; uint32_t len; };   // kind: SCALAR, VEC4, COLOR, TRIGGER, AUDIO, FRAME_RGBW_F32, FIELD_F32, IMAGE_RGBA_F32
struct LuxFrameCtx { double show_t, clip_t, beat; float dt, bpm, beat_phase; uint32_t frame_lo, frame_hi, n_pixels, flags /*discontinuity…*/; uint64_t seed; };
```

**Per-frame protocol** (RT thread; host-side copies only, no allocation):
1. Write `LuxFrameCtx`, the params and control inputs into guest memory: `memory.data_mut(&mut store)[ptr..]`.
2. For Frame inputs, copy the domain pixels as interleaved RGBW f32 (`cap_bytes` must be ≥ 16·N, validated at init; otherwise `E0801`).
3. Set fuel: `store.set_fuel(budget)`. Set the epoch deadline: `store.set_epoch_deadline(1)`.
4. Call `lux_process` through a pre-resolved `TypedFunc<(), i32>`.
5. Read outputs back into arena buffers. Validate `len ≤ cap` and sanitize floats (NaN → 0).

**Static data at init.** Geometry (positions and topology for the node's domain) is written once at `lux_init` through the cfg blob, so per-frame copies are only inputs and outputs. The guest gets `n_pixels` and domain order. If the PixelTable's `TopologyVersion` changes (or its `GeometryVersion`, when the node reads positions), the instance is re-initialized on a Worker and swapped in through `ShowSwap`.

### 13.3 Limits

| Limit | Default | Configurable | Enforcement |
|---|---|---|---|
| Fuel per `lux_process` | calibrated: `fuel_per_ms × node_budget_ms` (calibration benchmark at engine start; ≈ default 2 ms) | per node, ≤ 8 ms | `Trap::OutOfFuel` → `NodeError::Timeout` |
| Wall-clock backstop | epoch ticker thread increments every 1 ms; deadline 1 tick beyond budget+2 ms | engine-wide | epoch interruption trap |
| Linear memory | 64 MiB (Pi: 32 MiB) | per node ≤ 512 MiB | `StoreLimits` via `ResourceLimiter` (`memory_size`) |
| Tables / instances | 10 000 elements / 1 instance | no | `StoreLimitsBuilder` |
| Fuel per `lux_init` | 10× process budget | — | as above (runs on Worker) |
| Log output | 16 messages/s, 256 B each | — | host function rate limiter |

On trap: `NodeError::Trap(code)` → fault state machine (§8.6). After a trap, the `Store` may hold inconsistent guest state, so the node goes to `Panicked`. The Compiler builds a fresh `Store` on a Worker, re-runs `lux_init`, and installs it as a fresh state object through `ShowSwap` (§8.5); the trapped `Store` is retired to the Graveyard.

VERIFY: confirm that `TypedFunc::call` on a pre-instantiated store performs no host heap allocation in steady state (wasmtime may allocate on trap paths only). Measure with the counting allocator in CI (§20.4).

### 13.4 Host functions (module `lux`)
| Import | Signature | Notes |
|---|---|---|
| `lux.log` | `(level: i32, ptr: i32, len: i32)` | copied into a preallocated ring of 64 × 256 B; rate-limited |
| `lux.noise3` | `(x: f32, y: f32, z: f32) -> f32` | same reference noise as the VM |
| `lux.fbm3` | `(x, y, z: f32, octaves: i32) -> f32` | |
| `lux.hash` | `(a: i32, b: i32) -> i32` | |
| `lux.gradient` | `(lut: i32, t: f32, out_ptr: i32)` | sample a gradient param LUT into guest memory |

All are pure and allocation-free. No time, file, network or random syscalls exist: time and seed come via the ctx, which keeps nodes deterministic.

### 13.5 Guest SDKs
* **Rust:** crate `lux-node-wasm` with `#[lux_node]` macro generating the exports from a struct implementing `trait WasmNode { fn describe(); fn init(&mut self, geo: &Geometry); fn process(&mut self, io: &mut Io) }`, built for `wasm32-unknown-unknown`.
* **C/C++/Zig:** a header `lux_node.h`.
* **AssemblyScript:** a template.
* Each SDK includes a local test harness that runs the module in the same wasmtime config.

### 13.6 Execution placement
WASM nodes run **in-frame on the RT thread** (or on a render-pool worker when the schedule has parallel CPU steps), within their fuel budget. A node can opt into `async_mode` (param): it runs on a dedicated low-priority worker one frame behind, double-buffered, with outputs latency = 1. This is for heavy simulations where latency is acceptable. See §24 Q3.

---

## 14. Media and external source nodes

```rust
pub trait MediaSource: Send + 'static {
    /// Called on Workers. Pushes decoded frames into the ring.
    fn pump(&mut self, ring: &mut FrameRingProducer, clock: &MediaClock) -> MediaStatus;
}
pub struct FrameRing { slots: [MediaFrame; 4] }    // preallocated textures (GPU) or CpuImages; SPSC handoff of indices
pub enum MediaSync { FreeRun, ClipTime, BeatLoop { beats: f32 }, Scrub(ParamSlotId) }
pub enum MediaStatus { Ok, Eof, Stalled, Lost(&'static str) }
```

* **RT-side node behaviour.** Each frame, take the newest frame whose PTS ≤ target time. If none is newer, hold the current frame (`LastGood`). If no frame has arrived for longer than `timeout` (default 2 s for camera/NDI, ∞ for files), apply the node's `on_lost` param: `Hold | Black | Fallback(asset)`.
* **Upload.** Decoders on Workers decode to CPU memory. Uploads happen through `queue.write_texture` *on the RT thread*, which is bounded and allocation-free in our code (VERIFY wgpu staging behaviour, §23.6), or on a Worker using a second queue handle if supported. HAP/DXT GPU-compressed codecs are uploaded as BC textures where the adapter supports `TEXTURE_COMPRESSION_BC` (M3+, §24 Q10).
* **Formats.** Images via the `image` crate (PNG, JPEG, GIF animated, WebP). Video via an optional FFmpeg feature (`ffmpeg-next`; LGPL dynamic linking, VERIFY licence obligations for distribution) or platform decoders (AVFoundation, Media Foundation, GStreamer) behind one trait. Image sequences are supported.
* **Camera.** Platform capture (`nokhwa` or platform APIs), on a Worker.
* **NDI** (runtime-loaded SDK per spine §4), **Spout/Syphon** inputs are texture sources. Spout/Syphon share GPU textures, which is zero-copy where the wgpu backend interop allows (VERIFY: needs wgpu-hal interop with D3D11/Metal texture sharing).
* **Text.** Layout with `cosmic-text` (or `fontdue` for minimal builds) on a Worker → glyph atlas texture + layout buffer. The Text node renders via a GPU pass (or CPU blit), with params for content, font asset, size, scroll speed, colour and alignment. Changing the text triggers a re-layout on the Worker. The old texture is shown until the new one is ready (the rebind fast path).
* **Generative video input** (`08`): just another `MediaSource` (WebSocket/NDI/Spout) with the same contract.

---
## 15. Built-in node catalogue

### 15.0 Legend
* **Impl:**
  * `K` = Kernel (Pixel IR, fusible, GPU+CPU)
  * `G` = explicit GPU pass
  * `C` = explicit CPU step
  * `G/C` = both backends
  * `Ctl` = control-rate
  * `M` = media source
  * `X` = expands to a subgraph (macro)
* **State:**
  * `—` none
  * `N` per-node control state (phase accumulators, counters)
  * `P` per-pixel persistent buffer
  * `R` per-prop state
  * `T` persistent texture
* **M:** the milestone where the node first ships (§21).
* Every generator/field node has the common params `intensity` (Float 0..1+), `white` (Float 0..1, writes the W channel), `selection` (structural, optional; ∩ graph scope), and `seed` where random. Every node with a speed has `speed: Rate` (Hz or beat-synced) and `phase_offset`. These are not repeated in the tables.
* IDs are `lux.<cat>.<name>@1`.

### 15.1 Generators (output `Frame`, or lazy `Field`/`PixelSignal` where noted)

| ID | Outputs | Key params | Impl | State | M |
|---|---|---|---|---|---|
| `gen.solid` | Field·Color | color | K | — | M0 |
| `gen.gradient` | Field·Color | gradient, mode (linear axis / radial / angular / along-strand / along-prop-index), axis, center, repeat, offset (animatable via speed) | K | N | M0 (linear + strand) |
| `gen.rainbow` | Field·Color | mode (strand / spatial axis / prop index), spread (cycles per unit), saturation, speed | K | N | M0 |
| `gen.chase` | PixelSignal·Color | width, gap, softness, direction (fwd/rev/ping-pong/center-out/out-center), colors (palette), count | K | N | M0 |
| `gen.sparkle` | Field·Color | density (per second per pixel), decay (s), color/palette, peak | K | P (per-pixel energy, `StateLoad/Store` inline) | M0 |
| `gen.noise` | Field·Color | type (simplex/perlin/value/worley), scale, octaves (structural), lacunarity, gain, speed (time axis), gradient | K | N | M0 (CPU), M1 (GPU) |
| `gen.plasma` | Field·Color | scale, complexity (1–4 terms, structural), speed, palette | K | N | M1 |
| `gen.fire` | Texture (canvas) or PixelSignal (per-strand, "upward along strand") | cooling, sparking, height, palette (fire default), wind | G/C (heat diffusion on a grid, Texels domain or per-strand array). M1 ships the per-strand PixelSignal form: a CPU node with a GPU lowering (one invocation per strand and step, then one per pixel for the palette; its control part runs on the CPU). Both arms draw from a counter-based hash RNG keyed by seed, step counter and strand (salted by the emitter's document id), so they produce the same output for the same seed and frame | N + P (step clock; per-pixel heat, carried across recompiles and remapped with its pixels, §8.5)/T | M1 |
| `gen.bars` | Field·Color | count, direction (axis or angle), width, softness, palette, motion (scroll/bounce/compress) | K | N | M1 |
| `gen.strobe_gen` | Field·Color | rate (beats), duty, color | K | N | M1 |
| `gen.text` | Texture | text, font asset, size, color, align, scroll (none/left/up), speed, outline | G/C + Worker raster | T (atlas) | M2 |
| `gen.image` | Texture | asset, fit (contain/cover/stretch/tile), scroll, rotate | M + G/C | — | M1 |
| `gen.video` | Texture | asset, sync (FreeRun/ClipTime/BeatLoop/Scrub), speed, loop mode, in/out points, on_lost | M | — | M3 |
| `gen.camera` | Texture | device, resolution, on_lost | M | — | M3 |
| `gen.ndi_in` / `gen.spout_in` / `gen.syphon_in` | Texture | source name, on_lost | M | — | M3 |
| `gen.particles` | Frame (+ optional Texture) | emitter (point/line/sphere/selection surface), rate, burst (Trigger), lifetime, velocity + spread, gravity, drag, turbulence (curl noise), size (m), color over life (gradient), max particles (structural; capacity) | G (compute sim + binned splat) / C (≤ 20k particles) | P (particle buffers) | M2 |
| `gen.test_pattern` | Frame | pattern: walk (one pixel at a time, index readout), strand-ID colours, prop-ID colours, RGBW channel check, colour bars, gradient ramp (gamma check), all-on level | K / C | N | M0 |
| `gen.color_wash` | Field·Color | palette, cycle time, mode (smooth/step), shimmer | K | N | M1 |
| `media.seq` (`lux.media.seq@1`) | Frame | FSEQ asset, channel map (`SeqChannelMap`), sync to content time | C (implemented by 06 in `lux-seq` as `SeqPlayerNode`, registered through the node SDK; SC-06-7) | — | M3 (SC-06-10) |

**Particles splat algorithm.** Pixel positions are binned into a uniform 3D grid at compile time (Compiler thread, rebuilt on `GeometryVersion` change; cell = 2× max particle size). Each frame, a compute pass bins live particles into cells (counting sort with atomics). A second pass, per pixel, iterates the 27 neighbouring cells and accumulates `color × kernel(d/size)`. Complexity: `O(N + P + N·k̄)`, where k̄ is the mean number of particles near a pixel, capped at 64 per pixel. The CPU fallback is identical, with rayon over pixel blocks.

### 15.2 Spatial fields (output `Field`)

| ID | Key params | Notes | Impl | M |
|---|---|---|---|---|
| `field.sphere` | center (m), radius, softness, falloff curve, inside/outside color, shell mode (ring thickness) | SDF-based | K | M1 |
| `field.plane_wave` | direction, wavelength, profile (sine/tri/square/saw), gradient, speed | §9.1 example | K | M1 |
| `field.radial` | center, axis (for cylindrical), rings, twist, speed | radial and spiral rings around an axis | K | M1 |
| `field.noise3d` | type, scale, octaves, speed (4D time slice via wrapped offset, §7.6), warp amount | | K | M1 |
| `field.curl_noise` | scale, speed → Field·Vec3 | for domain warps / particle forces | K | M2 |
| `field.box` / `field.cylinder` / `field.cone` | transform, softness | SDF primitives | K | M1 |
| `field.sdf_op` | union / intersect / subtract / smooth-min (k) of Field·Scalar inputs | | K | M1 |
| `field.sweep` | axis, angle speed, width, softness | rotating plane (radar/lighthouse) | K | M1 |
| `field.ripple3d` | origin, trigger (spawn), speed (m/s), decay, max ripples (structural ≤ 16) | ring buffer of ripple start times in node state (N) → uniforms | K | M2 |
| `field.distance` | target (point/line/selection centroid) → Field·Scalar | | K | M1 |
| `field.coords` | outputs pos, pos_norm, uv(canvas), normal as Field·Vec3/Scalar | building block for math graphs | K | M1 |
| `field.transform` | translate, rotate (euler/axis-angle), scale, pivot; applies to the upstream *Field* domain | `WithCtx(Pos)` | K | M1 |
| `field.twist` / `field.bend` / `field.repeat` (mod space) / `field.mirror3d` / `field.polar` | domain warps | `WithCtx` | K | M1–M2 |
| `field.warp` | displacement Field·Vec3 input, amount | domain warp by another field | K | M2 |
| `field.tex_as_field` | texture, canvas | `TexAsField` converter explicitly | K | M1 |

### 15.3 Topology and prop effects (output `PixelSignal` unless noted)

These run in topology coordinates (`StrandU`, `GridXY`, `PropIndex`, `PolarProp`). The `buffer` param chooses the coordinate system: `strand` (1D along the wiring order), `grid` (the prop's native 2D render buffer, as defined by `03` buffer styles) or `polar` (around the buffer centre). xLights-style effects are described generically here (behaviour only), and are implemented from first principles.

| ID | Behaviour (generic description) | Key params | Impl | State | M |
|---|---|---|---|---|---|
| `topo.chase_strand` | Pulses travel along each strand by index | width, count, speed, direction, per-strand offset, palette | K | N | M0 |
| `topo.strand_gradient` | Gradient mapped along each strand / prop | gradient, reverse, mirror | K | — | M1 |
| `topo.per_prop` | Per-prop value: random colour/offset/hue per prop, or by prop index modulo N | mode, palette, offset spread | K | — | M1 |
| `topo.prop_index_fx` | Applies a phase offset per prop (staggered) to an upstream PixelSignal or Field | stagger amount, order (index/random/spatial X/Y/Z) | K (`WithCtx` on time-phase) | — | M1 |
| `topo.single_strand` | Chase with skips: groups of `on` pixels separated by `skip` pixels, moving in steps | on, skip, step rate, colours (cycle), bounce | K | N | M1 |
| `topo.comet` | A bright head with an exponentially decaying tail along strand | length, decay, speed, head color, tail gradient, count | K | N | M1 |
| `topo.twinkle` | Random pixels fade in/out independently, each with its own phase and period | density, fade time, min/max level, palette, sync to beat | K (per-pixel hash phase; no state) | — | M1 |
| `topo.meteors` | Particles fall along a direction in the buffer (down / up / left / right / implode / explode), each with a fading trail | count, length, speed, direction, colour mode (palette/rainbow/random), swirl | G/C (per-prop particle arrays) | R | M3 |
| `topo.butterfly` | A colour pattern from combining sinusoids of distance and angle terms around one or more moving centres in the grid/polar buffer; styles select different term combinations | style (1–5), chunks, skip, speed, palette | K | N | M3 |
| `topo.bars_buffer` | Repeating colour bars across the prop buffer: horizontal, vertical, diagonal, expand/compress from centre; optional 3D shading | count, direction, highlight, 3D, cycles | K | N | M1 |
| `topo.spirals` | N helical bands wrapped around the buffer (as if the 2D buffer were a cylinder), rotating over time | count, rotations, thickness, direction, blend, 3D shading, palette | K | N | M3 |
| `topo.pinwheel` | N arms radiating from a centre, rotating; arm width and twist adjustable | arms, arm size, twist, rotation speed, centre offset, style (sharp/soft/3D) | K (polar) | N | M3 |
| `topo.fan` | Partial-circle blades sweeping from a centre, with start/end radius and angle | blades, start/end angle, radius range, speed | K | N | M3 |
| `topo.marquee` | A rectangular border band of dashes cycling around the buffer perimeter | band size, skip, thickness, speed, reverse | K | N | M3 |
| `topo.ripple_buffer` | Expanding outlined shape (circle/square/triangle/star) from the centre, repeating | shape, thickness, speed, count | K | N | M3 |
| `topo.shockwave` | A single expanding ring with start/end radius and width over the clip duration (progress-based) | start/end radius, start/end width, accel, centre | K | — | M3 |
| `topo.galaxy` | A spiral arm sweeping out from the centre with growing radius and revolutions | revolutions, start/end radius, width, accel, reverse | K | — | M3 |
| `topo.curtain` | Buffer edges "open/close" like curtains with swag shape, from left/right/centre | edge, effect (open/close/open-then-close…), swag, speed | K | — | M3 |
| `topo.wave` | Sine/triangle/square/fractal waveform drawn as a line or filled across the buffer | wave type, count, thickness, height, speed, fill | K | N | M3 |
| `topo.fireworks` | Bursts at random positions with particles expanding outward under gravity, fading | burst rate / trigger, particles per burst, velocity, fade, gravity | G/C | R | M3 |
| `topo.snowflakes` | Flakes of N pixel shapes drift down and accumulate (optional) | count, type, speed, accumulate | C/G | R | M3 |
| `topo.snowstorm` | Many moving points with trails, wandering with noise | count, trail length, speed | G/C | R | M3 |
| `topo.garlands` | Swags (catenary shapes) of colour bands stacking down the buffer | type, spacing, cycles | K | — | M3 |
| `topo.circles` | Bouncing circles (solid/ring/radial) in the buffer, optional collisions | count, size, bounce, radial | C/G | R | M3 |
| `topo.life` | Conway-style cellular automaton on the prop grid with configurable rule (B/S notation) and reseed | rule, density, step rate (beats), reseed trigger | C/G | R (ping-pong grid) | M3 |
| `topo.spirograph` | Hypotrochoid curve traced in the buffer with animated parameters | R, r, d, speed, thickness | K (distance to sampled curve; samples precomputed per frame into a uniform array of ≤ 256 points) | N | M3 |
| `topo.tree_fx` | Horizontal branches lit sequentially bottom→top on tree-type props | branches, speed | K | — | M3 |
| `topo.candle` | Per-pixel flicker modelled by a low-pass random walk; wind gusts | flicker, wind, colour temp | K (hash noise over time) | — | M2 |
| `topo.shimmer` | Whole-prop on/off flicker at a rate, with duty cycle; random per prop option | rate, duty, per-prop | K | — | M2 |
| `topo.lines` | N points move around the buffer, joined by lines, with trails | count, thickness, trails, speed | G/C | R | M3 |
| `topo.fill` | Fills the buffer progressively from an edge, by progress or speed | direction, band, progress | K | — | M2 |
| `topo.morph` | A band moving from a start line to an end line (both definable in buffer coords), with a head and tail | start/end points, head length, duration, repeat | K | — | M3 |
| `topo.spectrum` | Audio spectrum bars along strands or as columns in the grid | band count, scale (log), decay, palette, mirror | K (band values as uniforms, ≤ 64) | N (peak hold) | M2 |
| `topo.vu_meter` | Level meter along strand/up columns, multiple styles | source band, range dB, peak hold, colours | K | N | M2 |
| `topo.liquid` | 2D fluid sim on the prop grid | — | G | T | M6 (deferred) |

`03` decides the "default render buffer style" per prop. `topo.*` nodes read `GridXY/GridSize`, which `03` computes for the active buffer style. A param `buffer_style_override` (structural) requests a different style; it is passed to `03` as a request for an extra topo column set.

### 15.4 Filters and FX

| ID | Types (resolved T) | Key params | Impl by T | State | M |
|---|---|---|---|---|---|
| `fx.brightness` | Pointwise | amount (pixel_varying), gamma-like curve (creative) | K | — | M0 |
| `fx.hue_shift` | Pointwise | amount (turns), mode (HSV / OKLCh) | K | — | M1 |
| `fx.saturation` | Pointwise | amount | K | — | M1 |
| `fx.contrast` / `fx.levels` | Pointwise | contrast, pivot / in-black, in-white, gamma, out range | K | — | M1 |
| `fx.invert` | Pointwise | amount | K | — | M1 |
| `fx.posterize` | Pointwise | levels, per channel or luma | K | — | M1 |
| `fx.colorize` / `fx.gradient_map` | Pointwise | gradient (luma → colour) | K | — | M1 |
| `fx.tint` | Pointwise | color, amount, mode (multiply/screen/overlay) | K | — | M1 |
| `fx.threshold` | Pointwise | level, softness → Field·Scalar or Frame | K | — | M1 |
| `fx.strobe` | Pointwise | rate (beats/Hz), duty, mode (black / white flash / invert), trigger input (flash on trigger), **safe mode** (max 3 Hz flashes by default, see §18) | K | N | M1 |
| `fx.trails` | Frame | decay (s or per-beat), mode (max / additive / average) | K (StateLoad/Store) | P | M1 |
| `fx.echo` | Frame | delay frames (≤ 32, structural capacity), feedback, count | K (ring of P buffers; reads by index) | P×k | M2 |
| `fx.freeze` | Frame/Texture | hold (bool/trigger), release fade | K / G | P/T | M2 |
| `fx.blur` | Frame (strand / knn) / Texture (separable Gaussian) | radius, mode, iterations | Frame: K with neighbour loads (barrier per iteration); Texture: G (two passes) / C | — | M1 (Texture), M2 (Frame) |
| `fx.kaleidoscope` | Field / Texture / Frame (via splat) | segments, angle, center, mirror | Field: K (`WithCtx`); Texture: G; Frame: auto round-trip (W0203) | — | M1 |
| `fx.mirror` | Field / PixelSignal / Texture | axis/plane, offset, mode (mirror / flip / fold) | K (`WithCtx`) / G | — | M1 |
| `fx.rotate` / `fx.zoom` / `fx.translate` | Field / Texture | angle/speed, zoom, offset | K / G | N | M1 |
| `fx.pixelate` | Field / Texture / Frame | Field: quantize pos to a cell grid (`WithCtx(floor(pos/cell)*cell)`); Texture: block downsample; Frame: group pixels by cell id (precomputed cell id per pixel; average via 2-pass segmented reduction) | K / G / G/C | — | M1 |
| `fx.feedback` | Texture / Frame | zoom, rotate, translate, decay, hue drift, blend (over/add/max), init | Texture: G with persistent ping-pong T; Frame: K with P (spatial transform not possible on Frame → only decay/hue drift; spatial transforms need Texture mode) | T/P | M2 |
| `fx.displace` | Texture | displacement source (Field·Vec2 / Texture), amount | G | — | M2 |
| `fx.edge` | Texture | method (sobel), strength | G | — | M3 |
| `fx.chroma_split` | Texture / Field | offset, angle | G / K | — | M2 |
| `fx.noise_grain` | Pointwise | amount, size, animated | K | — | M2 |
| `fx.vignette` | Field / Texture | radius, softness, center | K / G | — | M1 |
| `fx.fade` | Pointwise | to (black/white/color), amount | K | — | M1 |
| `fx.shift_strand` | Frame / PixelSignal | offset pixels (float, interpolated), wrap | PixelSignal: K (`WithCtx` topo); Frame: K neighbour load (barrier) | — | M1 |
| `fx.time_offset` | Field / PixelSignal (upstream time-varying) | offset (s/beats), per-prop stagger | K (`WithCtx` time phase) | — | M2 |
| `fx.lut3d` | Pointwise | asset (.cube), amount | K (3D texture sample) | — | M3 |
| `fx.isf_filter` / `fx.shader` | — | (user nodes, §10–§11) | — | — | M1/M3 |

### 15.5 Compositing

| ID | Inputs → Output | Key params | Impl | M |
|---|---|---|---|---|
| `comp.blend` | a: T, b: T → T (T ∈ Pointwise or Texture) | mode (BlendMode, shared with mixer), opacity (pixel_varying) | K (Pointwise) / G (Texture) | M0 (Normal, Add, Multiply, Screen, Max via `lux-render::blend`) |
| `comp.layer_stack` | variadic n ≥ 2 → T | per-layer mode + opacity + enable (dynamic params) | K / G | M1 |
| `comp.crossfade` | a, b, mix → T | curve (linear / equal-power / cut) | K / G | M1 |
| `comp.switch` | variadic n, index (Int) → T | crossfade time on change | K (select per uniform) / G | M1 |
| `comp.mask` | in: Frame/Field, mask: Field·Scalar/Frame (luma or alpha) → same | invert, feather (Field only), mode (multiply alpha / multiply color) | K | M1 |
| `comp.selection_mask` | in, selection → same | invert, feather (m, spatial distance to selection boundary; distance precomputed per pixel at compile) | K | M0 |
| `comp.route` | variadic (input_i, selection_i) → Frame | first-match / blend overlaps | K | M1 |
| `comp.alpha` | in → same | op: set α / luma→α / premultiply / unpremultiply / α threshold | K | M1 |
| `comp.over` | fg, bg → same | Porter-Duff over (premultiplied) | K | M1 |
| `comp.key` | Texture → Texture | luma/chroma key, tolerance, softness | G | M3 |
| `comp.transition` | a, b, progress → T | wipe (direction, softness), dissolve (noise), iris, push; also hosts ISF transitions | K / G | M2 |
| `sel.by_tag` / `sel.by_group` / `sel.by_region` (box/sphere) / `sel.query` | → Selection | tag expr, region, query string (03 query language) | compile-time (folded) | M0 (tag), M1 |
| `sel.union` / `sel.intersect` / `sel.subtract` / `sel.invert` | Selection ops | — | folded | M1 |

**BlendMode set** (kernels live in `lux-render::blend`, shared with `05`):
* Normal (over)
* Add
* Subtract
* Multiply
* Screen
* Overlay
* Soft light
* Hard light
* Lighten (max)
* Darken (min)
* Difference
* Exclusion
* Hue, Saturation, Color, Luminosity (non-separable, in OKLCh)
* Alpha-mask (b's luma masks a)
* LTP (latest takes precedence; a when b's α = 0 else b)
* HTP (highest takes precedence; per-channel max, DMX-style)

All modes operate in linear light on premultiplied values. Formulas that are defined on display-referred values (overlay, soft light) are applied on values clamped to [0,1] per channel, with the HDR excess added back (VERIFY behaviour is acceptable to LDs; it is documented in node help).

### 15.6 Control (control rate; also lifted to Pointwise where noted)

| ID | Inputs → Outputs | Key params | Impl | State | M |
|---|---|---|---|---|---|
| `ctl.lfo` | (reset: Trigger) → value: Scalar | shape (sine/tri/saw up/saw down/square/pulse(duty)/S&H random/smooth random/custom curve), rate (Hz/beats), phase, bipolar, min/max, swing | Ctl | N | M0 |
| `ctl.envelope` | gate/trigger → Scalar | ADSR (s or beats), curve per segment, retrigger mode (restart/legato), velocity sensitivity | Ctl | N | M2 |
| `ctl.ar_follower` | in: Scalar → Scalar | attack, release | Ctl | N | M2 |
| `ctl.math` | a, b → out (Lifted) | op: add, sub, mul, div (safe), mod (floored), pow, min, max, atan2, abs, neg, sign, floor, ceil, round, fract, sqrt (safe), exp, log (safe), sin, cos, tan, step, smoothstep | Ctl / K | — | M1 |
| `ctl.map_range` | in → out (Lifted) | in range, out range, clamp, curve | Ctl / K | — | M1 |
| `ctl.clamp` / `ctl.mix` / `ctl.curve` | Lifted | curve LUT | Ctl / K | — | M1 |
| `ctl.expression` | variadic a..h → out (Lifted) | expression text (structural), e.g. `sin(a*tau + t) * b` — compiled to IR (§24 Q7) | Ctl / K | — | M2 |
| `ctl.compare` | a, b → Bool (Lifted to Field·Scalar 0/1) | op (<, ≤, ==ε, ≥, >, ≠), epsilon | Ctl / K | — | M1 |
| `ctl.logic` | a, b (Bool) → Bool | and/or/xor/not/nand | Ctl | — | M1 |
| `ctl.select` | cond, a, b → out (Lifted) | — | Ctl / K | — | M1 |
| `ctl.sample_hold` | in, trigger → out | mode (sample / track-and-hold), glide | Ctl | N | M2 |
| `ctl.slew` | in → out | rise/fall time, mode (linear/exp) | Ctl | N | M1 |
| `ctl.smooth` | in → out | one-euro filter (min cutoff, beta) for jittery sensor/MIDI input | Ctl | N | M2 |
| `ctl.counter` | inc/dec/reset triggers → Int | min, max, wrap/clamp/ping-pong, step | Ctl | N | M2 |
| `ctl.sequencer` | (clock: Trigger or beat-sync) → value: Scalar, gate: Trigger, step: Int | steps (1–64, values + gates + probability), rate (beats), direction (fwd/rev/pingpong/random), swing, glide | Ctl | N | M2 |
| `ctl.random` | trigger → Scalar | distribution (uniform/gauss), range, seed | Ctl | N | M1 |
| `ctl.noise1d` | → Scalar | rate, octaves | Ctl | N | M1 |
| `ctl.spring` | target → out | stiffness, damping, mass | Ctl | N | M2 |
| `ctl.quantize` | in → out | step, mode | Ctl / K | — | M1 |
| `ctl.time` | → t, beat, bar, phase, clip progress (Scalars) | mode | Ctl | — | M0 |
| `ctl.beat_clock` | → beat: Trigger, bar: Trigger, division: Trigger | division (1/32 … 8 bars), offset, swing | Ctl | N | M2 |
| `ctl.trigger_ops` | trigger → trigger | op: divide (every N), delay (beats/s), probability, debounce, burst (n repeats at rate), merge (variadic) | Ctl | N | M2 |
| `ctl.edge` | Scalar/Bool → Trigger | rising/falling/both, threshold, hysteresis | Ctl | N | M1 |
| `ctl.toggle` / `ctl.flipflop` | trigger → Bool | — | Ctl | N | M2 |
| `ctl.color_compose` | h, s, v / r, g, b, w / kelvin → Color | space (HSV, OKLCh, RGB, Kelvin) | Ctl / K | — | M1 |
| `ctl.color_split` | Color → components | space | Ctl / K | — | M1 |
| `ctl.palette` | index or t → Color | palette (project palette ref), interpolation (step/linear/OKLab) | Ctl / K | — | M1 |
| `ctl.vec_compose` / `ctl.vec_split` | Scalars ↔ Vec | — | Ctl / K | — | M1 |
| `ctl.param_in` | → value | external param path binding (read-only view of another parameter, e.g. `/master/intensity`; there is no `/master/brightness`, SC-05-2) | Ctl | — | M2 |
| `ctl.macro_in` | → value | macro id (`/macros/{id}`) | Ctl | — | M2 |
| `ctl.average` / `ctl.probe` | Frame/Texture/Field → Color/Scalar (reduction, latency 1 on GPU) | region/pixel index, mode (mean/max/luma) | G+readback / C | — | M2 |

### 15.7 Audio

| ID | Outputs | Key params | Impl | M |
|---|---|---|---|---|
| `audio.in` | AudioFeatures | source (main/sidechain bus/stem) | Ctl (reads `FrameCtx.audio`) | M2 |
| `audio.band` | Scalar | band (low/mid/high or index of N), gain, gate, attack/release, normalize (auto gain) | Ctl | M2 |
| `audio.rms` / `audio.peak` | Scalar | window, dB/linear | Ctl | M2 |
| `audio.onset` | Trigger (+ strength Scalar) | band, sensitivity, refractory (ms) | Ctl | M2 |
| `audio.beat` | Trigger beat/downbeat, phase Scalar | source (audio tracker / transport / Link) | Ctl | M2 |
| `audio.bpm` | Scalar | — | Ctl | M2 |
| `audio.spectrum` | PixelSignal·Scalar (bands across `StrandU`/grid x) | band count ≤ 64, log/linear, smoothing | K (band array uniform) | M2 |
| `audio.waveform_tex` / `audio.fft_tex` | Texture | size | G/C upload | M3 (for ISF) |
| `audio.stem` | AudioFeatures | stem (drums/bass/vocals/other) when available (`05`/`08`) | Ctl | M5 |

### 15.8 Conversion, structure, utility, debug

| ID | Purpose | Impl | M |
|---|---|---|---|
| `conv.project` | Texture → Frame via canvas (filter: bilinear / mip by footprint / area) | K (SampleTex with LOD from `UvFootprint`) | M1 |
| `conv.rasterize` | Field/PixelSignal → Frame (domain = selection ∩ scope) | K | M0 (the only auto-converter in M0) |
| `conv.splat` | Frame → Texture (canvas, radius, hole fill via jump-flood) | G / C | M2 |
| `conv.field_to_tex` | Field → Texture (canvas inverse projection) | K (Texels domain) | M1 |
| `conv.fill` / `conv.gray` / `conv.vec_to_color` / `conv.pulse` / `conv.edge` / `conv.selection_mask` / `conv.selection_field` | auto-converters (§3.6) | K / Ctl | M1 |
| `struct.graph_input` / `struct.graph_output` | interface ports | — | M0 |
| `struct.subgraph` | subgraph host | expand | M1 |
| `struct.feedback` | feedback pair (§6.7) | — | M1 |
| `struct.reroute` | wire organisation (erased at compile) | — | M1 |
| `struct.trigger_out` / `struct.signal_out` | export Trigger/Scalar to `05` (clip signals: e.g. "clip finished", "drop detected") | Ctl | M2 |
| `struct.constant_*` | Scalar/Vec/Color/Gradient constants (folded) | — | M0 |
| `debug.probe_view` | shows a value overlay (UI only, a tap) | tap | M1 |
| `debug.index_view` | colours pixels by index/strand/prop for mapping checks | K | M1 |
| `debug.nan_highlight` | highlights pixels that were sanitized (debug builds) | K | M2 |
| `debug.timer` | shows per-node timings on the graph (UI overlay via taps) | — | M1 |

### 15.9 Catalogue governance
* Every built-in node has a doc page generated from its descriptor plus `docs/*.md`. The same text is exported to `08` as tool grounding (`NodeCatalogExport`).
* Adding a built-in node requires the authoring checklist (§9.3).
* Node IDs, port keys and param keys are API: renames require a major bump plus a migration (§17.2).

---
## 16. Presets, snapshots and morphing

### 16.1 Types

```rust
pub struct NodePreset {              // library-level, per node type
    pub id: PresetId, pub ty: NodeTypeRef, pub name: String, pub tags: Vec<String>,
    pub values: BTreeMap<ParamKey, ParamValue>,
}

pub struct Preset {                  // graph-level (clip param snapshot)
    pub id: PresetId, pub name: String,
    pub scope: PresetScope,          // Exposed (default) | AllParams | Nodes(Vec<NodeId>)
    pub values: BTreeMap<ParamAddr, ParamValue>,   // ParamAddr = (NodeId path, ParamKey) | Exposed(ExposedKey)
    pub color: Option<[u8; 3]>,      // UI pad colour
    pub quantize: Option<Quantize>,  // optional: recall quantized to the beat grid (05 `Quantize`; ERRATA E10 naming)
}

pub struct MorphState { pub a: PresetId, pub b: PresetId, pub x: f32 }  // live: x is the morph param's slot in 01 RtState.slots
```

### 16.2 Recall semantics
| Mode | Who | Effect | Undo |
|---|---|---|---|
| **Edit recall** | `RecallPreset { commit: true }` command | Writes values into the document defaults (Value-dirty) | yes |
| **Live recall** | `05` performance action / MIDI pad / API | Writes values into the live layer of the params' slots (`SlotState.live_value`/`live_active` in 01 `RtState.slots`) with optional `morph_time` (s/beats); the document is unchanged | no (it is a performance gesture; "Capture" in `05` commits it) |
| **Morph** | `/…/graph/presets/morph` Scalar 0..1 | Per param `v = interp(a[p], b[p], x)` | no |

Interpolation per `ParamKind`:
* Float/Vec/Angle: linear in the param's *curve space* (log params interpolate in log space). Angles take the shortest arc.
* Color: in OKLab.
* Gradient: stopwise if the stop counts match; otherwise crossfade the LUTs.
* Int/Enum/Bool/Seed: switch at `x ≥ 0.5`.
* Rate: in log space if the units match; otherwise switch.
* Structural params (asset, text, selection) are **excluded** from morphs. They switch at the end of a timed recall, or immediately for a commit recall (which triggers a rebind or recompile; the UI marks presets containing structural params with a ⚠).

Morph and timed recalls are executed by `05`'s modulation step, which writes `SlotState` fields only (the live layer, ERRATA E6) at control rate. The graph runtime just sees `SlotState.smoothed` (§3.7). **Missing params** (a preset saved before a node was deleted) are ignored and reported once. A preset value outside a param's (possibly narrowed) range is clamped.

---

## 17. Graph versioning

There are three independent version axes:

### 17.1 File schema (`luxgraph/graph@MAJOR.MINOR.PATCH`)
* Migrations are pure functions on `serde_json::Value`, `v1 → v2 → …`, living in `lux-model::migrate::graph`. They are tested with fixture files (`tests/fixtures/graph/v1.0.0/*.json` → expected `vX`), per spine §12.
* Readers accept any older major version (by migrating) and refuse newer major versions with a clear error. A newer *minor* version loads, and unknown fields are preserved in `extra: Map` so a round trip through an older engine does not drop data (`#[serde(flatten)] extra`).

### 17.2 Node type versions
* `NodeTypeRef.major` bumps on breaking port or param changes. `NodeType::migrate_params(from=(major, minor))` upgrades stored params on load. A major bump may also provide a **port rename map** (`old port key → new key`) applied to edges.
* An old major version can be kept registered as a *shim*: a `BuiltNode::Expand(Graph)` that reproduces the old behaviour from new nodes. That way old shows render identically.
* Removing a node type entirely requires either a shim or a documented replacement in `ReplaceNodeType` migrations.

### 17.3 Library graph content versions
```rust
pub struct LibraryGraph { pub id: LibraryGraphId, pub versions: Vec<LibraryVersion> }
pub struct LibraryVersion { pub version: GraphVersion /* semver */, pub content_hash: Sha256 /* persisted: sha256 per SC-06-6 / ERRATA E17 */, pub graph: AssetRef, pub notes: String, pub interface_hash: u64 }
```
* `Linked` subgraph instances pin `version` (`FollowPolicy::Pinned`) or follow `LatestMinor`/`Latest`.
* **Interface compatibility rule:** a minor version may add exposed params (with defaults) and outputs. It may not remove or retype exposed params or inputs; that requires a major version. `interface_hash` detects violations at publish time.
* Updating a linked instance is a command (`UpdateLinkedVersion`). It is never automatic during show mode (`07` show mode locks structural changes).
* Graph documents store `meta.origin` (created-by: user / AI agent (`08`) / import (ISF/Shadertoy/xLights)) and `meta.revision` (a monotonically increasing integer per save). Undo history is `01`'s; graph-level diffs for the UI and AI use the stable IndexMap order plus IDs (JSON-patch friendly).

---

## 18. Live-show edge cases and failure modes

| # | Situation | Behaviour |
|---|---|---|
| F1 | Node returns error / panics | §8.6: per-node substitution; rest of graph unaffected; fault badge in UI; retries with backoff |
| F2 | Node produces NaN/Inf/negative | Sanitized at program outputs (and at FeedbackWrite); debug counter attributes the node |
| F3 | Shader compile fails after an edit | Old program keeps running; diagnostics with line/col; node shows "last good version running" |
| F4 | Compile takes long (cold cache, big ISF) | Old program runs; "compiling" badge; no frame drop; new clip launch of an uncompiled graph → instance renders Black until ready, `05` may delay launch to next quantize point if `wait_for_ready` (default on for show mode) |
| F5 | GPU device lost (driver reset, TDR from a user shader) | `01` recreates the device. All graph programs are recompiled against the new device. Persistent GPU state is lost (reset), and CPU-side node state is kept. While recovering, `01` can switch the whole show to the CPU backend (programs are compiled for both backends lazily; see §24 Q5). The user shader most recently installed before the loss is marked *suspect* and auto-disabled (Black) until re-enabled |
| F6 | Frame takes longer than budget | Not our decision to drop. `01` watchdog holds the last good FrameOut. We publish per-node timings so the UI can show the culprit; `W0901` |
| F7 | WASM infinite loop / OOM | Fuel/epoch trap or memory limit → Panicked → fresh instance; after 3 traps in 10 s → Quarantined with backoff |
| F8 | Media file missing / corrupt | `on_lost` policy (Hold/Black/Fallback). Missing asset at load → node error E-diag, outputs Black; does not block project load |
| F9 | Camera/NDI source disappears | Hold last frame up to `timeout`, then `on_lost`. Reconnects automatically (Worker polls) |
| F10 | Stage edited live (pixels added/removed) | New `TopologyVersion` → all programs recompile (cheap: kernels take N as a uniform and buffers by binding; pipelines are reused). Per-pixel state is remapped on Render at swap time by pixel identity `(emitter, wire node)` (03 §8.5, §8.5 here). A `GeometryVersion`-only change (props moved) re-uploads positions/UVs with no recompile and no remap |
| F11 | Undo of a node deletion during a show | State kept in the Graveyard's grace pool (60 s, 01 §7.6) and re-injected through `ShowSwap` → restored exactly |
| F12 | User drags a structural param slider (e.g. octaves) | Compiles coalesced inside the Compiler job (latest generation wins, §6.16); old program continues; at most one whole-show compile in flight + the newest pending snapshot |
| F13 | Tempo jump / Link resync / transport seek | `discontinuity` flag; beat-synced phases re-lock instantly (derived from beat position, not integrated); free-running phases continue |
| F14 | Very long uptime (weeks) | f64 time on CPU, wrapped phases to GPU (§7.6); counters u64; noise time recentring |
| F15 | Huge dt after a stall (e.g. 2 s debugger pause / system sleep) | `dt` clamped to 0.1 s for integration; `discontinuity` set when raw_dt > 1 s; particle sims don't explode |
| F16 | Runaway feedback | Values saturate at FRAME_MAX; sanitize prevents NaN; feedback `decay` default < 1 |
| F17 | Photosensitivity: strobe effects | `fx.strobe` and `gen.strobe_gen` default to a **safe mode**: flash frequency limited to ≤ 3 Hz and large-area luminance changes limited (VERIFY against WCAG 2.3.1 / Harding test guidance). Show-level override in `05`/`07` with an explicit warning; the engine-level strobe limiter on the master Frame is `05`'s (SC-05-9, applied at tick step 6 before the colour pipeline); `04` only does per-output brightness and power limiting |
| F18 | Missing node type (older engine / missing plugin) | `MissingNode` placeholder keeps params & edges intact (round-trips), outputs Black |
| F19 | Transient arena exhausted by a new graph | Compile of that graph fails E0601; old program stays; UI suggests lowering texture resolutions |
| F20 | Two clips using the same library graph | Separate instances, separate state; shared pipelines (cache) |
| F21 | Preview tap churn while hovering | Debounced 150 ms; capped at 8 taps |
| F22 | Selection resolves to zero pixels | Kernel dispatch skipped; outputs cleared; Info diagnostic "selection empty" |
| F23 | Subgraph library file updated on disk by another tool | Not auto-reloaded in show mode; in edit mode a "library updated" prompt (`07`) |
| F24 | Readback not complete in time | Previous value kept; stale counter; never blocks |
| F25 | CPU engine with GPU-only nodes | E0501 Black + warning listing affected clips at project load ("this show needs a GPU for 3 clips") |

---

## 19. Performance budget

| Item | Desktop GPU (1M px @60) | Pi 5 CPU (100k px @40) |
|---|---|---|
| Frame budget | 16.7 ms total; graphs ≤ 8 ms GPU | 25 ms total; graphs ≤ 14 ms |
| Kernel cost | ~0.05–0.3 ms per fused kernel per 1M px (memory-bound: 12 B write/px) | VM: target ≥ 400 Mpx·op/s on 3 workers (e.g. 30-op kernel over 100k px ≈ 7.5 ms → guidance: ≤ 2 clips × 1 kernel of ≤ 30 ops concurrently) |
| Control steps | < 50 µs per graph (≤ 100 control nodes) | < 200 µs |
| ComposeParams + uniform upload | < 20 µs (≤ 4 KiB per graph) | < 20 µs |
| Install (swap) | < 100 µs | < 200 µs |
| Compile (warm cache, 100 nodes) | < 5 ms (Workers) | < 30 ms |
| Memory per Frame buffer | 12 MB (1M px: 8 B rgbw + 4 B α) | 1.6–2 MB (100k px: 4×4 B + α) |

Optimization levers, in order: fusion (fewer passes), skipping alpha planes when opaque, identity-domain specialization, constant folding, VM block size tuning, f16 storage when `SHADER_F16` is available, and lower texture resolutions for canvases.

---

## 20. Testing strategy

### 20.1 Unit tests (`lux-graph`, no GPU)
| Area | Cases |
|---|---|
| Type unification | Each row/col of the conversion matrix (§3.5) → expected converter or error; Lifted Math over Scalar/Field/Frame → correct domain join; ambiguity → E0202; defaulting rules |
| Converter IDs | Same edge → same converter NodeId across recompiles; materialize keeps ID |
| Cycle detection | Self-loop; 3-node cycle → E0401 with correct path; cycle through Feedback → OK; two independent feedbacks |
| DCE | Disconnected branch not scheduled but diagnostics still reported; taps as roots |
| Subgraph expansion | Namespaced IDs deterministic; exposed param maps; recursion guard (direct and indirect) |
| Scheduling | Determinism: the same document compiled twice (and in separate processes) gives byte-identical serialized schedules. Tie-breaks follow `(level, NodeId)`, so reordering the IndexMap of nodes *without* changing edges must also give an identical schedule |
| Allocation | Overlap invariant A1; slot count optimal on known graphs (chain → 2 slots ping-pong) |
| Param layout | Slot footprints per ParamKind; path → slot map; exposed param mapping curves |
| Rate checks | Render→Control without reduction → E0301; reduction latency marks per backend |
| Migrations | Fixture graphs v1.0.0 → current; node param migrations; port rename maps; unknown fields preserved on round trip |
| Expression language | Parse/print round trip; precedence; errors with spans |
| Directive parser (WGSL/ISF) | Valid and invalid directive lines; type mismatches with Params struct |

### 20.2 Golden render tests (`lux-render`, CPU backend in CI; GPU backend on GPU runners)
* **Canonical test stage** (shared with `03`):
  * `line100`: a 100-px line, 1 m long, on the X axis.
  * `matrix32x16`: serpentine wiring, 1 cm pitch.
  * `ring24`.
  * `tree8x50`: 8 strands × 50 px, cone geometry.
  * `cloud500`: a random 3D point cloud with a fixed seed.
* For every built-in node, with default params, at `t ∈ {0, 0.5, 3.7} s`, `beat = t·2` and seed 1: render to an f32 pixel dump. Compare with `insta` binary snapshots under tolerance `max_abs ≤ 1e-5` (CPU-to-CPU, same platform). A PNG visualisation is generated for review.
* **Cross-platform:** x86_64 vs aarch64 CPU results must agree within `1e-4` (transcendental approximations are our own, so this is achievable). There is a test for that on the Pi CI runner.
* **GPU/CPU parity:** the same scenes on GPU vs CPU must agree within `max_abs ≤ 2e-3` (f16 storage) and `PSNR ≥ 50 dB`. Noise nodes must agree within `5e-3`.

### 20.3 Property tests (`proptest`)
| Property | Generator |
|---|---|
| Compiler never panics; returns Ok or Diagnostics | Random graphs: 1–60 nodes drawn from the registry, random edges (including type-invalid ones), random params within/outside ranges |
| Every Ok program's schedule respects dependencies | Same; check each step's inputs are produced by earlier steps or are persistent/readback |
| Allocation invariant A1 | Same |
| Fused == unfused | For random kernel-only graphs, evaluate with fusion disabled (each node materialized) vs enabled → equal within 1e-6 (CPU) |
| Serialization round trip | Random graphs → JSON → Graph equal |
| State migration idempotence | Recompile the same document twice → `StatePlan` is all `keep`, no fresh, no migrate |
| Param edits never trigger recompile | Random `SetParam` on uniform params → `DirtyKind::Value` |
| Sanitize | Random float patterns including NaN/Inf/negatives → outputs finite in [0, FRAME_MAX] |
| Preset morph | `x=0` equals preset A, `x=1` equals B; monotonic for linear params |

### 20.4 Real-time tests
* **Allocation:** a counting global allocator (`#[global_allocator]` wrapper with a thread-local "RT section" flag) runs 1000 frames per built-in node and per sample show on the CPU backend → 0 allocations and 0 deallocations inside RT sections. WASM nodes are included (verifies the §13.3 VERIFY).
* **Install:** swapping programs 1000× under load → no allocation on RT, no frame over budget attributable to install (> 200 µs).
* **Edit storm:** a scripted client issues 50 structural edits/s for 30 s while rendering 60 Hz → zero missed frames, final program matches the final document.
* **Long run:** a simulated clock at `t = 10 days` → phase-based nodes produce outputs matching `t = 0 + same phase` within tolerance (no precision collapse).

### 20.5 Fault-injection tests
* A test node type `debug.chaos` (test builds only), with params to panic, return error, emit NaN, sleep (budget overrun) or allocate. Each mode is checked: only that node's output is substituted per policy, the fault state machine transitions are as specified, and the events reach Control.
* WASM: a fuel-exhaustion module, a memory-grow-beyond-limit module, an unreachable-trap module, and an ABI-mismatch module.
* Shader: an invalid WGSL edit (old program stays), a loop-guard test (an infinite loop shader is terminated by the guard; GPU runner only).
* Media: deleted file mid-play, NDI source vanishing (mock source).

### 20.6 Importer corpus tests
* **ISF:** run the importer over a corpus (e.g. the ISF example and test shader collection published with the spec, VERIFY availability and licence for CI use). Track the pass rate (parse, translate, validate, render one frame without error) as a metric. Gate: ≥ 80% at M3, with failures categorized.
* **Shadertoy:** a curated set of 50 permissively licensed shaders (single and multipass) → render frames 0 and 60 → compare to reference PNGs rendered once and reviewed (tolerance PSNR ≥ 35 dB, since GPU vendors differ).
* **WGSL shader nodes:** a reflection test set covering every param type and directive.

### 20.7 Integration tests
* **Headless engine:** load a sample show → render 120 frames via the virtual receiver (`tools/lux-recv`, the only receiver; ERRATA E15) → compare decoded output to a golden pixel dump (end to end with `03`/`04`/`05`). In M0 this is the two-track golden frame test (§21).
* **API (M1+):** build a graph via commands only (as the MCP agent would) → validate-only compile → diagnostics are as expected → commit → render.
* **Fuzzing:** `cargo-fuzz` targets for the graph JSON loader, the ISF JSON header parser, the WGSL directive parser and the expression parser.

---

## 21. Milestone breakdown

| M | Node-graph deliverables | Exit tests |
|---|---|---|
| **M0 First light** (unified M0 scope, ERRATA-review-1) | `lux-graph` crate and the CPU part of `lux-render`. **Types:** `PortType` subset `Frame`, `Field·Color`, `PixelSignal·Color`, `Scalar`, `Color`, `Selection` (the other types are defined but unused). **Model:** `Graph`/`NodeInstance`/`Edge` + JSON schema `luxgraph/graph@1.0.0`; graphs are hand-written JSON under `content/graphs/*.json`, deserialized directly into the imbl Document by the read-only M0 loader (SchemaTag major check). No `GraphCommand`s, undo, save or migrations. **Registry:** `NodeRegistry` with `register_node!`. **Minimal compiler**, run by the Control thread as one synchronous full (non-incremental) compile at load (no Compiler thread in M0): resolve, validate, infer, rate check, cycle error (E0401; no Feedback nodes), DCE, schedule, linear-scan allocation, keep/fresh state plan. No constant folding (constants run as control steps), no incremental caches, no coalescing. `Rasterize` is the only auto-converter (required at Frame boundaries). **Backend:** CPU only: Pixel IR lowering + **CPU Pixel VM** with the ops needed by the M0 nodes (arith, sin/cos, fract, hsv2rgb, lut, noise3, hash), fusion off (each kernel node materializes); no wgpu, no WGSL. **Params:** `ParamLayout.slot_ids` → `ParamBlock` composed from 01 `RtState.slots` (§3.7; no `ModBlock` writers yet). Live writes come only from the CLI: `lux-engine run --set path=value` → Control → `ControlEvent::SetSlot` (no network API in M0, SC-10). **State:** `StateStore` (indexed array) initial install through `ShowSwap` (01 §7.6); keep/fresh only (no migrate_into, no per-pixel remap, no grace pool). **Faults:** `catch_unwind` around every node call with the Black policy (no fresh-state recovery). **Instances:** two graph programs (one fixed graph per content track from `performance/mixer.json`, owner `GraphOwner::Clip { track, clip, voice: 0 }`), evaluated on Render and the rayon render pool. **Built-ins (about 15):** `gen.solid`, `gen.gradient`, `gen.rainbow`, `gen.chase`, `gen.sparkle`, `gen.noise`, `gen.test_pattern`, `topo.chase_strand`, `fx.brightness`, `comp.blend` (Normal/Add/Multiply/Screen/Max via `lux-render::blend`), `comp.selection_mask` + `sel.by_tag`, `ctl.lfo`, `ctl.time`, `struct.graph_input`/`struct.graph_output`, `struct.constant_*` (plus the built-in `conv.rasterize` converter). `TimeInfo` beat/bpm/beat_phase from 06's M0 `TransportSnapshot`. | Golden tests for all M0 nodes on the canonical stage; §5.5 blend golden values (shared with 05); node panic fault-injection test (Black substitution, rest of the graph unaffected); proptest "compiler never panics"; blocking CI steady-state zero-allocation test covering graph evaluation (with 01/04/05 for mixer, colour and output); demo project load; two-track golden frame end to end through `tools/lux-recv` |
| **M1 Studio** | Compiler-thread compiles with per-graph generation coalescing and Worker fan-out (§6.16); graph edit commands (`GraphCommand`, §4.7) with undo via 01 and the `SetDocValue` value fast path; live writes from the network API; constant folding; remaining port types (`Int`, `Bool`, `Vec*`, `Texture`, …) in use; wgpu backend; WGSL codegen; **fusion** enabled (GPU and CPU); full type inference with Lifted/Spatial polymorphism; all auto-converters except Splat; `Texture` type + `conv.project` (mip LOD) + `conv.field_to_tex`; subgraphs (Inline + Linked) and exposed params; Feedback pairs; incremental compile + caches; state `migrate_into`, Graveyard state grace pool and fresh-state panic recovery (§8.5–§8.6); preview taps; diagnostics with quick-fixes for the UI; node descriptors exported to TS (`07`); WGSL shader nodes (Field/Pixel/Image flavours) with directive reflection and hot reload; NodePresets and graph Presets (edit recall); catalogue: §15 items marked M1 (including the former M0 candidates `gen.plasma`, `fx.hue_shift`, `fx.fade`, `comp.over`, `ctl.math`, `ctl.map_range`, `debug.index_view`, and the remaining auto-converters) | GPU/CPU parity suite; fused==unfused property; install swap tests; WGSL reflection tests; edit-storm test |
| **M2 Live** | Triggers end-to-end; full control catalogue (envelope, sequencer, S&H, counters, beat clock, trigger ops); audio nodes; ModBlock integration with `05` modulation; live recall + morph (writing `SlotState` live layer); clip lifecycle events (`NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop}`) and `GraphOwner::Clip { voice: 1 }` / `Transition { track }` instances; live bypass; reductions with async readback; particles; trails/echo/feedback on Frame; `conv.splat`; `ctl.expression`; text node; WASM nodes (ABI v1, fuel/memory limits, Rust guest SDK); per-node timing and W0901 | Trigger/sequence golden tests (frame-exact event timing); WASM limit tests; morph properties; allocation test incl. WASM |
| **M3 Stage** | ISF importer (multipass, persistent, audio textures); Shadertoy importer; media nodes (image seq, video, camera, NDI/Spout/Syphon in); full xLights-like `topo.*` catalogue; buffer-style override requests to `03`; PixelRemap state migration for stage edits (Render-side gather at swap, §8.5); `lux.media.seq@1` node hosted for 06 (SC-06-10); transitions (incl. ISF transitions) for `05`; 3D LUT; GLSL fallback path decision (§24 Q2) | ISF corpus ≥ 80%; Shadertoy reference set; stage-edit-while-running test (state remap) |
| **M4 Arrangement** | Deterministic offline evaluation mode (fixed dt, no wall-clock nodes or flagged) for FSEQ export/bake (`06`); `seek_policy: Simulate` warm-up; library graph versioning UI support (`UpdateLinkedVersion`, interface hash checks); show-mode structural lock | Offline render reproducibility test (bit-identical CPU across runs); FSEQ bake golden |
| **M5 AI** | `ValidateGraph` (dry-run compile) and `ExplainDiagnostics` endpoints for agents; shader generation loop support (compile diagnostics as structured data); `NodeCatalogExport` with docs/examples; generative video `MediaSource`; stem audio nodes; custom ISF vertex shaders | Agent-built graph integration tests (`08`); catalogue export schema test |
| **M6 Scale** | naga-IR → Pixel VM translator (CPU fallback for WGSL Field shaders and simple ISF at low res); optional Cranelift JIT for the VM if benchmarks justify (§24 Q1); deterministic cross-engine evaluation for clustering (same seed/time → same output; partitioned PixelTable domains); `topo.liquid` | Cross-engine determinism test; translator parity suite |

---

## 22. Interfaces with other subsystems

### 22.1 With `01-engine-runtime-api.md`
| Direction | Item | Type names |
|---|---|---|
| Consume | Command plumbing, undo, dirty tracking (M1+) | `Command`, `ApplyCx` (formerly referred to here as `CommandCtx`, ERRATA E21), `UndoEntry`, `DirtySet` |
| Consume | Worker pool for compile/pipeline/decode jobs (engine-service types in 01 §25) | `WorkerPool`, `JobHandle` |
| Consume | Compiler thread running our compile pipeline; `CompiledShow` assembly by the Compiler only; publication by Control (`ArcSwap` + `ShowSwap` ring + epoch ack); frame loop calling us | `CompiledShow`, `CompileJob`/`CompileOutcome`, `ShowSwap`, `FrameCtx` (we define the graph-relevant fields; `01` constructs it) |
| Consume | Node-state transport and ownership (01 §7.6) | `StateKey`, `StatePlan`, `StateObj`, `ShowSwap.new_states`/`migrations`/`pixel_remap`, `PixelRemapJob`, Graveyard + state grace pool |
| Consume | Live parameter store and value events (ERRATA E5/E6) | `SlotId`, `SlotState`, `RtState.slots`, `ParamTable`, `ControlEvent::SetDocValue`, `ControlEvent::SetSlot`, `SourceTag` |
| Consume | Engine capabilities, GPU device ownership, device-loss handling (01 §25) | `EngineCaps`, `GpuContext`, `DeviceLostEvent` |
| Consume | Preview streaming channel (01 §25) | `PreviewChannel`, `PreviewFrame` |
| Consume | Frame-late policy and heartbeat supervision | 01 §16.1 (Supervisor, SC-1); no 02-specific type |
| Provide | Graph edit commands | `GraphCommand` (§4.7), `GraphPatch` |
| Provide | Compile service (called inside the Compiler job; by Control in M0) | `GraphCompiler::compile(&CompileRequest) -> Result<GraphProgram, Vec<Diagnostic>>`, `CompileRequest { doc: GraphSnapshot, owner: GraphOwner, stage: StageView, caps: EngineCaps, registry: Arc<NodeRegistry> }` |
| Provide | Instance identity (01's `StateKey.instance`; one name only) | `GraphOwner` (§4.2), `GraphInstanceId` |
| Provide | State declarations plugged into 01 §7.6 | `StateDesc` (fingerprint = `StateKey.signature`), `migrate_into`, per-graph `StateKey` lists for the `StatePlan`, concrete `StateObj` variants |
| Provide | Runtime pieces owned by the RT thread | `GraphRuntime`, `StateStore` (indexed array per 01 §7.6), `ModBlock`/`ModSink`, `TransientArena`, `TransientRequirements` |
| Provide | Events to Control | `FaultEvent`, `NodeTimingReport`, `GraphCompileState` |
| Provide | Persistable runtime state (for crash recovery of e.g. counters/sequencer positions) | `StateSnapshot` (opt-in per node: `NodeState::snapshot() -> Option<Vec<u8>>`, taken on Control thread from a copy pushed at 1 Hz) |

### 22.2 With `03-stage-mapping.md`
| Direction | Item | Type names |
|---|---|---|
| Consume | Pixel index space, positions, per-canvas UVs, UV footprint (via `CompiledShow.stage: Arc<CompiledStage>`) | `CompiledStage`, `PixelTable`, `PixelTableView`, `TopologyVersion` (state remap, recompile), `GeometryVersion` (uniform/buffer-only updates) |
| Consume | Topology columns (strand id/index/len, prop index/local index, grid xy/size per buffer style, polar) | `TopoColumns` (03's view over `PixelTable.topo` + `BufferColumns`), `BufferStyle`, `BufferTables`, `BufferStyleRequest` |
| Consume | Selections resolved to pixel sets; selection query language | `Selection`, `SelectionKey`, `PixelSet`, `resolve_selection()` |
| Consume | Canvases: resolution, projection kind, **IR/WGSL emitter for forward and inverse projection** | `Canvas`, `CanvasId`, `CanvasProjection { fn emit_wgsl_forward(), fn emit_wgsl_inverse() -> Option<..>, fn emit_ir(..), fn eval_cpu(..) }` |
| Consume | Geometry views (bounds, normals), neighbour tables (strand/grid/kNN) | `GeometryView`, `NeighborTables` |
| Consume | Pixel remap on stage edits (identity `(emitter, wire node)`, 03 §8.5) | `PixelRemap { old_to_new, new_to_old }` |
| Consume | Surfaces referenced by Frames | `SurfaceId` |
| Provide | Requests for extra topo columns / kNN | `BufferStyleRequest`, `NeighborRequest { k }` |

### 22.3 With `04-output-protocols.md`
| Direction | Item | Type names |
|---|---|---|
| Provide (via `05` mixer) | Frame semantics: linear, premultiplied, ≥0, ≤FRAME_MAX, explicit W channel meaning | `Frame`, `FRAME_MAX`, `WSemantics::AdditiveCalibratedWhite` |
| Consume | Nothing directly. (Graph output never touches encoders.) The strobe limiter is `05`'s and is applied to the master Frame before 04's colour pipeline (SC-05-9); 04 keeps only per-output brightness and power limiting | — |

### 22.4 W-channel contract (confirmed by `04`, SC-04-6)
The graph's W is an *explicit white request*. `04` computes `final = extract(RGB) ⊕ W` (explicit-W merge and W extraction in its colour pass): for RGBW fixtures it adds W to the extracted white; for RGB-only fixtures it adds `W × calibrated_white_rgb`. Generators write W = 0 unless asked. Alpha is ignored at output. 04 confirmed this contract (SC-04-6, accepted), which closes §24 Q9.

### 22.5 With `05-mixer-performance.md`
| Direction | Item | Type names |
|---|---|---|
| Consume | Graph owners: clips (with `voice`), transitions, inserts (with stable `InsertId`), modulators; 02 owns the `GraphOwner` enum (ERRATA E9) | `TrackId`, `ClipId`, `InsertId`, `BusId`, `ModulatorId`; `max_instances_per_track = 2` (voices 0/1) + 1 transition instance per track |
| Consume | Clip content-time values and launch scheduling (session player) | `TimeInfo.clip_t/clip_beat/clip_progress/discontinuity` |
| Consume | Audio analysis results | `AudioFeatures` (bands, rms, peak, onset, beat_phase, bpm, stems) |
| Consume | Modulation offsets (live values themselves live in 01 `SlotState`, ERRATA E6) | `ModBlock` writes via `ModSink { fn add(slot, value) }` (02 owns both) |
| Consume | Clip lifecycle events, track scope (Selection), default canvas per track | `NodeEvent::{ClipLaunch, ClipRetrigger, ClipStop}` (ERRATA E10; `ClipEvent` stays 05's control payload), `TrackScope` |
| Consume | Trigger routing into graph Trigger params (MIDI notes, cue go) | `ExternalTriggers` |
| Provide | Program outputs per instance (exported Frame slot), clip signals | `InstanceResult`, `ClipSignal` |
| Provide | Blend kernels and mode enum | `BlendMode`, `blend::wgsl_fn(mode)`, `blend::cpu_blend(mode, a, b, opacity)` |
| Provide | Transition nodes for clip/scene transitions | `TransitionNode` capability (`comp.transition`, ISF transitions) |
| Provide | Param metadata & slot binding for modulation/mapping | `ParamLayout` (with `slot_ids: [SlotId]`), `ParamSlotInfo`, `ParamDescriptor`, `ModSink`/`ModBlock` |
| Provide | Control-node implementations reusable in `05`'s modulation graph (LFO, envelope, S&H, sequencer) | `ControlNode`, `ControlNodeFactory`, `GraphKind::Control` programs |
| Provide | Readiness for launch quantization | `GraphCompileState::{Ready, Pending, Failed}` per instance |

### 22.6 With `06-arrangement-persistence.md`
| Direction | Item | Type names |
|---|---|---|
| Provide | Graph JSON schema + JSON Schema export, migrations | `Graph` (`luxgraph/graph@1.x`), `migrate::graph::*`, `schemars` schema |
| Provide | Offline deterministic evaluation for bakes | `OfflineEvaluator { fn render(t, dt) -> FrameCpu }` |
| Consume | Asset storage (content-addressed, sha256) for shaders/WASM/ISF/media/library graphs; user node type names are sha256 `AssetRef`s (ERRATA E17) | `AssetRef`, `AssetStore` |
| Consume | Transport (single owner, ERRATA E1) | `TransportSnapshot` (`lux-show::transport`, 06 §7.2) → our `TimeInfo` (beat, bpm, beat_phase, bar_phase, playing, discontinuity) |
| Consume | Arrangement automation → param slots: 06 writes `SlotState.arr_value`/`arr_active`/`env_*` (SC-06-2), never 02 structures | `ParamPath`, `SlotId` |
| Consume | Timeline clip playback: arrangement player content time and lifecycle events; all placements of a clip on a track share `GraphOwner::Clip { voice: 0 }`, overlaps use `voice: 1` (06 §6.3) | `TimeInfo` content-time fields, `NodeEvent::{ClipLaunch, ClipRetrigger}` |
| Provide | `lux.media.seq@1` node hosting (SC-06-7, M3 per SC-06-10) | node SDK; implementation `SeqPlayerNode` in `lux-seq` |

### 22.7 With `07-studio-ux.md`
| Direction | Item | Type names |
|---|---|---|
| Provide | Node catalogue + descriptors (TS-generated) | `NodeDescriptor`, `PortDescriptor`, `ParamDescriptor`, `PortType` |
| Provide | Type-check and quick-fix data | `Diagnostic`, `QuickFix`, `ResolvedTypes` (per port, for wire colours) |
| Provide | Auto-converter display info | `AutoConverter` per edge |
| Provide | Preview taps, timings, fault states | `PreviewTap`, `NodeTimingReport`, `FaultState` |
| Provide | Optional: `lux-graph` compiled to wasm32 for local pre-validation | `lux_graph::validate_offline()` |
| Consume | UI-only data blob in `Graph.ui` (opaque to engine) | `serde_json::Value` |

### 22.8 With `08-ai.md`
| Direction | Item | Type names |
|---|---|---|
| Provide | Dry-run compile (validate without commit) | `ValidateGraph { doc } -> Vec<Diagnostic>` |
| Provide | Catalogue export with docs, examples, param ranges | `NodeCatalogExport` |
| Provide | Shader node compile feedback for generated WGSL | `ShaderDiagnostics { spans, messages }` |
| Provide | Graph schema (JSON Schema) for structured generation | `schemars` output of `Graph` |
| Consume | Generated graphs/shaders via commands; generative video as `MediaSource` | `GraphCommand`, `MediaSource` |

---

## 23. Spine changes (all accepted, folded into spine)

Every change this spec proposed was accepted in ERRATA-review-1 ("Spine change verdicts"). The items are kept here, with their original numbering (other sections cite §23.n), as a record of what the spine now says. None is pending.

1. **Insert addressing uses stable IDs, not indices.** Folded into spine (accepted together with 05 SC-05-1). Spine §7's `/buses/{busId}/inserts/{i}/params/{param}` becomes `/buses/{busId}/inserts/{insertId}/params/{exposedKey}` with ULID `insertId`, plus `/tracks/{trackId}/inserts/{insertId}/…` and `/master/inserts/{insertId}/…`. Reason: an index changes when inserts are reordered, which silently breaks MIDI/OSC mappings and automation. OSC may still offer an index alias resolved at mapping time.
2. **Nested graph paths.** Folded into spine (additive). `/…/graph/nodes/{subgraphNodeId}/params/{exposedKey}`, `/…/graph/nodes/{subgraphNodeId}/graph/nodes/{innerId}/params/{p}` (inline subgraphs only), `/…/graph/edges/{edgeId}/conv/{p}`, `/…/graph/nodes/{id}/bypass` and `/…/graph/presets/morph`.
3. **Frame precision "f16 or better".** Folded into spine. The GPU stores packed f16. The CPU backend uses f32 SoA planes, which avoids conversion cost on SBCs and simplifies SIMD. The mixer boundary format is backend-defined, and the output pipeline accepts both. Semantics are unchanged.
4. **Additional control types and element generics.** Folded into spine (additive to spine §6). `Int` and `Bool` are control-rate refinements of `Scalar`. `Field` and `PixelSignal` are parameterized by element type (`Color` default, `Scalar`, `Vec2`, `Vec3`).
5. **GPU→CPU dependencies cost one frame.** Folded into spine §5.4/§6 (consistent with 05 SC-05-4). Principle 2 forbids blocking, so any Render→Control reduction or GPU→CPU node edge is delivered one frame late on the GPU backend.
6. **Zero-allocation scope on the GPU backend.** Folded into spine §15: "zero allocations in steady state for the CPU backend; bounded, non-growing allocations attributable only to the graphics driver/wgpu for the GPU backend, measured on GPU CI runners". Our own code performs no allocation per frame on either backend; wgpu internals (command encoder/buffer creation, `write_buffer` staging) may allocate. VERIFY the extent on GPU CI.
7. **Blend kernels live in `lux-render::blend`.** Folded into spine (placement clarification; matches the crate direction render ← mixer). The `BlendMode` enum and kernels are defined in `lux-render::blend` and used by both the `comp.blend` node and `lux-mixer`.
8. **Frame alpha is premultiplied everywhere**, mixer included. Folded into spine (confirmed by 04 SC-04-6 and 05 SC-05-3).

---

## 24. Open questions

| # | Question | Options | Recommendation |
|---|---|---|---|
| Q1 | CPU Pixel IR execution: interpreter VM or JIT? | (a) block-SIMD VM; (b) Cranelift JIT; (c) precompiled Rust closures per node (no fusion) | **(a)** for M0–M5: portable, auditable, with dispatch amortized over 256-px blocks. Benchmark on a Pi 5 in M2. Consider (b) at M6 only if the VM is > 2× slower than hand-written Rust on the reference kernels |
| Q2 | GLSL → WGSL for ISF/Shadertoy: naga glsl-in only, or also glslang/shaderc? | (a) naga only; (b) naga + optional shaderc (C++ dep) fallback; (c) write our own GLSL ES front end | **(b)**: naga first (pure Rust, works everywhere). Ship an optional `glslang` feature on desktop builds, used when naga fails. Track the corpus pass rate for both |
| Q3 | WASM nodes in-frame or async? | (a) in-frame with fuel; (b) always async with 1-frame latency; (c) per-node choice | **(c)**, default in-frame (lowest latency; fuel bounds the cost) with an `async_mode` opt-in for heavy simulations |
| Q4 | CPU fallback for WGSL/ISF shader nodes | (a) none (Black on CPU engines); (b) naga IR → Pixel VM translator; (c) require authors to provide a WASM twin | **(b)** at M6 for Field/Pixel flavours (straight-line plus bounded loops), and for Image flavours at reduced resolution. Until then (a), with clear project-load warnings |
| Q5 | Device-loss recovery: recompile all programs for the CPU backend proactively? | (a) compile both backends always; (b) compile CPU lazily on device loss; (c) no CPU fallback on GPU engines | **(b)**, plus keeping CPU bytecode for *kernels* (cheap to generate) always. Explicit GPU nodes (ISF etc.) go Black during recovery |
| Q6 | Compile all clips' graphs at load, or lazily? | (a) all at load; (b) on first launch; (c) all, with persistent state allocated lazily on arm | **(c)**: programs are small, so compile everything at load. Allocate persistent state (particles, feedback) when a clip is armed or visible in the active scene range, within a memory budget. `05` signals "arm" ahead of quantized launches |
| Q7 | Expression node language | (a) own minimal language → IR; (b) embed Rhai/Lua; (c) WGSL snippet | **(a)**: a tiny math-expression grammar (operators, functions, variables a–h, t, beat) compiled to IR, so it fuses and runs on both backends. Anything larger → WGSL or WASM node |
| Q8 | Dynamic selections (per-frame pixel sets from thresholds) | (a) Selection stays compile-rate, dynamic masks are `Field·Scalar`; (b) a runtime Selection type | **(a)**. It keeps kernel domains static. Masks cover the use cases |
| Q9 | W-channel meaning in graphs | (a) explicit additive white (§22.4); (b) graphs are RGB-only, W only from extraction; (c) full spectral | **Resolved: (a).** 04 confirmed the contract (SC-04-6, accepted in ERRATA-review-1); see §22.4 |
| Q10 | Video codec strategy | (a) FFmpeg only; (b) platform decoders; (c) also HAP/DXV GPU codecs | **(a)+(c)**: FFmpeg (optional dynamic) for breadth, plus HAP (Snappy + BC textures) for VJ-grade performance on desktop GPUs. Platform decoders later if licensing demands it |
| Q11 | Native (dylib) Rust plugins | allow / disallow | **Disallow**: ABI instability and no sandbox. Third-party code is WGSL or WASM. Built-in nodes ship in-tree |
| Q12 | Should Frame→Texture splat be auto-inserted (it is lossy)? | auto + warning / explicit only | **Auto + W0203 warning**, matching ComfyUI-style ergonomics. The wire glyph shows a "lossy" marker |
| Q13 | Per-node GPU timing granularity inside fused kernels | per kernel only / instrumented builds | **Per kernel** in release builds, attributed proportionally by IR op cost. A "profile mode" recompiles with fusion off for exact per-node GPU timings |
| Q14 | Strobe safety defaults | on / off by default | **On** (≤ 3 Hz) at node level, with an explicit, logged show-level override. The engine-level strobe limiter on the master Frame is owned by `05` (SC-05-9); `07` exposes the override |

---

Reconciled with ERRATA-review-1 (E-items: E1, E2, E5, E6, E8, E9, E10, E14, E15, E17, E19, E21; plus the spine-change verdicts SC-2, SC-4, SC-10, the eight 02 changes, SC-03-2, SC-04-6, SC-05-1, SC-05-6, SC-05-9, SC-06-6, SC-06-7, SC-06-10, and the unified M0 scope).
