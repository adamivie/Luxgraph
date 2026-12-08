//! Incremental per-device plan compile and package hot-swap (04 §10.7, M1 "incremental
//! per-device compile … package hot-swap with seq carry-over").
//!
//! * The incremental planner produces exactly the plan a from-scratch compile produces, for
//!   random edit sequences (proptest), and only recompiles the controllers that changed.
//! * A hot-swap keeps sACN sequence numbers continuous on unchanged universes, terminates the
//!   universes that disappeared, shares sockets, activates exactly on the first frame of the new
//!   epoch and hands the old package back for retirement.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test fixtures

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lux_color::LinearPlanes;
use lux_core::clock::{Clock, VirtualClock};
use lux_core::id::{ControllerId, Id, PropId};
use lux_core::rt::SlotId;
use lux_core::rt::overrides::{FrameFlags, OutputOverrides};
use lux_core::rt::slot::SlotState;
use lux_core::time::{Epoch, FrameIndex, MonoNs};
use lux_ic::IcDb;
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};
use lux_model::{ParamTable, ParamTableBuilder};
use lux_output::decode::{Decoded, Protocol, decode};
use lux_output::frame::{FrameBusWriter, FrameOut, frame_bus};
use lux_output::plan::{OutputPlan, OutputPlanner, PlanCx, compile_output_plan};
use lux_output::{OutputCounters, OutputRtPackage, OutputScheduler, install_black, run_color_pass};
use lux_stage::{compile_patch, compile_pixel_table, prop_geometry};
use proptest::prelude::*;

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

fn port(prop: u128, ic: &str, universe: u16) -> Port {
    Port {
        index: 0,
        kind: PortKind::Pixel,
        addressing: PortAddressing::Absolute {
            universe,
            start_channel: 1,
        },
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

fn sacn_controller(n: u128, prop: u128, universe: u16, rx_port: u16) -> Controller {
    Controller {
        id: cid(n),
        name: format!("c{n}"),
        transport: Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: Some(rx_port),
        },
        output: serde_json::from_value::<ControllerOutput>(serde_json::json!({
            "protocol": { "type": "Sacn", "transport": "Unicast" }
        }))
        .expect("controller output"),
        ports: vec![port(prop, "ws2811", universe)],
        enabled: true,
        tags: Default::default(),
        vendor: None,
    }
}

fn stage(props: &[Prop], controllers: &[Controller]) -> Stage {
    let mut stage = Stage::default();
    for p in props {
        stage.emitter_order.push_back(EmitterId::Prop(p.id));
        stage.props.insert(p.id, p.clone());
    }
    for c in controllers {
        stage.controller_order.push_back(c.id);
        stage.controllers.insert(c.id, c.clone());
    }
    stage
}

struct Inputs {
    pixels: lux_stage::PixelTable,
    patch: lux_stage::PatchTable,
}

fn inputs(stage: &Stage) -> Inputs {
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
    let (pixels, _) = compile_pixel_table(stage, &geometry);
    let (patch, _) = compile_patch(stage, &pixels, None);
    Inputs { pixels, patch }
}

fn param_paths(t: &ParamTable) -> Vec<String> {
    (0..t.len())
        .map(|i| {
            let s = SlotId(u32::try_from(i).unwrap());
            format!(
                "{} {:?} {:?}",
                t.path(s).unwrap(),
                t.meta(s).unwrap(),
                t.doc_value(s).unwrap()
            )
        })
        .collect()
}

/// Everything observable about a plan and its param registrations.
fn observable(plan: &OutputPlan, params: ParamTableBuilder) -> (String, Vec<String>) {
    (format!("{plan:?}"), param_paths(&params.build()))
}

// ---------------------------------------------------------------------------------------------
// Incremental planner
// ---------------------------------------------------------------------------------------------

#[test]
fn planner_reuses_unchanged_devices() {
    let ics = IcDb::builtin().unwrap();
    let props = [line(1, 10), line(2, 20), line(3, 5)];
    let mut ctls = vec![
        sacn_controller(1, 1, 1, 5568),
        sacn_controller(2, 2, 2, 5568),
        sacn_controller(3, 3, 3, 5568),
    ];
    let s1 = stage(&props, &ctls);
    let i1 = inputs(&s1);
    let mut planner = OutputPlanner::new();
    let mut params = ParamTableBuilder::new();
    let cx1 = PlanCx::new(&ics, 40.0, Epoch(1));
    let p1 = planner.compile(&s1, &i1.patch, &i1.pixels, &mut params, &cx1);
    assert_eq!(planner.last_stats().compiled, 3);
    assert_eq!(p1.devices.len(), 3);

    // Unchanged: every unit and every placed DevicePlan is reused.
    let mut params = ParamTableBuilder::new();
    let cx2 = PlanCx::new(&ics, 40.0, Epoch(2));
    let p2 = planner.compile(&s1, &i1.patch, &i1.pixels, &mut params, &cx2);
    let st = planner.last_stats();
    assert_eq!((st.compiled, st.reused, st.plans_shared), (0, 3, 3));
    for (a, b) in p1.devices.iter().zip(p2.devices.iter()) {
        assert!(Arc::ptr_eq(a, b));
    }
    assert_eq!(p2.epoch, Epoch(2));
    assert!(p2.diagnostics.iter().all(|d| d.epoch == Epoch(2)));

    // Edit the last controller only: one unit recompiled, the others keep their plan Arc.
    ctls[2].output.brightness = 0.5;
    let s3 = stage(&props, &ctls);
    let i3 = inputs(&s3);
    let mut params = ParamTableBuilder::new();
    let cx3 = PlanCx::new(&ics, 40.0, Epoch(3));
    let p3 = planner.compile(&s3, &i3.patch, &i3.pixels, &mut params, &cx3);
    let st = planner.last_stats();
    assert_eq!((st.compiled, st.reused), (1, 2));
    assert!(Arc::ptr_eq(&p2.devices[0], &p3.devices[0]));
    assert!(Arc::ptr_eq(&p2.devices[1], &p3.devices[1]));
    let table = params.build();
    let slot = table
        .slot(&lux_model::ParamPath::output_brightness(cid(3)))
        .unwrap();
    assert_eq!(table.doc_value(slot).unwrap()[0], 0.5);
}

#[derive(Clone, Debug)]
enum Edit {
    Universe(usize, u16),
    Brightness(usize, u8),
    Enabled(usize, bool),
    Ic(usize, bool),
    Nodes(usize, u32),
    Remove(usize),
}

fn arb_edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (0usize..4, 1u16..12).prop_map(|(i, u)| Edit::Universe(i, u)),
        (0usize..4, 0u8..=10).prop_map(|(i, b)| Edit::Brightness(i, b)),
        (0usize..4, any::<bool>()).prop_map(|(i, e)| Edit::Enabled(i, e)),
        (0usize..4, any::<bool>()).prop_map(|(i, e)| Edit::Ic(i, e)),
        (0usize..4, 1u32..300).prop_map(|(i, n)| Edit::Nodes(i, n)),
        (0usize..4).prop_map(Edit::Remove),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// The incremental planner is observationally identical to a from-scratch compile after
    /// any sequence of edits (plan, diagnostics and brightness param registrations).
    #[test]
    fn incremental_plan_equals_scratch(edits in proptest::collection::vec(arb_edit(), 1..12)) {
        let ics = IcDb::builtin().unwrap();
        let mut props: Vec<Prop> = (1..=4).map(|n| line(n, 8 * n as u32)).collect();
        let mut ctls: Vec<Option<Controller>> =
            (1..=4).map(|n| Some(sacn_controller(n, n, n as u16, 5568))).collect();
        let mut planner = OutputPlanner::new();
        for (k, e) in edits.iter().enumerate() {
            match *e {
                Edit::Universe(i, u) => {
                    if let Some(c) = ctls[i].as_mut() {
                        c.ports[0].addressing = PortAddressing::Absolute { universe: u, start_channel: 1 };
                    }
                }
                Edit::Brightness(i, b) => {
                    if let Some(c) = ctls[i].as_mut() {
                        c.output.brightness = f32::from(b) / 10.0;
                    }
                }
                Edit::Enabled(i, on) => {
                    if let Some(c) = ctls[i].as_mut() {
                        c.enabled = on;
                    }
                }
                Edit::Ic(i, rgbw) => {
                    if let Some(c) = ctls[i].as_mut() {
                        c.ports[0].ic = Some(if rgbw { "sk6812_rgbw" } else { "ws2811" }.to_owned());
                    }
                }
                Edit::Nodes(i, n) => {
                    if let PropModel::Line(l) = &mut props[i].model {
                        l.nodes = n;
                    }
                }
                Edit::Remove(i) => ctls[i] = None,
            }
            let live: Vec<Controller> = ctls.iter().flatten().cloned().collect();
            let st = stage(&props, &live);
            let inp = inputs(&st);
            let cx = PlanCx::new(&ics, 40.0, Epoch(k as u64 + 1));
            let mut pa = ParamTableBuilder::new();
            let inc = planner.compile(&st, &inp.patch, &inp.pixels, &mut pa, &cx);
            let mut pb = ParamTableBuilder::new();
            let scratch = compile_output_plan(&st, &inp.patch, &inp.pixels, &mut pb, &cx);
            prop_assert_eq!(observable(&inc, pa), observable(&scratch, pb));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Package hot-swap over loopback
// ---------------------------------------------------------------------------------------------

/// One received sACN data packet.
#[derive(Clone, Debug)]
struct SacnPkt {
    universe: u16,
    sequence: u8,
    terminated: bool,
}

fn drain_sacn(sock: &UdpSocket) -> Vec<SacnPkt> {
    let mut out = Vec::new();
    let mut buf = [0u8; 1500];
    while let Ok(n) = sock.recv(&mut buf) {
        if let Ok(Decoded::SacnData {
            universe,
            sequence,
            terminated,
            ..
        }) = decode(Protocol::Sacn, &buf[..n])
        {
            out.push(SacnPkt {
                universe,
                sequence,
                terminated,
            });
        }
    }
    out
}

/// Writes and publishes one frame of `plan` (all pixels at `level`).
fn publish(bus: &mut FrameBusWriter, plan: &Arc<OutputPlan>, n_px: usize, frame: u64, level: f32) {
    let fo = bus.back();
    if fo.encoded.capacity() < plan.arena_bytes as usize
        || fo.encoded.written.len() < plan.devices.len()
    {
        fo.encoded =
            lux_output::EncodedBuffers::new(plan.arena_bytes as usize * 2, plan.devices.len() * 2);
    }
    let r = vec![level; n_px];
    let z = vec![0.0f32; n_px];
    let planes = LinearPlanes {
        r: &r,
        g: &r,
        b: &z,
        w: &z,
    };
    let slots = vec![SlotState::with_doc([1.0; 4]); 64];
    install_black(plan, &mut fo.encoded);
    run_color_pass(plan, planes, &slots, &mut fo.encoded);
    fo.epoch = plan.epoch;
    fo.plan = Some(Arc::clone(plan));
    fo.flags = FrameFlags::empty();
    fo.frame = FrameIndex(frame);
    bus.publish();
}

fn receiver() -> UdpSocket {
    let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind receiver");
    s.set_read_timeout(Some(Duration::from_millis(30)))
        .expect("timeout");
    s
}

fn assert_continuous(seqs: &[u8], what: &str) {
    assert!(seqs.len() > 4, "{what}: too few packets ({})", seqs.len());
    for w in seqs.windows(2) {
        assert_eq!(
            w[1],
            w[0].wrapping_add(1),
            "{what}: sequence jumps from {} to {} ({seqs:?})",
            w[0],
            w[1]
        );
    }
}

#[test]
fn hot_swap_keeps_sacn_sequences_and_terminates_removed_universes() {
    let rx_a = receiver();
    let rx_b = receiver();
    let port_a = rx_a.local_addr().unwrap().port();
    let port_b = rx_b.local_addr().unwrap().port();
    let ics = IcDb::builtin().unwrap();
    let props = [line(1, 10), line(2, 10)];

    // Epoch 1: A on universe 1, B on universe 2.
    let mut ctls = vec![
        sacn_controller(1, 1, 1, port_a),
        sacn_controller(2, 2, 2, port_b),
    ];
    let s1 = stage(&props, &ctls);
    let i1 = inputs(&s1);
    let n_px = i1.pixels.len as usize;
    let mut planner = OutputPlanner::new();
    let mut params = ParamTableBuilder::new();
    let plan1 = Arc::new(planner.compile(
        &s1,
        &i1.patch,
        &i1.pixels,
        &mut params,
        &PlanCx::new(&ics, 40.0, Epoch(1)),
    ));
    let pkg1 = OutputRtPackage::build_with(Arc::clone(&plan1), None);
    assert!(pkg1.diagnostics().is_empty(), "{:?}", pkg1.diagnostics());
    let mirror1 = pkg1.mirror();
    let addrs1 = pkg1.socket_addrs();

    let (mut bus, reader) = frame_bus(&FrameOut::empty(
        plan1.arena_bytes as usize * 2,
        plan1.devices.len() * 2,
    ));
    publish(&mut bus, &plan1, n_px, 1, 0.5);
    let overrides = Arc::new(OutputOverrides::new(true));
    let counters = Arc::new(OutputCounters::default());
    let mut sched = OutputScheduler::new(reader, overrides, Arc::clone(&counters))
        .with_spin_window(Duration::ZERO);
    sched.install(Box::new(pkg1));
    let clock = VirtualClock::auto_advancing(MonoNs(1_000_000_000));
    let mut frame = 1;
    for i in 0..60 {
        assert!(sched.run_once(&clock));
        if i % 4 == 0 {
            frame += 1;
            publish(&mut bus, &plan1, n_px, frame, 0.5);
        }
    }
    assert_eq!(sched.active_epoch(), Some(Epoch(1)));

    // Epoch 2: B moves to universe 5; A is untouched.
    ctls[1].ports[0].addressing = PortAddressing::Absolute {
        universe: 5,
        start_channel: 1,
    };
    let s2 = stage(&props, &ctls);
    let i2 = inputs(&s2);
    let mut params = ParamTableBuilder::new();
    let plan2 = Arc::new(planner.compile(
        &s2,
        &i2.patch,
        &i2.pixels,
        &mut params,
        &PlanCx::new(&ics, 40.0, Epoch(2)),
    ));
    let st = planner.last_stats();
    assert_eq!((st.compiled, st.reused), (1, 1));
    assert!(Arc::ptr_eq(&plan1.devices[0], &plan2.devices[0]));
    let pkg2 = OutputRtPackage::build_with(Arc::clone(&plan2), Some(&mirror1));
    assert_eq!(
        pkg2.socket_addrs(),
        addrs1,
        "sockets are shared, not re-opened"
    );
    sched.install(Box::new(pkg2));

    // Frames of epoch 1 still arrive: the new package must not activate yet (01 S2).
    for i in 0..20 {
        assert!(sched.run_once(&clock));
        if i % 4 == 0 {
            frame += 1;
            publish(&mut bus, &plan1, n_px, frame, 0.5);
        }
    }
    assert_eq!(sched.active_epoch(), Some(Epoch(1)));
    assert_eq!(counters.activations.load(Ordering::Relaxed), 1);

    // First frame of epoch 2: activation.
    frame += 1;
    publish(&mut bus, &plan2, n_px, frame, 0.7);
    assert!(sched.run_once(&clock));
    assert_eq!(sched.active_epoch(), Some(Epoch(2)));
    assert_eq!(counters.active_epoch.load(Ordering::Acquire), 2);
    for i in 0..60 {
        assert!(sched.run_once(&clock));
        if i % 4 == 0 {
            frame += 1;
            publish(&mut bus, &plan2, n_px, frame, 0.7);
        }
    }
    let retired = sched.take_retired();
    assert_eq!(retired.len(), 1, "the old package is handed back");
    assert_eq!(retired[0].epoch(), Epoch(1));
    drop(retired);
    sched.shutdown(&clock);

    // A: one continuous sequence across the swap (shutdown terminations included).
    let a = drain_sacn(&rx_a);
    assert!(a.iter().all(|p| p.universe == 1));
    let live_a: Vec<u8> = a.iter().map(|p| p.sequence).collect();
    assert_continuous(&live_a, "controller A universe 1");

    // B: universe 2 continuous until it is terminated ×3 at the swap; universe 5 starts.
    let b = drain_sacn(&rx_b);
    let u2: Vec<&SacnPkt> = b.iter().filter(|p| p.universe == 2).collect();
    let u5: Vec<&SacnPkt> = b.iter().filter(|p| p.universe == 5).collect();
    assert_continuous(
        &u2.iter().map(|p| p.sequence).collect::<Vec<_>>(),
        "controller B universe 2",
    );
    let terminated = u2.iter().filter(|p| p.terminated).count();
    assert_eq!(
        terminated, 3,
        "removed universe gets 3 stream-terminated packets"
    );
    assert!(u2.iter().rev().take(3).all(|p| p.terminated));
    assert!(!u5.is_empty(), "the new universe is sent");
    assert_eq!(u5[0].sequence, 1, "a new universe starts a new sequence");
    assert_continuous(
        &u5.iter().map(|p| p.sequence).collect::<Vec<_>>(),
        "controller B universe 5",
    );
    // Every universe-2 packet precedes every universe-5 packet.
    let last2 = b.iter().rposition(|p| p.universe == 2).unwrap();
    let first5 = b.iter().position(|p| p.universe == 5).unwrap();
    assert!(last2 < first5);
}

#[test]
fn removed_device_gets_black_and_termination() {
    let rx_a = receiver();
    let rx_b = receiver();
    let ics = IcDb::builtin().unwrap();
    let props = [line(1, 4), line(2, 4)];
    let ctls = vec![
        sacn_controller(1, 1, 1, rx_a.local_addr().unwrap().port()),
        sacn_controller(2, 2, 2, rx_b.local_addr().unwrap().port()),
    ];
    let s1 = stage(&props, &ctls);
    let i1 = inputs(&s1);
    let n_px = i1.pixels.len as usize;
    let mut planner = OutputPlanner::new();
    let plan1 = Arc::new(planner.compile(
        &s1,
        &i1.patch,
        &i1.pixels,
        &mut ParamTableBuilder::new(),
        &PlanCx::new(&ics, 40.0, Epoch(1)),
    ));
    let pkg1 = OutputRtPackage::build(Arc::clone(&plan1));
    let mirror = pkg1.mirror();
    let (mut bus, reader) = frame_bus(&FrameOut::empty(4096, 8));
    publish(&mut bus, &plan1, n_px, 1, 1.0);
    let counters = Arc::new(OutputCounters::default());
    let mut sched = OutputScheduler::new(
        reader,
        Arc::new(OutputOverrides::new(true)),
        Arc::clone(&counters),
    )
    .with_spin_window(Duration::ZERO);
    sched.install(Box::new(pkg1));
    let clock = VirtualClock::auto_advancing(MonoNs(1_000_000_000));
    for _ in 0..20 {
        assert!(sched.run_once(&clock));
    }

    // Controller B is deleted.
    let s2 = stage(&props, &ctls[..1]);
    let i2 = inputs(&s2);
    let plan2 = Arc::new(planner.compile(
        &s2,
        &i2.patch,
        &i2.pixels,
        &mut ParamTableBuilder::new(),
        &PlanCx::new(&ics, 40.0, Epoch(2)),
    ));
    sched.install(Box::new(OutputRtPackage::build_with(
        Arc::clone(&plan2),
        Some(&mirror),
    )));
    publish(&mut bus, &plan2, n_px, 2, 1.0);
    for _ in 0..20 {
        assert!(sched.run_once(&clock));
    }
    assert_eq!(sched.active_epoch(), Some(Epoch(2)));
    let b = drain_sacn(&rx_b);
    let tail: Vec<&SacnPkt> = b.iter().rev().take(4).collect();
    assert_eq!(tail.len(), 4);
    assert!(tail[..3].iter().all(|p| p.terminated));
    assert!(
        !tail[3].terminated,
        "one black frame precedes the terminations"
    );
    assert_continuous(
        &b.iter().map(|p| p.sequence).collect::<Vec<_>>(),
        "removed device",
    );
    sched.shutdown(&clock);
    drop(rx_a);
}

/// Runs one scheduler for `span` of virtual time with 2 sACN devices, publishing a render frame
/// every 4 wakes and (if `swap_every > 0`) installing a package for a new epoch with the same
/// stage every `swap_every` wakes. Every wake is 200 µs late, as on a real clock. Returns
/// `(device frames sent, swaps activated)`.
fn run_with_swaps(swap_every: u32, span: Duration) -> (u64, u64) {
    let rx_a = receiver();
    let rx_b = receiver();
    let ics = IcDb::builtin().unwrap();
    let props = [line(1, 10), line(2, 10)];
    let ctls = vec![
        sacn_controller(1, 1, 1, rx_a.local_addr().unwrap().port()),
        sacn_controller(2, 2, 2, rx_b.local_addr().unwrap().port()),
    ];
    let s = stage(&props, &ctls);
    let inp = inputs(&s);
    let n_px = inp.pixels.len as usize;
    let mut planner = OutputPlanner::new();
    let mut epoch = 1u64;
    let compile = |planner: &mut OutputPlanner, e: u64| {
        let mut params = ParamTableBuilder::new();
        Arc::new(planner.compile(
            &s,
            &inp.patch,
            &inp.pixels,
            &mut params,
            &PlanCx::new(&ics, 40.0, Epoch(e)),
        ))
    };
    let mut plan = compile(&mut planner, epoch);
    let pkg = OutputRtPackage::build_with(Arc::clone(&plan), None);
    let mut mirror = pkg.mirror();
    let (mut bus, reader) = frame_bus(&FrameOut::empty(
        plan.arena_bytes as usize * 2,
        plan.devices.len() * 2,
    ));
    publish(&mut bus, &plan, n_px, 1, 0.5);
    let overrides = Arc::new(OutputOverrides::new(true));
    let counters = Arc::new(OutputCounters::default());
    let mut sched = OutputScheduler::new(reader, overrides, Arc::clone(&counters))
        .with_spin_window(Duration::ZERO);
    sched.install(Box::new(pkg));
    let start = MonoNs(1_000_000_000);
    let clock = VirtualClock::auto_advancing(start);
    let end = start.add_ns(u64::try_from(span.as_nanos()).unwrap());
    let mut frame = 1u64;
    let mut wakes = 0u32;
    // Warm-up: let the first package activate and settle.
    for _ in 0..8 {
        assert!(sched.run_once(&clock));
    }
    let base = counters.device_frames.load(Ordering::Relaxed);
    let t0 = clock.now();
    while clock.now() < end {
        clock.advance(Duration::from_micros(200));
        assert!(sched.run_once(&clock));
        wakes += 1;
        if swap_every > 0 && wakes.is_multiple_of(swap_every) {
            epoch += 1;
            plan = compile(&mut planner, epoch);
            let pkg = OutputRtPackage::build_with(Arc::clone(&plan), Some(&mirror));
            mirror = pkg.mirror();
            sched.install(Box::new(pkg));
            drop(sched.take_retired());
        }
        if wakes.is_multiple_of(4) || swap_every > 0 && wakes.is_multiple_of(swap_every) {
            frame += 1;
            publish(&mut bus, &plan, n_px, frame, 0.5);
        }
    }
    let sent = counters.device_frames.load(Ordering::Relaxed) - base;
    let elapsed = clock.now().0 - t0.0;
    sched.shutdown(&clock);
    drop((rx_a, rx_b));
    // Normalise to the same elapsed time (the runs end on slightly different wakes).
    let per_s = sent as f64 * 1.0e9 / elapsed as f64;
    (
        per_s.round() as u64,
        counters.activations.load(Ordering::Relaxed),
    )
}

/// M1d edit storm regression: a package swap must never skip a device frame. Every device
/// keeps sending at its full rate however often packages are swapped (before the fix, each
/// activation discarded the old package's queued frame and resumed one grid index later).
#[test]
fn swaps_never_skip_device_frames() {
    let span = Duration::from_secs(4);
    let (steady, one) = run_with_swaps(0, span);
    let (stormy, swaps) = run_with_swaps(10, span);
    assert_eq!(one, 1);
    assert!(swaps > 20, "{swaps} activations");
    // 2 devices at 40 Hz; allow one frame per device of rounding.
    assert!(
        steady.abs_diff(stormy) <= 2,
        "device frames/s: {steady} steady vs {stormy} with {swaps} swaps"
    );
}
