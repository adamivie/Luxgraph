//! GPU mixer parity with the CPU reference (lavapipe in CI; skipped loudly without an adapter):
//! the 05 §5.5 blend goldens and a routed show (groups, pre/post sends, Max bus, scope, solo,
//! flash, fade to black) must match `MixerRt` to f16 precision.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::*;
use lux_core::id::{GraphId, InsertId};
use lux_core::rt::SlotState;
use lux_mixer::gpu::{InsertRecorder, MixerFrames};
use lux_mixer::model::{BusInputMode, Insert, MixerDoc, ScopeStage, Send, SendTap, TrackScope};
use lux_mixer::{MeterBlock, MixCx, MixerGpu, MixerRt, SourcePlanes, StageScopes, StripMeter};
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
        MixerGpu::new(gpu, Arc::clone(&program), pixels as u32, planes).expect("mixer gpu");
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

/// Two Add strips whose sum (8·10⁴) exceeds the f16 range: the GPU accumulator packs it
/// through the saturating helper (`lux_graph::wgsl::pack`, 65504) and the epilogue clamps it to
/// `FRAME_MAX`, exactly where the CPU mixer's f32 sum lands. An in-range pixel rides along.
#[test]
fn sums_beyond_the_f16_range_match_the_cpu() {
    let Some(gpu) = gpu_or_skip("sums_beyond_the_f16_range_match_the_cpu") else {
        return;
    };
    let mut top = content(2);
    top.mixer.blend = BlendMode::Add;
    let mut d = MixerDoc::default();
    for t in [content(1), top] {
        d.tracks.insert(t.id, t);
    }
    d.track_order = [tid(1), tid(2)].into_iter().collect();
    let mut h = Harness::new(&d, 2);
    let mut src = Sources::default();
    let big = 40000.0f32; // exact in f16
    src.set(
        h.lookup.clip_instance(tid(1), 0),
        &[[big, big, 0.25, big, 1.0], [0.5, 0.25, 0.125, 0.0, 1.0]],
    );
    src.set(
        h.lookup.clip_instance(tid(2), 0),
        &[[big, 0.5, big, big, 1.0], [0.25, 0.25, 0.25, 0.0, 1.0]],
    );
    let cx = MixCx::default();
    let cpu = h.run_with(&cx, &mut src);
    let slots = h.slots.clone();
    let got = gpu_frame(&gpu, &h, &src, &cx, &slots);
    assert_eq!(
        cpu[0][0].to_bits(),
        lux_graph::params::FRAME_MAX.to_bits(),
        "the CPU clamps the sum"
    );
    for k in 0..5 {
        assert_eq!(
            got[0][k].to_bits(),
            cpu[0][k].to_bits(),
            "channel {k}: cpu {:?} gpu {:?}",
            cpu[0],
            got[0]
        );
    }
    close(&cpu[1..], &got[1..], "in range");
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

/// Test effects the GPU can run without a graph: `Black` writes transparent black, `Dry`
/// copies its input (the strip frame the insert processes).
#[derive(Copy, Clone, Debug)]
enum TestFx {
    Black,
    Dry,
}

impl TestFx {
    fn cpu(self) -> Effect {
        match self {
            Self::Black => |_| [0.0; 5],
            Self::Dry => |p| p,
        }
    }
}

/// [`InsertRecorder`] running [`TestFx`] into each effect instance's exported frame.
struct TestInserts {
    /// instance → (effect, exported frame, input = the mixer frame the chain processes).
    fx: std::collections::HashMap<u32, (TestFx, SourcePlanes, SourcePlanes)>,
    recorded: Vec<u32>,
}

impl InsertRecorder for TestInserts {
    fn record_insert(&mut self, instance: u32, enc: &mut FrameEncoder<'_>) -> bool {
        let Some((fx, out, input)) = self.fx.get(&instance) else {
            return false;
        };
        self.recorded.push(instance);
        match fx {
            TestFx::Black => {
                enc.clear_buffer(&out.rgbw);
                enc.clear_buffer(&out.alpha);
            }
            TestFx::Dry => {
                enc.copy_buffer(&input.rgbw, &out.rgbw, out.rgbw.size());
                enc.copy_buffer(&input.alpha, &out.alpha, out.alpha.size());
            }
        }
        true
    }
}

/// Reads a GPU buffer back (test helper; blocking).
fn read_buffer(gpu: &GpuContext, src: &wgpu::Buffer) -> Vec<u8> {
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.readback"),
        size: src.size(),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = gpu
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_buffer_to_buffer(src, 0, &staging, 0, src.size());
    gpu.queue.submit([enc.finish()]);
    let slice = staging.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map"));
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let bytes = slice.get_mapped_range().expect("mapped").to_vec();
    staging.unmap();
    bytes
}

/// One GPU frame with insert effects; returns the master and the decoded meters.
fn gpu_frame_fx(
    gpu: &GpuContext,
    h: &Harness,
    src: &Sources,
    fx: &[(u32, TestFx)],
    slots: &[SlotState],
) -> (Vec<Px>, MeterBlock, Vec<u32>) {
    let program = Arc::clone(h.rt.program());
    let pixels = h.rt.pixels();
    let n_inst = src
        .frames
        .keys()
        .chain(fx.iter().map(|(i, _)| i))
        .max()
        .map_or(0, |m| *m as usize + 1);
    let keep: Vec<GpuFrame> = (0..n_inst)
        .map(|i| {
            let g = GpuFrame::new(&gpu.device, pixels as u32);
            if let Some(f) = src.frames.get(&(i as u32)) {
                g.upload(&gpu.queue, f);
            }
            g
        })
        .collect();
    let planes: Vec<Option<SourcePlanes>> =
        keep.iter().map(|g| Some(SourcePlanes::from(g))).collect();
    let frames = MixerFrames::new(&gpu.device, &program, pixels as u32);
    let mut rec = TestInserts {
        fx: fx
            .iter()
            .map(|&(i, f)| {
                let io = program.insert_io(i).expect("insert io");
                let input = SourcePlanes::from(frames.get(io).expect("io frame"));
                (i, (f, planes[i as usize].clone().expect("plane"), input))
            })
            .collect(),
        recorded: Vec::new(),
    };
    let mut mixer = MixerGpu::with_frames(gpu, Arc::clone(&program), pixels as u32, planes, frames)
        .expect("mixer gpu");
    let mut control = MixerRt::new(program, pixels);
    let cx = MixCx::default();
    control.update(&cx, slots);
    mixer.prepare(&gpu.queue, &control, slots);
    let mut enc = FrameEncoder::new(&gpu.device);
    mixer.record_with(&mut enc, &mut rec);
    enc.submit(&gpu.queue);
    let mut out = Frame::new(pixels);
    mixer
        .output()
        .expect("output")
        .download_blocking(&gpu.device, &gpu.queue, &mut out)
        .expect("download");
    let mut meters = MeterBlock::new(h.rt.program().strips.len());
    let bytes = read_buffer(gpu, mixer.meter_buffer().expect("meters on"));
    mixer.decode_meters(&bytes, &mut meters);
    (
        (0..pixels).map(|i| pixel(out.view(), i)).collect(),
        meters,
        rec.recorded,
    )
}

fn close_meter(cpu: &StripMeter, gpu: &StripMeter, ctx: &str) {
    // f16 planes (≤ 2^-11 relative per pixel) plus f32 summation: well inside 4e-3.
    let ok = |c: f32, g: f32| (c - g).abs() <= 4e-3 * (1.0 + c.abs());
    assert!(
        ok(cpu.mean, gpu.mean)
            && ok(cpu.peak, gpu.peak)
            && (0..3).all(|k| ok(cpu.color_avg[k], gpu.color_avg[k])),
        "{ctx}: cpu {cpu:?} gpu {gpu:?}"
    );
}

fn fx_insert(n: u128, mix: f32) -> Insert {
    Insert {
        id: InsertId::from_u128(0x1_0000 + n),
        name: "fx".into(),
        graph: GraphId::from_u128(0x2_0000 + n),
        bypass: false,
        mix,
    }
}

#[test]
fn inserts_and_meters_match_the_cpu_mixer() {
    let Some(gpu) = gpu_or_skip("inserts_and_meters_match_the_cpu_mixer") else {
        return;
    };
    let weights: Arc<[f32]> = (0..PIXELS).map(|i| (i % 7) as f32 / 6.0).collect();
    let ramp = Ramp(weights);
    let mut d = routed_doc(BlendMode::Screen);
    // Track 1: black at 25 % then the dry copy (a no-op) → ×0.75; group 10 (post-scope):
    // black at 50 %; bus 1: black fully wet but bypassed below; master: dry copy at 30 %.
    let t1 = d.tracks.get_mut(&tid(1)).expect("t1");
    t1.inserts.push_back(fx_insert(1, 0.25));
    t1.inserts.push_back(fx_insert(2, 1.0));
    d.tracks
        .get_mut(&tid(10))
        .expect("group")
        .inserts
        .push_back(fx_insert(3, 0.5));
    d.buses
        .get_mut(&bid(1))
        .expect("bus")
        .inserts
        .push_back(fx_insert(4, 1.0));
    d.master.inserts.push_back(fx_insert(5, 0.3));
    let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
    assert!(h.diagnostics.is_empty(), "{:?}", h.diagnostics);
    let fx: Vec<(u32, TestFx)> = [
        (1, TestFx::Black),
        (2, TestFx::Dry),
        (3, TestFx::Black),
        (4, TestFx::Black),
        (5, TestFx::Dry),
    ]
    .into_iter()
    .map(|(n, f)| (h.lookup.inserts[&InsertId::from_u128(0x1_0000 + n)], f))
    .collect();
    let mut src = routed_sources(&h);
    for (i, f) in &fx {
        src.effects.insert(*i, f.cpu());
    }
    let bypass = format!(
        "/buses/{}/inserts/{}/bypass",
        bid(1),
        InsertId::from_u128(0x1_0004)
    );
    for (step, bypassed) in [(0, false), (1, true)] {
        h.set(&bypass, f32::from(u8::from(bypassed)));
        src.inserts_run.clear();
        let cpu = h.run_with(&MixCx::default(), &mut src);
        let slots = h.slots.clone();
        let (got, meters, recorded) = gpu_frame_fx(&gpu, &h, &src, &fx, &slots);
        close(&cpu, &got, &format!("step {step}"));
        let mut cpu_run = src.inserts_run.clone();
        let mut gpu_run = recorded;
        cpu_run.sort_unstable();
        gpu_run.sort_unstable();
        assert_eq!(cpu_run, gpu_run, "step {step}: the same effects run");
        let want = h.rt.meters();
        assert!(want.master_post.mean > 0.0, "step {step}: the show is lit");
        for (s, (c, g)) in want.strips.iter().zip(meters.strips.iter()).enumerate() {
            close_meter(c, g, &format!("step {step} strip {s}"));
        }
        close_meter(&want.master_pre, &meters.master_pre, "master pre");
        close_meter(&want.master_post, &meters.master_post, "master post");
    }
}

/// One GPU frame's raw output planes and meter buffer, recorded with the kernel variants
/// (folded scope masks, fresh accumulators) on or off.
fn gpu_raw(
    gpu: &GpuContext,
    h: &Harness,
    src: &Sources,
    fx: &[(u32, TestFx)],
    slots: &[SlotState],
    variants: bool,
) -> [Vec<u8>; 3] {
    let program = Arc::clone(h.rt.program());
    let pixels = h.rt.pixels();
    let n_inst = src
        .frames
        .keys()
        .chain(fx.iter().map(|(i, _)| i))
        .max()
        .map_or(0, |m| *m as usize + 1);
    let keep: Vec<GpuFrame> = (0..n_inst)
        .map(|i| {
            let g = GpuFrame::new(&gpu.device, pixels as u32);
            if let Some(f) = src.frames.get(&(i as u32)) {
                g.upload(&gpu.queue, f);
            }
            g
        })
        .collect();
    let planes: Vec<Option<SourcePlanes>> =
        keep.iter().map(|g| Some(SourcePlanes::from(g))).collect();
    let frames = MixerFrames::new(&gpu.device, &program, pixels as u32);
    let mut rec = TestInserts {
        fx: fx
            .iter()
            .map(|&(i, f)| {
                let io = program.insert_io(i).expect("insert io");
                let input = SourcePlanes::from(frames.get(io).expect("io frame"));
                (i, (f, planes[i as usize].clone().expect("plane"), input))
            })
            .collect(),
        recorded: Vec::new(),
    };
    let mut mixer = MixerGpu::with_frames(gpu, Arc::clone(&program), pixels as u32, planes, frames)
        .expect("mixer gpu");
    mixer.set_kernel_variants(variants);
    let mut control = MixerRt::new(program, pixels);
    control.update(&MixCx::default(), slots);
    mixer.prepare(&gpu.queue, &control, slots);
    let mut enc = FrameEncoder::new(&gpu.device);
    mixer.record_with(&mut enc, &mut rec);
    enc.submit(&gpu.queue);
    let out = mixer.output().expect("output");
    [
        read_buffer(gpu, &out.rgbw),
        read_buffer(gpu, &out.alpha),
        mixer
            .meter_buffer()
            .map(|b| read_buffer(gpu, b))
            .unwrap_or_default(),
    ]
}

/// The folded scope masks (the strip frame's copy and mask pass replaced by masked reads) and
/// the fresh accumulators (no clear, read as transparent black) produce the reference path's
/// output and meters bit for bit.
#[test]
fn kernel_variants_match_the_reference_path_bit_for_bit() {
    let Some(gpu) = gpu_or_skip("kernel_variants_match_the_reference_path_bit_for_bit") else {
        return;
    };
    let weights: Arc<[f32]> = (0..PIXELS).map(|i| (i % 7) as f32 / 6.0 * 1.37).collect();
    let ramp = Ramp(weights);
    let same = |h: &Harness, src: &Sources, fx: &[(u32, TestFx)], ctx: &str| {
        let slots = h.slots.clone();
        let want = gpu_raw(&gpu, h, src, fx, &slots, false);
        let got = gpu_raw(&gpu, h, src, fx, &slots, true);
        for (k, name) in ["rgbw", "alpha", "meters"].iter().enumerate() {
            assert!(
                want[k] == got[k],
                "{ctx}: {name} differs from the reference path"
            );
        }
    };
    for mode in BlendMode::ALL {
        let d = routed_doc(mode);
        let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
        let mut src = routed_sources(&h);
        h.run_with(&MixCx::default(), &mut src);
        same(&h, &src, &[], &format!("{mode:?}"));
    }
    let d = routed_doc(BlendMode::Overlay);
    let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
    let mut src = routed_sources(&h);
    for path in [
        format!("/tracks/{}/mixer/solo", tid(2)),
        format!("/tracks/{}/flash", tid(3)),
        "/master/flash".to_owned(),
    ] {
        h.set(&path, 1.0);
        h.run_with(&MixCx::default(), &mut src);
        same(&h, &src, &[], &path);
    }
    // Inserts: a scope before them is not folded, the rest of the show still is.
    let mut d = routed_doc(BlendMode::Screen);
    d.tracks
        .get_mut(&tid(3))
        .expect("t3")
        .inserts
        .push_back(fx_insert(1, 0.5));
    d.tracks
        .get_mut(&tid(1))
        .expect("t1")
        .inserts
        .push_back(fx_insert(2, 0.25));
    let mut h = Harness::with_scopes(&d, PIXELS, Some(&ramp));
    let fx: Vec<(u32, TestFx)> = [(1, TestFx::Dry), (2, TestFx::Black)]
        .into_iter()
        .map(|(n, f)| (h.lookup.inserts[&InsertId::from_u128(0x1_0000 + n)], f))
        .collect();
    let mut src = routed_sources(&h);
    for (i, f) in &fx {
        src.effects.insert(*i, f.cpu());
    }
    h.run_with(&MixCx::default(), &mut src);
    same(&h, &src, &fx, "inserts");
}
