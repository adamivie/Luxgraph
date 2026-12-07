//! Output plan compile and colour pass on small stages (04 §4, §5).

#![allow(clippy::expect_used)] // test helpers: a broken fixture should fail loudly

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use lux_color::LinearPlanes;
use lux_core::id::{ControllerId, Id, PropId};
use lux_core::rt::slot::SlotState;
use lux_core::time::Epoch;
use lux_ic::IcDb;
use lux_model::ParamTableBuilder;
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};
use lux_output::frame::EncodedBuffers;
use lux_output::plan::{OutputPlan, PlanCx, compile_output_plan, packet_flags};
use lux_output::{install_black, run_color_pass};
use lux_stage::{compile_patch, compile_pixel_table, prop_geometry};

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

fn port(index: u16, prop: u128, ic: &str, addressing: PortAddressing) -> Port {
    Port {
        index,
        kind: PortKind::Pixel,
        addressing,
        ic: Some(ic.to_owned()),
        color_order: None,
        null_pixels_start: 0,
        null_pixels_end: 0,
        reverse: false,
        grouping: Default::default(),
        output: Default::default(),
        max_pixels: None,
        runs: vec![PortRun::String {
            emitter: EmitterId::Prop(pid(prop)),
            string: 0,
            nodes: None,
            mirror: false,
            start: Default::default(),
        }],
    }
}

fn controller(n: u128, protocol: serde_json::Value, ports: Vec<Port>) -> Controller {
    Controller {
        id: cid(n),
        name: format!("c{n}"),
        transport: Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: None,
        },
        output: serde_json::from_value::<ControllerOutput>(serde_json::json!({
            "protocol": protocol
        }))
        .expect("controller output"),
        ports,
        enabled: true,
        tags: Default::default(),
        vendor: None,
    }
}

struct Compiled {
    plan: OutputPlan,
    pixels: usize,
}

fn compile(props: Vec<Prop>, controllers: Vec<Controller>) -> Compiled {
    let mut stage = Stage::default();
    for p in props {
        stage.emitter_order.push_back(EmitterId::Prop(p.id));
        stage.props.insert(p.id, p);
    }
    for c in controllers {
        stage.controller_order.push_back(c.id);
        stage.controllers.insert(c.id, c);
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
    Compiled {
        plan,
        pixels: pixels.len() as usize,
    }
}

fn has_code(plan: &OutputPlan, code: &str) -> bool {
    plan.diagnostics.iter().any(|d| d.code == code)
}

fn artnet() -> serde_json::Value {
    serde_json::json!({ "type": "ArtNet" })
}

#[test]
fn artnet_rgb_packs_170_pixels_per_universe() {
    let c = compile(
        vec![line(1, 200)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, 1, "ws2811", PortAddressing::Sequential)],
        )],
    );
    let dev = &c.plan.devices[0];
    assert_eq!(dev.packets.len(), 2, "{:?}", c.plan.diagnostics);
    assert_eq!(dev.packets[0].payload.len(), 510);
    assert_eq!(dev.packets[1].payload.len(), 90);
    assert_eq!(dev.packets[1].universe, dev.packets[0].universe + 1);
    assert_ne!(dev.packets[1].flags & packet_flags::LAST_OF_FRAME, 0);
    assert_eq!(dev.packets[0].flags & packet_flags::LAST_OF_FRAME, 0);
    assert_eq!(c.plan.stats.universes, 2);
}

#[test]
fn artnet_rgbw_packs_128_pixels_per_universe() {
    let c = compile(
        vec![line(1, 200)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, 1, "sk6812_rgbw", PortAddressing::Sequential)],
        )],
    );
    let dev = &c.plan.devices[0];
    assert_eq!(dev.packets.len(), 2, "{:?}", c.plan.diagnostics);
    assert_eq!(dev.packets[0].payload.len(), 512);
    assert_eq!(dev.packets[1].payload.len(), 72 * 4);
}

#[test]
fn sequential_ports_start_on_fresh_universes() {
    let c = compile(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![
                port(0, 1, "ws2811", PortAddressing::Sequential),
                port(1, 2, "ws2811", PortAddressing::Sequential),
            ],
        )],
    );
    let dev = &c.plan.devices[0];
    assert_eq!(dev.ports.len(), 2, "{:?}", c.plan.diagnostics);
    // Either packed after port 0 in the same universe or on the next one: never overlapping.
    let pk: Vec<_> = dev.packets.iter().map(|p| p.payload.clone()).collect();
    for w in pk.windows(2) {
        assert!(w[0].end <= w[1].start);
    }
}

#[test]
fn overlapping_absolute_ports_report_s0806_and_drop_the_later_run() {
    let abs = PortAddressing::Absolute {
        universe: 5,
        start_channel: 1,
    };
    let c = compile(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, 1, "ws2811", abs), port(1, 2, "ws2811", abs)],
        )],
    );
    // 09 C.5 (amends 04 E0401): the later run is not output, the earlier keeps working.
    assert!(has_code(&c.plan, "S0806"), "{:?}", c.plan.diagnostics);
    let dev = &c.plan.devices[0];
    assert!(matches!(
        dev.runs[1].status,
        lux_output::plan::RunStatus::Overlaps { port: 0, run: 0 }
    ));
    assert_eq!(c.plan.segments.len(), 1);
    assert_eq!(c.plan.guardrails.len(), 1);
}

#[test]
fn artnet_port_address_out_of_range_reports_e0402() {
    let c = compile(
        vec![line(1, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                1,
                "ws2811",
                PortAddressing::Absolute {
                    universe: 40_000,
                    start_channel: 1,
                },
            )],
        )],
    );
    assert!(has_code(&c.plan, "E0402"), "{:?}", c.plan.diagnostics);
}

#[test]
fn sacn_universe_zero_reports_e0403() {
    let c = compile(
        vec![line(1, 10)],
        vec![controller(
            1,
            serde_json::json!({ "type": "Sacn" }),
            vec![port(
                0,
                1,
                "ws2811",
                PortAddressing::Absolute {
                    universe: 0,
                    start_channel: 1,
                },
            )],
        )],
    );
    assert!(has_code(&c.plan, "E0403"), "{:?}", c.plan.diagnostics);
}

#[test]
fn unknown_ic_reports_e0410() {
    let c = compile(
        vec![line(1, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, 1, "no_such_ic", PortAddressing::Sequential)],
        )],
    );
    assert!(has_code(&c.plan, "E0410"), "{:?}", c.plan.diagnostics);
}

#[test]
fn ddp_cuts_whole_pixels_and_pushes_last() {
    let c = compile(
        vec![line(1, 1000)],
        vec![controller(
            1,
            serde_json::json!({ "type": "Ddp" }),
            vec![port(0, 1, "ws2811", PortAddressing::PortNative)],
        )],
    );
    let dev = &c.plan.devices[0];
    let total: usize = dev.packets.iter().map(|p| p.payload.len()).sum();
    assert_eq!(total, 3000, "{:?}", c.plan.diagnostics);
    assert!(dev.packets.len() > 1);
    for p in &dev.packets {
        assert_eq!(p.payload.len() % 3, 0);
    }
    let last = dev.packets.len() - 1;
    for (i, p) in dev.packets.iter().enumerate() {
        assert_eq!(p.flags & packet_flags::LAST_OF_FRAME != 0, i == last);
    }
}

#[test]
fn sacn_multicast_destinations_follow_universe() {
    let c = compile(
        vec![line(1, 200)],
        vec![controller(
            1,
            serde_json::json!({ "type": "Sacn" }),
            vec![port(0, 1, "ws2811", PortAddressing::Sequential)],
        )],
    );
    let dev = &c.plan.devices[0];
    assert!(dev.is_sacn());
    for (i, pkt) in dev.packets.iter().enumerate() {
        let SocketAddr::V4(a) = dev.packet_dest(i) else {
            panic!("expected IPv4 destination");
        };
        if a.ip().is_multicast() {
            let u = pkt.universe;
            assert_eq!(a.ip().octets()[2], (u >> 8) as u8);
            assert_eq!(a.ip().octets()[3], (u & 0xff) as u8);
            assert_eq!(a.port(), 5568);
        }
    }
}

#[test]
fn color_pass_writes_rgb_in_wire_order() {
    let c = compile(
        vec![line(1, 4)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, 1, "ws2812b", PortAddressing::Sequential)],
        )],
    );
    let plan = &c.plan;
    let n = c.pixels;
    let r = vec![1.0f32; n];
    let zeros = vec![0.0f32; n];
    let planes = LinearPlanes {
        r: &r,
        g: &zeros,
        b: &zeros,
        w: &zeros,
    };
    let slots = vec![SlotState::with_doc([1.0; 4]); 64];
    let mut out = EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
    install_black(plan, &mut out);
    run_color_pass(plan, planes, &slots, &mut out);
    assert!(out.written[0]);
    let dev = &plan.devices[0];
    let start = dev.payload.start as usize + dev.packets[0].payload.start as usize;
    // WS2812B is GRB: red lands in the second byte of each pixel.
    let bytes = &out.arena[start..start + 12];
    assert_eq!(bytes, &[0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 255, 0]);
}

mod scheduler_e2e {
    use super::*;
    use std::net::UdpSocket;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use lux_core::clock::VirtualClock;
    use lux_core::rt::overrides::{FrameFlags, OutputOverrides};
    use lux_core::time::{FrameIndex, MonoNs};
    use lux_output::frame::{FrameOut, frame_bus};
    use lux_output::{OutputCounters, OutputRtPackage, OutputScheduler};

    fn recv_artnet_dmx(sock: &UdpSocket) -> Option<Vec<u8>> {
        let mut buf = [0u8; 1500];
        loop {
            let (n, _) = sock.recv_from(&mut buf).ok()?;
            // ArtDmx: "Art-Net\0", opcode 0x5000 little-endian, data from byte 18.
            if n >= 18 && &buf[..8] == b"Art-Net\0" && buf[8..10] == [0x00, 0x50] {
                return Some(buf[18..n].to_vec());
            }
        }
    }

    #[test]
    fn sends_frames_and_black_on_shutdown_over_loopback() {
        let rx = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind receiver");
        rx.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let rx_port = rx.local_addr().expect("addr").port();

        let mut ctl = controller(
            1,
            artnet(),
            vec![port(0, 1, "ws2811", PortAddressing::Sequential)],
        );
        ctl.transport = Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: Some(rx_port),
        };
        let c = compile(vec![line(1, 4)], vec![ctl]);
        let plan = Arc::new(c.plan);
        let n = c.pixels;

        let mut fo = FrameOut::empty(plan.arena_bytes as usize, plan.devices.len());
        fo.epoch = plan.epoch;
        fo.plan = Some(plan.clone());
        fo.flags = FrameFlags::empty();
        fo.frame = FrameIndex(1);
        let r = vec![0.5f32; n];
        let z = vec![0.0f32; n];
        let planes = LinearPlanes {
            r: &r,
            g: &r,
            b: &z,
            w: &z,
        };
        let slots = vec![SlotState::with_doc([1.0; 4]); 64];
        install_black(&plan, &mut fo.encoded);
        run_color_pass(&plan, planes, &slots, &mut fo.encoded);
        let (mut writer, reader) = frame_bus(&fo);
        writer.publish();

        let overrides = Arc::new(OutputOverrides::new(true));
        let counters = Arc::new(OutputCounters::default());
        let stop = Arc::new(AtomicBool::new(false));
        let mut sched = OutputScheduler::new(reader, overrides.clone(), counters.clone())
            .with_stop(stop.clone());
        let pkg = OutputRtPackage::build(plan.clone());
        assert!(pkg.diagnostics().is_empty(), "{:?}", pkg.diagnostics());
        sched.install(Box::new(pkg));

        let clock = VirtualClock::auto_advancing(MonoNs(1_000_000_000));
        for _ in 0..8 {
            assert!(sched.run_once(&clock));
        }
        assert_eq!(sched.active_epoch(), Some(plan.epoch));
        let data = recv_artnet_dmx(&rx).expect("a data packet");
        // ReceiverGamma-encoded 0.5 is non-zero and identical on R and G; B is off.
        assert!(data[0] > 0);
        assert_eq!(data[0], data[1]);
        assert_eq!(data[2], 0);

        // Drain, then stop: the shutdown black frame must arrive.
        rx.set_read_timeout(Some(Duration::from_millis(50)))
            .expect("timeout");
        while recv_artnet_dmx(&rx).is_some() {}
        stop.store(true, Ordering::Release);
        assert!(!sched.run_once(&clock));
        rx.set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let black = recv_artnet_dmx(&rx).expect("black frame on shutdown");
        assert!(black.iter().all(|&b| b == 0));
        let snap = counters.snapshot_full();
        assert!(snap.packets > 0, "{snap:?}");
    }
}

/// `/outputs/{c}/white_amount` (04 §6 stage 5, M1 04-7) is a live slot of RGBW ports that use
/// the controller's default profile: the colour pass reads it without a plan rebuild.
#[test]
fn white_amount_is_a_live_slot_of_rgbw_ports() {
    let mut stage = Stage::default();
    let p = line(1, 2);
    stage.emitter_order.push_back(EmitterId::Prop(p.id));
    stage.props.insert(p.id, p);
    let c = controller(
        1,
        artnet(),
        vec![port(0, 1, "sk6812_rgbw", PortAddressing::Sequential)],
    );
    stage.controller_order.push_back(c.id);
    stage.controllers.insert(c.id, c);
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
    let table = params.build();
    let slot = table
        .slot(&lux_model::ParamPath::output_white_amount(cid(1)))
        .expect("white_amount slot");
    assert!(plan.brightness.iter().any(|b| b.white == Some(slot)));

    let n = pixels.len() as usize;
    let (r, g, b, w) = (
        vec![0.6f32; n],
        vec![0.4f32; n],
        vec![0.2f32; n],
        vec![0.0f32; n],
    );
    let planes = LinearPlanes {
        r: &r,
        g: &g,
        b: &b,
        w: &w,
    };
    let mut slots = table.initial_slots().to_vec();
    let encode = |slots: &[SlotState]| {
        let mut out = EncodedBuffers::new(plan.arena_bytes as usize, plan.devices.len());
        install_black(&plan, &mut out);
        run_color_pass(&plan, planes, slots, &mut out);
        let dev = &plan.devices[0];
        let start = dev.payload.start as usize + dev.packets[0].payload.start as usize;
        out.arena[start..start + 4].to_vec()
    };
    // Document value 1 (the default profile): all common white on W. GRBW wire order.
    assert_eq!(encode(&slots), [51, 102, 0, 51]);
    slots[slot.index()].resolved = [0.0; 4];
    assert_eq!(encode(&slots), [102, 153, 51, 0]);
    slots[slot.index()].resolved = [0.5; 4];
    assert_eq!(encode(&slots), [77, 128, 26, 26]);
}
