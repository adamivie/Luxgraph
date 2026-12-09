//! GPU colour path parity (04 §5.10): the kernels (`lux_color::gpu::COLOR_WGSL`, driven by
//! [`GpuColor`]) against the CPU reference ([`run_color_pass_with`]) on output bytes, for every
//! layout the planner emits (RGB orders, RGBW with extraction, fixed slots, 16-bit, Art-Net /
//! sACN universes with and without split pixels, DDP), colour profiles (calibration gains,
//! look gamma, receiver gamma, clip / preserve gamut), live brightness and white amount, and
//! the power limiter (proportional, priority, port fuses, zone, PSU and global caps, release
//! over frames, the attack of estimate-only PSUs) and the per-PSU power meters.
//!
//! Tolerance (04 §5.10): ±1 code on at most 0.1 % of the channels; every byte outside the
//! encoded pixels (headers, gaps, black templates) and the devices written must match exactly.
//! Skips without an adapter (`LUX_REQUIRE_GPU=1` makes a missing adapter fail; CI runs it on
//! lavapipe).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod gpu_parity;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use lux_color::LinearPlanes;
use lux_color::power::{LIMIT_CLASSES, LimiterState, PowerPlan};
use lux_core::id::{ControllerId, Id, PropId};
use lux_core::rt::PsuMeter;
use lux_core::rt::slot::SlotState;
use lux_core::time::Epoch;
use lux_engine::gpu_color::{GpuColor, adopt_power};
use lux_ic::{BitDepth, ColorOrder, Emitter, IcDb};
use lux_model::ParamTableBuilder;
use lux_model::doc::output::{
    BitDepthSel, Calibration, ColorProfile, ColorProfileRef, ControllerOutput, EncodeCurve,
    ExtractMode, ExtractionSettings, GamutMode, IcOverride, InjectionZone, LimitPolicy, LookCurve,
    PortOutput, PowerModel, Psu,
};
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};
use lux_output::frame::EncodedBuffers;
use lux_output::plan::{OutputPlan, PlanCx, compile_output_plan};
use lux_output::{ColorState, install_black, run_color_pass_with};
use lux_render::blend::Frame;
use lux_render::gpu::frame::{f16_bits_to_f32, f32_to_f16_bits, map_read_blocking};
use lux_render::gpu::testenv::gpu_or_skip;
use lux_render::gpu::{FrameEncoder, GpuContext, GpuFrame};
use lux_stage::{compile_patch, compile_pixel_table, prop_geometry};
use serde_json::json;

// ---------------------------------------------------------------------------------------------
// Stage fixtures

fn pid(n: u128) -> PropId {
    Id::from_u128(n)
}

fn cid(n: u128) -> ControllerId {
    Id::from_u128(1_000 + n)
}

fn line(n: u128, nodes: u32) -> Prop {
    Prop {
        id: pid(n),
        name: format!("p{n}"),
        model: PropModel::Line(LineParams {
            nodes,
            strings: 1,
            length_m: 1.0,
            spacing: Spacing::Centers,
        }),
        transform: Transform3 {
            translation: [0.0, n as f32, 0.0],
            ..Transform3::default()
        },
        parent: None,
        color_model: Default::default(),
        lights_per_node: 1,
        reverse: false,
        hidden_nodes: NodeRangeSet::default(),
        tags: Default::default(),
        enabled: true,
        notes: String::new(),
        locked: false,
        buffer_style: None,
    }
}

/// A pixel port driving prop `prop` with `ic`, configured by `f`.
fn port(index: u16, prop: u128, ic: &str, f: impl FnOnce(&mut Port)) -> Port {
    let mut p = Port {
        index,
        kind: PortKind::Pixel,
        addressing: PortAddressing::default(),
        ic: Some(ic.to_owned()),
        color_order: None,
        null_pixels_start: 0,
        null_pixels_end: 0,
        reverse: false,
        grouping: Default::default(),
        output: PortOutput::default(),
        max_pixels: None,
        runs: vec![PortRun::String {
            emitter: EmitterId::Prop(pid(prop)),
            string: 0,
            nodes: None,
            mirror: false,
            start: Default::default(),
        }],
    };
    f(&mut p);
    p
}

fn controller(n: u128, protocol: serde_json::Value, ports: Vec<Port>) -> Controller {
    Controller {
        id: cid(n),
        name: format!("c{n}"),
        transport: Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, u8::try_from(n % 250).unwrap() + 1)),
            port: None,
        },
        output: serde_json::from_value::<ControllerOutput>(json!({ "protocol": protocol }))
            .expect("controller output"),
        ports,
        enabled: true,
        tags: Default::default(),
        vendor: None,
    }
}

struct Fixture {
    plan: Arc<OutputPlan>,
    pixels: usize,
    slots: usize,
}

fn compile(props: Vec<Prop>, controllers: Vec<Controller>, power: Option<PowerModel>) -> Fixture {
    let mut stage = Stage::default();
    for p in props {
        stage.emitter_order.push_back(EmitterId::Prop(p.id));
        stage.props.insert(p.id, p);
    }
    for c in controllers {
        stage.controller_order.push_back(c.id);
        stage.controllers.insert(c.id, c);
    }
    if let Some(p) = power {
        stage.power = p;
    }
    let geometry: HashMap<_, _> = stage
        .props
        .values()
        .map(|p| {
            (
                EmitterId::Prop(p.id),
                Arc::new(prop_geometry(p).expect("geometry")),
            )
        })
        .collect();
    let (pixels, _) = compile_pixel_table(&stage, &geometry);
    let (patch, _) = compile_patch(&stage, &pixels, None);
    let ics = IcDb::builtin().expect("builtin ic db");
    let mut params = ParamTableBuilder::new();
    let cx = PlanCx::new(&ics, 40.0, Epoch(1));
    let plan = compile_output_plan(&stage, &patch, &pixels, &mut params, &cx);
    let errors: Vec<_> = plan
        .diagnostics
        .iter()
        .filter(|d| d.severity == lux_core::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "plan errors: {errors:?}");
    assert!(!plan.segments.is_empty(), "the plan encodes nothing");
    Fixture {
        plan: Arc::new(plan),
        pixels: pixels.len() as usize,
        slots: params.len().max(1),
    }
}

fn profile(f: impl FnOnce(&mut ColorProfile)) -> Option<ColorProfileRef> {
    let mut p = ColorProfile::default();
    f(&mut p);
    Some(ColorProfileRef::Inline(Box::new(p)))
}

// ---------------------------------------------------------------------------------------------
// Inputs

/// xorshift64*: deterministic inputs without a dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// A master frame with values the encoder treats differently: black, full, over-range,
/// negative, tiny, and uniform noise (premultiplied linear, f16-representable as the GPU
/// master stores it).
fn master(pixels: usize, seed: u64) -> Frame {
    let mut rng = Rng(seed | 1);
    let mut f = Frame::new(pixels);
    let v = f.view_mut();
    for i in 0..pixels {
        let mut px = [0.0f32; 4];
        for c in &mut px {
            *c = match rng.next() % 16 {
                0 => 0.0,
                1 => 1.0,
                2 => 1.0 + rng.unit() * 0.5,
                3 => -rng.unit() * 0.1,
                4 => rng.unit() * 1.0e-3,
                _ => rng.unit(),
            };
            *c = f16_bits_to_f32(f32_to_f16_bits(*c));
        }
        v.r[i] = px[0];
        v.g[i] = px[1];
        v.b[i] = px[2];
        v.w[i] = px[3];
        v.a[i] = 1.0;
    }
    f
}

/// Live slots (controller / port brightness, white amount) at varied values.
fn slots(n: usize, seed: u64) -> Vec<SlotState> {
    let mut rng = Rng(seed.wrapping_mul(31) | 1);
    (0..n)
        .map(|_| {
            let mut s = SlotState::with_doc([1.0; 4]);
            s.resolved[0] = match rng.next() % 4 {
                0 => 1.0,
                1 => 0.0,
                _ => rng.unit(),
            };
            s
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Runs

struct Run {
    arena: Vec<u8>,
    written: Vec<bool>,
    gains: Vec<f32>,
    meters: Vec<PsuMeter>,
}

/// The per-PSU meters (04 §6.5) of a limiter state.
fn meters_of(limiter: &LimiterState, power: &PowerPlan) -> Vec<PsuMeter> {
    let mut out = vec![PsuMeter::default(); power.psus.len()];
    let n = limiter.meters(power, &mut out);
    out.truncate(n);
    out
}

/// The CPU side of a run: the arena, the devices written and the limiter state.
fn cpu_run(plan: &OutputPlan, out: &EncodedBuffers, limiter: &LimiterState) -> Run {
    Run {
        arena: out.arena[..plan.arena_bytes as usize].to_vec(),
        written: out.written.to_vec(),
        gains: limiter.gains().to_vec(),
        meters: meters_of(limiter, &plan.power),
    }
}

/// The GPU side of a run: the arena and the limiter state (gains and sums) read back like the
/// engine reads them (`adopt_power`), the meters computed from them.
fn gpu_run(ctx: &GpuContext, plan: &OutputPlan, color: &GpuColor) -> Run {
    let (arena_buf, power_buf) = color.readback_sources();
    let arena = read_buffer(ctx, arena_buf, arena_buf.size());
    let mut limiter = LimiterState::new();
    let (gains, meters) = if color.estimates() {
        limiter.adopt(&plan.power);
        adopt_power(
            &read_buffer(ctx, power_buf, color.power_bytes()),
            &mut limiter,
        );
        (limiter.gains().to_vec(), meters_of(&limiter, &plan.power))
    } else {
        (Vec::new(), Vec::new())
    };
    Run {
        arena: arena[..plan.arena_bytes as usize].to_vec(),
        written: color.written().to_vec(),
        gains,
        meters,
    }
}

/// The CPU reference: `frames` consecutive colour passes over the same master.
fn cpu_runs(fx: &Fixture, frame: &Frame, slots: &[SlotState], dt: f32, frames: usize) -> Vec<Run> {
    let plan = &fx.plan;
    let m = frame.view();
    let planes = LinearPlanes {
        r: m.r,
        g: m.g,
        b: m.b,
        w: m.w,
    };
    let mut state = ColorState::new();
    let mut out = EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
    install_black(plan, &mut out);
    (0..frames)
        .map(|_| {
            run_color_pass_with(plan, planes, slots, &mut state, dt, &mut out);
            cpu_run(plan, &out, &state.limiter)
        })
        .collect()
}

fn read_buffer(ctx: &GpuContext, src: &wgpu::Buffer, bytes: u64) -> Vec<u8> {
    let staging = ctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test.readback"),
        size: bytes.max(4).next_multiple_of(4),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = ctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    enc.copy_buffer_to_buffer(src, 0, &staging, 0, staging.size().min(src.size()));
    ctx.queue.submit([enc.finish()]);
    map_read_blocking(&ctx.device, &staging).expect("readback")
}

/// The GPU colour path: `frames` consecutive recordings (one submit each) over the same
/// master, each read back.
fn gpu_runs(
    ctx: &Arc<GpuContext>,
    fx: &Fixture,
    frame: &Frame,
    slots: &[SlotState],
    dt: f32,
    frames: usize,
) -> Vec<Run> {
    let plan = &fx.plan;
    let gpu_frame = GpuFrame::new(&ctx.device, u32::try_from(fx.pixels).unwrap());
    gpu_frame.upload(&ctx.queue, frame);
    let mut color = GpuColor::build(ctx, plan, &gpu_frame).expect("GPU colour build");
    let mut limiter = LimiterState::new();
    limiter.adopt(&plan.power);
    (0..frames)
        .map(|_| {
            let mut enc = FrameEncoder::new(&ctx.device);
            color.record(&mut enc, &ctx.queue, slots, dt, &limiter);
            enc.submit(&ctx.queue);
            gpu_run(ctx, plan, &color)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Comparison

#[derive(Debug, Default)]
struct Tally {
    channels: u64,
    off_by_one: u64,
    worst_gain: f32,
}

/// Compares one frame: encoded channels within ±1 code, everything else exact.
fn compare(name: &str, plan: &OutputPlan, cpu: &Run, gpu: &Run, tally: &mut Tally) {
    assert_eq!(cpu.written, gpu.written, "{name}: devices written");
    assert_eq!(cpu.arena.len(), gpu.arena.len());
    let mut channel = vec![false; cpu.arena.len()];
    for seg in plan.segments.iter() {
        let prog = &plan.color_programs[usize::from(seg.color)];
        let bpp = usize::from(prog.layout.bytes_per_px);
        if bpp == 0 || usize::from(seg.dst_stride) < bpp {
            continue;
        }
        let width = match prog.layout.depth {
            BitDepth::B8 => 1,
            BitDepth::B16 => 2,
        };
        for k in 0..seg.count as usize {
            let at = seg.dst as usize + k * usize::from(seg.dst_stride);
            for (j, e) in prog.layout.emitters.iter().enumerate() {
                let o = at + j * width;
                if o + width > cpu.arena.len() {
                    continue;
                }
                channel[o..o + width].fill(true);
                let read = |a: &[u8]| {
                    if width == 2 {
                        i64::from(u16::from_be_bytes([a[o], a[o + 1]]))
                    } else {
                        i64::from(a[o])
                    }
                };
                let (c, g) = (read(&cpu.arena), read(&gpu.arena));
                let d = (c - g).abs();
                assert!(
                    d <= 1,
                    "{name}: segment at {} pixel {k} slot {j} ({e:?}): cpu {c} gpu {g}",
                    seg.dst
                );
                tally.channels += 1;
                tally.off_by_one += u64::from(d == 1);
            }
        }
    }
    for (i, (c, g)) in cpu.arena.iter().zip(&gpu.arena).enumerate() {
        if !channel[i] {
            assert_eq!(c, g, "{name}: non-pixel byte {i} differs");
        }
    }
    assert_eq!(cpu.gains.len(), gpu.gains.len(), "{name}: limiter cells");
    for (i, (c, g)) in cpu.gains.iter().zip(&gpu.gains).enumerate() {
        let d = (c - g).abs();
        tally.worst_gain = tally.worst_gain.max(d);
        assert!(
            d <= 1.0e-5,
            "{name}: gain of zone {} class {}: cpu {c} gpu {g}",
            i / LIMIT_CLASSES,
            i % LIMIT_CLASSES
        );
    }
    // The meters follow from the gains and the sums: the same PSUs, the same currents (the
    // sums are fixed-point, so only the gains' last bits differ).
    assert_eq!(cpu.meters.len(), gpu.meters.len(), "{name}: PSU meters");
    let close = |c: f32, g: f32| (c - g).abs() <= 1.0e-4 * c.abs().max(1.0);
    for (c, g) in cpu.meters.iter().zip(&gpu.meters) {
        assert_eq!(c.psu, g.psu, "{name}: meter order");
        assert!(
            close(c.est_a, g.est_a) && close(c.out_a, g.out_a) && close(c.est_w, g.est_w),
            "{name}: meter currents: cpu {c:?} gpu {g:?}"
        );
        assert!(
            (c.gain_min - g.gain_min).abs() <= 1.0e-5,
            "{name}: meter gain: cpu {c:?} gpu {g:?}"
        );
        assert_eq!(
            c.limiting, g.limiting,
            "{name}: meter limiting: cpu {c:?} gpu {g:?}"
        );
    }
}

/// 04 §5.10 tolerance over a whole test: off-by-one channels ≤ 0.1 %.
fn assert_tolerance(name: &str, tally: &Tally) {
    assert!(tally.channels > 0, "{name}: nothing compared");
    eprintln!(
        "{name}: {} channels, {} off by one code, worst gain |Δ| {:e}",
        tally.channels, tally.off_by_one, tally.worst_gain
    );
    assert!(
        tally.off_by_one * 1000 <= tally.channels,
        "{name}: {} of {} channels off by one code (> 0.1 %)",
        tally.off_by_one,
        tally.channels
    );
}

/// Runs `fx` on the CPU and the GPU over a few masters and live values, comparing every frame.
fn check(ctx: &Arc<GpuContext>, name: &str, fx: &Fixture, frames: usize, tally: &mut Tally) {
    for seed in 1..=3u64 {
        let frame = master(fx.pixels, seed * 7919);
        let slots = slots(fx.slots, seed);
        let dt = 1.0 / 40.0;
        let cpu = cpu_runs(fx, &frame, &slots, dt, frames);
        let gpu = gpu_runs(ctx, fx, &frame, &slots, dt, frames);
        for (f, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
            compare(
                &format!("{name} seed {seed} frame {f}"),
                &fx.plan,
                c,
                g,
                tally,
            );
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cases

#[test]
fn rgb_orders_and_protocol_layouts_match_the_cpu() {
    let Some(ctx) = gpu_or_skip("rgb_orders_and_protocol_layouts_match_the_cpu") else {
        return;
    };
    let orders = [
        ColorOrder::Rgb,
        ColorOrder::Rbg,
        ColorOrder::Grb,
        ColorOrder::Gbr,
        ColorOrder::Brg,
        ColorOrder::Bgr,
    ];
    let mut props = Vec::new();
    let mut ports = Vec::new();
    for (i, o) in orders.iter().enumerate() {
        let n = i as u128 + 1;
        props.push(line(n, 37 + 11 * i as u32));
        ports.push(port(i as u16, n, "ws2811", |p| {
            p.color_order = Some(o.clone());
            p.reverse = i % 2 == 1;
        }));
    }
    let mut tally = Tally::default();
    // DDP (one stream), Art-Net and sACN with universe boundaries inside and between pixels.
    let protocols = [
        json!({ "type": "Ddp" }),
        json!({ "type": "ArtNet" }),
        json!({ "type": "ArtNet", "layout": { "channels_per_universe": 100, "split_pixels": true } }),
        json!({ "type": "ArtNet", "layout": { "channels_per_universe": 100, "split_pixels": false } }),
        json!({ "type": "Sacn", "layout": { "channels_per_universe": 509, "split_pixels": true, "port_alignment": "continue" } }),
        json!({ "type": "Sacn", "layout": { "always_full_universe": true } }),
    ];
    for (k, proto) in protocols.iter().enumerate() {
        let fx = compile(
            props.clone(),
            vec![controller(k as u128, proto.clone(), ports.clone())],
            None,
        );
        check(&ctx, &format!("rgb {proto}"), &fx, 1, &mut tally);
    }
    assert_tolerance("rgb orders and protocol layouts", &tally);
}

#[test]
fn rgbw_extraction_fixed_slots_and_sixteen_bit_match_the_cpu() {
    let Some(ctx) = gpu_or_skip("rgbw_extraction_fixed_slots_and_sixteen_bit_match_the_cpu") else {
        return;
    };
    let props: Vec<_> = (1..=6).map(|n| line(n, 29 + 13 * n as u32)).collect();
    let extract = |mode: ExtractMode, amount: f32| {
        profile(|p| {
            p.extraction = ExtractionSettings {
                mode,
                amount,
                order: Default::default(),
            };
        })
    };
    let ports = vec![
        // RGBW with the controller default profile (live white amount).
        port(0, 1, "sk6812_rgbw", |_| {}),
        port(1, 2, "generic_rgbw8", |p| {
            p.output.color = extract(ExtractMode::Boost, 0.6);
        }),
        port(2, 3, "generic_rgbw8", |p| {
            p.output.color = extract(ExtractMode::Off, 1.0);
            p.output.bit_depth = BitDepthSel::B16;
        }),
        // Fixed slots between and after the colour slots.
        port(3, 4, "generic_rgb8", |p| {
            let wire: Vec<Emitter> = [
                Emitter::G,
                Emitter::Fixed(200),
                Emitter::R,
                Emitter::B,
                Emitter::Fixed(0),
            ]
            .into_iter()
            .collect();
            p.output.ic_override = Some(IcOverride {
                // The IC's emitters are the colour ones; fixed levels live in the order.
                emitters: Some(
                    wire.iter()
                        .copied()
                        .filter(|e| !matches!(e, Emitter::Fixed(_)))
                        .collect(),
                ),
                color_order: Some(ColorOrder::Custom(wire.iter().copied().collect())),
                ..IcOverride::default()
            });
        }),
        // 16-bit RGB with fixed slot (`v · 257`).
        port(4, 5, "ws2812b", |p| {
            p.output.bit_depth = BitDepthSel::B16;
            let wire: Vec<Emitter> = [Emitter::R, Emitter::G, Emitter::B, Emitter::Fixed(17)]
                .into_iter()
                .collect();
            p.output.ic_override = Some(IcOverride {
                // The IC's emitters are the colour ones; fixed levels live in the order.
                emitters: Some(
                    wire.iter()
                        .copied()
                        .filter(|e| !matches!(e, Emitter::Fixed(_)))
                        .collect(),
                ),
                color_order: Some(ColorOrder::Custom(wire.iter().copied().collect())),
                ..IcOverride::default()
            });
        }),
        port(5, 6, "sk6812_rgbw", |p| {
            p.output.bit_depth = BitDepthSel::B16;
            p.output.color = extract(ExtractMode::Accurate, 0.35);
        }),
    ];
    let mut tally = Tally::default();
    for (k, proto) in [
        json!({ "type": "Ddp" }),
        json!({ "type": "ArtNet", "layout": { "channels_per_universe": 510, "split_pixels": true } }),
        json!({ "type": "Sacn" }),
    ]
    .iter()
    .enumerate()
    {
        let fx = compile(
            props.clone(),
            vec![controller(10 + k as u128, proto.clone(), ports.clone())],
            None,
        );
        check(&ctx, &format!("rgbw/16-bit {proto}"), &fx, 1, &mut tally);
    }
    assert_tolerance("rgbw, fixed slots and 16-bit", &tally);
}

#[test]
fn colour_profiles_match_the_cpu() {
    let Some(ctx) = gpu_or_skip("colour_profiles_match_the_cpu") else {
        return;
    };
    let profiles = [
        profile(|_| {}),
        profile(|p| p.gamut = GamutMode::Clip),
        profile(|p| p.look = LookCurve::Gamma(2.2)),
        profile(|p| p.encode = EncodeCurve::ReceiverGamma(2.6)),
        profile(|p| {
            p.calibration = Calibration::Gains {
                r: 0.9,
                g: 0.75,
                b: 1.0,
            };
            p.look = LookCurve::Gamma(1.8);
            p.encode = EncodeCurve::ReceiverGamma(2.2);
        }),
        profile(|p| {
            p.gamut = GamutMode::Clip;
            p.calibration = Calibration::Gains {
                r: 1.0,
                g: 0.5,
                b: 0.8,
            };
            p.bit_depth = BitDepthSel::B16;
            p.encode = EncodeCurve::ReceiverGamma(2.8);
        }),
    ];
    let mut props = Vec::new();
    let mut ports = Vec::new();
    for (i, prof) in profiles.iter().enumerate() {
        let n = i as u128 + 1;
        props.push(line(n, 41));
        props.push(line(n + 20, 23));
        ports.push(port(2 * i as u16, n, "ws2811", |p| {
            p.output.color = prof.clone();
            p.output.brightness = 0.8;
        }));
        ports.push(port(2 * i as u16 + 1, n + 20, "sk6812_rgbw", |p| {
            p.output.color = prof.clone();
        }));
    }
    let fx = compile(
        props,
        vec![controller(30, json!({ "type": "Ddp" }), ports)],
        None,
    );
    let mut tally = Tally::default();
    check(&ctx, "profiles", &fx, 1, &mut tally);
    assert_tolerance("colour profiles", &tally);
}

fn power_model(
    policy: LimitPolicy,
    global_cap_a: Option<f32>,
    psu_enabled: [bool; 2],
) -> PowerModel {
    let psu = |n: u128, rated_a: f32, enabled: bool| Psu {
        id: Id::from_u128(5_000 + n),
        name: format!("psu{n}"),
        voltage_v: 5.0,
        rated_a,
        derate: 0.8,
        policy: None,
        enabled,
    };
    let zone = |n: u128, psu: u128, max_a: Option<f32>| InjectionZone {
        id: Id::from_u128(6_000 + n),
        name: format!("zone{n}"),
        psu: Id::from_u128(5_000 + psu),
        max_a,
    };
    PowerModel {
        psus: vec![psu(1, 2.0, psu_enabled[0]), psu(2, 1.5, psu_enabled[1])],
        zones: vec![
            zone(1, 1, Some(0.8)),
            zone(2, 1, None),
            zone(3, 2, Some(3.0)),
            zone(4, 2, Some(0.3)),
        ],
        global_cap_a,
        policy_default: policy,
        attack_ms: 0.0,
        release_ms: 120.0,
    }
}

fn power_fixture(model: PowerModel) -> Fixture {
    power_fixture_with(model, true)
}

/// Six zoned ports, two of them fused (port fuses under a zone), and an unzoned port; with
/// `zoneless_fuse`, one more port limited by its fuse alone (always applied: the plan limits
/// even when every PSU is estimate-only).
fn power_fixture_with(model: PowerModel, zoneless_fuse: bool) -> Fixture {
    let props: Vec<_> = (1..=9).map(|n| line(n, 60 + 7 * n as u32)).collect();
    let zone = |n: u128| Some(Id::from_u128(6_000 + n));
    let ports = vec![
        port(0, 1, "ws2811", |p| {
            p.output.zone = zone(1);
            p.output.priority_class = 0;
        }),
        port(1, 2, "ws2812b", |p| {
            p.output.zone = zone(1);
            p.output.priority_class = 3;
        }),
        port(2, 3, "sk6812_rgbw", |p| {
            p.output.zone = zone(2);
            p.output.priority_class = 7;
        }),
        port(3, 4, "generic_rgbw8", |p| {
            p.output.zone = zone(3);
            p.output.bit_depth = BitDepthSel::B16;
        }),
        port(4, 5, "ws2811", |p| {
            p.output.zone = zone(4);
            p.output.priority_class = 1;
            p.output.ic_override = Some(IcOverride {
                ma_per_channel: Some(55.5),
                ..IcOverride::default()
            });
        }),
        // Unzoned: neither estimated nor limited (W0430).
        port(5, 6, "ws2811", |_| {}),
        // Port fuses under zones: the fuse limits its port before the zone does.
        port(6, 7, "ws2811", |p| {
            p.output.zone = zone(3);
            p.output.priority_class = 2;
            p.output.max_current_a = Some(0.4);
        }),
        port(7, 8, "sk6812_rgbw", |p| {
            p.output.zone = zone(1);
            p.output.priority_class = 5;
            p.output.max_current_a = Some(0.3);
        }),
    ];
    let mut ports = ports;
    if zoneless_fuse {
        // A fuse without a zone: limited by the fuse (and the global cap) only.
        ports.push(port(8, 9, "ws2812b", |p| {
            p.output.max_current_a = Some(0.5);
        }));
    }
    compile(
        props,
        vec![controller(
            40,
            json!({ "type": "ArtNet", "layout": { "split_pixels": true } }),
            ports,
        )],
        Some(model),
    )
}

#[test]
fn power_limiter_matches_the_cpu() {
    let Some(ctx) = gpu_or_skip("power_limiter_matches_the_cpu") else {
        return;
    };
    let mut tally = Tally::default();
    let cases = [
        (
            "proportional",
            power_model(LimitPolicy::Proportional, None, [true, true]),
        ),
        (
            "priority",
            power_model(LimitPolicy::Priority { floor: 0.25 }, None, [true, true]),
        ),
        (
            "global cap",
            power_model(LimitPolicy::Proportional, Some(1.2), [true, true]),
        ),
        (
            "disabled psu",
            power_model(
                LimitPolicy::Priority { floor: 0.1 },
                Some(5.0),
                [false, true],
            ),
        ),
    ];
    for (name, model) in cases {
        let fx = power_fixture(model);
        assert!(fx.plan.power.limits(), "{name}: the plan limits power");
        // Several frames: the gains settle (instant attack) and release (rate-limited); the
        // limiter must engage for the comparison to mean anything.
        for seed in 1..=2u64 {
            let frame = master(fx.pixels, seed * 104_729);
            let slots = slots(fx.slots, seed);
            let cpu = cpu_runs(&fx, &frame, &slots, 1.0 / 40.0, 4);
            let gpu = gpu_runs(&ctx, &fx, &frame, &slots, 1.0 / 40.0, 4);
            assert!(
                cpu.iter().any(|r| r.gains.iter().any(|g| *g < 0.999)),
                "{name}: the limiter never engaged"
            );
            for (f, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
                compare(
                    &format!("power {name} seed {seed} frame {f}"),
                    &fx.plan,
                    c,
                    g,
                    &mut tally,
                );
            }
        }
    }
    assert_tolerance("power limiter", &tally);
}

#[test]
fn estimate_only_psus_attack_and_meter_like_the_cpu() {
    let Some(ctx) = gpu_or_skip("estimate_only_psus_attack_and_meter_like_the_cpu") else {
        return;
    };
    // Every PSU estimate-only (disabled): the plan estimates (meters, advisory gains with the
    // linear attack) but limits nothing, unless a zoneless port fuse limits on its own.
    let mut tally = Tally::default();
    let dt = 1.0 / 40.0;
    for zoneless_fuse in [false, true] {
        let mut model = power_model(LimitPolicy::Proportional, Some(1.0), [false, false]);
        model.attack_ms = 100.0;
        let fx = power_fixture_with(model, zoneless_fuse);
        let power = &fx.plan.power;
        assert!(power.estimates());
        assert_eq!(power.limits(), zoneless_fuse);
        for seed in 1..=2u64 {
            let frame = master(fx.pixels, seed * 7_727);
            let slots = slots(fx.slots, seed);
            let cpu = cpu_runs(&fx, &frame, &slots, dt, 6);
            let gpu = gpu_runs(&ctx, &fx, &frame, &slots, dt, 6);
            // The advisory gains attack linearly (dt / attack = 0.25 per frame), never in one
            // frame; the meters report them while the output is untouched.
            let zone_cells = power.zones.len() * LIMIT_CLASSES;
            let first = cpu[0].gains[..zone_cells]
                .iter()
                .fold(1.0f32, |m, g| m.min(*g));
            let last = cpu[5].gains[..zone_cells]
                .iter()
                .fold(1.0f32, |m, g| m.min(*g));
            assert!(first >= 0.75 - 1.0e-6, "the attack was instant: {first}");
            assert!(last < first, "the advisory gains never engaged");
            assert!(
                cpu[5].meters.iter().all(|m| !m.limiting),
                "estimate-only PSUs never limit"
            );
            assert!(
                cpu[5]
                    .meters
                    .iter()
                    .all(|m| m.est_a > 0.0 && m.out_a == m.est_a),
                "{:?}",
                cpu[5].meters
            );
            for (f, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
                compare(
                    &format!("estimate-only fuse {zoneless_fuse} seed {seed} frame {f}"),
                    &fx.plan,
                    c,
                    g,
                    &mut tally,
                );
            }
        }
    }
    assert_tolerance("estimate-only power", &tally);
}

#[test]
fn port_fuses_limit_their_ports_like_the_cpu() {
    let Some(ctx) = gpu_or_skip("port_fuses_limit_their_ports_like_the_cpu") else {
        return;
    };
    // Full white: every fuse limits its port (the zones and PSUs are generous), on both paths.
    let mut model = power_model(LimitPolicy::Proportional, None, [true, true]);
    for p in &mut model.psus {
        p.rated_a = 100.0;
    }
    for z in &mut model.zones {
        z.max_a = None;
    }
    let fx = power_fixture(model);
    let power = &fx.plan.power;
    assert_eq!(power.fuses.len(), 3);
    assert!(power.fuses.iter().all(|f| f.applied));
    let mut white = Frame::new(fx.pixels);
    {
        let v = white.view_mut();
        for p in [&mut *v.r, &mut *v.g, &mut *v.b, &mut *v.w, &mut *v.a] {
            p.fill(1.0);
        }
    }
    let slots = vec![SlotState::with_doc([1.0; 4]); fx.slots];
    let dt = 1.0 / 40.0;
    let cpu = cpu_runs(&fx, &white, &slots, dt, 2);
    let gpu = gpu_runs(&ctx, &fx, &white, &slots, dt, 2);
    let fuse_cells = power.zones.len() * LIMIT_CLASSES;
    assert!(
        cpu[0].gains[fuse_cells..].iter().all(|g| *g < 0.999),
        "every fuse limits: {:?}",
        &cpu[0].gains[fuse_cells..]
    );
    let mut tally = Tally::default();
    for (f, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
        compare(&format!("fuses frame {f}"), &fx.plan, c, g, &mut tally);
    }
    assert_tolerance("port fuses", &tally);
}

#[test]
fn limiter_release_follows_a_darker_frame() {
    let Some(ctx) = gpu_or_skip("limiter_release_follows_a_darker_frame") else {
        return;
    };
    // Bright frames engage the limiter; a dark frame then releases it over several frames at
    // the configured rate, identically on both paths (the GPU limiter keeps its state on the
    // device between frames).
    let fx = power_fixture(power_model(LimitPolicy::Proportional, None, [true, true]));
    let plan = &fx.plan;
    let bright = master(fx.pixels, 3);
    let mut dark = Frame::new(fx.pixels);
    {
        let v = dark.view_mut();
        v.r.fill(0.02);
        v.g.fill(0.01);
        v.a.fill(1.0);
    }
    let slots = slots(fx.slots, 9);
    let dt = 1.0 / 40.0;
    let gpu_frame = GpuFrame::new(&ctx.device, u32::try_from(fx.pixels).unwrap());
    let mut color = GpuColor::build(&ctx, plan, &gpu_frame).unwrap();
    let mut limiter = LimiterState::new();
    limiter.adopt(&plan.power);
    let mut state = ColorState::new();
    let mut out = EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
    install_black(plan, &mut out);
    let mut tally = Tally::default();
    let mut released = false;
    for f in 0..10 {
        let frame = if f < 3 { &bright } else { &dark };
        gpu_frame.upload(&ctx.queue, frame);
        let m = frame.view();
        let planes = LinearPlanes {
            r: m.r,
            g: m.g,
            b: m.b,
            w: m.w,
        };
        run_color_pass_with(plan, planes, &slots, &mut state, dt, &mut out);
        let mut enc = FrameEncoder::new(&ctx.device);
        color.record(&mut enc, &ctx.queue, &slots, dt, &limiter);
        enc.submit(&ctx.queue);
        let cpu = cpu_run(plan, &out, &state.limiter);
        let gpu = gpu_run(&ctx, plan, &color);
        if f > 3 && cpu.gains.iter().any(|g| *g < 0.999) {
            released = true;
        }
        compare(&format!("release frame {f}"), plan, &cpu, &gpu, &mut tally);
    }
    assert!(released, "the release was instantaneous: nothing compared");
    assert_tolerance("limiter release", &tally);
}

#[test]
fn gains_uploaded_from_the_cpu_limiter_continue_its_release() {
    let Some(ctx) = gpu_or_skip("gains_uploaded_from_the_cpu_limiter_continue_its_release") else {
        return;
    };
    // The CPU path ran (and limited) before the GPU path takes over: the GPU limiter starts
    // from the CPU's gains and continues exactly like the CPU would.
    let fx = power_fixture(power_model(
        LimitPolicy::Priority { floor: 0.2 },
        None,
        [true, true],
    ));
    let plan = &fx.plan;
    // Full white at full brightness: the limiter engages on every zone.
    let mut bright = Frame::new(fx.pixels);
    {
        let v = bright.view_mut();
        for p in [&mut *v.r, &mut *v.g, &mut *v.b, &mut *v.w, &mut *v.a] {
            p.fill(1.0);
        }
    }
    let dark = master(fx.pixels, 11);
    let slots = vec![SlotState::with_doc([1.0; 4]); fx.slots];
    let dt = 1.0 / 40.0;
    let planes_of = |f: &Frame| {
        let m = f.view();
        (m.r.to_vec(), m.g.to_vec(), m.b.to_vec(), m.w.to_vec())
    };
    let mut state = ColorState::new();
    let mut out = EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
    install_black(plan, &mut out);
    let (r, g, b, w) = planes_of(&bright);
    for _ in 0..3 {
        let planes = LinearPlanes {
            r: &r,
            g: &g,
            b: &b,
            w: &w,
        };
        run_color_pass_with(plan, planes, &slots, &mut state, dt, &mut out);
    }
    assert!(state.limiter.gains().iter().any(|g| *g < 0.999));
    // Hand over: the GPU path uploads the CPU's gains with its first frame.
    let gpu_frame = GpuFrame::new(&ctx.device, u32::try_from(fx.pixels).unwrap());
    gpu_frame.upload(&ctx.queue, &dark);
    let mut color = GpuColor::build(&ctx, plan, &gpu_frame).unwrap();
    let handed = state.limiter.clone();
    let (r, g, b, w) = planes_of(&dark);
    let mut tally = Tally::default();
    for f in 0..3 {
        let planes = LinearPlanes {
            r: &r,
            g: &g,
            b: &b,
            w: &w,
        };
        run_color_pass_with(plan, planes, &slots, &mut state, dt, &mut out);
        let mut enc = FrameEncoder::new(&ctx.device);
        color.record(&mut enc, &ctx.queue, &slots, dt, &handed);
        enc.submit(&ctx.queue);
        let cpu = cpu_run(plan, &out, &state.limiter);
        let gpu = gpu_run(&ctx, plan, &color);
        compare(
            &format!("hand-over frame {f}"),
            plan,
            &cpu,
            &gpu,
            &mut tally,
        );
    }
    assert_tolerance("gain hand-over", &tally);
}

#[test]
fn overlapping_segments_keep_the_cpu_colour_pass() {
    let Some(ctx) = gpu_or_skip("overlapping_segments_keep_the_cpu_colour_pass") else {
        return;
    };
    // A plan the kernels cannot pack with `atomicOr` (two segments sharing bytes, which the
    // CPU resolves by overwriting) is refused, so the engine keeps the CPU colour pass.
    let fx = compile(
        vec![line(1, 20)],
        vec![controller(
            50,
            json!({ "type": "Ddp" }),
            vec![port(0, 1, "ws2811", |_| {})],
        )],
        None,
    );
    let mut plan = (*fx.plan).clone();
    let mut segs = plan.segments.to_vec();
    let mut dup = segs[0];
    dup.pix_start += 1;
    segs.push(dup);
    plan.segments = segs.into();
    let gpu_frame = GpuFrame::new(&ctx.device, u32::try_from(fx.pixels).unwrap());
    let err = GpuColor::build(&ctx, &Arc::new(plan), &gpu_frame).expect_err("overlap refused");
    assert!(err.to_string().contains("overlap"), "{err}");
}

// ---------------------------------------------------------------------------------------------
// Engine level: thresholds and switching (frame-exact offline renders, synchronous downloads)

/// One published frame: epoch, arena bytes of its plan, devices written, whether the GPU
/// arena was presented.
type Published = (Epoch, Vec<u8>, Vec<bool>, bool);

/// Renders the golden project on the GPU backend for `frames` frames with `color.gpu_threshold`
/// `first`; before frame `at` the show is recompiled with `then` and swapped in.
fn engine_frames(ctx: &Arc<GpuContext>, first: u32, then: u32, at: usize) -> Vec<Published> {
    let cap = common::Capture::start();
    let dir = common::TempDir::new("gpu-colour");
    let project = common::golden_project(dir.path(), cap.ports, true);
    let mut p = gpu_parity::prepared(&project, Some(ctx));
    p.compiler.reset();
    p.compiler.set_color_gpu_threshold(first);
    p.swap = p.compiler.compile(&p.document, p.render_hz).unwrap();
    assert_eq!(
        p.swap.gpu.as_ref().map(|g| g.has_gpu_color()),
        Some(first == 0),
        "{:?}",
        p.show().diagnostics
    );
    // Offline sizes the frame bus from the compiler it is given: a spare that compiled the
    // same document (on the CPU) has the same capacity.
    let mut spare = lux_engine::compile::ShowCompiler::new(
        lux_graph::registry::NodeRegistry::builtin(),
        IcDb::builtin().unwrap(),
    );
    spare.compile(&p.document, p.render_hz).unwrap();
    let mut compiler = std::mem::replace(&mut p.compiler, spare);
    let doc = p.document.clone();
    let hz = p.render_hz;
    let (mut off, mut reader) = lux_engine::Offline::new(p, 2).unwrap();
    let mut out = Vec::new();
    let mut arenas = 0;
    let mut submitted = 0;
    for i in 0..10 {
        if i == at {
            compiler.set_color_gpu_threshold(then);
            let s = compiler.compile(&doc, hz).unwrap();
            assert_eq!(s.gpu.as_ref().map(|g| g.has_gpu_color()), Some(then == 0));
            off.send_swap(s).unwrap();
        }
        off.step();
        let stats = off.gpu_stats().expect("GPU backend");
        if stats.submitted <= submitted {
            // A swap: the new epoch's GPU half counts from zero.
            arenas = 0;
        }
        submitted = stats.submitted;
        let arena = stats.arena > arenas;
        arenas = stats.arena;
        let fo = reader.latest();
        let plan = fo.plan.as_ref().expect("published plan");
        assert_eq!(fo.epoch, plan.epoch, "frame {i}: epoch and plan agree");
        assert_eq!(
            fo.encoded.plan_epoch, plan.epoch,
            "frame {i}: bytes of the plan"
        );
        out.push((
            fo.epoch,
            fo.encoded.arena[..plan.arena_bytes as usize].to_vec(),
            fo.encoded.written[..plan.devices.len()].to_vec(),
            arena,
        ));
    }
    drop(cap);
    out
}

/// Byte-level 04 §5.10 tolerance between two published sequences.
fn assert_engine_parity(name: &str, reference: &[Published], got: &[Published]) {
    let (mut bytes, mut off) = (0u64, 0u64);
    for (f, (r, g)) in reference.iter().zip(got).enumerate() {
        assert_eq!(r.2, g.2, "{name}: frame {f}: devices written");
        assert_eq!(r.1.len(), g.1.len(), "{name}: frame {f}: arena size");
        assert!(r.1.iter().any(|b| *b != 0), "{name}: frame {f} is black");
        for (i, (a, b)) in r.1.iter().zip(&g.1).enumerate() {
            let d = a.abs_diff(*b);
            assert!(d <= 1, "{name}: frame {f} byte {i}: reference {a} got {b}");
            off += u64::from(d);
            bytes += 1;
        }
    }
    eprintln!("{name}: {bytes} bytes, {off} off by one");
    assert!(
        off * 1000 <= bytes,
        "{name}: {off} of {bytes} bytes off by one"
    );
}

#[test]
fn engine_publishes_gpu_encoded_frames_matching_the_cpu_colour_pass() {
    let Some(ctx) = gpu_or_skip("engine_publishes_gpu_encoded_frames_matching_the_cpu_colour_pass")
    else {
        return;
    };
    let cpu = engine_frames(&ctx, u32::MAX, u32::MAX, 5);
    let gpu = engine_frames(&ctx, 0, 0, 5);
    assert!(
        cpu.iter().all(|f| !f.3),
        "threshold max keeps the CPU colour pass"
    );
    assert!(
        gpu.iter().all(|f| f.3),
        "threshold 0 presents the GPU arena every frame"
    );
    assert_engine_parity("GPU colour path", &cpu, &gpu);
}

#[test]
fn threshold_switches_both_ways_without_a_wrong_frame() {
    let Some(ctx) = gpu_or_skip("threshold_switches_both_ways_without_a_wrong_frame") else {
        return;
    };
    let reference = engine_frames(&ctx, u32::MAX, u32::MAX, 4);
    let to_cpu = engine_frames(&ctx, 0, u32::MAX, 4);
    let to_gpu = engine_frames(&ctx, u32::MAX, 0, 4);
    for (i, f) in to_cpu.iter().enumerate() {
        assert_eq!(f.3, i < 4, "GPU → CPU: frame {i} source");
    }
    for (i, f) in to_gpu.iter().enumerate() {
        assert_eq!(f.3, i >= 4, "CPU → GPU: frame {i} source");
    }
    assert_engine_parity("GPU → CPU colour pass", &reference, &to_cpu);
    assert_engine_parity("CPU → GPU colour pass", &reference, &to_gpu);
}
