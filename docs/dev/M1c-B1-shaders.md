# M1c-B1 — WGSL shader nodes (row 02-21) and the GPU texture path

Status: design (no production code). Branch `claude/m1c-shaders`.
Toolchain: wgpu 31, naga 31.0.1. Spec references are to `docs/spec/02-node-graph.md` unless noted.

This doc covers how to take row 02-21 from PARTIAL to PASS: the Field, Pixel and Image shader flavours, directive reflection, hot reload and loop guards. It also covers the GPU texture path that Image nodes and texel kernels need. It ends with an ownership split for two parallel agents, **shader** and **texture**. The split gives exact seams and a Phase 0 that lands the shared types first.

Binding constraints carried from the brief:
- Robust over expedient.
- No limiters or caps on user content. Loop guards exist to prevent hangs, not to limit users, and every limit can be raised by the user.
- Tolerances are derived from the WGSL accuracy table, never fitted.
- Zero allocation on Render, and no `sleep` in RT crates.
- Shared `CARGO_TARGET_DIR=/home/user/luxgraph/target`.

---

## 0. Where we are today (baseline)

| Area | Today | Gap |
|---|---|---|
| Grammar | `shader_node.rs`: `//! @kind/@param/@input/@output/@loop_guard`, parsed by regex-like line scanning | Not the spec §10.3 `lux.*` grammar |
| Reflection | Text-level; `@param` lines become `ParamDescriptor`s; the source is validated by naga parse+validate | No struct reflection, no type matching, no span map |
| Loop guard | Text injection of `var<private> lx_guard` (`inject_loop_guard`), default 1024 | Spec asks for IR-level guards, default 4096 and an override up to 65536 |
| Build | `ShaderNodeType.build` returns black plus W0702 ("shader not executable") | Nothing executes |
| Type ref | `user.shader:<sha256(source)>`, interned in `shader_node::intern` | OK; keep it |
| Commands | `SetShaderSource { graph, node, source }`; the inverse restores the source only | Param values are not restored, and there is no AddShaderNode |
| Hot reload | `ShaderWatch` polls every 250 ms and issues SetShaderSource with `Origin::system` | OK; keep it |
| GPU textures | Executor supports TextureIn/TextureOut bindings and one sampler; the arena makes mips and conditional STORAGE | Texel kernels are CPU only; there is no GPU mip generation; `gpu_show::instance_kernels` passes `textures = &[]` |
| Mixing | `gpu_ineligible` sends a whole instance to the CPU (I01-GPU-FALLBACK); inserts that need the CPU force the whole show to the CPU (W01-GPU-BUILD) | No per-step partition |
| Diagnostics | `lux_core::Diagnostic` has no span | No `DiagLocation::ShaderSpan` |
| Example | `examples/neon-garden/shaders/pulse.wgsl` uses the old grammar; graph GR0008 "Shader sketch" is on no track | Must migrate and go on a track |

---

## 1. Directive grammar, legacy decision, LuxCtx and prelude

### 1.1 Grammar (normative for M1)

Directives are line comments that start with `//!` followed by `lux.`. They may appear anywhere in the file, but by convention they go at the top. Grammar in EBNF (whitespace-insensitive between tokens):

```
directive   = "//!" ws "lux." kind ws body EOL ;
kind        = "node" | "param" | "input" | "output" ;

node-body   = { attr } ;                      (* name="..." category="..." doc="..." loop_limit=N loop_budget=N *)
param-body  = IDENT ws? ":" ws? ptype [ "=" default ] { pattr } ;
ptype       = "f32" | "i32" | "u32" | "bool" | "color" | "vec2" | "vec3" | "vec4"
            | "enum" "(" IDENT { "," IDENT } ")" ;
default     = number | "true" | "false" | IDENT | "(" number { "," number } ")" | hexcolor ;
pattr       = "range" "(" number "," number ")"
            | "curve" "(" ("linear"|"log"|"exp") ")"
            | "label" "(" string ")"
            | "unit"  "(" ("m"|"s"|"deg"|"hz"|"beats"|"%") ")"
            | "doc"   "(" string ")" ;
input-body  = IDENT ws? ":" ws? ( "texture" [ "canvas" "(" ("default"|IDENT) ")" ] | "frame" ) ;
output-body = IDENT ws? ":" ws? "texture" [ "size" "(" uint "," uint ")" ] ;
attr        = IDENT "=" ( string | number ) ;
```

Semantics:
- `lux.node`
  - `name` defaults to the file stem or "Shader".
  - `category` defaults to `"user"`.
  - `loop_limit` is the per-loop iteration limit: default 4096, valid range 1..=65536. A value outside that range is E0701, at the attribute's span.
  - `loop_budget` is the per-invocation total iteration budget (§7): default 2^20, valid range 1..=2^24.
- `lux.param NAME : TYPE`
  - NAME must name a member of the user's `struct Params` (§2 step 3).
  - The WGSL member type must match TYPE under the spec §10.3 table:
    - f32 ↔ f32
    - i32 ↔ i32
    - u32 ↔ enum or bool
    - vec4 ↔ color
    - vecN ↔ vecN
  - u32 with no directive maps to an `Int` param with range 0..=u32::MAX.
  - `range(a,b)` keeps the existing `ParamKind` clamp semantics; the slider and modulation use the same clamp. `range` is not a user cap: an absent range means unbounded.
  - `curve` affects the UI mapping only and is exported in the descriptor (`ParamUi.curve`).
- `lux.input NAME : texture` declares a texture input port named NAME. It must match a `texture_2d<f32>` global of the same name.
  - `canvas(default|id)` chooses which canvas the UV space of a *Field/Pixel* `lux_sample` refers to. Default is `default`, the stage's default planar canvas, which is what `conv.project` uses.
- `lux.input NAME : frame` is valid in Pixel only. It declares a frame input `inK`, which must be read via `lux_load(NAME, j)`.
- `lux.output out : texture size(W,H)` applies to Image only and seeds the structural `width`/`height` params. Default size is 512×512, valid range 1..=`max_texture_dimension_2d`. The adapter maximum is checked at GPU build (E0707 if exceeded), not in the grammar, so users are never limited below what the hardware supports.
- Unknown directive kind or unknown attribute: **W0703**, ignored, at the token span.
- A struct member with no directive gets defaults: the label is the member name, the kind comes from the WGSL type, and the default is 0, false, black or the zero vector.
- A directive that names no member: **E0701**.

### 1.2 Legacy `//! @param` / `@kind` decision

**Decision: hard error E0701 with a migration hint. No compatibility shim.**

Reasons:
- There are no released users. The only legacy file is `examples/neon-garden/shaders/pulse.wgsl`.
- The old entry-point signatures (`pixel(px: PixelCtx, ctx: Ctx)`) cannot be mapped onto `LuxCtx` without silently changing semantics.
- A shim would be a second grammar that has to be maintained.

The E0701 message reads:

`legacy directive '@param' — use '//! lux.param NAME : TYPE = DEFAULT range(a,b)' (see docs/spec/02-node-graph.md §10.3)`

The span points at the line.

Migration that ships in this work:
1. Rewrite `pulse.wgsl` to the new grammar: a Pixel flavour, `fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32>`, with the same visual.
2. Update `examples/neon-garden/content/graphs/01JNG000000000000000GR0008.json`: the embedded source and the type ref, which is recomputed with `sha256` by a test helper rather than by hand.
3. Rewrite every unit test that uses `@param` to the new grammar, and add one test that asserts the E0701 hint.

### 1.3 LuxCtx (spec §10.2), injected by the prelude

```wgsl
struct LuxCtx {
  pos: vec3<f32>, pos_norm: vec3<f32>, normal: vec3<f32>,
  uv: vec2<f32>, strand_u: f32, strand_index: u32, strand_len: u32,
  grid: vec2<f32>, grid_size: vec2<f32>, prop_index: u32,
  prop_rand: f32, pixel_rand: f32, time: f32, beat: f32, dt: f32,
}
```

How each field is filled. Every source is an existing IR attr or op, so the CPU reference and the GPU agree by construction:

| field | source |
|---|---|
| pos | `Attr::PosX/Y/Z` |
| pos_norm | `Attr::PosNormX/Y/Z` |
| normal | `vec3(0)`. Stage layout v2 has no normal column. Reading it emits **I0705** "ctx.normal is zero in M1 (no stage normals)". |
| uv | `(PosNormX, PosNormY)`. This is the same mapping `conv.project` uses for the default planar canvas, so it is consistent with textures. |
| strand_u / strand_index / strand_len | existing strand attrs (`norm_span` from the table) |
| grid | `(local % native_w, local / native_w)` computed with u32 ops from `EmitterRange`, then converted to f32 |
| grid_size | `(native_w, native_h)` |
| prop_index | the prop attr |
| prop_rand | `lux_hash11(prop_index ^ 0x9E3779B9)`, the existing hash |
| pixel_rand | the `pos.w` random column (already per pixel) |
| time | `fract(t_seconds/3600)*3600`, computed in **f64** in `ShaderKernelNode::prepare` and passed as a derived uniform |
| beat | `beat mod 1024`, computed in f64, derived uniform |
| dt | derived uniform |

**CtxMask.** Reflection walks the entry function. If the ctx argument appears only under `AccessIndex` chains, the mask is the set of indices it touches; if the argument is used whole, every bit is set. Lowering fills only the masked fields; the rest are zero constants, which naga constant-folds away. Reading `grid*`, `strand_*` or `prop_*` marks the shader `pixel_bound`: it needs the pixel table, which is the same rule as for the existing attrs. A shader that reads such fields under a texel domain is therefore rejected with E0202, like any other pixel-bound op.

### 1.4 Prelude helpers (`shader/prelude.wgsl`, plus Rust twins in `shader/prelude_ref.rs`)

All helpers are pure. Each has a bit-faithful Rust twin, or a twin within a derived bound, used for parity tests.

- Hash
  - `lux_hash_u32(x: u32) -> u32` is PCG (`x*747796405u + 2891336453u`, then the standard xorshift-multiply). It is exact on both backends.
  - `lux_hash11(x: u32) -> f32`, `lux_hash21(v: vec2<u32>)`, `lux_hash31(v: vec3<u32>)` and `lux_hash33(v: vec3<u32>) -> vec3<f32>` map hashes to [0,1) as `f32(h >> 8) * 2^-24`, which is exact.
  - Float overloads take `bitcast<u32>` of the argument. This is deterministic and needs no float rounding.
- Noise
  - `lux_noise3(p: vec3<f32>) -> f32` is `lx_noise3` from the existing prelude, so it shares an implementation with `Op::Noise3`.
  - `lux_fbm3(p, octaves: i32, lacunarity: f32, gain: f32) -> f32` is normalised to [0,1] by dividing by the geometric sum, which is computed in the loop. There is no octave cap. The loop is subject to the guard (§7), and since octaves is user-chosen the guard limit can be raised.
  - `lux_worley3(p) -> vec2<f32>` returns (F1, F2) over a 3×3×3 cell search.
- Colour
  - `lux_hsv2rgb(hsv)` takes h in turns.
  - `lux_rgb2hsv(rgb)`.
  - `lux_oklab_to_lin(lab)` and `lux_lin_to_oklab(rgb)` use Björn Ottosson's matrices; the cube root is `sign(x)*pow(abs(x), 1/3)`.
- Geometry: `lux_rotate2(p, rad)` rotates counter-clockwise.
- Palette
  - `lux_palette(t)` is the IQ cosine palette with a=b=0.5, c=1 and d=(0, 0.33, 0.67).
  - `lux_palette_cos(t, a, b, c, d)` takes explicit coefficients.
- Audio: `lux_audio_band(i: u32) -> f32` returns 0 in M1 (there is no audio graph yet). It is documented as such and emits no diagnostic.
- Sampling (Field/Pixel/Image)
  - `lux_sample(tex, uv)` and `lux_sample_level(tex, uv, lod)` call the manual bilinear and trilinear `lx_tex_sample*` functions, which are built on `textureLoad`. They mirror `lux_render::texture::sample_planes` and `sample_level` exactly (§4.3). They are deterministic and identical on every adapter.
  - In the Image flavour the user may still call `textureSample` directly; see §4.6 for the precision consequences.
- Frame: `var<private> lux_frame: LuxFrame { time, beat, dt, size: vec2<f32> }` is assigned by the generated wrapper before the user function runs. Image uses it, because there is no ctx argument. It is also available to helpers.

---

## 2. Reflection (spec §10.3 steps 1–7)

Module layout:
- `crates/lux-graph/src/shader/`
  - `mod.rs`: `ShaderNodeType`, cache and intern, re-exported from `shader_node.rs` for path stability.
  - `directives.rs`: tokenizer and parser that produce `Directives` plus diagnostics with spans.
  - `reflect.rs`: steps 1–7 that produce a `ShaderReflection`.
  - `rewrite.rs`: naga IR rewrite (rename, params, textures, `lux_load`).
  - `loop_guard.rs`: the §7 IR mutation.
  - `source_map.rs`: span to user line/col.
  - `prelude.wgsl` and `prelude_ref.rs`.
  - `lower.rs`: lowering to IR `ShaderCall` / `ShaderKernelNode`.
  - `emit.rs`: per-instance WGSL emission (`naga::back::wgsl::write_string`).
- `crates/lux-graph/src/wgsl/user.rs`: kernel-side hooks called from `wgsl/mod.rs` (§3.4).

Workspace change: in the `naga` dependency, add feature `wgsl-out` to the existing `wgsl-in`.

### Steps

1. **Directive pass** (text). Tokenize `//!` lines into `Directives { node, params, inputs, outputs }`, each with a `SourceSpan`. Legacy `@` directives give E0701 with the hint; unknown kinds give W0703.

2. **Parse + validate**. The source fed to naga is `PRELUDE ++ "\n" ++ user`, and `prelude_lines` is recorded. `naga::front::wgsl::parse_str` runs first, then `Validator::new(ValidationFlags::all(), Capabilities::default())`. Parse and validation errors carry naga spans, which are mapped by `source_map` (step 7). A span inside the prelude is reported at user line 1 with the message "inside prelude helper `<fn>`"; that can only happen through argument misuse at a call site.

3. **Find the flavour entry and the params struct.**
   - Flavour is detected by which function exists: `field`, `pixel`, `image`, or any `@compute` entry point.
   - More than one flavour function: E0701 "ambiguous flavour".
   - None: E0701.
   - Compute is reflected fully, but build gives **E0706** "compute flavour not executable in M1". The type still appears in the palette with its descriptor.
   - Signatures are checked exactly:
     - Field: `(LuxCtx) -> vec4<f32> | f32`.
     - Pixel: `(LuxCtx, u32) -> vec4<f32>`.
     - Image: `(vec2<f32>, vec2<f32>) -> vec4<f32>`.
   - A mismatch is E0701 at the function span.
   - Params:
     - The global `var<uniform> params: Params` is optional.
     - Its type must be a struct whose members are scalars or vectors.
     - Members are ordered as declared.

4. **Type matching.** For each struct member, use the matching `lux.param` or the defaults. Apply the §1.1 table. A mismatch is E0701, reported at the directive span, with the member's span attached as `related`.

5. **Texture and frame inputs.**
   - Every `texture_2d<f32>` global becomes a texture input port; its directive is optional.
   - Every `sampler` global is recorded.
   - Other resource globals (storage buffers, storage textures, multiple uniforms) are E0701 "unsupported resource".
   - Frame inputs (Pixel only) come from `lux.input X : frame`. Each must be paired with at least one `lux_load(X, …)` call; an unused frame input is W0703.

6. **Ports and descriptor.**
   - Inputs:
     - Field: textures only.
     - Pixel: frames `in0..`, then textures.
     - Image: textures only.
   - Outputs:
     - Field `vec4` → `out: Field·Color` (RGBW, α=1).
     - Field `f32` → `out: Field·Scalar`, written as `[v,0,0,0,1]` like the built-in scalar fields.
     - Pixel → `out: Frame`.
     - Image → `out: Texture`.
   - Params become `ParamDescriptor`s, with Image adding the structural `width`/`height`.
   - `NodeDescriptor.backends = [Gpu]`.

7. **Source map.** `SourceMap { prelude_bytes, prelude_lines, line_starts: Vec<u32> }` maps a naga `Span` to `SourceSpan { line, col, len }` in user coordinates (1-based line, 1-based UTF-16 column for the editor). It is used by every diagnostic above.

### 2.1 Diagnostics location

Add to `lux_core::diag`:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceSpan { pub line: u32, pub col: u32, pub len: u32 }
// Diagnostic gains:
pub span: Option<SourceSpan>,   // #[serde(default, skip_serializing_if = "Option::is_none")]
```

The same field is mirrored in `lux_api::wire::Diagnostic`. This is the spec's `DiagLocation::ShaderSpan`: the target is still `node`, and the span refines it. Every existing constructor gets `span: None` through `Diagnostic::new`, so literal sites are updated only where struct literals are used.

### 2.2 Rewrite (naga IR, `rewrite.rs`)

The rewrite runs on the validated module and produces a `ShaderTemplate`. The template is shared and `Arc`'d per semantic hash. Instances specialise it at emission time.

1. **Rename.**
   - Every module-scope name gets the prefix `u<h8>_n<slot>_`, where h8 is the first 8 hex digits of the semantic hash and slot is the instance's emission slot. Names covered: functions, globals, constants, overrides and struct types other than LuxCtx and LuxFrame.
   - Prelude functions keep their `lux_`/`lx_` names. They are emitted once per kernel and deduplicated by name; identical prelude text is guaranteed because the prelude is a fixed constant.
   - naga's `Namer` collapses `__` and strips trailing `_`, so prefixes must avoid both, and the scheme above does.
   - **Deviation from spec:** the spec says `user_<hash>_field`. Per-instance prefixes are required because two instances of the same shader can be fused into one kernel with different param offsets and texture bindings (§3). This is recorded in M1d-interfaces.
2. **Params.**
   - The user global `params` is removed.
   - A function-local `lux_p: Params` is added to the entry function.
   - A prologue fills each member from the kernel's existing `params: array<f32>` storage buffer at offsets baked per instance (V12), with these conversions:
     - f32: `p[o]`
     - i32: `i32(floor(p[o] + 0.5))`
     - u32/enum: `u32(max(floor(p[o] + 0.5), 0.0))`
     - bool: `p[o] > 0.5`
     - vecN/color: N consecutive slots
   - Every `Expression::GlobalVariable(params)` in the entry function becomes `Expression::LocalVariable(lux_p)`. Both are pointers in naga IR, so existing `Load`/`AccessIndex` chains stay valid.
   - Non-entry functions that read `params` get a `ptr<function, Params>` parameter appended. Their call sites pass `&lux_p`. This is done transitively over the call graph.
   - Image modules run in a fragment stage. There the same buffer is bound as `var<uniform> lux_pv: array<vec4<f32>, N>`, the buffer has `STORAGE | UNIFORM` usage, and the prologue indexes `lux_pv[o/4][o%4]`.
3. **Textures and samplers.**
   - Each texture global becomes a `TextureIn` kernel port. Its binding is assigned at kernel emission (group 2, binding b), and the sampler goes at b+1, which is the executor's existing TextureIn convention.
   - After compaction, every texture that needs a sampler slot gets a synthesized `sampler` global.
   - If the user declared exactly one sampler, it is mapped to the first texture's sampler slot and the others are synthesized. Two or more user samplers is E0701, because the executor binds one linear-clamp sampler per texture.
4. **`lux_load(inK, j)`** (Pixel only).
   - If `j` is literally the entry's `i` argument (the same `FunctionArgument` expression, possibly through a `Load` of an unmodified `let`), it is an own-pixel load. The call is replaced with an `AccessIndex` on a new entry argument `inK_val: vec4<f32>`. The shader stays **fusible**.
   - Any other `j` is a neighbour load. The template is marked **opaque**: it is emitted as its own kernel by `wgsl::user::emit_user_pixel_kernel`, which owns frame bindings `in{p}` and implements `lux_load` as a bounds-checked storage read. Out of range reads 0.
   - At fusion level, every frame input of an opaque shader is flagged as a neighbour read (rule M5), so its producer is materialized. Its output is materialized as well (V10).
5. **Compaction.** `naga::compact::compact(&mut m, KeepUnused::No)` only keeps what entry points reach. A synthetic `@compute @workgroup_size(1) fn lux_probe()` is added first. It calls the flavour function with zero arguments, so everything reachable is kept and unused prelude helpers are dropped. The probe is removed after compaction.
6. **Loop guards** (§7) are applied, then the module is re-validated. A validation failure here is an internal error: it is reported as E0701 "internal rewrite error" and also as a test failure.
7. **Probe emission.** At prepare time, emit one standalone instance with slot 0, wrap it in a kernel skeleton, and validate that through naga. This catches emitter edge cases before any GPU involvement and is what makes "invalid shader rejected at the command layer" hold.

**Caching.**
- `semantic_hash = sha256(source with //! lines blanked to empty lines)`. Line count is preserved, so spans stay valid.
- The template cache is keyed by `semantic_hash`. The descriptor cache is keyed by the full-source hash, which is the type ref.
- A directive-only edit (a range or label change) therefore produces identical emitted WGSL, and the GPU pipeline cache hits (V8).

---

## 3. Field, Pixel and Image lowering

### 3.1 New IR ops (`ir.rs`)

| Op | Arity | Meaning |
|---|---|---|
| `Op::CallArg` | 3 (prev, v1, v2) | Chain node carrying up to two scalar argument values; `prev` links the chain (or `NONE`). |
| `Op::ShaderCall` | 1 (last CallArg) | Calls site `imm` in `VmProgram.shader_calls`. Forced varying. Its result is a handle. |
| `Op::ShaderOut` | 1 (ShaderCall) | Component `imm` (0..4) of the call result. |

`VmProgram` gains `shader_calls: Box<[Arc<ShaderCallSite>]>`:

```rust
pub struct ShaderCallSite {
    pub template: Arc<ShaderTemplate>,   // rewritten module + flavour + opaque flag
    pub slot: u16,                       // emission prefix slot (unique per kernel)
    pub ctx_mask: CtxMask,
    pub param_base: u32,                 // offset into kernel params storage
    pub textures: SmallVec<[u16; 2]>,    // kernel input port per texture global
}
```

`IrUsage` gains `gpu_only: bool`, which is set by any `ShaderCall`. Hash-consing treats `ShaderCall` as non-mergeable across different `imm` values. Two identical calls from the same instance are merged, which is correct because they are pure.

**Arg order.** The CallArg chain carries, in order:
1. The masked ctx fields, in LuxCtx declaration order and flattened to scalars.
2. For Pixel, the own-pixel `inK_val` components.

`i` is not an argument; the emitter passes the kernel's pixel index.

### 3.2 Build (`ShaderNodeType.build`)

- **Field / Pixel (non-opaque)** → `BuiltNode::Kernel(ShaderKernelNode)`.
  - Its `lower()` emits the ctx attrs, a CallArg chain, a `ShaderCall` and four `ShaderOut`s into the output port.
  - It goes through **normal fusion and texel kernels**: a Field shader can feed `field_to_tex` and is evaluated per texel under `EmitDomain::Texels`, unless it is `pixel_bound`, which is E0202.
  - `prepare()` computes the f64 `time`/`beat`/`dt` and writes them as derived uniforms in the node's param block, after the user params. M1 rule "derived values come from prepare" applies.
- **Pixel (opaque)** → `BuiltNode::Kernel(ShaderKernelNode { opaque: true })`. Lowering emits a single `ShaderCall`, with M5 neighbour flags on all frame inputs and `MaterializeReason::OpaqueShader` on the output. The kernel template comes from `emit_user_pixel_kernel` rather than the generic emitter.
- **Image** → new `BuiltNode::Shader(ShaderBuilt::Image(ImageShaderNode))`.
  - Compiles to `Step::ShaderImage { node, inputs: SmallVec<[TexId; 2]>, texture: TexId, params: ParamRange }`.
  - `RenderPlan::build` maps it to `PlanStep::GpuPass(ImagePass)` followed by `PlanStep::GenerateMips { tex }` when the output texture has mips.
- **Compute** → E0706 (black).

`CompileCx` gains `backend: BackendKind` (`Cpu | Gpu`). All 18 literal sites are updated in Phase 0.
- On `Cpu`, every shader build returns black and **E0501** "shader node requires the GPU backend" at the node.
- The show level adds **W0503** per instance, as spec F25 requires ("GPU-only node in CPU show").
- `NodeType` gains `fn backends(&self) -> BackendSet` (default `ALL`) and `fn check(&self, cx: &CheckCx) -> Vec<Diagnostic>`, so `graph.diagnostics` can report these without compiling (§8).

`GraphProgram.gpu_only: Box<[u16]>` lists kernel indices containing ShaderCall. The CPU `GraphRuntime` writes zero to their outputs instead of running the VM. This is defence in depth, because those programs only exist on GPU builds. The VM itself treats the three ops as `0.0` so that a CPU evaluation can never panic.

**W0702 is retired.** The code stays reserved and is not reused.

### 3.3 Fusion interaction

- A non-opaque shader is an ordinary varying subgraph, so rules M1–M6 apply unchanged.
- Two shader instances in one kernel get distinct slots. That is the reason for per-instance prefixes.
- `MAX_VREGS = 48` is unaffected, because the call's internal registers are WGSL locals rather than VM vregs. The emitter counts only the 4 output vregs plus the CallArg inputs.

### 3.4 Emission (`wgsl/mod.rs` hooks → `wgsl/user.rs`)

`emit_program` calls into `user.rs` at these points:
- `user::module_items(&program.shader_calls, &mut out)` runs once per kernel. It writes each site's emitted functions, which `shader/emit.rs` renames per slot with offsets, plus the deduplicated prelude.
- When the emitter walks insns:
  - At `ShaderCall`, `user::emit_call(site, args, &mut body)` binds the CallArg values to `let` locals, builds the LuxCtx (zero for unmasked fields), and emits `let r<n> = u<h8>_n<s>_pixel(ctx, i[, in_vals]);`.
  - At `ShaderOut`, it reads `r<n>.x/y/z/w`. A Field `f32` result becomes `vec4(v,0,0,0)` with W=0 and α=1, matching the built-in scalar fields.
- `user::bindings(&sites)` returns the extra TextureIn ports (group 2) appended to `WgslKernel.io`. A new parallel `WgslKernel.io_ports: Box<[u16]>` gives the kernel input port of each io entry, so `gpu_show::instance_kernels` binds textures without re-scanning ops.

---

## 4. GPU texture path

### 4.1 Texel kernels on GPU

- `EmitCx` gains `domain: EmitDomain` (8 literal sites, Phase 0):

  ```rust
  pub enum EmitDomain { Pixels, Texels { w: u32, h: u32, target: TexelTarget } }
  pub enum TexelTarget { Storage, Attachment }
  ```

- **Texels + Storage**
  - `@workgroup_size(16,16)` with dispatch `ceil(w/16) × ceil(h/16)`, where `i = gid.y * w + gid.x` and an early return when out of range.
  - The output is `textureStore(out, vec2<i32>(gid.xy), vec4(r, g, b, a))` to an `rgba16float` write-only storage texture. Store ordering is RGBA premultiplied, the same as `CpuImage` planes.
- **Texels + Attachment** is the fallback when `!caps.storage_rgba16f`. A fullscreen fragment pass computes `i` from `@builtin(position)` via `floor(pos.xy)` and writes the colour attachment. It shares `gpu/raster.rs` with Image and Mip.
- Attributes under Texels come from a **TexelSet**: a group-1 bind set built from the same `texel_table` the CPU uses (planar inverse over the stage bounds).
  - It contains a `StageGpuHeader::of(table)` and a `Pos` column packed with `lux_stage::gpu::pack_buffer`.
  - Other columns are bound to a 16-byte dummy, which is legal because pixel-bound ops are rejected with E0202.
  - `KernelBinding` gains `columns: Option<ColumnSetId>` to override the stage's default group 1.
  - TexelSets are built at GPU build time, so there is no Render allocation, and they are cached by `(canvas, w, h)`.

### 4.2 Mip generation

- `PlanStep::GenerateMips { tex }`, added in Phase 0, is executed by `gpu/texture.rs::MipChain`. It runs one render pass per level k ≥ 1.
- Each pass samples level k−1 with `textureLoad` at `2x+{0,1}, 2y+{0,1}`, clamping to `size_{k-1}-1`, and writes the box average `0.25*(a+b+c+d)` in RGBA16F. This matches `CpuImage::downsample_into` exactly, including edge clamping for odd sizes and `size_k = max(1, size_{k-1} >> 1)`.
- Pipelines and per-level views and bind groups are created at build time; render only encodes passes.

### 4.3 Sampling

The prelude's `lx_tex_sample(tex, uv)` mirrors `sample_planes`:
- `x = uv.x * f32(w) - 0.5` and `y = uv.y * f32(h) - 0.5`.
- `x0 = floor(x)`, `fx = x - x0` (and likewise for y).
- Taps are clamped to `[0, w-1] × [0, h-1]`.
- The result is `mix(mix(t00, t10, fx), mix(t01, t11, fx), fy)` in the same association order as the CPU.

`lx_tex_sample_level(tex, uv, lod)` mirrors `sample_level`:
- `l = clamp(lod, 0, levels-1)`, `l0 = floor(l)`, `t = l - l0`.
- It blends two bilinear samples at levels l0 and min(l0+1, max).

UV (0,0) is the top-left corner on both backends, and there is no W channel.

### 4.4 Parity bounds (derived from the WGSL accuracy table; never fitted)

Notation:
- `ulp16(v)` is the f16 ULP at |v|; `ulp32(v)` is the f32 ULP at |v|.
- `e_field` is the per-element field bound from the existing `chain_tol` (Precision contract).

Bounds by stage:
- **Level 0 store.** `tol0 = e_field + ulp16(v)`, where v is the stored value. f32→f16 conversion is correctly rounded within 1 ULP per the contract; we take a full ULP rather than half because WGSL permits either rounding direction.
- **Level k (box).** `tol_k = tol_{k-1} + ulp16(M_k) + 3·ulp32(M_k)`.
  - M_k is the max |tap| of the 2×2 window.
  - There are three f32 adds; the ×0.25 is exact (a power of two) and the inputs are f16-exact.
  - The f16 store adds one ULP.
  - The CPU twin computes the same sum in f32, so its error is in the same bound, and the difference between the two is covered by the bound.
- **Bilinear sample.** `tol_s = max_tap(tol) + (|Δx| + |Δy|)·ulp32(max(|x|, |y|))`.
  - The weights come from `fx = x - floor(x)`, where `x = u*w - 0.5` may be FMA-contracted on one side (contraction is allowed). That perturbs `fx` by at most one ulp32 of x, and the result moves by |Δ|·δfx, where Δ is the tap difference along that axis.
  - The `mix` arithmetic itself is identical on both sides apart from contraction, and its rounding (one ulp32 of the max tap per mix) is folded into the same term with M = max |tap|.
- **Trilinear.** `t = l - floor(l)` is exact for `lod` values representable in f32 below 2^23. The final mix adds `ulp32(M)`.
- **Output store** into a frame or texture: `+ ulp16(out)` if the target is f16.

These bounds are computed per element in a helper `tex_tol(...)` in `gpu_parity/mod.rs`, next to `chain_tol`.

Tests whose user shader calls hardware `textureSample` use either exact weights (UV at texel centres, or fx ∈ {0, ½}) or constant textures. The reason is that hardware filtering precision is implementation-defined: there is no table bound, so no derived tolerance exists (known gap §12).

### 4.5 Image pass (`gpu/raster.rs::ImagePass`)

- The pass is a render pass, so derivatives, `textureSample` and `dpdx` work as WGSL users expect. It draws a fullscreen triangle into the output texture's level 0.
- Wrapper: `@fragment fn lux_image_main(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32>`.
  - It sets `lux_frame`, reads params via `lux_pv`, and calls `u<h8>_n0_image(uv, px)`.
  - `px = pos.xy`, the pixel-centre coordinates.
  - `uv = pos.xy * inv_size`. `inv_size` is computed as `1.0/size` in **f64** at prepare time and rounded once to f32. This avoids a quotient in the shader, which honours the "no quotient feeds a hard edge" contract.
- The output is premultiplied RGBA. Users are told this in the docs, and the parity reference does the same.
- Unconnected texture inputs bind a shared 1×1 transparent-black dummy texture created at GPU init.
- The sampler is linear filtering with clamp-to-edge.

### 4.6 Mixing and per-instance placement (gen.fire decision)

**Decision:** per-step partitioning inside an instance, instead of whole-instance fallback.

`RenderPlan::build` (texture agent) partitions steps:
- `Step::Cpu` (stateful CPU nodes such as `gen.fire` Fire2012) runs on the CPU.
- A **CPU-closed kernel**, meaning all its consumers are CPU and all its inputs are CPU-available, runs on the CPU. This avoids a GPU round trip.
- Every other kernel runs on the GPU.
- Edge transfers:
  - CPU→GPU: `PlanStep::Upload`, with the same tick and no latency.
  - GPU→CPU: `PlanStep::ReadbackIssue`, plus a new `PlanStep::ReadbackFrameConsume { ring, dst }` that runs at the start of the next tick. This is a one-frame latency, and it raises **W0502** (spec §6.9) on the consuming node, once per build.
- `GraphRuntime::eval_partition(&mut self, steps: &[CpuStepIdx])` runs the CPU subset.
- `gen.fire` stays on the CPU because it is stateful Fire2012 with no inputs. Its output is uploaded with no latency, and it is reported per node with **I01-GPU-FALLBACK** (info, not a warning).
- `comp.blend` becomes a GPU `BlendPass` (`gpu/blend_pass.rs`) using the existing `blend_gpu` WGSL, so blending does not force a fallback.
- Inserts no longer force the whole show to the CPU, and W01-GPU-BUILD only fires for genuine build failures.
- `node_tap` on GPU instances reads through readback rings with a 1-tick latency (`node_tap.rs`/`render.rs`).

`gpu_ineligible` shrinks to genuine impossibilities (none known after this work). It stays as the hook for future node types.

---

## 5. Backend rules and parity strategy

- Shaders are GPU-only.
  - On the CPU backend: E0501 at build, so the node renders black, W0503 per instance at show level, and `graph.diagnostics` reports E0501 even for graphs that are not playing (§8).
  - On the GPU backend: normal execution.
  - After device loss, the show is rebuilt on the CPU per the existing one-way policy. Shader nodes go black with E0501, and the shader guard (§7.2) marks suspects.
- **Parity against a Rust reference.** Each flavour test pairs a WGSL shader with a hand-written Rust twin that uses `prelude_ref.rs` (e.g. `fn field_ref(ctx: &LuxCtxRef) -> [f32; 4]`). The GPU output is compared per element with the derived bounds:
  - Arithmetic chains use `chain_tol` (x/y 2.5 ULP; sin/cos 2^-11 abs on [-π,π]; FMA allowed).
  - Hashes must be exact. Their only float operation is `f32(h>>8)*2^-24`, which is exact.
  - Textures use `tex_tol` (§4.4).
  - Frame outputs add ulp16 on f16 stores.
- Shader tests deliberately avoid constructs with no table bound (`pow` with a negative base, `textureSample` at non-exact weights, derivatives) except in tests that assert structure only.

---

## 6. Hot reload (spec §10.4)

1. A file edit is seen by `ShaderWatch`, which polls every 250 ms (unchanged). It issues `SetShaderSource` with `Origin::system`.
2. The command handler calls `shader::prepare(source)`, which runs reflection, the rewrite and probe emission.
   - **Invalid**: the command is rejected with the diagnostics, including spans, which are sent to the client as the result error and published via `graph.diagnostics`. The previous source and program stay live. There is no black frame.
   - **Valid**: the type ref is updated, and params are reconciled:
     - Same-name, same-kind params keep their values.
     - Removed params are pruned.
     - Same name with an incompatible kind is dropped back to the default.
     - New params get their defaults.
3. `SetShaderSource` gains `params: Option<serde_json::Map<..>>`. The handler's inverse records the *full* previous `(source, params)`, so undo is exact. The forward command from the watcher leaves `params: None`, which means reconcile.
4. Recompile goes through the normal epoch pipeline. The new program is published only after the GPU build succeeds:
   - The pipeline is created through the cache, using an error scope with `PushErrorScope(Validation)`.
   - Directive-only edits hit the pipeline cache (§2.2).
   - If the GPU build of a GPU-required instance fails, the publisher keeps the **previous** program, emits an E0701 "GPU pipeline rejected shader" with the wgpu message, and leaves the source in the document. The user sees the error and the last good output keeps running.
5. Swap follows spec §6.16. Per-node state does not apply, because shaders are stateless.

---

## 7. Loop guards and device loss

### 7.1 IR loop guards (`shader/loop_guard.rs`)

For every `Statement::Loop { body, continuing, break_if }` in every function, including loops lowered from `for` and `while`:
1. Add a local `lgN: u32`.
2. Immediately before the Loop statement in its parent block, insert `Store(lgN, 0)`, so nested loops reset per outer iteration.
3. At the start of `body`, insert:
   - `Store(lgN, Load(lgN) + 1)`.
   - `If (Load(lgN) > L) { Break }`.
   - `lux_budget -= 1u; if (lux_budget == 0u) { Break }`.

   New expressions get their own `Emit` ranges, and their spans are copied from the Loop so that diagnostics still map.
4. `L` comes from `lux.node loop_limit` (default 4096, valid up to 65536).
5. `var<private> lux_budget: u32` is initialised by the wrapper to `loop_budget` (default 2^20). It bounds nested-loop totals, which a per-loop limit cannot: 4096³ would otherwise hang the device.

This guard is hang protection that exists to avoid TDR and device loss. It is not a content limit, and both values can be raised by the user. On a break the shader just continues with whatever it computed. There is no runtime diagnostic, because one would need a readback; static I0708 "loop guard active" is documented, not emitted.

Recursion is impossible in WGSL, so loops are the only unbounded construct.

### 7.2 Device-loss suspect (`lux-engine/src/shader_guard.rs`, new)

- `ShaderGuard` persists `shader_guard.json` in `watchdog::state_dir()`, next to the BootJournal.
- **Arm.** When an epoch introduces shader types (by semantic hash) that are not yet trusted, they are written as `armed` and fsynced *before* the epoch is published.
- **Disarm.** After about 2 s of GPU frames downloaded successfully on that epoch, armed hashes move to `trusted`. This is written off-RT on the control side, and the RT thread only bumps an atomic frame counter.
- **Suspect.** On `BackendState::poll_lost`, or when armed records are found at startup (a crash or hang killed the process), the armed hashes become `suspect`.
  - Suspect shader builds return black with **W0704** "shader suspected of losing the GPU; enable with shader.enable".
  - The suspect set is part of `GraphCacheKey`, so suspect and enabled builds never alias.
- **Recover.** `shader.enable { ty }` (API) moves a hash back to `armed`, forcing a re-check.
- **Re-init.** After loss, a worker thread (not RT) attempts GPU re-init with backoff 1 s / 5 s / 30 s, 3 attempts, via the existing `BackendState::retry`. On success the show is rebuilt on the GPU, still excluding suspects. The worker blocks on a `Condvar` with a timeout instead of `sleep`, and it lives in the non-RT `lux-engine` control module.

---

## 8. API and server

- **`GraphCommand::AddShaderNode { graph, id, source: Option<String>, file: Option<String>, pos, params, index }`.**
  - The Control service resolves `file` (project-relative; `..` and absolute paths are rejected) into `source` *before* submit, so the journal records a self-contained command.
  - The handler runs `shader::prepare`, **computes the type ref server-side**, and inserts the node. Clients never send `user.shader:<sha>`.
  - Its inverse is `RemoveNode`.
- **`graph.node_types { graph }`** returns the descriptor JSON for built-in types plus the shader types used by the graph, in the same shape as `export_descriptors`. Descriptors are now exposed at runtime, so the Studio can render shader params.
- **`shader.reflect { source }`** returns `{ ty, descriptor, diagnostics }` with spans and no mutation. The editor uses it to show live errors.
- **`shader.enable { ty }`**: see §7.2.
- **`graph.diagnostics`** for graphs that are not playing:
  - `graph_fixes::graph_diagnostics(doc, p, backend)` calls `check_with(CheckCx { backend })`.
  - That reports E0501 on CPU, plus `NodeType::check` output (I0705, W0703, E0706 and others) without compiling or playing.
  - The backend is the engine's current `BackendState`.
- Descriptor export adds `ui.curve` and `backends`. Regenerate `apps/studio/src/gen/proto.ts` and `nodes.ts` with the existing generators, and a test asserts the generated TS is up to date.
- `wire::Diagnostic.span` is added (§2.1).

---

## 9. Zero allocation on Render

- All reflection, rewrite, emission, pipeline creation, TexelSets, mip views and bind groups, ImagePass bind groups and readback rings are built at prepare or build time, which is off-RT.
- At render time:
  - Params are written into a preallocated staging slice (the `UploadBelt`).
  - Derived uniforms come from `prepare` into fixed slots.
  - Passes are encoded with pre-made bind groups.
  - `ReadbackFrameConsume` copies into preallocated CPU frames.
- `ShaderCall` evaluation on the CPU is a constant 0 with no allocation.
- `ShaderGuard` RT interaction is limited to one `AtomicU64` increment per frame.
- Verified by extending `crates/lux-engine/tests/zero_alloc*.rs` with a GPU variant: a show with Field+Pixel+Image shaders, a texel kernel, mips, a CPU `gen.fire` and a readback edge. It runs under the counting allocator for N frames after warm-up, and asserts 0 allocations. It uses `gpu_or_skip`, and CI runs it with `LUX_REQUIRE_GPU=1` on lavapipe.

---

## 10. Test plan and doc updates

### 10.1 Unit (lux-graph, no GPU)

- `directives`: every grammar production, plus error spans for E0701 and W0703, the legacy-hint text, and the loop_limit bounds (0 and 65537 rejected; 65536 accepted).
- `reflect`: flavour detection, ambiguity, signature errors, the type matching table (each row, positive and negative), CtxMask (indexed vs whole), pixel_bound propagation, unsupported resources, unused frame input.
- `rewrite`: names are prefixed and never contain `__`; the params local replaces the global (structural IR assert); transitive ptr parameter threading; own-pixel vs neighbour `lux_load` classification; sampler synthesis; compaction drops unused helpers; the output re-validates.
- `source_map`: spans for errors on lines 1, n, after multi-byte UTF-8, and in a directive.
- `loop_guard`: IR structure (a counter reset before each Loop, a check at the body head, nested loops), the module validates, and the emitted WGSL contains the guard.
- `semantic_hash`: a directive-only edit gives identical emitted text.
- Naga round trip (spec VERIFY §10.3): a corpus under `crates/lux-graph/tests/shader_corpus/*.wgsl` is parsed, rewritten, written with `wgsl-out` and re-parsed and validated.
- Compile: E0501 on CPU, E0706 for compute, and W0702 never emitted.
- The neon-garden migration: the type ref matches the sha256 of the migrated source.

### 10.2 GPU (lavapipe, `gpu_or_skip`; CI with `LUX_REQUIRE_GPU=1`)

- Field / Pixel (own-pixel) / Pixel (neighbour, opaque) / Image vs Rust twins under the derived bounds.
- Fused == unfused bit-exact for the same shader (fusion must not change arithmetic).
- Two instances of one shader in one kernel with different params.
- Texel kernels on GPU vs the CPU texel path (`tex_tol`), including `field_to_tex` from a Field shader and both storage and attachment targets, with attachment forced by a test cap override.
- Mip chain vs `downsample_into` per level, including odd sizes (`tol_k`).
- `project` bilinear and mip vs CPU (`tol_s`).
- Hot reload: the swap preserves output continuity; the pipeline cache stats show a hit for a directive-only edit and a miss for a code edit; a failed GPU build keeps the previous program.
- Loop guard termination: an infinite `loop {}` shader finishes within the frame and gives the documented value; the nested-loop budget works.
- Naga round trip on hardware (VERIFY §10.3): original vs emitted module produce identical outputs on lavapipe for the corpus.
- Mixing: a `gen.fire` CPU step plus a GPU kernel downstream (upload, no latency); a GPU→CPU edge (1-frame latency, W0502); `BlendPass` vs CPU blend.
- `rgba16float` storage cap reported as expected (VERIFY §7.4).

### 10.3 Engine end-to-end (WebSocket)

- `AddShaderNode` via `file` gives a server-computed type ref; `shader.reflect` errors carry spans; `graph.node_types` includes the shader descriptor.
- `graph.diagnostics` on a graph that is not playing, with the CPU backend, reports E0501.
- neon-garden: the shader graph is placed on a track. On the GPU it is non-black and matches the pulse reference; on the CPU it is black with E0501 plus W0503. `showcase.rs` is updated: the old "shader graph on no track" assert is replaced. The parity test mutes the shader track for CPU/GPU show parity and checks the shader track separately against its reference.
- Device-loss simulation (`gpu_backend` test hook) marks armed shaders suspect, gives W0704, and `shader.enable` restores them.
- Zero-alloc GPU test (§9).

### 10.4 Docs

- `docs/dev/M1d-VERIFICATION.md`:
  - Row 02-21 becomes **PASS**, with criteria: the tests above are green on lavapipe with `LUX_REQUIRE_GPU=1`; neon-garden shader is visible on GPU; E0501 on CPU; hot reload and loop guard tests pass.
  - Update A.7 open items.
  - Add `tex_tol` to the Precision contract section.
- `docs/dev/M1d-interfaces.md`:
  - Add the new types and commands.
  - Record the deviation from `user_<hash>_field` naming.
  - Update V4: shaders are no longer CPU black plus W0702, but E0501 on CPU.
  - Update V20: hybrid is now per step.
  - Add one Completion section per agent.
- `RUNNING.md`: writing a shader node (grammar, flavours, prelude), hot reload, loop limits, and recovery from a suspect shader.
- `docs/spec` is unchanged except for marking the VERIFY items as resolved, with links to the tests.

---

## 11. Ownership split (agents "shader" and "texture")

### 11.1 Phase 0 — shader agent, before the texture agent touches shared files

Phase 0 lands shared types and stub hooks so that both agents compile independently:
1. `ir.rs`: the ops `CallArg`, `ShaderCall` and `ShaderOut`; `VmProgram.shader_calls`; `IrUsage.gpu_only`. `vm.rs` evaluates the three ops as 0.
2. `registry.rs`:
   - `BuiltNode::Shader(ShaderBuilt)`.
   - `ParamDescriptor.ui: ParamUi { curve }`, updating all 27 literal sites (`Default`).
   - `NodeType::backends()` and `NodeType::check()`.
3. `program.rs`: `Step::ShaderImage { node, inputs, texture, params }` and `GraphProgram.gpu_only`.
4. `compile.rs`: `CompileCx.backend` (18 sites).
5. `wgsl/mod.rs`:
   - `EmitCx.domain` (8 sites), defaulting to `Pixels`.
   - `WgslKernel.io_ports`.
   - Hook calls into a stub `wgsl/user.rs` (`module_items`, `emit_call`, `bindings`). The texture agent owns the rest of the file afterwards.
6. `plan.rs`: the `PlanStep::GenerateMips { tex }` and `PlanStep::ReadbackFrameConsume { ring, dst }` variants, which are `todo!` in the executor until the texture agent lands them. Also the plan mapping `Step::ShaderImage → GpuPass` with a placeholder pass id.
7. `lux-render/src/runtime.rs`: a `Step::ShaderImage` arm (CPU writes a transparent texture).
8. `lux_core::diag`: `SourceSpan` and `Diagnostic.span`; `wire::Diagnostic.span`.

The texture agent starts once Phase 0 compiles (`cargo check --workspace`).

### 11.2 Shader agent owns

- lux-graph
  - `src/shader/**` (new), with `src/shader_node.rs` becoming a re-export.
  - `src/wgsl/user.rs`, `src/ir.rs`, `src/registry.rs`, `src/compile.rs`, `src/program.rs`, `src/fusion.rs` (`MaterializeReason::OpaqueShader`), `src/nodes/common.rs` and other ParamDescriptor literal sites.
  - `lux-render/src/vm.rs`.
- lux-core `diag.rs`.
- lux-engine
  - `compile.rs` (backend into CompileCx, the suspect set into `GraphCacheKey`), `backend.rs` (re-init worker), `shader_watch.rs`.
  - New `shader_guard.rs`.
  - New `gpu_shader.rs` with `build_shader_passes(&GraphProgram, &GpuCtx) -> Vec<Box<dyn GpuPass>>`, which builds ImagePass instances from the texture agent's `raster.rs` API.
  - `graph_fixes.rs`, and the service and control handlers.
- lux-api: `proto.rs`, the schema, session/control and `wire.rs`.
- lux-commands: `command.rs` (`AddShaderNode`, `SetShaderSource.params`) and `handlers/subgraph.rs`.
- `apps/studio/src/gen/*` (regenerate only).
- `examples/neon-garden/**`.
- Tests: shader unit, corpus, shader GPU parity, e2e, and `showcase.rs`.
- Docs: `RUNNING.md`, the `M1d-VERIFICATION.md` 02-21 row and A.7, and the shader Completion section of `M1d-interfaces.md`.

### 11.3 Texture agent owns

- lux-graph: `src/plan.rs` (partitioning, transfers, mips), `src/wgsl/mod.rs` (after Phase 0; Texels domain), `src/wgsl/prelude.rs` (`lx_tex_sample*`), `src/wgsl/abi.rs`, and new `src/wgsl/texel.rs`.
- lux-render
  - `src/gpu/executor.rs` (GenerateMips, ReadbackFrameConsume, the columns override, partition execution), `src/gpu/arena.rs`, `src/gpu/pipeline.rs`.
  - New `src/gpu/texture.rs` (TexelSet, MipChain), new `src/gpu/raster.rs` (fullscreen infrastructure, `ImagePass::new(desc)`, texel attachment fallback) and new `src/gpu/blend_pass.rs`.
  - `src/runtime.rs`, except the ShaderImage arm: `eval_partition` and gpu_only zeroing.
- lux-engine: `gpu_show.rs` (uses `io_ports`, partition, and calls `gpu_shader::build_shader_passes` at a marked `// SEAM: shader passes` site), `node_tap.rs` and `render.rs` (GPU taps).
- Tests: texture, mip, sampling, mixing and blend parity; `gpu_parity/mod.rs` (`tex_tol`); the zero-alloc GPU test.
- Docs: the `tex_tol` text in the Precision contract, and the texture Completion section of `M1d-interfaces.md`.

### 11.4 Seams (exact)

| Seam | Defined by | Consumed by |
|---|---|---|
| `ShaderCallSite`, `VmProgram.shader_calls` | shader (Phase 0) | texture's emitter, via `wgsl/user.rs` hooks only |
| `wgsl::user::{module_items, emit_call, bindings}` | shader | texture (`wgsl/mod.rs`) |
| `EmitDomain`, `EmitCx.domain` | shader (Phase 0 stub), filled by texture | both |
| `WgslKernel.io_ports` | shader (Phase 0) | texture (`gpu_show`) |
| `raster::ImagePass::new(ImagePassDesc { wgsl, entry, inputs, output, params, frame_uniform })` | texture | shader (`gpu_shader.rs`) |
| `PlanStep::{GenerateMips, ReadbackFrameConsume}` | shader (Phase 0 variants) | texture (impl) |
| `Step::ShaderImage` | shader (Phase 0) | texture (plan → GpuPass mapping kept, pass from the seam) |
| `GraphRuntime::eval_partition` | texture | engine (texture) |
| `CompileCx.backend` / E0501 | shader | engine compile (shader) |

Sequencing: Phase 0 (shader), then shader and texture in parallel. The texture agent must deliver `raster::ImagePass` before the shader agent runs its Image GPU tests; Field and Pixel tests do not depend on it. Docs are written last and sequentially: texture first, then shader.

---

## 12. Spec VERIFY items: resolutions

| Spec line | Item | Resolution |
|---|---|---|
| §6.9 ~876 | Pipeline cache keyed by WGSL hash survives hot reload | Existing V8 cache. A directive-only edit gives identical text (semantic hash), asserted by the cache-hit test (§10.2). |
| §7.4 ~1057 | Bind group count and layout within limits | Groups 0–2 unchanged. User textures share group 2 under the existing `max_bindings_per_bind_group` check in `pipeline.rs`; overflow gives E0701 at build with the count. |
| §7.4 ~1058 | Storage buffer limits | Unchanged (Params is one storage array, V12). Image uses STORAGE\|UNIFORM on the same buffer; the uniform view length is ≤ `max_uniform_buffer_binding_size/16`, else E0701. |
| §7.4 ~1061 | `rgba16float` as storage texture | Core WebGPU, write-only access. `GpuCaps.storage_rgba16f` is asserted on lavapipe; fragment fallback if absent (§4.1). |
| §10.3 ~1548 | naga parse → rewrite → write round trip fidelity | Corpus test: validator plus re-parse, and output equivalence on lavapipe (§10.1–10.2). |
| §10.5 ~1556 | Loop guard via IR mutation (text fallback if not possible) | Done at IR level (§7.1) with structural unit tests; no text fallback needed. |
| §18 ~2318 | Zero allocation with GPU path | Extended counting-allocator test (§9). |
| §24 Q4 / Q5 | Shader flavours and compute in M1 | Field/Pixel/Image executable; Compute reflected but E0706 (known gap). |

---

## 13. Known gaps and deviations

1. `ctx.normal` is zero (no stage normal column); reading it emits I0705. It needs stage layout v3.
2. The Compute flavour is reflected but not executable (E0706).
3. Per-instance emission prefixes (`u<h8>_n<slot>_`) deviate from the spec's `user_<hash>_field`. This is required for fusing instances with different bindings.
4. Hardware `textureSample` and derivatives have no accuracy-table bound. Tests use exact weights or constants and cannot bound general filtering.
5. Only lavapipe (Vulkan) is verified in CI. Metal, DX12/WARP and real GPUs are unverified.
6. `lux_audio_band` returns 0 until the audio graph exists.
7. GPU→CPU edges add one frame of latency (W0502), as spec §6.9 allows.
8. Loop guards silently break. There is no runtime "guard tripped" diagnostic, because that would need a readback.
9. Automatic GPU re-init is bounded at 3 attempts. After that it is operator-initiated through the existing retry.

## 14. As built (deviations from this plan)

Recorded after the integration of the shader and texture halves (M1d-interfaces, "Completion
(shader: M1c-B1, row 02-21)" and "Completion (02-21 shaders + GPU textures)").

1. **Texel targets**: besides `rgba16float` storage textures, adapters without storage textures
   (or `LUX_GPU_NO_STORAGE_TEXTURES=1`) write packed texels to a buffer and copy them into the
   texture; both targets are tested.
2. **Emission names** use per-instance prefixes (`u<h8>_n<slot>_`), see §13 item 3.
3. **Rejected GPU builds** (§6 step 4; 02 §10.4), revised 2026-12-08: the previous program is
   kept per instance. Image pipelines are created eagerly at build time, so every driver
   rejection is seen by the compiler. When a GPU build of an instance is rejected, the compiler
   (`compiler/shader_fallback.rs`, `ShowCompiler::shader_fallback`) substitutes the smallest
   set of shader nodes with their last good version (node type, params and incident edges as
   they were when that version last built on the GPU), probes it on the device and installs
   that; the node gets an error (`E0707` for an Image output above `max_texture_dimension_2d`,
   else `E0701` "GPU pipeline rejected shader: …; the last good version keeps running until
   the new one builds"), also listed by `graph.diagnostics`. The document keeps the new
   source, so undo/redo and save stay coherent. Last good versions are per process (memory
   only): a project opened with a rejected source, or an instance that never built, has no
   last good version, so that node is black with the error ("… the node renders black until
   the source is fixed") and the instance falls back to the CPU, as before. A source naga
   rejects is still refused at `set_shader_source`.
4. **GPU re-init worker** (§7.2, and §13 item 9), done 2026-12-08: after a device loss
   `gpu_recovery.rs` re-creates the device on a non-RT thread (`lux-gpu-recover`) after 1 s,
   5 s and 30 s (Condvar wait, stopped at once by shutdown or an operator retry); the first
   device that initialises becomes the backend and the show is rebuilt for it (the Compiler
   thread gets it with the next job, `CompileJob::gpu`). Two losses within 60 s of a
   re-creation in a row stop automatic attempts (flap guard); `engine.gpu_retry` starts one
   immediate attempt at any time. Suspects are recorded on the loss and honoured by the build
   for the new device. Disarming is time based (2 s on a live GPU epoch).
5. **`node_tap` on the GPU** (not in this plan): tapped registers written on the GPU are read
   back with one frame of latency instead of moving the instance to the CPU, and the preview
   instance of a graph that no track plays runs on the GPU, so shader nodes preview lit
   everywhere.
6. **Graphs without an output node** fall back to the CPU per instance, and their node taps are
   not previewable (`W0105`, both backends), as before M1c-B1.
7. **Shader texture sampling**: `lux_sample` / `lux_sample_level` are manual bilinear over
   `textureLoad` (the CPU sampler's arithmetic), not hardware `textureSample`; that is what
   makes Image shaders comparable to the CPU texture chain within `tex_tolerance`. Hardware
   sampling with a user sampler remains allowed and unbounded (§13 item 4).
