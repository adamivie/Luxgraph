//! WGSL shader nodes inside texture graphs on the GPU (02 §10, row 02-21; M1c-B1 §3–§4,
//! §10.2): the shader half and the texture half of M1c-B1 working together through the
//! engine's real Render tick.
//!
//! * A Field shader evaluated per texel (`field_to_tex`, the plan's Texels domain) renders the
//!   texture the equivalent built-in field renders on the CPU backend.
//! * A Field shader samples a texture input (`lux_sample`, group-2 `TextureIn`) like
//!   `field.tex_as_field` does on the CPU.
//! * An Image shader resamples its input texture at texel centres (manual `lux_sample` and the
//!   hardware `textureSampleLevel` through the user's sampler): exact weights, so the output is
//!   the input texture and the projected result (through the Image texture's GPU mip chain)
//!   matches the CPU texture path.
//! * An Image shader's uv-linear output matches its Rust twin (`CpuImage` + `sample_level`, the
//!   CPU reference of the texture path).
//!
//! Every case runs unfused and fused, on the shared device (`rgba16float` storage textures when
//! the adapter has them) and on a device forced onto the packed-texel buffer + copy fallback.
//! The CPU backend cannot run shaders (E0501), so each GPU graph is compared with a CPU graph of
//! built-in nodes computing the same values, or with a Rust twin; bounds are `tex_tolerance`
//! (the frame budget plus the `tex_tol` texture stages derived from the WGSL accuracy table).
//!
//! GPU tests need an adapter: CI runs them on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere they
//! skip loudly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{TempDir, copy_dir, example_dir};
use gpu_parity::{assert_parity_with, case_prepared, render, tex_tolerance};
use lux_engine::gpu_show::{GpuInstance, Latency, codes};
use lux_engine::{EngineOptions, Prepared, prepare};
use lux_graph::caps::BackendKind;
use lux_graph::fusion::FusionMode;
use lux_graph::plan::{PlanStep, RenderPlan};
use lux_graph::shader_node::shader_type_ref;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{GpuContext, GpuOptions};
use lux_render::texture::{CpuImage, field_to_tex};
use lux_stage::pixel_table::norm_coord;
use serde_json::{Value, json};

/// Frames compared per case.
const FRAMES: usize = 4;
/// Texture size of every case: powers of two, so texel-centre UVs (`(x + ½)·(1/w)`) are exact
/// on both sides and the resampling cases have exact weights.
const TEX_W: u32 = 64;
const TEX_H: u32 = 32;
/// Texel magnitude bound: every texel is a UV coordinate or a constant in [0, 1].
const TEX_MAX: f32 = 1.0;

/// One graph node: (index, type, params).
type Node<'a> = (usize, &'a str, Value);
/// One edge: (from, out port, to, in port).
type Edge<'a> = (usize, &'a str, usize, &'a str);

fn nid(i: usize) -> String {
    format!("01JST00000000000000ND{i:05}")
}

/// A copy of the demo whose only track plays graph 1 = `nodes` / `edges`.
fn project(dir: &Path, tag: &str, nodes: &[Node<'_>], edges: &[Edge<'_>]) -> PathBuf {
    let p = dir.join(tag);
    copy_dir(&example_dir(), &p);
    let mut nm = serde_json::Map::new();
    for (i, ty, params) in nodes {
        nm.insert(
            nid(*i),
            json!({ "id": nid(*i), "ty": ty, "params": params, "pos": [*i as f32 * 200.0, 0.0] }),
        );
    }
    let mut em = serde_json::Map::new();
    for (k, (from, out, to, inp)) in edges.iter().enumerate() {
        let id = format!("01JST00000000000000ED{k:05}");
        em.insert(
            id.clone(),
            json!({ "id": id,
                    "from": { "node": nid(*from), "port": { "Out": out } },
                    "to": { "node": nid(*to), "port": { "In": inp } } }),
        );
    }
    let graph = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JFG000000000000000GR0001",
        "name": format!("shader texture {tag}"),
        "nodes": nm,
        "edges": em,
        "settings": { "seed": 5 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
    // One track at full opacity and intensity, Add over black, master 1: the master frame is
    // the graph output (`gpu_shaders::mixer_is_identity`).
    let mixer = json!({
        "schema": "luxgraph/mixer@1.0.0",
        "tracks": {
            "01JFG000000000000000TR0001": {
                "id": "01JFG000000000000000TR0001",
                "name": "Shader",
                "color": [255, 140, 0],
                "mixer": { "opacity": 1.0, "intensity": 1.0, "blend": "Add" },
                "fixed_clip": { "clip": "01JFG000000000000000CP0001",
                                "graph": "01JFG000000000000000GR0001" }
            }
        },
        "track_order": ["01JFG000000000000000TR0001"],
        "master": { "intensity": 1.0 }
    });
    std::fs::write(
        p.join("performance/mixer.json"),
        serde_json::to_string_pretty(&mixer).unwrap(),
    )
    .unwrap();
    p
}

/// Shader node params: the source plus `extra`.
fn sp(src: &str, extra: Value) -> Value {
    let mut v = json!({ "source": src });
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    v
}

/// The shared device plus one that pretends to lack `rgba16float` storage textures.
fn devices(test: &str) -> Option<Vec<(&'static str, Arc<GpuContext>)>> {
    let shared = gpu_or_skip(test)?;
    let fallback = GpuContext::new(&GpuOptions {
        no_storage_textures: true,
        ..GpuOptions::default().with_env()
    })
    .unwrap_or_else(|e| panic!("{test}: second device: {e}"));
    assert!(!fallback.caps.storage_rgba16f);
    let mut out = vec![("buffer+copy", fallback)];
    if shared.caps.storage_rgba16f {
        out.insert(0, ("storage", shared));
    }
    Some(out)
}

/// Prepares the shader `project` on `ctx` with `fusion`: error-free, GPU backend, graph 1 on
/// the GPU (no graph-level `I01-GPU-FALLBACK`). Returns it with the plan of graph 1.
fn gpu_case(
    name: &str,
    project: &Path,
    fusion: FusionMode,
    ctx: &Arc<GpuContext>,
) -> (Prepared, Arc<RenderPlan>) {
    // `prepare` compiles for the CPU first (where the shader is E0501); recompile on `ctx`.
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    let mut p = prepare(&opts).unwrap();
    p.compiler.reset();
    p.compiler.set_fusion(fusion);
    p.compiler
        .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
    p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    assert_eq!(p.show().backend, BackendKind::Gpu, "{name}");
    let fallbacks: Vec<_> = p
        .show()
        .diagnostics
        .iter()
        .filter(|d| d.is_error() || d.code == codes::GPU_FALLBACK)
        .map(|d| format!("{}: {} {:?}", d.code, d.message, d.target))
        .collect();
    assert!(fallbacks.is_empty(), "{name}: {fallbacks:?}");
    let g = p.swap.gpu.as_ref().expect("GPU half");
    let plan = match g.instances().first() {
        Some(GpuInstance::Kernels(rt)) => Arc::clone(&rt.plan),
        _ => panic!("{name}: graph 1 fell back to the CPU"),
    };
    assert!(
        plan.cpu_steps.iter().all(|c| !c),
        "{name}: no CPU partition"
    );
    (p, plan)
}

/// `coords(uv) → vec_to_color`: the built-in colour field `[u, v, 0, 0]` (α 1), first node 1.
fn uv_field() -> [Node<'static>; 2] {
    [
        (1, "lux.field.coords@1", json!({ "output": 2 })),
        (2, "lux.conv.vec_to_color@1", json!({})),
    ]
}

fn f2t() -> Value {
    json!({ "width": TEX_W, "height": TEX_H })
}

/// `conv.project` params: bilinear at LOD 0, else the mip filter at `lod`.
fn proj(lod: f32) -> Value {
    if lod == 0.0 {
        json!({ "filter": "bilinear", "lod": 0.0 })
    } else {
        json!({ "filter": "mip", "lod": lod })
    }
}

const FIELD_UV: &str = "//! lux.node name=\"UV\"
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(ctx.uv.x, ctx.uv.y, 0.0, 0.0);
}
";

/// A Field shader evaluated per texel: `shader(uv) → field_to_tex → project` on the GPU equals
/// the built-in `coords(uv) → vec_to_color → field_to_tex → project` on the CPU (both compute
/// the texel's normalised position from the same texel table), at LOD 0 (bilinear) and through
/// the GPU mip chain (LOD 1.5); fused and unfused runs are bit-identical.
#[test]
fn field_shader_renders_into_a_texture() {
    let Some(devs) = devices("field_shader_renders_into_a_texture") else {
        return;
    };
    let dir = TempDir::new("shader-tex-field");
    let ty = shader_type_ref(FIELD_UV);
    for (c, lod) in [0.0f32, 1.5].into_iter().enumerate() {
        let gpu_p = project(
            dir.path(),
            &format!("gpu{c}"),
            &[
                (1, &ty, sp(FIELD_UV, json!({}))),
                (3, "lux.conv.field_to_tex@1", f2t()),
                (4, "lux.conv.project@1", proj(lod)),
                (5, "lux.struct.graph_output@1", json!({})),
            ],
            &[
                (1, "out", 3, "in"),
                (3, "out", 4, "in"),
                (4, "out", 5, "in"),
            ],
        );
        let [a, b] = uv_field();
        let cpu_p = project(
            dir.path(),
            &format!("cpu{c}"),
            &[
                a,
                b,
                (3, "lux.conv.field_to_tex@1", f2t()),
                (4, "lux.conv.project@1", proj(lod)),
                (5, "lux.struct.graph_output@1", json!({})),
            ],
            &[
                (1, "out", 2, "in"),
                (2, "out", 3, "in"),
                (3, "out", 4, "in"),
                (4, "out", 5, "in"),
            ],
        );
        let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_W, lod);
        let cpu = render(
            case_prepared("cpu", &cpu_p, FusionMode::On, None),
            FRAMES,
            |_, _| {},
        );
        for (target, ctx) in &devs {
            let mut runs = Vec::new();
            for fusion in [FusionMode::Off, FusionMode::On] {
                let name = format!("field shader → texture, LOD {lod}, {target} ({fusion:?})");
                let (p, plan) = gpu_case(&name, &gpu_p, fusion, ctx);
                if lod > 0.0 {
                    assert!(
                        plan.steps
                            .iter()
                            .any(|s| matches!(s, PlanStep::GenerateMips { .. })),
                        "{name}: {:?}",
                        plan.steps
                    );
                }
                let gpu = render(p, FRAMES, |_, _| {});
                assert_parity_with(&name, &cpu, &gpu, &tol);
                runs.push(gpu);
            }
            // Fusion must not change a shader's arithmetic (M1c-B1 §10.2).
            assert_eq!(
                runs[0], runs[1],
                "field shader → texture, LOD {lod}, {target}: fused != unfused"
            );
        }
    }
}

const FIELD_SAMPLE: &str = "//! lux.input src : texture
@group(1) @binding(0) var src: texture_2d<f32>;
fn field(ctx: LuxCtx) -> vec4<f32> {
    let s = lux_sample(src, ctx.uv);
    return vec4<f32>(s.r, s.g, s.b, 0.0);
}
";

/// A Field shader reading a texture input: `field_to_tex → shader(lux_sample(src, uv))` on the
/// GPU equals `field_to_tex → tex_as_field` on the CPU (`lux_sample` mirrors `sample_planes`,
/// M1c-B1 §4.3), unfused and fused into the downstream kernel (bit-identical).
#[test]
fn field_shader_samples_a_texture_input() {
    let Some(devs) = devices("field_shader_samples_a_texture_input") else {
        return;
    };
    let dir = TempDir::new("shader-tex-sample");
    let ty = shader_type_ref(FIELD_SAMPLE);
    let [a, b] = uv_field();
    let gpu_p = project(
        dir.path(),
        "gpu",
        &[
            a.clone(),
            b.clone(),
            (3, "lux.conv.field_to_tex@1", f2t()),
            (4, &ty, sp(FIELD_SAMPLE, json!({}))),
            (5, "lux.fx.brightness@1", json!({})),
            (6, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, "out", 2, "in"),
            (2, "out", 3, "in"),
            (3, "out", 4, "src"),
            (4, "out", 5, "in"),
            (5, "out", 6, "in"),
        ],
    );
    let cpu_p = project(
        dir.path(),
        "cpu",
        &[
            a,
            b,
            (3, "lux.conv.field_to_tex@1", f2t()),
            (4, "lux.field.tex_as_field@1", json!({})),
            (5, "lux.fx.brightness@1", json!({})),
            (6, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, "out", 2, "in"),
            (2, "out", 3, "in"),
            (3, "out", 4, "in"),
            (4, "out", 5, "in"),
            (5, "out", 6, "in"),
        ],
    );
    let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_W, 0.0);
    let cpu = render(
        case_prepared("cpu", &cpu_p, FusionMode::On, None),
        FRAMES,
        |_, _| {},
    );
    for (target, ctx) in &devs {
        let mut runs = Vec::new();
        for fusion in [FusionMode::Off, FusionMode::On] {
            let name = format!("field shader samples a texture, {target} ({fusion:?})");
            let (p, _) = gpu_case(&name, &gpu_p, fusion, ctx);
            let gpu = render(p, FRAMES, |_, _| {});
            assert_parity_with(&name, &cpu, &gpu, &tol);
            runs.push(gpu);
        }
        // Fusion must not change a shader's arithmetic (M1c-B1 §10.2).
        assert_eq!(
            runs[0], runs[1],
            "field shader samples a texture, {target}: fused != unfused"
        );
    }
}

/// Image shaders that copy their input: the manual bilinear helper, and the hardware sampler
/// through the user's own `sampler` global (mapped onto the input's sampler slot).
const IMAGE_COPY_MANUAL: &str = "//! lux.output out : texture size(64, 32)
//! lux.input src : texture
@group(1) @binding(0) var src: texture_2d<f32>;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    return lux_sample(src, uv);
}
";
const IMAGE_COPY_HW: &str = "//! lux.output out : texture size(64, 32)
//! lux.input src : texture
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var smp: sampler;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(src, smp, uv, 0.0);
}
";

/// An Image shader inside a texture chain: `field_to_tex → image(copy) → project(mip 1.5)` on
/// the GPU equals `field_to_tex → project(mip 1.5)` on the CPU. The Image pass samples level 0
/// at texel centres of a same-size texture: `uv = px · (1/size)` is exact for power-of-two
/// sizes, so `x = u·w − ½` is the texel index and both the manual helper and hardware bilinear
/// filtering return the stored texel (f16 → f32 → f16 is exact). The projected value then goes
/// through the Image texture's own GPU mip chain (`GenerateMips` after the pass), bounded by
/// `tex_tolerance` like the built-in texture path.
#[test]
fn image_shader_in_a_texture_chain() {
    let Some(devs) = devices("image_shader_in_a_texture_chain") else {
        return;
    };
    let dir = TempDir::new("shader-tex-image");
    let lod = 1.5;
    let [a, b] = uv_field();
    let cpu_p = project(
        dir.path(),
        "cpu",
        &[
            a.clone(),
            b.clone(),
            (3, "lux.conv.field_to_tex@1", f2t()),
            (5, "lux.conv.project@1", proj(lod)),
            (6, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, "out", 2, "in"),
            (2, "out", 3, "in"),
            (3, "out", 5, "in"),
            (5, "out", 6, "in"),
        ],
    );
    let cpu = render(
        case_prepared("cpu", &cpu_p, FusionMode::On, None),
        FRAMES,
        |_, _| {},
    );
    let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_W, lod);
    for (variant, src) in [("manual", IMAGE_COPY_MANUAL), ("hardware", IMAGE_COPY_HW)] {
        let ty = shader_type_ref(src);
        let gpu_p = project(
            dir.path(),
            &format!("gpu-{variant}"),
            &[
                a.clone(),
                b.clone(),
                (3, "lux.conv.field_to_tex@1", f2t()),
                (4, &ty, sp(src, json!({}))),
                (5, "lux.conv.project@1", proj(lod)),
                (6, "lux.struct.graph_output@1", json!({})),
            ],
            &[
                (1, "out", 2, "in"),
                (2, "out", 3, "in"),
                (3, "out", 4, "src"),
                (4, "out", 5, "in"),
                (5, "out", 6, "in"),
            ],
        );
        for (target, ctx) in &devs {
            for fusion in [FusionMode::Off, FusionMode::On] {
                let name =
                    format!("image shader ({variant}) in a texture chain, {target} ({fusion:?})");
                let (p, plan) = gpu_case(&name, &gpu_p, fusion, ctx);
                assert_eq!(p.show().graphs[0].shaders.len(), 1, "{name}");
                // The Image pass is followed by its texture's mip chain.
                let pass = plan
                    .steps
                    .iter()
                    .position(|s| matches!(s, PlanStep::GpuPass { .. }))
                    .unwrap_or_else(|| panic!("{name}: no Image pass: {:?}", plan.steps));
                assert!(
                    matches!(
                        plan.steps.get(pass + 1),
                        Some(PlanStep::GenerateMips { .. })
                    ),
                    "{name}: {:?}",
                    plan.steps
                );
                let gpu = render(p, FRAMES, |_, _| {});
                assert_parity_with(&name, &cpu, &gpu, &tol);
            }
        }
    }
}

const IMAGE_UV: &str = "//! lux.output out : texture size(64, 32)
//! lux.param blue : f32 = 0.25
struct Params { blue: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(uv.x, uv.y, params.blue, 1.0);
}
";

/// An Image shader's uv-linear output against its Rust twin: the twin texture is
/// `[u, v, blue, 1]` at texel centres (`CpuImage` + `field_to_tex`, exact for power-of-two
/// sizes), its mip chain is `CpuImage::build_mips` and each stage pixel samples it with
/// `sample_level` at its normalised stage XY — the CPU texture path the GPU path is bounded
/// against (`tex_tolerance`), at LOD 0 (bilinear) and 2.5 (mip).
#[test]
fn image_shader_matches_its_uv_twin() {
    let Some(devs) = devices("image_shader_matches_its_uv_twin") else {
        return;
    };
    let dir = TempDir::new("shader-tex-uv");
    let ty = shader_type_ref(IMAGE_UV);
    let blue = 0.375f32;
    let mut twin = CpuImage::new(TEX_W, TEX_H);
    twin.build_mips();
    field_to_tex(&mut twin, &mut |u, v| [u, v, blue, 1.0]);
    for (c, lod) in [0.0f32, 2.5].into_iter().enumerate() {
        let p = project(
            dir.path(),
            &format!("uv{c}"),
            &[
                (1, &ty, sp(IMAGE_UV, json!({ "blue": blue }))),
                (2, "lux.conv.project@1", proj(lod)),
                (3, "lux.struct.graph_output@1", json!({})),
            ],
            &[(1, "out", 2, "in"), (2, "out", 3, "in")],
        );
        let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_W, lod);
        for (target, ctx) in &devs {
            let name = format!("image uv twin, LOD {lod}, {target}");
            let (pr, _) = gpu_case(&name, &p, FusionMode::On, ctx);
            let table = pr.show().stage.table().clone();
            let (sx, sy) = (table.norm_span(0), table.norm_span(1));
            let want: Vec<[f32; 5]> = (0..table.len as usize)
                .map(|i| {
                    let pos = table.pos[i];
                    let s = twin.sample_level(norm_coord(pos[0], sx), norm_coord(pos[1], sy), lod);
                    [s[0], s[1], s[2], 0.0, s[3]]
                })
                .collect();
            let gpu = render(pr, FRAMES, |_, _| {});
            let want = vec![want; gpu.len()];
            assert_parity_with(&name, &want, &gpu, &tol);
        }
    }
}

/// Field shader sampling the uv Image at a per-pixel LOD and at UVs outside [0, 1]
/// (M1c-B1 audit): LODs vary across the lanes of one invocation group (`textureDimensions(t,
/// k)` with a non-uniform `k` is where lavapipe returned wrong level sizes for the built-in
/// texture prelude), and out-of-range UVs must clamp to the edge texels exactly as the CPU
/// sampler does.
const FIELD_SAMPLE_LOD: &str = "//! lux.input src : texture
@group(0) @binding(0) var src: texture_2d<f32>;
fn field(ctx: LuxCtx) -> vec4<f32> {
    let uv = ctx.uv * 3.0 - vec2<f32>(1.0);
    let lod = ctx.pos_norm.x * 7.0;
    let s = lux_sample_level(src, uv, lod);
    return vec4<f32>(s.r, s.g, s.b, 0.0);
}
";

#[test]
fn field_shader_samples_at_varying_lod_and_out_of_range_uv() {
    let Some(devs) = devices("field_shader_samples_at_varying_lod_and_out_of_range_uv") else {
        return;
    };
    let dir = TempDir::new("shader-tex-lod");
    let img = shader_type_ref(IMAGE_UV);
    let fld = shader_type_ref(FIELD_SAMPLE_LOD);
    let blue = 0.375f32;
    let mut twin = CpuImage::new(TEX_W, TEX_H);
    twin.build_mips();
    field_to_tex(&mut twin, &mut |u, v| [u, v, blue, 1.0]);
    let p = project(
        dir.path(),
        "lod",
        &[
            (1, &img, sp(IMAGE_UV, json!({ "blue": blue }))),
            (2, &fld, sp(FIELD_SAMPLE_LOD, json!({}))),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "src"), (2, "out", 3, "in")],
    );
    // The deepest level of a 64×32 texture is 6; LODs above it clamp (7 = beyond).
    let lod_max = 7.0;
    let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_W, lod_max);
    for (target, ctx) in &devs {
        for fusion in [FusionMode::Off, FusionMode::On] {
            let name = format!("varying LOD / out-of-range UV, {target} ({fusion:?})");
            let (pr, _) = gpu_case(&name, &p, fusion, ctx);
            let table = pr.show().stage.table().clone();
            let (sx, sy) = (table.norm_span(0), table.norm_span(1));
            let mut lods = Vec::new();
            let want: Vec<[f32; 5]> = (0..table.len as usize)
                .map(|i| {
                    let pos = table.pos[i];
                    let (nx, ny) = (norm_coord(pos[0], sx), norm_coord(pos[1], sy));
                    let (u, v) = (nx * 3.0 - 1.0, ny * 3.0 - 1.0);
                    let lod = nx * 7.0;
                    lods.push(lod);
                    let s = twin.sample_level(u, v, lod);
                    [s[0], s[1], s[2], 0.0, 1.0]
                })
                .collect();
            // Not vacuous: several distinct levels and clamped UVs are exercised.
            let distinct: std::collections::BTreeSet<u32> =
                lods.iter().map(|l| l.floor() as u32).collect();
            assert!(distinct.len() >= 4, "{name}: LODs {distinct:?}");
            let gpu = render(pr, 2, |_, _| {});
            let want = vec![want; gpu.len()];
            assert_parity_with(&name, &want, &gpu, &tol);
        }
    }
}

/// A Field shader reading per-pixel tables (`ctx.grid`, `ctx.prop_rand`: compile-time masks
/// over the stage's pixels) cannot be evaluated per texel; turning it into a texture is a
/// compile error at the node (`E0202`), not a silent CPU fallback or an out-of-range read.
const FIELD_GRID: &str = "fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(ctx.grid * 0.01, ctx.prop_rand, 0.0);
}
";

#[test]
fn texel_evaluation_of_a_pixel_table_shader_is_a_node_error() {
    let Some(ctx) = gpu_or_skip("texel_evaluation_of_a_pixel_table_shader_is_a_node_error") else {
        return;
    };
    let dir = TempDir::new("shader-tex-grid");
    let ty = shader_type_ref(FIELD_GRID);
    let p = project(
        dir.path(),
        "grid",
        &[
            (1, &ty, sp(FIELD_GRID, json!({}))),
            (2, "lux.conv.field_to_tex@1", f2t()),
            (3, "lux.conv.project@1", proj(0.0)),
            (4, "lux.struct.graph_output@1", json!({})),
        ],
        &[
            (1, "out", 2, "in"),
            (2, "out", 3, "in"),
            (3, "out", 4, "in"),
        ],
    );
    let mut opts = EngineOptions::new(&p);
    opts.play = true;
    let mut pr = prepare(&opts).unwrap();
    pr.compiler.reset();
    pr.compiler
        .set_gpu(Some(Arc::clone(&ctx)), Latency::Synchronous);
    pr.swap = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    let errors: Vec<_> = pr
        .show()
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| (d.code.to_string(), d.target.clone()))
        .collect();
    assert!(
        errors
            .iter()
            .any(|(c, t)| c == "E0202" && t.as_deref().is_some_and(|t| t.contains("/nodes/"))),
        "{errors:?}"
    );
    // Renders (black) without faults.
    let frames = render(pr, 2, |_, _| {});
    assert!(!frames[0].is_empty());
}
