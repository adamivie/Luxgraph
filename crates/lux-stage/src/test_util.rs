//! Stage builders for unit tests.

use lux_core::id::{ControllerId, Id, PropId};
use lux_model::doc::output::ControllerOutput;
use lux_model::doc::stage::{
    Controller, Corner, EmitterId, LineParams, MatrixParams, NodeRangeSet, Orientation, Port,
    PortAddressing, PortKind, PortRun, Prop, PropModel, Spacing, Stage, StringLayout, Tag,
    Transform3, Transport,
};
use smallvec::SmallVec;

pub(crate) fn pid(n: u128) -> PropId {
    Id::from_u128(n)
}

pub(crate) fn cid(n: u128) -> ControllerId {
    Id::from_u128(1_000 + n)
}

pub(crate) fn line(n: u128, name: &str, nodes: u32, strings: u32, tags: &[&str]) -> Prop {
    Prop {
        id: pid(n),
        name: name.to_owned(),
        model: PropModel::Line(LineParams {
            nodes,
            strings,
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
        tags: tags.iter().map(|t| Tag((*t).into())).collect(),
        enabled: true,
        notes: String::new(),
    }
}

pub(crate) fn matrix(n: u128, name: &str, strings: u32, nps: u32, sps: u32) -> Prop {
    let mut p = line(n, name, 1, 1, &["matrix"]);
    p.model = PropModel::Matrix(MatrixParams {
        layout: StringLayout {
            strings,
            nodes_per_string: nps,
            strands_per_string: sps,
        },
        orientation: Orientation::Horizontal,
        start: Corner::BottomLeft,
        zigzag: true,
        size_m: None,
        pitch_m: None,
    });
    p
}

pub(crate) fn stage(props: Vec<Prop>) -> Stage {
    let mut s = Stage::default();
    for p in props {
        s.emitter_order.push_back(EmitterId::Prop(p.id));
        s.props.insert(p.id, p);
    }
    s
}

pub(crate) fn run(prop: u128, string: u16) -> PortRun {
    PortRun::String {
        emitter: EmitterId::Prop(pid(prop)),
        string,
        nodes: None,
        mirror: false,
    }
}

pub(crate) fn port(index: u16, runs: Vec<PortRun>) -> Port {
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

pub(crate) fn controller(n: u128, ports: Vec<Port>) -> Controller {
    Controller {
        id: cid(n),
        name: format!("c{n}"),
        transport: Transport::Virtual,
        output: serde_json::from_value::<ControllerOutput>(serde_json::json!({
            "protocol": { "type": "ArtNet" }
        }))
        .unwrap(),
        ports,
        enabled: true,
        tags: SmallVec::new(),
    }
}

pub(crate) fn with_controllers(mut s: Stage, cs: Vec<Controller>) -> Stage {
    for c in cs {
        s.controller_order.push_back(c.id);
        s.controllers.insert(c.id, c);
    }
    s
}
