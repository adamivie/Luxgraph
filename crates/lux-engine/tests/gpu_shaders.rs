//! WGSL shader nodes on the GPU (02 §10, row 02-21; M1c-B1 §10.2): Field, Pixel (own-pixel
//! and neighbour) and Image shaders through the engine's real Render tick, compared with Rust
//! twins under bounds derived from the WGSL accuracy table; fused == unfused bit-exactly; two
//! instances of one shader in one kernel; IR loop guards terminate; the GPU pipeline cache hits
//! on a directive-only edit; CPU shows report E0501 + W0503.
//!
//! Bounds. The master frame of a single-track project at full opacity and intensity is the
//! graph output (checked against the CPU oracle by `mixer_is_identity`). GPU frames are f16:
//! the kernel output, the mixer accumulator and the epilogue each materialize once, and WGSL
//! lets each f32 → f16 conversion round to either neighbour, so a value `v` that the shader
//! computes exactly is within `3·ulp16(v)` of its twin. Shader arithmetic used here is limited
//! to correctly rounded operations whose operands are exact on both sides (products by powers
//! of two, single products, hashes — exact by construction), so no further term is needed
//! unless stated.
//!
//! GPU tests need an adapter: CI runs them on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere
//! they skip loudly.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{TempDir, copy_dir, example_dir};
use gpu_parity::tex_tol::ulp16;
use gpu_parity::{render, tolerance};
use lux_engine::gpu_show::{GpuInstance, Latency};
use lux_engine::{EngineOptions, Prepared, prepare};
use lux_graph::caps::BackendKind;
use lux_graph::fusion::FusionMode;
use lux_graph::shader_node::shader_type_ref;
use lux_render::gpu::GpuContext;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_stage::PixelTable;
use serde_json::{Value, json};

const FRAMES: usize = 4;

/// One graph node: (index, type, params).
type Node<'a> = (usize, &'a str, Value);
/// One edge: (from, out port, to, in port).
type Edge<'a> = (usize, &'a str, usize, &'a str);

fn nid(i: usize) -> String {
    format!("01JSH00000000000000ND{i:05}")
}

/// A copy of the demo whose only track plays graph 1 = `nodes` / `edges` (opacity 1,
/// intensity 1, Add over black; master intensity 1).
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
        let id = format!("01JSH00000000000000ED{k:05}");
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
        "name": format!("shader {tag}"),
        "nodes": nm,
        "edges": em,
        "settings": { "seed": 3 }
    });
    std::fs::write(
        p.join("content/graphs/01JFG000000000000000GR0001.json"),
        serde_json::to_string_pretty(&graph).unwrap(),
    )
    .unwrap();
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

/// Prepares `project` (playing) on the CPU, or on `gpu` (synchronous downloads) with
/// `fusion`; on the GPU the show must be error-free and graph 1 must run as GPU kernels.
fn prepared(
    name: &str,
    project: &Path,
    fusion: FusionMode,
    gpu: Option<&Arc<GpuContext>>,
) -> Prepared {
    let mut opts = EngineOptions::new(project);
    opts.play = true;
    let mut p = prepare(&opts).unwrap();
    p.compiler.reset();
    p.compiler.set_fusion(fusion);
    if let Some(ctx) = gpu {
        p.compiler
            .set_gpu(Some(Arc::clone(ctx)), Latency::Synchronous);
        p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
        let errors: Vec<_> = p
            .show()
            .diagnostics
            .iter()
            .filter(|d| d.is_error() || d.code == lux_engine::gpu_show::codes::GPU_FALLBACK)
            .map(|d| format!("{}: {} {:?}", d.code, d.message, d.target))
            .collect();
        assert!(errors.is_empty(), "{name}: {errors:?}");
        assert_eq!(p.show().backend, BackendKind::Gpu, "{name}");
        let g = p.swap.gpu.as_ref().expect("GPU half");
        assert!(
            matches!(g.instances().first(), Some(GpuInstance::Kernels(_))),
            "{name}: graph 1 fell back to the CPU"
        );
    } else {
        p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    }
    p
}

fn table(p: &Prepared) -> Arc<PixelTable> {
    Arc::new(p.show().stage.table().clone())
}

/// Asserts `got` is within `tol(pixel, plane, want)` of `want` everywhere; returns the
/// worst |Δ|.
fn assert_close(
    name: &str,
    want: &[[f32; 5]],
    got: &[[f32; 5]],
    tol: impl Fn(usize, usize, f32) -> f32,
) -> f32 {
    assert_eq!(want.len(), got.len(), "{name}: pixel count");
    let mut worst = 0.0f32;
    let mut lit = 0;
    for (i, (w, g)) in want.iter().zip(got).enumerate() {
        for k in 0..5 {
            let d = (w[k] - g[k]).abs();
            worst = worst.max(d);
            assert!(
                d <= tol(i, k, w[k]),
                "{name}: pixel {i} plane {k}: want {} got {} (|Δ| = {d}, tol {})",
                w[k],
                g[k],
                tol(i, k, w[k])
            );
        }
        if w[..4].iter().any(|v| *v > 1e-3) {
            lit += 1;
        }
    }
    assert!(lit > 0, "{name}: vacuous comparison (all black)");
    eprintln!("{name}: worst |Δ| = {worst:e}");
    worst
}

/// The f16 materialization bound of an exactly computed value (module docs).
fn f16_bound(v: f32) -> f32 {
    3.0 * ulp16(v)
}

#[test]
fn mixer_is_identity() {
    let dir = TempDir::new("shader-identity");
    let c = [0.25f32, 0.5, 0.75];
    let p = project(
        dir.path(),
        "solid",
        &[
            (1, "lux.gen.solid@1", json!({ "color": c })),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let cpu = render(prepared("solid", &p, FusionMode::On, None), 1, |_, _| {});
    let want: Vec<[f32; 5]> = vec![[c[0], c[1], c[2], 0.0, 1.0]; cpu[0].len()];
    assert_close("mixer identity (CPU)", &want, &cpu[0], |_, _, v| {
        f16_bound(v)
    });
}

const FIELD: &str = "//! lux.node name=\"Twin field\"
//! lux.param gain : f32 = 0.75 range(0, 4)
//! lux.param mode : enum(a, b) = b
struct Params { gain: f32, mode: u32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    let h = lux_hash11(ctx.prop_index * 7u + params.mode);
    return vec4<f32>(ctx.pos_norm.x * params.gain, h, ctx.pixel_rand, 0.25 * ctx.uv.y);
}
";

fn field_twin(t: &PixelTable, gain: f32, mode: u32) -> Vec<[f32; 5]> {
    use lux_graph::shader::prelude_ref::hash11;
    let (sx, sy) = (t.norm_span(0), t.norm_span(1));
    (0..t.len as usize)
        .map(|i| {
            let p = t.pos[i];
            let nx = lux_stage::pixel_table::norm_coord(p[0], sx);
            let ny = lux_stage::pixel_table::norm_coord(p[1], sy);
            [
                nx * gain,
                hash11(t.topo[i][0] * 7 + mode),
                p[3],
                0.25 * ny,
                1.0,
            ]
        })
        .collect()
}

#[test]
fn field_shader_matches_its_twin_fused_and_unfused() {
    let Some(ctx) = gpu_or_skip("field_shader_matches_its_twin_fused_and_unfused") else {
        return;
    };
    let dir = TempDir::new("shader-field");
    let ty = shader_type_ref(FIELD);
    let p = project(
        dir.path(),
        "field",
        &[
            (1, &ty, sp(FIELD, json!({ "gain": 1.5 }))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let on = prepared("field on", &p, FusionMode::On, Some(&ctx));
    let want = field_twin(&table(&on), 1.5, 1);
    let fused = render(on, FRAMES, |_, _| {});
    let unfused = render(
        prepared("field off", &p, FusionMode::Off, Some(&ctx)),
        FRAMES,
        |_, _| {},
    );
    for f in 0..FRAMES {
        assert_close("field (fused)", &want, &fused[f], |_, _, v| f16_bound(v));
        assert_eq!(
            fused[f], unfused[f],
            "fusion changed the arithmetic (frame {f})"
        );
    }
}

/// M1c-C1 §6.6: a shader node inside an inline subgraph (as the palette creates it with
/// `add_shader_node` + `at`) is typed from its source after the expansion, builds on the
/// GPU and renders exactly what it renders at the top level.
#[test]
fn field_shader_inside_an_inline_subgraph_matches_its_twin() {
    let Some(ctx) = gpu_or_skip("field_shader_inside_an_inline_subgraph_matches_its_twin") else {
        return;
    };
    let dir = TempDir::new("shader-field-inline");
    let ty = shader_type_ref(FIELD);
    let inner = json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JSH00000000000000GR00901",
        "name": "Fill",
        "kind": "Library",
        "nodes": {
            nid(11): { "id": nid(11), "ty": ty, "params": sp(FIELD, json!({ "gain": 1.5 })) },
            nid(12): { "id": nid(12), "ty": "lux.struct.graph_output@1", "params": { "key": "out" } }
        },
        "edges": {
            "01JSH00000000000000ED00901": { "id": "01JSH00000000000000ED00901",
                "from": { "node": nid(11), "port": { "Out": "out" } },
                "to": { "node": nid(12), "port": { "In": "in" } } }
        }
    });
    let p = project(
        dir.path(),
        "field-inline",
        &[
            (1, "lux.struct.subgraph@1", json!({})),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    // The host carries its content inline (02 §4.3).
    let file = p.join("content/graphs/01JFG000000000000000GR0001.json");
    let mut graph: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    graph["nodes"][nid(1)]["subgraph"] = json!({ "Inline": inner });
    std::fs::write(&file, serde_json::to_string_pretty(&graph).unwrap()).unwrap();

    let on = prepared("field inline", &p, FusionMode::On, Some(&ctx));
    let want = field_twin(&table(&on), 1.5, 1);
    let got = render(on, FRAMES, |_, _| {});
    for frame in &got {
        assert_close("field (inline subgraph)", &want, frame, |_, _, v| {
            f16_bound(v)
        });
    }
}

/// Two instances of one shader with different params, fused into one kernel by a
/// crossfade (mix 0.5: `fma(b, 0.5, a · 0.5)` — both products exact, one rounding on both
/// sides).
#[test]
fn two_instances_share_a_kernel() {
    let Some(ctx) = gpu_or_skip("two_instances_share_a_kernel") else {
        return;
    };
    let dir = TempDir::new("shader-two");
    let ty = shader_type_ref(FIELD);
    let p = project(
        dir.path(),
        "two",
        &[
            (1, &ty, sp(FIELD, json!({ "gain": 0.5, "mode": "a" }))),
            (2, &ty, sp(FIELD, json!({ "gain": 2.0, "mode": "b" }))),
            (3, "lux.comp.crossfade@1", json!({ "mix": 0.5 })),
            (4, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 3, "a"), (2, "out", 3, "b"), (3, "out", 4, "in")],
    );
    let pr = prepared("two", &p, FusionMode::On, Some(&ctx));
    // One kernel calls both instances (distinct emission slots).
    let prog = &pr.show().graphs[0];
    let k = prog
        .kernels
        .iter()
        .find(|k| k.shader_calls.len() == 2)
        .expect("a kernel with both shader calls");
    assert_ne!(k.shader_calls[0].slot, k.shader_calls[1].slot);
    assert_ne!(k.shader_calls[0].param_base, k.shader_calls[1].param_base);
    let t = table(&pr);
    let a = field_twin(&t, 0.5, 0);
    let b = field_twin(&t, 2.0, 1);
    let want: Vec<[f32; 5]> = a
        .iter()
        .zip(&b)
        .map(|(x, y)| std::array::from_fn(|c| y[c].mul_add(0.5, x[c] * 0.5)))
        .collect();
    let got = render(pr, 1, |_, _| {});
    assert_close("two instances", &want, &got[0], |_, _, v| f16_bound(v));
}

/// Source graph for the Pixel tests: a gradient (rendered on the CPU as the oracle input).
fn gradient() -> Node<'static> {
    (1, "lux.gen.gradient@1", json!({}))
}

const PIXEL_OWN: &str = "//! lux.input src : frame
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    let k = i;
    return lux_load(src, k) * 0.5 + vec4<f32>(0.0, 0.0, 0.0, 0.25 * f32(i % 2u));
}
";

const PIXEL_NEIGHBOUR: &str = "//! lux.input src : frame
fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {
    return 0.5 * (lux_load(src, i - 1u) + lux_load(src, i + 1u));
}
";

/// The CPU master of the gradient alone, as RGBW.
fn gradient_oracle(dir: &Path) -> Vec<[f32; 5]> {
    let p = project(
        dir,
        "gradient",
        &[gradient(), (9, "lux.struct.graph_output@1", json!({}))],
        &[(1, "out", 9, "in")],
    );
    render(prepared("gradient", &p, FusionMode::On, None), 1, |_, _| {})
        .pop()
        .unwrap()
}

#[test]
fn pixel_shader_own_pixel_load_fuses() {
    let Some(ctx) = gpu_or_skip("pixel_shader_own_pixel_load_fuses") else {
        return;
    };
    let dir = TempDir::new("shader-pixel-own");
    let src = gradient_oracle(dir.path());
    let ty = shader_type_ref(PIXEL_OWN);
    let p = project(
        dir.path(),
        "own",
        &[
            gradient(),
            (2, &ty, sp(PIXEL_OWN, json!({}))),
            (9, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "src"), (2, "out", 9, "in")],
    );
    let pr = prepared("pixel own", &p, FusionMode::On, Some(&ctx));
    // Own-pixel loads keep the shader fusible: the gradient and the shader share a kernel.
    let prog = &pr.show().graphs[0];
    let k = prog
        .kernels
        .iter()
        .find(|k| !k.shader_calls.is_empty())
        .unwrap();
    assert!(!k.shader_calls[0].template.opaque);
    assert_eq!(prog.kernels.iter().filter(|k| k.usage.gpu_only).count(), 1);
    let got = render(pr, 1, |_, _| {});
    let want: Vec<[f32; 5]> = src
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let w = 0.25 * (i % 2) as f32;
            [0.5 * s[0], 0.5 * s[1], 0.5 * s[2], 0.5 * s[3] + w, 1.0]
        })
        .collect();
    // The source itself is within the CPU/GPU parity budget, halved by the shader.
    assert_close("pixel own", &want, &got[0], |i, k, v| {
        0.5 * tolerance(src[i][k.min(3)]) + f16_bound(v)
    });
}

#[test]
fn pixel_shader_neighbour_loads_are_opaque() {
    let Some(ctx) = gpu_or_skip("pixel_shader_neighbour_loads_are_opaque") else {
        return;
    };
    let dir = TempDir::new("shader-pixel-nb");
    let src = gradient_oracle(dir.path());
    let ty = shader_type_ref(PIXEL_NEIGHBOUR);
    let p = project(
        dir.path(),
        "nb",
        &[
            gradient(),
            (2, &ty, sp(PIXEL_NEIGHBOUR, json!({}))),
            (9, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "src"), (2, "out", 9, "in")],
    );
    let pr = prepared("pixel neighbour", &p, FusionMode::On, Some(&ctx));
    let prog = &pr.show().graphs[0];
    let k = prog
        .kernels
        .iter()
        .find(|k| !k.shader_calls.is_empty())
        .unwrap();
    assert!(k.shader_calls[0].template.opaque);
    assert_ne!(
        k.usage.neighbour_ports, 0,
        "the frame input is a neighbour read (M5)"
    );
    let got = render(pr, 1, |_, _| {});
    let n = src.len();
    let at = |j: Option<usize>| j.filter(|j| *j < n).map_or([0.0; 5], |j| src[j]);
    let want: Vec<[f32; 5]> = (0..n)
        .map(|i| {
            let (l, r) = (at(i.checked_sub(1)), at(Some(i + 1)));
            [0, 1, 2, 3, 4].map(|c| if c == 4 { 1.0 } else { 0.5 * (l[c] + r[c]) })
        })
        .collect();
    assert_close("pixel neighbour", &want, &got[0], |i, k, v| {
        let (l, r) = (at(i.checked_sub(1)), at(Some(i + 1)));
        let kk = k.min(3);
        0.5 * (tolerance(l[kk]) + tolerance(r[kk])) + f16_bound(v)
    });
}

const IMAGE: &str = "//! lux.output out : texture size(64, 32)
//! lux.param level : f32 = 0.5
struct Params { level: f32 }
@group(0) @binding(0) var<uniform> params: Params;
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(params.level, 0.25, 0.125, 1.0);
}
";

/// An Image shader rendered into a texture and projected onto the stage: a constant image, so
/// every bilinear tap is the same value and the sample is exact; the texture store is f16
/// (`+ ulp16`).
#[test]
fn image_shader_renders_a_texture() {
    let Some(ctx) = gpu_or_skip("image_shader_renders_a_texture") else {
        return;
    };
    let dir = TempDir::new("shader-image");
    let ty = shader_type_ref(IMAGE);
    let p = project(
        dir.path(),
        "image",
        &[
            (1, &ty, sp(IMAGE, json!({ "level": 0.625 }))),
            (2, "lux.conv.project@1", json!({})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in"), (2, "out", 3, "in")],
    );
    let pr = prepared("image", &p, FusionMode::On, Some(&ctx));
    assert_eq!(pr.show().graphs[0].shaders.len(), 1);
    let got = render(pr, FRAMES, |_, _| {});
    let n = got[0].len();
    let want = vec![[0.625, 0.25, 0.125, 0.0, 1.0]; n];
    for f in &got {
        assert_close("image", &want, f, |_, _, v| ulp16(v) + f16_bound(v));
    }
}

/// Renders a single Field shader `src` (output → graph output) on `ctx`.
fn render_field(ctx: &Arc<GpuContext>, dir: &Path, tag: &str, src: &str) -> Vec<[f32; 5]> {
    let ty = shader_type_ref(src);
    let p = project(
        dir,
        tag,
        &[
            (1, &ty, sp(src, json!({}))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    render(prepared(tag, &p, FusionMode::On, Some(ctx)), 1, |_, _| {})
        .pop()
        .unwrap()
}

/// IR loop guards (M1c-B1 §7.1). Every loop gets a counter, reset before the loop and checked
/// at the head of each pass through its body (a `for` loop's body starts with its condition
/// test, so a loop running `n` iterations makes `n + 1` passes); a pass beyond `loop_limit`
/// breaks. Each pass also spends one unit of the per-invocation `loop_budget` shared by all
/// loops; at 0 every loop breaks. The documented values:
///
/// * an infinite `loop {}` under `loop_limit = 100` (default budget) runs 100 iterations;
/// * the same under `loop_budget = 50` runs 50 (the budget trips first), leaving nothing for
///   the loops after it;
/// * nested `for` loops (outer unbounded, inner 10 iterations) under `loop_budget = 50`: an
///   outer iteration costs 1 + 11 passes, so 4 complete outer iterations spend 48 (b = 40);
///   the 5th outer pass spends 1 and the first inner pass the last unit (b = 41); the next
///   passes find the budget empty and break.
///
/// The counts are small integers (exact); the divisions by 1000 / 100 are correctly rounded
/// (WGSL: 2.5 ulp32 for `/`), then materialized as f16.
#[test]
fn loop_guards_terminate() {
    let Some(ctx) = gpu_or_skip("loop_guards_terminate") else {
        return;
    };
    let dir = TempDir::new("shader-loops");
    let tol = |_: usize, _: usize, v: f32| 2.5 * gpu_parity::tex_tol::ulp32(v) + f16_bound(v);
    let infinite = |directive: &str| {
        format!(
            "{directive}
fn field(ctx: LuxCtx) -> vec4<f32> {{
    var a = 0.0;
    loop {{ a += 1.0; }}
    var b = 0.0;
    for (var i = 0; i < 1000000; i++) {{
        for (var j = 0; j < 10; j++) {{ b += 1.0; }}
    }}
    return vec4<f32>(a / 1000.0, b / 100.0, 0.0, 0.0);
}}
"
        )
    };

    let got = render_field(
        &ctx,
        dir.path(),
        "limit",
        &infinite("//! lux.node loop_limit=100"),
    );
    // The nested loops run on the default budget (2^20): the outer loop stops at its limit
    // (100 iterations of 10 inner ones).
    let want = vec![[100.0 / 1000.0, 1000.0 / 100.0, 0.0, 0.0, 1.0]; got.len()];
    assert_close("loop limit", &want, &got, tol);

    let got = render_field(
        &ctx,
        dir.path(),
        "budget",
        &infinite("//! lux.node loop_limit=100 loop_budget=50"),
    );
    let want = vec![[50.0 / 1000.0, 0.0, 0.0, 0.0, 1.0]; got.len()];
    assert_close("loop budget", &want, &got, tol);

    let nested = "//! lux.node loop_limit=100 loop_budget=50
fn field(ctx: LuxCtx) -> vec4<f32> {
    var b = 0.0;
    for (var i = 0; i < 1000000; i++) {
        for (var j = 0; j < 10; j++) { b += 1.0; }
    }
    return vec4<f32>(b / 100.0, 0.0, 0.0, 0.0);
}
";
    let got = render_field(&ctx, dir.path(), "nested", nested);
    let want = vec![[41.0 / 100.0, 0.0, 0.0, 0.0, 1.0]; got.len()];
    assert_close("nested budget", &want, &got, tol);
}

/// CPU shows: the shader node is black with E0501, the show adds W0503 per instance.
#[test]
fn cpu_show_reports_e0501_and_w0503() {
    let dir = TempDir::new("shader-cpu");
    let ty = shader_type_ref(FIELD);
    let p = project(
        dir.path(),
        "cpu",
        &[
            (1, &ty, sp(FIELD, json!({}))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let pr = prepared("cpu", &p, FusionMode::On, None);
    assert_eq!(pr.show().backend, BackendKind::Cpu);
    let codes: Vec<&str> = pr.show().diagnostics.iter().map(|d| &*d.code).collect();
    assert!(codes.contains(&"E0501"), "{codes:?}");
    assert!(codes.contains(&"W0503"), "{codes:?}");
    let frames = render(pr, 1, |_, _| {});
    assert!(
        frames[0].iter().all(|px| px[..4].iter().all(|v| *v == 0.0)),
        "a CPU shader node renders black"
    );
}

/// The GPU pipeline cache keyed by WGSL text hits on a directive-only edit (02 §6.9 VERIFY,
/// M1c-B1 §2.2) and misses on a code edit.
#[test]
fn directive_only_edit_hits_the_pipeline_cache() {
    use lux_graph::compile::{CompileCx, GraphCompiler};
    use lux_graph::wgsl::{EmitCx, EmitDomain, emit_program};
    use lux_render::gpu::PipelineCache;
    let Some(ctx) = gpu_or_skip("directive_only_edit_hits_the_pipeline_cache") else {
        return;
    };
    let dir = TempDir::new("shader-cache");
    let p = project(dir.path(), "cache", &[], &[]);
    let pr = prepared("cache", &p, FusionMode::On, None);
    let stage = Arc::clone(&pr.show().stage);
    let doc_stage = pr.document.stage.clone();
    let reg = lux_graph::NodeRegistry::builtin();
    let caps = ctx.engine_caps(1, 1 << 30);
    let gpu_caps = caps.gpu.expect("GPU caps");
    let cache = PipelineCache::new();
    let compile_kernels = |src: &str| {
        let g: lux_graph::model::Graph = serde_json::from_value(json!({
            "schema": "luxgraph/graph@1.0.0",
            "id": "01JFG000000000000000GR0009",
            "name": "cache",
            "nodes": {
                nid(1): { "id": nid(1), "ty": shader_type_ref(src), "params": { "source": src } },
                nid(2): { "id": nid(2), "ty": "lux.struct.graph_output@1" }
            },
            "edges": { "01JSH00000000000000ED00001": {
                "id": "01JSH00000000000000ED00001",
                "from": { "node": nid(1), "port": { "Out": "out" } },
                "to": { "node": nid(2), "port": { "In": "in" } } } }
        }))
        .unwrap();
        let (reg, diags) = reg.with_shader_nodes(&g);
        assert!(diags.is_empty(), "{diags:?}");
        let cx = CompileCx {
            backend: BackendKind::Gpu,
            registry: &reg,
            stage: &stage,
            doc_stage: &doc_stage,
            render_hz: 60.0,
            fusion: FusionMode::On,
        };
        let mut b = lux_model::ParamTableBuilder::new();
        let owner = lux_graph::GraphOwner::Clip {
            track: lux_core::id::TrackId::from_u128(1),
            clip: lux_core::id::ClipId::from_u128(2),
            voice: 0,
        };
        let prefix = lux_model::ParamPath::new("/tracks/t/clips/c/graph").unwrap();
        let ci = GraphCompiler.compile(&g, owner, &prefix, &mut b, &cx);
        assert!(!ci.program.has_errors(), "{:?}", ci.program.diagnostics);
        for k in ci.program.kernels.iter() {
            let wk = emit_program(
                k,
                &[],
                &EmitCx {
                    domain: EmitDomain::Pixels,
                    caps: &gpu_caps,
                    canvas: None,
                    sanitize_out: false,
                },
            )
            .unwrap();
            cache.get_or_create(&ctx, &wk, &caps).unwrap();
        }
    };
    compile_kernels(FIELD);
    let s0 = cache.stats();
    compile_kernels(&FIELD.replace("range(0, 4)", "range(0, 8) label(\"Amount\")"));
    let s1 = cache.stats();
    assert_eq!(
        s1.misses, s0.misses,
        "directive-only edit recompiled a pipeline"
    );
    assert!(s1.hits > s0.hits);
    compile_kernels(&FIELD.replace("0.25 * ctx.uv.y", "0.5 * ctx.uv.y"));
    assert!(cache.stats().misses > s1.misses, "a code edit must miss");
}

/// The Rust prelude twins match the GPU helpers (hashes bit-exact; noise via `Op::Noise3`'s
/// shared implementation is covered by the catalogue parity suite).
#[test]
fn hash_helpers_are_bit_exact() {
    let Some(ctx) = gpu_or_skip("hash_helpers_are_bit_exact") else {
        return;
    };
    let src = "fn field(ctx: LuxCtx) -> vec4<f32> {
    let p = ctx.prop_index;
    let h = lux_hash33(vec3<u32>(p, 2u, 3u));
    return vec4<f32>(lux_hash21(vec2<u32>(p, 9u)), h.y, lux_hash31(vec3<u32>(1u, p, 5u)), 0.0);
}
";
    let dir = TempDir::new("shader-hash");
    let ty = shader_type_ref(src);
    let p = project(
        dir.path(),
        "hash",
        &[
            (1, &ty, sp(src, json!({}))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let pr = prepared("hash", &p, FusionMode::On, Some(&ctx));
    let t = table(&pr);
    use lux_graph::shader::prelude_ref::{hash21, hash31, hash33};
    let want: Vec<[f32; 5]> = (0..t.len as usize)
        .map(|i| {
            let p = t.topo[i][0];
            [
                hash21([p, 9]),
                hash33([p, 2, 3])[1],
                hash31([1, p, 5]),
                0.0,
                1.0,
            ]
        })
        .collect();
    let got = render(pr, 1, |_, _| {});
    assert_close("hashes", &want, &got[0], |_, _, v| f16_bound(v));
}

/// Device-loss suspects (M1c-B1 §7.2): a shader armed when the device is lost is suspect; the
/// next GPU build leaves it out (black, W0704 at the node) without a stale cache hit; after
/// `shader.enable` it renders again.
#[test]
fn device_loss_marks_armed_shaders_suspect_until_enabled() {
    use lux_engine::shader_guard::{ShaderGuard, gpu_shader_hashes};
    let Some(ctx) = gpu_or_skip("device_loss_marks_armed_shaders_suspect_until_enabled") else {
        return;
    };
    // A source of its own: the suspect set is process-global and other tests run in parallel.
    let src = "//! lux.node name=\"Suspect\"
fn field(ctx: LuxCtx) -> vec4<f32> {
    return vec4<f32>(0.5, 0.25, 0.0, 0.0);
}
";
    let dir = TempDir::new("shader-suspect");
    let ty = shader_type_ref(src);
    let p = project(
        dir.path(),
        "suspect",
        &[
            (1, &ty, sp(src, json!({}))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let node = format!("/graphs/01JFG000000000000000GR0001/nodes/{}", nid(1));
    let mut pr = prepared("suspect", &p, FusionMode::On, Some(&ctx));
    let mut guard = ShaderGuard::in_memory();
    let hashes = gpu_shader_hashes(pr.show());
    assert_eq!(hashes.len(), 1);
    let hash = *hashes.iter().next().unwrap();
    assert_eq!(guard.arm(hashes, std::time::Instant::now()), 1);
    assert_eq!(guard.on_device_lost(), 1);

    // The re-initialised GPU recompiles the same document: the shader is left out.
    let w0704 = |show: &lux_engine::show::CompiledShow| {
        show.diagnostics
            .iter()
            .filter(|d| d.code == "W0704" && d.target.as_deref() == Some(&*node))
            .count()
    };
    let suspect = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    assert_eq!(w0704(&suspect.show), 1, "{:?}", suspect.show.diagnostics);
    // shader.enable: the same compiler rebuilds it (the suspect generation is part of the
    // per-graph compile cache key, so the black build is not reused).
    assert!(guard.enable(&hash));
    let enabled = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    assert_eq!(w0704(&enabled.show), 0, "{:?}", enabled.show.diagnostics);
    // Pixels of both builds (each rendered from a fresh Render loop).
    let mut black_pr = prepared("suspect black", &p, FusionMode::On, Some(&ctx));
    guard_suspect(&mut guard, hash);
    black_pr.swap = black_pr
        .compiler
        .compile(&black_pr.document, black_pr.render_hz)
        .unwrap();
    assert_eq!(w0704(black_pr.show()), 1);
    let black = render(black_pr, 1, |_, _| {});
    assert!(
        black[0].iter().all(|px| px[..4].iter().all(|v| *v == 0.0)),
        "a suspect shader renders black"
    );
    assert!(guard.enable(&hash));
    let got = render(
        prepared("enabled", &p, FusionMode::On, Some(&ctx)),
        1,
        |_, _| {},
    );
    let want = vec![[0.5, 0.25, 0.0, 0.0, 1.0]; got[0].len()];
    assert_close("enabled", &want, &got[0], |_, _, v| f16_bound(v));
}

/// Arms `hash` and loses the device again (suspect).
fn guard_suspect(guard: &mut lux_engine::shader_guard::ShaderGuard, hash: [u8; 32]) {
    assert_eq!(guard.arm([hash], std::time::Instant::now()), 1);
    assert_eq!(guard.on_device_lost(), 1);
}

/// A shader whose GPU build is rejected (here an Image output wider than the adapter's
/// `max_texture_dimension_2d`, E0707, which reflection cannot know) leaves its instance on the
/// CPU fallback, where the GPU-only node is black: the build error is reported as an error at
/// the shader node with its own code (02 §10.4, M1c-B1 §6 step 4), never a silent black node.
#[test]
fn rejected_gpu_build_is_an_error_at_the_shader_node() {
    let Some(ctx) = gpu_or_skip("rejected_gpu_build_is_an_error_at_the_shader_node") else {
        return;
    };
    let too_wide = ctx.device.limits().max_texture_dimension_2d + 1;
    let src = format!(
        "//! lux.output out : texture size({too_wide}, 1)
fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {{
    return vec4<f32>(uv.x, 0.5, 0.0, 1.0);
}}
"
    );
    let dir = TempDir::new("shader-rejected");
    let ty = shader_type_ref(&src);
    let p = project(
        dir.path(),
        "rejected",
        &[
            (1, &ty, sp(&src, json!({}))),
            (2, "lux.conv.project@1", json!({})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in"), (2, "out", 3, "in")],
    );
    let mut opts = EngineOptions::new(&p);
    opts.play = true;
    let mut pr = prepare(&opts).unwrap();
    pr.compiler.reset();
    pr.compiler
        .set_gpu(Some(Arc::clone(&ctx)), Latency::Synchronous);
    pr.swap = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    assert_eq!(pr.show().backend, BackendKind::Gpu);
    let node = format!("/graphs/01JFG000000000000000GR0001/nodes/{}", nid(1));
    let at_node: Vec<_> = pr
        .show()
        .diagnostics
        .iter()
        .filter(|d| d.target.as_deref() == Some(&*node))
        .map(|d| (d.severity, d.code.to_string(), d.message.clone()))
        .collect();
    assert!(
        at_node
            .iter()
            .any(|(s, code, m)| *s == lux_core::diag::Severity::Error
                && code == "E0707"
                && m.contains("max_texture_dimension_2d")),
        "{at_node:?}"
    );
    let g = pr.swap.gpu.as_ref().expect("GPU half");
    assert!(matches!(g.instances().first(), Some(GpuInstance::Upload)));
    let frames = render(pr, 1, |_, _| {});
    assert!(
        frames[0].iter().all(|px| px[..4].iter().all(|v| *v == 0.0)),
        "the rejected shader renders black"
    );
}

/// The Image shader `IMAGE` with output `size` and constant colour `(level, 0.25, 0.125)`.
fn image_src(size: (u32, u32), level: f32) -> String {
    IMAGE
        .replace("size(64, 32)", &format!("size({}, {})", size.0, size.1))
        .replace(
            "params.level, 0.25",
            &format!("{level:?} * (params.level + 1.0 - params.level), 0.25"),
        )
}

/// Sets node 1 of graph 1 in `doc` to `src` (what `set_shader_source` does to the document),
/// with `extra` params.
fn set_shader(doc: &mut lux_model::Document, src: &str, extra: Value) {
    let gid: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let g = Arc::make_mut(doc.graphs.get_mut(&gid).unwrap());
    let node = g
        .nodes
        .get_mut(&nid(1).parse::<lux_core::id::NodeId>().unwrap())
        .unwrap();
    node.ty = lux_graph::model::NodeTypeRef(shader_type_ref(src).into());
    node.params = serde_json::from_value(sp(src, extra)).unwrap();
}

/// The diagnostics of `show` at node 1 of graph 1: `(severity, code, message)`.
fn at_node_1(
    show: &lux_engine::show::CompiledShow,
) -> Vec<(lux_core::diag::Severity, String, String)> {
    let node = format!("/graphs/01JFG000000000000000GR0001/nodes/{}", nid(1));
    show.diagnostics
        .iter()
        .filter(|d| d.target.as_deref() == Some(&*node))
        .map(|d| (d.severity, d.code.to_string(), d.message.clone()))
        .collect()
}

/// The colour of every pixel of `frame` is the Image shader constant `(level, 0.25, 0.125)`
/// (texture store and frame path in f16, as in `image_shader_renders_a_texture`).
fn assert_image_colour(name: &str, frame: &[[f32; 5]], level: f32) {
    let want = vec![[level, 0.25, 0.125, 0.0, 1.0]; frame.len()];
    assert_close(name, &want, frame, |_, _, v| ulp16(v) + f16_bound(v));
}

/// 02 §10.4, "the previous pipeline stays live until the new one validates": a hot reload to a
/// source naga accepts but the device rejects (an Image output wider than the adapter's
/// `max_texture_dimension_2d`, E0707) keeps the last good version running — the node is lit,
/// its instance stays on the GPU — with the rejection reported at the node, while the document
/// holds the new source. Undo (back to the running source) clears the error, redo rejects
/// again, a valid edit replaces the program, a rejected structural param edit (`width`) keeps
/// it, and a fresh compiler (the project reopened with the rejected source) has no last good
/// version: black with the error at the node.
#[test]
fn rejected_gpu_build_keeps_the_last_good_version_running() {
    use lux_engine::offline::Offline;
    let Some(ctx) = gpu_or_skip("rejected_gpu_build_keeps_the_last_good_version_running") else {
        return;
    };
    let max = ctx.device.limits().max_texture_dimension_2d;
    let good = image_src((64, 32), 0.625);
    let bad = image_src((max + 1, 1), 0.375);
    let other = image_src((32, 16), 0.25);
    let dir = TempDir::new("shader-last-good");
    let ty = shader_type_ref(&good);
    let p = project(
        dir.path(),
        "last-good",
        &[
            (1, &ty, sp(&good, json!({}))),
            (2, "lux.conv.project@1", json!({})),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in"), (2, "out", 3, "in")],
    );
    let mut pr = prepared("last-good", &p, FusionMode::On, Some(&ctx));
    let mut doc = pr.document.clone();
    let hz = pr.render_hz;
    let mut compiler = std::mem::replace(
        &mut pr.compiler,
        lux_engine::compile::ShowCompiler::new(
            lux_graph::NodeRegistry::builtin(),
            lux_ic::IcDb::builtin().unwrap(),
        ),
    );
    let gid: lux_core::id::GraphId = "01JFG000000000000000GR0001".parse().unwrap();
    let n1: lux_core::id::NodeId = nid(1).parse().unwrap();
    assert_eq!(
        compiler.shader_last_good().type_of(gid, n1),
        Some(ty.as_str()),
        "the running version is recorded"
    );
    let (mut off, _reader) = Offline::new(pr, 2).unwrap();
    let frame = |off: &mut Offline| -> Vec<[f32; 5]> {
        off.step();
        let m = off.master().expect("master frame");
        (0..m.r.len())
            .map(|k| [m.r[k], m.g[k], m.b[k], m.w[k], m.a[k]])
            .collect()
    };
    assert_image_colour("good", &frame(&mut off), 0.625);

    // Compiles `doc`, publishes the swap and returns the node's diagnostics and a frame.
    let publish = |off: &mut Offline,
                   compiler: &mut lux_engine::compile::ShowCompiler,
                   doc: &lux_model::Document,
                   name: &str| {
        let swap = compiler.compile(doc, hz).unwrap();
        assert_eq!(swap.show.backend, BackendKind::Gpu, "{name}");
        let g = swap.gpu.as_ref().expect("GPU half");
        assert!(
            matches!(g.instances().first(), Some(GpuInstance::Kernels(_))),
            "{name}: the shader instance left the GPU"
        );
        let diags = at_node_1(&swap.show);
        off.send_swap(swap).unwrap();
        let f = frame(off);
        (diags, f)
    };
    let rejected = |diags: &[(lux_core::diag::Severity, String, String)]| {
        diags.iter().any(|(s, code, m)| {
            *s == lux_core::diag::Severity::Error
                && code == "E0707"
                && m.starts_with(lux_engine::gpu_show::codes::SHADER_GPU_REJECTED_MSG)
                && m.contains("max_texture_dimension_2d")
                && m.contains("last good version keeps running")
        })
    };
    let no_errors = |diags: &[(lux_core::diag::Severity, String, String)]| {
        diags
            .iter()
            .all(|(s, ..)| *s != lux_core::diag::Severity::Error)
    };

    // The rejected hot reload: the document holds it, the last good version keeps running.
    set_shader(&mut doc, &bad, json!({}));
    let (diags, f) = publish(&mut off, &mut compiler, &doc, "rejected");
    assert!(rejected(&diags), "{diags:?}");
    assert_image_colour("rejected keeps the last good version", &f, 0.625);
    assert_image_colour("next frame", &frame(&mut off), 0.625);
    assert_eq!(
        compiler.shader_last_good().type_of(gid, n1),
        Some(ty.as_str())
    );

    // Undo: back to the running source, no error.
    set_shader(&mut doc, &good, json!({}));
    let (diags, f) = publish(&mut off, &mut compiler, &doc, "undo");
    assert!(no_errors(&diags), "{diags:?}");
    assert_image_colour("undo", &f, 0.625);

    // Redo: rejected again, still running the last good version.
    set_shader(&mut doc, &bad, json!({}));
    let (diags, f) = publish(&mut off, &mut compiler, &doc, "redo");
    assert!(rejected(&diags), "{diags:?}");
    assert_image_colour("redo", &f, 0.625);

    // A valid version replaces the program and becomes the last good one.
    set_shader(&mut doc, &other, json!({}));
    let (diags, f) = publish(&mut off, &mut compiler, &doc, "valid edit");
    assert!(no_errors(&diags), "{diags:?}");
    assert_image_colour("valid edit", &f, 0.25);
    let other_ty = shader_type_ref(&other);
    assert_eq!(
        compiler.shader_last_good().type_of(gid, n1),
        Some(other_ty.as_str())
    );

    // A structural param edit the device rejects (the Image `width` param) keeps it too.
    set_shader(&mut doc, &other, json!({ "width": max + 7 }));
    let (diags, f) = publish(&mut off, &mut compiler, &doc, "width");
    assert!(rejected(&diags), "{diags:?}");
    assert_image_colour("rejected width keeps the last good version", &f, 0.25);
    assert_eq!(off.node_faults(), 0);
    drop(off);

    // Reopened with the rejected source: no last good version exists, so the node is black
    // with the rejection at the node (the documented behaviour, RUNNING §13).
    set_shader(&mut doc, &bad, json!({}));
    let mut fresh = lux_engine::compile::ShowCompiler::new(
        lux_graph::NodeRegistry::builtin(),
        lux_ic::IcDb::builtin().unwrap(),
    );
    fresh.set_gpu(Some(Arc::clone(&ctx)), Latency::Synchronous);
    let swap = fresh.compile(&doc, hz).unwrap();
    let diags = at_node_1(&swap.show);
    assert!(
        diags
            .iter()
            .any(|(s, code, m)| *s == lux_core::diag::Severity::Error
                && code == "E0707"
                && m.contains("renders black until the source is fixed")),
        "{diags:?}"
    );
    assert!(matches!(
        swap.gpu.as_ref().expect("GPU half").instances().first(),
        Some(GpuInstance::Upload)
    ));
    assert!(fresh.shader_last_good().is_empty());
}

/// A shader that reads every `LuxCtx` field (M1c-B1 audit): `sel` picks which four fields reach
/// the output, but every variant reads all of them, so the ctx mask is complete. Values are
/// exact on both sides (attributes, CPU-computed tables, products by powers of two), so the
/// bound is the f16 materialization. Large integers are scaled by 1/64 to stay inside the
/// frame range [0, 64].
const ALL_CTX: &str = "//! lux.param sel : u32 = 0
struct Params { sel: u32 }
@group(0) @binding(0) var<uniform> params: Params;
fn field(ctx: LuxCtx) -> vec4<f32> {
    let k = 0.015625;
    let all = array<vec4<f32>, 6>(
        vec4<f32>(ctx.pos, ctx.pixel_rand),
        vec4<f32>(ctx.pos_norm, ctx.strand_u),
        vec4<f32>(ctx.uv, f32(ctx.strand_index) * k, f32(ctx.strand_len) * k),
        vec4<f32>(ctx.grid * k, ctx.grid_size * k),
        vec4<f32>(f32(ctx.prop_index) * k, ctx.prop_rand,
                  ctx.normal.x + ctx.normal.y + ctx.normal.z, 0.5),
        vec4<f32>(ctx.time, ctx.beat, ctx.dt, 0.25),
    );
    return all[min(params.sel, 5u)];
}
";

fn all_ctx_twin(t: &PixelTable, sel: u32) -> Vec<[f32; 5]> {
    use lux_graph::shader::prelude_ref::hash11;
    let k = 0.015625f32;
    let (sx, sy, sz) = (t.norm_span(0), t.norm_span(1), t.norm_span(2));
    let clamp = |v: f32| v.clamp(0.0, 64.0);
    (0..t.len as usize)
        .map(|i| {
            let p = t.pos[i];
            let topo = t.topo[i];
            let lens = t.lens(i);
            let n = [
                lux_stage::pixel_table::norm_coord(p[0], sx),
                lux_stage::pixel_table::norm_coord(p[1], sy),
                lux_stage::pixel_table::norm_coord(p[2], sz),
            ];
            let e = &t.emitters[t.identity[i].emitter as usize];
            let xy = t.native_xy[i];
            let v = match sel {
                0 => [p[0], p[1], p[2], p[3]],
                1 => [n[0], n[1], n[2], lens[3]],
                2 => [n[0], n[1], topo[3] as f32 * k, lens[2] * k],
                3 => [
                    xy[0] as f32 * k,
                    xy[1] as f32 * k,
                    e.native_w as f32 * k,
                    e.native_h as f32 * k,
                ],
                _ => [topo[0] as f32 * k, hash11(topo[0] ^ 0x9E37_79B9), 0.0, 0.5],
            };
            [clamp(v[0]), clamp(v[1]), clamp(v[2]), clamp(v[3]), 1.0]
        })
        .collect()
}

#[test]
fn every_ctx_field_matches_its_twin() {
    let Some(ctx) = gpu_or_skip("every_ctx_field_matches_its_twin") else {
        return;
    };
    let dir = TempDir::new("shader-all-ctx");
    let ty = shader_type_ref(ALL_CTX);
    let t = lux_graph::shader_node::reflect_source(ALL_CTX);
    let nt = t.node_type.expect("reflects");
    let tpl = nt.template.as_ref().unwrap();
    assert_eq!(
        tpl.ctx_mask,
        lux_graph::shader::CtxMask::ALL,
        "every field read"
    );
    assert!(t.diagnostics.iter().any(|d| d.code == "I0705"));
    for sel in 0..5u32 {
        let p = project(
            dir.path(),
            &format!("sel{sel}"),
            &[
                (1, &ty, sp(ALL_CTX, json!({ "sel": sel }))),
                (2, "lux.struct.graph_output@1", json!({})),
            ],
            &[(1, "out", 2, "in")],
        );
        for fusion in [FusionMode::On, FusionMode::Off] {
            let pr = prepared(&format!("ctx sel {sel}"), &p, fusion, Some(&ctx));
            let want = all_ctx_twin(&table(&pr), sel);
            let got = render(pr, 1, |_, _| {});
            assert_close(
                &format!("ctx sel {sel} ({fusion:?})"),
                &want,
                &got[0],
                |_, _, v| f16_bound(v),
            );
        }
    }
    // The clock: time advances by dt, beat stays in [0, 1024), dt is the tick period.
    let p = project(
        dir.path(),
        "clock",
        &[
            (1, &ty, sp(ALL_CTX, json!({ "sel": 5 }))),
            (2, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "in")],
    );
    let pr = prepared("ctx clock", &p, FusionMode::On, Some(&ctx));
    let frames = render(pr, 4, |_, _| {});
    for w in frames.windows(2) {
        let (a, b) = (w[0][0], w[1][0]);
        assert!(b[2] > 0.0, "dt > 0: {b:?}");
        assert!(
            (b[0] - a[0] - b[2]).abs() <= f16_bound(b[0]) + f16_bound(a[0]) + f16_bound(b[2]),
            "time advances by dt: {a:?} → {b:?}"
        );
        assert!(w[1].iter().all(|px| px[..4] == b[..4]), "uniform clock");
    }
}

/// Replaces the stage of project `p` with `props` (JSON prop list) and no controllers.
fn set_stage(p: &Path, props: Value, max_pixels: u32) {
    let ids: Vec<Value> = props
        .as_array()
        .unwrap()
        .iter()
        .map(|pr| json!({ "Prop": pr["id"] }))
        .collect();
    std::fs::write(
        p.join("stage/props.json"),
        serde_json::to_string_pretty(&json!({ "schema": "luxgraph/props@1.0.0", "props": props }))
            .unwrap(),
    )
    .unwrap();
    std::fs::write(
        p.join("stage/stage.json"),
        serde_json::to_string_pretty(&json!({
            "schema": "luxgraph/stage@1.0.0",
            "settings": { "max_pixels": max_pixels, "floor_y": 0.0 },
            "emitter_order": ids,
            "controller_order": []
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        p.join("stage/controllers.json"),
        r#"{ "schema": "luxgraph/controllers@1.0.0", "controllers": [] }"#,
    )
    .unwrap();
}

/// Degenerate and large stages under user shaders (M1c-B1 audit): an empty stage (no pixels:
/// the epoch is built for the CPU with a W01-GPU-BUILD note, by design) and a single-pixel strand (neighbour loads at both strand
/// ends read out of range → 0) render without faults; a 614 400-pixel matrix (9 600
/// workgroups per kernel, a frame binding of 4.9 MB) matches the twin everywhere.
#[test]
fn empty_single_pixel_and_large_stages() {
    let Some(ctx) = gpu_or_skip("empty_single_pixel_and_large_stages") else {
        return;
    };
    let dir = TempDir::new("shader-stages");
    let ty = shader_type_ref(FIELD);
    let nb_ty = shader_type_ref(PIXEL_NEIGHBOUR);
    let field_nodes = |gain: f64| {
        vec![
            (1, ty.as_str(), sp(FIELD, json!({ "gain": gain }))),
            (2, "lux.struct.graph_output@1", json!({})),
        ]
    };
    // Empty stage.
    let p = project(
        dir.path(),
        "empty",
        &field_nodes(1.0),
        &[(1, "out", 2, "in")],
    );
    set_stage(&p, json!([]), 100_000);
    let mut opts = EngineOptions::new(&p);
    opts.play = true;
    let mut pr = prepare(&opts).unwrap();
    pr.compiler.reset();
    pr.compiler
        .set_gpu(Some(Arc::clone(&ctx)), Latency::Synchronous);
    pr.swap = pr.compiler.compile(&pr.document, pr.render_hz).unwrap();
    // A stage without pixels has nothing to dispatch: the epoch is built for the CPU by
    // design, with a W01-GPU-BUILD note saying why, and no shader error.
    assert_eq!(pr.show().backend, BackendKind::Cpu);
    let d = &pr.show().diagnostics;
    assert!(
        d.len() == 1 && d[0].code == "W01-GPU-BUILD" && d[0].message.contains("no pixels"),
        "{d:?}"
    );
    let frames = render(pr, 3, |_, _| {});
    assert!(
        frames.iter().all(Vec::is_empty),
        "an empty stage has no pixels"
    );

    // One single-pixel line: both neighbours of pixel 0 are out of range.
    let p = project(
        dir.path(),
        "one",
        &[
            (1, "lux.gen.solid@1", json!({ "color": [0.5, 0.25, 0.125] })),
            (2, nb_ty.as_str(), sp(PIXEL_NEIGHBOUR, json!({}))),
            (3, "lux.struct.graph_output@1", json!({})),
        ],
        &[(1, "out", 2, "src"), (2, "out", 3, "in")],
    );
    set_stage(
        &p,
        json!([{ "id": "01JFG000000000000000PR0001", "name": "Dot",
                 "model": { "type": "Line", "nodes": 1, "length_m": 1.0 },
                 "color_model": "Rgb" }]),
        100_000,
    );
    let pr = prepared("single pixel", &p, FusionMode::On, Some(&ctx));
    assert_eq!(pr.show().stage.table().len, 1);
    let got = render(pr, 2, |_, _| {});
    for f in &got {
        assert_eq!(f.len(), 1);
        assert_eq!(
            f[0][..4],
            [0.0; 4],
            "out-of-range neighbours read 0: {:?}",
            f[0]
        );
        assert_eq!(f[0][4], 1.0);
    }

    // A large matrix.
    let p = project(
        dir.path(),
        "large",
        &field_nodes(1.5),
        &[(1, "out", 2, "in")],
    );
    set_stage(
        &p,
        json!([{ "id": "01JFG000000000000000PR0002", "name": "Wall",
                 "model": { "type": "Matrix",
                            "layout": { "strings": 600, "nodes_per_string": 1024,
                                        "strands_per_string": 1 },
                            "orientation": "Horizontal", "start": "BottomLeft",
                            "zigzag": true, "size_m": [10.24, 6.0] },
                 "color_model": "Rgb" }]),
        1_000_000,
    );
    let pr = prepared("large", &p, FusionMode::On, Some(&ctx));
    let t = table(&pr);
    assert_eq!(t.len, 614_400);
    let want = field_twin(&t, 1.5, 1);
    let got = render(pr, 1, |_, _| {});
    assert_close("large stage", &want, &got[0], |_, _, v| f16_bound(v));
}
