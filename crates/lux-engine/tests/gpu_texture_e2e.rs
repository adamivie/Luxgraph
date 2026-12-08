//! M1c-B1 GPU texture path and per-step CPU/GPU mixing, end to end through the engine's real
//! Render tick (§4, §10.2): texture graphs (`field_to_tex`, `project` bilinear and mip,
//! `tex_as_field`) and graphs with a CPU node (`gen.fire`) run on the GPU backend instead of the
//! `I01-GPU-FALLBACK` CPU fallback, and render like the CPU backend within the Precision
//! contract (`tex_tolerance`: the frame budget plus the `tex_tol` texture stages).
//!
//! Every texture case runs twice: on the shared device (`rgba16float` storage textures when the
//! adapter has them) and on a device built with `GpuOptions::no_storage_textures`, which forces
//! the packed-texel buffer + copy fallback of adapters without them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::path::Path;
use std::sync::{Arc, OnceLock};

use common::TempDir;
use gpu_parity::{
    assert_parity_with, case_prepared, chain_project, render, tex_tolerance, tolerance,
};
use lux_engine::Prepared;
use lux_engine::gpu_show::{GpuInstance, codes};
use lux_graph::caps::BackendKind;
use lux_graph::fusion::FusionMode;
use lux_graph::plan::PlanStep;
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{GpuContext, GpuOptions};
use serde_json::{Value, json};

/// Frames compared per case.
const FRAMES: usize = 8;
/// Default `field_to_tex` size (128 × 64): the widest texel coordinate of a sample.
const TEX_SIZE: u32 = 128;
/// Texel magnitude bound of the chains: `gen.gradient` / `gen.rainbow` colours are in [0, 1].
const TEX_MAX: f32 = 1.0;

/// The shared device plus one that pretends to lack `rgba16float` storage textures.
fn devices(test: &str) -> Option<Vec<(&'static str, Arc<GpuContext>)>> {
    let shared = gpu_or_skip(test)?;
    // The cap the compiler sees is the adapter's (VERIFY §7.4).
    let has = shared
        .adapter
        .get_texture_format_features(wgpu::TextureFormat::Rgba16Float)
        .allowed_usages
        .contains(wgpu::TextureUsages::STORAGE_BINDING);
    assert_eq!(shared.caps.storage_rgba16f, has);
    // One fallback device per test process, like the shared one (`testenv`): the tests of
    // this file run in parallel, and creating a device in each of them at the same time
    // multiplies driver start-up and concurrent device creation on software Vulkan.
    static FALLBACK: OnceLock<Result<Arc<GpuContext>, String>> = OnceLock::new();
    let fallback = FALLBACK
        .get_or_init(|| {
            GpuContext::new(&GpuOptions {
                no_storage_textures: true,
                ..GpuOptions::default().with_env()
            })
            .map_err(|e| e.to_string())
        })
        .clone()
        .unwrap_or_else(|e| panic!("{test}: second device: {e}"));
    assert!(!fallback.caps.storage_rgba16f);
    eprintln!("{test}: adapter rgba16float storage = {has}");
    let mut out = vec![("buffer+copy", fallback)];
    if has {
        out.insert(0, ("storage", shared));
    }
    Some(out)
}

/// The GPU runtime of graph 1 (instance 0); panics if it fell back to the CPU.
fn instance0(p: &Prepared, name: &str) -> Arc<lux_graph::plan::RenderPlan> {
    assert_eq!(p.show().backend, BackendKind::Gpu, "{name}");
    let g = p.swap.gpu.as_ref().expect("GPU half");
    match g.instances().first() {
        Some(GpuInstance::Kernels(rt)) => Arc::clone(&rt.plan),
        _ => panic!(
            "{name}: graph 1 fell back to the CPU: {:?}",
            p.show().diagnostics
        ),
    }
}

/// Renders `project` on the CPU and on `ctx` and asserts parity within `tol`; returns the GPU
/// frames and the GPU plan of graph 1.
fn case(
    ctx: &Arc<GpuContext>,
    name: &str,
    project: &Path,
    fusion: FusionMode,
    tol: &dyn Fn(f32) -> f32,
) -> (Vec<Vec<[f32; 5]>>, Arc<lux_graph::plan::RenderPlan>) {
    let gpu = case_prepared(name, project, fusion, Some(ctx));
    let plan = instance0(&gpu, name);
    let graph_fallbacks: Vec<_> = gpu
        .show()
        .diagnostics
        .iter()
        .filter(|d| {
            d.code == codes::GPU_FALLBACK
                && d.target
                    .as_deref()
                    .is_some_and(|t| t.ends_with("/graphs/01JFG000000000000000GR0001"))
        })
        .collect();
    assert!(graph_fallbacks.is_empty(), "{name}: {graph_fallbacks:?}");
    let cpu = render(
        case_prepared(name, project, fusion, None),
        FRAMES,
        |_, _| {},
    );
    let gpu = render(gpu, FRAMES, |_, _| {});
    assert_parity_with(name, &cpu, &gpu, tol);
    (gpu, plan)
}

fn project_params(filter: &'static str, lod: f32) -> impl Fn(&str) -> Value {
    move |ty: &str| {
        if ty == "lux.conv.project@1" {
            json!({ "filter": filter, "lod": lod })
        } else {
            json!({})
        }
    }
}

/// `gradient → field_to_tex → project` with the bilinear filter and the mip filter below,
/// between and past the texture's levels (128 × 64 has 8): the texel kernel, the GPU mip chain
/// and the sampling helpers match the CPU texture path within `tex_tolerance`, on both texel
/// targets, unfused and fused.
#[test]
fn project_bilinear_and_mip_match_cpu_on_both_texel_targets() {
    let Some(devs) = devices("project_bilinear_and_mip_match_cpu_on_both_texel_targets") else {
        return;
    };
    let dir = TempDir::new("gpu-tex-project");
    let chain = [
        "lux.gen.gradient@1",
        "lux.conv.field_to_tex@1",
        "lux.conv.project@1",
    ];
    for (c, (filter, lod)) in [
        ("bilinear", 0.0),
        ("mip", 0.0),
        ("mip", 1.5),
        ("mip", 3.0),
        ("mip", 12.0),
    ]
    .into_iter()
    .enumerate()
    {
        let project = chain_project(
            dir.path(),
            &format!("p{c}"),
            &chain,
            &project_params(filter, lod),
        );
        let levels = if filter == "mip" { lod.min(7.0) } else { 0.0 };
        for (target, ctx) in &devs {
            for fusion in [FusionMode::Off, FusionMode::On] {
                let name = format!("project {filter} lod {lod} on {target} ({fusion:?})");
                let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_SIZE, levels);
                let (_, plan) = case(ctx, &name, &project, fusion, &tol);
                assert!(
                    plan.steps
                        .iter()
                        .any(|s| matches!(s, PlanStep::GenerateMips { .. })),
                    "{name}: the texture keeps a GPU mip chain: {:?}",
                    plan.steps
                );
                assert!(plan.cpu_steps.iter().all(|c| !c), "{name}");
            }
        }
    }
}

/// `rainbow → field_to_tex → tex_as_field → brightness`: the sampled texture fuses into the
/// downstream kernel. Fused and unfused GPU runs each match the CPU, and so each other within
/// the sum of the two bounds.
#[test]
fn tex_as_field_fused_and_unfused_match_cpu_and_each_other() {
    let Some(devs) = devices("tex_as_field_fused_and_unfused_match_cpu_and_each_other") else {
        return;
    };
    let dir = TempDir::new("gpu-tex-field");
    let chain = [
        "lux.gen.rainbow@1",
        "lux.conv.field_to_tex@1",
        "lux.field.tex_as_field@1",
        "lux.fx.brightness@1",
    ];
    let project = chain_project(dir.path(), "taf", &chain, &|_| json!({}));
    let tol = |v: f32| tex_tolerance(v, TEX_MAX, TEX_SIZE, 0.0);
    for (target, ctx) in &devs {
        let (off, _) = case(
            ctx,
            &format!("tex_as_field on {target} (Off)"),
            &project,
            FusionMode::Off,
            &tol,
        );
        let (on, _) = case(
            ctx,
            &format!("tex_as_field on {target} (On)"),
            &project,
            FusionMode::On,
            &tol,
        );
        assert_parity_with(
            &format!("tex_as_field fused == unfused on {target}"),
            &off,
            &on,
            &|v| 2.0 * tol(v),
        );
    }
}

/// M1c-B1 §4.6 per-step mixing: `gen.fire` (a CPU-only node) stays on the CPU, its frame is
/// uploaded in the same tick (no latency: frame-exact parity) and the downstream kernel runs on
/// the GPU. The instance is a GPU instance; the CPU node is reported with a node-targeted
/// `I01-GPU-FALLBACK`, and no `W0502` is raised (no GPU → CPU edge).
#[test]
fn cpu_fire_node_uploads_into_gpu_kernels_without_latency() {
    let Some(ctx) = gpu_or_skip("cpu_fire_node_uploads_into_gpu_kernels_without_latency") else {
        return;
    };
    let dir = TempDir::new("gpu-mix-fire");
    for (c, chain) in [
        vec!["lux.gen.fire@1"],
        vec!["lux.gen.fire@1", "lux.fx.brightness@1"],
    ]
    .iter()
    .enumerate()
    {
        let project = chain_project(dir.path(), &format!("f{c}"), chain, &|_| json!({}));
        for fusion in [FusionMode::Off, FusionMode::On] {
            let name = format!("{chain:?} ({fusion:?})");
            let p = case_prepared(&name, &project, fusion, Some(&ctx));
            let diags = &p.show().diagnostics;
            assert!(
                diags.iter().any(|d| d.code == codes::GPU_FALLBACK
                    && d.target.as_deref().is_some_and(|t| t.contains("/nodes/"))),
                "{name}: the CPU node is reported: {diags:?}"
            );
            assert!(
                !diags.iter().any(|d| d.code == codes::GPU_CPU_LATENCY),
                "{name}: {diags:?}"
            );
            drop(p);
            let (_, plan) = case(&ctx, &name, &project, fusion, &tolerance);
            assert!(plan.cpu_steps.iter().any(|c| *c), "{name}");
            assert!(plan.latent.is_empty(), "{name}");
            assert!(
                plan.steps
                    .iter()
                    .any(|s| matches!(s, PlanStep::Upload { .. })),
                "{name}: {:?}",
                plan.steps
            );
        }
    }
}
