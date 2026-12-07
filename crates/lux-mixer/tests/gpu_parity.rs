//! GPU mixer parity with the CPU reference (lavapipe in CI; skipped loudly without an adapter):
//! the 05 §5.5 blend goldens and a routed show (groups, pre/post sends, Max bus, scope, solo,
//! flash, fade to black) must match `MixerRt` to f16 precision.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::*;
use lux_core::rt::SlotState;
use lux_mixer::model::{BusInputMode, MixerDoc, ScopeStage, Send, SendTap, TrackScope};
use lux_mixer::{MixCx, MixerGpu, MixerRt, StageScopes, SourcePlanes};
use lux_model::doc::stage::SelectionExpr;
use lux_render::blend::{GOLDEN_CASES, GOLDEN_DST, GOLDEN_OPACITY, GOLDEN_SRC};
use lux_render::gpu::frame::{f16_bits_to_f32, f32_to_f16_bits};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{FrameEncoder, GpuContext, GpuFrame, GpuRecorder};
use lux_render::{BlendMode, Frame};

/// Rounds colour to f16 (what the GPU planes store) so both sides start from the same input.
fn f16(p: Px) -> Px {
    let q = |x: f32| f16_bits_to_f32(f32_to_f16_bits(x));
    [q(p[0]), q(p[1]), q(p[2]), q(p[3]), p[4]]
}

/// Runs one frame of `h`'s program on the GPU with the same sources and slots.
fn gpu_frame(
    gpu: &GpuContext,
    h: &Harness,
    src: &Sources,
    cx: &MixCx,
    slots: &[SlotState],
) -> Vec<Px> {
    let program = Arc::clone(h.rt.program());
    let pixels = h.rt.pixels();
    let n_inst = src.frames.keys().max().map_or(0, |m| *m as usize + 1);
    let mut uploads = Vec::new();
    let mut planes = vec![None; n_inst];
    for (inst, f) in &src.frames {
        let g = GpuFrame::new(&gpu.device, pixels as u32);
        g.upload(&gpu.queue, f);
        planes[*inst as usize] = Some(SourcePlanes::from(&g));
        uploads.push(g);
    }
    let mut mixer =
        MixerGpu::new(&gpu.device, Arc::clone(&program), pixels as u32, planes).expect("mixer gpu");
    let mut control = MixerRt::new(program, pixels);
    control.update(cx, slots);
    mixer.prepare(&gpu.queue, &control, slots);
    let mut enc = FrameEncoder::new(&gpu.device);
    mixer.record(&mut enc);
    enc.submit(&gpu.queue);
    let mut out = Frame::new(pixels);
    mixer
        .output()
        .expect("output")
        .download_blocking(&gpu.device, &gpu.queue, &mut out)
        .expect("download");
    (0..pixels).map(|i| pixel(out.view(), i)).collect()
}

fn close(cpu: &[Px], gpu: &[Px], ctx: &str) {
    for (i, (c, g)) in cpu.iter().zip(gpu).enumerate() {
        for k in 0..5 {
            assert!(
                (c[k] - g[k]).abs() <= 4e-3 * (1.0 + c[k].abs()),
                "{ctx}: pixel {i} channel {k}: cpu {c:?} gpu {g:?}"
            );
        }
    }
}

#[test]
fn golden_blends_match_on_the_gpu() {
    let Some(gpu) = gpu_or_skip("golden_blends_match_on_the_gpu") else {
        return;
    };
    for (mode, want) in GOLDEN_CASES {
        let mut top = content(2);
        top.mixer.blend = mode;
        top.mixer.opacity = GOLDEN_OPACITY;
        let mut d = MixerDoc::default();
        for t in [content(1), top] {
            d.tracks.insert(t.id, t);
        }
        d.track_order = [tid(1), tid(2)].into_iter().collect();
        let h = Harness::new(&d, 1);
        let mut src = Sources::default();
        src.set(h.lookup.clip_instance(tid(1), 0), &[GOLDEN_DST]);
        src.set(h.lookup.clip_instance(tid(2), 0), &[GOLDEN_SRC]);
        let got = gpu_frame(&gpu, &h, &src, &MixCx::default(), &h.slots);
        close(&[want], &got, &format!("{mode:?}"));
    }
}

struct Ramp(Arc<[f32]>);

impl StageScopes for Ramp {
    fn mask(&self, _: &TrackScope) -> Result<Arc<[f32]>, lux_mixer::ScopeError> {
        Ok(Arc::clone(&self.0))
    }
}

const PIXELS: usize = 300;

fn routed_doc(mode: BlendMode) -> MixerDoc {
    let mut d = MixerDoc::default();
    let x = add_bus(&mut d, 1);
    let y = add_bus(&mut d, 2);
    d.buses.get_mut(&x).expect("x").input = BusInputMode::Max;
    d.buses.get_mut(&y).expect("y").mixer.blend = BlendMode::Screen;
    let mut a = content(1);
    a.mixer.blend = BlendMode::Normal;
    a.sends.insert(
        x,
        Send {
            amount: 0.7,
            tap: SendTap::Post,
            enabled: true,
        },
    );
    let mut b = content(2);
    b.mixer.blend = mode;
    b.mixer.opacity = 0.6;
    b.mixer.intensity = 1.5;
    b.sends.insert(
        y,
        Send {
            amount: 0.4,
            tap: SendTap::Pre,
            enabled: true,
        },
    );
    b.sends.insert(
        x,
        Send {
            amount: 0.9,
            tap: SendTap::Post,
            enabled: true,
        },
    );
    let mut c = content(3);
    c.mixer.blend = BlendMode::Multiply;
    c.scope = Some(TrackScope {
        selection: SelectionExpr::All,
        invert: false,
        feather_m: 0.0,
        canvas: None,
        stage: ScopeStage::PreInserts,
    });
    let mut g = group(10, &[2, 3]);
    g.mixer.blend = mode;
    g.mixer.opacity = 0.8;
    for t in [a, b, c, g] {
        d.tracks.insert(t.id, t);
    }
    d.track_order = [tid(1), tid(10)].into_iter().collect();
    d.master.fade_to_black.time_s = 1.0;
    d
}

fn routed_sources(h: &Harness) -> Sources {
    let mut src = Sources::default();
    for (t, seed) in [(1u128, 0.13f32), (2, 0.37), (3, 0.71)] {
        let px: Vec<Px> = (0..PIXELS)
            .map(|i| {
                let x = (i as f32 * 0.017 + seed).fract();
                let a = (i as f32 * 0.031 + seed * 2.0).fract();
                f16([x * 1.8 * a, (1.0 - x) * a, 0.5 * a, 0.2 * x * a, a])
            })
            .collect();
        src.set(h.lookup.clip_instance(tid(t), 0), &px);
    }
    src
}

#[test]
fn routed_show_matches_the_cpu_mixer() {
    let Some(gpu) = gpu_or_skip("routed_show_matches_the_cpu_mixer") else {
        return;
    };
    let weights: Arc<[f32]> = (0..PIXELS).map(|i| (i % 7) as f32 / 6.0).collect();
    let ramp = Ramp(weights);
    for mode in BlendMode::ALL {
        let d = routed_doc(mode);
        let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
        assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
        let mut src = routed_sources(&h);
        let cx = MixCx::default();
        let cpu = h.run_with(&cx, &mut src);
        let slots = h.slots.clone();
        close(
            &cpu,
            &gpu_frame(&gpu, &h, &src, &cx, &slots),
            &format!("{mode:?}"),
        );
    }
    // Solo, flash and fade to black (the control state comes from the CPU side).
    let d = routed_doc(BlendMode::Overlay);
    let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
    let mut src = routed_sources(&h);
    for (path, v) in [
        (format!("/tracks/{}/mixer/solo", tid(2)), 1.0),
        (format!("/tracks/{}/flash", tid(3)), 1.0),
        ("/master/flash".to_owned(), 1.0),
        ("/master/intensity".to_owned(), 0.7),
    ] {
        h.set(&path, v);
        let cx = MixCx::default();
        let cpu = h.run_with(&cx, &mut src);
        let slots = h.slots.clone();
        close(&cpu, &gpu_frame(&gpu, &h, &src, &cx, &slots), &path);
    }
}
