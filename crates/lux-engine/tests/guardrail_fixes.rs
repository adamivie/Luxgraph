//! 09 C.5 one-click fixes through the real command path: every fix of S0806–S0809 is turned
//! into commands by `patch_service::fix_commands` (the code behind `patch.fix`), applied by the
//! `CommandProcessor` as one undoable batch, and the recompiled plan no longer raises the
//! guardrail. Undo brings the guardrail back.
//!
//! `lux-output/tests/patching.rs` proves the fixes at the document level with a JSON-pointer
//! oracle; this test proves that the paths and commands the engine emits are accepted by
//! `lux-commands` and mean the same thing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use lux_api::patch::PatchFixParams;
use lux_commands::{
    ClientId, CommandEnvelope, CommandProcessor, Origin, ProcessorConfig, UndoPolicy, UndoScope,
};
use lux_core::IdGen;
use lux_core::id::{ControllerId, Id, PropId};
use lux_engine::compile::ShowCompiler;
use lux_engine::patch_service::fix_commands;
use lux_engine::service::RegistryCatalog;
use lux_graph::registry::NodeRegistry;
use lux_ic::IcDb;
use lux_model::Document;
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::patch::{ControllerModelRef, StartAddress};
use lux_model::doc::stage::{
    Controller, EmitterId, LineParams, NodeRangeSet, Port, PortAddressing, PortKind, PortRun, Prop,
    PropModel, Spacing, Stage, Transform3, Transport,
};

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

fn port(index: u16, runs: Vec<PortRun>) -> Port {
    Port {
        index,
        kind: PortKind::Pixel,
        addressing: PortAddressing::Sequential,
        ic: Some("ws2811".to_owned()),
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
            ip: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            port: Some(9),
        },
        output: serde_json::from_value::<ControllerOutput>(serde_json::json!({
            "protocol": protocol
        }))
        .unwrap(),
        ports,
        enabled: true,
        tags: Default::default(),
        vendor: None,
    }
}

fn artnet() -> serde_json::Value {
    serde_json::json!({ "type": "ArtNet" })
}

/// The `examples/first-light` document with its stage replaced by `props` + `controllers`
/// (its graphs only use tag selections, so they compile against any stage).
fn doc(props: Vec<Prop>, controllers: Vec<Controller>) -> Document {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/first-light");
    let mut doc = lux_model::load_project(&root).unwrap().document;
    let mut stage = Stage {
        settings: doc.stage.settings.clone(),
        ..Stage::default()
    };
    for p in props {
        stage.emitter_order.push_back(EmitterId::Prop(p.id));
        stage.props.insert(p.id, p);
    }
    for c in controllers {
        stage.controller_order.push_back(c.id);
        stage.controllers.insert(c.id, c);
    }
    doc.stage = stage;
    doc
}

fn compiler() -> ShowCompiler {
    ShowCompiler::new(NodeRegistry::builtin(), IcDb::builtin().unwrap())
}

fn raised(doc: &Document, code: &str) -> Vec<(Option<String>, usize)> {
    let swap = compiler().compile(doc, 40.0).unwrap();
    swap.show
        .output_plan
        .guardrails
        .iter()
        .filter(|g| g.diagnostic.code == code)
        .map(|g| (g.diagnostic.target.clone(), g.fixes.len()))
        .collect()
}

/// Applies every fix of the single `code` guardrail of `doc` through the command processor
/// and checks that it clears the guardrail without creating an overlap, and that undo
/// restores it.
fn every_fix_clears(doc: &Document, code: &str, fixes: usize) {
    let g = raised(doc, code);
    assert_eq!(g.len(), 1, "{code} raised once: {g:?}");
    let (target, n) = g[0].clone();
    assert_eq!(n, fixes, "{code}: number of one-click fixes");
    let catalog = RegistryCatalog(Arc::new(NodeRegistry::builtin()));
    let origin = Origin::system();
    for fix in 0..n {
        let swap = compiler().compile(doc, 40.0).unwrap();
        let params = PatchFixParams {
            code: code.to_owned(),
            target: target.clone(),
            fix: u32::try_from(fix).unwrap(),
            seq: 0,
        };
        let (label, commands) = fix_commands(&swap.show, &params).unwrap();
        let mut p = CommandProcessor::new(
            doc.clone(),
            ProcessorConfig::default(),
            IdGen::deterministic(1, 0),
        );
        p.apply(
            CommandEnvelope {
                client: ClientId::SYSTEM,
                seq: 0,
                commands,
                label: Some(label.clone()),
                undo: UndoPolicy::Record,
                group: None,
                base_rev: None,
                dry_run: false,
                force: false,
            },
            &origin,
            &catalog,
            true,
            Instant::now(),
        )
        .unwrap_or_else(|e| panic!("{label}: the processor rejected the fix: {e}"));
        assert!(
            raised(p.doc(), code).is_empty(),
            "{label}: {code} still raised"
        );
        assert!(
            raised(p.doc(), "S0806").is_empty(),
            "{label}: the fix created an overlap"
        );
        p.undo(UndoScope::Global, &origin, &catalog, Instant::now())
            .unwrap_or_else(|e| panic!("{label}: undo failed: {e}"));
        assert_eq!(p.doc().stage, doc.stage, "{label}: undo restores the stage");
        assert_eq!(
            raised(p.doc(), code).len(),
            1,
            "{label}: undo brings it back"
        );
    }
}

#[test]
fn s0806_pin_collision_fixes_apply_through_commands() {
    let d = doc(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                vec![run(1, StartAddress::Auto), run(2, pin(0, 10))],
            )],
        )],
    );
    every_fix_clears(&d, "S0806", 2);
}

#[test]
fn s0806_absolute_ports_fixes_apply_through_commands() {
    let abs = PortAddressing::Absolute {
        universe: 5,
        start_channel: 1,
    };
    let mut p0 = port(0, vec![run(1, StartAddress::Auto)]);
    let mut p1 = port(1, vec![run(2, StartAddress::Auto)]);
    p0.addressing = abs;
    p1.addressing = abs;
    let d = doc(
        vec![line(1, 10), line(2, 10)],
        vec![controller(1, artnet(), vec![p0, p1])],
    );
    every_fix_clears(&d, "S0806", 2);
}

#[test]
fn s0806_two_controllers_fix_applies_through_commands() {
    let d = doc(
        vec![line(1, 10), line(2, 10)],
        vec![
            controller(1, artnet(), vec![port(0, vec![run(1, StartAddress::Auto)])]),
            controller(2, artnet(), vec![port(0, vec![run(2, StartAddress::Auto)])]),
        ],
    );
    every_fix_clears(&d, "S0806", 1);
}

#[test]
fn s0807_far_pin_fix_applies_through_commands() {
    let d = doc(
        vec![line(1, 10), line(2, 10)],
        vec![controller(
            1,
            artnet(),
            vec![port(
                0,
                vec![run(1, StartAddress::Auto), run(2, pin(20, 1))],
            )],
        )],
    );
    every_fix_clears(&d, "S0807", 1);
}

#[test]
fn s0808_split_off_fix_applies_through_commands() {
    let mut c = controller(
        1,
        serde_json::json!({ "type": "Sacn", "layout": { "split_pixels": true } }),
        vec![port(0, vec![run(1, StartAddress::Auto)])],
    );
    c.vendor = Some(ControllerModelRef {
        vendor: "wled".into(),
        model: "wled".into(),
    });
    let d = doc(vec![line(1, 200)], vec![c]);
    every_fix_clears(&d, "S0808", 1);
}

#[test]
fn s0809_next_port_fix_applies_through_commands() {
    let mut p0 = port(
        0,
        vec![run(1, StartAddress::Auto), run(2, StartAddress::Auto)],
    );
    p0.max_pixels = Some(100);
    let mut p1 = port(1, vec![]);
    p1.max_pixels = Some(100);
    let d = doc(
        vec![line(1, 50), line(2, 45)],
        vec![controller(1, artnet(), vec![p0, p1])],
    );
    every_fix_clears(&d, "S0809", 1);
}
