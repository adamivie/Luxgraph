//! 09 Part C patching on real plans: C.2 golden address tables (170/128 per universe, split
//! on/off, `port_alignment` both ways, pins, DDP offsets), the AddressMap invariants
//! (`find(lookup(p)) == p`, "auto never overlaps", map agrees with the encoded bytes) and the
//! C.5 guardrails S0806–S0809 with fixes that apply and clear.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test fixtures fail loudly

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use lux_color::LinearPlanes;
use lux_core::id::{ControllerId, Id, PropId};
use lux_core::rt::slot::SlotState;
use lux_core::time::Epoch;
use lux_ic::IcDb;
use lux_model::ParamTableBuilder;
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::patch::{ControllerModelRef, StartAddress};
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};
use lux_output::address::{AddrPart, AddressMap, Found};
use lux_output::frame::EncodedBuffers;
use lux_output::guardrails::{self, FixEdit, Guardrail};
use lux_output::plan::{OutputPlan, PlanCx, RunStatus, compile_output_plan};
use lux_output::{install_black, run_color_pass};
use lux_stage::{PatchTable, compile_patch, compile_pixel_table, prop_geometry};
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

fn run(prop: u128, start: StartAddress) -> PortRun {
    PortRun::String {
        emitter: EmitterId::Prop(pid(prop)),
        string: 0,
        nodes: None,
        mirror: false,
        start,
    }
}

fn pin(universe: u16, channel: u16) -> StartAddress {
    StartAddress::Pin { universe, channel }
}

fn port(index: u16, ic: &str, runs: Vec<PortRun>) -> Port {
    Port {
        index,
        kind: PortKind::Pixel,
        addressing: PortAddressing::Sequential,
        ic: Some(ic.to_owned()),
        color_order: None,
        null_pixels_start: 0,
        null_pixels_end: 0,
        reverse: false,
        grouping: Default::default(),
        output: Default::default(),
        max_pixels: None,
        runs,
    }
}

fn controller(n: u128, protocol: serde_json::Value, ports: Vec<Port>) -> Controller {
    Controller {
        id: cid(n),
        name: format!("c{n}"),
        transport: Transport::Udp {
            ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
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

fn artnet() -> serde_json::Value {
    serde_json::json!({ "type": "ArtNet" })
}

fn sacn(split: bool) -> serde_json::Value {
    serde_json::json!({ "type": "Sacn", "layout": { "split_pixels": split } })
}

fn stage(props: Vec<Prop>, controllers: Vec<Controller>) -> Stage {
    let mut stage = Stage::default();
    for p in props {
        stage.emitter_order.push_back(EmitterId::Prop(p.id));
        stage.props.insert(p.id, p);
    }
    for c in controllers {
        stage.controller_order.push_back(c.id);
        stage.controllers.insert(c.id, c);
    }
    stage
}

struct Built {
    plan: OutputPlan,
    patch: PatchTable,
    pixels: u32,
}

fn build(stage: &Stage) -> Built {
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
    let ics = IcDb::builtin().expect("builtin ic db");
    let mut params = ParamTableBuilder::new();
    let cx = PlanCx::new(&ics, 40.0, Epoch(1));
    let plan = compile_output_plan(stage, &patch, &pixels, &mut params, &cx);
    Built {
        plan,
        patch,
        pixels: pixels.len,
    }
}

fn map_of(b: &Built) -> AddressMap {
    AddressMap::build(&b.plan, &b.patch, b.pixels)
}

/// Golden text: one line per universe span / stream span.
fn table(map: &AddressMap) -> String {
    let mut s = String::new();
    for us in &map.by_universe {
        for sp in &us.spans {
            let _ = writeln!(
                s,
                "U{} ch{}+{} px{}{} p{}{}",
                us.universe,
                sp.channel,
                sp.len,
                sp.first_pixel,
                if sp.step < 0 { "-" } else { "+" },
                sp.port,
                if sp.skip > 0 {
                    format!(" skip{}", sp.skip)
                } else {
                    String::new()
                }
            );
        }
    }
    for ss in &map.by_stream {
        for sp in &ss.spans {
            let _ = writeln!(
                s,
                "B{}+{} px{}{} p{}",
                sp.byte,
                sp.len,
                sp.first_pixel,
                if sp.step < 0 { "-" } else { "+" },
                sp.port
            );
        }
    }
    s
}

fn codes(plan: &OutputPlan) -> Vec<&str> {
    plan.diagnostics.iter().map(|d| d.code.as_ref()).collect()
}

fn part(universe: u16, channel: u16, len: u8, component0: u8) -> AddrPart {
    AddrPart {
        universe,
        channel,
        len,
        component0,
    }
}

// ---------------------------------------------------------------- C.2 golden tables

#[test]
fn golden_rgb_170_per_universe() {
    let s = stage(
        vec![line(1, 200)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, "ws2811", vec![run(1, StartAddress::Auto)])],
        )],
    );
    let m = map_of(&build(&s));
    assert_eq!(table(&m), "U0 ch1+510 px0+ p0\nU1 ch1+90 px170+ p0\n");
    assert_eq!(m.lookup(169).unwrap().parts[..], [part(0, 508, 3, 0)]);
    assert_eq!(m.lookup(170).unwrap().parts[..], [part(1, 1, 3, 0)]);
    let sum = &m.summary()[0];
    assert_eq!(
        (sum.universes, sum.pixels, sum.channels),
        (Some((0, 1)), 200, 600)
    );
}

#[test]
fn golden_rgbw_128_per_universe() {
    let s = stage(
        vec![line(1, 200)],
        vec![controller(
            1,
            artnet(),
            vec![port(0, "sk6812_rgbw", vec![run(1, StartAddress::Auto)])],
        )],
    );
    let m = map_of(&build(&s));
    assert_eq!(table(&m), "U0 ch1+512 px0+ p0\nU1 ch1+288 px128+ p0\n");
    assert_eq!(m.lookup(128).unwrap().parts[..], [part(1, 1, 4, 0)]);
}

#[test]
fn golden_split_off_and_on() {
    let off = stage(
        vec![line(1, 200)],
        vec![controller(
            1,
            sacn(false),
            vec![port(0, "ws2811", vec![run(1, StartAddress::Auto)])],
        )],
    );
    assert_eq!(
        table(&map_of(&build(&off))),
        "U1 ch1+510 px0+ p0\nU2 ch1+90 px170+ p0\n"
    );
    let on = stage(
        vec![line(1, 200)],
        vec![controller(
            1,
            sacn(true),
            vec![port(0, "ws2811", vec![run(1, StartAddress::Auto)])],
        )],
    );
    let b = build(&on);
    assert!(
        !codes(&b.plan).contains(&"W0425"),
        "{:?}",
        b.plan.diagnostics
    );
    let m = map_of(&b);
    // 600 bytes: 512 in U1 (pixel 170 straddles: 2 bytes in U1, 1 in U2), 88 in U2.
    assert_eq!(table(&m), "U1 ch1+512 px0+ p0\nU2 ch1+88 px170+ p0 skip2\n");
    assert_eq!(
        m.lookup(170).unwrap().parts[..],
        [part(1, 511, 2, 0), part(2, 1, 1, 2)]
    );
    assert_eq!(m.lookup(171).unwrap().parts[..], [part(2, 2, 3, 0)]);
    assert_eq!(
        m.find_component(cid(1), 2, 1),
        Some(Found {
            pixel: 170,
            component: 2,
            port: 0
        })
    );
    assert_eq!(m.find(cid(1), 2, 2), Some(171));
    // Packets: U1 carries 512 bytes, U2 88.
    let dev = &b.plan.devices[0];
    let lens: Vec<_> = dev.packets.iter().map(|p| p.payload.len()).collect();
    assert_eq!(lens, [512, 88]);
}

#[test]
fn golden_port_alignment_both_ways() {
    let props = || vec![line(1, 10), line(2, 10)];
    let ports = || {
        vec![
            port(0, "ws2811", vec![run(1, StartAddress::Auto)]),
            port(1, "ws2811", vec![run(2, StartAddress::Auto)]),
        ]
    };
    let new_universe = stage(props(), vec![controller(1, artnet(), ports())]);
    assert_eq!(
        table(&map_of(&build(&new_universe))),
        "U0 ch1+30 px0+ p0\nU1 ch1+30 px10+ p1\n"
    );
    let cont = stage(
        props(),
        vec![controller(
            1,
            serde_json::json!({ "type": "ArtNet", "layout": { "port_alignment": "continue" } }),
            ports(),
        )],
    );
    assert_eq!(
        table(&map_of(&build(&cont))),
        "U0 ch1+30 px0+ p0\nU0 ch31+30 px10+ p1\n"
    );
}

#[test]
fn golden_continue_alignment_respects_pixel_boundaries() {
    // Port 0 ends at channel 507 (169 px); port 1 continues: one more pixel fits (508–510),
    // the next starts universe 1.
    let s = stage(
        vec![line(1, 169), line(2, 3)],
        vec![controller(
            1,
            serde_json::json!({ "type": "ArtNet", "layout": { "port_alignment": "continue" } }),
            vec![
                port(0, "ws2811", vec![run(1, StartAddress::Auto)]),
                port(1, "ws2811", vec![run(2, StartAddress::Auto)]),
            ],
        )],
    );
    assert_eq!(
        table(&map_of(&build(&s))),
        "U0 ch1+507 px0+ p0\nU0 ch508+3 px169+ p1\nU1 ch1+6 px170+ p1\n"
    );
}

#[test]
fn golden_pins_move_the_cursor() {
    let s = stage(
        vec![line(1, 10), line(2, 10), line(3, 10), line(4, 5)],
        vec![controller(
            1,
            artnet(),
            vec![
                port(
                    0,
                    "ws2811",
                    vec![
                        run(1, StartAddress::Auto),
                        run(2, pin(5, 100)),
                        run(3, StartAddress::Auto),
                    ],
                ),
                // Sequential + NewUniverse: after the highest universe used (U5).
                port(1, "ws2811", vec![run(4, StartAddress::Auto)]),
            ],
        )],
    );
    let b = build(&s);
    assert!(b.plan.guardrails.is_empty(), "{:?}", b.plan.diagnostics);
    assert_eq!(
        table(&map_of(&b)),
        "U0 ch1+30 px0+ p0\nU5 ch100+60 px10+ p0\nU6 ch1+15 px30+ p1\n"
    );
}

#[test]
fn golden_ddp_byte_offsets() {
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            serde_json::json!({ "type": "Ddp" }),
            vec![
                port(0, "ws2811", vec![run(1, StartAddress::Auto)]),
                port(1, "sk6812_rgbw", vec![run(2, StartAddress::Auto)]),
            ],
        )],
    );
    let m = map_of(&build(&s));
    assert_eq!(table(&m), "B0+30 px0+ p0\nB30+40 px10+ p1\n");
    let a = m.lookup(10).unwrap();
    assert_eq!((a.byte, a.parts.len(), a.port, a.node), (Some(30), 0, 1, 0));
    assert_eq!(
        m.find_byte(cid(1), 33),
        Some(Found {
            pixel: 10,
            component: 3,
            port: 1
        })
    );
}

#[test]
fn golden_nulls_and_reverse() {
    let mut p = port(0, "ws2811", vec![run(1, StartAddress::Auto)]);
    p.null_pixels_start = 2;
    p.reverse = true;
    let s = stage(vec![line(1, 4)], vec![controller(1, artnet(), vec![p])]);
    let m = map_of(&build(&s));
    // Reversed: pixels 3,2,1,0 first, then the two nulls (not in the map).
    assert_eq!(table(&m), "U0 ch1+12 px3- p0\n");
    assert_eq!(m.lookup(3).unwrap().node, 0);
    assert_eq!(m.find(cid(1), 0, 13), None);
}

// ---------------------------------------------------------------- invariants

/// Unique 8-bit codes per pixel and channel (exact under the Linear encode).
fn code(p: u32, ch: u32) -> u8 {
    u8::try_from((p * 7 + ch * 53) % 251 + 1).unwrap_or(1)
}

fn check_invariants(b: &Built) {
    let m = map_of(b);
    // find(lookup(p)) == p for every part and channel, with the right component.
    for p in 0..b.pixels {
        let Some(a) = m.lookup(p) else { continue };
        for part in &a.parts {
            for k in 0..u16::from(part.len) {
                let f = m.find_component(a.controller, part.universe, part.channel + k);
                assert_eq!(
                    f,
                    Some(Found {
                        pixel: p,
                        component: part.component0 + u8::try_from(k).unwrap(),
                        port: a.port
                    }),
                    "pixel {p} part {part:?} channel +{k}"
                );
            }
        }
        if let Some(byte) = a.byte {
            assert_eq!(m.find_byte(a.controller, byte).map(|f| f.pixel), Some(p));
        }
    }
    // Spans of one (controller, universe) are sorted and never overlap.
    for us in &m.by_universe {
        for w in us.spans.windows(2) {
            assert!(
                u32::from(w[0].channel) + u32::from(w[0].len) <= u32::from(w[1].channel),
                "{us:?}"
            );
        }
    }
    // The map agrees with the bytes the colour pass writes (RGB ports).
    let n = b.pixels as usize;
    let planes: [Vec<f32>; 3] = std::array::from_fn(|c| {
        (0..b.pixels)
            .map(|p| f32::from(code(p, u32::try_from(c).unwrap())) / 255.0)
            .collect()
    });
    let w = vec![0.0f32; n];
    let lp = LinearPlanes {
        r: &planes[0],
        g: &planes[1],
        b: &planes[2],
        w: &w,
    };
    let slots = vec![SlotState::with_doc([1.0; 4]); 256];
    let mut out = EncodedBuffers::new(b.plan.arena_bytes as usize, b.plan.devices.len());
    install_black(&b.plan, &mut out);
    run_color_pass(&b.plan, lp, &slots, &mut out);
    for p in 0..b.pixels {
        let Some(a) = m.lookup(p) else { continue };
        if a.bytes_per_px != 3 {
            continue;
        }
        let dev = b
            .plan
            .devices
            .iter()
            .find(|d| d.id == a.controller)
            .unwrap();
        for part in &a.parts {
            let pkt = dev
                .packets
                .iter()
                .find(|k| k.universe == part.universe)
                .expect("packet of the part's universe");
            for k in 0..usize::from(part.len) {
                let at = dev.payload.start as usize
                    + pkt.payload.start as usize
                    + usize::from(part.channel - 1)
                    + k;
                let letter = a.order.as_bytes()[usize::from(part.component0) + k];
                let ch = match letter {
                    b'R' => 0,
                    b'G' => 1,
                    _ => 2,
                };
                assert_eq!(out.arena[at], code(p, ch), "pixel {p} part {part:?} +{k}");
            }
        }
    }
}

#[derive(Clone, Debug)]
struct RunSpec {
    nodes: u32,
    pin: Option<(u16, u16)>,
}

#[derive(Clone, Debug)]
struct PortSpec {
    rgbw: bool,
    nulls: u16,
    runs: Vec<RunSpec>,
}

#[derive(Clone, Debug)]
struct RigSpec {
    sacn: bool,
    split: bool,
    cont: bool,
    ports: Vec<PortSpec>,
}

fn run_spec(pins: bool) -> impl Strategy<Value = RunSpec> {
    let pin = if pins {
        prop::option::weighted(0.3, (0u16..6, 1u16..=512)).boxed()
    } else {
        Just(None).boxed()
    };
    (1u32..400, pin).prop_map(|(nodes, pin)| RunSpec { nodes, pin })
}

fn rig_spec(pins: bool) -> impl Strategy<Value = RigSpec> {
    let port = (
        any::<bool>(),
        0u16..3,
        prop::collection::vec(run_spec(pins), 1..4),
    )
        .prop_map(|(rgbw, nulls, runs)| PortSpec { rgbw, nulls, runs });
    (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop::collection::vec(port, 1..4),
    )
        .prop_map(|(sacn, split, cont, ports)| RigSpec {
            sacn,
            split,
            cont,
            ports,
        })
}

fn rig(spec: &RigSpec, controllers: u128) -> Stage {
    let mut props = Vec::new();
    let mut ctls = Vec::new();
    let mut next = 1u128;
    for c in 1..=controllers {
        let mut ports = Vec::new();
        for (i, ps) in spec.ports.iter().enumerate() {
            let mut runs = Vec::new();
            for r in &ps.runs {
                props.push(line(next, r.nodes));
                let start = r.pin.map_or(StartAddress::Auto, |(u, ch)| {
                    pin(u + u16::from(spec.sacn), ch)
                });
                runs.push(run(next, start));
                next += 1;
            }
            let mut p = port(
                u16::try_from(i).unwrap(),
                if ps.rgbw { "sk6812_rgbw" } else { "ws2812b" },
                runs,
            );
            p.null_pixels_start = ps.nulls;
            ports.push(p);
        }
        let protocol = serde_json::json!({
            "type": if spec.sacn { "Sacn" } else { "ArtNet" },
            "layout": {
                "split_pixels": spec.split,
                "port_alignment": if spec.cont { "continue" } else { "new_universe" },
            }
        });
        ctls.push(controller(c, protocol, ports));
    }
    stage(props, ctls)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// `find(lookup(p)) == p`, the map matches the encoded bytes, with pins on two
    /// controllers.
    #[test]
    fn find_lookup_roundtrip(spec in rig_spec(true), two in any::<bool>()) {
        let b = build(&rig(&spec, if two { 2 } else { 1 }));
        check_invariants(&b);
    }

    /// Auto never overlaps: without pins nothing overlaps and no S0806 is raised; with pins
    /// only pinned runs are ever dropped, and every dropped run raises S0806.
    #[test]
    fn auto_never_overlaps(spec in rig_spec(true)) {
        let b = build(&rig(&spec, 1));
        let dev = &b.plan.devices[0];
        let pins = spec.ports.iter().flat_map(|p| &p.runs).any(|r| r.pin.is_some());
        let mut dropped = 0;
        for r in &dev.runs {
            if r.start.is_auto() {
                prop_assert_eq!(r.status, RunStatus::Output, "{:?}", r);
            }
            if r.status != RunStatus::Output {
                dropped += 1;
            }
        }
        let s0806 = b.plan.guardrails.iter().filter(|g| g.diagnostic.code == "S0806").count();
        prop_assert_eq!(s0806, dropped);
        if !pins {
            prop_assert_eq!(dropped, 0);
        }
        // Claimed channels of output runs are pairwise disjoint.
        let mut seen: HashMap<(u32, u32), (u16, u32)> = HashMap::new();
        for r in dev.runs.iter().filter(|r| r.status == RunStatus::Output) {
            if let lux_output::plan::RunPlace::Universes(iv) = &r.place {
                for i in iv {
                    for ch in i.start..i.end {
                        let prev = seen.insert((i.universe, ch), (r.port, r.run));
                        prop_assert!(prev.is_none(), "U{} byte {} claimed twice", i.universe, ch);
                    }
                }
            }
        }
        check_invariants(&b);
    }
}

// ---------------------------------------------------------------- C.5 guardrails

/// Applies fix edits the way the engine's commands do (test oracle of the paths).
fn apply(stage: &mut Stage, edits: &[FixEdit]) {
    for e in edits {
        match e {
            FixEdit::SetStart { run, start } => {
                let c = stage.controllers.get_mut(&run.controller).unwrap();
                let p = c.ports.iter_mut().find(|p| p.index == run.port).unwrap();
                match &mut p.runs[run.index as usize] {
                    PortRun::String { start: s, .. } => *s = *start,
                    PortRun::Gap { .. } => panic!("not a string run"),
                }
            }
            FixEdit::Set { path, value } => {
                let mut v = serde_json::to_value(&*stage).unwrap();
                let ptr = path.strip_prefix("/stage").unwrap();
                *v.pointer_mut(ptr).unwrap_or_else(|| panic!("no {ptr}")) = value.clone();
                *stage = serde_json::from_value(v).unwrap();
            }
            FixEdit::MoveRun { from, to } => {
                let c = stage.controllers.get_mut(&from.controller).unwrap();
                let src = c.ports.iter_mut().find(|p| p.index == from.port).unwrap();
                let r = src.runs.remove(from.index as usize);
                let dst = c.ports.iter_mut().find(|p| p.index == to.port).unwrap();
                dst.runs.insert(to.index as usize, r);
            }
        }
    }
}

fn guards<'a>(plan: &'a OutputPlan, code: &str) -> Vec<&'a Guardrail> {
    plan.guardrails
        .iter()
        .filter(|g| g.diagnostic.code == code)
        .collect()
}

/// Every fix of the single `code` guardrail clears it on recompile.
fn fixes_clear(s: &Stage, code: &str, labels: &[&str]) {
    let b = build(s);
    let g = guards(&b.plan, code);
    assert_eq!(g.len(), 1, "{:?}", b.plan.diagnostics);
    let got: Vec<&str> = g[0].fixes.iter().map(|f| f.label.as_str()).collect();
    assert_eq!(got, labels);
    for fix in &g[0].fixes {
        let mut s2 = s.clone();
        apply(&mut s2, &fix.edits);
        let b2 = build(&s2);
        assert!(
            guards(&b2.plan, code).is_empty(),
            "fix {:?} did not clear {code}: {:?}",
            fix.label,
            b2.plan.diagnostics
        );
        assert!(
            guards(&b2.plan, "S0806").is_empty(),
            "fix {:?} created an overlap",
            fix.label
        );
    }
}

#[test]
fn s0806_pin_collision_on_one_controller() {
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(0, 10))],
            )],
        )],
    );
    let b = build(&s);
    assert_eq!(
        b.plan.devices[0].runs[1].status,
        RunStatus::Overlaps { port: 0, run: 0 }
    );
    // The earlier run keeps working; the later one is dark.
    let m = map_of(&b);
    assert!(m.lookup(0).is_some() && m.lookup(10).is_none());
    fixes_clear(
        &s,
        "S0806",
        &[guardrails::FIX_ALL_AUTO, guardrails::FIX_NEXT_UNIVERSE],
    );
}

#[test]
fn s0806_absolute_ports_fix_to_sequential() {
    let abs = PortAddressing::Absolute {
        universe: 5,
        start_channel: 1,
    };
    let mut p0 = port(0, "ws2811", vec![run(1, StartAddress::Auto)]);
    let mut p1 = port(1, "ws2811", vec![run(2, StartAddress::Auto)]);
    p0.addressing = abs;
    p1.addressing = abs;
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(1, artnet(), vec![p0, p1])],
    );
    fixes_clear(
        &s,
        "S0806",
        &[guardrails::FIX_ALL_AUTO, guardrails::FIX_NEXT_UNIVERSE],
    );
}

#[test]
fn s0806_two_controllers_same_receiver() {
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![
            controller(
                1,
                artnet(),
                vec![port(0, "ws2811", vec![run(1, StartAddress::Auto)])],
            ),
            controller(
                2,
                artnet(),
                vec![port(0, "ws2811", vec![run(2, StartAddress::Auto)])],
            ),
        ],
    );
    let b = build(&s);
    // Both keep sending; the later one is flagged.
    assert!(
        b.plan
            .devices
            .iter()
            .all(|d| d.runs[0].status == RunStatus::Output)
    );
    assert!(
        guards(&b.plan, "S0806")[0]
            .diagnostic
            .target
            .as_deref()
            .is_some_and(|t| t.contains(&cid(2).to_string()))
    );
    fixes_clear(&s, "S0806", &[guardrails::FIX_NEXT_UNIVERSE]);
    // A different receiver IP is no conflict.
    let mut s2 = s.clone();
    let c2 = s2.controllers.get_mut(&cid(2)).unwrap();
    c2.transport = Transport::Udp {
        ip: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)),
        port: None,
    };
    assert!(guards(&build(&s2).plan, "S0806").is_empty());
}

#[test]
fn s0807_far_pin() {
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(20, 1))],
            )],
        )],
    );
    fixes_clear(&s, "S0807", &[guardrails::FIX_AUTO]);
    // A gap of exactly 8 universes is fine.
    let ok = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(9, 1))],
            )],
        )],
    );
    assert!(guards(&build(&ok).plan, "S0807").is_empty());
}

#[test]
fn s0808_split_on_a_model_without_reassembly() {
    let mut c = controller(
        1,
        sacn(true),
        vec![port(0, "ws2811", vec![run(1, StartAddress::Auto)])],
    );
    c.vendor = Some(ControllerModelRef {
        vendor: "wled".into(),
        model: "wled".into(),
    });
    let s = stage(vec![line(1, 200)], vec![c.clone()]);
    fixes_clear(&s, "S0808", &[guardrails::FIX_SPLIT_OFF]);
    // Unknown models never raise it.
    c.vendor = None;
    assert!(guards(&build(&stage(vec![line(1, 200)], vec![c])).plan, "S0808").is_empty());
}

#[test]
fn s0809_port_near_its_limit() {
    let mut p0 = port(
        0,
        "ws2811",
        vec![run(1, StartAddress::Auto), run(2, StartAddress::Auto)],
    );
    p0.max_pixels = Some(100);
    let mut p1 = port(1, "ws2811", vec![]);
    p1.max_pixels = Some(100);
    let s = stage(
        vec![line(1, 50), line(2, 45)],
        vec![controller(1, artnet(), vec![p0, p1])],
    );
    let b = build(&s);
    let g = guards(&b.plan, "S0809");
    assert_eq!(g.len(), 1);
    assert!(
        g[0].diagnostic
            .target
            .as_deref()
            .unwrap()
            .ends_with("/runs/1")
    );
    fixes_clear(&s, "S0809", &[guardrails::FIX_NEXT_PORT]);
}

#[test]
fn guardrail_diagnostics_are_in_the_plan() {
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(30, 1))],
            )],
        )],
    );
    let b = build(&s);
    assert!(codes(&b.plan).contains(&"S0807"));
    assert_eq!(guardrails::check(&s, &b.plan), b.plan.guardrails.to_vec());
}

/// 03 §20 `csv_points` from a real address map: universe controllers give universe and
/// channel, DDP gives the 1-based stream byte with no universe, unpatched pixels are empty.
#[test]
fn csv_points_from_the_address_map() {
    use lux_output::address::CsvAddresses;
    let s = stage(
        vec![line(1, 2), line(2, 2), line(3, 1)],
        vec![
            controller(
                1,
                sacn(false),
                vec![port(0, "ws2811", vec![run(1, pin(3, 10))])],
            ),
            controller(
                2,
                serde_json::json!({ "type": "Ddp" }),
                vec![port(0, "ws2811", vec![run(2, StartAddress::Auto)])],
            ),
        ],
    );
    let b = build(&s);
    let m = map_of(&b);
    let geometry: HashMap<_, _> = s
        .props
        .values()
        .map(|p| {
            (
                EmitterId::Prop(p.id),
                Arc::new(prop_geometry(p).expect("geometry")),
            )
        })
        .collect();
    let (pixels, _) = compile_pixel_table(&s, &geometry);
    let csv = lux_stage::points::csv_points(&s, &pixels, &CsvAddresses::new(&m, &s));
    assert_eq!(
        csv,
        "name,node,x,y,z,strand,controller,port,universe,channel\n\
         p1,0,-0.25,1,0,0,c1,0,3,10\n\
         p1,1,0.25,1,0,0,c1,0,3,13\n\
         p2,0,-0.25,2,0,0,c2,0,,1\n\
         p2,1,0.25,2,0,0,c2,0,,4\n\
         p3,0,0,3,0,0,,,,\n"
    );
}

/// Messages number ports and runs from 1 like the UI ("Port 1", "run 2"); the diagnostic
/// targets keep the 0-based document indices (M1c A2 E8).
#[test]
fn guardrail_messages_number_ports_and_runs_from_one() {
    let msg = |b: &Built, code: &str| guards(&b.plan, code)[0].diagnostic.message.clone();
    let target = |b: &Built, code: &str| {
        guards(&b.plan, code)[0]
            .diagnostic
            .target
            .clone()
            .unwrap_or_default()
    };
    // S0806: run index 1 of port index 0 overlaps run index 0.
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(0, 10))],
            )],
        )],
    );
    let b = build(&s);
    let m = msg(&b, "S0806");
    assert!(m.contains("port 1 run 2 overlaps"), "{m}");
    assert!(m.contains("port 1 run 1 in universe"), "{m}");
    assert!(target(&b, "S0806").ends_with("/ports/0/runs/1"));
    // S0807: the far pin is run index 1.
    let s = stage(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                "ws2811",
                vec![run(1, StartAddress::Auto), run(2, pin(20, 1))],
            )],
        )],
    );
    let b = build(&s);
    let m = msg(&b, "S0807");
    assert!(m.contains("port 1 run 2 is pinned"), "{m}");
    assert!(target(&b, "S0807").ends_with("/ports/0/runs/1"));
    // S0809: the run reaching the limit is run index 1.
    let mut p0 = port(
        0,
        "ws2811",
        vec![run(1, StartAddress::Auto), run(2, StartAddress::Auto)],
    );
    p0.max_pixels = Some(100);
    let s = stage(
        vec![line(1, 50), line(2, 45)],
        vec![controller(1, artnet(), vec![p0])],
    );
    let b = build(&s);
    let m = msg(&b, "S0809");
    assert!(m.contains("port 1 run 2 reaches node 95"), "{m}");
    // Plan diagnostics (no IC on port index 1) say "port 2".
    let s = stage(
        vec![line(1, 10)],
        vec![controller(
            1,
            artnet(),
            vec![
                port(0, "ws2811", vec![run(1, StartAddress::Auto)]),
                port(1, "", vec![]),
            ],
        )],
    );
    let b = build(&s);
    let texts: Vec<&str> = b
        .plan
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("port 2:")),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t.contains("port 0")), "{texts:?}");
}
