//! Output-side safety overlays over loopback (01 §16.1, 04 §10.5, §10.8):
//!
//! * the Render stall policy is executed by Output alone: `hold` keeps the last frame,
//!   `fade_to_black` holds then fades it through `stall_dim`, `blackout` sends the black
//!   template at once; recovery restores full level;
//! * the emergency master dim is applied at send time and never compounds on a held frame;
//! * emergency identify blinks a device at `identify_max`, even on black content;
//! * a frame-bus replacement (Render restart after a hang) is picked up and the old reader is
//!   handed back for disposal.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test fixtures

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use lux_color::LinearPlanes;
use lux_core::clock::{Clock, VirtualClock};
use lux_core::id::{ControllerId, Id, PropId};
use lux_core::rt::StallPolicyRt;
use lux_core::rt::overrides::{FrameFlags, OutputOverrides};
use lux_core::rt::slot::SlotState;
use lux_core::time::{Epoch, FrameIndex, MonoNs};
use lux_ic::IcDb;
use lux_model::ParamTableBuilder;
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};
use lux_output::decode::{Decoded, Protocol, decode};
use lux_output::frame::{FrameBusReader, FrameBusWriter, FrameOut, frame_bus};
use lux_output::overlay::DEFAULT_IDENTIFY_MAX;
use lux_output::plan::{OutputPlan, PlanCx, compile_output_plan};
use lux_output::{
    OutputCmd, OutputCmdReturn, OutputCounters, OutputRtPackage, OutputScheduler, install_black,
    run_color_pass,
};
use lux_stage::{compile_patch, compile_pixel_table, prop_geometry};

const PIXELS: u32 = 10;
const MS: u64 = 1_000_000;

fn pid() -> PropId {
    Id::from_u128(1)
}

fn cid() -> ControllerId {
    Id::from_u128(1_001)
}

fn plan_for(rx_port: u16) -> Arc<OutputPlan> {
    let prop = Prop {
        id: pid(),
        name: "line".to_owned(),
        model: PropModel::Line(LineParams {
            nodes: PIXELS,
            strings: 1,
            length_m: 1.0,
            spacing: Spacing::Centers,
        }),
        transform: Transform3::default(),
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
    };
    let ctl = Controller {
        id: cid(),
        name: "c".to_owned(),
        transport: Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: Some(rx_port),
        },
        output: serde_json::from_value::<ControllerOutput>(serde_json::json!({
            "protocol": { "type": "Sacn", "transport": "Unicast" }
        }))
        .expect("controller output"),
        ports: vec![Port {
            index: 0,
            kind: PortKind::Pixel,
            addressing: PortAddressing::Absolute {
                universe: 1,
                start_channel: 1,
            },
            ic: Some("ws2811".to_owned()),
            color_order: None,
            null_pixels_start: 0,
            null_pixels_end: 0,
            reverse: false,
            grouping: Default::default(),
            output: Default::default(),
            max_pixels: None,
            runs: vec![PortRun::String {
                emitter: EmitterId::Prop(pid()),
                string: 0,
                nodes: None,
                mirror: false,
                start: Default::default(),
            }],
        }],
        enabled: true,
        tags: Default::default(),
        vendor: None,
    };
    let mut stage = Stage::default();
    stage.emitter_order.push_back(EmitterId::Prop(prop.id));
    stage.props.insert(prop.id, prop.clone());
    stage.controller_order.push_back(ctl.id);
    stage.controllers.insert(ctl.id, ctl);
    let geometry: HashMap<_, _> = [(
        EmitterId::Prop(prop.id),
        Arc::new(prop_geometry(&prop).expect("geometry")),
    )]
    .into_iter()
    .collect();
    let (pixels, _) = compile_pixel_table(&stage, &geometry);
    let (patch, _) = compile_patch(&stage, &pixels, None);
    let ics = IcDb::builtin().unwrap();
    let mut params = ParamTableBuilder::new();
    let plan = compile_output_plan(
        &stage,
        &patch,
        &pixels,
        &mut params,
        &PlanCx::new(&ics, 40.0, Epoch(1)),
    );
    assert!(
        plan.diagnostics.iter().all(|d| d.code != "E0401"),
        "{:?}",
        plan.diagnostics
    );
    Arc::new(plan)
}

/// Publishes one frame: red channel at `level` on every pixel (or a black-flagged frame).
fn publish(bus: &mut FrameBusWriter, plan: &Arc<OutputPlan>, frame: u64, level: Option<f32>) {
    let fo = bus.back();
    if fo.encoded.capacity() < plan.arena_bytes as usize
        || fo.encoded.written.len() < plan.devices.len()
    {
        fo.encoded = lux_output::EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
    }
    let n = PIXELS as usize;
    let r = vec![level.unwrap_or(0.0); n];
    let z = vec![0.0f32; n];
    let planes = LinearPlanes {
        r: &r,
        g: &z,
        b: &z,
        w: &z,
    };
    let slots = vec![SlotState::with_doc([1.0; 4]); 16];
    install_black(plan, &mut fo.encoded);
    run_color_pass(plan, planes, &slots, &mut fo.encoded);
    fo.epoch = plan.epoch;
    fo.plan = Some(Arc::clone(plan));
    fo.flags = if level.is_some() {
        FrameFlags::empty()
    } else {
        FrameFlags::BLACK
    };
    fo.frame = FrameIndex(frame);
    bus.publish();
}

fn receiver() -> UdpSocket {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind receiver");
    // Loopback delivery is not synchronous on every OS (macOS and Windows may still be
    // queueing datagrams after `send` returned), so reads block — bounded by this timeout —
    // until every datagram the scheduler reports as sent has arrived (see `Rig::drain`).
    s.set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    s
}

/// Max data byte of an sACN data packet (`None` for other datagrams and terminations).
fn data_max(datagram: &[u8]) -> Option<u8> {
    match decode(Protocol::Sacn, datagram) {
        Ok(Decoded::SacnData {
            data, terminated, ..
        }) if !terminated => Some(data.iter().copied().max().unwrap_or(0)),
        _ => None,
    }
}

struct Rig {
    rx: UdpSocket,
    /// Datagrams received so far (compared with `counters.packets`).
    received: u64,
    counters: Arc<OutputCounters>,
    plan: Arc<OutputPlan>,
    bus: FrameBusWriter,
    overrides: Arc<OutputOverrides>,
    sched: OutputScheduler,
    clock: VirtualClock,
}

fn rig(level: Option<f32>) -> Rig {
    let rx = receiver();
    let plan = plan_for(rx.local_addr().unwrap().port());
    let (mut bus, reader) = frame_bus(&FrameOut::empty(
        plan.arena_bytes as usize,
        plan.devices.len(),
    ));
    publish(&mut bus, &plan, 1, level);
    let overrides = Arc::new(OutputOverrides::new(true));
    let counters = Arc::new(OutputCounters::default());
    let mut sched = OutputScheduler::new(reader, Arc::clone(&overrides), Arc::clone(&counters))
        .with_spin_window(Duration::ZERO);
    let pkg = OutputRtPackage::build(Arc::clone(&plan));
    assert!(pkg.diagnostics().is_empty(), "{:?}", pkg.diagnostics());
    sched.install(Box::new(pkg));
    Rig {
        rx,
        received: 0,
        counters,
        plan,
        bus,
        overrides,
        sched,
        clock: VirtualClock::auto_advancing(MonoNs(1_000 * MS)),
    }
}

impl Rig {
    /// Receives every datagram the scheduler has sent so far, returning the max data byte of
    /// each sACN data packet among them. Waiting for the scheduler's own send count (instead
    /// of reading whatever is queued) keeps packets of one phase from leaking into the next
    /// on platforms with asynchronous loopback delivery.
    fn drain(&mut self) -> Vec<u8> {
        use std::sync::atomic::Ordering;
        let sent = self.counters.packets.load(Ordering::Acquire);
        let mut out = Vec::new();
        let mut buf = [0u8; 1500];
        while self.received < sent {
            let n = self.rx.recv(&mut buf).unwrap_or_else(|e| {
                panic!(
                    "datagram {} of {sent} did not arrive: {e}",
                    self.received + 1
                )
            });
            self.received += 1;
            out.extend(data_max(&buf[..n]));
        }
        out
    }

    /// Runs the scheduler until the virtual clock reaches `until`, returning the max data
    /// byte of every packet sent meanwhile.
    fn run_until(&mut self, until: MonoNs) -> Vec<u8> {
        let mut out = Vec::new();
        while self.clock.now() < until {
            assert!(self.sched.run_once(&self.clock));
            out.extend(self.drain());
        }
        out
    }
}

#[test]
fn hold_keeps_resending_the_last_frame() {
    let mut r = rig(Some(1.0));
    let warm = r.run_until(MonoNs(1_100 * MS));
    assert!(warm.iter().all(|&b| b == 255), "{warm:?}");
    r.overrides.set_stall_policy(StallPolicyRt::Hold);
    r.overrides.set_render_stalled(Some(r.clock.now()));
    let held = r.run_until(MonoNs(2_100 * MS));
    assert!(held.len() > 30, "kept sending: {}", held.len());
    assert!(held.iter().all(|&b| b == 255), "{held:?}");
    assert_eq!(r.overrides.stall_dim(), 1.0);
}

#[test]
fn fade_to_black_holds_then_fades_then_recovers() {
    let mut r = rig(Some(1.0));
    let _ = r.run_until(MonoNs(1_100 * MS));
    r.overrides.set_stall_policy(StallPolicyRt::FadeToBlack {
        after_ms: 200,
        fade_ms: 400,
    });
    let t0 = r.clock.now();
    r.overrides.set_render_stalled(Some(t0));
    let hold = r.run_until(t0.add_ns(190 * MS));
    assert!(hold.iter().all(|&b| b == 255), "hold phase: {hold:?}");
    let fade = r.run_until(t0.add_ns(600 * MS));
    assert!(fade.len() > 10);
    assert!(
        fade.windows(2).all(|w| w[1] <= w[0]),
        "monotone fade: {fade:?}"
    );
    assert!(
        fade.iter().any(|&b| b > 50 && b < 205),
        "mid-fade levels: {fade:?}"
    );
    let black = r.run_until(t0.add_ns(800 * MS));
    assert!(black.iter().all(|&b| b == 0), "faded out: {black:?}");
    assert_eq!(r.overrides.stall_dim(), 0.0);
    // Recovery: full level at once.
    r.overrides.set_render_stalled(None);
    let back = r.run_until(t0.add_ns(900 * MS));
    assert!(
        !back.is_empty() && back.iter().all(|&b| b == 255),
        "{back:?}"
    );
    assert_eq!(r.overrides.stall_dim(), 1.0);
}

#[test]
fn blackout_policy_blacks_immediately() {
    let mut r = rig(Some(1.0));
    let _ = r.run_until(MonoNs(1_100 * MS));
    r.overrides.set_stall_policy(StallPolicyRt::Blackout);
    r.overrides.set_render_stalled(Some(r.clock.now()));
    let black = r.run_until(MonoNs(1_400 * MS));
    assert!(!black.is_empty());
    assert!(black.iter().all(|&b| b == 0), "{black:?}");
}

#[test]
fn master_dim_does_not_compound_on_a_held_frame() {
    let mut r = rig(Some(1.0));
    let _ = r.run_until(MonoNs(1_100 * MS));
    r.overrides.set_master_dim(0.5);
    r.overrides.set_freeze(true);
    let dimmed = r.run_until(MonoNs(2_100 * MS));
    assert!(dimmed.len() > 30);
    // Linear encode: 255 · 0.5, the same on every resend of the frozen latch.
    assert!(dimmed.iter().all(|&b| b == 128), "{dimmed:?}");
    r.overrides.set_master_dim(1.0);
    let full = r.run_until(MonoNs(2_300 * MS));
    assert!(full.iter().all(|&b| b == 255), "{full:?}");
}

#[test]
fn identify_blinks_even_on_black_content_and_stops() {
    let mut r = rig(None);
    let dark = r.run_until(MonoNs(1_100 * MS));
    assert!(dark.iter().all(|&b| b == 0));
    r.sched.apply_cmd(
        OutputCmd::Identify {
            controller: cid(),
            port: None,
            on: true,
        },
        r.clock.now(),
    );
    assert_eq!(r.sched.identify_count(), 1);
    let blink = r.run_until(MonoNs(2_100 * MS));
    // The default identify_max on a linear encode → code round(max · 255) (255 at the
    // default 1.0); blinking at 2 Hz.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let lit = (DEFAULT_IDENTIFY_MAX.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    assert!(lit > 0);
    assert!(blink.contains(&lit), "{blink:?}");
    assert!(blink.contains(&0), "{blink:?}");
    assert!(blink.iter().all(|&b| b == 0 || b == lit), "{blink:?}");
    // Blackout wins over identify.
    r.overrides.set_blackout(true);
    let black = r.run_until(MonoNs(2_600 * MS));
    assert!(black.iter().all(|&b| b == 0), "{black:?}");
    r.overrides.set_blackout(false);
    r.sched.apply_cmd(
        OutputCmd::Identify {
            controller: cid(),
            port: None,
            on: false,
        },
        r.clock.now(),
    );
    assert_eq!(r.sched.identify_count(), 0);
    let off = r.run_until(MonoNs(3_100 * MS));
    assert!(off.iter().all(|&b| b == 0), "{off:?}");
}

#[test]
fn replaced_frame_bus_is_used_and_the_old_reader_comes_back() {
    let mut r = rig(Some(1.0));
    let _ = r.run_until(MonoNs(1_100 * MS));
    let (mut new_bus, new_reader) = frame_bus(&FrameOut::empty(
        r.plan.arena_bytes as usize,
        r.plan.devices.len(),
    ));
    publish(&mut new_bus, &r.plan, 2, Some(0.5));
    r.sched
        .apply_cmd(OutputCmd::ReplaceBus(Box::new(new_reader)), r.clock.now());
    // The old writer keeps publishing full red; Output must ignore it now.
    publish(&mut r.bus, &r.plan, 3, Some(1.0));
    let after = r.run_until(MonoNs(1_400 * MS));
    assert!(!after.is_empty());
    assert!(after.iter().all(|&b| b == 128), "{after:?}");
    let mut returned: Vec<Box<FrameBusReader>> = Vec::new();
    r.sched.drain_returns(|ret| match ret {
        OutputCmdReturn::Bus(b) => {
            returned.push(b);
            Ok(())
        }
        other => Err(other),
    });
    assert_eq!(returned.len(), 1);
}

/// 04-10: W0424 when the read-back `SO_SNDBUF` is smaller than the socket's burst (the plan's
/// packets), none when it is large enough or cannot be read back.
#[test]
fn send_buffer_smaller_than_the_burst_raises_w0424() {
    let rx = receiver();
    let plan = plan_for(rx.local_addr().unwrap().port());
    let mut pkg = OutputRtPackage::build(Arc::clone(&plan));
    let w0424 = |pkg: &OutputRtPackage| {
        pkg.diagnostics()
            .iter()
            .filter(|d| d.code == "W0424")
            .count()
    };

    pkg.check_send_buffers_with(|_| Ok(1));
    assert_eq!(w0424(&pkg), 1, "{:?}", pkg.diagnostics());
    let msg = &pkg
        .diagnostics()
        .iter()
        .find(|d| d.code == "W0424")
        .unwrap()
        .message;
    assert!(msg.contains("send buffer of 1 bytes"), "{msg}");

    pkg.check_send_buffers_with(|_| Ok(usize::MAX));
    assert_eq!(w0424(&pkg), 0, "{:?}", pkg.diagnostics());
    pkg.check_send_buffers_with(|_| Err(std::io::Error::other("unsupported")));
    assert_eq!(w0424(&pkg), 0);
}
