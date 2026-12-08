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
        locked: false,
        buffer_style: None,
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
        panels: None,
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
        start: Default::default(),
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
        vendor: None,
    }
}

pub(crate) fn with_controllers(mut s: Stage, cs: Vec<Controller>) -> Stage {
    for c in cs {
        s.controller_order.push_back(c.id);
        s.controllers.insert(c.id, c);
    }
    s
}

/// Checks the generator invariants G1–G5 of 03 §5.1 plus the M1e bijection obligation (no two
/// visible nodes share a native cell).
pub(crate) fn geometry_invariants(g: &crate::geometry::PropGeometry) -> Result<(), String> {
    let n = g.node_count as usize;
    if g.local_pos.len() != n || g.native.xy.len() != n {
        return Err(format!(
            "G1: {} positions, {} native cells for {n} nodes",
            g.local_pos.len(),
            g.native.xy.len()
        ));
    }
    let mut next = 0;
    for s in &g.strings {
        if s.first_node != next || s.len == 0 {
            return Err(format!("G2: string {s:?} after node {next}"));
        }
        next = s.end();
    }
    if next as usize != n {
        return Err(format!("G2: strings cover {next} of {n} nodes"));
    }
    let mut owner = vec![0u32; n];
    for s in &g.strands {
        for w in s.nodes.iter() {
            let Some(o) = owner.get_mut(w as usize) else {
                return Err(format!("G3: strand node {w} out of range"));
            };
            *o += 1;
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (w, &count) in owner.iter().enumerate() {
        let hidden = g.is_hidden(w as u32);
        if !hidden && count != 1 {
            return Err(format!("G3: node {w} is on {count} strands"));
        }
        if hidden {
            continue;
        }
        let xy = g.native.xy[w];
        if xy[0] >= g.native.w || xy[1] >= g.native.h {
            return Err(format!(
                "G4: node {w} at {xy:?} outside {} × {}",
                g.native.w, g.native.h
            ));
        }
        if !seen.insert(xy) {
            return Err(format!("bijection: native cell {xy:?} used twice"));
        }
        if !g.local_pos[w].iter().all(|c| c.is_finite()) {
            return Err(format!("G5: node {w} position {:?}", g.local_pos[w]));
        }
    }
    Ok(())
}
