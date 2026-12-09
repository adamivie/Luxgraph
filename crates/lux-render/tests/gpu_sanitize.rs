//! The program output sanitize (02 §3.8) folded into the kernel that writes the output: a
//! generated kernel emitted with `EmitCx::sanitize_out` and its standalone `Sanitize` pass
//! dropped stores, bit for bit, what the same kernel followed by the standalone pass stores, for
//! colours the sanitize must change (NaN, ±inf, above `FRAME_MAX`, above the f16 range,
//! negative) and colours it must keep (f16 subnormals, ordinary values).
//!
//! GPU tests need an adapter: CI runs them on lavapipe with `LUX_REQUIRE_GPU=1`; elsewhere they
//! skip loudly.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_support;

use common::{G, compile_with, fixture};
use gpu_support::*;
use lux_core::Epoch;
use lux_graph::NodeRegistry;
use lux_graph::fusion::Domain;
use lux_graph::plan::{KernelIo, KernelOut, Lifetime, PlanStep, RenderPlan};
use lux_graph::wgsl::abi::IoBinding;
use lux_graph::wgsl::{EmitCx, EmitDomain, emit_program};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{
    FrameEncoder, FrameUniform, GpuRecorder, IoRef, PipelineCache, TransientArena,
};
use serde_json::json;
use std::sync::Arc;

/// `[ComposeParams, GpuKernel 0, Sanitize 0]` over one exported frame, kernel 0 writing it.
fn sanitize_plan() -> Arc<RenderPlan> {
    let p = plan(
        vec![
            PlanStep::ComposeParams,
            PlanStep::GpuKernel { kernel: 0 },
            PlanStep::Sanitize { res: 0 },
        ],
        vec![frame_res(Lifetime::Exported, 0)],
    );
    let mut p = Arc::try_unwrap(p).unwrap();
    p.kernel_io = vec![KernelIo {
        domain: Domain::Pixels,
        args: Box::new([]),
        out: KernelOut::Frame(0),
        members: Default::default(),
        prepare: Default::default(),
        state_node: None,
    }]
    .into_boxed_slice();
    Arc::new(p)
}

#[test]
fn sanitize_folded_into_the_output_kernel_is_bit_exact() {
    let Some(gpu) = gpu_or_skip("sanitize_folded_into_the_output_kernel_is_bit_exact") else {
        return;
    };
    let fx = fixture();
    let reg = NodeRegistry::builtin();
    let mut g = G::default();
    g.node(1, "gen.solid", json!({})).output(1, "out");
    let (ci, _) = compile_with(&fx, &g.build(), &reg);
    assert_eq!(ci.program.kernels.len(), 1);
    let vm = &ci.program.kernels[0];

    let plan = sanitize_plan();
    assert_eq!(plan.sanitize_writer(2), Some(0));
    let n = 777u32; // not a multiple of the workgroup
    let cols = columns(&gpu, n);
    let cache = PipelineCache::new();
    let arenas: Vec<TransientArena> = (0..2)
        .map(|_| TransientArena::try_build(&gpu.device, &plan.transient, 1, n).unwrap())
        .collect();
    let mut runs = Vec::new();
    for (fused, arena) in [false, true].into_iter().zip(&arenas) {
        let wk = emit_program(
            vm,
            &[],
            &EmitCx {
                domain: EmitDomain::Pixels,
                caps: &gpu.caps,
                canvas: None,
                sanitize_out: fused,
            },
        )
        .unwrap();
        assert_eq!(wk.sanitizes_output, fused);
        assert_eq!(wk.source.contains("lx_clean2"), fused);
        let refs: Vec<IoRef> = wk
            .io
            .iter()
            .map(|b| match b {
                IoBinding::FrameOut => IoRef::Res(0),
                other => panic!("gen.solid binds {other:?}"),
            })
            .collect();
        let k = compile(&gpu, &cache, &wk);
        runs.push(
            Build {
                gpu: &gpu,
                plan: Arc::clone(&plan),
                kernels: vec![bind(k, &wk, &refs)],
                pixels: n,
                columns: &cols,
                arena,
                exported: 0,
                control_regs: ci.program.control_regs,
                epoch: Epoch(1),
            }
            .run(),
        );
    }

    let f16_max_plus = 65520.0f32; // rounds to +inf in f16
    let values = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        1.0e6,
        -1.0e6,
        f32::MAX,
        65504.0,
        f16_max_plus,
        70.0,
        64.0,
        63.97,
        -1.0,
        -0.0,
        -1.0e-9, // rounds to -0 in f16
        1.0e-9,  // rounds to +0 in f16
        1.0e-6,  // f16 subnormal
        6.0e-8,  // smallest f16 subnormal
        0.3,
        1.0,
    ];
    let mut changed = 0usize;
    for (vi, &v) in values.iter().enumerate() {
        for rt in &mut runs {
            // Every uniform float: the solid's colour, whatever its slot.
            rt.uniforms_mut().fill(v);
            rt.set_frame(FrameUniform {
                t: vi as f32,
                ..FrameUniform::default()
            });
            let mut enc = FrameEncoder::new(&gpu.device);
            rt.record(&mut enc);
            enc.submit(&gpu.queue);
        }
        let frames: Vec<_> = arenas
            .iter()
            .map(|a| download(&gpu, a.exported(0).unwrap()))
            .collect();
        let (unfused, fused) = (frames[0].view(), frames[1].view());
        for (plane, (a, b)) in [
            (unfused.r, fused.r),
            (unfused.g, fused.g),
            (unfused.b, fused.b),
            (unfused.w, fused.w),
            (unfused.a, fused.a),
        ]
        .into_iter()
        .enumerate()
        {
            for i in 0..n as usize {
                assert_eq!(
                    a[i].to_bits(),
                    b[i].to_bits(),
                    "colour {v:e}: pixel {i} plane {plane}: standalone {} fused {}",
                    a[i],
                    b[i]
                );
                assert!(
                    a[i].is_finite() && (0.0..=64.0).contains(&a[i]),
                    "colour {v:e}: pixel {i} plane {plane} not sanitized: {}",
                    a[i]
                );
            }
        }
        // Where the CPU reference puts them (02 §3.8): non-finite → 0, beyond the range →
        // the nearest bound, including magnitudes beyond the f16 range (saturated by `lx_pack`,
        // never an indeterminate pack).
        let want = if !v.is_finite() {
            Some(0.0)
        } else if (64.0..1.0e18).contains(&v) {
            // (Every uniform holds `v`, so the colour may be a product of them: still ≥ 64, and
            // finite below 1e18.)
            Some(64.0)
        } else {
            None
        };
        if let Some(want) = want {
            assert_eq!(frames[1].view().r[0], want, "colour {v:e}");
        }
        if frames[0].view().r[0].to_bits() != v.to_bits() {
            changed += 1;
        }
    }
    // The comparison exercised the cleaning (not only clean colours).
    assert!(changed >= 7, "only {changed} colours needed sanitizing");
}
